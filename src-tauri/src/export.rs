//! Safe single-file export (docs/file-transfer.md, "Safe first application
//! export"). One regular file per operation, transferred by an authenticated
//! daemon `READ` over the session's existing forward — never `adb pull`, whose
//! symlink-following open cannot satisfy the documented source policy.
//!
//! Ordering: destination authority (dialog) → fresh-destination check →
//! session/scope recheck → transfer into an exclusive `.part` file on the
//! destination filesystem → size verification → session/scope recheck →
//! platform no-clobber rename (the commit point). Failures before the commit
//! remove only this operation's `.part` file; the scan snapshot is never
//! quarantined because the transfer is read-only.

use crate::session;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const EXPORT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// No payload byte for this long means the device went away mid-transfer.
/// This and Cancel are the only limits on the payload: a transfer that keeps
/// receiving data runs as long as the file needs, however slow the link.
const EXPORT_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// The short header line must arrive whole within this time.
const EXPORT_HEADER_TIMEOUT: Duration = Duration::from_secs(600);
const EXPORT_CHUNK_BYTES: usize = 64 * 1024;
/// The header line is small; anything longer is a protocol violation.
const MAX_EXPORT_HEADER_BYTES: usize = 4 * 1024;

/// Prepared under the store lock; the transfer re-checks both bindings at the
/// documented points instead of holding the operation lock for the whole flow.
#[derive(Clone)]
pub(crate) struct SessionBinding {
    pub token: String,
    pub serial: String,
    pub address: std::net::SocketAddr,
    pub read_only: bool,
}

#[derive(Serialize)]
pub(crate) struct ExportProgress {
    pub export_id: String,
    pub stage: &'static str,
    pub bytes_copied: u64,
    pub total_bytes: u64,
    /// In a bulk export: which file (from 1) of how many is being saved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<u32>,
}

#[derive(Deserialize)]
struct ReadHeader {
    status: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    uid: Option<u32>,
    #[serde(default)]
    read_only: Option<bool>,
}

/// Registry entry for an in-flight export, keyed by its export ID.
/// `cancel_export` bypasses every other lock, so a late click can never cancel
/// a newer export, and the socket shutdown unblocks a parked read immediately.
pub(crate) struct ActiveExport {
    pub cancelled: std::sync::Arc<AtomicBool>,
    pub progress_pending: std::sync::Arc<AtomicBool>,
    pub socket: Option<TcpStream>,
}

impl ActiveExport {
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(socket) = &self.socket { let _ = socket.shutdown(std::net::Shutdown::Both); }
    }
}

#[cfg(windows)]
type FileIdentity = (u32, u32, u32);
#[cfg(unix)]
type FileIdentity = (u64, u64);

