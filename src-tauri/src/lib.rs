// ============================================================================
// lib.rs — SocketSweep Tauri Bridge (Phase 2)
// ============================================================================
// Orchestrates the C++ Android daemon via ADB and communicates with it
// over a TCP tunnel. Commands return typed data or protocol JSON, with errors
// the React frontend can display meaningfully.
//
// Wire protocol (matches Phase 1 daemon):
// Each connection starts with "AUTH <session token>\n", then one command.
//   → "PING\n"              ← {"status":"ok","protocol_version":6,"uid":…,"read_only":…}
//   → "READ path\n"         ← JSON header line + exactly <size> raw bytes (export v1)
//   → "PUT size path\n"     ← {"status":"ready"}, then <size> bytes in, then {"status":"ok"} (upload)
//   → "HASH mode files…\n"  ← JSON lines: header, per-file digests, done (duplicates)
//   → "SCAN_STREAM path\n" ← length-prefixed JSON frames (scan stream v2)
//   → "SCAN [path]\n"       ← legacy whole-tree JSON (diagnostics/tests)
//   → "SHUTDOWN\n"          ← {"status":"ok","message":"shutting down"}
// ============================================================================

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use tauri::ipc::Channel;
#[cfg(test)]
mod scan_benchmark;
mod archive;
mod page_crash;
mod duplicates;
mod export;
mod upload;
mod scan_stream;
mod checked_delete;
mod scan_store;
#[cfg(all(windows, feature = "msix-history-test"))]
mod msix_history_test;
mod scan_history;
mod session;
mod device_watch;
mod devices;
use export::ExportProgress;
use std::process::Command;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

// ── Constants ───────────────────────────────────────────────────────────────

const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_COMMAND_BYTES: usize = 16 * 1024;
const MAX_COMMAND_RESPONSE_BYTES: usize = 128 * 1024;
const TCP_READ_TIMEOUT: Duration = Duration::from_secs(120); // scans can be slow

/// Each phone's current scan, keyed by ADB serial. Only complete, current
/// snapshots authorize queries and deletion IDs, and only for their phone.
static SCAN_STORES: Mutex<BTreeMap<String, scan_store::Catalog>> = Mutex::new(BTreeMap::new());
const NO_SCAN_FOR_DEVICE: &str = "No scan for this device. Connect it and rescan.";

fn scan_stores() -> Result<std::sync::MutexGuard<'static, BTreeMap<String, scan_store::Catalog>>, String> {
    SCAN_STORES.lock().map_err(|_| "Scan state is unavailable".into())
}

/// Runs `query` against `serial`'s current scan.
fn with_catalog<T>(
    serial: &str,
    query: impl FnOnce(&scan_store::Catalog) -> Result<T, String>,
) -> Result<T, String> {
    let stores = scan_stores()?;
    query(stores.get(serial).ok_or(NO_SCAN_FOR_DEVICE)?)
}

/// Drops `serial`'s scan and comparison; other phones keep theirs.
fn invalidate_scan(serial: &str) -> Result<(), String> {
    scan_stores()?.remove(serial);
    scan_history::clear_comparison(serial);
    Ok(())
}

fn invalidate_all_scans() {
    if let Ok(mut stores) = SCAN_STORES.lock() { stores.clear(); }
    scan_history::clear_all_comparisons();
}

/// Published sessions by ADB serial. Each owns its connection state and
/// cleanup authority; connecting one phone never touches another's session.
static SESSIONS: Mutex<BTreeMap<String, session::Session>> = Mutex::new(BTreeMap::new());
const MAX_CONCURRENT_SESSIONS: usize = 8;

/// Set when the last window closes (`RunEvent::Exit`) so in-flight session
/// startup aborts and cleans up instead of leaking its ADB helper child.
pub(crate) struct ShutdownState {
    shutting_down: AtomicBool,
    in_flight: (Mutex<usize>, std::sync::Condvar),
}

impl ShutdownState {
    const fn new() -> Self {
        Self {
            shutting_down: AtomicBool::new(false),
            in_flight: (Mutex::new(0), std::sync::Condvar::new()),
        }
    }

    fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    fn begin(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    fn enter(&self) -> Result<InitGuard<'_>, String> {
        let mut count = self.in_flight.0.lock().map_err(|_| "Session state is unavailable")?;
        if self.is_shutting_down() {
            return Err("SocketSweep is closing.".into());
        }
        *count += 1;
        Ok(InitGuard(self))
    }

    fn wait_for_in_flight(&self, timeout: Duration) {
        let deadline = std::time::Instant::now() + timeout;
        let Ok(mut count) = self.in_flight.0.lock() else { return };
        while *count > 0 {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let Ok((next, _)) = self.in_flight.1.wait_timeout(count, left) else { return };
            count = next;
        }
    }
}

struct InitGuard<'a>(&'a ShutdownState);
impl Drop for InitGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut count) = self.0.in_flight.0.lock() {
            *count = count.saturating_sub(1);
            self.0.in_flight.1.notify_all();
        }
    }
}

static APP_SHUTDOWN: ShutdownState = ShutdownState::new();

pub(crate) fn is_shutting_down() -> bool {
    APP_SHUTDOWN.is_shutting_down()
}

/// Keeps one phone's connection changes, scans and deletes in order across
/// async commands, without making other phones wait. Locks are created on
/// demand and never removed: a lock that outlives its session still orders a
/// late cleanup against a reconnect of the same serial.
static OPERATION_LOCKS: Mutex<BTreeMap<String, Arc<Mutex<()>>>> = Mutex::new(BTreeMap::new());

fn operation_lock(serial: &str) -> Result<Arc<Mutex<()>>, String> {
    let mut locks = OPERATION_LOCKS.lock().map_err(|_| "Daemon state is unavailable")?;
    Ok(locks.entry(serial.to_string()).or_default().clone())
}

/// Holds `serial`'s operation lock for the rest of the enclosing scope.
macro_rules! lock_operation {
    ($serial:expr) => {
        let lock = operation_lock($serial)?;
        let _operation = lock.lock().map_err(|_| "Daemon state is unavailable")?;
    };
}

/// Tests share process-wide registries, so the ones that touch them run one
/// at a time.
#[cfg(test)]
static TEST_GLOBALS: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Privilege {
    Shell,
    Su,
}

fn select_privilege(
    root_mode: bool,
    mut execute: impl FnMut(&[&str]) -> Result<String, String>,
) -> Result<Privilege, String> {
    if !root_mode {
        return Ok(Privilege::Shell);
    }
    if execute(&["shell", "id -u"])?.trim() == "0" {
        return Ok(Privilege::Shell); // adbd was already started as root
    }
    if execute(&["shell", "su -c 'id -u'"]).is_ok_and(|uid| uid.trim() == "0") {
        return Ok(Privilege::Su);
    }
    Err("Root access was not granted. Approve shell access in your phone's root manager and retry, or use adb root on a supported debug build before connecting.".into())
}

fn device_shell_command(privilege: Privilege, command: &str) -> String {
    match privilege {
        Privilege::Shell => command.to_string(),
        Privilege::Su => format!("su -c '{}'", command.replace('\'', "'\\''")),
    }
}

// ── Resource Resolution ─────────────────────────────────────────────────────

use tauri::Manager;

fn get_bundled_binary(app: &tauri::AppHandle, name: &str) -> Result<std::path::PathBuf, String> {
    let resource_dir = app.path().resource_dir().map_err(|e| format!("Failed to get resource dir: {}", e))?;

    // On Windows, host-native binaries like ADB use a .exe extension.
    // Try the .exe variant first, then fall back to the extensionless name
    // (needed for cross-platform binaries like the Android daemon).
    #[cfg(target_os = "windows")]
    {
        let exe_path = resource_dir.join("bin").join(format!("{name}.exe"));
        if exe_path.exists() {
            return Ok(exe_path);
        }
    }

    // Android ELF resources must stay out of usr/lib in Linux packages:
    // linuxdeploy otherwise treats x86 Android libraries as host dependencies.
    #[cfg(target_os = "linux")]
    if name == "daemon" {
        #[cfg(debug_assertions)]
        {
            let development = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bin/daemon");
            if development.is_file() {
                return Ok(development);
            }
        }
        let shared = resource_dir.join("../../share/SocketSweep/bin/daemon");
        if shared.is_file() {
            return Ok(shared);
        }
    }

    let path = resource_dir.join("bin").join(name);
    if path.exists() {
        Ok(path)
    } else {
        Err(format!("Bundled binary '{}' not found at {:?}", name, path))
    }
}

// ── ADB helper ──────────────────────────────────────────────────────────────

fn adb_command(adb_path: &std::path::Path) -> Command {
    let command = Command::new(adb_path);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;

        // A GUI process otherwise opens a console for the ADB client.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

/// Run an ADB command and return its stdout. Maps any failure to a
/// human-readable `Err(String)`.
fn adb(adb_path: &std::path::Path, args: &[&str]) -> Result<String, String> {
    adb_with_input(adb_path, args, None)
}

fn adb_with_input(adb_path: &std::path::Path, args: &[&str], input: Option<&[u8]>) -> Result<String, String> {
    adb_with_input_timeout(adb_path, args, input, Duration::from_secs(15))
}

fn adb_with_input_timeout(adb_path: &std::path::Path, args: &[&str], input: Option<&[u8]>, timeout: Duration) -> Result<String, String> {
    adb_with_input_timeout_cancellable(adb_path, args, input, timeout, false)
}

pub(crate) fn adb_with_input_timeout_cancellable(
    adb_path: &std::path::Path,
    args: &[&str],
    input: Option<&[u8]>,
    timeout: Duration,
    cancel_on_shutdown: bool,
) -> Result<String, String> {
    use std::sync::mpsc::{sync_channel, Receiver};
    use std::time::Instant;
    const LIMIT: usize = 256 * 1024;
    // The only input is a 65-byte startup token. Keep writes smaller than an
    // empty pipe's capacity; a blocked child cannot stall a large stdin write.
    if input.is_some_and(|bytes| bytes.len() > 128) { return Err("ADB input exceeds limit".into()); }
    if timeout.is_zero() { return Err("ADB command timed out".into()); }
    if cancel_on_shutdown && is_shutting_down() { return Err("SocketSweep is closing.".into()); }
    let deadline = Instant::now() + timeout;
    let mut child = adb_command(adb_path).args(args)
        .stdin(if input.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
        .spawn().map_err(|e| format!("Failed to execute adb binary at {:?}: {e}", adb_path))?;
    fn read_pipe(pipe: impl Read + Send + 'static) -> Receiver<Result<Vec<u8>, String>> {
        let (send, receive) = sync_channel(1);
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe.take((LIMIT + 1) as u64).read_to_end(&mut bytes)
                .map_err(|e| format!("Cannot read ADB output: {e}"))
                .and_then(|_| if bytes.len() > LIMIT { Err("ADB output exceeds limit".into()) } else { Ok(bytes) });
            let _ = send.send(result);
        });
        receive
    }
    let stdout = read_pipe(child.stdout.take().unwrap());
    let stderr = read_pipe(child.stderr.take().unwrap());
    let result = (|| {
        if let Some(input) = input {
            child.stdin.take().unwrap().write_all(input).map_err(|e| format!("Cannot provide ADB input: {e}"))?;
        }
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|e| format!("Cannot wait for ADB: {e}"))? { break status; }
            if cancel_on_shutdown && is_shutting_down() { return Err("SocketSweep is closing.".into()); }
            if Instant::now() >= deadline { return Err("ADB command timed out. Reconnect your device and retry.".into()); }
            std::thread::sleep(Duration::from_millis(10));
        };
        let receive = |pipe: Receiver<Result<Vec<u8>, String>>| {
            pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "ADB output timed out".to_string())?
        };
        let stdout = String::from_utf8_lossy(&receive(stdout)?).into_owned();
        let stderr = String::from_utf8_lossy(&receive(stderr)?).into_owned();
        if !status.success() {
            let combined = format!("{stdout} {stderr}").to_lowercase();
            if combined.contains("no devices") || combined.contains("device not found") {
                return Err("No Android device detected. Connect your phone via USB and enable USB Debugging.".into());
            }
            if combined.contains("unauthorized") {
                return Err("USB Debugging not authorised. Check the confirmation dialog on your phone.".into());
            }
            return Err(format!("adb {} failed (exit {}):\n{stderr}", args.join(" "), status.code().unwrap_or(-1)));
        }
        Ok(stdout)
    })();
    if result.is_err() { let _ = child.kill(); let _ = child.wait(); }
    result
}

