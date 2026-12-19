//! Upload files from the computer into a scanned phone folder (docs/upload.md).
//!
//! Rust owns the file picker and the phone folder: the frontend sends only a
//! scanned folder's node ID. Each file goes through the daemon's `PUT`, which
//! stages it beside the target and publishes it with a rename that refuses an
//! existing name. When a name is taken, the next free `name (2).ext` is tried,
//! so nothing on the phone is ever replaced. Closing the connection (Cancel,
//! an unplugged cable) makes the phone remove the partial file.
//!
//! A folder (picked, or dropped with files) is copied with everything in it:
//! the daemon's `MKDIR` creates each folder new, and refuses a name that
//! exists, so a folder upload only ever writes into folders it created. The
//! top folder gets the next free `name (2)` when its name is taken.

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
/// The most folders one upload creates.
pub(crate) const MAX_UPLOAD_FOLDERS: usize = 1000;
/// How deep a picked folder may go. The phone allows 64 levels below the
/// scan root, and the target folder already uses some of them.
const MAX_UPLOAD_DEPTH: usize = 32;
/// Computer bookkeeping files that are never copied to the phone.
const IGNORED_NAMES: [&str; 3] = [".DS_Store", "Thumbs.db", "desktop.ini"];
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

    /// Creates the new folder `target`; an existing name is `NameTaken`.
    fn mkdir(&self, target: &str, name: &str) -> Result<Attempt, String> {
        let mut stream = self.connect()?;
        let payload = crate::command_payload(&format!("MKDIR {target}"), &self.binding.token)?;
        stream.write_all(payload.as_bytes()).map_err(|_| self.lost())?;
        let mut reader = BufReader::new(stream);
        let reply = read_reply(&mut reader).map_err(|error| if self.cancelled.load(Ordering::SeqCst) { CANCELLED.into() } else { error })?;
        match reply.status.as_str() {
            "ok" => Ok(Attempt::Uploaded),
            "error" if reply.code.as_deref() == Some("exists") => Ok(Attempt::NameTaken),
            "error" => Err(refusal(&reply, name)),
            _ => Err("The phone returned an invalid upload response.".into()),
        }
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

/// One local file to upload, measured before any transfer and opened only
/// when its turn comes.
struct LocalFile {
    path: PathBuf,
    name: String,
    size: u64,
    /// Modification time in seconds since the epoch, when the computer has one.
    mtime: Option<u64>,
}

/// A local folder and what it holds, in name order.
struct LocalFolder {
    name: String,
    folders: Vec<LocalFolder>,
    files: Vec<LocalFile>,
}

/// One picked or dropped item.
enum Item {
    File(LocalFile),
    Folder(LocalFolder),
}

#[derive(Default)]
struct Totals {
    files: usize,
    folders: usize,
    bytes: u64,
    /// Links and special files inside picked folders, which are not copied.
    skipped: usize,
    /// The longest path below the target folder, in bytes and in levels.
    longest: usize,
    deepest: usize,
}

fn modified(metadata: &std::fs::Metadata) -> Option<u64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_secs())
        .filter(|&seconds| seconds <= i64::MAX as u64)
}

fn local_file(path: &Path, name: String, metadata: &std::fs::Metadata) -> Result<LocalFile, String> {
    if metadata.len() > MAX_UPLOAD_BYTES {
        return Err(format!("{name} is larger than one upload allows (64 GB)."));
    }
    Ok(LocalFile { path: path.to_path_buf(), name, size: metadata.len(), mtime: modified(metadata) })
}

impl Totals {
    fn add_file(&mut self, file: &LocalFile, relative: usize, depth: usize) -> Result<(), String> {
        self.files += 1;
        if self.files > MAX_UPLOAD_FILES {
            return Err(format!("Choose at most {MAX_UPLOAD_FILES} files to upload at once."));
        }
        self.bytes = self.bytes.saturating_add(file.size);
        self.reach(relative + file.name.len(), depth);
        Ok(())
    }