#[cfg(unix)]
fn file_identity(file: &std::fs::File) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    file.metadata().ok().map(|meta| (meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn file_identity(file: &std::fs::File) -> Option<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    (ok != 0).then_some((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

#[cfg(unix)]
fn path_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn path_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    file_identity(&file)
}

/// Removes only the staging file created by this operation on every path out
/// of the transfer, including panics. Construct only after `create_new`
/// succeeds so a collision never deletes a pre-existing file. Removal verifies
/// the file identity so a replacement at the same path survives, and a
/// rename-based publish explicitly disarms the guard.
struct PartFile {
    path: PathBuf,
    #[cfg(any(unix, windows))]
    identity: Option<FileIdentity>,
    armed: bool,
}

impl PartFile {
    fn new(path: PathBuf, file: &std::fs::File) -> Self {
        #[cfg(any(unix, windows))]
        let identity = file_identity(file);
        #[cfg(not(any(unix, windows)))]
        let _ = file;
        Self {
            path,
            #[cfg(any(unix, windows))]
            identity,
            armed: true,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        #[cfg(any(unix, windows))]
        {
            if let (Some(expected), Some(actual)) = (self.identity, path_identity(&self.path)) {
                if actual == expected {
                    let _ = std::fs::remove_file(&self.path);
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(crate) fn validate_export_id(export_id: &str) -> Result<(), String> {
    if export_id.is_empty()
        || export_id.len() > 64
        || !export_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid export identifier".into());
    }
    Ok(())
}

/// A conservative save-dialog filter from the suggested file extension.
/// Only plain alphanumeric extensions are offered; everything else gets an
/// unfiltered picker.
pub(crate) fn extension_filter(name: &str) -> Option<(String, Vec<String>)> {
    let extension = Path::new(name).extension()?.to_str()?;
    if extension.is_empty()
        || extension.len() > 16
        || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(("Files".into(), vec![extension.to_ascii_lowercase()]))
}

/// The dialog result is a filesystem path; URI results (mobile content
/// providers) are not reachable on the desktop hosts this feature targets.
pub(crate) fn destination_path(
    file_path: tauri_plugin_dialog::FilePath,
) -> Result<PathBuf, String> {
    file_path
        .into_path()
        .map_err(|error| format!("Cannot resolve the chosen destination: {error}"))
}

/// The user's chosen destination must be a fresh name in an existing
/// directory. `lstat` never follows the final component, so a pre-existing
/// symlink is rejected exactly like an existing file.
pub(crate) fn validate_destination(destination: &Path) -> Result<(), String> {
    let name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Choose a valid file name for the export destination.")?;
    if name == "." || name == ".." || name.contains('\0') {
        return Err("Choose a valid file name for the export destination.".into());
    }
    match std::fs::symlink_metadata(destination) {
        Ok(_) => Err("Destination already exists; choose a fresh name. Export never overwrites files.".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Cannot check the export destination: {error}")),
    }
}

/// Both bindings must still hold at every documented recheck point. The
/// session token is unique per `Session::start`, so token equality identifies
/// the same session instance; scope equality identifies the same snapshot.
pub(crate) fn binding_matches(
    current: Option<&session::Connection>,
    binding: &SessionBinding,
) -> Result<(), String> {
    let current = current
        .ok_or("The device session ended; reconnect and retry the export.")?;
    if current.token != binding.token || current.serial != binding.serial {
        return Err("The device session changed; reconnect and retry the export.".into());
    }
    if current.read_only != binding.read_only {
        return Err("The device session changed; reconnect and retry the export.".into());
    }
    Ok(())
}

pub(crate) type ProgressSink<'a> = &'a dyn Fn(ExportProgress) -> Result<(), String>;

pub(crate) fn progress_stage(
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    export_id: &str,
    stage: &'static str,
    bytes_copied: u64,
    total_bytes: u64,
) -> Result<(), String> {
    if cancelled.load(Ordering::SeqCst) {
        return Err("Export cancelled".into());
    }
    // At most one progress message may await acknowledgement; coalesce the
    // rest so a slow webview cannot grow an unbounded IPC queue.
    if progress_pending
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(());
    }
    send(ExportProgress {
        export_id: export_id.to_string(),
        stage,
        bytes_copied,
        total_bytes,
        item: None,
        items: None,
    })
    .map_err(|e| format!("Cannot deliver export progress: {e}"))
}

/// Receive the newline-terminated header line under the idle timeout.
fn read_header(stream: &mut TcpStream, idle: Duration) -> Result<ReadHeader, String> {
    let deadline = Instant::now() + EXPORT_HEADER_TIMEOUT;
    let mut line = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        if Instant::now() >= deadline {
            return Err("Device connection lost. Reconnect and retry.".into());
        }
        // A socket the phone or Cancel already closed can refuse this (macOS
        // says EINVAL); that is a lost connection, not an error to show raw.
        stream
            .set_read_timeout(Some(idle))
            .map_err(|_| "Device connection lost. Reconnect and retry.".to_string())?;
        match stream.read(&mut byte) {
            Ok(0) => return Err("Device connection lost. Reconnect and retry.".into()),
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                line.push(byte[0]);
                if line.len() > MAX_EXPORT_HEADER_BYTES {
                    return Err("Daemon returned an invalid export response".into());
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err("Device connection lost. Reconnect and retry.".into())
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("Device connection lost. Reconnect and retry.".into()),
        }
    }
    serde_json::from_slice(&line).map_err(|_| "Daemon returned an invalid export response".into())
}

fn map_read_error(header: &ReadHeader) -> String {
    match header.code.as_deref() {
        Some("source_unavailable") => {
            "The source is no longer the scanned file; rescan and retry.".into()
        }
        Some("export_disabled") => {
            "Export is unavailable in read-only root sessions; scan in normal mode instead.".into()
        }
        Some("scan_root_changed") | Some("no_scan_root") | Some("invalid_path") => {
            "Export is no longer available for this scan; rescan and retry.".into()
        }
        _ => header
            .message
            .clone()
            .unwrap_or_else(|| "Export failed; rescan and retry.".into()),
    }
}

/// Authenticated `READ` transfer into `output`. Returns the SHA-256 of the
/// received bytes once exactly `expected_size` bytes arrived.
#[allow(clippy::too_many_arguments)]
fn read_daemon_file(
    address: std::net::SocketAddr,
    payload: &str,
    expected_size: u64,
    session_read_only: bool,
    output: &mut std::fs::File,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    export_id: &str,
    idle: Duration,
) -> Result<String, String> {
    if cancelled.load(Ordering::SeqCst) {
        return Err("Export cancelled".into());
    }
    let mut stream = TcpStream::connect_timeout(&address, EXPORT_CONNECT_TIMEOUT)
        .map_err(|_| "Device connection lost. Reconnect and retry.".to_string())?;
    stream
        .set_write_timeout(Some(EXPORT_CONNECT_TIMEOUT))
        .map_err(|_| "Device connection lost. Reconnect and retry.".to_string())?;
    {
        // Publish the socket so cancellation can unblock a parked read.
        let mut active = crate::ACTIVE_EXPORTS
            .lock()
            .map_err(|_| "Export state is unavailable")?;
        if cancelled.load(Ordering::SeqCst) {
            return Err("Export cancelled".into());
        }
        if let Some(active) = active.get_mut(export_id) {
            active.socket = Some(stream.try_clone().map_err(|_| "Device connection lost. Reconnect and retry.".to_string())?);
        }
    }
    stream
        .write_all(payload.as_bytes())
        .map_err(|_| "Device connection lost. Reconnect and retry.".to_string())?;
    // Cancel shuts the socket down. Depending on the platform the blocked read
    // then sees end-of-stream or an error (Windows); either way it is a cancel.
    let unless_cancelled = |error: String| {
        if cancelled.load(Ordering::SeqCst) { "Export cancelled".to_string() } else { error }
    };
    let header = read_header(&mut stream, idle).map_err(unless_cancelled)?;
    if header.status != "ok" {
        return Err(map_read_error(&header));
    }
    // Root identity is established at session start and must never drift.
    if header.read_only != Some(session_read_only)
        || header.uid.map(|uid| uid == 0 && !session_read_only).unwrap_or(true)
    {
        return Err("Daemon identity changed; reconnect and retry.".into());
    }
    let size = header.size.ok_or("Daemon returned an invalid export response")?;
    if size != expected_size {
        return Err("Source changed during export; rescan and retry.".into());
    }

    let mut hasher = Sha256::new();
    let mut copied = 0_u64;
    let mut buffer = vec![0_u8; EXPORT_CHUNK_BYTES];
    while copied < size {
        stream
            .set_read_timeout(Some(idle))
            .map_err(|_| unless_cancelled("Device connection lost. Reconnect and retry.".to_string()))?;
        let want = usize::try_from(size - copied)
            .unwrap_or(EXPORT_CHUNK_BYTES)
            .min(EXPORT_CHUNK_BYTES);
        let read = match stream.read(&mut buffer[..want]) {
            Ok(0) => return Err(unless_cancelled("Device connection lost during transfer. Reconnect and retry.".into())),
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(unless_cancelled("Device connection lost. Reconnect and retry.".into())),
        };
        output
            .write_all(&buffer[..read])
            .map_err(|e| format!("Cannot write the export staging file: {e}"))?;
        hasher.update(&buffer[..read]);
        copied += read as u64;
        progress_stage(
            cancelled,
            progress_pending,
            send,
            export_id,
            "transferring",
            copied,
            size,
        )?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommitOutcome {
    Renamed,
    #[cfg(unix)]
    Copied,
}

/// Atomic no-clobber publish. The rename itself refuses an existing target —
/// the check and the publish are one atomic operation, so a file that appears
/// after the picker cannot be silently overwritten.
pub(crate) fn commit_no_clobber(part: &Path, destination: &Path) -> Result<CommitOutcome, String> {
    #[cfg(unix)]
    {
        let from = std::ffi::CString::new(part.as_os_str().as_encoded_bytes())
            .map_err(|_| "Choose a valid file name for the export destination.".to_string())?;
        let to = std::ffi::CString::new(destination.as_os_str().as_encoded_bytes())
            .map_err(|_| "Choose a valid file name for the export destination.".to_string())?;
        // Attribute-level cfg: both platform syscalls do not exist on the
        // other OS, so a runtime cfg! check would still fail to compile.
        #[cfg(target_os = "macos")]
        let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(not(target_os = "macos"))]
        let rc = unsafe {
            libc::renameat2(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc != 0 {
            return Err(match std::io::Error::last_os_error().raw_os_error() {
                // exFAT and FAT on macOS, and some FUSE filesystems on Linux,
                // refuse the no-replace flag (and hard links) but still honour
                // exclusive creation.
                Some(libc::ENOTSUP) | Some(libc::EOPNOTSUPP) | Some(libc::EINVAL) => {
                    return copy_no_clobber(part, destination).map(|()| CommitOutcome::Copied);
                }
                Some(libc::EEXIST) | Some(libc::ENOTEMPTY) => {
                    "A file appeared at the destination; your original file was not modified.".into()
                }
                Some(libc::EXDEV) => {
                    "Destination is on a different filesystem; choose a location beside the file.".into()
                }
                _ => format!(
                    "Cannot publish the export: {}",
                    std::io::Error::last_os_error()
                ),
            });
        }
        Ok(CommitOutcome::Renamed)
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_WRITE_THROUGH,
        };
        let from: Vec<u16> = part
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let to: Vec<u16> = destination
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // Omitting MOVEFILE_REPLACE_EXISTING makes an existing destination a
        // failure instead of a silent overwrite.
        let ok = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
        if ok == 0 {
            let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            return Err(match error {
                80 /* ERROR_FILE_EXISTS */ | 183 /* ERROR_ALREADY_EXISTS */ => {
                    "A file appeared at the destination; your original file was not modified.".into()
                }
                _ => format!("Cannot publish the export (Windows error {error})"),
            });
        }
        Ok(CommitOutcome::Renamed)
    }
}

/// Publish by copying into an exclusively created destination, for
/// filesystems without a no-replace rename. Exclusive creation refuses an
/// existing name, so nothing is ever overwritten; on failure only the file
/// this call created is removed. The caller removes the staging file.
#[cfg(unix)]
fn copy_no_clobber(part: &Path, destination: &Path) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut source = std::fs::File::open(part)
        .map_err(|e| format!("Cannot publish the export: {e}"))?;
    let expected = source
        .metadata()
        .map_err(|e| format!("Cannot publish the export: {e}"))?
        .len();
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(destination)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                "A file appeared at the destination; your original file was not modified.".to_string()
            } else {
                format!("Cannot publish the export: {error}")
            }
        })?;
    let copied = std::io::copy(&mut source, &mut output)
        .and_then(|copied| output.sync_all().map(|()| copied));
    match copied {
        Ok(copied) if copied == expected => Ok(()),
        result => {
            // Remove the destination only while it is still the file we made.
            let ours = output.metadata().ok();
            drop(output);
            if let (Some(ours), Ok(now)) = (ours, std::fs::symlink_metadata(destination)) {
                if ours.dev() == now.dev() && ours.ino() == now.ino() {
                    let _ = std::fs::remove_file(destination);
                }
            }
            Err(match result {
                Err(error) => format!("Cannot publish the export: {error}"),
                Ok(_) => "Cannot publish the export: the copy was incomplete.".into(),
            })
        }
    }
}

/// One file published by the export flow.
pub(crate) struct Saved {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) sha256: String,
    pub(crate) caveat: Option<String>,
}

impl Saved {
    pub(crate) fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "path": self.path,
            "size": self.size,
            "sha256": self.sha256,
        })
    }
}

const READ_ONLY_EXPORT: &str =
    "Export is unavailable in read-only root sessions; scan in normal mode instead.";

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_export(
    destination: PathBuf,
    plan: &crate::scan_store::ExportPlan,
    binding: &SessionBinding,
    export_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    recheck: &dyn Fn() -> Result<(), String>,
) -> Result<String, String> {
    let saved = save_file(destination, plan, binding, export_id, cancelled, progress_pending, send, recheck)?;
    let mut result = saved.json();
    result["status"] = "saved".into();
    result["caveat"] = saved.caveat.into();
    Ok(result.to_string())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn save_file(
    destination: PathBuf,
    plan: &crate::scan_store::ExportPlan,
    binding: &SessionBinding,
    export_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    recheck: &dyn Fn() -> Result<(), String>,
) -> Result<Saved, String> {
    // Client-side echo of the daemon's policy refusal: export eligibility
    // follows the shell-readable shared-storage policy even when the scan
    // itself ran with root access.
    if binding.read_only {
        return Err(READ_ONLY_EXPORT.into());
    }
    validate_destination(&destination)?;
    let directory = destination
        .parent()
        .filter(|parent| parent.is_dir())
        .ok_or("Choose a destination inside an existing folder.")?;

    // Recheck (b): after the picker, before any staging resource is created.
    recheck()?;

    let part_path = directory.join(format!(".socketsweep-export-{export_id}.part"));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part_path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                "Export staging collision; retry the export.".to_string()
            } else {
                format!("Cannot create the export staging file: {error}")
            }
        })?;
    // Arm cleanup only after exclusive creation succeeds so a collision never
    // removes someone else's file.
    let mut part = PartFile::new(part_path, &file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Cannot restrict the export staging file: {e}"))?;
    }

    let payload = crate::command_payload(&format!("READ {}", plan.path), &binding.token)?;
    let digest = read_daemon_file(
        binding.address,
        &payload,
        plan.size,
        binding.read_only,
        &mut file,
        cancelled,
        progress_pending,
        send,
        export_id,
        EXPORT_IDLE_TIMEOUT,
    )?;
    file.sync_all()
        .map_err(|e| format!("Cannot finalize the export staging file: {e}"))?;
    drop(file);

    progress_stage(
        cancelled,
        progress_pending,
        send,
        export_id,
        "committing",
        plan.size,
        plan.size,
    )?;

    // Recheck (c): immediately before the commit point.
    recheck()?;
    let outcome = commit_no_clobber(part.path(), &destination)?;
    if outcome == CommitOutcome::Renamed {
        part.disarm();
    }
    // Disarmed after rename; stays armed for copy-based publish so our staging
    // file (verified by identity) is removed on drop.
    drop(part);

    #[cfg(unix)]
    let durability = std::fs::File::open(directory)
        .and_then(|dir| dir.sync_all())
        .err()
        .map(|error| format!("Export saved, but the directory sync failed: {error}"));
    #[cfg(not(unix))]
    let durability: Option<String> = None;

    Ok(Saved {
        name: destination.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
        path: destination.display().to_string(),
        size: plan.size,
        sha256: digest,
        caveat: durability,
    })
}

