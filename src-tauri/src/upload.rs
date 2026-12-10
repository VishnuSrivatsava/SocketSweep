//! Upload files from the computer into a scanned phone folder (docs/upload.md).
//!
//! Rust owns the file picker and the phone folder: the frontend sends only a
//! scanned folder's node ID. Each file goes through the daemon's `PUT`, which
//! stages it beside the target and publishes it with a rename that refuses an
//! existing name. When a name is taken, the next free `name (2).ext` is tried,
//! so nothing on the phone is ever replaced. Closing the connection (Cancel,
//! an unplugged cable) makes the phone remove the partial file.

use crate::export::{ExportProgress, ProgressSink, SessionBinding};
use serde::Deserialize;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Longest file name the phone's filesystem accepts, in bytes.
pub(crate) const MAX_NAME_BYTES: usize = 255;
/// The most files one upload accepts.
pub(crate) const MAX_UPLOAD_FILES: usize = 1000;
/// One file may be at most this large; matches the daemon.
const MAX_UPLOAD_BYTES: u64 = 64 << 30;
/// How many numbered names (`name (2).ext`…) to try when a name is taken.
const MAX_NAME_COPIES: u32 = 99;
const STAGING_PREFIX: &str = ".socketsweep-upload-";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The phone accepting no bytes for this long means it went away.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// The phone syncs the whole file before it answers, which can take a while.
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(120);
const CHUNK_BYTES: usize = 64 * 1024;
pub(crate) const CANCELLED: &str = "Upload cancelled";
const LOST: &str = "Device connection lost. Reconnect and retry.";

#[derive(Deserialize)]
struct Reply {
    status: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

/// A computer file's name, checked against what the phone accepts. Returns
/// a reason when it cannot be used.
pub(crate) fn phone_name(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("A selected file's name is not valid text, so it cannot be uploaded.")?;
    if name == "." || name == ".." || name.contains(['/', '\0', '\r', '\n']) {
        return Err(format!("{name} cannot be used as a file name on the phone."));
    }
    if name.len() > MAX_NAME_BYTES {
        return Err(format!("{name} is too long for a file name on the phone."));
    }
    if name.starts_with(STAGING_PREFIX) {
        return Err(format!("{name} is a name SocketSweep reserves for partial uploads."));
    }
    Ok(name.to_string())
}

/// `name` for the first try, then `name (2).ext`, `name (3).ext`…
fn candidate(name: &str, copy: u32) -> String {
    if copy == 1 {
        return name.to_string();
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= 32 => name.split_at(dot),
        _ => (name, ""),
    };
    crate::export::fitted_name(stem, &format!(" ({copy})"), extension)
}

fn refusal(reply: &Reply, name: &str) -> String {
    match reply.code.as_deref() {
        Some("no_space") => format!("Not enough free space on the phone for {name}."),
        Some("too_large") => format!("{name} is larger than one upload allows (64 GB)."),
        Some("upload_disabled") => {
            "Upload is unavailable in read-only root sessions; scan in normal mode instead.".into()
        }
        Some("invalid_name") => format!("{name} cannot be used as a file name on the phone."),
        Some("no_scan_root" | "scan_root_changed" | "folder_unavailable" | "invalid_path") => {
            "The folder changed since the scan; rescan and retry.".into()
        }
        _ => reply.message.clone().unwrap_or_else(|| "Upload failed on the phone.".into()),
    }
}

/// What happened to one attempt at one name.
enum Attempt {
    Uploaded,
    NameTaken,
}

struct Transfer<'a> {
    binding: &'a SessionBinding,
    upload_id: &'a str,
    cancelled: &'a AtomicBool,
    progress_pending: &'a AtomicBool,
    send: ProgressSink<'a>,
}