// ── TCP helper ──────────────────────────────────────────────────────────────

fn sessions() -> Result<std::sync::MutexGuard<'static, BTreeMap<String, session::Session>>, String> {
    SESSIONS.lock().map_err(|_| "Session state is unavailable".into())
}

fn session_connection(serial: &str) -> Result<Option<session::Connection>, String> {
    Ok(sessions()?.get(serial).map(session::Session::connection))
}

fn active_connection(serial: &str) -> Result<session::Connection, String> {
    session_connection(serial)?
        .ok_or_else(|| "No active daemon session. Connect your device first.".into())
}

/// Send a one-line command to the daemon and read the full response.
fn daemon_command(serial: &str, cmd: &str) -> Result<String, String> {
    daemon_command_tracked(serial, cmd, &mut || {})
}

fn daemon_command_tracked(serial: &str, cmd: &str, on_dispatch: &mut dyn FnMut()) -> Result<String, String> {
    let connection = active_connection(serial)?;
    daemon_command_at_tracked(connection.address, cmd, &connection.token, TCP_READ_TIMEOUT, on_dispatch)
}

fn command_payload(cmd: &str, token: &str) -> Result<String, String> {
    if cmd.is_empty() || cmd.len() > MAX_COMMAND_BYTES || cmd.contains(['\r', '\n', '\0']) {
        return Err("This path cannot be sent safely: it contains a line break or null byte, or is too long.".into());
    }
    Ok(format!("AUTH {token}\n{cmd}\n"))
}

fn daemon_command_at(address: std::net::SocketAddr, cmd: &str, token: &str, timeout: Duration) -> Result<String, String> {
    daemon_command_at_tracked(address, cmd, token, timeout, &mut || {})
}

