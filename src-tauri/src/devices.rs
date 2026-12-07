//! Discovery is read-only. Only an explicitly selected, currently ready serial
//! may be handed to a session; discovery order never grants selection authority.
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, PoisonError};

#[derive(Debug, serde::Serialize)]
pub(super) struct Device {
    serial: String,
    state: String,
    model: Option<String>,
}

/// True while the launch-time `adb start-server` runs.
static SERVER_STARTING: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// A cold ADB server holds its first reply until its initial USB scan ends,
/// about three seconds even when the phone is online within milliseconds.
/// Start it while the window loads instead of on the first discovery. This only
/// starts the server: discovery still runs `devices -l` afterwards and never
/// reuses a list from before the start finished.
pub(super) fn start_server(adb: PathBuf) {
    start_server_with(move || {
        let started = std::time::Instant::now();
        if let Err(error) = crate::adb(&adb, &["start-server"]) {
            // Discovery reports the failure when its own command fails.
            eprintln!("[ADB] Launch-time server start failed after {} ms: {error}", started.elapsed().as_millis());
        }
    });
}

fn start_server_with(start: impl FnOnce() + Send + 'static) {
    struct Finished;
    impl Drop for Finished {
        fn drop(&mut self) {
            *SERVER_STARTING.0.lock().unwrap_or_else(PoisonError::into_inner) = false;
            SERVER_STARTING.1.notify_all();
        }
    }
    *SERVER_STARTING.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
    let finished = Finished;
    let spawned = std::thread::Builder::new().name("adb-start-server".into()).spawn(move || {
        let _finished = finished;
        start();
    });
    // A thread that never started drops its closure, and with it the guard.
    drop(spawned);
}

/// Waits for a launch-time start, so discovery never races a second launch.
/// The start is bounded by the ADB command timeout.
pub(super) fn wait_for_server_start() {
    let starting = SERVER_STARTING.0.lock().unwrap_or_else(PoisonError::into_inner);
    drop(SERVER_STARTING.1.wait_while(starting, |starting| *starting).unwrap_or_else(PoisonError::into_inner));
}

pub(super) fn list(adb: &Path) -> Result<Vec<Device>, String> {
    wait_for_server_start();
    parse(&crate::adb(adb, &["devices", "-l"])?)
}

pub(super) fn require_selected(adb: &Path, serial: &str) -> Result<(), String> {
    if serial.is_empty() || serial.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Choose a device before connecting.".into());
    }
    let devices = list(adb)?;
    let device = devices
        .iter()
        .find(|device| device.serial == serial)
        .ok_or("Selected device is disconnected. Refresh the list and choose a device.")?;
    match device.state.as_str() {
        "device" => Ok(()),
        "unauthorized" => Err("Selected device is unauthorized. Unlock it and approve USB debugging, then refresh.".into()),
        "offline" => Err("Selected device is offline. Reconnect it and refresh.".into()),
        "no permissions" => Err("No USB permission for the selected device. Check your host's USB/udev permissions and refresh.".into()),
        _ => Err("Selected device is not ready for scanning. Reconnect it and refresh.".into()),
    }
}

fn parse(output: &str) -> Result<Vec<Device>, String> {
    let mut lines = output.lines().filter(|line| !line.trim().is_empty());
    if lines.next().map(str::trim) != Some("List of devices attached") {
        return Err("ADB returned an invalid device list.".into());
    }
    let mut serials = HashSet::new();
    let mut devices = Vec::new();
    for line in lines {
        let mut fields = line.split_whitespace();
        let serial = fields.next().ok_or("Missing ADB device serial")?;
        let state = fields.next().ok_or("Missing ADB device state")?;
        if serial.chars().any(char::is_control) || !serials.insert(serial.to_string()) {
            return Err("ADB reported invalid or duplicate device serials. Reconnect duplicate transports before scanning.".into());
        }
        let state = if state == "no" && fields.next() == Some("permissions") {
            "no permissions"
        } else {
            state
        };
        let model = fields
            .find_map(|field| field.strip_prefix("model:"))
            .filter(|value| !value.is_empty())
            .map(|value| value.replace('_', " "));
        devices.push(Device {
            serial: serial.into(),
            state: state.into(),
            model,
        });
    }
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn discovery_waits_for_a_launch_time_server_start_even_if_it_fails() {
        let finished = Arc::new(AtomicBool::new(false));
        let done = finished.clone();
        start_server_with(move || {
            std::thread::sleep(Duration::from_millis(200));
            done.store(true, Ordering::SeqCst);
        });
        let started = Instant::now();
        wait_for_server_start();
        assert!(finished.load(Ordering::SeqCst), "discovery ran before the server start finished");
        assert!(started.elapsed() >= Duration::from_millis(150));

        // A start that panics must still release discovery.
        start_server_with(|| panic!("simulated start failure"));
        let started = Instant::now();
        wait_for_server_start();
        assert!(started.elapsed() < Duration::from_secs(5));
        wait_for_server_start();
    }

    #[test]
    fn parses_ready_usb_wireless_emulator_and_unavailable_devices() {
        let output = "List of devices attached\r\nusb-one\tdevice usb:1 product:foo model:Pixel_9_Pro device:foo transport_id:1\r\n192.0.2.1:5555 device model:Tablet transport_id:2\r\nemulator-5554 offline transport_id:3\r\nphone-two unauthorized usb:2 transport_id:4\r\n???????????? no permissions (check udev rules); transport_id:5\r\nrecovery-phone recovery\r\n";
        let devices = parse(output).unwrap();
        assert_eq!(devices.len(), 6);
        assert_eq!(devices[0].serial, "usb-one");
        assert_eq!(devices[0].model.as_deref(), Some("Pixel 9 Pro"));
        assert_eq!(devices[1].serial, "192.0.2.1:5555");
        assert_eq!(devices[2].state, "offline");
        assert_eq!(devices[3].state, "unauthorized");
        assert_eq!(devices[4].state, "no permissions");
        assert_eq!(devices[5].state, "recovery");
        assert!(devices[5].model.is_none());
    }

    #[test]
    fn empty_valid_lists_are_distinct_from_bad_or_ambiguous_output() {
        assert!(parse("List of devices attached\n\n").unwrap().is_empty());
        for output in [
            "",
            "error: no devices",
            "one device",
            "List of devices attached\none",
            "List of devices attached\none device\none offline\n",
        ] {
            assert!(parse(output).is_err(), "accepted {output:?}");
        }
    }
}
