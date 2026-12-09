//! Duplicate-file detection (#271, docs/duplicates.md).
//!
//! Only files sharing a nonzero size can be identical. The phone hashes them
//! in place with the daemon's `HASH` command, so no file content crosses the
//! cable: first the first and last 64 KiB of each candidate (the whole file
//! when it is at most 128 KiB), then every byte of the files whose samples
//! still match. The daemon refuses any file whose size or modification time
//! differs from the scan, before or after hashing. Hard links to one inode
//! are one file, never a duplicate: deleting one would free nothing.

use crate::export::SessionBinding;
use crate::scan_store::{DuplicateCandidate, DuplicateSet};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Files at most this size are hashed whole in the first pass.
pub(crate) const SAMPLE_LIMIT: u64 = 128 * 1024;
/// Matches `file_hash::MAX_FILES` in the daemon.
const MAX_BATCH_FILES: usize = 256;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The daemon reports progress every 32 MiB of a large file; this long with
/// no line at all means the phone went away.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_LINE_BYTES: u64 = 4 * 1024;
pub(crate) const CANCELLED: &str = "Duplicate check cancelled";
const LOST: &str = "Device connection lost while reading files on the phone. Reconnect and retry.";

#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct DuplicateProgress {
    pub job_id: String,
    /// "sampling" compares the edges of every same-size file; "comparing"
    /// reads whole files whose samples matched.
    pub stage: &'static str,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
}

pub(crate) type ProgressSink<'a> = &'a dyn Fn(DuplicateProgress) -> Result<(), String>;

#[derive(Deserialize)]
struct Header {
    status: String,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    uid: Option<u32>,
    #[serde(default)]
    read_only: Option<bool>,
    #[serde(default)]
    count: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    #[serde(default)]
    progress: Option<u64>,
    #[serde(default)]
    hash: Option<String>,
    #[serde(default)]
    complete: Option<bool>,
    #[serde(default)]
    dev: Option<u64>,
    #[serde(default)]
    ino: Option<u64>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Reply {
    Hash { hash: String, complete: bool, inode: (u64, u64) },
    Changed,
    Unavailable,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Sample,
    Full,
}

impl Mode {
    fn word(self) -> &'static str {
        match self {
            Mode::Sample => "edges",
            Mode::Full => "full",
        }
    }
    /// Bytes the daemon reads for one file in this pass.
    fn bytes(self, size: u64) -> u64 {
        match self {
            Mode::Sample => size.min(SAMPLE_LIMIT),
            Mode::Full => size,
        }
    }
}

/// Shared state of one run: cancellation, progress coalescing and totals.
struct Run<'a> {
    binding: &'a SessionBinding,
    job_id: &'a str,
    cancelled: &'a AtomicBool,
    progress_pending: &'a AtomicBool,
    send: ProgressSink<'a>,
    stage: &'static str,
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    bytes_total: u64,
}

impl Run<'_> {
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::SeqCst) {
            Err(CANCELLED.into())
        } else {
            Ok(())
        }
    }
    fn report(&self) -> Result<(), String> {
        self.check()?;
        // At most one message awaits acknowledgement, as for exports.
        if self
            .progress_pending
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok(());
        }
        (self.send)(DuplicateProgress {
            job_id: self.job_id.to_string(),
            stage: self.stage,
            files_done: self.files_done,
            files_total: self.files_total,
            bytes_done: self.bytes_done.min(self.bytes_total),
            bytes_total: self.bytes_total,
        })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_line(reader: &mut BufReader<TcpStream>, cancelled: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    let read = reader.by_ref().take(MAX_LINE_BYTES + 1).read_until(b'\n', &mut line);
    if cancelled.load(Ordering::SeqCst) {
        return Err(CANCELLED.into());
    }
    match read {
        Ok(0) => Err(LOST.into()),
        Ok(_) if line.last() != Some(&b'\n') => {
            if line.len() as u64 > MAX_LINE_BYTES {
                Err("The phone returned an invalid file check reply".into())
            } else {
                Err(LOST.into())
            }
        }
        Ok(_) => {
            line.pop();
            Ok(line)
        }
        Err(_) => Err(LOST.into()),
    }
}