fn daemon_command_at_tracked(
    address: std::net::SocketAddr,
    cmd: &str,
    token: &str,
    timeout: Duration,
    on_dispatch: &mut dyn FnMut(),
) -> Result<String, String> {
    let payload = command_payload(cmd, token)?;
    let auth_prefix_len = format!("AUTH {token}\n").len();
    let deadline = std::time::Instant::now() + timeout;
    let left = || {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() { Err("Daemon command timed out".to_string()) } else { Ok(left) }
    };
    let mut stream = TcpStream::connect_timeout(&address, TCP_CONNECT_TIMEOUT.min(left()?))
        .map_err(|e| format!("Cannot connect to daemon at {address}: {e}"))?;
    let mut sent = 0;
    let mut dispatched = false;
    while sent < payload.len() {
        stream.set_write_timeout(Some(TCP_CONNECT_TIMEOUT.min(left()?))).map_err(|e| e.to_string())?;
        match stream.write(&payload.as_bytes()[sent..]) {
            Ok(0) => return Err("Daemon command connection closed".into()),
            Ok(n) => {
                sent += n;
                // Only mark dispatched once command bytes past AUTH enter the socket.
                if !dispatched && sent > auth_prefix_len {
                    dispatched = true;
                    on_dispatch();
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Failed to send command to daemon: {e}")),
        }
    }
    let mut response = Vec::with_capacity(1024);
    let mut buffer = [0; 4096];
    loop {
        stream.set_read_timeout(Some(left()?)).map_err(|e| e.to_string())?;
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if n > MAX_COMMAND_RESPONSE_BYTES.saturating_sub(response.len()) { return Err("Daemon command response exceeds limit".into()); }
                response.extend_from_slice(&buffer[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Failed to read daemon response: {e}")),
        }
    }
    decode_daemon_response(response)
}

fn decode_daemon_response(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_COMMAND_RESPONSE_BYTES {
        return Err("Daemon command response exceeds limit".into());
    }
    // Replacement characters would change paths, potentially selecting a
    // different file when a displayed node is later deleted.
    String::from_utf8(bytes)
        .map(|response| response.trim().to_string())
        .map_err(|_| "Daemon returned invalid UTF-8 filenames. This scan cannot be displayed safely.".into())
}

#[derive(serde::Deserialize)]
struct DaemonStatus {
    status: String,
    message: Option<String>,
    protocol_version: Option<u32>,
    scan_stream_version: Option<u32>,
    scan_directory_errors: Option<bool>,
    upload_folders: Option<bool>,
    checked_delete_v1: Option<bool>,
    uid: Option<u32>,
    read_only: Option<bool>,
}

fn require_handshake(response: &str, root_mode: bool) -> Result<DaemonStatus, String> {
    let parsed = require_ok(response)?;
    if parsed.protocol_version != Some(6) || parsed.scan_stream_version != Some(2) || parsed.uid.is_none() || parsed.read_only.is_none() {
        return Err("Bundled daemon is outdated. Rebuild it before connecting.".into());
    }
    if (root_mode && parsed.uid != Some(0)) || (parsed.uid == Some(0) && parsed.read_only != Some(true)) {
        return Err("Daemon did not start with read-only root access.".into());
    }
    if root_mode && parsed.read_only != Some(true) {
        return Err("Root scans must be read-only.".into());
    }
    Ok(parsed)
}

fn require_ok(response: &str) -> Result<DaemonStatus, String> {
    // Ignore the tree here rather than allocating a second copy of the scan.
    let parsed: DaemonStatus = serde_json::from_str(response)
        .map_err(|_| "Daemon returned an invalid response".to_string())?;
    if parsed.status != "ok" {
        return Err(parsed.message.unwrap_or_else(|| "Daemon command failed".into()));
    }
    Ok(parsed)
}

fn new_random_id() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("Failed to create secure identifier: {e}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

// ── Tauri Commands ──────────────────────────────────────────────────────────

// Only open the project's support section. The webview cannot supply a URL.
#[tauri::command(async)]
fn open_project_support() -> Result<(), String> {
    webbrowser::open("https://github.com/VishnuSrivatsava/SocketSweep#support")
        .map_err(|_| "Could not open the browser.".to_string())
}

#[tauri::command(async)]
fn check_adb(app: tauri::AppHandle) -> Result<String, String> {
    let adb_path = get_bundled_binary(&app, "adb")?;
    let version = adb(&adb_path, &["version"])?;
    let first_line = version.lines().next().unwrap_or("unknown").to_string();
    Ok(first_line)
}

#[tauri::command(async)]
fn list_devices(app: tauri::AppHandle) -> Result<Vec<devices::Device>, String> {
    let adb = get_bundled_binary(&app, "adb")?;
    let listed = devices::list(&adb)?;
    // A watcher that ended (for example after an ADB server restart) resumes
    // only after a discovery succeeds, never in a background retry loop.
    device_watch::ensure_watching(&adb);
    Ok(listed)
}

/// Sends a message on `on_change` whenever ADB's device list changes.
#[tauri::command(async)]
fn watch_devices(app: tauri::AppHandle, on_change: Channel<()>) -> Result<(), String> {
    device_watch::watch(&get_bundled_binary(&app, "adb")?, on_change);
    Ok(())
}

#[tauri::command(async)]
fn init_daemon(app: tauri::AppHandle, serial: String, root_mode: Option<bool>) -> Result<String, String> {
    let _init_guard = APP_SHUTDOWN.enter()?;
    lock_operation!(&serial);
    let adb_path = get_bundled_binary(&app, "adb")?;
    let daemon = get_bundled_binary(&app, "daemon")?;
    prepare_session_slot(&serial, |connection| {
        daemon_command_at(connection.address, "PING", &connection.token, Duration::from_secs(3))
            .and_then(|response| require_ok(&response).map(|_| ()))
    })?;
    adb(&adb_path, &["version"])?;
    devices::require_selected(&adb_path, &serial)?;
    let guard = |hardware: Option<&str>| -> Result<(), String> {
        require_new_hardware(&*sessions()?, &serial, hardware)
    };
    let (session, response) = session::Session::start_guarded(
        adb_path, &daemon, serial.clone(), root_mode.unwrap_or(false), &guard,
    )?;
    publish_session(serial, session)?;
    Ok(response)
}

/// Makes room for a session on `serial`. A session that still answers PING is
/// refused rather than replaced; one that does not is torn down first.
fn prepare_session_slot(
    serial: &str,
    alive: impl FnOnce(&session::Connection) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(connection) = session_connection(serial)? {
        if alive(&connection).is_ok() {
            return Err(format!("{serial} is already connected in SocketSweep. Disconnect it before connecting again."));
        }
        // The daemon is gone; a failed remote shutdown is expected here.
        let _ = stop_session(serial);
    }
    if sessions()?.len() >= MAX_CONCURRENT_SESSIONS {
        return Err(format!("SocketSweep can connect at most {MAX_CONCURRENT_SESSIONS} devices at once. Disconnect one first."));
    }
    Ok(())
}

/// Refuses a phone whose hardware serial already has a session under another
/// ADB serial, such as the same phone over USB and Wi-Fi.
fn require_new_hardware(
    sessions: &BTreeMap<String, session::Session>,
    serial: &str,
    hardware: Option<&str>,
) -> Result<(), String> {
    let Some(hardware) = hardware else { return Ok(()) };
    match sessions.iter().find(|(other, session)| {
        other.as_str() != serial && session.connection().hardware_serial.as_deref() == Some(hardware)
    }) {
        Some((other, _)) => Err(format!(
            "This phone is already connected in SocketSweep as {other}. Disconnect that connection first."
        )),
        None => Ok(()),
    }
}

/// Publishes a started session. A serial that was taken or a full registry
/// in the meantime drops (and so cleans up) the new session instead.
fn publish_session_with(serial: String, session: session::Session, shutdown: &ShutdownState) -> Result<(), String> {
    let mut sessions = sessions()?;
    if shutdown.is_shutting_down() {
        return Err("SocketSweep is closing.".into());
    }
    if sessions.contains_key(&serial) {
        return Err(format!("{serial} is already connected in SocketSweep."));
    }
    if sessions.len() >= MAX_CONCURRENT_SESSIONS {
        return Err(format!("SocketSweep can connect at most {MAX_CONCURRENT_SESSIONS} devices at once."));
    }
    let hardware = session.connection().hardware_serial;
    require_new_hardware(&sessions, &serial, hardware.as_deref())?;
    sessions.insert(serial, session);
    Ok(())
}

fn publish_session(serial: String, session: session::Session) -> Result<(), String> {
    publish_session_with(serial, session, &APP_SHUTDOWN)
}

// Cancellation deliberately bypasses the operation lock: otherwise it would
// wait for the scan it is meant to stop. IDs prevent a late click cancelling
// another scan. Registration happens before connect, so early clicks count.
struct ActiveScan {
    serial: String,
    cancelled: Arc<AtomicBool>,
    progress_pending: Arc<AtomicBool>,
    socket: Option<TcpStream>,
}
impl ActiveScan {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(socket) = &self.socket { let _ = socket.shutdown(Shutdown::Both); }
    }
}
/// In-flight scans by scan ID; several phones can scan at once.
static ACTIVE_SCANS: Mutex<BTreeMap<String, ActiveScan>> = Mutex::new(BTreeMap::new());
struct ScanRegistration(String);
impl Drop for ScanRegistration {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE_SCANS.lock() {
            if let Some(socket) = active.remove(&self.0).and_then(|scan| scan.socket) {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

/// Cancels every in-flight scan of `serial`, so stopping that phone never
/// waits behind its own scan.
fn cancel_scans_of(serial: &str) {
    if let Ok(active) = ACTIVE_SCANS.lock() {
        active.values().filter(|scan| scan.serial == serial).for_each(ActiveScan::cancel);
    }
}
#[derive(serde::Serialize)]
struct ScanProgress {
    scan_id: String,
    #[serde(flatten)]
    progress: scan_stream::Progress,
}

// Export registry mirrors the scan registry: cancellation bypasses every
// other lock, IDs prevent a late click cancelling a newer export, and the
// socket is published so a parked transfer read can be unblocked immediately.
/// In-flight exports by export ID; exports from different phones coexist.
static ACTIVE_EXPORTS: Mutex<BTreeMap<String, export::ActiveExport>> = Mutex::new(BTreeMap::new());
struct ExportRegistration(String);
impl Drop for ExportRegistration {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE_EXPORTS.lock() {
            if let Some(socket) = active.remove(&self.0).and_then(|export| export.socket) {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
    }
}

// At most one progress message may await delivery/acknowledgement. A slow
// webview cannot turn progress events into an unbounded IPC payload queue.
#[tauri::command(async)]
fn acknowledge_scan_progress(scan_id: String) -> Result<(), String> {
    let active = ACTIVE_SCANS
        .lock()
        .map_err(|_| "Scan state is unavailable")?;
    if let Some(scan) = active.get(&scan_id) {
        scan.progress_pending.store(false, Ordering::SeqCst);
    }
    Ok(())
}

#[tauri::command(async)]
fn cancel_scan(scan_id: String) -> Result<(), String> {
    let active = ACTIVE_SCANS
        .lock()
        .map_err(|_| "Scan state is unavailable")?;
    if let Some(scan) = active.get(&scan_id) {
        scan.cancel();
    }
    Ok(())
}

#[tauri::command(async)]
fn run_scan(
    app: tauri::AppHandle,
    serial: String,
    path: Option<String>,
    scan_id: String,
    on_progress: Channel<ScanProgress>,
) -> Result<String, String> {
    if scan_id.is_empty()
        || scan_id.len() > 64
        || !scan_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid scan identifier".into());
    }
    lock_operation!(&serial);
    invalidate_scan(&serial)?;
    let effective_root = path
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| "/sdcard".into());
    let connection = active_connection(&serial)?;
    if let Some(session) = sessions()?.get_mut(&serial) {
        session.note_scan_root(&effective_root);
    }
    let command = if connection.checked_delete_v1 {
        "SCAN_CHECKED"
    } else if connection.scan_directory_errors {
        "SCAN_DETAIL"
    } else {
        "SCAN_STREAM"
    };
    let payload = command_payload(&format!("{command} {effective_root}"), &connection.token)?;
    let read_only = connection.read_only;
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress_pending = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE_SCANS.lock().map_err(|_| "Scan state is unavailable")?;
        if active.contains_key(&scan_id) {
            return Err("Invalid scan identifier".into());
        }
        active.insert(scan_id.clone(), ActiveScan {
            serial: serial.clone(),
            cancelled: cancelled.clone(),
            progress_pending: progress_pending.clone(),
            socket: None,
        });
    }
    let _registration = ScanRegistration(scan_id.clone());
    let result = (|| {
        let mut stream =
            TcpStream::connect_timeout(&connection.address, TCP_CONNECT_TIMEOUT)
                .map_err(|e| format!("Cannot connect to daemon at {}: {e}", connection.address))?;
        stream
            .set_read_timeout(Some(TCP_READ_TIMEOUT))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(TCP_CONNECT_TIMEOUT))
            .map_err(|e| e.to_string())?;
        {
            let mut active = ACTIVE_SCANS
                .lock()
                .map_err(|_| "Scan state is unavailable")?;
            if cancelled.load(Ordering::SeqCst) {
                return Err("Scan cancelled".into());
            }
            active.get_mut(&scan_id).ok_or("Scan cancelled")?.socket =
                Some(stream.try_clone().map_err(|e| e.to_string())?);
        }
        stream
            .write_all(payload.as_bytes())
            .map_err(|e| format!("Failed to send scan command: {e}"))?;
        let response = scan_stream::read_checked(
            &mut scan_stream::SocketReader::new(&mut stream),
            read_only,
            connection.checked_delete_v1,
            |progress| {
                if cancelled.load(Ordering::SeqCst) {
                    return Err("Scan cancelled".into());
                }
                if progress_pending
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return Ok(()); // coalesce updates while the previous one awaits acknowledgement
                }
                on_progress
                    .send(ScanProgress {
                        scan_id: scan_id.clone(),
                        progress: progress.clone(),
                    })
                    .map_err(|e| format!("Cannot deliver scan progress: {e}"))
            },
        )?;
        if response.unreadable_directories.is_some()
            != (connection.scan_directory_errors || connection.checked_delete_v1)
            || response.checked_delete != connection.checked_delete_v1
        {
            return Err("Scan directory diagnostics do not match the daemon's capabilities".into());
        }
        if !read_only {
            let normalized = effective_root.trim_end_matches('/');
            let normalized = if normalized.is_empty() { "/" } else { normalized };
            if response.root() != normalized {
                return Err("Daemon scanned an unexpected root".into());
            }
        }
        // Public snapshot generations are independent of the secret daemon token.
        let generation = new_random_id()?;
        let catalog = scan_store::Catalog::new(response, generation.clone()).for_device(serial.clone());
        let json = catalog.summary_json()?;
        let history_entry = scan_history::prepare_completion(&serial, &catalog);
        // Serialize bounded metadata before publishing deletion authority.
        let mut active = ACTIVE_SCANS
            .lock()
            .map_err(|_| "Scan state is unavailable")?;
        if cancelled.load(Ordering::SeqCst) {
            return Err("Scan cancelled".into());
        }
        scan_stores()?.insert(serial.clone(), catalog);
        active.remove(&scan_id);
        drop(active);
        // Completion and cancellation are committed above. History I/O happens
        // outside the catalog lock and never changes whether the scan succeeded.
        let recorded = history_entry.and_then(|completion| {
            let root_info = daemon_command_at(connection.address, "SCAN_ROOT_INFO",
                &connection.token, Duration::from_secs(3))?;
            record_completed_scan(&app, completion, &root_info)
        });
        match recorded {
            Ok(recorded) => scan_history::note_comparison(&serial, generation, recorded.previous),
            Err(error) => {
                eprintln!("Scan history unavailable: {error}");
                scan_history::clear_comparison(&serial);
            }
        }
        Ok(json)
    })();
    if cancelled.load(Ordering::SeqCst) {
        Err("Scan cancelled".into())
    } else {
        result
    }
}

fn record_completed_scan(
    app: &tauri::AppHandle,
    completion: scan_history::CompletedScan,
    root_info: &str,
) -> Result<scan_history::Recorded, String> {
    let entry = completion.verify_root(root_info)?;
    scan_history::record(&history_directory(app)?, entry)
}

/// Where scan history lives. Debug builds never share it with an installed
/// release: if one still carries the release identifier (for example a plain
/// `tauri dev`), it uses a sibling `<identifier>.dev` directory instead.
fn history_directory(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let directory = app.path().app_data_dir()
        .map_err(|e| format!("Cannot locate the app data directory: {e}"))?;
    Ok(data_directory_for_build(directory, cfg!(debug_assertions)))
}

fn data_directory_for_build(directory: std::path::PathBuf, debug_build: bool) -> std::path::PathBuf {
    match directory.file_name().and_then(|name| name.to_str()) {
        Some(name) if debug_build && !name.ends_with(".dev") => {
            directory.with_file_name(format!("{name}.dev"))
        }
        _ => directory,
    }
}

/// A live session as a newly loaded window finds it.
#[derive(serde::Serialize)]
struct AdoptedSession {
    serial: String,
    read_only: bool,
    /// The folder the latest scan asked for, if any scan was started.
    scan_root: Option<String>,
    /// The current scan's summary, as `run_scan` returned it.
    scan: Option<String>,
}

/// Hands every live session to a newly loaded window, such as after a reload.
/// Scans and exports the previous window started are cancelled first: nothing
/// can receive their results. Each phone's operation lock is then taken, so a
/// deletion still running finishes before its summary is read.
#[tauri::command(async)]
fn adopt_sessions() -> Result<Vec<AdoptedSession>, String> {
    cancel_orphaned_transfers();
    let serials: Vec<String> = sessions()?.keys().cloned().collect();
    let mut adopted = Vec::with_capacity(serials.len());
    for serial in serials {
        lock_operation!(&serial);
        let Some((read_only, scan_root)) = sessions()?.get(&serial)
            .map(|session| (session.connection().read_only, session.scan_root().map(str::to_string)))
        else { continue };
        let scan = scan_stores()?.get(&serial).map(scan_store::Catalog::summary_json).transpose()?;
        adopted.push(AdoptedSession { serial, read_only, scan_root, scan });
    }
    Ok(adopted)
}

/// Cancels every in-flight scan and export, of every phone.
fn cancel_orphaned_transfers() {
    if let Ok(active) = ACTIVE_SCANS.lock() {
        active.values().for_each(ActiveScan::cancel);
    }
    if let Ok(active) = ACTIVE_EXPORTS.lock() {
        active.values().for_each(export::ActiveExport::cancel);
    }
}

#[tauri::command(async)]
fn ping_daemon(serial: String) -> Result<String, String> {
    lock_operation!(&serial);
    daemon_command(&serial, "PING")
}

#[tauri::command(async)]
fn stop_daemon(serial: String) -> Result<String, String> {
    // Cancel first: a running scan holds the lock this stop needs.
    cancel_scans_of(&serial);
    lock_operation!(&serial);
    stop_session(&serial)
}

fn confirm_shutdown(response: &str) -> Result<(), String> {
    let status = require_ok(response)?;
    if status.message.as_deref() != Some("shutting down") {
        return Err("Daemon did not acknowledge shutdown".into());
    }
    Ok(())
}

/// Removes `serial`'s session and its scan; other phones are untouched.
fn take_session(serial: &str) -> Result<Option<session::Session>, String> {
    invalidate_scan(serial)?;
    Ok(sessions()?.remove(serial))
}

/// Ends every session at once. Each cleanup has its own bounded budget, so
/// quitting with several phones takes about as long as with one.
fn clear_sessions() {
    let all = match SESSIONS.lock() {
        Ok(mut sessions) => std::mem::take(&mut *sessions),
        Err(_) => return,
    };
    invalidate_all_scans();
    std::thread::scope(|scope| {
        for (_, session) in all {
            scope.spawn(move || drop(session));
        }
    });
}

fn stop_session(serial: &str) -> Result<String, String> {
    let mut session = take_session(serial)?.ok_or("No active daemon session")?;
    let connection = session.connection();
    let response = daemon_command_at(connection.address, "SHUTDOWN", &connection.token, Duration::from_secs(3));
    // EOF also retires this exact process after an unreachable/rejected reply,
    // but cleanup cannot substitute for the remote acknowledgement in the UI.
    for error in session.cleanup() { eprintln!("Session cleanup incomplete: {error}"); }
    response.and_then(|response| { confirm_shutdown(&response)?; Ok(response) })
}

#[tauri::command(async)]
fn get_scan_view(
    serial: String,
    generation: String,
    revision: u32,
    node_id: u32,
    cursor: Option<scan_store::Cursor>,
    options: Option<scan_store::ViewOptions>,
) -> Result<String, String> {
    with_catalog(&serial, |catalog| {
        catalog.view_json_with(&generation, revision, node_id, cursor, options.unwrap_or_default())
    })
}

#[tauri::command(async)]
fn get_largest_files(serial: String, generation: String, revision: u32, limit: usize) -> Result<String, String> {
    with_catalog(&serial, |catalog| catalog.largest_json(&generation, revision, limit))
}

#[tauri::command(async)]
fn get_file_types(serial: String, generation: String, revision: u32) -> Result<String, String> {
    with_catalog(&serial, |catalog| catalog.file_types_json(&generation, revision))
}

#[tauri::command(async)]
fn get_app_usage(
    serial: String,
    generation: String,
    revision: u32,
    skip: usize,
    sort: scan_store::AppUsageSort,
) -> Result<String, String> {
    with_catalog(&serial, |catalog| catalog.app_usage_json(&generation, revision, skip, sort))
}

#[tauri::command(async)]
fn get_search_results(
    serial: String,
    generation: String,
    revision: u32,
    query: String,
    skip: u32,
    folder_id: Option<u32>,
    file_type: Option<scan_store::FileType>,
) -> Result<String, String> {
    with_catalog(&serial, |catalog| match file_type {
        Some(kind) if query.is_empty() && folder_id.is_none() => {
            catalog.file_type_results_json(&generation, revision, kind, skip)
        }
        Some(_) => Err("File-type results require an entire-scan filter".into()),
        None => catalog.search_json(&generation, revision, &query, skip, folder_id),
    })
}

#[tauri::command(async)]
fn get_cleanup(serial: String, generation: String, revision: u32) -> Result<String, String> {
    with_catalog(&serial, |catalog| catalog.cleanup_json(&generation, revision))
}

#[tauri::command(async)]
fn get_scan_comparison(serial: String, generation: String, revision: u32) -> Result<String, String> {
    with_catalog(&serial, |catalog| scan_history::comparison_json(catalog, &generation, revision))
}

#[tauri::command(async)]
fn get_scan_node(serial: String, generation: String, revision: u32, node_id: u32) -> Result<String, String> {
    with_catalog(&serial, |catalog| catalog.detail_json(&generation, revision, node_id))
}

#[tauri::command(async)]
fn delete_item(serial: String, generation: String, revision: u32, node_id: u32) -> Result<String, String> {
    lock_operation!(&serial);
    let plan = with_catalog(&serial, |catalog| catalog.prepare_delete(&generation, revision, node_id))?;
    let response = send_checked_delete(&serial, &generation, revision, &plan, &mut || {});
    finish_delete(&serial, &plan, response)
}

fn send_checked_delete(
    serial: &str,
    generation: &str,
    revision: u32,
    plan: &scan_store::DeletePlan,
    on_dispatch: &mut dyn FnMut(),
) -> Result<String, String> {
    let connection = active_connection(serial)?;
    if !connection.checked_delete_v1 {
        return Err("Update the phone daemon to delete files safely.".into());
    }
    let load_dir = |dir_id: u32| {
        with_catalog(serial, |catalog| catalog.checked_dir_batch(generation, revision, dir_id))
    };
    checked_delete::send_at(
        connection.address,
        &connection.token,
        plan,
        TCP_CONNECT_TIMEOUT,
        TCP_READ_TIMEOUT,
        &load_dir,
        on_dispatch,
    )
}

/// The most items one bulk delete accepts; the review dialog lists them all.
const MAX_BULK_DELETE: usize = 1000;

/// Deletes several reviewed items, one at a time, under one operation lock.
/// The whole selection is checked first, so a bad selection deletes nothing.
/// The first failure stops the run and, like a single delete, discards the
/// scan, because the phone may have changed.
#[tauri::command(async)]
fn delete_items(serial: String, generation: String, revision: u32, node_ids: Vec<u32>) -> Result<String, String> {
    if node_ids.is_empty() || node_ids.len() > MAX_BULK_DELETE {
        return Err(format!("Select between 1 and {MAX_BULK_DELETE} items to delete."));
    }
    lock_operation!(&serial);
    with_catalog(&serial, |catalog| catalog.check_delete_many(&generation, revision, &node_ids))?;
    let total = node_ids.len();
    let mut last = delete_in_order(&serial, &generation, revision, &node_ids, &|_| Ok(()))
        .map_err(|failure| {
            if failure.dispatched {
                format!("Deleted {} confirmed of {total} items (1 unconfirmed; rescan required): {}", failure.done, failure.error)
            } else {
                format!("Deleted {} of {total} items, then stopped: {}", failure.done, failure.error)
            }
        })?;
    last["message"] = format!("Deleted {total} items").into();
    Ok(last.to_string())
}

struct DeleteFailure {
    done: usize,
    /// True once `DELETE` was sent without receiving a confirmed `ok` reply.
    dispatched: bool,
    last: serde_json::Value,
    error: String,
}

/// Deletes checked items in order; the caller holds the operation lock and
/// has run `check_delete_many`. `before` runs ahead of each item and may stop
/// the run. Returns the last result with `removed` totalled over every item,
/// or how many were confirmed, whether the next item was already sent, the
/// partial totals and the error that stopped it.
fn delete_in_order(
    serial: &str,
    generation: &str,
    revision: u32,
    node_ids: &[u32],
    before: &dyn Fn(usize) -> Result<(), String>,
) -> Result<serde_json::Value, DeleteFailure> {
    let (mut size, mut files, mut dirs) = (0_u64, 0_u64, 0_u64);
    let mut last = serde_json::Value::Null;
    for (done, (node_id, revision)) in node_ids.iter().zip(revision..).enumerate() {
        let mut dispatched = false;
        let step = (|| {
            before(done)?;
            let plan = with_catalog(serial, |catalog| catalog.prepare_delete(generation, revision, *node_id))?;
            let response = send_checked_delete(serial, generation, revision, &plan, &mut || {
                dispatched = true;
            });
            let raw = finish_delete(serial, &plan, response)?;
            serde_json::from_str::<serde_json::Value>(&raw).map_err(|_| "Invalid deletion result".to_string())
        })();
        match step {
            Ok(value) => {
                let removed = &value["removed"];
                size = size.saturating_add(removed["size"].as_u64().unwrap_or(0));
                files = files.saturating_add(removed["files"].as_u64().unwrap_or(0));
                dirs = dirs.saturating_add(removed["dirs"].as_u64().unwrap_or(0));
                last = value;
            }
            Err(error) => {
                last["removed"] = serde_json::json!({ "size": size, "files": files, "dirs": dirs });
                return Err(DeleteFailure { done, dispatched, last, error });
            }
        }
    }
    last["removed"] = serde_json::json!({ "size": size, "files": files, "dirs": dirs });
    Ok(last)
}

#[cfg(test)]
fn delete_in_order_with(
    serial: &str,
    generation: &str,
    revision: u32,
    node_ids: &[u32],
    before: &dyn Fn(usize) -> Result<(), String>,
    send: &dyn Fn(&str, &str, &mut dyn FnMut()) -> Result<String, String>,
) -> Result<serde_json::Value, DeleteFailure> {
    let (mut size, mut files, mut dirs) = (0_u64, 0_u64, 0_u64);
    let mut last = serde_json::Value::Null;
    for (done, (node_id, revision)) in node_ids.iter().zip(revision..).enumerate() {
        let mut dispatched = false;
        let step = (|| {
            before(done)?;
            let plan = with_catalog(serial, |catalog| catalog.prepare_delete(generation, revision, *node_id))?;
            let response = send(serial, &plan.path, &mut || {
                dispatched = true;
            });
            let raw = finish_delete(serial, &plan, response)?;
            serde_json::from_str::<serde_json::Value>(&raw).map_err(|_| "Invalid deletion result".to_string())
        })();
        match step {
            Ok(value) => {
                let removed = &value["removed"];
                size = size.saturating_add(removed["size"].as_u64().unwrap_or(0));
                files = files.saturating_add(removed["files"].as_u64().unwrap_or(0));
                dirs = dirs.saturating_add(removed["dirs"].as_u64().unwrap_or(0));
                last = value;
            }
            Err(error) => {
                last["removed"] = serde_json::json!({ "size": size, "files": files, "dirs": dirs });
                return Err(DeleteFailure { done, dispatched, last, error });
            }
        }
    }
    last["removed"] = serde_json::json!({ "size": size, "files": files, "dirs": dirs });
    Ok(last)
}

/// Applies a delete result to `serial`'s scan. A failure discards only that
/// phone's scan; other phones keep working.
fn finish_delete(
    serial: &str,
    plan: &scan_store::DeletePlan,
    response: Result<String, String>,
) -> Result<String, String> {
    let mut stores = scan_stores()?;
    let mut slot = stores.remove(serial);
    let result = scan_store::finish_delete(&mut slot, plan, response);
    if let Some(catalog) = slot {
        stores.insert(serial.to_string(), catalog);
    } else {
        drop(stores);
        scan_history::clear_comparison(serial);
    }
    result
}

#[tauri::command(async)]
async fn export_file(
    app: tauri::AppHandle,
    serial: String,
    generation: String,
    revision: u32,
    node_id: u32,
    export_id: String,
    on_progress: Channel<ExportProgress>,
) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    export::validate_export_id(&export_id)?;
    // Snapshot both bindings under their locks before touching any resource.
    // The export deliberately does not hold the operation lock: it mutates no
    // shared state, and the documented recheck points carry its correctness.
    let (plan, binding) = {
        let stores = scan_stores()?;
        let catalog = stores.get(&serial).ok_or(NO_SCAN_FOR_DEVICE)?;
        let plan = catalog.prepare_export(&generation, revision, node_id)?;
        let connection = active_connection(&serial)?;
        (
            plan,
            export::SessionBinding {
                token: connection.token,
                serial: connection.serial,
                address: connection.address,
                read_only: connection.read_only,
            },
        )
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress_pending = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE_EXPORTS.lock().map_err(|_| "Export state is unavailable")?;
        if active.contains_key(&export_id) {
            return Err("Invalid export identifier".into());
        }
        active.insert(export_id.clone(), export::ActiveExport {
            cancelled: cancelled.clone(),
            progress_pending: progress_pending.clone(),
            socket: None,
        });
    }
    let _registration = ExportRegistration(export_id.clone());
    if cancelled.load(Ordering::SeqCst) {
        return Err("Export cancelled".into());
    }
    // Rust owns the destination: the native save picker suggests the scanned
    // file's name and the frontend never sends a path. A user-dismissed
    // picker aborts cleanly before any staging resource exists.
    let suggested = plan.name.clone();
    let dialog_app = app.clone();
    let destination = tauri::async_runtime::spawn_blocking(move || {
        let dialog = dialog_app.dialog().file().set_file_name(&suggested);
        let dialog = match export::extension_filter(&suggested) {
            Some((label, extensions)) => {
                let extensions: Vec<&str> = extensions.iter().map(String::as_str).collect();
                dialog.add_filter(&label, &extensions)
            }
            None => dialog,
        };
        dialog.blocking_save_file()
    })
    .await
    .map_err(|e| format!("Cannot open the save dialog: {e}"))?;
    let Some(file_path) = destination else {
        return Err("Export cancelled".into());
    };
    let destination = export::destination_path(file_path)?;
    if cancelled.load(Ordering::SeqCst) {
        return Err("Export cancelled".into());
    }
    let recheck = || {
        let current = session_connection(&binding.serial)?;
        export::binding_matches(current.as_ref(), &binding)?;
        with_catalog(&binding.serial, |catalog| catalog.require_scope(&plan.generation, plan.revision))
    };
    let result = export::run_export(
        destination,
        &plan,
        &binding,
        &export_id,
        &cancelled,
        &progress_pending,
        &|progress| {
            on_progress
                .send(progress)
                .map_err(|e| format!("Cannot deliver export progress: {e}"))
        },
        &recheck,
    );
    if cancelled.load(Ordering::SeqCst) {
        Err("Export cancelled".into())
    } else {
        result
    }
}

/// The most files one bulk export accepts; matches `MAX_BULK_EXPORT` in the frontend.
const MAX_BULK_EXPORT: usize = 1000;

/// Saves the selected files into one folder the user picks. Like
/// `export_file`, Rust owns the picker and every destination name, the
/// frontend sends only node IDs, and the operation lock is not held.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
async fn export_files(
    app: tauri::AppHandle,
    serial: String,
    generation: String,
    revision: u32,
    node_ids: Vec<u32>,
    export_id: String,
    on_progress: Channel<ExportProgress>,
) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    export::validate_export_id(&export_id)?;
    if node_ids.is_empty() || node_ids.len() > MAX_BULK_EXPORT {
        return Err(format!("Select between 1 and {MAX_BULK_EXPORT} files to save."));
    }
    if node_ids.iter().collect::<std::collections::BTreeSet<_>>().len() != node_ids.len() {
        return Err("The selection lists a file twice.".into());
    }
    let (plans, binding) = {
        let stores = scan_stores()?;
        let catalog = stores.get(&serial).ok_or(NO_SCAN_FOR_DEVICE)?;
        let plans = node_ids
            .iter()
            .map(|&id| catalog.prepare_export(&generation, revision, id))
            .collect::<Result<Vec<_>, _>>()?;
        let connection = active_connection(&serial)?;
        (
            plans,
            export::SessionBinding {
                token: connection.token,
                serial: connection.serial,
                address: connection.address,
                read_only: connection.read_only,
            },
        )
    };
    if binding.read_only {
        return Err("Export is unavailable in read-only root sessions; scan in normal mode instead.".into());
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress_pending = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE_EXPORTS.lock().map_err(|_| "Export state is unavailable")?;
        if active.contains_key(&export_id) {
            return Err("Invalid export identifier".into());
        }
        active.insert(export_id.clone(), export::ActiveExport {
            cancelled: cancelled.clone(),
            progress_pending: progress_pending.clone(),
            socket: None,
        });
    }
    let _registration = ExportRegistration(export_id.clone());
    let dialog_app = app.clone();
    let folder = tauri::async_runtime::spawn_blocking(move || {
        dialog_app.dialog().file().set_title("Save selected files into").blocking_pick_folder()
    })
    .await
    .map_err(|e| format!("Cannot open the folder dialog: {e}"))?;
    let Some(folder) = folder else {
        return Err("Export cancelled".into());
    };
    let folder = export::destination_path(folder)?;
    if cancelled.load(Ordering::SeqCst) {
        return Err("Export cancelled".into());
    }
    let recheck = || {
        let current = session_connection(&binding.serial)?;
        export::binding_matches(current.as_ref(), &binding)?;
        with_catalog(&binding.serial, |catalog| catalog.require_scope(&generation, revision))
    };
    export::run_bulk_export(
        &folder,
        &plans,
        &binding,
        &export_id,
        &cancelled,
        &progress_pending,
        &|progress| {
            on_progress
                .send(progress)
                .map_err(|e| format!("Cannot deliver export progress: {e}"))
        },
        &recheck,
    )
}

