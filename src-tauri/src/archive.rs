//! Archive (#272): save files to the PC, check every copy, and only then free
//! them on the phone (docs/archive.md).
//!
//! Each file is saved exactly as a bulk export saves it: staged, size-checked
//! and published without replacing anything. The published copy is then read
//! back from disk and must hash to what arrived from the phone. Once every
//! file is saved, the phone hashes each original with `HASH full`, which also
//! refuses a file whose size or modification time differs from the scan. Only
//! files whose phone hash equals their copy's hash may be deleted; the caller
//! deletes them under the operation lock. Every other file stays on the phone.

use crate::duplicates::{self, WholeFile};
use crate::export::{self, ExportProgress, ProgressSink, Saved, SessionBinding};
use crate::scan_store::{DuplicateCandidate, ExportPlan};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const CANCELLED: &str = "Archive cancelled";
const READ_BACK_CHUNK: usize = 1024 * 1024;

/// One selected file: its scan ID and what the export flow needs.
pub(crate) struct Item {
    pub id: u32,
    pub plan: ExportPlan,
}

/// A file that stays on the phone, and why. `copy` is the saved copy, if any.
#[derive(Debug, PartialEq)]
pub(crate) struct Kept {
    pub index: usize,
    pub reason: String,
    pub copy: Option<String>,
}

/// The result of saving and checking: files safe to delete, files to keep.
pub(crate) struct Checked {
    /// Indexes into the items, in order, each with its verified copy.
    pub verified: Vec<(usize, Saved)>,
    pub kept: Vec<Kept>,
    /// Why the run stopped early, if it did.
    pub stopped: Option<String>,
    pub cancelled: bool,
}

/// SHA-256 and length of a file as it now reads from disk.
fn read_back(path: &Path, cancelled: &AtomicBool) -> Result<(u64, String), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("Cannot read the saved copy back: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; READ_BACK_CHUNK];
    let mut length = 0_u64;
    loop {
        if cancelled.load(Ordering::SeqCst) {
            return Err(CANCELLED.into());
        }
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Cannot read the saved copy back: {e}")),
        };
        hasher.update(&buffer[..read]);
        length += read as u64;
    }
    Ok((length, format!("{:x}", hasher.finalize())))
}

