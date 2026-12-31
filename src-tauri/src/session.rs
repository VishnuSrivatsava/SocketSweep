//! One connection owns its device files, allocated forward and lifetime child.
//! Teardown never identifies a remote process by a name or reusable PID.
use crate::{
    adb_command, adb_with_input_timeout, adb_with_input_timeout_cancellable, device_shell_command,
    is_shutting_down, new_random_id, require_handshake, select_privilege, Privilege,
};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
#[cfg(all(test, unix))]
use std::process::Command;
use std::sync::mpsc::{sync_channel, Receiver};
use std::time::{Duration, Instant};

#[cfg(test)]
mod emulator_smoke;

const START_TIMEOUT: Duration = Duration::from_secs(45);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);
/// Tests drive cleanup through scripted ADB, which a slow CI runner can run
/// past the real budget (#299). They get a generous one; the test with a
/// deliberately hung ADB sets the real budget back.
#[cfg(not(test))]
const DEFAULT_CLEANUP_BUDGET: Duration = CLEANUP_TIMEOUT;
#[cfg(test)]
const DEFAULT_CLEANUP_BUDGET: Duration = Duration::from_secs(60);
// All bundled ABI builds use the API-31 NDK target in engine/build_daemon.py.
const MIN_ANDROID_API: u32 = 31;
/// Removes session directories that an earlier run could not clean up, for
/// example after the app was force-quit or the cable was pulled. A directory
/// is removed only when its name is exactly `socketsweep-<64 hex>`, it is not
/// a link, no process on the device mentions it (live sessions keep a daemon
/// or su wrapper whose arguments contain the path), and it has not changed for
/// ten minutes, so another app instance that is still starting is left alone.
/// A directory holding anything a session does not create is left untouched. Runs as shell: session directories are
/// shell-owned even in root mode. Prints each removed directory.
const STALE_SESSION_SWEEP: &str = r#"cd '/data/local/tmp/' 2>/dev/null || exit 0
procs=$(ps -A -o args= 2>/dev/null) || exit 0
for d in socketsweep-*; do
  id=${d#socketsweep-}
  case $id in ""|*[!0-9a-f]*) continue;; esac
  [ ${#id} -eq 64 ] && [ -d "$d" ] && [ ! -L "$d" ] || continue
  case $procs in *"/$d/"*|*"/$d'"*|*"/$d "*) continue;; esac
  [ -n "$(find "$d" -maxdepth 0 -mmin +10 2>/dev/null)" ] || continue
  extra=$(ls -A "$d" 2>&1 | grep -vxE 'token|ready|ready\.tmp|daemon') && continue
  rm -f "$d/token" "$d/ready" "$d/ready.tmp" "$d/daemon" && rmdir "$d" 2>/dev/null && echo "$d"
done
exit 0"#;

#[derive(Clone)]
pub(super) struct Connection {
    pub address: SocketAddr,
    pub token: String,
    pub serial: String,
    pub read_only: bool,
    pub scan_directory_errors: bool,
    pub upload_folders: bool,
    pub checked_delete_v1: bool,
    /// The phone's own `ro.serialno`, when it reports a usable one. The same
    /// phone over USB and Wi-Fi has two ADB serials but one hardware serial.
    pub hardware_serial: Option<String>,
}

#[cfg(test)]
impl Connection {
    /// Test-only construction for binding-identity checks. Real connections
    /// always come from an authenticated session start.
    pub(super) fn for_test(
        address: SocketAddr,
        token: String,
        serial: String,
        read_only: bool,
    ) -> Self {
        Self { address, token, serial, read_only, scan_directory_errors: true, upload_folders: true, checked_delete_v1: true, hardware_serial: None }
    }
}

pub(super) struct Session {
    adb: PathBuf,
    serial: String,
    directory: String,
    privilege: Privilege,
    owned_directory: bool,
    parent: Option<Child>,
    device_port: Option<u16>,
    local_port: Option<u16>,
    forward_attempted: bool,
    connection: Connection,
    /// The folder the latest scan asked for, so a reloaded window can rescan it.
    scan_root: Option<String>,
    /// How long cleanup may spend on ADB: `CLEANUP_TIMEOUT` outside tests.
    cleanup_budget: Duration,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Ready {
    port: u16,
    pid: u32,
}

fn remaining(deadline: Instant) -> Result<Duration, String> {
    let time = deadline.saturating_duration_since(Instant::now());
    if time.is_zero() {
        Err("Session operation timed out".into())
    } else {
        Ok(time)
    }
}

fn supports_shell_v2(output: &str) -> bool {
    // `adb features` prints one name per line; the ADB wire format uses commas.
    output.lines().any(|feature| feature.trim() == "shell_v2")
}

fn require_android_api(output: &str) -> Result<(), String> {
    let sdk = output.trim();
    let api = sdk.parse::<u32>().ok().filter(|api| {
        *api > 0 && sdk.bytes().all(|byte| byte.is_ascii_digit())
    }).ok_or("Cannot determine the selected device's Android API level; expected a positive SDK number.")?;
    if api < MIN_ANDROID_API {
        return Err(format!(
            "SocketSweep requires Android 12 or newer (API {MIN_ANDROID_API}+); the selected device reports API {api}."
        ));
    }
    Ok(())
}

const MAX_HARDWARE_SERIAL_BYTES: usize = 128;

/// A usable hardware serial, or `None` when the phone reports nothing usable.
/// Some phones and emulators leave `ro.serialno` empty; those connect without
/// the duplicate-phone check rather than being refused.
fn hardware_serial(output: &str) -> Option<String> {
    let serial = output.trim();
    (!serial.is_empty()
        && serial.len() <= MAX_HARDWARE_SERIAL_BYTES
        && !serial.chars().any(char::is_control))
        .then(|| serial.to_string())
}

/// Called with the phone's hardware serial before a session changes anything
/// on the phone. An error refuses the session.
pub(super) type HardwareGuard<'a> = &'a dyn Fn(Option<&str>) -> Result<(), String>;

fn bundled_daemon(arm64: &Path, abis: &str) -> Result<PathBuf, String> {
    for abi in abis.trim().split(',').map(str::trim) {
        let path = match abi {
            "arm64-v8a" => arm64.to_path_buf(),
            "armeabi-v7a" => arm64.with_file_name("daemon-armeabi-v7a"),
            "x86" => arm64.with_file_name("daemon-x86"),
            "x86_64" => arm64.with_file_name("daemon-x86_64"),
            _ => continue,
        };
        if !path.is_file() {
            return Err(format!("Bundled daemon for {abi} is missing. Rebuild all daemon ABIs."));
        }
        return Ok(path);
    }
    Err("The selected device does not advertise a supported Android ABI.".into())
}

fn startup_stderr(mut pipe: impl Read + Send + 'static) -> Receiver<String> {
    let (send, receive) = sync_channel(1);
    std::thread::spawn(move || {
        const LIMIT: usize = 2048;
        let mut prefix = Vec::new();
        let _ = pipe.by_ref().take((LIMIT + 1) as u64).read_to_end(&mut prefix);
        let truncated = prefix.len() > LIMIT;
        prefix.truncate(LIMIT);
        let mut text = String::from_utf8_lossy(&prefix).trim().to_string();
        if truncated { text.push_str("\n[startup diagnostics truncated]"); }
        let _ = send.send(text);
        // Keep draining after the prefix so verbose children cannot block or
        // receive SIGPIPE. The receiver never waits beyond its own deadline.
        let _ = std::io::copy(&mut pipe, &mut std::io::sink());
    });
    receive
}

impl Session {
    pub fn connection(&self) -> Connection {
        self.connection.clone()
    }

    pub fn note_scan_root(&mut self, root: &str) {
        self.scan_root = Some(root.to_string());
    }

    pub fn scan_root(&self) -> Option<&str> {
        self.scan_root.as_deref()
    }

    fn adb_with_shutdown(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        deadline: Instant,
        cancel_on_shutdown: bool,
    ) -> Result<String, String> {
        let mut targeted = vec!["-s", self.serial.as_str()];
        targeted.extend_from_slice(args);
        adb_with_input_timeout_cancellable(
            &self.adb,
            &targeted,
            input,
            remaining(deadline)?.min(Duration::from_secs(15)),
            cancel_on_shutdown,
        )
    }

    fn adb(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        deadline: Instant,
    ) -> Result<String, String> {
        self.adb_with_shutdown(args, input, deadline, false)
    }

    fn adb_startup(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        deadline: Instant,
    ) -> Result<String, String> {
        self.adb_with_shutdown(args, input, deadline, true)
    }

    fn shell(&self, command: &str, deadline: Instant) -> Result<String, String> {
        self.adb(
            &["shell", &device_shell_command(self.privilege, command)],
            None,
            deadline,
        )
    }

    fn shell_startup(&self, command: &str, deadline: Instant) -> Result<String, String> {
        self.adb_startup(
            &["shell", &device_shell_command(self.privilege, command)],
            None,
            deadline,
        )
    }

    fn new(adb: PathBuf, serial: String) -> Result<Self, String> {
        Ok(Self {
            adb,
            serial: serial.clone(),
            directory: format!("/data/local/tmp/socketsweep-{}", new_random_id()?),
            privilege: Privilege::Shell,
            owned_directory: false,
            parent: None,
            device_port: None,
            local_port: None,
            forward_attempted: false,
            connection: Connection {
                address: (Ipv4Addr::LOCALHOST, 0).into(),
                token: new_random_id()?,
                serial,
                read_only: false,
                scan_directory_errors: false,
                upload_folders: false,
                checked_delete_v1: false,
                hardware_serial: None,
            },
            scan_root: None,
            cleanup_budget: DEFAULT_CLEANUP_BUDGET,
        })
    }

    /// An unstarted session that owns nothing on a phone, so dropping it only
    /// reports cleanup errors from the missing fixture ADB.
    #[cfg(test)]
    pub fn test_session_for(serial: &str, hardware_serial: Option<&str>) -> Self {
        let mut session = Self::new(PathBuf::from("fixture-adb"), serial.into()).unwrap();
        session.privilege = Privilege::Su;
        session.connection.read_only = true;
        session.connection.hardware_serial = hardware_serial.map(str::to_string);
        session
    }

    /// A normal-mode session whose daemon is a test server at `address`.
    #[cfg(test)]
    pub fn test_session_at(serial: &str, address: SocketAddr) -> Self {
        let mut session = Self::new(PathBuf::from("fixture-adb"), serial.into()).unwrap();
        session.connection.address = address;
        session.connection.checked_delete_v1 = true;
        session
    }

    #[cfg(test)]
    pub fn start(
        adb: PathBuf,
        daemon: &Path,
        serial: String,
        root_mode: bool,
    ) -> Result<(Self, String), String> {
        Self::start_guarded(adb, daemon, serial, root_mode, &|_| Ok(()))
    }

    pub fn start_guarded(
        adb: PathBuf,
        daemon: &Path,
        serial: String,
        root_mode: bool,
        guard: HardwareGuard<'_>,
    ) -> Result<(Self, String), String> {
        Self::start_configured(adb, daemon, serial, root_mode, None, None, guard)
    }

    #[cfg(test)]
    pub fn start_benchmark(
        adb: PathBuf,
        daemon: &Path,
        serial: String,
        workers: u8,
        abi: &str,
    ) -> Result<(Self, String), String> {
        if !(1..=8).contains(&workers) {
            return Err("Benchmark workers must be between 1 and 8".into());
        }
        if !matches!(abi, "arm64-v8a" | "armeabi-v7a" | "x86" | "x86_64") {
            return Err("Unsupported benchmark daemon ABI".into());
        }
        Self::start_configured(adb, daemon, serial, false, Some(workers), Some(abi), &|_| Ok(()))
    }

    fn start_configured(
        adb: PathBuf,
        daemon: &Path,
        serial: String,
        root_mode: bool,
        workers: Option<u8>,
        exact_abi: Option<&str>,
        guard: HardwareGuard<'_>,
    ) -> Result<(Self, String), String> {
        let mut session = Self::new(adb, serial)?;
        let result = session.start_inner(daemon, root_mode, workers, exact_abi, guard);
        match result {
            Ok(response) => Ok((session, response)),
            Err(error) => {
                let cleanup = session.cleanup();
                Err(if cleanup.is_empty() {
                    error
                } else {
                    format!(
                        "{error}; session cleanup incomplete: {}",
                        cleanup.join("; ")
                    )
                })
            }
        }
    }

    fn start_inner(
        &mut self,
        daemon: &Path,
        root_mode: bool,
        workers: Option<u8>,
        exact_abi: Option<&str>,
        guard: HardwareGuard<'_>,
    ) -> Result<String, String> {
        let deadline = Instant::now() + START_TIMEOUT;
        if !supports_shell_v2(&self.adb_startup(&["features"], None, deadline)?) {
            return Err("The connected device must support ADB shell v2 for owned sessions".into());
        }
        require_android_api(&self.adb_startup(&["shell", "getprop ro.build.version.sdk"], None, deadline)?)?;
        // Before anything on the phone changes: refuse a phone that already
        // has a session under another ADB serial (for example USB and Wi-Fi).
        self.connection.hardware_serial =
            hardware_serial(&self.adb_startup(&["shell", "getprop ro.serialno"], None, deadline)?);
        guard(self.connection.hardware_serial.as_deref())?;
        let abis = self.adb_startup(&["shell", "getprop ro.product.cpu.abilist"], None, deadline)?;
        let daemon = if let Some(abi) = exact_abi {
            if !abis.trim().split(',').any(|entry| entry.trim() == abi) {
                return Err(format!("The selected device does not support benchmark daemon ABI {abi}"));
            }
            daemon.to_path_buf()
        } else {
            bundled_daemon(daemon, &abis)?
        };
        self.privilege = select_privilege(root_mode, |args| self.adb_startup(args, None, deadline))?;
        // Best effort: a failed sweep must never block a new session.
        let _ = self.adb_startup(&["shell", STALE_SESSION_SWEEP], None, deadline);
        // The directory is shell-owned even for su launches, so adb push can
        // write into it. mkdir must succeed exclusively before cleanup owns it.
        self.adb_startup(
            &["shell", &format!("umask 077 && mkdir '{}'", self.directory)],
            None,
            deadline,
        )?;
        self.owned_directory = true;
        let token_path = format!("{}/token", self.directory);
        self.adb_startup(
            &["shell", &format!("umask 077 && cat > '{token_path}'")],
            Some(format!("{}\n", self.connection.token).as_bytes()),
            deadline,
        )?;
        let _ = self.adb_startup(
            &[
                "shell",
                "appops set com.android.shell MANAGE_EXTERNAL_STORAGE allow",
            ],
            None,
            deadline,
        );
        let executable = format!("{}/daemon", self.directory);
        self.adb_startup(
            &["push", &daemon.to_string_lossy(), &executable],
            None,
            deadline,
        )?;
        self.adb_startup(
            &["shell", &format!("chmod 700 '{executable}'")],
            None,
            deadline,
        )?;
        if is_shutting_down() {
            return Err("SocketSweep is closing.".into());
        }
        let ready_path = format!("{}/ready", self.directory);
        let mode = if root_mode { " --read-only" } else { "" };
        let worker_args = workers
            .map(|count| format!(" --threads {count}"))
            .unwrap_or_default();
        let launch = device_shell_command(
            self.privilege,
            &format!("exec '{executable}' 0 '{token_path}' --session-ready '{ready_path}'{mode}{worker_args}"),
        );
        // Raw shell protocol forwards stdin EOF. No nohup, PTY, token argv,
        // inherited terminal input, or unbounded captured daemon diagnostics.
        let mut child = adb_command(&self.adb)
            .args(["-s", &self.serial, "shell", "-T", &launch])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Cannot launch session daemon: {e}"))?;
        let diagnostics = startup_stderr(child.stderr.take().unwrap());
        self.parent = Some(child);
        let ready = loop {
            if is_shutting_down() {
                return Err("SocketSweep is closing.".into());
            }
            remaining(deadline)?;
            if let Some(status) = self
                .parent
                .as_mut()
                .unwrap()
                .try_wait()
                .map_err(|e| e.to_string())?
            {
                let details = diagnostics.recv_timeout(
                    deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(250)),
                ).unwrap_or_default();
                return Err(format!(
                    "Daemon exited before announcing its endpoint ({status}). See the log for startup details.\n{}",
                    if details.is_empty() { "No startup diagnostics were received." } else { &details },
                ));
            }
            let text = self.shell_startup(
                &format!("if [ -f '{ready_path}' ]; then cat '{ready_path}'; fi"),
                deadline,
            )?;
            if !text.trim().is_empty() {
                let ready: Ready = serde_json::from_str(&text)
                    .map_err(|_| "Invalid daemon session announcement")?;
                if ready.port == 0 || ready.pid < 2 {
                    return Err("Invalid daemon session endpoint".into());
                }
                break ready;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        self.device_port = Some(ready.port);
        self.forward_attempted = true;
        let remote = format!("tcp:{}", ready.port);
        let local = self.adb_startup(
            &["forward", "--no-rebind", "tcp:0", &remote],
            None,
            deadline,
        )?;
        let port = local
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or("ADB did not return its allocated forwarding port")?;
        self.local_port = Some(port);
        self.connection.address.set_port(port);
        // The secret authenticates the exact listener; port/PID metadata alone
        // never confers deletion authority or permits process termination.
        let pong = crate::daemon_command_at(
            self.connection.address,
            "PING",
            &self.connection.token,
            remaining(deadline)?.min(Duration::from_secs(5)),
        )?;
        let handshake = require_handshake(&pong, root_mode)?;
        self.connection.read_only = handshake.read_only.unwrap();
        self.connection.scan_directory_errors = handshake.scan_directory_errors == Some(true);
        self.connection.upload_folders = handshake.upload_folders == Some(true);
        self.connection.checked_delete_v1 = handshake.checked_delete_v1 == Some(true);
        Ok(format!(
            "{{\"daemon_pid\":\"{}\",\"ping_response\":{pong}}}",
            ready.pid
        ))
    }

    pub fn cleanup(&mut self) -> Vec<String> {
        let deadline = Instant::now() + self.cleanup_budget;
        let mut errors = Vec::new();
        // A lost allocation reply does not identify the local listener. Never
        // guess which entry belongs to us from its remote port alone.
        if self.forward_attempted {
            self.forward_attempted = false;
            if let (Some(local), Some(remote)) = (self.local_port, self.device_port) {
                match self.adb(&["forward", "--list"], None, deadline) {
                    Ok(list) => {
                        for local in owned_forwards(&list, &self.serial, local, remote) {
                            if let Err(error) =
                                self.adb(&["forward", "--remove", &local], None, deadline)
                            {
                                errors.push(error);
                            }
                        }
                    }
                    Err(error) => errors.push(error),
                }
            } else {
                errors.push(
                    "ADB did not confirm the allocated forward; an unused local forward may remain"
                        .into(),
                );
            }
        }
        if let Some(mut child) = self.parent.take() {
            drop(child.stdin.take()); // authenticated lifetime ownership, not a remote PID kill
            let until = Instant::now() + Duration::from_millis(250);
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill(); // only our unreaped host child
                let _ = child.wait();
            }
        }
        if self.owned_directory {
            self.owned_directory = false;
            // No recursive delete and no shared legacy paths. Unknown extra
            // files make rmdir fail instead of broadening deletion authority.
            let dir = &self.directory;
            let command = format!("[ ! -L '{dir}' ] && rm -f '{dir}/token' '{dir}/ready' '{dir}/ready.tmp' '{dir}/daemon' && rmdir '{dir}'");
            if let Err(error) = self.shell(&command, deadline) {
                errors.push(error);
            }
        }
        errors
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        for error in self.cleanup() {
            eprintln!("Session cleanup incomplete: {error}");
        }
    }
}

fn owned_forwards(list: &str, serial: &str, local: u16, remote: u16) -> Vec<String> {
    let remote = format!("tcp:{remote}");
    list.lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() != 3 || fields[0] != serial || fields[2] != remote {
                return None;
            }
            let port = fields[1].strip_prefix("tcp:")?.parse::<u16>().ok()?;
            if port == 0 || port != local {
                return None;
            }
            Some(format!("tcp:{port}"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benchmark_rejects_invalid_worker_counts_before_launch() {
        for workers in [0, 9, u8::MAX] {
            let error = Session::start_benchmark(
                PathBuf::from("missing-adb"), Path::new("missing-daemon"), "fixture".into(), workers, "arm64-v8a",
            ).err().unwrap();
            assert!(error.contains("between 1 and 8"), "{error}");
        }
    }

    #[test]
    fn hardware_serial_is_skipped_when_unusable() {
        assert_eq!(hardware_serial("R5CX123\r\n").as_deref(), Some("R5CX123"));
        assert_eq!(hardware_serial("  emulator-serial  ").as_deref(), Some("emulator-serial"));
        for output in ["", " \n", "a\u{1b}b", "line\nbreak", &"x".repeat(MAX_HARDWARE_SERIAL_BYTES + 1)] {
            assert_eq!(hardware_serial(output), None, "accepted {output:?}");
        }
        assert!(hardware_serial(&"x".repeat(MAX_HARDWARE_SERIAL_BYTES)).is_some());
    }

    #[test]
    fn shell_v2_requires_an_exact_feature_line() {
        for output in [
            "shell_v2",
            "shell_v2\ncmd\n",
            "cmd\nshell_v2\nstat_v2\n",
            "cmd\nstat_v2\nshell_v2\n",
            "cmd\r\nshell_v2\r\nstat_v2\r\n",
            "\n  shell_v2  \n",
        ] {
            assert!(supports_shell_v2(output), "rejected {output:?}");
        }
        for output in [
            "",
            "\r\n",
            "cmd\nstat_v2\n",
            "no_shell_v2\nshell_v20\nshell_v2_disabled\n",
            "cmd,shell_v2,stat_v2",
            "cmd shell_v2 stat_v2",
        ] {
            assert!(!supports_shell_v2(output), "accepted {output:?}");
        }
    }

    #[test]
    fn android_api_requires_the_bundled_daemons_minimum() {
        for output in ["31", "32\n", "36\r\n", " 31 \n"] {
            assert!(require_android_api(output).is_ok(), "rejected {output:?}");
        }
        for output in ["1", "29\n", "30\r\n"] {
            let error = require_android_api(output).unwrap_err();
            assert!(error.contains("Android 12") && error.contains("API 31+"), "{error}");
            assert!(error.contains(&format!("reports API {}.", output.trim())), "{error}");
        }
    }

    #[test]
    fn android_api_rejects_missing_or_malformed_sdk_numbers() {
        for output in ["", " \r\n", "0", "-1", "+31", "31\n32", "31extra", "31.0", "4294967296"] {
            let error = require_android_api(output).unwrap_err();
            assert!(error.contains("Cannot determine") && error.contains("API level"), "{error}");
        }
    }

    #[test]
    fn forward_cleanup_checks_device_local_and_remote_identity() {
        let list = "one tcp:1001 tcp:2001\none tcp:1002 tcp:2002\ntwo tcp:1003 tcp:2001\none tcp:0 tcp:2001\none localabstract:foreign tcp:2001\nbad line";
        assert_eq!(owned_forwards(list, "one", 1001, 2001), ["tcp:1001"]);
        assert!(owned_forwards(list, "one", 1001, 2002).is_empty());
        assert!(owned_forwards(list, "two", 1001, 2001).is_empty());
        assert!(owned_forwards(list, "one", 0, 2001).is_empty());
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::OnceLock;

        fn daemon() -> &'static Path {
            static BINARY: OnceLock<PathBuf> = OnceLock::new();
            BINARY.get_or_init(|| {
                let directory = std::env::temp_dir().join(format!(
                    "socketsweep-session-build-{}",
                    new_random_id().unwrap()
                ));
                fs::create_dir(&directory).unwrap();
                let binary = directory.join("daemon");
                let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .join("engine/daemon.cpp");
                assert!(
                    Command::new(std::env::var("CXX").unwrap_or_else(|_| "c++".into()))
                        .args([
                            "-std=c++17",
                            "-O2",
                            "-pthread",
                            "-fno-exceptions",
                            "-fno-rtti",
                            "-Wall",
                            "-Wextra",
                            "-Wpedantic"
                        ])
                        .arg(source)
                        .arg("-o")
                        .arg(&binary)
                        .status()
                        .unwrap()
                        .success()
                );
                binary
            })
        }

        struct Device {
            root: PathBuf,
        }
        impl Device {
            fn new() -> Self {
                let root = std::env::temp_dir().join(format!(
                    "socketsweep session tests {}",
                    new_random_id().unwrap()
                ));
                fs::create_dir(&root).unwrap();
                fs::create_dir(root.join("phone")).unwrap();
                // A foreign mapping must survive every cleanup and failure.
                fs::write(
                    root.join("forwards.json"),
                    r#"[["foreign","tcp:1234","tcp:5678"]]"#,
                )
                .unwrap();
                Self { root }
            }
            fn client(&self, name: &str, serial: &str) -> PathBuf {
                let base = self.root.join(name);
                fs::create_dir(&base).unwrap();
                let config = serde_json::json!({"base": base, "serial": serial, "phone":self.root.join("phone"), "registry":self.root.join("forwards.json")});
                let file = base.join("config.json");
                fs::write(&file, serde_json::to_vec(&config).unwrap()).unwrap();
                let helper = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .join("tests/fake_session_adb.py");
                let executable = base.join("fake-adb");
                // Use a checked-in executable. A concurrent fork can inherit
                // an open writer for a freshly generated script on Linux.
                std::os::unix::fs::symlink(helper, &executable).unwrap();
                executable
            }
            fn rows(&self) -> Vec<Vec<String>> {
                serde_json::from_slice(&fs::read(self.root.join("forwards.json")).unwrap()).unwrap()
            }
            fn directories(&self) -> usize {
                fs::read_dir(self.root.join("phone")).unwrap().count()
            }
        }
        impl Drop for Device {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }
        fn fail(adb: &Path, stage: &str) {
            fs::write(adb.parent().unwrap().join("fail"), stage).unwrap();
        }
        fn ping(session: &Session) -> String {
            let c = session.connection();
            crate::daemon_command_at(c.address, "PING", &c.token, Duration::from_secs(2)).unwrap()
        }

        #[test]
        fn device_abi_order_selects_only_the_matching_bundled_binary() {
            let device = Device::new();
            let directory = device.root.join("bundle");
            fs::create_dir(&directory).unwrap();
            let arm64 = directory.join("daemon");
            for name in [
                "daemon", "daemon-armeabi-v7a", "daemon-x86", "daemon-x86_64",
            ] {
                std::os::unix::fs::symlink(daemon(), directory.join(name)).unwrap();
            }
            for (index, (abis, name)) in [
                ("arm64-v8a,armeabi-v7a", "daemon"),
                ("armeabi-v7a,armeabi", "daemon-armeabi-v7a"),
                ("x86_64,x86", "daemon-x86_64"),
                ("unknown,x86", "daemon-x86"),
                (" x86,arm64-v8a\r\n", "daemon-x86"),
            ].into_iter().enumerate() {
                let adb = device.client(&format!("abi-{index}"), "selected");
                fs::write(adb.parent().unwrap().join("abis.txt"), abis).unwrap();
                let (mut session, _) =
                    Session::start(adb.clone(), &arm64, "selected".into(), false).unwrap();
                assert!(ping(&session).contains("\"status\":\"ok\""));
                assert!(session.connection().upload_folders);
                let calls = fs::read_to_string(adb.parent().unwrap().join("calls.jsonl")).unwrap();
                let push = calls
                    .lines()
                    .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
                    .find(|args| args[0] == "push")
                    .unwrap();
                assert_eq!(Path::new(&push[1]), directory.join(name));
                let errors = session.cleanup();
                assert!(errors.is_empty(), "{errors:?}");
                assert_eq!(device.rows().len(), 1);
            }
            for abis in ["", "arm64-v8ax", "mips", "../x86"] {
                assert!(bundled_daemon(&arm64, abis).is_err());
            }
            fs::remove_file(directory.join("daemon-x86_64")).unwrap();
            assert!(bundled_daemon(&arm64, "x86_64,x86")
                .unwrap_err().contains("missing"));
        }

        #[test]
        fn missing_device_abi_binary_fails_before_creating_session_resources() {
            let device = Device::new();
            let adb = device.client("x86", "emulator");
            fs::write(adb.parent().unwrap().join("abis.txt"), "x86_64,x86\r\n").unwrap();
            let error = Session::start(adb.clone(), daemon(), "emulator".into(), true)
                .err().expect("unsupported ABI accepted");
            assert!(error.contains("x86_64") && error.contains("missing"), "{error}");
            let calls = fs::read_to_string(adb.parent().unwrap().join("calls.jsonl")).unwrap();
            assert!(!calls.contains("mkdir") && !calls.contains("push") && !calls.contains("su -c"));
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1);
        }

        #[test]
        fn a_refused_duplicate_phone_never_creates_session_resources() {
            let device = Device::new();
            let adb = device.client("wifi", "192.168.1.20:5555");
            fs::write(adb.parent().unwrap().join("hardware.txt"), "R5CX123\r\n").unwrap();
            let seen = std::cell::RefCell::new(None);
            let error = Session::start_guarded(adb.clone(), daemon(), "192.168.1.20:5555".into(), false, &|hardware| {
                *seen.borrow_mut() = hardware.map(str::to_string);
                Err("This phone is already connected".into())
            }).err().expect("duplicate phone accepted");
            assert!(error.contains("already connected"), "{error}");
            assert_eq!(seen.borrow().as_deref(), Some("R5CX123"));
            let calls = fs::read_to_string(adb.parent().unwrap().join("calls.jsonl")).unwrap();
            assert!(!calls.contains("mkdir") && !calls.contains("push") && !calls.contains("forward"));
            assert!(!calls.contains("STALE") && !calls.contains("socketsweep-*"), "stale sweep ran: {calls}");
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1);
            // A started session carries the hardware serial it was checked with.
            let adb = device.client("usb", "R5CX123");
            fs::write(adb.parent().unwrap().join("hardware.txt"), "R5CX123\n").unwrap();
            let (mut session, _) = Session::start(adb, daemon(), "R5CX123".into(), false).unwrap();
            assert_eq!(session.connection().hardware_serial.as_deref(), Some("R5CX123"));
            assert!(session.cleanup().is_empty());
        }

        #[test]
        fn unsupported_or_unknown_android_api_never_creates_session_resources() {
            let device = Device::new();
            for (index, sdk) in ["29", "30\r\n", "", "invalid", "31\n30"].into_iter().enumerate() {
                for benchmark in [false, true] {
                    let adb = device.client(&format!("sdk-{index}-{benchmark}"), "selected");
                    fs::write(adb.parent().unwrap().join("sdk.txt"), sdk).unwrap();
                    let result = if benchmark {
                        Session::start_benchmark(adb.clone(), Path::new("missing-daemon"), "selected".into(), 4, "arm64-v8a")
                    } else {
                        Session::start(adb.clone(), Path::new("missing-daemon"), "selected".into(), true)
                    };
                    let error = result.err().expect("unsupported Android API accepted");
                    assert!(error.contains("API"), "{error}");
                    let calls = fs::read_to_string(adb.parent().unwrap().join("calls.jsonl")).unwrap();
                    let calls: Vec<Vec<String>> = calls.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
                    assert_eq!(calls, [vec!["features"], vec!["shell", "getprop ro.build.version.sdk"]]);
                    assert_eq!(device.directories(), 0);
                    assert_eq!(device.rows().len(), 1);
                }
            }
        }

        #[test]
        fn discovery_checks_the_exact_selected_serial_without_falling_back() {
            let device = Device::new();
            let adb = device.client("selected-second", "second");
            let list = adb.parent().unwrap().join("devices.txt");
            fs::write(
                &list,
                "List of devices attached\nfirst device model:One\nsecond device model:Two\n",
            )
            .unwrap();
            crate::devices::require_selected(&adb, "second").unwrap();
            let (mut selected, _) =
                Session::start(adb.clone(), daemon(), "second".into(), false).unwrap();
            assert!(ping(&selected).contains("\"status\":\"ok\""));
            assert!(selected.cleanup().is_empty());
            for state in ["offline", "unauthorized", "no permissions", "recovery"] {
                fs::write(
                    &list,
                    format!("List of devices attached\nfirst device\nsecond {state}\n"),
                )
                .unwrap();
                assert!(
                    crate::devices::require_selected(&adb, "second").is_err(),
                    "accepted {state}"
                );
            }
            fs::write(&list, "List of devices attached\nfirst device\n").unwrap();
            for serial in ["second", "", " first", "first\n", "first\0"] {
                assert!(
                    crate::devices::require_selected(&adb, serial).is_err(),
                    "accepted {serial:?}"
                );
            }
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1);
            let calls = fs::read_to_string(adb.parent().unwrap().join("calls.jsonl")).unwrap();
            assert!(calls.contains("[\"devices\", \"-l\"]"));
        }

        #[test]
        fn benchmark_keeps_the_exact_artifact_instead_of_selecting_a_sibling() {
            let device = Device::new();
            let adb = device.client("exact-artifact", "selected");
            let base = adb.parent().unwrap();
            fs::write(base.join("abis.txt"), "arm64-v8a,x86_64,x86").unwrap();
            let snapshot = base.join("immutable-snapshot");
            std::os::unix::fs::symlink(daemon(), &snapshot).unwrap();
            fs::write(base.join("daemon-x86"), b"wrong artifact").unwrap();

            let (mut session, _) =
                Session::start_benchmark(adb.clone(), &snapshot, "selected".into(), 4, "x86")
                    .unwrap();
            assert!(ping(&session).contains("\"status\":\"ok\""));
            let calls = fs::read_to_string(base.join("calls.jsonl")).unwrap();
            let push = calls.lines()
                .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap())
                .find(|args| args[0] == "push").unwrap();
            assert_eq!(Path::new(&push[1]), snapshot);
            let errors = session.cleanup();
            assert!(errors.is_empty(), "{errors:?}");

            fs::write(base.join("abis.txt"), "arm64-v8a").unwrap();
            let error = Session::start_benchmark(adb, &snapshot, "selected".into(), 4, "x86")
                .err().expect("incompatible benchmark ABI accepted");
            assert!(error.contains("does not support benchmark daemon ABI"), "{error}");
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1);
        }

        #[test]
        fn benchmark_uses_real_streams_requested_workers_and_owned_cleanup() {
            // A UID-0 host deliberately forces the daemon into serial mode.
            if Command::new("id").arg("-u").output().unwrap().stdout == b"0\n" {
                return;
            }
            let device = Device::new();
            let adb = device.client("benchmark", "benchmark-device");
            let storage = device.root.join("storage");
            fs::create_dir(&storage).unwrap();
            fs::write(storage.join("exact ü name"), b"fixture").unwrap();
            let output = device.root.join("results");
            fs::create_dir(&output).unwrap();
            let result = crate::scan_benchmark::run(
                adb.clone(), daemon().into(), "arm64-v8a", "benchmark-device".into(), storage.to_str().unwrap(),
                &output, &crate::scan_benchmark::Cancellation::default(),
            ).unwrap();
            assert_eq!(result["verified"], true);
            assert_eq!(result["runs"].as_array().unwrap().len(), 24);
            for (index, workers) in [1, 2, 4, 8].into_iter().enumerate() {
                assert_eq!(result["medians"][index]["workers"], workers);
                assert_eq!(result["medians"][index]["samples"], 5);
            }
            let encoded = serde_json::to_string(&result).unwrap();
            assert!(!encoded.contains("benchmark-device"));
            assert!(!encoded.contains("exact ü name"));
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1); // only the unrelated mapping
            assert_eq!(
                fs::read_to_string(output.join("trials.jsonl")).unwrap().lines().count(), 24,
            );
            let failure_output = device.root.join("failed-results");
            fs::create_dir(&failure_output).unwrap();
            let missing = storage.join("missing");
            assert!(crate::scan_benchmark::run(
                adb, daemon().into(), "arm64-v8a", "benchmark-device".into(), missing.to_str().unwrap(),
                &failure_output, &crate::scan_benchmark::Cancellation::default(),
            ).is_err());
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1);
            assert!(!failure_output.join("measurements.json").exists());
        }

        #[test]
        fn two_sessions_on_same_or_different_devices_remain_independent() {
            for serials in [("same", "same"), ("first", "second")] {
                let device = Device::new();
                let adb_a = device.client("client-a", serials.0);
                let adb_b = device.client("client-b", serials.1);
                let (mut a, response_a) =
                    Session::start(adb_a.clone(), daemon(), serials.0.into(), false).unwrap();
                let (mut b, _) = Session::start(adb_b, daemon(), serials.1.into(), false).unwrap();
                assert_ne!(a.directory, b.directory);
                assert_ne!(a.connection.address, b.connection.address);
                assert_ne!(a.connection.token, b.connection.token);
                assert!(!response_a.contains(&a.connection.token));
                assert_eq!(device.rows().len(), 3);
                let local = device
                    .root
                    .join("phone")
                    .join(a.directory.rsplit('/').next().unwrap());
                assert_eq!(
                    fs::metadata(&local).unwrap().permissions().mode() & 0o777,
                    0o700
                );
                assert_eq!(
                    fs::metadata(local.join("daemon"))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o700
                );
                assert!(!local.join("token").exists());
                assert!(a.cleanup().is_empty());
                assert_eq!(device.rows().len(), 2);
                assert_eq!(device.directories(), 1);
                assert!(ping(&b).contains("\"status\":\"ok\""));
                let c = b.connection();
                let ack = crate::daemon_command_at(
                    c.address,
                    "SHUTDOWN",
                    &c.token,
                    Duration::from_secs(2),
                )
                .unwrap();
                crate::confirm_shutdown(&ack).unwrap();
                assert!(b.cleanup().is_empty());
                assert_eq!(device.rows().len(), 1);
                assert_eq!(device.directories(), 0);
                let calls =
                    fs::read_to_string(adb_a.parent().unwrap().join("calls.jsonl")).unwrap();
                assert!(!calls.contains(&a.connection.token));
                for forbidden in ["pkill", "kill-server", "--remove-all", "nohup"] {
                    assert!(!calls.contains(forbidden));
                }
            }
        }

        #[test]
        fn startup_sweeps_only_stale_session_directories() {
            let device = Device::new();
            let phone = device.root.join("phone");
            let session_dir = |id: char| phone.join(format!("socketsweep-{}", id.to_string().repeat(64)));
            let age = |path: &Path| {
                assert!(Command::new("touch").args(["-h", "-t", "202001010000"]).arg(path).status().unwrap().success());
            };
            // A live session from another app instance, idle long enough to look old.
            let (mut live, _) =
                Session::start(device.client("live", "phone"), daemon(), "phone".into(), false).unwrap();
            let live_dir = phone.join(live.directory.rsplit('/').next().unwrap());
            age(&live_dir);
            let stale = session_dir('a');
            fs::create_dir(&stale).unwrap();
            fs::write(stale.join("daemon"), "binary").unwrap();
            fs::write(stale.join("ready"), r#"{"port":1,"pid":2}"#).unwrap();
            age(&stale);
            let starting = session_dir('b');
            fs::create_dir(&starting).unwrap();
            fs::write(starting.join("daemon"), "binary").unwrap();
            let foreign = session_dir('c');
            fs::create_dir(&foreign).unwrap();
            fs::write(foreign.join("daemon"), "binary").unwrap();
            fs::write(foreign.join("notes.txt"), "not ours").unwrap();
            age(&foreign);
            let misnamed = phone.join("socketsweep-old");
            fs::create_dir(&misnamed).unwrap();
            age(&misnamed);
            let target = device.root.join("target");
            fs::create_dir(&target).unwrap();
            fs::write(target.join("daemon"), "binary").unwrap();
            let link = session_dir('d');
            std::os::unix::fs::symlink(&target, &link).unwrap();
            age(&link);

            let (mut session, _) =
                Session::start(device.client("new", "phone"), daemon(), "phone".into(), false).unwrap();
            assert!(!stale.exists());
            assert!(live_dir.join("daemon").exists() && starting.join("daemon").exists());
            assert!(foreign.join("daemon").exists() && foreign.join("notes.txt").exists());
            assert!(misnamed.exists() && target.join("daemon").exists());
            assert!(ping(&live).contains("\"status\":\"ok\""));
            assert!(session.cleanup().is_empty() && live.cleanup().is_empty());

            // A sweep that fails on the device never blocks a new session.
            let adb = device.client("failing", "phone");
            fail(&adb, "sweep");
            let (mut after, _) = Session::start(adb, daemon(), "phone".into(), false).unwrap();
            assert!(after.cleanup().is_empty());
        }

        #[test]
        fn startup_failures_retire_only_the_failed_sessions_resources() {
            let device = Device::new();
            let (mut survivor, _) = Session::start(
                device.client("survivor", "same"),
                daemon(),
                "same".into(),
                false,
            )
            .unwrap();
            for stage in [
                "features",
                "sdk",
                "mkdir",
                "token",
                "push",
                "chmod",
                "launch",
                "launch-output",
                "ready",
                "bad-ready",
                "handshake",
            ] {
                let adb = device.client(stage, "same");
                fail(&adb, stage);
                let error = Session::start(adb, daemon(), "same".into(), false).err()
                    .unwrap_or_else(|| panic!("accepted {stage}"));
                if stage == "launch" {
                    assert!(error.contains("Injected launch failure"), "{error}");
                } else if stage == "launch-output" {
                    assert!(error.contains("fixture startup failure:"), "{error}");
                    assert!(error.contains("diagnostics truncated"), "{error}");
                    assert!(error.contains("exit status: 9"), "{error}");
                    assert!(error.len() < 2300, "Unbounded startup diagnostics");
                }
                assert_eq!(
                    device.rows().len(),
                    2,
                    "leaked/collateral forward at {stage}"
                );
                assert_eq!(
                    device.directories(),
                    1,
                    "leaked/collateral directory at {stage}"
                );
                assert!(ping(&survivor).contains("\"status\":\"ok\""));
            }
            assert!(survivor.cleanup().is_empty());
        }

        #[test]
        fn unconfirmed_forward_allocations_are_reported_without_guessing_ownership() {
            for stage in ["forward", "bad-forward"] {
                let device = Device::new();
                let (mut survivor, _) = Session::start(
                    device.client("survivor", "same"),
                    daemon(),
                    "same".into(),
                    false,
                )
                .unwrap();
                let adb = device.client(stage, "same");
                fail(&adb, stage);
                let error = Session::start(adb, daemon(), "same".into(), false)
                    .err()
                    .unwrap();
                assert!(error.contains("unused local forward may remain"), "{error}");
                assert_eq!(device.rows().len(), 3); // foreign, survivor, unknown allocation
                assert_eq!(device.directories(), 1); // failed daemon/files are still retired
                assert!(ping(&survivor).contains("\"status\":\"ok\""));
                assert!(survivor.cleanup().is_empty());
                assert_eq!(device.rows().len(), 2);
            }
        }

        #[test]
        fn su_commands_preserve_privilege_but_cannot_fake_a_root_handshake() {
            let device = Device::new();
            let adb = device.client("su", "same");
            let result = Session::start(adb.clone(), daemon(), "same".into(), true);
            let root = Command::new("id").arg("-u").output().unwrap().stdout == b"0\n";
            assert_eq!(result.is_ok(), root);
            drop(result);
            assert_eq!(device.directories(), 0);
            assert_eq!(device.rows().len(), 1);
            let calls = fs::read_to_string(adb.parent().unwrap().join("calls.jsonl")).unwrap();
            assert!(calls.contains("--read-only"));
            assert!(calls.contains("su -c"));
            assert!(calls.contains("rmdir"));
            fail(&adb, "root");
            assert!(Session::start(adb, daemon(), "same".into(), true).is_err());
            assert_eq!(device.directories(), 0);
        }

        #[test]
        fn cleanup_deadline_still_closes_its_lifetime_channel() {
            let device = Device::new();
            let adb = device.client("slow", "same");
            let (mut session, _) =
                Session::start(adb.clone(), daemon(), "same".into(), false).unwrap();
            let address = session.connection.address;
            fail(&adb, "cleanup-timeout");
            // The real budget, against an ADB that hangs for 60 s.
            session.cleanup_budget = CLEANUP_TIMEOUT;
            let started = Instant::now();
            let errors = session.cleanup();
            assert!(errors.iter().any(|error| error.contains("timed out")), "{errors:?}");
            let elapsed = started.elapsed();
            assert!(elapsed >= CLEANUP_TIMEOUT - Duration::from_millis(100), "{elapsed:?}");
            assert!(elapsed < Duration::from_secs(20), "{elapsed:?}");
            assert!(
                std::net::TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err()
            );
        }

        #[test]
        fn failed_forward_removal_still_stops_the_owned_daemon_and_removes_its_files() {
            let device = Device::new();
            let adb = device.client("remove-failure", "same");
            let (mut session, _) =
                Session::start(adb.clone(), daemon(), "same".into(), false).unwrap();
            let address = session.connection.address;
            let forwards = device.rows();
            fail(&adb, "remove-forward");

            let errors = session.cleanup();
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert!(errors[0].contains("Injected remove-forward failure"), "{errors:?}");
            assert_eq!(device.rows(), forwards);
            assert_eq!(device.directories(), 0);
            assert!(
                std::net::TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err()
            );
            assert!(session.cleanup().is_empty());
        }

        #[test]
        fn cleanup_preserves_a_forward_that_was_rebound_to_a_foreign_endpoint() {
            let device = Device::new();
            let (mut session, _) = Session::start(
                device.client("rebound", "same"),
                daemon(),
                "same".into(),
                false,
            )
            .unwrap();
            let mut rows = device.rows();
            let local = format!("tcp:{}", session.connection.address.port());
            let foreign_port = if session.device_port == Some(9999) { 9998 } else { 9999 };
            rows.iter_mut().find(|row| row[1] == local).unwrap()[2] = format!("tcp:{foreign_port}");
            fs::write(
                device.root.join("forwards.json"),
                serde_json::to_vec(&rows).unwrap(),
            )
            .unwrap();
            let errors = session.cleanup();
            assert!(errors.is_empty(), "{errors:?}");
            assert_eq!(device.rows(), rows);
            assert_eq!(device.directories(), 0);
        }

        #[test]
        fn adb_output_is_bounded_and_inherited_pipes_cannot_extend_its_deadline() {
            let device = Device::new();
            let adb = device.client("pipes", "same");
            let call = |operation| {
                adb_with_input_timeout(
                    &adb,
                    &["-s", "same", operation],
                    None,
                    Duration::from_millis(200),
                )
            };
            let error =
                adb_with_input_timeout(&adb, &["-s", "same", "huge"], None, Duration::from_secs(2))
                    .unwrap_err();
            assert!(error.contains("limit"), "{error}");
            let started = Instant::now();
            assert!(call("held-pipe").unwrap_err().contains("timed out"));
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }
}
