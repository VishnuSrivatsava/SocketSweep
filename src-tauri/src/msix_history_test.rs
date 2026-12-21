// CI-only entry point for exercising real history I/O under MSIX package identity.
use crate::scan_history::{self, fixtures};
use crate::scan_store::Catalog;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;

#[derive(Deserialize)]
struct TestConfig {
    report: PathBuf,
    serial: String,
    after_upgrade: bool,
}

pub(crate) fn run(app: &tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let config: TestConfig = serde_json::from_slice(&std::fs::read(
        std::env::current_exe()?.with_file_name("history-test.json"),
    )?)?;
    let report = match compare(app, &config) {
        Ok(comparison) => json!({ "comparison": comparison }),
        Err(error) => json!({ "error": error }),
    };
    let temporary = config.report.with_extension("tmp");
    std::fs::write(&temporary, report.to_string())?;
    std::fs::rename(temporary, &config.report)?;
    std::process::exit(if report.get("error").is_some() { 1 } else { 0 });
}

fn compare(app: &tauri::AppHandle, config: &TestConfig) -> Result<Value, String> {
    let version = if config.after_upgrade {
        "1.0.1.0"
    } else {
        "1.0.0.0"
    };
    let mut name = [0_u16; 256];
    let mut length = name.len() as u32;
    // The API writes at most the supplied number of UTF-16 code units.
    let status = unsafe { GetCurrentPackageFullName(&mut length, name.as_mut_ptr()) };
    if status != 0 {
        return Err(format!("Packaged Windows identity unavailable: {status}"));
    }
    let name = String::from_utf16_lossy(&name[..(length - 1) as usize]);
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => return Err(format!("Unsupported MSIX test architecture: {other}")),
    };
    if !name.starts_with(&format!("SocketSweep.HistoryTest_{version}_{arch}__")) {
        return Err(format!("Unexpected installed MSIX identity: {name}"));
    }

    let generation = crate::new_random_id()?;
    let size = if config.after_upgrade { 29 } else { 17 };
    let root = "/fixture";
    let response = fixtures::response_at(size, root, false);
    let catalog = Catalog::new(response, generation.clone()).for_device(config.serial.clone());
    let completion = scan_history::prepare_completion(&config.serial, &catalog)?;
    let recorded =
        crate::record_completed_scan(app, completion, &fixtures::root_info(root, root, false))?;
    scan_history::note_comparison(&config.serial, generation.clone(), recorded.previous);
    serde_json::from_str(&scan_history::comparison_json(&catalog, &generation, 0)?)
        .map_err(|error| error.to_string())
}