/// Saves `items` into `folder`, reads each copy back, then has the phone hash
/// every original. The first failure stops the saving; files saved before it
/// are still checked. Cancel keeps every file on the phone.
#[allow(clippy::too_many_arguments)]
pub(crate) fn save_and_check(
    folder: &Path,
    items: &[Item],
    binding: &SessionBinding,
    archive_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    recheck: &dyn Fn() -> Result<(), String>,
) -> Result<Checked, String> {
    if binding.read_only {
        return Err("Archive is available in normal-mode scans only.".into());
    }
    if !folder.is_dir() {
        return Err("Choose an existing folder to archive into.".into());
    }
    let count = u32::try_from(items.len()).map_err(|_| "Too many files selected.")?;
    let total = items.iter().fold(0_u64, |sum, item| sum.saturating_add(item.plan.size));
    let mut taken = std::collections::HashSet::from([
        format!(".socketsweep-export-{archive_id}.part").to_lowercase(),
    ]);
    let mut saved: Vec<(usize, Saved)> = Vec::with_capacity(items.len());
    let mut kept = Vec::new();
    let mut stopped = None;
    let mut offset = 0_u64;
    for (index, item) in items.iter().enumerate() {
        let position = index as u32 + 1;
        let forward = |progress: ExportProgress| {
            send(ExportProgress {
                bytes_copied: offset.saturating_add(progress.bytes_copied),
                total_bytes: total,
                item: Some(position),
                items: Some(count),
                ..progress
            })
        };
        let step = export::progress_stage(cancelled, progress_pending, &forward, archive_id, "transferring", 0, 0)
            .and_then(|()| export::fresh_destination(folder, &item.plan.name, &mut taken))
            .and_then(|destination| {
                export::save_file(destination, &item.plan, binding, archive_id, cancelled, progress_pending, &forward, recheck)
            });
        let file = match step {
            Ok(file) => file,
            Err(error) => {
                let error = if cancelled.load(Ordering::SeqCst) { CANCELLED.to_string() } else { error };
                kept.push(Kept { index, reason: format!("Not copied: {error}"), copy: None });
                stopped = Some(error);
                break;
            }
        };
        offset = offset.saturating_add(file.size);
        // The copy on disk, not the bytes in flight, is what must match.
        match read_back(Path::new(&file.path), cancelled) {
            Ok((length, digest)) if length == file.size && digest == file.sha256 => {
                if let Some(caveat) = file.caveat {
                    let reason = format!("Copied, but kept on the phone because the destination folder could not be synced: {caveat}");
                    kept.push(Kept { index, reason: reason.clone(), copy: Some(file.path) });
                    stopped = Some(reason);
                    break;
                }
                saved.push((index, file));
            }
            Ok(_) => {
                let reason = "The saved copy does not read back as received".to_string();
                kept.push(Kept { index, reason: reason.clone(), copy: Some(file.path) });
                stopped = Some(reason);
                break;
            }
            Err(error) => {
                kept.push(Kept { index, reason: error.clone(), copy: Some(file.path) });
                stopped = Some(error);
                break;
            }
        }
    }
    let reached = saved.len() + kept.len();
    for index in reached..items.len() {
        kept.push(Kept { index, reason: "Not copied: the archive stopped before this file".into(), copy: None });
    }
    if cancelled.load(Ordering::SeqCst) {
        return Ok(cancelled_run(saved, kept));
    }
    if saved.is_empty() {
        return Ok(Checked { verified: Vec::new(), kept, stopped, cancelled: false });
    }

    // The phone reads every original whole and refuses any that changed.
    let candidates: Vec<DuplicateCandidate> = saved
        .iter()
        .map(|(index, file)| DuplicateCandidate { id: *index as u32, size: file.size, mtime: items[*index].plan.mtime })
        .collect();
    let checked_total = candidates.iter().map(|file| file.size).sum();
    let verify_progress = |progress: duplicates::DuplicateProgress| {
        let item = u32::try_from(progress.files_done + 1).unwrap_or(u32::MAX).min(saved.len() as u32);
        send(ExportProgress {
            export_id: archive_id.to_string(),
            stage: "verifying",
            bytes_copied: progress.bytes_done,
            total_bytes: checked_total,
            item: Some(item),
            items: Some(saved.len() as u32),
        })
    };
    progress_pending.store(false, Ordering::SeqCst);
    let phone = duplicates::hash_whole(
        &candidates,
        binding,
        archive_id,
        cancelled,
        progress_pending,
        &verify_progress,
        &|index| Ok(items[index as usize].plan.path.clone()),
    );
    if cancelled.load(Ordering::SeqCst) {
        return Ok(cancelled_run(saved, kept));
    }
    let phone = match phone {
        Ok(phone) => phone,
        Err(error) => {
            for (index, file) in saved {
                kept.push(Kept { index, reason: format!("Copied, but not checked on the phone: {error}"), copy: Some(file.path) });
            }
            kept.sort_by_key(|kept| kept.index);
            return Ok(Checked { verified: Vec::new(), kept, stopped: Some(error), cancelled: false });
        }
    };
    let mut verified = Vec::new();
    for ((index, file), reply) in saved.into_iter().zip(phone) {
        let reason = match reply {
            WholeFile::Hash(hash) if hash == file.sha256 => {
                verified.push((index, file));
                continue;
            }
            WholeFile::Hash(_) => "The phone file no longer matches the copy",
            WholeFile::Changed => "Changed on the phone since the scan",
            WholeFile::Unavailable => "Could not be read on the phone to check the copy",
        };
        kept.push(Kept { index, reason: reason.into(), copy: Some(file.path) });
    }
    kept.sort_by_key(|kept| kept.index);
    Ok(Checked { verified, kept, stopped, cancelled: false })
}