    fn reach(&mut self, relative: usize, depth: usize) {
        self.longest = self.longest.max(relative);
        self.deepest = self.deepest.max(depth);
    }
}

/// Reads a picked folder. Links are never followed: a link or special file
/// inside it is skipped and counted. `relative` is the byte length of the
/// folder's path below the target, `depth` its level (1 for the picked one).
fn read_folder(path: &Path, name: String, relative: usize, depth: usize, totals: &mut Totals) -> Result<LocalFolder, String> {
    if depth > MAX_UPLOAD_DEPTH {
        return Err(format!("{name} is nested too deeply to upload (more than {MAX_UPLOAD_DEPTH} levels)."));
    }
    totals.folders += 1;
    if totals.folders > MAX_UPLOAD_FOLDERS {
        return Err(format!("Choose at most {MAX_UPLOAD_FOLDERS} folders to upload at once."));
    }
    totals.reach(relative, depth);
    let entries = std::fs::read_dir(path).map_err(|e| format!("Cannot read {name}: {e}"))?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot read {name}: {e}"))?;
        children.push(entry.path());
    }
    children.sort();
    let mut folder = LocalFolder { name, folders: Vec::new(), files: Vec::new() };
    for child in children {
        if child.file_name().and_then(|name| name.to_str()).is_some_and(|name| IGNORED_NAMES.contains(&name)) {
            continue;
        }
        let child_name = phone_name(&child)?;
        let metadata = std::fs::symlink_metadata(&child).map_err(|e| format!("Cannot read {child_name}: {e}"))?;
        let child_relative = relative + 1 + child_name.len();
        if metadata.is_dir() {
            folder.folders.push(read_folder(&child, child_name, child_relative, depth + 1, totals)?);
        } else if metadata.is_file() {
            let file = local_file(&child, child_name, &metadata)?;
            totals.add_file(&file, relative + 1, depth + 1)?;
            folder.files.push(file);
        } else {
            totals.skipped += 1;
        }
    }
    Ok(folder)
}

/// Measures every picked or dropped path before the first byte moves.
fn read_items(paths: &[PathBuf], upload_folders: bool) -> Result<(Vec<Item>, Totals), String> {
    let mut totals = Totals::default();
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let name = phone_name(path)?;
        // A picked item is what the user chose, so a link to it is followed.
        let metadata = std::fs::metadata(path).map_err(|e| format!("Cannot read {name}: {e}"))?;
        if metadata.is_dir() {
            if !upload_folders {
                return Err("The connected daemon does not support folder uploads. Rebuild or update SocketSweep and reconnect.".into());
            }
            items.push(Item::Folder(read_folder(path, name.clone(), name.len(), 1, &mut totals)?));
        } else if metadata.is_file() {
            let file = local_file(path, name, &metadata)?;
            totals.add_file(&file, 0, 0)?;
            items.push(Item::File(file));
        } else {
            return Err(format!("{name} is not a regular file."));
        }
    }
    Ok((items, totals))
}

/// Opens `file` for its turn and checks it is still the file that was measured.
fn open_local(file: &LocalFile) -> Result<std::fs::File, String> {
    let name = &file.name;
    // Windows cannot open a folder as a file at all, so say what it is first.
    if std::fs::metadata(&file.path).is_ok_and(|metadata| !metadata.is_file()) {
        return Err(format!("{name} is not a regular file."));
    }
    let opened = std::fs::File::open(&file.path).map_err(|e| format!("Cannot open {name}: {e}"))?;
    let metadata = opened.metadata().map_err(|e| format!("Cannot read {name}: {e}"))?;
    if !metadata.is_file() {
        return Err(format!("{name} is not a regular file."));
    }
    if metadata.len() != file.size {
        return Err(format!("{name} changed after it was chosen; nothing of it was saved."));
    }
    Ok(opened)
}

/// One upload run: places items into phone folders and keeps the tally.
struct Run<'a> {
    transfer: Transfer<'a>,
    recheck: &'a dyn Fn() -> Result<(), String>,
    total: u64,
    count: u32,
    offset: u64,
    item: u32,
    uploaded: Vec<serde_json::Value>,
    folders: Vec<serde_json::Value>,
    created: usize,
}