/// Longest file name, in bytes, that every supported filesystem accepts.
const MAX_FILE_NAME_BYTES: usize = 255;

/// A phone file name made safe to create on any desktop filesystem: path
/// separators, characters Windows forbids and control characters become `_`,
/// trailing dots and spaces are dropped, and Windows device names get a `_`
/// prefix. Applied on every platform so a folder saves the same way anywhere.
pub(crate) fn portable_file_name(name: &str) -> String {
    let mut clean: String = name
        .chars()
        .map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    while clean.ends_with(['.', ' ']) {
        clean.pop();
    }
    if clean.is_empty() {
        return "file".into();
    }
    let device = clean.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.as_bytes()[3].is_ascii_digit());
    if reserved {
        clean.insert(0, '_');
    }
    clean
}

/// `stem` + `suffix` + `extension`, shortening the stem on a character
/// boundary so the whole name fits the filesystem limit.
pub(crate) fn fitted_name(stem: &str, suffix: &str, extension: &str) -> String {
    let room = MAX_FILE_NAME_BYTES.saturating_sub(suffix.len() + extension.len());
    let mut end = stem.len().min(room);
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}{extension}", &stem[..end])
}

/// A fresh destination in `folder` for a file named `name`: the portable name
/// itself, else `name (2).ext`, `name (3).ext`… Names already given out in
/// this export are skipped case-insensitively, because the destination
/// filesystem may ignore case. An existing entry, symlinks included, is never
/// chosen; the no-clobber commit still guards against one appearing later.
pub(crate) fn fresh_destination(
    folder: &Path,
    name: &str,
    taken: &mut std::collections::HashSet<String>,
) -> Result<PathBuf, String> {
    let clean = portable_file_name(name);
    let (stem, extension) = match clean.rfind('.') {
        Some(dot) if dot > 0 && clean.len() - dot <= 32 => clean.split_at(dot),
        _ => (clean.as_str(), ""),
    };
    for copy in 1..=999_u32 {
        let suffix = if copy == 1 { String::new() } else { format!(" ({copy})") };
        let candidate = fitted_name(stem, &suffix, extension);
        if !taken.insert(candidate.to_lowercase()) {
            continue;
        }
        match std::fs::symlink_metadata(folder.join(&candidate)) {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(folder.join(candidate));
            }
            Err(error) => return Err(format!("Cannot check the export destination: {error}")),
        }
    }
    Err(format!("Too many files named {clean} already exist in the chosen folder."))
}