/// What the user last dropped onto the window, kept on the Rust side so the
/// page can only ever upload what was actually dropped (#292).
struct DroppedPaths {
    at: std::time::Instant,
    paths: Vec<std::path::PathBuf>,
}
static LAST_DROP: Mutex<Option<DroppedPaths>> = Mutex::new(None);
/// A drop the page has not claimed by then is forgotten.
const DROP_CLAIM_WINDOW: Duration = Duration::from_secs(30);

fn remember_drop(paths: &[std::path::PathBuf]) {
    if let Ok(mut last) = LAST_DROP.lock() {
        *last = Some(DroppedPaths { at: std::time::Instant::now(), paths: paths.to_vec() });
    }
}

/// Takes the last drop, once. A stale or already-claimed drop is refused.
fn claim_drop() -> Result<Vec<std::path::PathBuf>, String> {
    let dropped = LAST_DROP.lock().map_err(|_| "Upload state is unavailable")?.take();
    match dropped {
        Some(dropped) if dropped.at.elapsed() <= DROP_CLAIM_WINDOW && !dropped.paths.is_empty() => Ok(dropped.paths),
        _ => Err("Drop the files onto the folder again.".into()),
    }
}

/// Which webview reported a drag position: each counts it differently.
#[derive(Clone, Copy, PartialEq, Debug)]
enum DragPlatform {
    Mac,
    Windows,
    Linux,
}