fn cancelled_run(saved: Vec<(usize, Saved)>, mut kept: Vec<Kept>) -> Checked {
    for (index, file) in saved {
        kept.push(Kept { index, reason: "Copied, but the archive was cancelled before deleting it".into(), copy: Some(file.path) });
    }
    kept.sort_by_key(|kept| kept.index);
    Checked { verified: Vec::new(), kept, stopped: Some(CANCELLED.into()), cancelled: true }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{Shutdown, TcpListener};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct PhoneFile {
        content: Vec<u8>,
        mtime: i64,
    }

    /// The fake phone: files by path, plus one change to make right after a
    /// path is read, to model a file edited between the copy and the check.
    #[derive(Default)]
    struct Phone {
        files: HashMap<String, PhoneFile>,
        after_read: Option<(String, PhoneFile)>,
        requests: Vec<String>,
    }

    fn unhex(text: &str) -> String {
        let bytes: Vec<u8> = (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect();
        String::from_utf8(bytes).unwrap()
    }

    /// Serves READ and HASH like the daemon from the in-memory phone.
    fn fake_daemon(phone: Arc<Mutex<Phone>>) -> std::net::SocketAddr {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut auth, mut command) = (String::new(), String::new());
                if reader.read_line(&mut auth).is_err() || reader.read_line(&mut command).is_err() {
                    continue;
                }
                let command = command.trim_end().to_string();
                let mut out = stream;
                let mut phone = phone.lock().unwrap();
                if let Some(path) = command.strip_prefix("READ ") {
                    phone.requests.push(format!("READ {path}"));
                    match phone.files.get(path).cloned() {
                        Some(file) => {
                            let _ = writeln!(out, "{{\"status\":\"ok\",\"size\":{},\"uid\":2000,\"read_only\":false}}", file.content.len());
                            let _ = out.write_all(&file.content);
                        }
                        None => {
                            let _ = out.write_all(b"{\"status\":\"error\",\"code\":\"source_unavailable\",\"message\":\"gone\"}\n");
                        }
                    }
                    if phone.after_read.as_ref().is_some_and(|(changed, _)| changed == path) {
                        let (changed, file) = phone.after_read.take().unwrap();
                        phone.files.insert(changed, file);
                    }
                } else {
                    let fields: Vec<&str> = command.split(' ').collect();
                    assert_eq!(&fields[..2], ["HASH", "full"]);
                    let records: Vec<_> = fields[2..].chunks(3).collect();
                    phone.requests.push(format!("HASH {}", records.len()));
                    writeln!(out, "{{\"status\":\"ok\",\"uid\":2000,\"read_only\":false,\"count\":{}}}", records.len()).unwrap();
                    for record in records {
                        let (size, mtime): (u64, i64) = (record[0].parse().unwrap(), record[1].parse().unwrap());
                        let line = match phone.files.get(&unhex(record[2])) {
                            None => "{\"error\":\"unavailable\"}".to_string(),
                            Some(file) if file.content.len() as u64 != size || file.mtime != mtime => "{\"error\":\"changed\"}".to_string(),
                            Some(file) => format!("{{\"hash\":\"{:x}\",\"complete\":true,\"dev\":1,\"ino\":1}}", Sha256::digest(&file.content)),
                        };
                        writeln!(out, "{line}").unwrap();
                    }
                    writeln!(out, "{{\"status\":\"done\"}}").unwrap();
                }
                let _ = out.shutdown(Shutdown::Both);
            }
        });
        address
    }

    struct Fixture {
        phone: Arc<Mutex<Phone>>,
        binding: SessionBinding,
        items: Vec<Item>,
        folder: std::path::PathBuf,
    }

    impl Fixture {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let folder = std::env::temp_dir().join(format!(
                "socketsweep-archive-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir(&folder).unwrap();
            let phone = Arc::new(Mutex::new(Phone::default()));
            let address = fake_daemon(phone.clone());
            Fixture {
                phone,
                binding: SessionBinding { token: "0".repeat(64), serial: "serial-1".into(), address, read_only: false },
                items: Vec::new(),
                folder,
            }
        }
        fn add(&mut self, name: &str, content: &[u8]) {
            let path = format!("/sdcard/DCIM/{name}");
            self.phone.lock().unwrap().files.insert(path.clone(), PhoneFile { content: content.to_vec(), mtime: 1_700_000_000 });
            self.items.push(Item {
                id: self.items.len() as u32 + 10,
                plan: ExportPlan {
                    generation: "generation-a".into(),
                    revision: 0,
                    path,
                    name: name.into(),
                    size: content.len() as u64,
                    mtime: 1_700_000_000,
                },
            });
        }
        fn run(&self, cancelled: &AtomicBool) -> Checked {
            let pending = AtomicBool::new(false);
            let release = |_: ExportProgress| {
                pending.store(false, Ordering::SeqCst);
                Ok(())
            };
            save_and_check(&self.folder, &self.items, &self.binding, "archive-1", cancelled, &pending, &release, &|| Ok(()))
                .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    fn indexes(checked: &Checked) -> (Vec<usize>, Vec<usize>) {
        (checked.verified.iter().map(|(index, _)| *index).collect(), checked.kept.iter().map(|kept| kept.index).collect())
    }

    #[test]
    fn every_copy_that_matches_the_phone_is_cleared_for_deletion() {
        let mut fixture = Fixture::new("all");
        fixture.add("a.mp4", b"first video");
        fixture.add("b.mp4", b"second video!");
        let checked = fixture.run(&AtomicBool::new(false));
        assert_eq!(indexes(&checked), (vec![0, 1], vec![]));
        assert_eq!(checked.stopped, None);
        assert_eq!(std::fs::read(fixture.folder.join("a.mp4")).unwrap(), b"first video");
        assert_eq!(std::fs::read(fixture.folder.join("b.mp4")).unwrap(), b"second video!");
        // Every file is copied before the phone checks them all at once.
        assert_eq!(fixture.phone.lock().unwrap().requests, ["READ /sdcard/DCIM/a.mp4", "READ /sdcard/DCIM/b.mp4", "HASH 2"]);
    }

    #[test]
    fn a_file_changed_after_its_copy_stays_on_the_phone() {
        let mut fixture = Fixture::new("changed");
        fixture.add("a.mp4", b"first video");
        fixture.add("b.mp4", b"second video");
        fixture.add("c.mp4", b"third video");
        // b changes right after it is copied; c keeps its time but not its bytes.
        fixture.phone.lock().unwrap().after_read =
            Some(("/sdcard/DCIM/b.mp4".into(), PhoneFile { content: b"second VIDEO".to_vec(), mtime: 1_700_000_100 }));
        let checked = fixture.run(&AtomicBool::new(false));
        assert_eq!(indexes(&checked), (vec![0, 2], vec![1]));
        assert_eq!(checked.kept[0].reason, "Changed on the phone since the scan");
        assert!(checked.kept[0].copy.as_deref().is_some_and(|copy| copy.ends_with("b.mp4")), "the copy stays on the PC");

        let mut same_time = Fixture::new("same-time");
        same_time.add("a.mp4", b"first video");
        same_time.phone.lock().unwrap().after_read =
            Some(("/sdcard/DCIM/a.mp4".into(), PhoneFile { content: b"FIRST video".to_vec(), mtime: 1_700_000_000 }));
        let checked = same_time.run(&AtomicBool::new(false));
        assert_eq!(indexes(&checked), (vec![], vec![0]));
        assert_eq!(checked.kept[0].reason, "The phone file no longer matches the copy");
    }

    #[test]
    fn a_failed_copy_keeps_that_file_and_the_rest_but_checks_earlier_copies() {
        let mut fixture = Fixture::new("failed");
        fixture.add("a.mp4", b"first video");
        fixture.add("b.mp4", b"second video");
        fixture.add("c.mp4", b"third video");
        fixture.phone.lock().unwrap().files.remove("/sdcard/DCIM/b.mp4");
        let checked = fixture.run(&AtomicBool::new(false));
        assert_eq!(indexes(&checked), (vec![0], vec![1, 2]));
        assert!(checked.kept[0].reason.starts_with("Not copied: "), "{}", checked.kept[0].reason);
        assert_eq!(checked.kept[0].copy, None);
        assert_eq!(checked.kept[1].reason, "Not copied: the archive stopped before this file");
        assert!(checked.stopped.is_some());
        assert!(!fixture.folder.join("c.mp4").exists());
    }

    #[test]
    fn an_existing_file_is_never_replaced_and_names_are_numbered() {
        let mut fixture = Fixture::new("names");
        std::fs::write(fixture.folder.join("a.mp4"), b"already here").unwrap();
        fixture.add("a.mp4", b"first video");
        let checked = fixture.run(&AtomicBool::new(false));
        assert_eq!(indexes(&checked), (vec![0], vec![]));
        assert_eq!(std::fs::read(fixture.folder.join("a.mp4")).unwrap(), b"already here");
        assert!(checked.verified[0].1.path.ends_with("a (2).mp4"));
    }

    #[test]
    fn cancel_keeps_every_file_on_the_phone() {
        let mut fixture = Fixture::new("cancel");
        fixture.add("a.mp4", b"first video");
        let checked = fixture.run(&AtomicBool::new(true));
        assert!(checked.cancelled);
        assert_eq!(indexes(&checked), (vec![], vec![0]));
        assert_eq!(checked.stopped.as_deref(), Some(CANCELLED));
    }

    #[test]
    fn read_only_sessions_are_refused_before_anything_is_saved() {
        let mut fixture = Fixture::new("read-only");
        fixture.add("a.mp4", b"first video");
        fixture.binding.read_only = true;
        let pending = AtomicBool::new(false);
        let result = save_and_check(
            &fixture.folder, &fixture.items, &fixture.binding, "archive-1", &AtomicBool::new(false), &pending, &|_| Ok(()), &|| Ok(()),
        );
        assert!(result.is_err());
        assert!(fixture.phone.lock().unwrap().requests.is_empty());
    }

    #[test]
    fn a_copy_altered_on_disk_is_never_cleared() {
        let folder_file = std::env::temp_dir().join(format!("socketsweep-archive-readback-{}", std::process::id()));
        std::fs::write(&folder_file, b"on disk").unwrap();
        let (length, digest) = read_back(&folder_file, &AtomicBool::new(false)).unwrap();
        assert_eq!(length, 7);
        assert_eq!(digest, format!("{:x}", Sha256::digest(b"on disk")));
        assert_eq!(read_back(&folder_file, &AtomicBool::new(true)), Err(CANCELLED.to_string()));
        std::fs::remove_file(folder_file).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn dir_sync_failure_keeps_the_original_on_the_phone() {
        use std::os::unix::fs::PermissionsExt;
        // Root ignores mode 0300 and can still open the directory for sync.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let mut fixture = Fixture::new("dir-sync-fail");
        fixture.add("a.mp4", b"first video");
        fixture.add("b.mp4", b"second video");
        std::fs::set_permissions(&fixture.folder, std::fs::Permissions::from_mode(0o300)).unwrap();
        let checked = fixture.run(&AtomicBool::new(false));
        let _ = std::fs::set_permissions(&fixture.folder, std::fs::Permissions::from_mode(0o700));
        assert_eq!(indexes(&checked), (vec![], vec![0, 1]));
        assert!(checked.kept[0].reason.contains("could not be synced"), "{}", checked.kept[0].reason);
        assert!(checked.kept[0].copy.as_deref().is_some_and(|copy| copy.ends_with("a.mp4")));
        assert_eq!(checked.kept[1].reason, "Not copied: the archive stopped before this file");
        assert!(checked.stopped.as_deref().is_some_and(|s| s.contains("directory sync failed")));
        assert_eq!(std::fs::read(fixture.folder.join("a.mp4")).unwrap(), b"first video");
        assert!(!fixture.phone.lock().unwrap().requests.iter().any(|req| req.starts_with("HASH ")));
    }
}