impl Transfer<'_> {
    fn check_cancelled(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::SeqCst) { Err(CANCELLED.into()) } else { Ok(()) }
    }

    /// At most one progress message waits for the page; the rest coalesce.
    fn progress(&self, stage: &'static str, copied: u64, total: u64, item: u32, items: u32) -> Result<(), String> {
        self.check_cancelled()?;
        if self.progress_pending.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Ok(());
        }
        (self.send)(ExportProgress {
            export_id: self.upload_id.to_string(),
            stage,
            bytes_copied: copied,
            total_bytes: total,
            item: Some(item),
            items: Some(items),
        })
    }

    fn connect(&self) -> Result<TcpStream, String> {
        self.check_cancelled()?;
        let stream = TcpStream::connect_timeout(&self.binding.address, CONNECT_TIMEOUT).map_err(|_| LOST.to_string())?;
        // A socket the phone already closed can refuse these calls (macOS says
        // EINVAL); that is a lost connection, not an error to show raw.
        stream.set_write_timeout(Some(IDLE_TIMEOUT)).map_err(|_| self.lost())?;
        stream.set_read_timeout(Some(IDLE_TIMEOUT)).map_err(|_| self.lost())?;
        // Publish the socket so Cancel can unblock a parked write or read.
        let mut active = crate::ACTIVE_EXPORTS.lock().map_err(|_| "Upload state is unavailable")?;
        self.check_cancelled()?;
        if let Some(active) = active.get_mut(self.upload_id) {
            active.socket = Some(stream.try_clone().map_err(|_| self.lost())?);
        }
        Ok(stream)
    }

    fn lost(&self) -> String {
        if self.cancelled.load(Ordering::SeqCst) { CANCELLED.into() } else { LOST.into() }
    }

    /// Sends `file` as `target`. `progress` gets the bytes sent so far.
    #[allow(clippy::too_many_arguments)]
    fn put(
        &self,
        file: &mut std::fs::File,
        size: u64,
        mtime: Option<u64>,
        target: &str,
        name: &str,
        progress: &dyn Fn(&'static str, u64) -> Result<(), String>,
    ) -> Result<Attempt, String> {
        let mut stream = self.connect()?;
        // The phone copy keeps the file's date; "-" leaves the phone's own.
        let mtime = mtime.map_or_else(|| "-".to_string(), |seconds| seconds.to_string());
        let payload = crate::command_payload(&format!("PUT {size} {mtime} {target}"), &self.binding.token)?;
        stream.write_all(payload.as_bytes()).map_err(|_| self.lost())?;
        let mut reader = BufReader::new(stream.try_clone().map_err(|_| self.lost())?);
        let reply = read_reply(&mut reader).map_err(|error| if self.cancelled.load(Ordering::SeqCst) { CANCELLED.into() } else { error })?;
        match reply.status.as_str() {
            "ready" => {}
            "error" if reply.code.as_deref() == Some("exists") => return Ok(Attempt::NameTaken),
            "error" => return Err(refusal(&reply, name)),
            _ => return Err("The phone returned an invalid upload response.".into()),
        }
        let mut buffer = vec![0_u8; CHUNK_BYTES];
        let mut sent = 0_u64;
        while sent < size {
            let want = usize::try_from(size - sent).unwrap_or(CHUNK_BYTES).min(CHUNK_BYTES);
            let read = match file.read(&mut buffer[..want]) {
                Ok(0) => return Err(format!("{name} got shorter while it was being uploaded; nothing was saved.")),
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(format!("Cannot read {name}: {error}")),
            };
            stream.write_all(&buffer[..read]).map_err(|_| self.lost())?;
            sent += read as u64;
            progress("transferring", sent)?;
        }
        progress("committing", sent)?;
        stream.set_read_timeout(Some(PUBLISH_TIMEOUT)).map_err(|_| self.lost())?;
        let reply = read_reply(&mut reader).map_err(|error| if self.cancelled.load(Ordering::SeqCst) { CANCELLED.into() } else { error })?;
        match reply.status.as_str() {
            "ok" if reply.size == Some(size) => Ok(Attempt::Uploaded),
            "error" if reply.code.as_deref() == Some("exists") => Ok(Attempt::NameTaken),
            "error" => Err(refusal(&reply, name)),
            _ => Err("The phone returned an invalid upload response.".into()),
        }
    }
}