const DRAG_PLATFORM: DragPlatform = if cfg!(target_os = "macos") {
    DragPlatform::Mac
} else if cfg!(windows) {
    DragPlatform::Windows
} else {
    DragPlatform::Linux
};

/// Converts a native drag position into page (CSS) pixels where the platform
/// allows. Tauri labels every position physical, but only WebView2 (Windows)
/// sends physical pixels from the page's corner; WebKitGTK (Linux) sends CSS
/// pixels. WKWebView (macOS) sends points measured from the top of the window
/// frame, title bar included; the page takes that off itself (see DragPoint).
fn drag_point_to_page(platform: DragPlatform, x: f64, y: f64, scale: f64) -> (f64, f64) {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    match platform {
        DragPlatform::Windows => (x / scale, y / scale),
        DragPlatform::Mac | DragPlatform::Linux => (x, y),
    }
}

/// A drag over the window in page pixels, so the page can find the folder
/// row under the pointer. It never carries the dragged paths.
#[derive(Clone, serde::Serialize)]
struct DragPoint {
    kind: &'static str,
    x: f64,
    y: f64,
    /// macOS only: the window's height in CSS pixels, title bar included. The
    /// page is shorter by the title bar, which is taken off `y`. (tao reports
    /// the window and its content as the same size, so Rust cannot.)
    frame_height: Option<f64>,
}

fn send_drag_point(window: &tauri::Window, drag: &tauri::DragDropEvent) {
    use tauri::Emitter;
    let (kind, position) = match drag {
        tauri::DragDropEvent::Enter { position, .. } => ("enter", Some(position)),
        tauri::DragDropEvent::Over { position } => ("over", Some(position)),
        tauri::DragDropEvent::Drop { position, .. } => ("drop", Some(position)),
        _ => ("leave", None),
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let (x, y) = position.map_or((0.0, 0.0), |position| drag_point_to_page(DRAG_PLATFORM, position.x, position.y, scale));
    let frame_height = (DRAG_PLATFORM == DragPlatform::Mac)
        .then(|| window.inner_size().ok().map(|size| f64::from(size.height) / scale))
        .flatten();
    let _ = window.emit(DRAG_POINT_EVENT, DragPoint { kind, x, y, frame_height });
}

/// The event the page listens to for drags over the window.
const DRAG_POINT_EVENT: &str = "socketsweep://drag";

/// Where the files of one upload come from.
enum UploadSource {
    /// The native picker, for files or for one or more folders.
    Pick { folders: bool },
    /// What was just dropped onto the window.
    Drop,
}

/// Uploads files and folders from the computer into a scanned phone folder
/// (#204, #292). Like an export, Rust owns the picker, the dropped paths and
/// the phone path; the frontend sends only the folder's node ID. The
/// operation lock is not held: the phone refuses existing names itself, and
/// the scan is unchanged.
#[allow(clippy::too_many_arguments)]
async fn upload_into(
    app: tauri::AppHandle,
    serial: String,
    generation: String,
    revision: u32,
    node_id: u32,
    upload_id: String,
    on_progress: Channel<ExportProgress>,
    source: UploadSource,
) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    export::validate_export_id(&upload_id)?;
    // A drop is claimed first, so a refused upload never leaves it for later.
    let dropped = match source {
        UploadSource::Drop => Some(claim_drop()?),
        UploadSource::Pick { .. } => None,
    };
    let (plan, binding, upload_folders) = {
        let stores = scan_stores()?;
        let catalog = stores.get(&serial).ok_or(NO_SCAN_FOR_DEVICE)?;
        let plan = catalog.prepare_upload(&generation, revision, node_id)?;
        let connection = active_connection(&serial)?;
        (
            plan,
            export::SessionBinding {
                token: connection.token,
                serial: connection.serial,
                address: connection.address,
                read_only: connection.read_only,
            },
            connection.upload_folders,
        )
    };
    if binding.read_only {
        return Err("Upload is unavailable in read-only root sessions; scan in normal mode instead.".into());
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress_pending = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE_EXPORTS.lock().map_err(|_| "Upload state is unavailable")?;
        if active.contains_key(&upload_id) {
            return Err("Invalid upload identifier".into());
        }
        active.insert(upload_id.clone(), export::ActiveExport {
            cancelled: cancelled.clone(),
            progress_pending: progress_pending.clone(),
            socket: None,
        });
    }
    let _registration = ExportRegistration(upload_id.clone());
    let paths = match (source, dropped) {
        (_, Some(paths)) => paths,
        (UploadSource::Pick { folders }, None) => {
            let dialog_app = app.clone();
            let picked = tauri::async_runtime::spawn_blocking(move || {
                let dialog = dialog_app.dialog().file().set_title("Upload to the phone");
                if folders { dialog.blocking_pick_folders() } else { dialog.blocking_pick_files() }
            })
            .await
            .map_err(|e| format!("Cannot open the file dialog: {e}"))?;
            let Some(picked) = picked else {
                return Err(upload::CANCELLED.into());
            };
            picked
                .into_iter()
                .map(|path| path.into_path().map_err(|error| format!("Cannot resolve a chosen file: {error}")))
                .collect::<Result<Vec<_>, _>>()?
        }
        (UploadSource::Drop, None) => unreachable!("a drop is claimed above"),
    };
    if paths.len() > upload::MAX_UPLOAD_FILES {
        return Err(format!("Choose at most {} files to upload at once.", upload::MAX_UPLOAD_FILES));
    }
    let recheck = || {
        let current = session_connection(&binding.serial)?;
        export::binding_matches(current.as_ref(), &binding)?;
        with_catalog(&binding.serial, |catalog| catalog.require_scope(&plan.generation, plan.revision))
    };
    let result = upload::run_upload(
        &plan,
        &paths,
        &binding,
        upload_folders,
        &upload_id,
        &cancelled,
        &progress_pending,
        &|progress| {
            on_progress
                .send(progress)
                .map_err(|e| format!("Cannot deliver upload progress: {e}"))
        },
        &recheck,
    );
    // Even partial, cancelled, or failed uploads may have written into the
    // folder; invalidate it and every ancestor until the next scan.
    if !paths.is_empty() {
        if let Ok(mut stores) = scan_stores() {
            if let Some(catalog) = stores.get_mut(&binding.serial) {
                if catalog.require_scope(&plan.generation, plan.revision).is_ok() {
                    catalog.mark_upload_dirty(node_id);
                }
            }
        }
    }
    if cancelled.load(Ordering::SeqCst) && result.is_err() {
        Err(upload::CANCELLED.into())
    } else {
        result
    }
}