fn header_error(header: &Header) -> String {
    match header.code.as_deref() {
        Some("hash_disabled") => "Duplicate checks are available in normal-mode scans only.".into(),
        Some("no_scan_root") | Some("scan_root_changed") | Some("invalid_request") => {
            "Duplicate check is no longer available for this scan; rescan and retry.".into()
        }
        _ => header.message.clone().unwrap_or_else(|| "Duplicate check failed; rescan and retry.".into()),
    }
}

/// Hashes one batch with one connection. `paths[i]` belongs to `files[i]`.
fn hash_batch(
    run: &mut Run<'_>,
    mode: Mode,
    files: &[DuplicateCandidate],
    paths: &[String],
) -> Result<Vec<Reply>, String> {
    run.check()?;
    let records: Vec<String> = files
        .iter()
        .zip(paths)
        .map(|(file, path)| format!("{} {} {}", file.size, file.mtime, hex(path.as_bytes())))
        .collect();
    let payload = crate::command_payload(&format!("HASH {} {}", mode.word(), records.join(" ")), &run.binding.token)?;
    let stream = TcpStream::connect_timeout(&run.binding.address, CONNECT_TIMEOUT).map_err(|_| LOST.to_string())?;
    stream.set_write_timeout(Some(CONNECT_TIMEOUT)).map_err(|e| e.to_string())?;
    stream.set_read_timeout(Some(IDLE_TIMEOUT)).map_err(|e| e.to_string())?;
    {
        // Publish the socket, so Cancel unblocks a read at once.
        let mut active = crate::ACTIVE_EXPORTS.lock().map_err(|_| "Duplicate check state is unavailable")?;
        run.check()?;
        if let Some(active) = active.get_mut(run.job_id) {
            active.socket = Some(stream.try_clone().map_err(|e| e.to_string())?);
        }
    }
    (&stream).write_all(payload.as_bytes()).map_err(|_| LOST.to_string())?;
    let mut reader = BufReader::new(stream);
    let header: Header = serde_json::from_slice(&read_line(&mut reader, run.cancelled)?)
        .map_err(|_| "The phone returned an invalid file check reply".to_string())?;
    if header.status != "ok" {
        return Err(header_error(&header));
    }
    // The session's identity is fixed at connect time and must not drift.
    if header.read_only != Some(run.binding.read_only)
        || header.uid.is_none_or(|uid| uid == 0 && !run.binding.read_only)
        || header.count != Some(files.len())
    {
        return Err("Daemon identity changed; reconnect and retry.".into());
    }
    let invalid = || "The phone returned an invalid file check reply".to_string();
    let mut replies = Vec::with_capacity(files.len());
    let mut counted = 0_u64; // bytes of the current file already reported
    while replies.len() < files.len() {
        let line: Line = serde_json::from_slice(&read_line(&mut reader, run.cancelled)?).map_err(|_| invalid())?;
        let expected = mode.bytes(files[replies.len()].size);
        if let Some(progress) = line.progress {
            if progress > expected || progress < counted {
                return Err(invalid());
            }
            run.bytes_done += progress - counted;
            counted = progress;
            run.report()?;
            continue;
        }
        let reply = match (line.hash, line.error.as_deref()) {
            (Some(hash), None) => {
                let complete = line.complete.ok_or_else(invalid)?;
                if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || complete != (mode == Mode::Full || expected == files[replies.len()].size) {
                    return Err(invalid());
                }
                Reply::Hash { hash, complete, inode: (line.dev.ok_or_else(invalid)?, line.ino.ok_or_else(invalid)?) }
            }
            (None, Some("changed")) => Reply::Changed,
            (None, Some("unavailable")) => Reply::Unavailable,
            _ => return Err(invalid()),
        };
        run.bytes_done += expected - counted;
        counted = 0;
        run.files_done += 1;
        replies.push(reply);
        run.report()?;
    }
    let done: Line = serde_json::from_slice(&read_line(&mut reader, run.cancelled)?).map_err(|_| invalid())?;
    if done.status.as_deref() != Some("done") {
        return Err(invalid());
    }
    Ok(replies)
}