/// Saves several scanned files into one chosen folder, in order, each through
/// the same staged, verified, no-clobber flow as a single export. Progress
/// counts bytes across every file. The first failure stops the run; files
/// already saved stay, and the error says how many there were.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_bulk_export(
    folder: &Path,
    plans: &[crate::scan_store::ExportPlan],
    binding: &SessionBinding,
    export_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    recheck: &dyn Fn() -> Result<(), String>,
) -> Result<String, String> {
    if binding.read_only {
        return Err(READ_ONLY_EXPORT.into());
    }
    if !folder.is_dir() {
        return Err("Choose an existing folder to save into.".into());
    }
    let count = u32::try_from(plans.len()).map_err(|_| "Too many files selected.")?;
    let total = plans.iter().fold(0_u64, |sum, plan| sum.saturating_add(plan.size));
    // The staging name is never a destination.
    let mut taken = std::collections::HashSet::from([
        format!(".socketsweep-export-{export_id}.part").to_lowercase(),
    ]);
    let mut saved: Vec<Saved> = Vec::with_capacity(plans.len());
    let mut offset = 0_u64;
    for (index, plan) in plans.iter().enumerate() {
        let item = index as u32 + 1;
        let forward = |progress: ExportProgress| {
            send(ExportProgress {
                bytes_copied: offset.saturating_add(progress.bytes_copied),
                total_bytes: total,
                item: Some(item),
                items: Some(count),
                ..progress
            })
        };
        let step = progress_stage(cancelled, progress_pending, &forward, export_id, "transferring", 0, 0)
            .and_then(|()| fresh_destination(folder, &plan.name, &mut taken))
            .and_then(|destination| {
                save_file(destination, plan, binding, export_id, cancelled, progress_pending, &forward, recheck)
            });
        match step {
            Ok(file) => {
                offset = offset.saturating_add(file.size);
                saved.push(file);
            }
            Err(error) if saved.is_empty() => return Err(error),
            Err(error) => {
                return Err(format!("Saved {} of {count} files, then stopped: {error}", saved.len()));
            }
        }
    }
    let caveat = saved.iter().find_map(|file| file.caveat.clone());
    Ok(serde_json::json!({
        "status": "saved",
        "folder": folder.display().to_string(),
        "count": count,
        "size": total,
        "files": saved.iter().map(Saved::json).collect::<Vec<_>>(),
        "caveat": caveat,
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::Shutdown;
    use std::sync::{Arc, Mutex};
    use std::net::TcpListener;

    fn quiet_progress() -> impl Fn(ExportProgress) -> Result<(), String> {
        |_progress| Ok(())
    }

    fn temp_dir(label: &str) -> PathBuf {
        // Tests run in parallel and macOS clocks tick in microseconds, so a
        // timestamp alone can repeat: two tests then shared one directory and
        // one's cleanup deleted the other's files. A counter makes the name
        // unique, and create_dir fails rather than silently sharing.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let unique = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!(
            "socketsweep-export-{label}-{}-{unique}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).unwrap();
        directory
    }

    fn binding() -> SessionBinding {
        SessionBinding {
            token: "0".repeat(64),
            serial: "serial-1".into(),
            address: std::net::SocketAddr::from(([127, 0, 0, 1], 1)),
            read_only: false,
        }
    }

    fn plan(path: &Path, size: u64) -> crate::scan_store::ExportPlan {
        crate::scan_store::ExportPlan {
            generation: "generation-a".into(),
            revision: 0,
            path: path.display().to_string(),
            name: "file.bin".into(),
            size,
            mtime: 0,
        }
    }

    // ── destination validation ────────────────────────────────────────────
    #[test]
    fn fresh_destination_is_required_and_symlinks_count_as_existing() {
        let directory = temp_dir("destination");
        let destination = directory.join("fresh.bin");
        validate_destination(&destination).unwrap();

        std::fs::write(&destination, b"existing").unwrap();
        let error = validate_destination(&destination).unwrap_err();
        assert!(error.contains("never overwrites"), "{error}");

        #[cfg(unix)]
        {
            let link = directory.join("dangling");
            std::os::unix::fs::symlink("/nonexistent/target", &link).unwrap();
            assert!(validate_destination(&link).is_err());
        }
        assert!(validate_destination(&directory.join(".")).is_err());
        std::fs::remove_dir_all(directory).unwrap();
    }

    // ── no-clobber commit ─────────────────────────────────────────────────
    #[test]
    fn commit_refuses_an_existing_target_and_leaves_its_bytes_untouched() {
        let directory = temp_dir("commit");
        let part = directory.join(".part");
        std::fs::write(&part, b"new bytes").unwrap();
        let destination = directory.join("target.bin");
        std::fs::write(&destination, b"original bytes").unwrap();

        let error = commit_no_clobber(&part, &destination).unwrap_err();
        assert!(error.contains("your original file was not modified"), "{error}");
        assert_eq!(std::fs::read(&destination).unwrap(), b"original bytes");

        // The commit point: after removing the collision the same rename publishes.
        std::fs::remove_file(&destination).unwrap();
        assert_eq!(commit_no_clobber(&part, &destination).unwrap(), CommitOutcome::Renamed);
        assert_eq!(std::fs::read(&destination).unwrap(), b"new bytes");
        assert!(!part.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copy_commit_refuses_an_existing_target_and_otherwise_copies_the_part() {
        let directory = temp_dir("copy-commit");
        let part = directory.join(".part");
        std::fs::write(&part, b"new bytes").unwrap();
        let destination = directory.join("target.bin");
        std::fs::write(&destination, b"original bytes").unwrap();

        let error = copy_no_clobber(&part, &destination).unwrap_err();
        assert!(error.contains("your original file was not modified"), "{error}");
        assert_eq!(std::fs::read(&destination).unwrap(), b"original bytes");

        let link = directory.join("link.bin");
        std::os::unix::fs::symlink(&destination, &link).unwrap();
        assert!(copy_no_clobber(&part, &link).is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"original bytes");

        let fresh = directory.join("fresh.bin");
        copy_no_clobber(&part, &fresh).unwrap();
        assert_eq!(std::fs::read(&fresh).unwrap(), b"new bytes");
        assert!(part.exists(), "the caller owns the staging file");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn commit_into_a_missing_directory_fails_without_side_effects() {
        let directory = temp_dir("commit-missing");
        let part = directory.join(".part");
        std::fs::write(&part, b"x").unwrap();
        let missing = directory.join("no-such-dir").join("target.bin");
        assert!(commit_no_clobber(&part, &missing).is_err());
        assert!(part.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    // ── session binding identity ──────────────────────────────────────────
    fn session_connection(binding: &SessionBinding) -> session::Connection {
        session::Connection::for_test(
            binding.address,
            binding.token.clone(),
            binding.serial.clone(),
            binding.read_only,
        )
    }

    #[test]
    fn binding_matches_requires_the_same_session_instance() {
        let binding = binding();
        binding_matches(Some(&session_connection(&binding)), &binding).unwrap();

        let mut different = binding.clone();
        different.token = "f".repeat(64);
        let error =
            binding_matches(Some(&session_connection(&different)), &binding).unwrap_err();
        assert!(error.contains("session changed"), "{error}");

        let mut mode = binding.clone();
        mode.read_only = !mode.read_only;
        assert!(binding_matches(Some(&session_connection(&mode)), &binding).is_err());

        let error = binding_matches(None, &binding).unwrap_err();
        assert!(error.contains("session ended"), "{error}");
    }

    // ── error mapping ─────────────────────────────────────────────────────
    #[test]
    fn daemon_error_codes_map_to_actionable_messages() {
        let header = |code: &str| ReadHeader {
            status: "error".into(),
            code: Some(code.into()),
            message: Some("ignored detail".into()),
            size: None,
            uid: None,
            read_only: None,
        };
        assert!(
            map_read_error(&header("source_unavailable")).contains("no longer the scanned file")
        );
        assert!(map_read_error(&header("scan_root_changed")).contains("rescan and retry"));
        assert!(map_read_error(&header("export_disabled")).contains("read-only"));
        assert!(map_read_error(&header("unexpected")).contains("ignored detail"));
    }

    // ── transfer against a fake daemon ────────────────────────────────────
    fn fake_daemon(mode: &'static str, payload: Vec<u8>) -> std::net::SocketAddr {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut byte = [0_u8; 1];
            let mut newlines = 0;
            while newlines < 2 {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    return;
                }
                if byte[0] == b'\n' {
                    newlines += 1;
                }
            }
            match mode {
                "auth_fail" => {
                    let _ = stream.write_all(
                        b"{\"status\":\"error\",\"message\":\"Authentication failed\"}\n",
                    );
                }
                "source_unavailable" => {
                    let _ = stream.write_all(b"{\"status\":\"error\",\"code\":\"source_unavailable\",\"message\":\"detail\"}\n");
                }
                "mode_mismatch" => {
                    let size = payload.len() as u64;
                    let _ = stream.write_all(
                        format!("{{\"status\":\"ok\",\"size\":{size},\"uid\":2000,\"read_only\":true}}\n")
                            .as_bytes(),
                    );
                    let _ = stream.write_all(&payload);
                }
                "size_mismatch" => {
                    let size = payload.len() as u64 + 1;
                    let _ = stream.write_all(
                        format!("{{\"status\":\"ok\",\"size\":{size},\"uid\":2000,\"read_only\":false}}\n")
                            .as_bytes(),
                    );
                    let _ = stream.write_all(&payload);
                }
                "short" => {
                    let size = payload.len() as u64;
                    let _ = stream.write_all(
                        format!("{{\"status\":\"ok\",\"size\":{size},\"uid\":2000,\"read_only\":false}}\n")
                            .as_bytes(),
                    );
                    // The header promises `size`; deliver short and close so
                    // the receiving side sees the unfulfilled promise.
                    let _ = stream.write_all(&payload[..payload.len() - 3]);
                }
                "slow" => {
                    let size = payload.len() as u64;
                    let _ = stream.write_all(
                        format!("{{\"status\":\"ok\",\"size\":{size},\"uid\":2000,\"read_only\":false}}\n")
                            .as_bytes(),
                    );
                    // Each piece arrives a tenth of the 1 s idle limit apart
                    // (room for slow CI runners), but the whole transfer
                    // takes about 2.5 idle periods.
                    for piece in payload.chunks(payload.len().div_ceil(25)) {
                        std::thread::sleep(Duration::from_millis(100));
                        let _ = stream.write_all(piece);
                    }
                }
                "stall" => {
                    let size = payload.len() as u64;
                    let _ = stream.write_all(
                        format!("{{\"status\":\"ok\",\"size\":{size},\"uid\":2000,\"read_only\":false}}\n")
                            .as_bytes(),
                    );
                    // Wait for the client to disconnect (cancellation).
                    let mut sink = [0_u8; 16];
                    let _ = stream.read(&mut sink);
                    return;
                }
                _ => {
                    let size = payload.len() as u64;
                    let _ = stream.write_all(
                        format!("{{\"status\":\"ok\",\"size\":{size},\"uid\":2000,\"read_only\":false}}\n")
                            .as_bytes(),
                    );
                    let _ = stream.write_all(&payload);
                }
            }
            let _ = stream.shutdown(Shutdown::Both);
        });
        address
    }

    fn run_transfer(
        address: std::net::SocketAddr,
        expected: u64,
        read_only: bool,
    ) -> Result<String, String> {
        run_transfer_with_idle(address, expected, read_only, EXPORT_IDLE_TIMEOUT)
    }

    fn run_transfer_with_idle(
        address: std::net::SocketAddr,
        expected: u64,
        read_only: bool,
        idle: Duration,
    ) -> Result<String, String> {
        let directory = temp_dir("transfer");
        let part = directory.join(".part");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .unwrap();
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let progress = quiet_progress();
        let result = read_daemon_file(
            address,
            "AUTH a\nREAD b\n",
            expected,
            read_only,
            &mut file,
            &cancelled,
            &pending,
            &progress,
            "export-test-1",
            idle,
        );
        std::fs::remove_dir_all(directory).unwrap();
        result
    }

    #[test]
    fn transfer_receives_exact_bytes_and_reports_their_hash() {
        let payload: Vec<u8> = (0..100_000_u32).map(|i| (i % 251) as u8).collect();
        let address = fake_daemon("ok", payload.clone());
        let digest = run_transfer(address, payload.len() as u64, false).unwrap();
        let mut expected = Sha256::new();
        expected.update(&payload);
        assert_eq!(digest, format!("{:x}", expected.finalize()));
    }

    #[test]
    fn only_an_idle_link_ends_a_transfer_however_long_it_runs() {
        let idle = Duration::from_secs(1);
        let payload: Vec<u8> = (0..12_000_u32).map(|i| (i % 251) as u8).collect();
        let started = Instant::now();
        let digest = run_transfer_with_idle(fake_daemon("slow", payload.clone()), 12_000, false, idle)
            .unwrap();
        assert!(started.elapsed() >= idle * 2, "the transfer was not slow: {:?}", started.elapsed());
        let mut expected = Sha256::new();
        expected.update(&payload);
        assert_eq!(digest, format!("{:x}", expected.finalize()));

        let started = Instant::now();
        let stalled = run_transfer_with_idle(fake_daemon("stall", b"payload".to_vec()), 7, false, idle)
            .unwrap_err();
        assert!(stalled.contains("Device connection lost"), "{stalled}");
        assert!(started.elapsed() < Duration::from_secs(5), "a stall outlived the idle limit");
    }

    #[test]
    fn transfer_maps_daemon_failures_to_documented_messages() {
        let payload = b"payload".to_vec();
        let auth = run_transfer(fake_daemon("auth_fail", payload.clone()), 7, false).unwrap_err();
        assert!(auth.contains("Authentication failed"), "{auth}");
        let source =
            run_transfer(fake_daemon("source_unavailable", payload.clone()), 7, false).unwrap_err();
        assert!(source.contains("no longer the scanned file"), "{source}");
        let mode = run_transfer(fake_daemon("mode_mismatch", payload.clone()), 7, false).unwrap_err();
        assert!(mode.contains("Daemon identity changed"), "{mode}");
        let size = run_transfer(fake_daemon("size_mismatch", payload.clone()), 7, false).unwrap_err();
        assert!(size.contains("Source changed during export"), "{size}");
        let short = run_transfer(fake_daemon("short", payload), 7, false).unwrap_err();
        assert!(short.contains("connection lost during transfer"), "{short}");
    }

    #[test]
    fn cancelled_transfer_reports_cancellation() {
        // Registry-touching tests share the global single-export registry.
        static SERIAL: Mutex<()> = Mutex::new(());
        let _serial = SERIAL.lock().unwrap();

        let payload = b"payload".to_vec();
        let address = fake_daemon("stall", payload);
        let directory = temp_dir("cancel");
        let part = directory.join(".part");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .unwrap();
        crate::ACTIVE_EXPORTS.lock().unwrap().insert("export-cancel-1".into(), ActiveExport {
            cancelled: Arc::new(AtomicBool::new(false)),
            progress_pending: Arc::new(AtomicBool::new(false)),
            socket: None,
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let progress = quiet_progress();
        let handle = std::thread::spawn({
            let cancelled = cancelled.clone();
            let pending = pending.clone();
            move || {
                read_daemon_file(
                    address,
                    "AUTH a\nREAD b\n",
                    7,
                    false,
                    &mut file,
                    &cancelled,
                    &pending,
                    &progress,
                    "export-cancel-1",
                    EXPORT_IDLE_TIMEOUT,
                )
            }
        });
        // Wait until the engine published its socket, then cancel exactly like
        // the cancel_export command would.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut registered = false;
        while std::time::Instant::now() < deadline {
            registered = crate::ACTIVE_EXPORTS.lock().unwrap().get("export-cancel-1")
                .is_some_and(|active| active.socket.is_some());
            if registered {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(registered, "engine never registered its socket");
        cancelled.store(true, Ordering::SeqCst);
        if let Some(active) = crate::ACTIVE_EXPORTS.lock().unwrap().get_mut("export-cancel-1") {
            if let Some(socket) = active.socket.take() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        let error = handle.join().unwrap().unwrap_err();
        assert_eq!(error, "Export cancelled");
        crate::ACTIVE_EXPORTS.lock().unwrap().remove("export-cancel-1");
        std::fs::remove_dir_all(directory).unwrap();
    }

    // ── full flow ─────────────────────────────────────────────────────────
    #[test]
    fn export_flow_stage_writes_and_commits_without_overwrite() {
        let payload: Vec<u8> = (0..50_000_u32).map(|i| (i % 256) as u8).collect();
        let address = fake_daemon("ok", payload.clone());
        let directory = temp_dir("flow");
        let destination = directory.join("exported.bin");
        let test_plan = plan(&destination, payload.len() as u64);
        let mut binding = binding();
        binding.address = address;
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let progress = quiet_progress();
        let result = run_export(
            destination.clone(),
            &test_plan,
            &binding,
            "export-flow-1",
            &cancelled,
            &pending,
            &progress,
            &|| Ok(()),
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed["status"], "saved");
        assert_eq!(parsed["size"], payload.len() as u64);
        let mut expected = Sha256::new();
        expected.update(&payload);
        assert_eq!(parsed["sha256"], format!("{:x}", expected.finalize()));
        assert_eq!(std::fs::read(&destination).unwrap(), payload);
        // No staging leftovers beside the destination.
        let leftovers: Vec<String> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn staging_collision_preserves_preexisting_part_file() {
        let payload = b"phone payload".to_vec();
        let address = fake_daemon("ok", payload);
        let directory = temp_dir("staging-collision");
        let export_id = "export-collision-1";
        let preexisting = directory.join(format!(".socketsweep-export-{export_id}.part"));
        std::fs::write(&preexisting, b"keep these bytes").unwrap();
        let destination = directory.join("out.bin");
        let test_plan = plan(&destination, 13);
        let mut binding = binding();
        binding.address = address;
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let progress = quiet_progress();
        let error = run_export(
            destination.clone(),
            &test_plan,
            &binding,
            export_id,
            &cancelled,
            &pending,
            &progress,
            &|| Ok(()),
        )
        .unwrap_err();
        assert_eq!(error, "Export staging collision; retry the export.");
        assert_eq!(std::fs::read(&preexisting).unwrap(), b"keep these bytes");
        assert!(!destination.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn part_file_drop_preserves_replaced_staging_file() {
        let directory = temp_dir("part-replaced");
        let part_path = directory.join(".socketsweep-export-replaced.part");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
            .unwrap();
        let guard = PartFile::new(part_path.clone(), &file);
        drop(file);
        let replacement = directory.join("replacement");
        std::fs::write(&replacement, b"foreign staging bytes").unwrap();
        std::fs::rename(&replacement, &part_path).unwrap();
        drop(guard);
        assert_eq!(std::fs::read(&part_path).unwrap(), b"foreign staging bytes");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn part_file_disarm_leaves_existing_file_in_place() {
        let directory = temp_dir("part-disarmed");
        let part_path = directory.join(".socketsweep-export-disarmed.part");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
            .unwrap();
        let mut guard = PartFile::new(part_path.clone(), &file);
        drop(file);
        guard.disarm();
        drop(guard);
        assert!(part_path.exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failed_recheck_after_the_picker_creates_nothing() {
        let payload = b"x".to_vec();
        let address = fake_daemon("ok", payload);
        let directory = temp_dir("recheck-b");
        let destination = directory.join("out.bin");
        let test_plan = plan(&destination, 1);
        let mut binding = binding();
        binding.address = address;
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let progress = quiet_progress();
        let error = run_export(
            destination.clone(),
            &test_plan,
            &binding,
            "export-recheck-b",
            &cancelled,
            &pending,
            &progress,
            &|| {
                Err("The device session changed; reconnect and retry the export.".into())
            },
        )
        .unwrap_err();
        assert!(error.contains("session changed"), "{error}");
        assert!(!destination.exists());
        // Nothing was staged: the destination name is still fresh.
        validate_destination(&destination).unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn failed_recheck_before_commit_discards_the_staging_file() {
        let payload: Vec<u8> = (0..20_000_u32).map(|i| (i % 7) as u8).collect();
        let expected_size = payload.len() as u64;
        let address = fake_daemon("ok", payload);
        let directory = temp_dir("recheck-c");
        let destination = directory.join("out.bin");
        let test_plan = plan(&destination, expected_size);
        let mut binding = binding();
        binding.address = address;
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let progress = quiet_progress();
        let flips = std::sync::atomic::AtomicUsize::new(0);
        let recheck = || {
            let count = flips.fetch_add(1, Ordering::SeqCst);
            if count == 0 {
                Ok(())
            } else {
                Err("The device session ended; reconnect and retry the export.".into())
            }
        };
        let error = run_export(
            destination.clone(),
            &test_plan,
            &binding,
            "export-recheck-c",
            &cancelled,
            &pending,
            &progress,
            &recheck,
        )
        .unwrap_err();
        assert!(error.contains("session ended"), "{error}");
        assert!(!destination.exists());
        let leftovers: Vec<String> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers.len(), 0, "{leftovers:?}");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn run_export_refuses_read_only_sessions_before_touching_the_destination() {
        let destination = temp_dir("export-readonly").join("file.bin");
        let binding = SessionBinding {
            token: "a".repeat(64),
            serial: "serial".into(),
            address: std::net::SocketAddr::from(([127, 0, 0, 1], 1)),
            read_only: true,
        };
        let plan = crate::scan_store::ExportPlan {
            generation: "gen".into(),
            revision: 0,
            path: "/data/app/file.bin".into(),
            name: "file.bin".into(),
            size: 3,
            mtime: 0,
        };
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let error = run_export(
            destination.clone(),
            &plan,
            &binding,
            "export-ro",
            &cancelled,
            &pending,
            &|_: ExportProgress| Ok(()),
            &|| Ok(()),
        )
        .unwrap_err();
        assert!(error.contains("read-only"), "{error}");
        assert!(!destination.exists());
    }

    // ── real daemon: structural confinement ───────────────────────────────
    // The daemon targets Android (POSIX) only; host-compiling it needs a Unix
    // toolchain, so this group mirrors the session tests' cfg gate.
    #[cfg(unix)]
    mod confinement {
        use super::*;

    fn host_daemon() -> PathBuf {
        static COMPILED: std::sync::OnceLock<Result<PathBuf, String>> =
            std::sync::OnceLock::new();
        COMPILED
            .get_or_init(|| {
                let cxx = std::env::var("CXX").unwrap_or_else(|_| "c++".into());
                let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                    .parent()
                    .unwrap()
                    .join("engine/daemon.cpp");
                let binary = temp_dir("daemon-build").join("daemon");
                match std::process::Command::new(cxx)
                    .args(["-std=c++17", "-O2", "-pthread", "-fno-exceptions", "-fno-rtti"])
                    .arg(&source)
                    .arg("-o")
                    .arg(&binary)
                    .status()
                {
                    Ok(status) if status.success() => Ok(binary),
                    Ok(status) => Err(format!("daemon compile failed: {status}")),
                    Err(error) => Err(format!("daemon compile spawn failed: {error}")),
                }
            })
            .clone()
            .unwrap_or_else(|error| panic!("{error}"))
    }

    struct LiveDaemon {
        port: u16,
        directory: PathBuf,
        child: std::process::Child,
        token: String,
    }

    impl Drop for LiveDaemon {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    fn start_live_daemon() -> LiveDaemon {
        let directory = temp_dir("live-daemon");
        let token = "a".repeat(64);
        std::fs::write(directory.join("token"), format!("{token}\n")).unwrap();
        let ready = directory.join("ready");
        let child = std::process::Command::new(host_daemon())
            .args([
                "0",
                directory.join("token").to_str().unwrap(),
                "--session-ready",
                ready.to_str().unwrap(),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let announcement = loop {
            if let Ok(text) = std::fs::read_to_string(&ready) {
                break text;
            }
            if std::time::Instant::now() >= deadline {
                panic!("daemon never announced readiness");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let value: serde_json::Value = serde_json::from_str(announcement.trim()).unwrap();
        LiveDaemon {
            port: value["port"].as_u64().unwrap() as u16,
            directory,
            child,
            token,
        }
    }

    fn daemon_reply(live: &LiveDaemon, command: &str) -> Vec<u8> {
        let mut stream =
            std::net::TcpStream::connect(("127.0.0.1", live.port)).unwrap();
        let payload = format!("AUTH {}\n{command}\n", live.token);
        stream.write_all(payload.as_bytes()).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        response
    }

    fn read_via_daemon(live: &LiveDaemon, path: &str) -> Result<(Vec<u8>, String), String> {
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", live.port)).unwrap();
        let payload = format!("AUTH {}\nREAD {path}\n", live.token);
        stream.write_all(payload.as_bytes()).unwrap();
        let mut reader = BufReader::new(stream);
        let mut header = String::new();
        reader.read_line(&mut header).map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_str(header.trim())
            .map_err(|_| format!("bad header: {header}"))?;
        if value["status"] != "ok" {
            return Err(format!(
                "{}|{}",
                value["code"].as_str().unwrap_or(""),
                value["message"].as_str().unwrap_or("")
            ));
        }
        let size = value["size"].as_u64().unwrap() as usize;
        let mut content = vec![0_u8; size];
        reader.read_exact(&mut content).map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        hasher.update(&content);
        Ok((content, format!("{:x}", hasher.finalize())))
    }

    #[test]
    fn daemon_read_confines_exports_to_regular_files_beneath_the_scan_root() {
        let live = start_live_daemon();
        let tree = live.directory.join("tree");
        std::fs::create_dir_all(tree.join("sub")).unwrap();
        let payload: Vec<u8> = (0..64_000_u32).map(|i| ((i * 7) % 256) as u8).collect();
        std::fs::write(tree.join("sub").join("file.bin"), &payload).unwrap();

        // Pin the scan root exactly like a successful scan does. The stream
        // body carries binary length prefixes, so compare bytes, not UTF-8.
        let scan = daemon_reply(&live, &format!("SCAN_STREAM {}", tree.display()));
        // A successful stream ends with a terminal "done" frame and zero errors.
        let done_marker = b"\"type\":\"done\"";
        assert!(
            scan.windows(done_marker.len()).any(|window| window == done_marker),
            "{}",
            String::from_utf8_lossy(&scan)
        );

        let file_path = tree.join("sub").join("file.bin").display().to_string();
        let (content, digest) = read_via_daemon(&live, &file_path).unwrap();
        assert_eq!(content, payload);
        let mut expected = Sha256::new();
        expected.update(&payload);
        assert_eq!(digest, format!("{:x}", expected.finalize()));

        // A swapped symlink must never redirect the read, even to a readable target.
        std::fs::remove_file(tree.join("sub").join("file.bin")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hostname", tree.join("sub").join("file.bin")).unwrap();
        #[cfg(not(unix))]
        std::fs::write(&tree.join("sub").join("file.bin"), b"smuggled").unwrap();
        let error = read_via_daemon(&live, &file_path).unwrap_err();
        assert!(error.contains("source_unavailable"), "{error}");

        // Out-of-root, missing, and directory targets fail without reading.
        let outside = read_via_daemon(&live, "/etc/hostname");
        assert!(
            matches!(&outside, Err(message) if message.contains("invalid_path")),
            "{outside:?}"
        );
        let missing = read_via_daemon(&live, &tree.join("gone.bin").display().to_string());
        assert!(
            matches!(&missing, Err(message) if message.contains("source_unavailable")),
            "{missing:?}"
        );
        let directory_reply = read_via_daemon(&live, &tree.join("sub").display().to_string());
        assert!(
            matches!(&directory_reply, Err(message) if message.contains("source_unavailable")),
            "{directory_reply:?}"
        );
    }

    // The assembled engine against the real daemon: real READ framing, real
    // streaming, real staging and commit — no mock in the path.
    #[test]
    fn export_engine_streams_the_real_daemon_into_a_fresh_destination() {
        let live = start_live_daemon();
        let tree = live.directory.join("tree");
        std::fs::create_dir_all(&tree).unwrap();
        let payload: Vec<u8> = (0..131_072_u32).map(|i| ((i * 31) % 256) as u8).collect();
        std::fs::write(tree.join("video.bin"), &payload).unwrap();
        let scan = daemon_reply(&live, &format!("SCAN_STREAM {}", tree.display()));
        let done_marker = b"\"type\":\"done\"";
        assert!(
            scan.windows(done_marker.len()).any(|window| window == done_marker),
            "{}",
            String::from_utf8_lossy(&scan)
        );

        let destination_dir = temp_dir("export-destination");
        let destination = destination_dir.join("video.bin");
        let binding = SessionBinding {
            token: live.token.clone(),
            serial: "test-serial".into(),
            address: std::net::SocketAddr::from(([127, 0, 0, 1], live.port)),
            read_only: false,
        };
        let plan = crate::scan_store::ExportPlan {
            generation: "gen".into(),
            revision: 0,
            path: tree.join("video.bin").display().to_string(),
            name: "video.bin".into(),
            size: payload.len() as u64,
            mtime: 0,
        };
        let cancelled = AtomicBool::new(false);
        let pending = AtomicBool::new(false);
        let stages = std::sync::Mutex::new(Vec::new());
        let result = run_export(
            destination.clone(),
            &plan,
            &binding,
            "export-e2e",
            &cancelled,
            &pending,
            &|progress: ExportProgress| {
                stages.lock().unwrap().push((progress.stage, progress.bytes_copied, progress.total_bytes));
                // The real frontend acks each message (acknowledge_export_progress);
                // mirror that here so coalescing does not swallow later stages.
                pending.store(false, Ordering::SeqCst);
                Ok(())
            },
            &|| Ok(()),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["status"], "saved");
        assert_eq!(value["name"], "video.bin");
        let mut expected = Sha256::new();
        expected.update(&payload);
        assert_eq!(value["sha256"], format!("{:x}", expected.finalize()));
        assert_eq!(std::fs::read(&destination).unwrap(), payload);
        let stages = stages.into_inner().unwrap();
        assert!(stages.iter().any(|(stage, _, _)| *stage == "transferring"));
        assert!(stages.iter().any(|(stage, _, _)| *stage == "committing"));
        // No staging leftovers beside the published file.
        let leftovers: Vec<String> = std::fs::read_dir(&destination_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, vec!["video.bin".to_string()], "{leftovers:?}");
        std::fs::remove_dir_all(&destination_dir).unwrap();
    }
    } // confinement


    // ── bulk export ───────────────────────────────────────────────────────
    #[test]
    fn bulk_names_are_portable_and_never_reuse_an_existing_name() {
        assert_eq!(portable_file_name("a:b?c*.txt"), "a_b_c_.txt");
        assert_eq!(portable_file_name("x\\y<z>|\"w\u{7}"), "x_y_z___w_");
        assert_eq!(portable_file_name("notes. . "), "notes");
        assert_eq!(portable_file_name("..."), "file");
        assert_eq!(portable_file_name("con.txt"), "_con.txt");
        assert_eq!(portable_file_name("LPT1"), "_LPT1");
        assert_eq!(portable_file_name("console.txt"), "console.txt");
        assert_eq!(portable_file_name(".nomedia"), ".nomedia");

        let directory = temp_dir("bulk-names");
        std::fs::write(directory.join("photo.jpg"), b"existing").unwrap();
        std::fs::write(directory.join("photo (2).jpg"), b"existing").unwrap();
        let mut taken = std::collections::HashSet::new();
        let name = |taken: &mut _, name| {
            fresh_destination(&directory, name, taken).unwrap().file_name().unwrap().to_string_lossy().into_owned()
        };
        assert_eq!(name(&mut taken, "photo.jpg"), "photo (3).jpg");
        assert_eq!(name(&mut taken, "PHOTO.jpg"), "PHOTO (4).jpg");
        // A dangling symlink counts as taken, exactly like a file.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("missing", directory.join("link.txt")).unwrap();
            assert_eq!(name(&mut taken, "link.txt"), "link (2).txt");
        }
        assert_eq!(name(&mut taken, "fresh.mp4"), "fresh.mp4");
        assert_eq!(name(&mut taken, "fresh.mp4"), "fresh (2).mp4");
        assert_eq!(name(&mut taken, ".nomedia"), ".nomedia");
        let long = format!("{}.txt", "é".repeat(200));
        let first = name(&mut taken, &long);
        let second = name(&mut taken, &long);
        assert!(first.len() <= 255 && second.len() <= 255, "{} {}", first.len(), second.len());
        assert!(second.ends_with(" (2).txt"), "{second}");
        assert!(std::fs::read(directory.join("photo.jpg")).unwrap() == b"existing");
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Serves one `READ` per connection from `files` (path → bytes); a path
    /// missing from the map gets a `source_unavailable` refusal. Every path
    /// requested is recorded in order.
    fn bulk_daemon(files: Vec<(String, Vec<u8>)>) -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let mut reader = BufReader::new(stream);
                let (mut auth, mut command) = (String::new(), String::new());
                if reader.read_line(&mut auth).is_err() || reader.read_line(&mut command).is_err() {
                    continue;
                }
                let path = command.trim_end().trim_start_matches("READ ").to_string();
                seen.lock().unwrap().push(path.clone());
                let mut stream = reader.into_inner();
                match files.iter().find(|(candidate, _)| *candidate == path) {
                    Some((_, bytes)) => {
                        let _ = stream.write_all(format!(
                            "{{\"status\":\"ok\",\"size\":{},\"uid\":2000,\"read_only\":false}}\n",
                            bytes.len()
                        ).as_bytes());
                        let _ = stream.write_all(bytes);
                    }
                    None => {
                        let _ = stream.write_all(b"{\"status\":\"error\",\"code\":\"source_unavailable\",\"message\":\"gone\"}\n");
                    }
                }
                let _ = stream.shutdown(Shutdown::Both);
            }
        });
        (address, requests)
    }

    fn bulk_plan(path: &str, name: &str, size: u64) -> crate::scan_store::ExportPlan {
        crate::scan_store::ExportPlan {
            generation: "generation-a".into(),
            revision: 0,
            path: path.into(),
            name: name.into(),
            size,
            mtime: 0,
        }
    }

    #[test]
    fn bulk_export_saves_every_file_in_order_and_counts_progress_across_them() {
        let (address, requests) = bulk_daemon(vec![
            ("/sdcard/a/song.mp3".into(), b"first".to_vec()),
            ("/sdcard/b/song.mp3".into(), b"second!".to_vec()),
            ("/sdcard/c/what?.txt".into(), b"third".to_vec()),
        ]);
        let directory = temp_dir("bulk-flow");
        std::fs::write(directory.join("song.mp3"), b"keep me").unwrap();
        let mut binding = binding();
        binding.address = address;
        let plans = [
            bulk_plan("/sdcard/a/song.mp3", "song.mp3", 5),
            bulk_plan("/sdcard/b/song.mp3", "song.mp3", 7),
            bulk_plan("/sdcard/c/what?.txt", "what?.txt", 5),
        ];
        let progress = Mutex::new(Vec::new());
        let pending = AtomicBool::new(false);
        let record = |update: ExportProgress| {
            progress.lock().unwrap().push((update.bytes_copied, update.total_bytes, update.item, update.items));
            pending.store(false, Ordering::SeqCst);
            Ok(())
        };
        let result = run_bulk_export(
            &directory, &plans, &binding, "bulk-export-1", &AtomicBool::new(false), &pending, &record, &|| Ok(()),
        )
        .unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["count"], 3);
        assert_eq!(result["size"], 17);
        let names: Vec<_> = result["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["song (2).mp3", "song (3).mp3", "what_.txt"]);
        assert_eq!(std::fs::read(directory.join("song.mp3")).unwrap(), b"keep me");
        assert_eq!(std::fs::read(directory.join("song (2).mp3")).unwrap(), b"first");
        assert_eq!(std::fs::read(directory.join("song (3).mp3")).unwrap(), b"second!");
        assert_eq!(std::fs::read(directory.join("what_.txt")).unwrap(), b"third");
        assert_eq!(*requests.lock().unwrap(), ["/sdcard/a/song.mp3", "/sdcard/b/song.mp3", "/sdcard/c/what?.txt"]);
        let progress = progress.into_inner().unwrap();
        assert!(progress.iter().all(|&(_, total, _, items)| total == 17 && items == Some(3)), "{progress:?}");
        assert!(progress.iter().any(|&(copied, _, item, _)| item == Some(3) && copied >= 12), "{progress:?}");
        assert!(progress.windows(2).all(|pair| pair[0].0 <= pair[1].0), "{progress:?}");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 4, "staging files were left behind");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn bulk_export_stops_at_the_first_failure_and_keeps_what_it_saved() {
        let (address, requests) = bulk_daemon(vec![("/sdcard/one.txt".into(), b"one".to_vec())]);
        let directory = temp_dir("bulk-stop");
        let mut binding = binding();
        binding.address = address;
        let plans = [
            bulk_plan("/sdcard/one.txt", "one.txt", 3),
            bulk_plan("/sdcard/gone.txt", "gone.txt", 4),
            bulk_plan("/sdcard/never.txt", "never.txt", 5),
        ];
        let progress = quiet_progress();
        let error = run_bulk_export(
            &directory, &plans, &binding, "bulk-export-2", &AtomicBool::new(false), &AtomicBool::new(false), &progress, &|| Ok(()),
        )
        .unwrap_err();
        assert!(error.starts_with("Saved 1 of 3 files, then stopped: "), "{error}");
        assert!(error.contains("no longer the scanned file"), "{error}");
        assert_eq!(*requests.lock().unwrap(), ["/sdcard/one.txt", "/sdcard/gone.txt"]);
        let left: Vec<_> = std::fs::read_dir(&directory).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["one.txt"]);

        // A failure on the first file reads like a single export's failure,
        // and a failed recheck or a read-only session sends nothing.
        let first = run_bulk_export(
            &directory, &plans[1..], &binding, "bulk-export-3", &AtomicBool::new(false), &AtomicBool::new(false), &progress, &|| Ok(()),
        )
        .unwrap_err();
        assert!(first.contains("no longer the scanned file") && !first.starts_with("Saved"), "{first}");
        let stale = run_bulk_export(
            &directory, &plans, &binding, "bulk-export-4", &AtomicBool::new(false), &AtomicBool::new(false), &progress,
            &|| Err("The device session changed; reconnect and retry the export.".into()),
        )
        .unwrap_err();
        assert!(stale.starts_with("The device session changed"), "{stale}");
        binding.read_only = true;
        let read_only = run_bulk_export(
            &directory, &plans, &binding, "bulk-export-5", &AtomicBool::new(false), &AtomicBool::new(false), &progress, &|| Ok(()),
        )
        .unwrap_err();
        assert!(read_only.contains("read-only root sessions"), "{read_only}");
        assert_eq!(requests.lock().unwrap().len(), 3, "a refused run reached the phone");
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