/// Uploads files, or with `folders` whole folders, that the user picks.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
async fn upload_files(
    app: tauri::AppHandle,
    serial: String,
    generation: String,
    revision: u32,
    node_id: u32,
    upload_id: String,
    folders: bool,
    on_progress: Channel<ExportProgress>,
) -> Result<String, String> {
    upload_into(app, serial, generation, revision, node_id, upload_id, on_progress, UploadSource::Pick { folders }).await
}

/// Uploads what the user just dropped onto the window into a scanned folder.
#[tauri::command(async)]
async fn upload_dropped(
    app: tauri::AppHandle,
    serial: String,
    generation: String,
    revision: u32,
    node_id: u32,
    upload_id: String,
    on_progress: Channel<ExportProgress>,
) -> Result<String, String> {
    upload_into(app, serial, generation, revision, node_id, upload_id, on_progress, UploadSource::Drop).await
}

/// Saves the selected files into a folder the user picks, checks each copy
/// against the phone, then deletes only the files whose copy matched (#272).
/// Saving holds no operation lock, like an export; deleting takes it and
/// rechecks the selection first. Once the folder is chosen the result always
/// reports what was archived and what stayed, even when the run stopped.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
async fn archive_files(
    app: tauri::AppHandle,
    serial: String,
    generation: String,
    revision: u32,
    node_ids: Vec<u32>,
    archive_id: String,
    on_progress: Channel<ExportProgress>,
) -> Result<String, String> {
    use tauri_plugin_dialog::DialogExt;
    export::validate_export_id(&archive_id)?;
    if node_ids.is_empty() || node_ids.len() > MAX_BULK_EXPORT.min(MAX_BULK_DELETE) {
        return Err(format!("Select between 1 and {MAX_BULK_EXPORT} files to archive."));
    }
    let (items, binding) = {
        let stores = scan_stores()?;
        let catalog = stores.get(&serial).ok_or(NO_SCAN_FOR_DEVICE)?;
        // Refuse up front anything that could be saved but never deleted.
        catalog.check_delete_many(&generation, revision, &node_ids)?;
        let items = node_ids
            .iter()
            .map(|&id| catalog.prepare_export(&generation, revision, id).map(|plan| archive::Item { id, plan }))
            .collect::<Result<Vec<_>, _>>()?;
        let connection = active_connection(&serial)?;
        (
            items,
            export::SessionBinding {
                token: connection.token,
                serial: connection.serial,
                address: connection.address,
                read_only: connection.read_only,
            },
        )
    };
    if binding.read_only {
        return Err("Archive is available in normal-mode scans only.".into());
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress_pending = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE_EXPORTS.lock().map_err(|_| "Archive state is unavailable")?;
        if active.contains_key(&archive_id) {
            return Err("Invalid archive identifier".into());
        }
        active.insert(archive_id.clone(), export::ActiveExport {
            cancelled: cancelled.clone(),
            progress_pending: progress_pending.clone(),
            socket: None,
        });
    }
    let _registration = ExportRegistration(archive_id.clone());
    let dialog_app = app.clone();
    let folder = tauri::async_runtime::spawn_blocking(move || {
        dialog_app.dialog().file().set_title("Archive selected files into").blocking_pick_folder()
    })
    .await
    .map_err(|e| format!("Cannot open the folder dialog: {e}"))?;
    let Some(folder) = folder else {
        return Err(archive::CANCELLED.into());
    };
    let folder = export::destination_path(folder)?;
    if cancelled.load(Ordering::SeqCst) {
        return Err(archive::CANCELLED.into());
    }
    let send = |progress: ExportProgress| {
        on_progress
            .send(progress)
            .map_err(|e| format!("Cannot deliver archive progress: {e}"))
    };
    let recheck = || {
        let current = session_connection(&binding.serial)?;
        export::binding_matches(current.as_ref(), &binding)?;
        with_catalog(&binding.serial, |catalog| catalog.require_scope(&generation, revision))
    };
    let checked = archive::save_and_check(
        &folder, &items, &binding, &archive_id, &cancelled, &progress_pending, &send, &recheck,
    )?;
    let mut kept = checked.kept;
    let mut stopped = checked.stopped;
    let mut archived: Vec<(usize, export::Saved)> = Vec::new();
    let mut unknown: Vec<(usize, export::Saved, String)> = Vec::new();
    let mut deletion = serde_json::Value::Null;
    let mut scan_lost = false;
    if !checked.verified.is_empty() {
        lock_operation!(&serial);
        let ids: Vec<u32> = checked.verified.iter().map(|(index, _)| items[*index].id).collect();
        let ready = recheck().and_then(|()| {
            with_catalog(&serial, |catalog| catalog.check_delete_many(&generation, revision, &ids))
        });
        let count = ids.len() as u32;
        let before = |done: usize| {
            if cancelled.load(Ordering::SeqCst) {
                return Err(archive::CANCELLED.to_string());
            }
            progress_pending.store(false, Ordering::SeqCst);
            send(ExportProgress {
                export_id: archive_id.clone(),
                stage: "deleting",
                bytes_copied: done as u64,
                total_bytes: u64::from(count),
                item: Some(done as u32 + 1),
                items: Some(count),
            })
        };
        let outcome = match ready {
            Ok(()) => delete_in_order(&serial, &generation, revision, &ids, &before),
            Err(error) => Err(DeleteFailure { done: 0, dispatched: false, last: serde_json::Value::Null, error }),
        };
        let (deleted, in_flight_unknown) = match outcome {
            Ok(value) => {
                deletion = value;
                (ids.len(), false)
            }
            Err(failure) => {
                deletion = failure.last;
                let error = if cancelled.load(Ordering::SeqCst) && !failure.dispatched { archive::CANCELLED.to_string() } else { failure.error };
                // A failed DELETE discards the scan; a refusal before it does not.
                scan_lost = failure.dispatched
                    || with_catalog(&serial, |catalog| catalog.require_scope(&generation, revision + failure.done as u32)).is_err();
                stopped = Some(error.clone());
                (failure.done, failure.dispatched)
            }
        };
        for (position, (index, file)) in checked.verified.into_iter().enumerate() {
            if position < deleted {
                archived.push((index, file));
            } else if in_flight_unknown && position == deleted {
                let reason = match &stopped {
                    Some(error) => format!("Deletion could not be confirmed: {error}"),
                    None => "Deletion could not be confirmed".into(),
                };
                unknown.push((index, file, reason));
            } else {
                let reason = match &stopped {
                    Some(error) => format!("Copied and checked, but not deleted: {error}"),
                    None => "Copied and checked, but not deleted".into(),
                };
                kept.push(archive::Kept { index, reason, copy: Some(file.path) });
            }
        }
        kept.sort_by_key(|kept| kept.index);
    }
    let caveat = archived.iter().find_map(|(_, file)| file.caveat.clone());
    let summary = if scan_lost || archived.is_empty() { serde_json::Value::Null } else { deletion["summary"].take() };
    let removed = if deletion["removed"].is_object() {
        deletion["removed"].take()
    } else {
        serde_json::json!({ "size": 0, "files": 0, "dirs": 0 })
    };
    Ok(serde_json::json!({
        "status": "archived",
        "folder": folder.display().to_string(),
        "count": items.len(),
        "archived": archived.iter().map(|(index, file)| {
            let mut value = file.json();
            value["source"] = items[*index].plan.path.clone().into();
            value
        }).collect::<Vec<_>>(),
        "kept": kept.iter().map(|kept| serde_json::json!({
            "source": items[kept.index].plan.path,
            "size": items[kept.index].plan.size,
            "reason": kept.reason,
            "copy": kept.copy,
        })).collect::<Vec<_>>(),
        "unknown": unknown.iter().map(|(index, file, reason)| serde_json::json!({
            "source": items[*index].plan.path,
            "size": items[*index].plan.size,
            "reason": reason,
            "copy": file.path,
        })).collect::<Vec<_>>(),
        "removed": removed,
        "summary": summary,
        "stopped": stopped,
        "cancelled": checked.cancelled || stopped.as_deref() == Some(archive::CANCELLED),
        "scan_lost": scan_lost,
        "caveat": caveat,
    })
    .to_string())
}

/// Checks the current scan for identical files (#271). Like an export it is
/// read-only and holds no operation lock; Cancel and progress acknowledgement
/// reuse the export registry under the same kind of job ID. The result is
/// kept with the scan, so a rescan discards it.
#[tauri::command(async)]
fn find_duplicates(
    serial: String,
    generation: String,
    revision: u32,
    job_id: String,
    on_progress: Channel<duplicates::DuplicateProgress>,
) -> Result<String, String> {
    export::validate_export_id(&job_id)?;
    let (candidates, binding) = {
        let stores = scan_stores()?;
        let catalog = stores.get(&serial).ok_or(NO_SCAN_FOR_DEVICE)?;
        let candidates = catalog.duplicate_candidates(&generation, revision)?;
        let connection = active_connection(&serial)?;
        (
            candidates,
            export::SessionBinding {
                token: connection.token,
                serial: connection.serial,
                address: connection.address,
                read_only: connection.read_only,
            },
        )
    };
    let cancelled = Arc::new(AtomicBool::new(false));
    let progress_pending = Arc::new(AtomicBool::new(false));
    {
        let mut active = ACTIVE_EXPORTS.lock().map_err(|_| "Duplicate check state is unavailable")?;
        if active.contains_key(&job_id) {
            return Err("Invalid duplicate check identifier".into());
        }
        active.insert(job_id.clone(), export::ActiveExport {
            cancelled: cancelled.clone(),
            progress_pending: progress_pending.clone(),
            socket: None,
        });
    }
    let _registration = ExportRegistration(job_id.clone());
    let set = duplicates::find(
        candidates,
        &binding,
        &job_id,
        &cancelled,
        &progress_pending,
        &|progress| {
            on_progress
                .send(progress)
                .map_err(|e| format!("Cannot deliver duplicate check progress: {e}"))
        },
        &|id| with_catalog(&serial, |catalog| catalog.live_path(&generation, id)),
    );
    let set = if cancelled.load(Ordering::SeqCst) { Err(duplicates::CANCELLED.to_string()) } else { set }?;
    export::binding_matches(session_connection(&serial)?.as_ref(), &binding)?;
    let mut stores = scan_stores()?;
    let catalog = stores.get_mut(&serial).ok_or(NO_SCAN_FOR_DEVICE)?;
    catalog.store_duplicates(&generation, set)?;
    catalog.duplicates_json(&generation, revision, 0)
}

/// One page of the scan's last duplicate check; `checked` is false before one.
#[tauri::command(async)]
fn get_duplicates(serial: String, generation: String, revision: u32, skip: u32) -> Result<String, String> {
    with_catalog(&serial, |catalog| catalog.duplicates_json(&generation, revision, skip))
}

#[tauri::command(async)]
fn cancel_export(export_id: String) -> Result<(), String> {
    let active = ACTIVE_EXPORTS
        .lock()
        .map_err(|_| "Export state is unavailable")?;
    if let Some(export) = active.get(&export_id) {
        export.cancel();
    }
    Ok(())
}

#[tauri::command(async)]
fn acknowledge_export_progress(export_id: String) -> Result<(), String> {
    let active = ACTIVE_EXPORTS
        .lock()
        .map_err(|_| "Export state is unavailable")?;
    if let Some(export) = active.get(&export_id) {
        export.progress_pending.store(false, Ordering::SeqCst);
    }
    Ok(())
}