/// Hashes `files` in batches that fit one command line. A path too long
/// for any command counts as unavailable without being sent.
fn hash_all(
    run: &mut Run<'_>,
    mode: Mode,
    files: &[DuplicateCandidate],
    path_of: &dyn Fn(u32) -> Result<String, String>,
) -> Result<Vec<Reply>, String> {
    let prefix = format!("HASH {}", mode.word()).len();
    let mut replies = Vec::with_capacity(files.len());
    let mut start = 0;
    while start < files.len() {
        let (mut paths, mut length, mut end) = (Vec::new(), prefix, start);
        while end < files.len() && end - start < MAX_BATCH_FILES {
            let path = path_of(files[end].id)?;
            let record = format!(" {} {} ", files[end].size, files[end].mtime).len() + 2 * path.len();
            if length + record > crate::MAX_COMMAND_BYTES {
                if end == start {
                    // Alone it is still too long: skip it.
                    replies.push(Reply::Unavailable);
                    run.files_done += 1;
                    run.bytes_done += mode.bytes(files[end].size);
                    start += 1;
                    end += 1;
                    continue;
                }
                break;
            }
            length += record;
            paths.push(path);
            end += 1;
        }
        if end > start {
            replies.extend(hash_batch(run, mode, &files[start..end], &paths)?);
        }
        start = end;
    }
    Ok(replies)
}

/// A file with the (device, inode) the phone reported for it.
type Located = (DuplicateCandidate, (u64, u64));
/// Files that hashed alike, keyed by size and digest.
type Matches<T> = HashMap<(u64, String), Vec<T>>;

/// Keeps one entry per inode; a group left with one file is not a duplicate.
fn distinct_files(members: Vec<Located>) -> Option<Vec<u32>> {
    let mut seen = HashSet::new();
    let ids: Vec<u32> = members
        .into_iter()
        .filter(|(_, inode)| seen.insert(*inode))
        .map(|(file, _)| file.id)
        .collect();
    (ids.len() > 1).then_some(ids)
}

/// Finds groups of identical files among same-size `candidates`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn find(
    candidates: Vec<Vec<DuplicateCandidate>>,
    binding: &SessionBinding,
    job_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    path_of: &dyn Fn(u32) -> Result<String, String>,
) -> Result<DuplicateSet, String> {
    if binding.read_only {
        return Err("Duplicate checks are available in normal-mode scans only.".into());
    }
    let mut set = DuplicateSet::default();
    let files: Vec<DuplicateCandidate> = candidates.into_iter().flatten().collect();
    let mut run = Run {
        binding,
        job_id,
        cancelled,
        progress_pending,
        send,
        stage: "sampling",
        files_done: 0,
        files_total: files.len() as u64,
        bytes_done: 0,
        bytes_total: files.iter().map(|file| Mode::Sample.bytes(file.size)).sum(),
    };
    run.report()?;
    let samples = hash_all(&mut run, Mode::Sample, &files, path_of)?;

    // Regroup by size and sample. Complete samples are final digests.
    let mut sampled: Matches<(DuplicateCandidate, (u64, u64), bool)> = HashMap::new();
    for (file, reply) in files.iter().zip(samples) {
        match reply {
            Reply::Hash { hash, complete, inode } => sampled.entry((file.size, hash)).or_default().push((*file, inode, complete)),
            Reply::Changed => set.changed += 1,
            Reply::Unavailable => set.unavailable += 1,
        }
    }
    let mut to_compare = Vec::new();
    for (_, members) in sampled {
        if members.len() < 2 {
            continue;
        }
        if members[0].2 {
            set.groups.extend(distinct_files(members.into_iter().map(|(file, inode, _)| (file, inode)).collect()));
        } else {
            to_compare.extend(members.into_iter().map(|(file, _, _)| file));
        }
    }

    // Read whole files only where the samples could not decide.
    to_compare.sort_unstable_by_key(|file| (std::cmp::Reverse(file.size), file.id));
    run.stage = "comparing";
    run.files_done = 0;
    run.files_total = to_compare.len() as u64;
    run.bytes_done = 0;
    run.bytes_total = to_compare.iter().map(|file| file.size).sum();
    run.progress_pending.store(false, Ordering::SeqCst);
    run.report()?;
    let full = hash_all(&mut run, Mode::Full, &to_compare, path_of)?;
    let mut compared: Matches<Located> = HashMap::new();
    for (file, reply) in to_compare.iter().zip(full) {
        match reply {
            Reply::Hash { hash, inode, .. } => compared.entry((file.size, hash)).or_default().push((*file, inode)),
            Reply::Changed => set.changed += 1,
            Reply::Unavailable => set.unavailable += 1,
        }
    }
    set.groups.extend(compared.into_values().filter_map(distinct_files));
    for group in &mut set.groups {
        group.sort_unstable();
    }
    set.groups.sort_unstable();
    Ok(set)
}