fn read_reply(reader: &mut impl BufRead) -> Result<Reply, String> {
    let mut line = Vec::new();
    match reader.take(4096).read_until(b'\n', &mut line) {
        Ok(0) | Err(_) => return Err(LOST.into()),
        Ok(_) if line.last() != Some(&b'\n') => return Err("The phone returned an invalid upload response.".into()),
        Ok(_) => {}
    }
    serde_json::from_slice(&line).map_err(|_| "The phone returned an invalid upload response.".into())
}

/// One local file to upload, opened and measured before any transfer.
struct Source {
    file: std::fs::File,
    name: String,
    size: u64,
    /// Modification time in seconds since the epoch, when the computer has one.
    mtime: Option<u64>,
}

fn open_source(path: &Path) -> Result<Source, String> {
    let name = phone_name(path)?;
    // Windows cannot open a folder as a file at all, so say what it is first.
    if std::fs::metadata(path).is_ok_and(|metadata| !metadata.is_file()) {
        return Err(format!("{name} is not a regular file."));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("Cannot open {name}: {e}"))?;
    let metadata = file.metadata().map_err(|e| format!("Cannot read {name}: {e}"))?;
    if !metadata.is_file() {
        return Err(format!("{name} is not a regular file."));
    }
    if metadata.len() > MAX_UPLOAD_BYTES {
        return Err(format!("{name} is larger than one upload allows (64 GB)."));
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_secs())
        .filter(|&seconds| seconds <= i64::MAX as u64);
    Ok(Source { file, name, size: metadata.len(), mtime })
}