// ── Tauri entry point ───────────────────────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            #[cfg(all(windows, feature = "msix-history-test"))]
            msix_history_test::run(app.handle())?;
            if let Ok(adb) = get_bundled_binary(app.handle(), "adb") {
                devices::start_server(adb);
            }
            #[cfg(any(windows, target_os = "linux"))]
            for window in app.webview_windows().values() {
                page_crash::reload_on_crash(window);
            }
            Ok(())
        });
    // WebKit leaves a blank window when its page process crashes, while the
    // phones' sessions keep running. Reload, so the new page adopts them.
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|webview| {
        if let Err(error) = webview.reload() {
            eprintln!("Cannot reload the window after its page crashed: {error}");
        }
    });
    builder
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::DragDrop(drag) = event {
                if let tauri::DragDropEvent::Drop { paths, .. } = drag {
                    remember_drop(paths);
                }
                send_drag_point(window, drag);
            }
        })
        .invoke_handler(tauri::generate_handler![
            check_adb,
            open_project_support,
            list_devices,
            watch_devices,
            init_daemon,
            run_scan,
            cancel_scan,
            acknowledge_scan_progress,
            ping_daemon,
            stop_daemon,
            adopt_sessions,
            delete_item,
            delete_items,
            export_file,
            export_files,
            upload_files,
            upload_dropped,
            archive_files,
            find_duplicates,
            get_duplicates,
            cancel_export,
            acknowledge_export_progress,
            get_scan_view,
            get_scan_node,
            get_largest_files,
            get_file_types,
            get_app_usage,
            get_search_results,
            get_cleanup,
            get_scan_comparison,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                APP_SHUTDOWN.begin();
                device_watch::stop();
                cancel_orphaned_transfers();
                clear_sessions();
                APP_SHUTDOWN.wait_for_in_flight(Duration::from_secs(5));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Empties the session registry and scan when a test ends, even on panic.
    /// Hold `TEST_GLOBALS` while using it: the registry is process-wide.
    pub(crate) struct SessionsReset;
    impl Drop for SessionsReset {
        fn drop(&mut self) {
            if let Ok(mut sessions) = SESSIONS.lock() { sessions.clear(); }
            invalidate_all_scans();
        }
    }

    pub(crate) fn fixture(serial: &str, hardware: Option<&str>) -> session::Session {
        session::Session::test_session_for(serial, hardware)
    }


    #[test]
    fn drag_points_become_page_pixels_on_each_platform() {
        assert_eq!(drag_point_to_page(DragPlatform::Windows, 600.0, 300.0, 2.0), (300.0, 150.0));
        assert_eq!(drag_point_to_page(DragPlatform::Linux, 600.0, 300.0, 2.0), (600.0, 300.0));
        // macOS points stay as they are; the page takes off the title bar.
        assert_eq!(drag_point_to_page(DragPlatform::Mac, 476.0, 473.0, 2.0), (476.0, 473.0));
        assert_eq!(drag_point_to_page(DragPlatform::Windows, 10.0, 20.0, 0.0), (10.0, 20.0));
    }

    #[test]
    fn a_drop_is_claimed_once_and_only_while_fresh() {
        let _globals = TEST_GLOBALS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(claim_drop().unwrap_err(), "Drop the files onto the folder again.");
        let dropped = vec![std::path::PathBuf::from("/tmp/a.jpg"), std::path::PathBuf::from("/tmp/Trip")];
        remember_drop(&dropped);
        assert_eq!(claim_drop().unwrap(), dropped);
        assert!(claim_drop().is_err(), "a drop is used once");
        remember_drop(&dropped);
        let stale = std::time::Instant::now().checked_sub(DROP_CLAIM_WINDOW + Duration::from_secs(1));
        if let Some(stale) = stale {
            LAST_DROP.lock().unwrap().as_mut().unwrap().at = stale;
            assert!(claim_drop().is_err(), "a stale drop is forgotten");
        }
        let _ = LAST_DROP.lock().unwrap().take();
        remember_drop(&[]);
        assert!(claim_drop().is_err(), "an empty drop uploads nothing");
    }
    #[test]
    fn connecting_refuses_a_live_session_and_replaces_a_dead_one() {
        let _operation = TEST_GLOBALS.lock().unwrap();
        let _reset = SessionsReset;
        publish_session("phone".into(), fixture("phone", None)).unwrap();
        publish_session("other".into(), fixture("other", None)).unwrap();
        let error = prepare_session_slot("phone", |_| Ok(())).unwrap_err();
        assert!(error.contains("already connected"), "{error}");
        assert!(sessions().unwrap().contains_key("phone"));
        // A session whose daemon no longer answers is torn down, and only it.
        prepare_session_slot("phone", |_| Err("Connection refused".into())).unwrap();
        assert!(!sessions().unwrap().contains_key("phone"));
        assert!(sessions().unwrap().contains_key("other"));
        // A duplicate that slipped in while the new session started is refused.
        assert!(publish_session("other".into(), fixture("other", None)).is_err());
    }

    #[test]
    fn the_same_phone_cannot_connect_twice_under_different_serials() {
        let _operation = TEST_GLOBALS.lock().unwrap();
        let _reset = SessionsReset;
        publish_session("R5CX123".into(), fixture("R5CX123", Some("R5CX123"))).unwrap();
        let wifi = "192.168.1.20:5555";
        let error = require_new_hardware(&sessions().unwrap(), wifi, Some("R5CX123")).unwrap_err();
        assert!(error.contains("R5CX123"), "{error}");
        assert!(publish_session(wifi.into(), fixture(wifi, Some("R5CX123"))).is_err());
        // Other phones, and phones that report no hardware serial, connect.
        publish_session("emulator-5554".into(), fixture("emulator-5554", None)).unwrap();
        publish_session("emulator-5556".into(), fixture("emulator-5556", None)).unwrap();
        publish_session("pixel".into(), fixture("pixel", Some("PIXEL1"))).unwrap();
        // Reconnecting a serial is not a duplicate of itself.
        assert!(require_new_hardware(&sessions().unwrap(), "pixel", Some("PIXEL1")).is_ok());
        assert_eq!(sessions().unwrap().len(), 4);
    }

    #[test]
    fn operation_locks_are_per_phone_and_never_replaced() {
        let a = operation_lock("lock-phone-a").unwrap();
        assert!(Arc::ptr_eq(&a, &operation_lock("lock-phone-a").unwrap()));
        let held = a.lock().unwrap();
        // Another phone's ping, scan or stop does not wait for this one.
        assert!(operation_lock("lock-phone-b").unwrap().try_lock().is_ok());
        assert!(operation_lock("lock-phone-a").unwrap().try_lock().is_err());
        drop(held);
    }

    #[test]
    fn session_count_is_capped() {
        let _operation = TEST_GLOBALS.lock().unwrap();
        let _reset = SessionsReset;
        for index in 0..MAX_CONCURRENT_SESSIONS {
            let serial = format!("phone-{index}");
            prepare_session_slot(&serial, |_| unreachable!()).unwrap();
            publish_session(serial.clone(), fixture(&serial, None)).unwrap();
        }
        let error = prepare_session_slot("one-more", |_| unreachable!()).unwrap_err();
        assert!(error.contains(&MAX_CONCURRENT_SESSIONS.to_string()), "{error}");
        assert!(publish_session("one-more".into(), fixture("one-more", None)).is_err());
        assert_eq!(sessions().unwrap().len(), MAX_CONCURRENT_SESSIONS);
    }

    #[test]
    fn root_access_is_explicit_and_verified_without_restarting_adbd() {
        assert_eq!(select_privilege(false, |_| panic!("Normal mode must not request root")).unwrap(), Privilege::Shell);
        assert_eq!(select_privilege(true, |args| {
            assert_eq!(args, ["shell", "id -u"]);
            Ok("0\n".into())
        }).unwrap(), Privilege::Shell);
        let mut calls = Vec::new();
        assert_eq!(select_privilege(true, |args| {
            calls.push(args.join(" "));
            Ok(if calls.len() == 1 { "2000\n" } else { "0\n" }.into())
        }).unwrap(), Privilege::Su);
        assert_eq!(calls, ["shell id -u", "shell su -c 'id -u'"]);
        assert!(select_privilege(true, |_| Ok("2000\n".into())).is_err());
        assert!(select_privilege(true, |_| Err("permission denied".into())).is_err());
    }

    #[test]
    fn checked_delete_capability_requires_explicit_advertisement() {
        for (suffix, expected) in [("", None), (",\"checked_delete_v1\":false", Some(false)), (",\"checked_delete_v1\":true", Some(true))] {
            let response = format!("{{\"status\":\"ok\",\"protocol_version\":6,\"scan_stream_version\":2,\"uid\":2000,\"read_only\":false{suffix}}}");
            assert_eq!(require_handshake(&response, false).unwrap().checked_delete_v1, expected);
        }
    }

    #[test]
    fn folder_upload_capability_requires_explicit_advertisement() {
        for (suffix, expected) in [("", None), (",\"upload_folders\":false", Some(false)), (",\"upload_folders\":true", Some(true))] {
            let response = format!("{{\"status\":\"ok\",\"protocol_version\":6,\"scan_stream_version\":2,\"uid\":2000,\"read_only\":false{suffix}}}");
            assert_eq!(require_handshake(&response, false).unwrap().upload_folders, expected);
        }
    }

    #[test]
    fn root_handshake_rejects_wrong_uid_writable_daemon_and_old_protocol() {
        let response = |version, uid, read_only| format!("{{\"status\":\"ok\",\"protocol_version\":{version},\"scan_stream_version\":2,\"uid\":{uid},\"read_only\":{read_only}}}");
        assert!(require_handshake(&response(6, 0, true), true).is_ok());
        assert!(require_handshake(&response(6, 2000, false), false).is_ok());
        assert!(require_handshake(&response(6, 0, true), false).is_ok());
        assert!(require_handshake(&response(6, 2000, true), true).is_err());
        assert!(require_handshake(&response(6, 0, false), true).is_err());
        assert!(require_handshake(&response(6, 0, false), false).is_err());
        // Upload (PUT) requires protocol 6; older daemons are stale.
        assert!(require_handshake(&response(5, 0, true), true).is_err());
        assert!(require_handshake(&response(3, 0, true), true).is_err());
        assert!(require_handshake(&response(2, 0, true), true).is_err());
        assert!(require_handshake("{\"status\":\"ok\",\"protocol_version\":5}", true).is_err());
        assert!(require_handshake("{\"status\":\"ok\",\"protocol_version\":5,\"uid\":2000,\"read_only\":false}", false).is_err());
    }

    #[test]
    fn su_wraps_the_complete_shell_command_without_exposing_its_quotes() {
        let command = "pkill -f '[s]ocketsweep_daemon' || true";
        assert_eq!(device_shell_command(Privilege::Shell, command), command);
        let wrapped = device_shell_command(Privilege::Su, command);
        assert_eq!(wrapped, "su -c 'pkill -f '\\''[s]ocketsweep_daemon'\\'' || true'");
    }

    #[test]
    fn paths_keep_their_exact_spaces() {
        assert_eq!(command_payload("DELETE /sdcard/ report ", "token").unwrap(),
            "AUTH token\nDELETE /sdcard/ report \n");
    }

    #[test]
    fn paths_with_protocol_delimiters_are_rejected() {
        for path in ["/sdcard/report\nother", "/sdcard/report\r", "/sdcard/report\0other"] {
            assert!(command_payload(&format!("DELETE {path}"), "token").is_err());
            assert!(command_payload(&format!("SCAN {path}"), "token").is_err());
        }
        assert!(command_payload(&"x".repeat(16 * 1024 + 1), "token").is_err());
    }

    #[test]
    fn random_identifiers_are_fresh_and_have_full_entropy() {
        let first = new_random_id().unwrap();
        let second = new_random_id().unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn shutdown_requires_the_actual_acknowledgement() {
        assert!(confirm_shutdown(r#"{"status":"ok","message":"shutting down"}"#).is_ok());
        for response in ["", "daemon already stopped", "{", "null", r#"{"status":"ok"}"#,
            r#"{"status":"ok","message":"pong"}"#, r#"{"status":"error","message":"Authentication failed"}"#] {
            assert!(confirm_shutdown(response).is_err(), "accepted {response}");
        }
    }

    #[test]
    fn daemon_errors_cannot_be_treated_as_success() {
        assert!(require_ok("{\"status\":\"ok\"}").is_ok());
        assert!(require_ok("{\"status\":\"error\",\"message\":\"Authentication failed\"}").is_err());
        assert!(require_ok("invalid").is_err());
    }

    #[test]
    fn cancellation_is_scoped_to_the_active_id_and_registration_cleans_up() {
        let _operation = TEST_GLOBALS.lock().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let scan = |serial: &str, cancelled: &Arc<AtomicBool>, pending: bool| ActiveScan {
            serial: serial.into(), cancelled: cancelled.clone(),
            progress_pending: Arc::new(AtomicBool::new(pending)), socket: None,
        };
        let pending = |id: &str| ACTIVE_SCANS.lock().unwrap()[id].progress_pending.load(Ordering::SeqCst);
        ACTIVE_SCANS.lock().unwrap().insert("current".into(), scan("phone-a", &cancelled, true));
        let registration = ScanRegistration("current".into());
        acknowledge_scan_progress("previous".into()).unwrap();
        assert!(pending("current"));
        acknowledge_scan_progress("current".into()).unwrap();
        assert!(!pending("current"));
        cancel_scan("previous".into()).unwrap();
        assert!(!cancelled.load(Ordering::SeqCst));
        cancel_scan("current".into()).unwrap();
        assert!(cancelled.load(Ordering::SeqCst));
        drop(registration);
        assert!(ACTIVE_SCANS.lock().unwrap().is_empty());
        // An old guard must not clear a newer scan registration.
        ACTIVE_SCANS.lock().unwrap().insert("next".into(), scan("phone-a", &cancelled, false));
        drop(ScanRegistration("current".into()));
        assert!(ACTIVE_SCANS.lock().unwrap().contains_key("next"));
        drop(ScanRegistration("next".into()));
        // Stopping one phone cancels only that phone's scans.
        let (a, b) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        ACTIVE_SCANS.lock().unwrap().insert("scan-a".into(), scan("phone-a", &a, false));
        ACTIVE_SCANS.lock().unwrap().insert("scan-b".into(), scan("phone-b", &b, false));
        let registrations = (ScanRegistration("scan-a".into()), ScanRegistration("scan-b".into()));
        cancel_scans_of("phone-a");
        assert!(a.load(Ordering::SeqCst) && !b.load(Ordering::SeqCst));
        drop(registrations);
        assert!(ACTIVE_SCANS.lock().unwrap().is_empty());
    }

    #[test]
    fn debug_builds_never_share_the_release_history_directory() {
        let release = std::path::PathBuf::from("/data/com.mathcuber.socketsweep");
        assert_eq!(data_directory_for_build(release.clone(), false), release);
        assert_eq!(
            data_directory_for_build(release, true),
            std::path::PathBuf::from("/data/com.mathcuber.socketsweep.dev")
        );
        // The dev configuration already has its own identifier.
        let dev = std::path::PathBuf::from("/data/com.mathcuber.socketsweep.dev");
        assert_eq!(data_directory_for_build(dev.clone(), true), dev);
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.dev.conf.json")).unwrap();
        let release_config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["identifier"], format!("{}.dev", release_config["identifier"].as_str().unwrap()));
    }

    #[test]
    fn small_command_responses_have_a_hard_byte_limit() {
        assert!(decode_daemon_response(vec![b'x'; MAX_COMMAND_RESPONSE_BYTES]).is_ok());
        assert!(decode_daemon_response(vec![b'x'; MAX_COMMAND_RESPONSE_BYTES + 1]).is_err());
    }

    #[test]
    fn small_command_deadline_cannot_be_extended_by_dripping_bytes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_write_timeout(Some(Duration::from_secs(1))).unwrap();
            // Each byte arrives before the inactivity timeout would expire.
            for _ in 0..40 {
                if socket.write_all(b"x").is_err() { break; }
                std::thread::sleep(Duration::from_millis(25));
            }
        });
        let start = std::time::Instant::now();
        assert!(daemon_command_at(address, "PING", &"a".repeat(64), Duration::from_millis(150)).is_err());
        assert!(start.elapsed() < Duration::from_millis(800));
        peer.join().unwrap();
    }

    #[test]
    fn invalid_filename_bytes_are_not_replaced() {
        assert!(decode_daemon_response(b"{\"path\":\"/sdcard/report\xff\"}".to_vec()).is_err());
        assert_eq!(decode_daemon_response("{\"path\":\"/sdcard/写真\"}\n".as_bytes().to_vec()).unwrap(),
            "{\"path\":\"/sdcard/写真\"}");
    }

    #[test]
    fn shutdown_rejects_new_and_late_sessions_and_waits_for_in_flight_inits() {
        let _globals = TEST_GLOBALS.lock().unwrap();
        let _sessions_reset = SessionsReset;
        static STATE: ShutdownState = ShutdownState::new();

        let guard = STATE.enter().unwrap();
        STATE.begin();
        assert!(STATE.enter().is_err(), "new init entered after shutdown");
        assert!(publish_session_with("late-serial".into(), fixture("late-serial", None), &STATE).is_err());
        assert!(!sessions().unwrap().contains_key("late-serial"));

        let waiter = std::thread::spawn(move || {
            let started = std::time::Instant::now();
            STATE.wait_for_in_flight(Duration::from_secs(2));
            started.elapsed()
        });
        std::thread::sleep(Duration::from_millis(60));
        drop(guard);
        let elapsed = waiter.join().unwrap();
        assert!(elapsed >= Duration::from_millis(40) && elapsed < Duration::from_secs(1), "{elapsed:?}");
    }

    #[test]
    fn delete_in_order_distinguishes_dispatched_failures_from_unsent_stops() {
        let _globals = TEST_GLOBALS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let serial = "delete-order-test";
        let make_catalog = || {
            let mut bytes = Vec::new();
            let push = |out: &mut Vec<u8>, kind: &str, data: serde_json::Value| {
                // Keep `type` before `data` to match the scan stream wire contract.
                let body = format!(r#"{{"type":"{kind}","data":{data}}}"#);
                out.extend_from_slice(&(body.len() as u32).to_be_bytes());
                out.extend_from_slice(body.as_bytes());
            };
            push(&mut bytes, "started", serde_json::json!({
                "stream_version": 2, "root": "/sdcard", "identity": true, "read_only": false
            }));
            push(&mut bytes, "entries", serde_json::json!({
                "entries": [
                    {"id": 0, "parent": null, "name": "sdcard", "kind": "directory", "size": 0, "mtime": 1, "mtime_nsec": 0, "dev": 1, "ino": 1, "counted": true},
                    {"id": 1, "parent": 0, "name": "a.jpg", "kind": "file", "size": 5, "mtime": 1, "mtime_nsec": 0, "dev": 1, "ino": 2, "counted": true},
                    {"id": 2, "parent": 0, "name": "b.jpg", "kind": "file", "size": 7, "mtime": 1, "mtime_nsec": 0, "dev": 1, "ino": 3, "counted": true},
                    {"id": 3, "parent": 0, "name": "c.jpg", "kind": "file", "size": 9, "mtime": 1, "mtime_nsec": 0, "dev": 1, "ino": 4, "counted": true}
                ]
            }));
            let wire_bytes = bytes.len();
            push(&mut bytes, "done", serde_json::json!({
                "total_files": 3, "total_dirs": 1, "total_size": 21,
                "errors": 0, "skipped": 0, "scan_time_ms": 1, "scan_threads": 1,
                "serialize_ms": 0, "send_ms": 0, "bytes_sent": wire_bytes,
                "unreadable_directories": {"ids": [], "omitted": 0}
            }));
            let response = scan_stream::read_checked(&mut std::io::Cursor::new(bytes), false, true, |_| Ok(())).unwrap();
            scan_store::Catalog::new(response, "gen-1".into()).for_device(serial.into())
        };

        // Case 1: first DELETE succeeds, second DELETE loses its reply after dispatch.
        use std::sync::atomic::AtomicUsize;
        scan_stores().unwrap().insert(serial.into(), make_catalog());
        let calls = AtomicUsize::new(0);
        let err = delete_in_order_with(serial, "gen-1", 0, &[1, 2, 3], &|_| Ok(()), &|_, _, on_dispatch| {
            on_dispatch();
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(r#"{"status":"ok","message":"deleted"}"#.into())
            } else {
                Err("connection lost".into())
            }
        }).err().expect("lost reply must fail");
        assert_eq!(err.done, 1);
        assert!(err.dispatched, "lost reply after sending DELETE must be marked dispatched");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "third item must never be attempted");
        assert!(!scan_stores().unwrap().contains_key(serial), "scan must be discarded");

        // Case 2: stopped by `before` ahead of the second DELETE -> not dispatched.
        scan_stores().unwrap().insert(serial.into(), make_catalog());
        let calls = AtomicUsize::new(0);
        let err = delete_in_order_with(serial, "gen-1", 0, &[1, 2, 3], &|done| {
            if done == 1 { Err(archive::CANCELLED.into()) } else { Ok(()) }
        }, &|_, _, on_dispatch| {
            on_dispatch();
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(r#"{"status":"ok","message":"deleted"}"#.into())
        }).err().expect("cancel must stop");
        assert_eq!(err.done, 1);
        assert!(!err.dispatched, "stop before sending DELETE must not be marked dispatched");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Case 3: connection fails before command bytes are sent -> not dispatched.
        scan_stores().unwrap().insert(serial.into(), make_catalog());
        let calls = AtomicUsize::new(0);
        let err = delete_in_order_with(serial, "gen-1", 0, &[1, 2, 3], &|_| Ok(()), &|_, _, on_dispatch| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                on_dispatch();
                Ok(r#"{"status":"ok","message":"deleted"}"#.into())
            } else {
                Err("Cannot connect to daemon".into())
            }
        }).err().expect("connect failure must stop");
        assert_eq!(err.done, 1);
        assert!(!err.dispatched, "failure before sending command bytes must not be marked dispatched");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(!scan_stores().unwrap().contains_key(serial), "scan must be discarded");
        scan_stores().unwrap().remove(serial);
        scan_history::clear_comparison(serial);
    }

    #[test]
    fn daemon_command_at_tracked_reports_dispatch_only_after_command_bytes_are_written() {
        // Connect failure to a closed port must not mark dispatch.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed_addr = closed.local_addr().unwrap();
        drop(closed);
        let mut dispatched = false;
        let err = daemon_command_at_tracked(closed_addr, "DELETE /sdcard/a", "token", Duration::from_millis(500), &mut || {
            dispatched = true;
        }).unwrap_err();
        assert!(err.starts_with("Cannot connect to daemon"), "{err}");
        assert!(!dispatched);

        // Once command bytes past AUTH are written, even an empty/aborted reply counts as dispatched.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 256];
            let _ = stream.read(&mut buf);
        });
        let mut dispatched = false;
        let result = daemon_command_at_tracked(addr, "DELETE /sdcard/a", "token", Duration::from_secs(2), &mut || {
            dispatched = true;
        });
        server.join().unwrap();
        assert!(dispatched, "command bytes written to daemon must mark dispatched");
        assert_eq!(result.unwrap(), "");
    }
}