impl Run<'_> {
    /// Tries `name`, then `name (2)`… in `parent` until `attempt` succeeds.
    /// Two items with one name get numbers too; shared storage ignores case.
    fn claim(
        &self,
        parent: &str,
        name: &str,
        taken: &mut std::collections::HashSet<String>,
        attempt: &mut dyn FnMut(&str) -> Result<Attempt, String>,
    ) -> Result<(String, String), String> {
        for copy in 1..=MAX_NAME_COPIES {
            let candidate = candidate(name, copy);
            if !taken.insert(candidate.to_lowercase()) {
                continue;
            }
            let target = format!("{parent}/{candidate}");
            if let Attempt::Uploaded = attempt(&target)? {
                return Ok((candidate, target));
            }
        }
        Err(format!("Too many items named {name} already exist in this folder."))
    }

    fn file(&mut self, parent: &str, file: &LocalFile, taken: &mut std::collections::HashSet<String>) -> Result<(), String> {
        self.item += 1;
        let (item, count, total, offset) = (self.item, self.count, self.total, self.offset);
        self.transfer.progress("transferring", offset, total, item, count)?;
        (self.recheck)()?;
        let mut opened = open_local(file)?;
        let transfer = &self.transfer;
        let progress = |stage, sent: u64| transfer.progress(stage, offset.saturating_add(sent), total, item, count);
        let (name, path) = self.claim(parent, &file.name, taken, &mut |target| {
            let attempt = transfer.put(&mut opened, file.size, file.mtime, target, &file.name, &progress)?;
            if let Attempt::NameTaken = attempt {
                // The daemon refused before reading any bytes, or after
                // them; either way start the file over.
                use std::io::Seek;
                opened.rewind().map_err(|e| format!("Cannot read {}: {e}", file.name))?;
            }
            Ok(attempt)
        })?;
        self.offset = self.offset.saturating_add(file.size);
        self.uploaded.push(serde_json::json!({ "name": name, "path": path, "size": file.size }));
        Ok(())
    }

    /// Creates `folder` in `parent`, numbered when its name is taken, then
    /// everything in it. `top` marks a picked or dropped folder.
    fn folder(&mut self, parent: &str, folder: &LocalFolder, taken: &mut std::collections::HashSet<String>, top: bool) -> Result<(), String> {
        self.transfer.progress("transferring", self.offset, self.total, self.item.max(1), self.count.max(1))?;
        (self.recheck)()?;
        let transfer = &self.transfer;
        // Inside a folder this upload created, a taken name can only be another
        // item from the same computer folder whose name differs only in case;
        // it gets a number like any other.
        let (name, path) = self.claim(parent, &folder.name, taken, &mut |target| transfer.mkdir(target, &folder.name))?;
        self.created += 1;
        if top {
            self.folders.push(serde_json::json!({ "name": name, "path": path }));
        }
        let mut inside = std::collections::HashSet::new();
        for child in &folder.folders {
            self.folder(&path, child, &mut inside, false)?;
        }
        for file in &folder.files {
            self.file(&path, file, &mut inside)?;
        }
        Ok(())
    }
}

