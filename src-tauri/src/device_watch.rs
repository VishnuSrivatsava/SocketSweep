//! Tells the picker when ADB's device list changes, so a plugged-in phone shows
//! up without pressing Refresh. Messages carry no device data: the picker
//! re-runs its normal `devices -l` discovery, so readiness is always fresh.
//!
//! One `adb track-devices` client runs at a time. When it ends (for example
//! because another tool restarted the ADB server) it is not restarted in a
//! loop, which could keep killing another adb version's server. The next normal
//! discovery re-arms it.
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use tauri::ipc::Channel;

static CHANNEL: Mutex<Option<Channel<()>>> = Mutex::new(None);
static RUNNING: AtomicBool = AtomicBool::new(false);
static STOPPED: AtomicBool = AtomicBool::new(false);
static CHILD: Mutex<Option<Child>> = Mutex::new(None);
/// The last device list ADB reported, kept across watcher runs.
static LAST_LIST: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// Replaces the picker's change channel and starts watching if needed.
pub(super) fn watch(adb: &Path, channel: Channel<()>) {
    *CHANNEL.lock().unwrap_or_else(PoisonError::into_inner) = Some(channel);
    ensure_watching(adb);
}

/// Starts the watcher if the picker subscribed and none is running.
pub(super) fn ensure_watching(adb: &Path) {
    if STOPPED.load(Ordering::SeqCst)
        || CHANNEL.lock().unwrap_or_else(PoisonError::into_inner).is_none()
        || RUNNING.swap(true, Ordering::SeqCst)
    {
        return;
    }
    let command = {
        let mut command = crate::adb_command(adb);
        command.arg("track-devices");
        command
    };
    let spawned = std::thread::Builder::new().name("adb-track-devices".into()).spawn(move || {
        crate::devices::wait_for_server_start();
        if STOPPED.load(Ordering::SeqCst) {
            RUNNING.store(false, Ordering::SeqCst);
            return;
        }
        let changed = |list: &[u8]| {
            if is_change(&mut LAST_LIST.lock().unwrap_or_else(PoisonError::into_inner), list) { notify(); }
        };
        if let Err(error) = track(command, &CHILD, &STOPPED, changed) {
            eprintln!("[ADB] Device watcher stopped: {error}");
        }
        RUNNING.store(false, Ordering::SeqCst);
    });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Stops the watcher for good; called when the app exits.
pub(super) fn stop() {
    stop_with(&CHILD, &STOPPED);
}

fn notify() {
    if let Some(channel) = CHANNEL.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        let _ = channel.send(());
    }
}

/// ADB opens every watch with the current list. The picker has just listed
/// devices itself, so the very first list is a baseline, not a change. After
/// that, only a list that differs from the previous one counts, including a
/// difference that appeared while no watcher was running.
fn is_change(last: &mut Option<Vec<u8>>, list: &[u8]) -> bool {
    let changed = last.as_deref().is_some_and(|previous| previous != list);
    if last.as_deref() != Some(list) { *last = Some(list.to_vec()); }
    changed
}

fn stop_with(slot: &Mutex<Option<Child>>, stopped: &AtomicBool) {
    stopped.store(true, Ordering::SeqCst);
    if let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Runs one `track-devices` client until it ends, calling `changed` with each
/// device-list message. Messages are a 4-digit hex length and that many bytes.
fn track(mut command: Command, slot: &Mutex<Option<Child>>, stopped: &AtomicBool, mut changed: impl FnMut(&[u8])) -> Result<(), String> {
    // Check `stopped` and publish the spawned child under `slot` so `stop_with`
    // cannot observe an empty slot while a child is being spawned.
    let mut stdout = {
        let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if stopped.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null())
            .spawn().map_err(|e| format!("cannot start adb track-devices: {e}"))?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("adb track-devices has no output".into());
        };
        *guard = Some(child);
        stdout
    };
    let result = (|| {
        let mut header = [0_u8; 4];
        let mut body = Vec::new();
        loop {
            if let Err(error) = stdout.read_exact(&mut header) {
                return if error.kind() == std::io::ErrorKind::UnexpectedEof { Ok(()) } else { Err(format!("cannot read adb track-devices: {error}")) };
            }
            let length = std::str::from_utf8(&header).ok()
                .filter(|text| text.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .and_then(|text| usize::from_str_radix(text, 16).ok())
                .ok_or("adb track-devices sent an invalid message length")?;
            body.resize(length, 0);
            stdout.read_exact(&mut body).map_err(|e| format!("adb track-devices message was cut short: {e}"))?;
            if stopped.load(Ordering::SeqCst) { return Ok(()); }
            changed(&body);
        }
    })();
    if let Some(mut child) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn each_device_list_message_reports_one_change() {
        let slot = Mutex::new(None);
        let stopped = AtomicBool::new(false);
        let mut changes = 0;
        // Initial empty list, a ready device, then the server going away.
        let script = "printf '0000'; printf '0013RZCY61XD6AB\\tdevice\\n'; printf '0000'";
        track(shell(script), &slot, &stopped, |_| changes += 1).unwrap();
        assert_eq!(changes, 3);
        assert!(slot.lock().unwrap().is_none(), "finished client was left running");
    }

    #[test]
    fn only_lists_that_differ_from_the_previous_one_are_changes() {
        let mut last = None;
        assert!(!is_change(&mut last, b""), "the first snapshot is a baseline");
        assert!(!is_change(&mut last, b""), "a repeated list is not a change");
        assert!(is_change(&mut last, b"RZCY61XD6AB\tunauthorized\n"));
        assert!(is_change(&mut last, b"RZCY61XD6AB\tdevice\n"));
        assert!(!is_change(&mut last, b"RZCY61XD6AB\tdevice\n"));
        // A new watcher's opening list counts if the devices changed meanwhile.
        assert!(is_change(&mut last, b""));
    }

    #[test]
    fn malformed_or_truncated_messages_end_the_watcher_with_an_error() {
        for script in ["printf 'zz00'", "printf '0010short'"] {
            let slot = Mutex::new(None);
            let stopped = AtomicBool::new(false);
            let mut changes = 0;
            assert!(track(shell(script), &slot, &stopped, |_| changes += 1).is_err(), "{script}");
            assert_eq!(changes, 0, "{script}");
        }
    }

    #[test]
    fn stopping_kills_a_waiting_client_promptly() {
        static SLOT: Mutex<Option<Child>> = Mutex::new(None);
        static STOPPED: AtomicBool = AtomicBool::new(false);
        let watcher = std::thread::spawn(|| track(shell("printf '0000'; exec sleep 30"), &SLOT, &STOPPED, |_| {}));
        let started = Instant::now();
        while SLOT.lock().unwrap().is_none() {
            assert!(started.elapsed() < Duration::from_secs(5), "client never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        stop_with(&SLOT, &STOPPED);
        watcher.join().unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5), "stop waited for the client to exit by itself");
    }

    #[test]
    fn stopped_before_track_never_spawns_client() {
        let slot = Mutex::new(None);
        let stopped = AtomicBool::new(true);
        let dir = std::env::temp_dir().join(format!("socketsweep-watch-{}", crate::new_random_id().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        let marker = dir.join("spawned");
        let command = shell(&format!("touch '{}'", marker.display()));
        track(command, &slot, &stopped, |_| {}).unwrap();
        assert!(!marker.exists(), "stopped watcher still spawned its command");
        assert!(slot.lock().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