/// Uploads `files` into the phone folder `plan.folder`, in order. The first
/// failure stops the run; files already uploaded stay, and the error says how
/// many there were.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_upload(
    plan: &crate::scan_store::UploadPlan,
    files: &[PathBuf],
    binding: &SessionBinding,
    upload_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    recheck: &dyn Fn() -> Result<(), String>,
) -> Result<String, String> {
    if binding.read_only {
        return Err("Upload is unavailable in read-only root sessions; scan in normal mode instead.".into());
    }
    if files.is_empty() || files.len() > MAX_UPLOAD_FILES {
        return Err(format!("Choose between 1 and {MAX_UPLOAD_FILES} files to upload."));
    }
    // Every file is checked before the first byte moves.
    let mut sources = files.iter().map(|path| open_source(path)).collect::<Result<Vec<_>, _>>()?;
    let count = sources.len() as u32;
    let total = sources.iter().fold(0_u64, |sum, source| sum.saturating_add(source.size));
    let transfer = Transfer { binding, upload_id, cancelled, progress_pending, send };
    let folder = plan.folder.trim_end_matches('/');
    let mut uploaded: Vec<serde_json::Value> = Vec::new();
    let mut offset = 0_u64;
    let mut taken = std::collections::HashSet::new();
    for (index, source) in sources.iter_mut().enumerate() {
        let item = index as u32 + 1;
        let step = (|| {
            transfer.progress("transferring", offset, total, item, count)?;
            recheck()?;
            for copy in 1..=MAX_NAME_COPIES {
                let name = candidate(&source.name, copy);
                // Two picked files with one name: the second gets a number.
                // Shared storage ignores case, so compare without it.
                if !taken.insert(name.to_lowercase()) {
                    continue;
                }
                let target = format!("{folder}/{name}");
                let progress = |stage, sent: u64| transfer.progress(stage, offset.saturating_add(sent), total, item, count);
                match transfer.put(&mut source.file, source.size, source.mtime, &target, &source.name, &progress)? {
                    Attempt::Uploaded => return Ok((name, target)),
                    Attempt::NameTaken => {
                        // The daemon refused before reading any bytes, or
                        // after them; either way start the file over.
                        use std::io::Seek;
                        source.file.rewind().map_err(|e| format!("Cannot read {}: {e}", source.name))?;
                    }
                }
            }
            Err(format!("Too many files named {} already exist in this folder.", source.name))
        })();
        match step {
            Ok((name, path)) => {
                offset = offset.saturating_add(source.size);
                uploaded.push(serde_json::json!({ "name": name, "path": path, "size": source.size }));
            }
            Err(error) if uploaded.is_empty() => return Err(error),
            Err(error) => {
                return Err(format!("Uploaded {} of {count} files, then stopped: {error}", uploaded.len()));
            }
        }
    }
    Ok(serde_json::json!({
        "status": "uploaded",
        "folder": folder,
        "count": count,
        "size": total,
        "files": uploaded,
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn temp_dir(label: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let unique = NEXT.fetch_add(1, Ordering::Relaxed);
        let directory = std::env::temp_dir().join(format!("socketsweep-upload-{label}-{}-{unique}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir(&directory).unwrap();
        directory
    }

    /// A fake daemon over one folder: refuses existing names like the real
    /// one and records each upload's target and bytes.
    struct Phone {
        address: std::net::SocketAddr,
        files: Arc<Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
        refuse: Option<&'static str>,
    }

    impl Phone {
        fn start(existing: &[&str], refuse: Option<&'static str>, close_after: Option<usize>) -> Phone {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let files = Arc::new(Mutex::new(existing.iter().map(|name| (format!("/sdcard/Download/{name}"), b"old".to_vec())).collect::<std::collections::BTreeMap<_, _>>()));
            let shared = files.clone();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut auth = String::new();
                    let mut command = String::new();
                    reader.read_line(&mut auth).unwrap();
                    reader.read_line(&mut command).unwrap();
                    let rest = command.trim_end().strip_prefix("PUT ").unwrap();
                    let (size, rest) = rest.split_once(' ').unwrap();
                    let (mtime, target) = rest.split_once(' ').unwrap();
                    assert!(mtime.parse::<u64>().is_ok(), "the file's date is sent");
                    let size: usize = size.parse().unwrap();
                    if let Some(code) = refuse {
                        writeln!(stream, "{{\"status\":\"error\",\"code\":\"{code}\",\"message\":\"refused\"}}").unwrap();
                        continue;
                    }
                    if shared.lock().unwrap().contains_key(target) {
                        writeln!(stream, "{{\"status\":\"error\",\"code\":\"exists\",\"message\":\"exists\"}}").unwrap();
                        continue;
                    }
                    writeln!(stream, "{{\"status\":\"ready\"}}").unwrap();
                    let mut body = vec![0_u8; size];
                    if let Some(limit) = close_after {
                        let _ = reader.read_exact(&mut body[..limit]);
                        continue;
                    }
                    reader.read_exact(&mut body).unwrap();
                    shared.lock().unwrap().insert(target.to_string(), body);
                    writeln!(stream, "{{\"status\":\"ok\",\"size\":{size}}}").unwrap();
                }
            });
            Phone { address, files, refuse }
        }

        fn binding(&self) -> SessionBinding {
            SessionBinding { token: "0".repeat(64), serial: "serial-1".into(), address: self.address, read_only: false }
        }
    }

    fn plan() -> crate::scan_store::UploadPlan {
        crate::scan_store::UploadPlan { generation: "g".into(), revision: 0, folder: "/sdcard/Download".into() }
    }

    fn upload(phone: &Phone, files: &[PathBuf], id: &str, cancelled: &AtomicBool) -> Result<String, String> {
        let pending = AtomicBool::new(false);
        let sink = |_progress: ExportProgress| Ok(());
        let _ = phone.refuse;
        run_upload(&plan(), files, &phone.binding(), id, cancelled, &pending, &sink, &|| Ok(()))
    }

    #[test]
    fn uploads_bytes_and_numbers_names_that_are_taken() {
        let local = temp_dir("names");
        let photo = local.join("photo.jpg");
        std::fs::write(&photo, b"new photo").unwrap();
        let other = temp_dir("names-other");
        let second = other.join("photo.jpg");
        std::fs::write(&second, b"second photo").unwrap();
        let notes = local.join("notes");
        std::fs::write(&notes, b"").unwrap();
        let phone = Phone::start(&["photo.jpg", "photo (2).jpg"], None, None);
        let result = upload(&phone, &[photo, second, notes], "upload-names", &AtomicBool::new(false)).unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["count"], 3);
        assert_eq!(result["size"], 21);
        let names: Vec<_> = result["files"].as_array().unwrap().iter().map(|file| file["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, ["photo (3).jpg", "photo (4).jpg", "notes"]);
        let files = phone.files.lock().unwrap();
        assert_eq!(files["/sdcard/Download/photo.jpg"], b"old");
        assert_eq!(files["/sdcard/Download/photo (2).jpg"], b"old");
        assert_eq!(files["/sdcard/Download/photo (3).jpg"], b"new photo");
        assert_eq!(files["/sdcard/Download/photo (4).jpg"], b"second photo");
        assert_eq!(files["/sdcard/Download/notes"], b"");
        let _ = std::fs::remove_dir_all(local);
        let _ = std::fs::remove_dir_all(other);
    }

    #[test]
    fn phone_refusals_become_plain_reasons() {
        let local = temp_dir("refused");
        let file = local.join("big.bin");
        std::fs::write(&file, b"x").unwrap();
        for (code, expected) in [
            ("no_space", "Not enough free space on the phone for big.bin."),
            ("folder_unavailable", "The folder changed since the scan; rescan and retry."),
            ("upload_disabled", "Upload is unavailable in read-only root sessions; scan in normal mode instead."),
        ] {
            let phone = Phone::start(&[], Some(code), None);
            assert_eq!(upload(&phone, std::slice::from_ref(&file), "upload-refused", &AtomicBool::new(false)).unwrap_err(), expected);
        }
        let _ = std::fs::remove_dir_all(local);
    }

    #[test]
    fn a_phone_that_hangs_up_mid_file_fails_and_a_cancel_says_cancelled() {
        let local = temp_dir("lost");
        let file = local.join("video.mp4");
        std::fs::write(&file, vec![7_u8; 3 * CHUNK_BYTES]).unwrap();
        let phone = Phone::start(&[], None, Some(CHUNK_BYTES));
        let error = upload(&phone, std::slice::from_ref(&file), "upload-lost", &AtomicBool::new(false)).unwrap_err();
        assert_eq!(error, LOST);
        assert!(phone.files.lock().unwrap().is_empty());
        let phone = Phone::start(&[], None, None);
        assert_eq!(upload(&phone, &[file], "upload-cancel", &AtomicBool::new(true)).unwrap_err(), CANCELLED);
        assert!(phone.files.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(local);
    }

    #[test]
    fn names_the_phone_cannot_take_are_refused_before_any_transfer() {
        assert_eq!(phone_name(Path::new("/tmp/photo.jpg")).unwrap(), "photo.jpg");
        assert!(phone_name(Path::new("/tmp/.socketsweep-upload-1.part")).is_err());
        assert!(phone_name(Path::new(&format!("/tmp/{}", "n".repeat(256)))).is_err());
        assert!(phone_name(Path::new("/tmp/line\nbreak")).is_err());
        assert_eq!(candidate("photo.jpg", 2), "photo (2).jpg");
        assert_eq!(candidate(".hidden", 3), ".hidden (3)");
        assert_eq!(candidate("archive", 4), "archive (4)");
        let long = format!("{}.jpg", "n".repeat(251));
        assert_eq!(candidate(&long, 12).len(), MAX_NAME_BYTES);
        let local = temp_dir("folder");
        let phone = Phone::start(&[], None, None);
        let error = upload(&phone, std::slice::from_ref(&local), "upload-folder", &AtomicBool::new(false)).unwrap_err();
        assert!(error.ends_with("is not a regular file."), "{error}");
        let _ = std::fs::remove_dir_all(local);
    }
}
