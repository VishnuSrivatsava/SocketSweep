use super::{owned_forwards, Session};
use crate::scan_stream::{self, Kind, SocketReader, NONE};
use crate::{
    adb_with_input_timeout, command_payload, confirm_shutdown, daemon_command_at, devices,
    new_random_id, require_ok,
};
use std::io::Write;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SERIAL: &str = "emulator-5554";
const DEADLINE: Duration = Duration::from_secs(10);
// Report fixed stage names rather than raw ADB commands, paths, or daemon replies.
type SmokeResult<T> = Result<T, &'static str>;

fn adb(adb: &Path, args: &[&str], stage: &'static str) -> SmokeResult<String> {
    let mut targeted = vec!["-s", SERIAL];
    targeted.extend_from_slice(args);
    adb_with_input_timeout(adb, &targeted, None, DEADLINE).map_err(|_| stage)
}

fn scan_fixture(connection: &super::Connection, root: &str) -> SmokeResult<()> {
    let wrong_token = new_random_id().map_err(|_| "authentication test setup")?;
    let rejected = daemon_command_at(connection.address, "PING", &wrong_token, DEADLINE)
        .map_err(|_| "unauthenticated command response")?;
    if require_ok(&rejected).err().as_deref() != Some("Authentication failed") {
        return Err("daemon token rejection");
    }
    if connection.read_only || !connection.scan_directory_errors {
        return Err("shell-mode capability negotiation");
    }
    let payload = command_payload(&format!("SCAN_DETAIL {root}"), &connection.token)
        .map_err(|_| "scan command framing")?;
    let mut stream = TcpStream::connect_timeout(&connection.address, DEADLINE)
        .map_err(|_| "scan tunnel connection")?;
    stream
        .set_write_timeout(Some(DEADLINE))
        .map_err(|_| "scan write timeout setup")?;
    stream
        .write_all(payload.as_bytes())
        .map_err(|_| "scan command send")?;
    let response = scan_stream::read(&mut SocketReader::new(&mut stream), false, |_| Ok(()))
        .map_err(|_| "scan stream completion")?;
    if response.root() != root
        || (
            response.total_files,
            response.total_dirs,
            response.total_size,
        ) != (3, 2, 8)
        || response.errors != 0
        || response.skipped != 0
        || response.unreadable_directories.is_none()
    {
        return Err("fixture scan totals");
    }

    let root_name = root.rsplit('/').next().unwrap();
    let expected = [
        (root_name, None, Kind::Directory, 8),
        ("nested", Some(root_name), Kind::Directory, 5),
        ("top.txt", Some(root_name), Kind::File, 3),
        ("child.txt", Some("nested"), Kind::File, 5),
        ("empty", Some("nested"), Kind::File, 0),
    ];
    if response.nodes.len() != expected.len()
        || expected.iter().any(|&(name, parent, kind, size)| {
            !response.nodes.iter().any(|node| {
                let parent_name = if node.parent == NONE {
                    None
                } else {
                    Some(response.nodes[node.parent as usize].name.as_ref())
                };
                node.name.as_ref() == name
                    && node.kind == kind
                    && node.size == size
                    && node.counted
                    && parent_name == parent
            })
        })
    {
        return Err("exact fixture entries");
    }
    Ok(())
}

fn run_session(adb_path: &Path, bundled_daemon: &Path, root: &str) -> SmokeResult<()> {
    let (mut session, _) =
        Session::start(adb_path.to_path_buf(), bundled_daemon, SERIAL.into(), false)
            .map_err(|_| "owned session startup and authenticated handshake")?;
    eprintln!("Emulator session authenticated");
    let connection = session.connection();
    let ports = session.local_port.zip(session.device_port);
    let scan = scan_fixture(&connection, root);
    let shutdown = daemon_command_at(connection.address, "SHUTDOWN", &connection.token, DEADLINE)
        .and_then(|reply| confirm_shutdown(&reply))
        .map_err(|_| "authenticated shutdown acknowledgement");
    if !session.cleanup().is_empty() {
        return Err("owned session cleanup");
    }
    let (local, remote) = ports.ok_or("owned forward allocation")?;
    let forwards = adb(
        adb_path,
        &["forward", "--list"],
        "forward teardown verification",
    )?;
    if !owned_forwards(&forwards, SERIAL, local, remote).is_empty() {
        return Err("owned forward still present");
    }
    let directory = &session.directory;
    adb(
        adb_path,
        &[
            "shell",
            &format!("test ! -e '{directory}' && test ! -L '{directory}'"),
        ],
        "owned session directory still present",
    )?;
    shutdown?;
    scan
}

fn smoke(adb_path: PathBuf) -> SmokeResult<()> {
    devices::require_selected(&adb_path, SERIAL).map_err(|_| "emulator discovery")?;
    if adb(
        &adb_path,
        &["shell", "getprop ro.kernel.qemu"],
        "emulator identity",
    )?
    .trim()
        != "1"
        || adb(
            &adb_path,
            &["shell", "getprop ro.product.cpu.abi"],
            "emulator ABI",
        )?
        .trim()
            != "x86_64"
        || adb(
            &adb_path,
            &["shell", "getprop sys.boot_completed"],
            "emulator boot state",
        )?
        .trim()
            != "1"
    {
        return Err("booted x86_64 emulator identity");
    }
    let root = format!(
        "/sdcard/socketsweep-smoke-{}",
        new_random_id().map_err(|_| "fixture identifier")?
    );
    adb(
        &adb_path,
        &["shell", &format!("mkdir '{root}'")],
        "exclusive fixture directory creation",
    )?;
    let result = (|| {
        let seed = format!(
            "mkdir '{root}/nested' && printf abc > '{root}/top.txt' && \
             printf 12345 > '{root}/nested/child.txt' && : > '{root}/nested/empty'"
        );
        adb(&adb_path, &["shell", &seed], "fixture file creation")?;
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("bin/daemon");
        run_session(&adb_path, &base, &root)
    })();
    let remove = format!(
        "rm -f '{root}/top.txt' '{root}/nested/child.txt' '{root}/nested/empty' && \
         (test ! -d '{root}/nested' || rmdir '{root}/nested') && rmdir '{root}'"
    );
    adb(&adb_path, &["shell", &remove], "disposable fixture cleanup")?;
    result
}

#[test]
#[ignore = "Requires the disposable x86_64 Android emulator in the Emulator smoke workflow"]
fn owned_session() {
    assert_eq!(
        std::env::var("SOCKETSWEEP_EMULATOR_SMOKE").as_deref(),
        Ok("1"),
        "Run through the opt-in Emulator smoke workflow"
    );
    let adb =
        std::env::var_os("SOCKETSWEEP_EMULATOR_ADB").expect("Missing emulator ADB executable");
    smoke(adb.into()).unwrap_or_else(|stage| panic!("Emulator smoke failed during {stage}"));
    eprintln!("Verified exact fixture entries and owned session teardown");
}