/// Uploads `paths` (files and folders) into the phone folder `plan.folder`,
/// in order. The first failure stops the run; what was already uploaded
/// stays, and the error says how much that was.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_upload(
    plan: &crate::scan_store::UploadPlan,
    paths: &[PathBuf],
    binding: &SessionBinding,
    upload_folders: bool,
    upload_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    recheck: &dyn Fn() -> Result<(), String>,
) -> Result<String, String> {
    if binding.read_only {
        return Err("Upload is unavailable in read-only root sessions; scan in normal mode instead.".into());
    }
    if paths.is_empty() || paths.len() > MAX_UPLOAD_FILES {
        return Err(format!("Choose between 1 and {MAX_UPLOAD_FILES} items to upload."));
    }
    let folder = plan.folder.trim_end_matches('/');
    // Every file and folder is measured before the first byte moves.
    let (items, totals) = read_items(paths, upload_folders)?;
    if totals.files == 0 && totals.folders == 0 {
        return Err("There is nothing to upload.".into());
    }
    // Room for the numbered name " (99)" and "PUT <size> <mtime> " on the
    // longest path; the phone also limits how deep a path goes.
    let folder_depth = folder.split('/').filter(|part| !part.is_empty()).count();
    if folder.len() + 1 + totals.longest + 5 + "PUT 18446744073709551615 9223372036854775807 ".len() > crate::MAX_COMMAND_BYTES
        || folder_depth + totals.deepest.max(1) > 64
    {
        return Err("A path inside the chosen folder is too long to upload here.".into());
    }
    let mut run = Run {
        transfer: Transfer { binding, upload_id, cancelled, progress_pending, send },
        recheck,
        total: totals.bytes,
        count: totals.files as u32,
        offset: 0,
        item: 0,
        uploaded: Vec::new(),
        folders: Vec::new(),
        created: 0,
    };
    let mut taken = std::collections::HashSet::new();
    for item in &items {
        let step = match item {
            Item::File(file) => run.file(folder, file, &mut taken),
            Item::Folder(local) => run.folder(folder, local, &mut taken, true),
        };
        if let Err(error) = step {
            if run.uploaded.is_empty() && run.created == 0 {
                return Err(error);
            }
            let done = match (run.uploaded.len(), run.created) {
                (files, 0) => format!("Uploaded {files} of {} files", run.count),
                (files, folders) => format!(
                    "Uploaded {files} of {} files and created {folders} folder{}",
                    run.count,
                    if folders == 1 { "" } else { "s" },
                ),
            };
            return Err(format!("{done}, then stopped: {error}"));
        }
    }
    Ok(serde_json::json!({
        "status": "uploaded",
        "folder": folder,
        "count": run.count,
        "size": run.total,
        "files": run.uploaded,
        "folders": run.folders,
        "created_folders": run.created,
        "skipped": totals.skipped,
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
    /// one (ignoring case, like shared storage) and records each upload's
    /// target and bytes, and each folder it creates.
    struct Phone {
        address: std::net::SocketAddr,
        files: Arc<Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
        folders: Arc<Mutex<std::collections::BTreeSet<String>>>,
        refuse: Option<&'static str>,
    }

    impl Phone {
        fn start(existing: &[&str], refuse: Option<&'static str>, close_after: Option<usize>) -> Phone {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let files = Arc::new(Mutex::new(existing.iter().map(|name| (format!("/sdcard/Download/{name}"), b"old".to_vec())).collect::<std::collections::BTreeMap<_, _>>()));
            let shared = files.clone();
            let folders = Arc::new(Mutex::new(std::collections::BTreeSet::from(["/sdcard/Download".to_string()])));
            let made = folders.clone();
            let taken = move |target: &str, files: &std::collections::BTreeMap<String, Vec<u8>>, folders: &std::collections::BTreeSet<String>| {
                let target = target.to_lowercase();
                files.keys().chain(folders.iter()).any(|path| path.to_lowercase() == target)
            };
            let parent_exists = |target: &str, folders: &std::collections::BTreeSet<String>| {
                folders.contains(&target[..target.rfind('/').unwrap()])
            };
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut auth = String::new();
                    let mut command = String::new();
                    reader.read_line(&mut auth).unwrap();
                    reader.read_line(&mut command).unwrap();
                    if let Some(target) = command.trim_end().strip_prefix("MKDIR ") {
                        let files = shared.lock().unwrap();
                        let mut folders = made.lock().unwrap();
                        if taken(target, &files, &folders) {
                            writeln!(stream, "{{\"status\":\"error\",\"code\":\"exists\",\"message\":\"exists\"}}").unwrap();
                        } else if !parent_exists(target, &folders) {
                            writeln!(stream, "{{\"status\":\"error\",\"code\":\"folder_unavailable\",\"message\":\"no\"}}").unwrap();
                        } else {
                            folders.insert(target.to_string());
                            writeln!(stream, "{{\"status\":\"ok\"}}").unwrap();
                        }
                        continue;
                    }
                    let rest = command.trim_end().strip_prefix("PUT ").unwrap();
                    let (size, rest) = rest.split_once(' ').unwrap();
                    let (mtime, target) = rest.split_once(' ').unwrap();
                    assert!(mtime.parse::<u64>().is_ok(), "the file's date is sent");
                    let size: usize = size.parse().unwrap();
                    if let Some(code) = refuse {
                        writeln!(stream, "{{\"status\":\"error\",\"code\":\"{code}\",\"message\":\"refused\"}}").unwrap();
                        continue;
                    }
                    if !parent_exists(target, &made.lock().unwrap()) {
                        writeln!(stream, "{{\"status\":\"error\",\"code\":\"folder_unavailable\",\"message\":\"no\"}}").unwrap();
                        continue;
                    }
                    if taken(target, &shared.lock().unwrap(), &made.lock().unwrap()) {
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
            Phone { address, files, folders, refuse }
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
        run_upload(&plan(), files, &phone.binding(), true, id, cancelled, &pending, &sink, &|| Ok(()))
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
        // A name the phone cannot take anywhere inside a picked folder stops
        // the upload before any folder is created.
        let local = temp_dir("folder");
        std::fs::write(local.join("fine.txt"), b"x").unwrap();
        std::fs::write(local.join(".socketsweep-upload-1.part"), b"x").unwrap();
        let phone = Phone::start(&[], None, None);
        let error = upload(&phone, std::slice::from_ref(&local), "upload-folder", &AtomicBool::new(false)).unwrap_err();
        assert!(error.ends_with("is a name SocketSweep reserves for partial uploads."), "{error}");
        assert_eq!(phone.folders.lock().unwrap().len(), 1);
        assert!(phone.files.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(local);
    }

    fn upload_with(phone: &Phone, paths: &[PathBuf], recheck: &dyn Fn() -> Result<(), String>) -> Result<serde_json::Value, String> {
        let pending = AtomicBool::new(false);
        let sink = |_progress: ExportProgress| Ok(());
        run_upload(&plan(), paths, &phone.binding(), true, "upload-tree", &AtomicBool::new(false), &pending, &sink, recheck)
            .map(|result| serde_json::from_str(&result).unwrap())
    }

    #[test]
    fn unsupported_folder_upload_refuses_the_entire_batch_before_transfer() {
        let local = temp_dir("unsupported-folder");
        let folder = local.join("folder");
        // A folder exceeding the traversal depth must still fail on the
        // missing capability before its contents are inspected.
        let deep = (0..=MAX_UPLOAD_DEPTH).fold(folder.clone(), |path, _| path.join("d"));
        std::fs::create_dir_all(deep).unwrap();
        let file = local.join("file.txt");
        std::fs::write(&file, b"contents").unwrap();
        let phone = Phone::start(&[], None, None);
        let original_folders = phone.folders.lock().unwrap().clone();
        let pending = AtomicBool::new(false);
        let cancelled = AtomicBool::new(false);
        let sink = |_| Ok(());
        let upload = |paths: &[PathBuf]| {
            run_upload(&plan(), paths, &phone.binding(), false, "upload-legacy", &cancelled, &pending, &sink, &|| Ok(()))
        };
        let error = upload(&[file.clone(), folder]).unwrap_err();
        assert!(error.contains("does not support folder uploads"));
        assert!(phone.files.lock().unwrap().is_empty());
        assert_eq!(*phone.folders.lock().unwrap(), original_folders);
        assert!(upload(&[file]).is_ok());
        assert_eq!(phone.files.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(local);
    }

    #[test]
    fn a_folder_is_copied_whole_into_a_new_folder() {
        let local = temp_dir("tree");
        let trip = local.join("Trip");
        std::fs::create_dir_all(trip.join("day 1")).unwrap();
        std::fs::create_dir_all(trip.join("empty")).unwrap();
        std::fs::write(trip.join("a.jpg"), b"aaa").unwrap();
        std::fs::write(trip.join("day 1").join("b.jpg"), b"bbbb").unwrap();
        std::fs::write(trip.join(".DS_Store"), b"junk").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(local.join("elsewhere"), trip.join("link")).unwrap();
        let notes = local.join("notes.txt");
        std::fs::write(&notes, b"n").unwrap();
        // A folder named Trip is already there (in another case): the upload
        // makes "Trip (2)" and never writes into the existing one.
        let phone = Phone::start(&[], None, None);
        phone.folders.lock().unwrap().insert("/sdcard/Download/TRIP".into());
        let result = upload_with(&phone, &[trip.clone(), notes], &|| Ok(())).unwrap();
        assert_eq!(result["count"], 3);
        assert_eq!(result["size"], 8);
        assert_eq!(result["created_folders"], 3);
        assert_eq!(result["skipped"], if cfg!(unix) { 1 } else { 0 });
        assert_eq!(result["folders"], serde_json::json!([{ "name": "Trip (2)", "path": "/sdcard/Download/Trip (2)" }]));
        let files = phone.files.lock().unwrap();
        assert_eq!(files.keys().collect::<Vec<_>>(), [
            "/sdcard/Download/Trip (2)/a.jpg",
            "/sdcard/Download/Trip (2)/day 1/b.jpg",
            "/sdcard/Download/notes.txt",
        ]);
        assert_eq!(files["/sdcard/Download/Trip (2)/day 1/b.jpg"], b"bbbb");
        assert!(phone.folders.lock().unwrap().contains("/sdcard/Download/Trip (2)/empty"));
        let _ = std::fs::remove_dir_all(local);
    }

    #[test]
    fn folders_that_are_too_deep_or_too_full_are_refused_before_any_transfer() {
        let local = temp_dir("deep");
        let mut deep = local.join("deep");
        for level in 0..MAX_UPLOAD_DEPTH {
            deep = deep.join(format!("{level}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        let phone = Phone::start(&[], None, None);
        let error = upload_with(&phone, &[local.join("deep")], &|| Ok(())).unwrap_err();
        assert!(error.contains("nested too deeply"), "{error}");
        let many = local.join("many");
        std::fs::create_dir(&many).unwrap();
        for index in 0..=MAX_UPLOAD_FILES {
            std::fs::write(many.join(format!("{index}")), b"").unwrap();
        }
        let error = upload_with(&phone, &[many], &|| Ok(())).unwrap_err();
        assert_eq!(error, format!("Choose at most {MAX_UPLOAD_FILES} files to upload at once."));
        let empty = local.join("nothing");
        std::fs::create_dir(&empty).unwrap();
        std::fs::write(empty.join(".DS_Store"), b"").unwrap();
        // An empty folder is still a folder to create.
        assert_eq!(upload_with(&phone, &[empty], &|| Ok(())).unwrap()["created_folders"], 1);
        assert!(phone.files.lock().unwrap().is_empty());
        assert_eq!(phone.folders.lock().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(local);
    }

    #[test]
    fn a_file_that_changes_after_it_was_measured_stops_the_run() {
        let local = temp_dir("changed");
        let folder = local.join("set");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("1.txt"), b"one").unwrap();
        std::fs::write(folder.join("2.txt"), b"two").unwrap();
        let phone = Phone::start(&[], None, None);
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let second = folder.join("2.txt");
        let recheck = || {
            // Checks run before the folder, then before each file.
            if checks.fetch_add(1, Ordering::SeqCst) == 2 {
                std::fs::write(&second, b"longer now").unwrap();
            }
            Ok(())
        };
        let error = upload_with(&phone, &[folder], &recheck).unwrap_err();
        assert_eq!(error, "Uploaded 1 of 2 files and created 1 folder, then stopped: 2.txt changed after it was chosen; nothing of it was saved.");
        assert_eq!(phone.files.lock().unwrap().keys().collect::<Vec<_>>(), ["/sdcard/Download/set/1.txt"]);
        let _ = std::fs::remove_dir_all(local);
    }
}