/// What the phone found when it read a whole file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum WholeFile {
    Hash(String),
    /// Its size or modification time differs from the scan.
    Changed,
    Unavailable,
}

/// Hashes every byte of each file on the phone, in order: an archive checks
/// its saved copies against these. Progress reports the "comparing" stage.
#[allow(clippy::too_many_arguments)]
pub(crate) fn hash_whole(
    files: &[DuplicateCandidate],
    binding: &SessionBinding,
    job_id: &str,
    cancelled: &AtomicBool,
    progress_pending: &AtomicBool,
    send: ProgressSink<'_>,
    path_of: &dyn Fn(u32) -> Result<String, String>,
) -> Result<Vec<WholeFile>, String> {
    if binding.read_only {
        return Err("Files can be checked on the phone in normal-mode scans only.".into());
    }
    let mut run = Run {
        binding,
        job_id,
        cancelled,
        progress_pending,
        send,
        stage: "comparing",
        files_done: 0,
        files_total: files.len() as u64,
        bytes_done: 0,
        bytes_total: files.iter().map(|file| file.size).sum(),
    };
    run.report()?;
    Ok(hash_all(&mut run, Mode::Full, files, path_of)?
        .into_iter()
        .map(|reply| match reply {
            Reply::Hash { hash, .. } => WholeFile::Hash(hash),
            Reply::Changed => WholeFile::Changed,
            Reply::Unavailable => WholeFile::Unavailable,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    /// A file as the fake phone sees it now.
    #[derive(Clone)]
    struct PhoneFile {
        content: Vec<u8>,
        mtime: i64,
        inode: u64,
    }

    type Phone = Arc<Mutex<HashMap<String, PhoneFile>>>;

    /// Answers HASH like the daemon, from an in-memory phone. Records every
    /// request's mode and file count.
    fn fake_daemon(phone: Phone, requests: Arc<Mutex<Vec<(String, usize)>>>) -> std::net::SocketAddr {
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
                let fields: Vec<&str> = command.trim_end().split(' ').collect();
                assert_eq!(fields[0], "HASH");
                let mode = fields[1].to_string();
                let records: Vec<_> = fields[2..].chunks(3).collect();
                requests.lock().unwrap().push((mode.clone(), records.len()));
                let mut out = stream;
                writeln!(out, "{{\"status\":\"ok\",\"uid\":2000,\"read_only\":false,\"count\":{}}}", records.len()).unwrap();
                for record in records {
                    let size: u64 = record[0].parse().unwrap();
                    let mtime: i64 = record[1].parse().unwrap();
                    let bytes: Vec<u8> = (0..record[2].len()).step_by(2)
                        .map(|i| u8::from_str_radix(&record[2][i..i + 2], 16).unwrap()).collect();
                    let path = String::from_utf8(bytes).unwrap();
                    let file = phone.lock().unwrap().get(&path).cloned();
                    let line = match file {
                        None => "{\"error\":\"unavailable\"}".to_string(),
                        Some(file) if file.content.len() as u64 != size || file.mtime != mtime => "{\"error\":\"changed\"}".to_string(),
                        Some(file) => {
                            let complete = mode == "full" || size <= SAMPLE_LIMIT;
                            let digest = if complete {
                                Sha256::digest(&file.content)
                            } else {
                                let edge = 64 * 1024;
                                Sha256::digest([&file.content[..edge], &file.content[file.content.len() - edge..]].concat())
                            };
                            if mode == "full" && size > 32 {
                                writeln!(out, "{{\"progress\":{}}}", size / 2).unwrap();
                            }
                            format!("{{\"hash\":\"{:x}\",\"complete\":{complete},\"dev\":1,\"ino\":{}}}", digest, file.inode)
                        }
                    };
                    writeln!(out, "{line}").unwrap();
                }
                writeln!(out, "{{\"status\":\"done\"}}").unwrap();
            }
        });
        address
    }

    struct Fixture {
        phone: Phone,
        requests: Arc<Mutex<Vec<(String, usize)>>>,
        binding: SessionBinding,
        candidates: Vec<DuplicateCandidate>,
        paths: HashMap<u32, String>,
    }

    impl Fixture {
        fn new() -> Self {
            let phone: Phone = Arc::default();
            let requests = Arc::default();
            let address = fake_daemon(phone.clone(), Arc::clone(&requests));
            Fixture {
                phone,
                requests,
                binding: SessionBinding { token: "0".repeat(64), serial: "serial-1".into(), address, read_only: false },
                candidates: Vec::new(),
                paths: HashMap::new(),
            }
        }
        fn add(&mut self, path: &str, content: Vec<u8>, inode: u64) -> u32 {
            let id = self.candidates.len() as u32 + 1;
            self.candidates.push(DuplicateCandidate { id, size: content.len() as u64, mtime: 1_700_000_000 });
            self.phone.lock().unwrap().insert(path.into(), PhoneFile { content, mtime: 1_700_000_000, inode });
            self.paths.insert(id, path.into());
            id
        }
        fn grouped(&self) -> Vec<Vec<DuplicateCandidate>> {
            let mut by_size: HashMap<u64, Vec<DuplicateCandidate>> = HashMap::new();
            for file in &self.candidates {
                by_size.entry(file.size).or_default().push(*file);
            }
            by_size.into_values().filter(|group| group.len() > 1).collect()
        }
        fn find(&self, cancelled: &AtomicBool, progress: &Mutex<Vec<DuplicateProgress>>) -> Result<DuplicateSet, String> {
            let pending = AtomicBool::new(false);
            let send = |update: DuplicateProgress| {
                progress.lock().unwrap().push(update);
                pending.store(false, Ordering::SeqCst);
                Ok(())
            };
            let paths = self.paths.clone();
            find(self.grouped(), &self.binding, "dupes-test", cancelled, &pending, &send, &|id| Ok(paths[&id].clone()))
        }
    }

    fn content(size: usize, seed: u8) -> Vec<u8> {
        (0..size).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
    }

    #[test]
    fn finds_identical_copies_and_tells_same_size_files_apart() {
        let mut fixture = Fixture::new();
        let big = content(300_000, 1);
        let mut middle = big.clone();
        middle[150_000] ^= 1; // past both sampled edges
        let a = fixture.add("/sdcard/a.mp4", big.clone(), 1);
        let b = fixture.add("/sdcard/Download/a (1).mp4", big.clone(), 2);
        fixture.add("/sdcard/edited.mp4", middle, 3);
        let s1 = fixture.add("/sdcard/s1.jpg", content(5_000, 9), 4);
        let s2 = fixture.add("/sdcard/WhatsApp/s1.jpg", content(5_000, 9), 5);
        fixture.add("/sdcard/other.jpg", content(5_000, 10), 6);
        fixture.add("/sdcard/alone.bin", content(7_000, 9), 7);
        let progress = Mutex::new(Vec::new());
        let set = fixture.find(&AtomicBool::new(false), &progress).unwrap();
        assert_eq!(set, DuplicateSet { groups: vec![vec![a, b], vec![s1, s2]], changed: 0, unavailable: 0 });
        // One sampling batch for all six same-size files, then whole reads of
        // the three large files only: small ones were decided by their sample.
        assert_eq!(*fixture.requests.lock().unwrap(), vec![("edges".to_string(), 6), ("full".to_string(), 3)]);
        let progress = progress.lock().unwrap();
        let last_sample = progress.iter().rfind(|p| p.stage == "sampling").unwrap();
        assert_eq!((last_sample.files_done, last_sample.files_total), (6, 6));
        assert_eq!(last_sample.bytes_done, 3 * SAMPLE_LIMIT + 3 * 5_000);
        let last = progress.last().unwrap();
        assert_eq!((last.stage, last.files_done, last.bytes_done, last.bytes_total), ("comparing", 3, 900_000, 900_000));
    }

    #[test]
    fn files_that_changed_or_vanished_since_the_scan_are_never_matched() {
        let mut fixture = Fixture::new();
        let a = fixture.add("/sdcard/a.jpg", content(5_000, 1), 1);
        let b = fixture.add("/sdcard/b.jpg", content(5_000, 1), 2);
        fixture.add("/sdcard/c.jpg", content(5_000, 1), 3);
        fixture.add("/sdcard/d.jpg", content(5_000, 1), 4);
        fixture.phone.lock().unwrap().get_mut("/sdcard/c.jpg").unwrap().mtime += 1;
        fixture.phone.lock().unwrap().remove("/sdcard/d.jpg");
        let set = fixture.find(&AtomicBool::new(false), &Mutex::default()).unwrap();
        assert_eq!(set, DuplicateSet { groups: vec![vec![a, b]], changed: 1, unavailable: 1 });
    }

    #[test]
    fn hard_links_to_one_file_are_not_duplicates() {
        let mut fixture = Fixture::new();
        let a = fixture.add("/sdcard/a.bin", content(200_000, 1), 7);
        fixture.add("/sdcard/link-to-a.bin", content(200_000, 1), 7);
        fixture.add("/sdcard/small.bin", content(10, 1), 8);
        fixture.add("/sdcard/small-link.bin", content(10, 1), 8);
        let c = fixture.add("/sdcard/copy.bin", content(200_000, 1), 9);
        let set = fixture.find(&AtomicBool::new(false), &Mutex::default()).unwrap();
        assert_eq!(set.groups, vec![vec![a, c]]);
    }

    #[test]
    fn large_selections_are_split_into_bounded_batches() {
        let mut fixture = Fixture::new();
        let ids: Vec<u32> = (0..300).map(|i| fixture.add(&format!("/sdcard/copies/{i:03}.txt"), content(100, 4), i + 1)).collect();
        let set = fixture.find(&AtomicBool::new(false), &Mutex::default()).unwrap();
        assert_eq!(set.groups, vec![ids]);
        assert_eq!(*fixture.requests.lock().unwrap(), vec![("edges".to_string(), 256), ("edges".to_string(), 44)]);
    }

    #[test]
    fn a_path_too_long_for_any_command_is_skipped_as_unavailable() {
        let mut fixture = Fixture::new();
        let long = format!("/sdcard/{}", "d".repeat(9_000));
        fixture.add(&long, content(100, 4), 1);
        let a = fixture.add("/sdcard/a", content(100, 4), 2);
        let b = fixture.add("/sdcard/b", content(100, 4), 3);
        let set = fixture.find(&AtomicBool::new(false), &Mutex::default()).unwrap();
        assert_eq!(set, DuplicateSet { groups: vec![vec![a, b]], changed: 0, unavailable: 1 });
    }

    #[test]
    fn cancelling_stops_before_the_phone_is_asked_and_read_only_sessions_are_refused() {
        let mut fixture = Fixture::new();
        fixture.add("/sdcard/a", content(100, 4), 1);
        fixture.add("/sdcard/b", content(100, 4), 2);
        assert_eq!(fixture.find(&AtomicBool::new(true), &Mutex::default()), Err(CANCELLED.to_string()));
        assert!(fixture.requests.lock().unwrap().is_empty());
        fixture.binding.read_only = true;
        assert!(fixture.find(&AtomicBool::new(false), &Mutex::default()).unwrap_err().contains("normal-mode"));
    }

    #[test]
    fn replies_that_break_the_protocol_are_refused() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for (reply, stream) in [
                "{\"status\":\"ok\",\"uid\":0,\"read_only\":false,\"count\":2}\n",
                "{\"status\":\"ok\",\"uid\":2000,\"read_only\":false,\"count\":1}\n",
                "{\"status\":\"ok\",\"uid\":2000,\"read_only\":false,\"count\":2}\n{\"hash\":\"zz\",\"complete\":true,\"dev\":1,\"ino\":1}\n",
                "{\"status\":\"ok\",\"uid\":2000,\"read_only\":false,\"count\":2}\n{\"progress\":999}\n",
                "{\"status\":\"error\",\"code\":\"scan_root_changed\"}\n",
            ].into_iter().zip(listener.incoming()) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                reader.read_line(&mut line).unwrap();
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        let binding = SessionBinding { token: "0".repeat(64), serial: "s".into(), address, read_only: false };
        let files = vec![vec![
            DuplicateCandidate { id: 1, size: 100, mtime: 0 },
            DuplicateCandidate { id: 2, size: 100, mtime: 0 },
        ]];
        let pending = AtomicBool::new(false);
        let send = |_| Ok(());
        let attempt = || find(files.clone(), &binding, "dupes-bad", &AtomicBool::new(false), &pending, &send, &|id| Ok(format!("/sdcard/{id}"))).unwrap_err();
        assert!(attempt().contains("identity"), "a root daemon in a normal session");
        assert!(attempt().contains("identity"), "a count that does not match the request");
        assert!(attempt().contains("invalid"), "a malformed digest");
        assert!(attempt().contains("invalid"), "progress past the file's size");
        assert!(attempt().contains("rescan"), "the scan root changed");
    }
}
