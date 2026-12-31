//! Bounded stream-v2 decoder. Verified records transfer to the host scan store.
#[cfg(test)]
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Deserialize, Serialize};
use std::io::Read;
#[cfg(test)]
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const MAX_FRAME_BYTES: usize = 128 * 1024;
const MAX_BATCH_ENTRIES: usize = 128;
// Eight 16 KiB paths fit in the 1 MiB IPC summary even with JSON escaping.
const MAX_UNREADABLE_DIRECTORIES: usize = 8;
const MAX_NODES: usize = 2_000_000;
const MAX_TREE_BYTES: usize = 256 * 1024 * 1024;
// Host bytes retained per entry besides its name: the node record, its slot
// and child-list header in the catalog's child index, and the shared name's
// allocation header. Full paths are rebuilt on demand and never stored, so
// they are not charged (#218). The 2M entry limit binds first for typical
// names; MAX_TREE_BYTES bounds scans with long names.
const ENTRY_BYTES: usize =
    std::mem::size_of::<Node>() + std::mem::size_of::<Vec<u32>>() + std::mem::size_of::<u32>() + 32;
#[cfg(test)]
const MAX_RESULT_BYTES: usize = 256 * 1024 * 1024;
const MAX_SAFE_INTEGER: u64 = (1u64 << 53) - 1;
pub(crate) const NONE: u32 = u32::MAX;

#[derive(Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Frame {
    Started {
        stream_version: u32,
        root: String,
        read_only: bool,
        #[serde(default)]
        identity: bool,
    },
    Entries {
        entries: Vec<Entry>,
    },
    Done {
        total_files: u64,
        total_dirs: u64,
        total_size: u64,
        errors: u64,
        skipped: u64,
        scan_time_ms: u64,
        scan_threads: u32,
        serialize_ms: u64,
        send_ms: u64,
        bytes_sent: u64,
        unreadable_directories: Option<UnreadableDirectories>,
    },
    Error {
        message: String,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UnreadableDirectories {
    pub ids: Vec<u32>,
    pub omitted: u64,
}

impl UnreadableDirectories {
    fn valid(&self, nodes: &[Node], errors: u64) -> bool {
        let count = self.ids.len();
        count <= MAX_UNREADABLE_DIRECTORIES
            && (self.omitted == 0 || count == MAX_UNREADABLE_DIRECTORIES)
            && count as u64 <= errors
            && self.omitted <= errors - count as u64
            && self.ids.iter().enumerate().all(|(index, id)| {
                !self.ids[..index].contains(id)
                    && nodes.get(*id as usize).is_some_and(|node| {
                        node.kind == Kind::Directory && node.counted
                    })
            })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: usize,
    parent: Option<usize>,
    name: String,
    kind: Kind,
    size: u64,
    counted: bool,
    /// Seconds since the epoch; absent when the phone could not stat it.
    #[serde(default)]
    mtime: Option<i64>,
    /// Nanoseconds portion of `mtime`, sent only by `SCAN_CHECKED`.
    #[serde(default)]
    mtime_nsec: Option<i64>,
    /// Device and inode identity, sent only by `SCAN_CHECKED`.
    #[serde(default)]
    dev: Option<u64>,
    #[serde(default)]
    ino: Option<u64>,
}
#[derive(Deserialize, PartialEq, Copy, Clone)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    File,
    Directory,
    Other,
}
pub(crate) struct Node {
    pub name: Arc<str>,
    pub size: u64,
    pub parent: u32,
    first_child: u32,
    next_sibling: u32,
    pub kind: Kind,
    pub counted: bool,
    /// Counted files and folders at or below this entry. A scan holds at most
    /// `MAX_NODES` entries, so four bytes each keep the record small enough
    /// for the two times below without lowering scan capacity.
    pub files: u32,
    pub directories: u32,
    pub deleted: bool,
    /// This entry's name, or a folder above it, had bytes that are not UTF-8.
    /// Its name is shown escaped, so its path is not the one on the phone:
    /// it is never deleted, exported or hashed.
    pub escaped_path: bool,
    /// The entry's own modification time, or `UNKNOWN_TIME`.
    pub mtime: i64,
    /// The newest modification time of the entry and everything beneath it,
    /// or `UNKNOWN_TIME` when none is known.
    pub newest: i64,
    /// Scan-time device and inode identity (`checked_delete_v1` scans only).
    pub dev: u64,
    pub ino: u64,
    /// Nanoseconds part of `mtime` (`0..=999_999_999`), or `-1` when unknown.
    pub mtime_nsec: i32,
    pub has_identity: bool,
    /// True if this node or a descendant cannot be deleted recursively via
    /// `DELETE_CHECKED` (unreadable, depth-limited, uncounted, escaped, etc.).
    pub incomplete: bool,
    /// True once SocketSweep uploaded into this folder or a descendant.
    pub dirty_after_upload: bool,
    /// True once SocketSweep deleted a direct child of this folder.
    pub mutated: bool,
}

/// Marks a modification time the phone did not report.
pub(crate) const UNKNOWN_TIME: i64 = i64::MIN;
/// JavaScript dates reach ±8.64e15 ms; a time outside that cannot be shown,
/// so it is treated as unknown instead of failing the whole scan.
const MAX_TIME_SECONDS: i64 = 8_640_000_000_000;

fn known_time(mtime: Option<i64>) -> i64 {
    mtime
        .filter(|seconds| (-MAX_TIME_SECONDS..=MAX_TIME_SECONDS).contains(seconds))
        .unwrap_or(UNKNOWN_TIME)
}
// Serialize directly from compact records. Full paths and recursive child
// objects are never materialized in a second host tree.
#[cfg(test)]
struct NodeView<'a> {
    nodes: &'a [Node],
    index: u32,
    path: &'a str,
}
#[cfg(test)]
impl Serialize for NodeView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let node = &self.nodes[self.index as usize];
        let directory = node.kind == Kind::Directory;
        let fields = 4 + usize::from(directory) + usize::from(!node.counted);
        let mut result = serializer.serialize_struct("Node", fields)?;
        result.serialize_field("name", node.name.as_ref())?;
        result.serialize_field("path", &self.path)?;
        result.serialize_field("type", if directory { "directory" } else { "file" })?;
        result.serialize_field("size", &node.size)?;
        // Ordinary nodes keep the existing frontend shape. Only placeholders
        // need an extra field to preserve deletion/counting semantics.
        if !node.counted {
            result.serialize_field("counted", &false)?;
        }
        if directory {
            result.serialize_field(
                "children",
                &ChildrenView {
                    nodes: self.nodes,
                    first: node.first_child,
                    path: self.path,
                },
            )?;
        }
        result.end()
    }
}
#[cfg(test)]
struct ChildrenView<'a> {
    nodes: &'a [Node],
    first: u32,
    path: &'a str,
}
#[cfg(test)]
impl Serialize for ChildrenView<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(None)?;
        let mut index = self.first;
        while index != NONE {
            let node = &self.nodes[index as usize];
            let path = format!(
                "{}{}{}",
                self.path,
                if self.path == "/" { "" } else { "/" },
                node.name
            );
            sequence.serialize_element(&NodeView {
                nodes: self.nodes,
                index,
                path: &path,
            })?;
            index = node.next_sibling;
        }
        sequence.end()
    }
}
#[derive(Clone, Serialize, Default)]
pub struct Progress {
    pub files: u64,
    pub directories: u64,
    pub total_size: u64,
    pub recent_names: Vec<String>,
}
#[derive(Serialize)]
pub struct Response {
    #[serde(skip)]
    pub(crate) nodes: Vec<Node>,
    #[serde(skip)]
    pub(crate) root: String,
    status: &'static str,
    pub(crate) total_files: u64,
    pub(crate) total_dirs: u64,
    pub(crate) total_size: u64,
    pub(crate) errors: u64,
    #[serde(skip)]
    pub(crate) unreadable_directories: Option<UnreadableDirectories>,
    pub(crate) skipped: u64,
    pub(crate) read_only: bool,
    #[serde(skip)]
    pub(crate) checked_delete: bool,
    scan_time_ms: u64,
    scan_threads: u32,
    streamed: bool,
    traverse_ms: u64,
    pub(crate) sort_ms: u64,
    serialize_ms: u64,
    send_ms: u64,
    bytes_sent: u64,
}
impl Response {
    pub fn root(&self) -> &str {
        &self.root
    }
    #[cfg(test)]
    pub fn json(&self) -> Result<String, String> {
        struct Limited(Vec<u8>);
        impl Write for Limited {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > MAX_RESULT_BYTES.saturating_sub(self.0.len()) {
                    return Err(std::io::Error::other(
                        "Scan exceeds the current UI result limit",
                    ));
                }
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        #[derive(Serialize)]
        struct View<'a> {
            #[serde(flatten)]
            response: &'a Response,
            tree: NodeView<'a>,
        }
        let mut output = Limited(Vec::new());
        serde_json::to_writer(
            &mut output,
            &View {
                response: self,
                tree: NodeView {
                    nodes: &self.nodes,
                    index: 0,
                    path: &self.root,
                },
            },
        )
        .map_err(|e| format!("Cannot display scan: {e}"))?;
        String::from_utf8(output.0).map_err(|_| "Invalid scan encoding".into())
    }
}
pub trait StreamReader: Read {
    fn begin_frame(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<T: AsRef<[u8]>> StreamReader for std::io::Cursor<T> {}
// Socket timeouts reset after every short read. Enforce an absolute deadline
// for each complete frame too, including its length prefix.
pub struct SocketReader<'a> {
    socket: &'a mut std::net::TcpStream,
    deadline: Instant,
}
impl<'a> SocketReader<'a> {
    pub fn new(socket: &'a mut std::net::TcpStream) -> Self {
        Self {
            socket,
            deadline: Instant::now() + super::TCP_READ_TIMEOUT,
        }
    }
}
impl StreamReader for SocketReader<'_> {
    fn begin_frame(&mut self) -> std::io::Result<()> {
        self.deadline = Instant::now() + super::TCP_READ_TIMEOUT;
        Ok(())
    }
}
impl Read for SocketReader<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|duration| !duration.is_zero())
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "Scan frame deadline exceeded")
            })?;
        self.socket.set_read_timeout(Some(remaining))?;
        self.socket.read(bytes)
    }
}
fn frame(reader: &mut impl StreamReader) -> Result<(Frame, usize, bool), String> {
    reader.begin_frame().map_err(|e| e.to_string())?;
    let mut header = [0u8; 4];
    reader
        .read_exact(&mut header)
        .map_err(|e| format!("Incomplete scan frame header: {e}"))?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err("Invalid scan frame size".into());
    }
    let mut bytes = vec![0u8; length];
    reader
        .read_exact(&mut bytes)
        .map_err(|e| format!("Incomplete scan frame payload: {e}"))?;
    // Names are raw filesystem bytes. JSON syntax is ASCII, so bytes that are
    // not UTF-8 can only sit inside strings: decode each as a marker character
    // and let the caller show it escaped and refuse to act on that path.
    let repaired = std::str::from_utf8(&bytes).is_err();
    let value = if repaired {
        serde_json::from_str(&mark_invalid_bytes(&bytes))
    } else {
        serde_json::from_slice(&bytes)
    }
    .map_err(|e| format!("Invalid scan frame: {e}"))?;
    Ok((value, length + 4, repaired))
}

/// Marker characters standing for bytes that were not UTF-8: U+10FF80 to
/// U+10FFFF, one per byte (such bytes are always 0x80 or above). They are only
/// read as markers in a frame that needed repair, so valid names are untouched.
const MARKER_BASE: u32 = 0x10_FF00;

fn mark_invalid_bytes(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() + 16);
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        for &byte in chunk.invalid() {
            text.push(char::from_u32(MARKER_BASE + u32::from(byte)).expect("marker is a valid character"));
        }
    }
    text
}

fn is_marker(character: char) -> bool {
    (MARKER_BASE + 0x80..=MARKER_BASE + 0xFF).contains(&u32::from(character))
}

/// The name as shown, with each non-UTF-8 byte written as `\xHH`, and the
/// number of bytes the name has on the phone.
fn escape_marked(name: &str) -> (String, usize) {
    let mut shown = String::with_capacity(name.len() + 8);
    let mut raw_bytes = 0;
    for character in name.chars() {
        if is_marker(character) {
            shown.push_str(&format!("\\x{:02X}", u32::from(character) - MARKER_BASE));
            raw_bytes += 1;
        } else {
            shown.push(character);
            raw_bytes += character.len_utf8();
        }
    }
    (shown, raw_bytes)
}
fn safe_add(a: u64, b: u64) -> Result<u64, String> {
    a.checked_add(b)
        .filter(|v| *v <= MAX_SAFE_INTEGER)
        .ok_or_else(|| "Scan total exceeds the UI's exact integer range".into())
}

pub fn read(
    reader: &mut impl StreamReader,
    expected_read_only: bool,
    progress: impl FnMut(&Progress) -> Result<(), String>,
) -> Result<Response, String> {
    read_with_tree_budget(reader, expected_read_only, false, MAX_TREE_BYTES, progress)
}

pub fn read_checked(
    reader: &mut impl StreamReader,
    expected_read_only: bool,
    expect_identity: bool,
    progress: impl FnMut(&Progress) -> Result<(), String>,
) -> Result<Response, String> {
    read_with_tree_budget(reader, expected_read_only, expect_identity, MAX_TREE_BYTES, progress)
}

fn limit_reached(observed: &Progress) -> String {
    format!(
        "Scan reached the desktop indexing limit after {} files and {} folders.",
        observed.files, observed.directories
    )
}

fn read_with_tree_budget(
    reader: &mut impl StreamReader,
    expected_read_only: bool,
    expect_identity: bool,
    max_tree_bytes: usize,
    mut progress: impl FnMut(&Progress) -> Result<(), String>,
) -> Result<Response, String> {
    let (first, mut bytes_received, repaired) = frame(reader)?;
    let (root, identity) = match first {
        Frame::Error { message } if repaired => return Err(escape_marked(&message).0),
        Frame::Error { message } => return Err(message),
        _ if repaired => return Err("Invalid scan root".into()),
        Frame::Started {
            stream_version: 2,
            root,
            read_only,
            identity,
        } if read_only == expected_read_only && identity == expect_identity => (root, identity),
        _ => return Err("Invalid scan start or access-mode negotiation".into()),
    };
    if !root.starts_with('/')
        || root.contains('\0')
        || root.len() > 16 * 1024
        || (root.len() > 1 && root.ends_with('/'))
    {
        return Err("Invalid scan root".into());
    }
    let root_name = if root == "/" {
        "/"
    } else {
        root.rsplit('/').next().unwrap()
    };
    let mut nodes: Vec<Node> = Vec::new();
    // Each entry's full-path length and depth, needed only to check its
    // children while decoding, packed as `path_bytes << 8 | depth`. Kept out
    // of `Node` and freed when decoding ends, so retained records stay small.
    let mut limits: Vec<u32> = Vec::new();
    let mut tree_bytes = 0usize;
    let mut observed = Progress::default();
    let mut last_progress = Instant::now();
    let mut first_results_sent = false;
    progress(&observed)?;
    loop {
        let (item, byte_count, repaired) = frame(reader)?;
        match item {
            Frame::Error { message } if repaired => return Err(escape_marked(&message).0),
            Frame::Error { message } => return Err(message),
            Frame::Done { .. } if repaired => return Err("Invalid scan completion".into()),
            Frame::Started { .. } => return Err("Duplicate scan start".into()),
            Frame::Entries { entries } => {
                if entries.is_empty() || entries.len() > MAX_BATCH_ENTRIES {
                    return Err("Invalid scan batch size".into());
                }
                for mut entry in entries {
                    // Only names in a repaired frame can hold byte markers.
                    let (own_escaped, raw_len) = if repaired && entry.name.chars().any(is_marker) {
                        let (shown, raw_len) = escape_marked(&entry.name);
                        entry.name = shown;
                        (true, raw_len)
                    } else {
                        (false, entry.name.len())
                    };
                    if nodes.len() >= MAX_NODES {
                        return Err(limit_reached(&observed));
                    }
                    if entry.id != nodes.len()
                        || entry.size > MAX_SAFE_INTEGER
                        || (entry.kind != Kind::File && entry.size != 0)
                        || (!entry.counted && entry.size != 0)
                        || (entry.kind == Kind::Other && entry.counted)
                    {
                        return Err("Invalid scan entry".into());
                    }
                    let escaped_path = own_escaped
                        || entry.parent.is_some_and(|parent| nodes.get(parent).is_some_and(|node| node.escaped_path));
                    let (path_bytes, depth, next_sibling) = if let Some(parent_id) = entry.parent {
                        let parent = nodes
                            .get(parent_id)
                            .ok_or("Scan child precedes its parent")?;
                        if parent.kind != Kind::Directory
                            || !parent.counted
                            || entry.name.is_empty()
                            || entry.name == "."
                            || entry.name == ".."
                            || entry.name.contains(['/', '\0'])
                            || raw_len > 255
                        {
                            return Err("Invalid scan parent or filename".into());
                        }
                        let parent_limits = limits[parent_id];
                        (
                            (parent_limits >> 8) as usize
                                + usize::from(!(parent_id == 0 && root == "/"))
                                + raw_len,
                            (parent_limits & 0xff) as usize + 1,
                            parent.first_child,
                        )
                    } else {
                        if !nodes.is_empty()
                            || own_escaped
                            || entry.kind != Kind::Directory
                            || !entry.counted
                            || entry.name != root_name
                        {
                            return Err("Invalid scan root entry".into());
                        }
                        (root.len(), 0, NONE)
                    };
                    if path_bytes > 16 * 1024 || depth > 64 {
                        return Err("Scan path/depth limit exceeded".into());
                    }
                    tree_bytes = tree_bytes
                        .checked_add(ENTRY_BYTES + entry.name.len())
                        .ok_or("Scan memory limit exceeded")?;
                    if tree_bytes > max_tree_bytes {
                        return Err(limit_reached(&observed));
                    }
                    if entry.counted {
                        if entry.kind == Kind::Directory {
                            observed.directories = safe_add(observed.directories, 1)?;
                        } else {
                            observed.files = safe_add(observed.files, 1)?;
                            observed.total_size = safe_add(observed.total_size, entry.size)?;
                        }
                    }
                    if let Some(parent) = entry.parent {
                        nodes[parent].first_child = entry.id as u32;
                    }
                    // Both fit: path_bytes <= 16 KiB and depth <= 64 were checked above.
                    limits.push((path_bytes as u32) << 8 | depth as u32);
                    if !identity
                        && (entry.dev.is_some() || entry.ino.is_some() || entry.mtime_nsec.is_some())
                    {
                        return Err("Unexpected identity metadata in non-checked scan stream".into());
                    }
                    let (dev, ino, has_identity) = match (entry.dev, entry.ino) {
                        (Some(dev), Some(ino)) if identity && ino != 0 => (dev, ino, true),
                        _ => (0, 0, false),
                    };
                    let mtime = known_time(entry.mtime);
                    let mtime_nsec = if mtime != UNKNOWN_TIME {
                        entry
                            .mtime_nsec
                            .filter(|n| (0..=999_999_999).contains(n))
                            .map_or(-1, |n| n as i32)
                    } else {
                        -1
                    };
                    nodes.push(Node {
                        name: entry.name.into(),
                        size: entry.size,
                        parent: entry.parent.map_or(NONE, |id| id as u32),
                        first_child: NONE,
                        next_sibling,
                        kind: entry.kind,
                        counted: entry.counted,
                        files: u32::from(entry.counted && entry.kind == Kind::File),
                        directories: u32::from(entry.counted && entry.kind == Kind::Directory),
                        deleted: false,
                        escaped_path,
                        mtime,
                        newest: mtime,
                        dev,
                        ino,
                        mtime_nsec,
                        has_identity,
                        incomplete: false,
                        dirty_after_upload: false,
                        mutated: false,
                    });
                }
                if (!first_results_sent && nodes.len() > 1)
                    || last_progress.elapsed() >= Duration::from_millis(100)
                {
                    observed.recent_names = nodes
                        .iter()
                        .skip(1)
                        .rev()
                        .take(5)
                        .map(|node| node.name.to_string())
                        .collect();
                    observed.recent_names.reverse();
                    progress(&observed)?;
                    first_results_sent = true;
                    last_progress = Instant::now();
                }
            }
            Frame::Done {
                total_files,
                total_dirs,
                total_size,
                errors,
                skipped,
                scan_time_ms,
                scan_threads,
                serialize_ms,
                send_ms,
                bytes_sent,
                unreadable_directories,
            } => {
                if nodes.is_empty()
                    || total_files != observed.files
                    || total_dirs != observed.directories
                    || total_size != observed.total_size
                    || bytes_sent != bytes_received as u64
                    || !(1..=8).contains(&scan_threads)
                    || (expected_read_only && scan_threads != 1)
                    || [
                        errors,
                        skipped,
                        scan_time_ms,
                        serialize_ms,
                        send_ms,
                        bytes_sent,
                    ]
                    .iter()
                    .any(|v| *v > MAX_SAFE_INTEGER)
                {
                    return Err(
                        "Scan completion does not match received entries or negotiated mode".into(),
                    );
                }
                if unreadable_directories
                    .as_ref()
                    .is_some_and(|sample| !sample.valid(&nodes, errors))
                {
                    return Err("Invalid unreadable directory diagnostics".into());
                }
                let mut trailing = [0];
                if reader
                    .read(&mut trailing)
                    .map_err(|e| format!("Scan did not close after completion: {e}"))?
                    != 0
                {
                    return Err("Unexpected data after scan completion".into());
                }
                drop(std::mem::take(&mut limits));
                let sort_start = Instant::now();
                for index in (1..nodes.len()).rev() {
                    let parent = nodes[index].parent as usize;
                    nodes[parent].size = safe_add(nodes[parent].size, nodes[index].size)?;
                    // Bounded by MAX_NODES, which is far below u32::MAX.
                    nodes[parent].files += nodes[index].files;
                    nodes[parent].directories += nodes[index].directories;
                    nodes[parent].newest = nodes[parent].newest.max(nodes[index].newest);
                }
                if nodes[0].size != total_size {
                    return Err("Scan tree does not match completion totals".into());
                }
                let mut children = Vec::new();
                for parent in 0..nodes.len() {
                    children.clear();
                    let mut child = nodes[parent].first_child;
                    while child != NONE {
                        children.push(child);
                        child = nodes[child as usize].next_sibling;
                    }
                    children.sort_unstable_by(|a, b| {
                        nodes[*a as usize].name.cmp(&nodes[*b as usize].name)
                    });
                    if children
                        .windows(2)
                        .any(|pair| nodes[pair[0] as usize].name == nodes[pair[1] as usize].name)
                    {
                        return Err("Duplicate filename in scan directory".into());
                    }
                    children.sort_unstable_by(|a, b| {
                        nodes[*b as usize]
                            .size
                            .cmp(&nodes[*a as usize].size)
                            .then(nodes[*a as usize].name.cmp(&nodes[*b as usize].name))
                    });
                    for (index, child) in children.iter().enumerate() {
                        nodes[*child as usize].next_sibling =
                            children.get(index + 1).copied().unwrap_or(NONE);
                    }
                    nodes[parent].first_child = children.first().copied().unwrap_or(NONE);
                }
                observed.recent_names = nodes
                    .iter()
                    .skip(1)
                    .rev()
                    .take(5)
                    .map(|node| node.name.to_string())
                    .collect();
                observed.recent_names.reverse();
                progress(&observed)?;
                return Ok(Response {
                    status: "ok",
                    nodes,
                    root,
                    total_files,
                    total_dirs,
                    total_size,
                    errors,
                    unreadable_directories,
                    skipped,
                    read_only: expected_read_only,
                    checked_delete: identity,
                    scan_time_ms,
                    scan_threads,
                    streamed: true,
                    traverse_ms: scan_time_ms,
                    sort_ms: sort_start.elapsed().as_millis() as u64,
                    serialize_ms,
                    send_ms,
                    bytes_sent,
                });
            }
        }
        bytes_received = bytes_received
            .checked_add(byte_count)
            .ok_or("Scan byte counter overflow")?;
    }
}
#[cfg(test)]
mod tests {
    mod generated;

    use super::*;
    use serde_json::{json, Value};
    use std::io::Cursor;
    fn encode(value: &Value) -> Vec<u8> {
        let mut fields = value.as_object().unwrap().clone();
        let kind = fields.remove("type").unwrap();
        let data = serde_json::to_vec(&json!({"type":kind,"data":fields})).unwrap();
        let mut bytes = (data.len() as u32).to_be_bytes().to_vec();
        bytes.extend(data);
        bytes
    }
    fn start() -> Value {
        json!({"type":"started","stream_version":2,"root":"/fixture","read_only":false})
    }
    fn root() -> Value {
        json!({"id":0,"parent":null,"name":"fixture","kind":"directory","size":0,"counted":true})
    }
    fn file() -> Value {
        json!({"id":1,"parent":0,"name":"file","kind":"file","size":7,"counted":true})
    }
    fn stream(entries: Vec<Value>, changes: Value) -> Vec<u8> {
        let mut bytes = encode(&start());
        bytes.extend(encode(&json!({"type":"entries","entries":entries})));
        let mut done = json!({"type":"done","total_files":1,"total_dirs":1,"total_size":7,
            "errors":0,"skipped":0,"scan_time_ms":1,"scan_threads":4,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len()});
        for (key, value) in changes.as_object().unwrap() {
            done[key] = value.clone();
        }
        bytes.extend(encode(&done));
        bytes
    }
    fn parse(bytes: Vec<u8>) -> Result<Response, String> {
        read(&mut Cursor::new(bytes), false, |_| Ok(()))
    }
    /// A frame from JSON text in which each `@` stands for `raw` bytes.
    fn raw_frame(text: &str, raw: &[u8]) -> Vec<u8> {
        let mut payload: Vec<u8> = Vec::new();
        for (index, part) in text.split('@').enumerate() {
            if index > 0 {
                payload.extend(raw);
            }
            payload.extend(part.as_bytes());
        }
        let mut bytes = (payload.len() as u32).to_be_bytes().to_vec();
        bytes.extend(payload);
        bytes
    }
    /// A /sdcard scan whose folder `bad@dir` holds a 5-byte file, next to a
    /// valid 2-byte file in the same frame.
    fn non_utf8_stream(raw: &[u8]) -> Vec<u8> {
        let mut bytes = encode(&json!({"type":"started","stream_version":2,"root":"/sdcard","identity":true,"read_only":false}));
        bytes.extend(raw_frame(concat!(
            r#"{"type":"entries","data":{"entries":["#,
            r#"{"id":0,"parent":null,"name":"sdcard","kind":"directory","size":0,"mtime":1,"mtime_nsec":0,"dev":1,"ino":1,"counted":true},"#,
            r#"{"id":1,"parent":0,"name":"bad@dir","kind":"directory","size":0,"mtime":1,"mtime_nsec":0,"dev":1,"ino":2,"counted":true},"#,
            r#"{"id":2,"parent":1,"name":"inside","kind":"file","size":5,"mtime":1,"mtime_nsec":0,"dev":1,"ino":3,"counted":true},"#,
            r#"{"id":3,"parent":0,"name":"café é","kind":"file","size":5,"mtime":1,"mtime_nsec":0,"dev":1,"ino":4,"counted":true}]}}"#,
        ), raw));
        bytes.extend(encode(&json!({"type":"done","total_files":2,"total_dirs":2,"total_size":10,
            "errors":0,"skipped":0,"scan_time_ms":1,"scan_threads":4,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len(),
            "unreadable_directories":{"ids":[],"omitted":0}})));
        bytes
    }
    fn parse_checked(bytes: Vec<u8>) -> Result<Response, String> {
        read_checked(&mut Cursor::new(bytes), false, true, |_| Ok(()))
    }
    #[test]
    fn names_that_are_not_utf8_are_escaped_counted_and_never_acted_on() {
        let result = parse_checked(non_utf8_stream(&[0xFF, 0xC3])).unwrap();
        assert_eq!(result.total_size, 10);
        let names: Vec<_> = result.nodes.iter().map(|node| node.name.as_ref()).collect();
        assert_eq!(names, ["sdcard", r"bad\xFF\xC3dir", "inside", "café é"]);
        let escaped: Vec<_> = result.nodes.iter().map(|node| node.escaped_path).collect();
        assert_eq!(escaped, [false, true, true, false], "the flag covers everything below the name");

        let catalog = crate::scan_store::Catalog::new(result, "generation-a".into());
        assert!(catalog.prepare_delete("generation-a", 0, 1).is_err());
        assert!(catalog.prepare_delete("generation-a", 0, 2).is_err());
        assert!(catalog.check_delete_many("generation-a", 0, &[2]).is_err());
        assert!(catalog.prepare_export("generation-a", 0, 2).err().unwrap().contains("not valid text"));
        assert!(catalog.prepare_delete("generation-a", 0, 3).is_ok());
        assert!(catalog.prepare_export("generation-a", 0, 3).is_ok());
        let candidates = catalog.duplicate_candidates("generation-a", 0).unwrap();
        assert!(candidates.iter().flatten().all(|candidate| candidate.id == 3), "escaped files are never hashed");
        let detail: Value = serde_json::from_str(&catalog.detail_json("generation-a", 0, 2).unwrap()).unwrap();
        assert_eq!(detail["path"], r"/sdcard/bad\xFF\xC3dir/inside");
        assert_eq!((&detail["node"]["can_delete"], &detail["node"]["escaped_path"]), (&json!(false), &json!(true)));
        let detail: Value = serde_json::from_str(&catalog.detail_json("generation-a", 0, 3).unwrap()).unwrap();
        assert!(detail["node"].get("escaped_path").is_none());
    }
    #[test]
    fn non_utf8_name_limits_use_the_phone_byte_length() {
        // `bad` + 249 bytes + `dir` is 255 bytes on the phone, though longer when escaped.
        assert!(parse_checked(non_utf8_stream(&[0xFF; 249])).is_ok());
        assert!(parse_checked(non_utf8_stream(&[0xFF; 250])).is_err());
        // A root or completion frame that is not UTF-8 is still refused.
        let bad_root = raw_frame(r#"{"type":"started","data":{"stream_version":2,"root":"/sd@","read_only":false}}"#, &[0xFF]);
        assert!(parse(bad_root).is_err());
        let mut bytes = non_utf8_stream(&[0xFF]);
        let error = raw_frame(r#"{"type":"error","data":{"message":"cannot open bad@name"}}"#, &[0xFE]);
        let start_length = encode(&json!({"type":"started","stream_version":2,"root":"/sdcard","identity":true,"read_only":false})).len();
        bytes.truncate(start_length);
        bytes.extend(error);
        assert_eq!(parse_checked(bytes).err().unwrap(), r"cannot open bad\xFEname");
        // A marker character in a frame that needed no repair is an ordinary name.
        let plain = non_utf8_stream("\u{10FFFF}".as_bytes());
        assert_eq!(parse_checked(plain).unwrap().nodes[1].name.as_ref(), "bad\u{10FFFF}dir");
    }
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn node_size_stays_compact_with_identity_and_checked_delete_flags() {
        // dev (8) + ino (8) + mtime_nsec (4) + 4 packed bools (4) adds 24 bytes
        // over the 64-byte base node, charged inside ENTRY_BYTES against 256 MiB.
        assert_eq!(std::mem::size_of::<Node>(), 88);
    }
    #[test]
    fn identity_metadata_requires_explicit_negotiation() {
        // A non-checked stream carrying dev/ino/mtime_nsec must be rejected.
        let mut bad_file = file();
        bad_file["dev"] = json!(1);
        bad_file["ino"] = json!(2);
        assert!(parse(stream(vec![root(), bad_file], json!({}))).is_err());

        // Mismatched `started.identity` is rejected in both directions.
        let checked_bytes = non_utf8_stream(b"ok");
        assert!(parse(checked_bytes).is_err());
        assert!(parse_checked(stream(vec![root(), file()], json!({}))).is_err());

        // Missing identity or zero inode leaves `has_identity` false.
        let mut bytes = encode(&json!({"type":"started","stream_version":2,"root":"/sdcard","identity":true,"read_only":false}));
        bytes.extend(encode(&json!({"type":"entries","entries":[
            {"id":0,"parent":null,"name":"sdcard","kind":"directory","size":0,"mtime":1,"dev":1,"ino":10,"counted":true},
            {"id":1,"parent":0,"name":"zero-ino","kind":"file","size":5,"mtime":1,"dev":1,"ino":0,"counted":true},
            {"id":2,"parent":0,"name":"no-dev","kind":"file","size":5,"mtime":1,"ino":11,"counted":true}
        ]})));
        bytes.extend(encode(&json!({"type":"done","total_files":2,"total_dirs":1,"total_size":10,
            "errors":0,"skipped":0,"scan_time_ms":1,"scan_threads":1,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len(),
            "unreadable_directories":{"ids":[],"omitted":0}})));
        let parsed = parse_checked(bytes).unwrap();
        assert!(parsed.nodes[0].has_identity);
        assert!(!parsed.nodes[1].has_identity);
        assert!(!parsed.nodes[2].has_identity);
    }
    #[test]
    fn modification_times_roll_up_and_only_version_two_streams_are_read() {
        let mut timed_root = root();
        timed_root["mtime"] = json!(-5);
        let mut timed_file = file();
        timed_file["mtime"] = json!(1_700_000_000);
        let result = parse(stream(vec![timed_root.clone(), timed_file.clone()], json!({}))).unwrap();
        assert_eq!(result.nodes[1].mtime, 1_700_000_000);
        assert_eq!((result.nodes[0].mtime, result.nodes[0].newest), (-5, 1_700_000_000));

        // A missing or unshowable time is unknown, never a rejected scan.
        timed_file["mtime"] = json!(MAX_TIME_SECONDS + 1);
        let result = parse(stream(vec![root(), timed_file.clone()], json!({}))).unwrap();
        assert_eq!((result.nodes[0].newest, result.nodes[1].newest), (UNKNOWN_TIME, UNKNOWN_TIME));
        timed_file["mtime"] = json!("yesterday");
        assert!(parse(stream(vec![root(), timed_file], json!({}))).is_err());

        let mut old = stream(vec![root(), file()], json!({}));
        let mut start = start();
        start["stream_version"] = json!(1);
        let first = encode(&start);
        let length = u32::from_be_bytes(old[..4].try_into().unwrap()) as usize + 4;
        old.splice(..length, first);
        assert!(parse(old).err().unwrap().contains("negotiation"));
    }
    #[test]
    fn reconstructs_exact_paths_counts_sorted_sizes_and_progress() {
        let entries = vec![
            root(),
            json!({"id":1,"parent":0,"name":"empty","kind":"directory","size":0,"counted":true}),
            json!({"id":2,"parent":1,"name":" 写真\n\" ","kind":"file","size":7,"counted":true}),
            json!({"id":3,"parent":0,"name":"fifo","kind":"other","size":0,"counted":false}),
        ];
        let mut snapshots = Vec::new();
        let result = read(
            &mut Cursor::new(stream(
                entries,
                json!({"total_dirs":2,"errors":3,"skipped":4}),
            )),
            false,
            |p| {
                snapshots.push(p.clone());
                Ok(())
            },
        )
        .unwrap();
        let value: Value = serde_json::from_str(&result.json().unwrap()).unwrap();
        assert_eq!(value["tree"]["size"], 7);
        assert_eq!(
            value["tree"]["children"][0]["children"][0]["path"],
            "/fixture/empty/ 写真\n\" "
        );
        assert_eq!(value["tree"]["children"][1]["counted"], false);
        assert_eq!(value["errors"], 3);
        assert_eq!(value["skipped"], 4);
        assert_eq!(snapshots.first().unwrap().files, 0);
        assert_eq!(snapshots.last().unwrap().files, 1);
        assert!(snapshots.len() >= 3);
    }
    #[test]
    fn rejects_every_truncation_and_requires_terminal_eof() {
        let bytes = stream(vec![root(), file()], json!({}));
        for length in 0..bytes.len() {
            assert!(parse(bytes[..length].to_vec()).is_err(), "length {length}");
        }
        assert!(parse(bytes.clone()).is_ok());
        for suffix in [
            vec![0],
            encode(&json!({"type":"error","message":"late"})),
            bytes.clone(),
        ] {
            let mut extra = bytes.clone();
            extra.extend(suffix);
            assert!(parse(extra).is_err());
        }
    }
    #[test]
    fn rejects_zero_oversized_and_malformed_frames_without_unbounded_reads() {
        for size in [0u32, MAX_FRAME_BYTES as u32 + 1, u32::MAX] {
            assert!(parse(size.to_be_bytes().to_vec()).is_err());
        }
        assert!(parse(encode(&json!({"type":"unknown"}))).is_err());
        let mut unknown_field = start();
        unknown_field["unexpected"] = json!(true);
        assert!(parse(encode(&unknown_field)).is_err());
        let mut bytes = encode(&start());
        bytes.extend(encode(&start()));
        assert!(parse(bytes).is_err());
        let mut bytes = encode(&start());
        bytes.extend(encode(&json!({"type":"entries","entries":[]})));
        assert!(parse(bytes).is_err());
        let entries = vec![root(); MAX_BATCH_ENTRIES + 1];
        assert!(parse(stream(entries, json!({}))).is_err());
        let mut invalid_utf8 = encode(&start());
        invalid_utf8.extend([0, 0, 0, 3, b'"', 255, b'"']);
        assert!(parse(invalid_utf8).is_err());
    }
    #[test]
    fn rejects_invalid_identifiers_parents_names_sizes_and_duplicates() {
        for changes in [
            json!({"id":0}),
            json!({"id":3}),
            json!({"parent":1}),
            json!({"parent":99}),
            json!({"parent":null}),
            json!({"name":""}),
            json!({"name":".."}),
            json!({"name":"a/b"}),
            json!({"name":"a\u{0}b"}),
            json!({"name":"x".repeat(256)}),
            json!({"size":-1}),
            json!({"size":MAX_SAFE_INTEGER + 1}),
            json!({"kind":"other"}),
            json!({"counted":false}),
        ] {
            let mut bad = file();
            for (key, value) in changes.as_object().unwrap() {
                bad[key] = value.clone();
            }
            assert!(
                parse(stream(vec![root(), bad], json!({}))).is_err(),
                "{changes}"
            );
        }
        let mut duplicate = file();
        duplicate["id"] = json!(2);
        assert!(parse(stream(
            vec![root(), file(), duplicate],
            json!({"total_files":2,"total_size":14})
        ))
        .is_err());
        let mut child = file();
        child["id"] = json!(2);
        child["parent"] = json!(1);
        assert!(parse(stream(
            vec![root(), file(), child],
            json!({"total_files":2,"total_size":14})
        ))
        .is_err());
    }
    #[test]
    fn unreadable_directories_are_bounded_counted_nodes_with_scoped_paths() {
        let mut entries = vec![root(), file()];
        for id in 2..=9 {
            let parent = if id == 3 { 2 } else { 0 };
            entries.push(json!({"id":id,"parent":parent,"name":format!(" folder {id} "),
                "kind":"directory","size":0,"counted":true}));
        }
        entries.push(json!({"id":10,"parent":0,"name":"excluded","kind":"directory","size":0,"counted":false}));
        let read = |ids: Vec<u32>, omitted| {
            parse(stream(entries.clone(), json!({"total_dirs":9,"errors":11,"skipped":1,
                "unreadable_directories":{"ids":ids,"omitted":omitted}})))
        };
        let ids = vec![0, 2, 3, 4, 5, 6, 7, 8];
        let response = read(ids.clone(), 2).unwrap();
        let catalog = crate::scan_store::Catalog::new(response, "generation".into());
        let summary: Value = serde_json::from_str(&catalog.summary_json().unwrap()).unwrap();
        let sample = &summary["unreadable_directories"];
        assert_eq!(sample["omitted"], 2);
        assert_eq!(sample["paths"].as_array().unwrap().len(), 8);
        assert!(sample["paths"].as_array().unwrap().contains(&json!("/fixture/ folder 2 / folder 3 ")));
        assert!(sample["paths"].as_array().unwrap().contains(&json!("/fixture")));
        assert_eq!(summary["errors"], 11);
        assert_eq!(summary["skipped"], 1);

        for (ids, omitted) in [
            ((2..=9).chain([0]).collect(), 0), // over sample budget
            (vec![1], 0),                    // file
            (vec![10], 0),                   // excluded directory
            (vec![99], 0),                   // unknown node
            (vec![2, 2], 0),                 // duplicate
            (vec![2], 1),                    // omissions before sample is full
            (ids, 4),                       // exceeds the access-error count
        ] {
            assert_eq!(read(ids, omitted).err().as_deref(), Some("Invalid unreadable directory diagnostics"));
        }
    }
    #[test]
    fn indexing_limit_reports_counts_before_the_rejected_entry() {
        // Directory depth and path length are not charged: only each entry's
        // retained record and name. Long ancestor names must not change the cost.
        let name = "d".repeat(255);
        let depth = 3;
        let mut bytes = encode(&start());
        let mut directories = vec![root()];
        let mut budget = ENTRY_BYTES + "fixture".len();
        for id in 1..=depth {
            directories.push(json!({"id":id,"parent":id-1,"name":name,
                "kind":"directory","size":0,"counted":true}));
            budget += ENTRY_BYTES + name.len();
        }
        bytes.extend(encode(&json!({"type":"entries","entries":directories})));
        let files = 25;
        budget += files * (ENTRY_BYTES + "file-00000".len());
        for start in (0..=files).step_by(MAX_BATCH_ENTRIES) {
            let entries: Vec<_> = (start..(start + MAX_BATCH_ENTRIES).min(files + 1))
                .map(|index| json!({"id":depth+1+index,"parent":depth,
                    "name":format!("file-{index:05}"),"kind":"file","size":1,"counted":true}))
                .collect();
            bytes.extend(encode(&json!({"type":"entries","entries":entries})));
        }
        assert_eq!(
            read_with_tree_budget(&mut Cursor::new(bytes), false, false, budget, |_| Ok(()))
                .err()
                .expect("scan exceeds indexing limit"),
            format!(
                "Scan reached the desktop indexing limit after {files} files and {} folders.",
                depth + 1
            ),
        );
    }

    #[test]
    fn rejects_mismatched_completion_and_root_modes() {
        for changes in [
            json!({"total_files":0}),
            json!({"total_dirs":2}),
            json!({"total_size":8}),
            json!({"bytes_sent":0}),
            json!({"scan_threads":0}),
            json!({"scan_threads":9}),
            json!({"errors":MAX_SAFE_INTEGER+1}),
        ] {
            assert!(parse(stream(vec![root(), file()], changes)).is_err());
        }
        let bytes = stream(vec![root(), file()], json!({}));
        assert!(read(&mut Cursor::new(bytes), true, |_| Ok(())).is_err());
        for root_path in ["relative", "", "/fixture/", "/fi\u{0}xture"] {
            let mut bad = start();
            bad["root"] = json!(root_path);
            assert!(parse(encode(&bad)).is_err());
        }
    }
    #[test]
    fn preserves_uncounted_root_mode_entries_and_rejects_children_under_them() {
        let mut bytes = encode(
            &json!({"type":"started","stream_version":2,"root":"/fixture","read_only":true}),
        );
        bytes.extend(encode(&json!({"type":"entries","entries":[root(),file(),
            {"id":2,"parent":0,"name":"alias","kind":"file","size":0,"counted":false}]})));
        let count = bytes.len();
        bytes.extend(encode(&json!({"type":"done","total_files":1,"total_dirs":1,"total_size":7,
            "errors":0,"skipped":1,"scan_time_ms":0,"scan_threads":1,"serialize_ms":0,"send_ms":0,"bytes_sent":count})));
        assert!(read(&mut Cursor::new(bytes), true, |_| Ok(())).is_ok());
        let alias =
            json!({"id":1,"parent":0,"name":"alias","kind":"directory","size":0,"counted":false});
        let mut child = file();
        child["id"] = json!(2);
        child["parent"] = json!(1);
        assert!(parse(stream(vec![root(), alias, child], json!({}))).is_err());
    }
    #[test]
    fn socket_deadline_does_not_reset_after_a_short_read() {
        use std::net::{TcpListener, TcpStream};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        let mut reader = SocketReader::new(&mut client);
        let deadline = reader.deadline;
        peer.write_all(b"x").unwrap();
        let mut byte = [0];
        assert_eq!(reader.read(&mut byte).unwrap(), 1);
        assert_eq!(reader.deadline, deadline);
        // Expire the existing frame deadline while the next byte is buffered.
        reader.deadline = Instant::now() - Duration::from_millis(1);
        peer.write_all(b"y").unwrap();
        assert_eq!(
            reader.read(&mut byte).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        reader.begin_frame().unwrap();
        assert_eq!(reader.read(&mut byte).unwrap(), 1);
        assert_eq!(byte, [b'y']);
    }

    #[test]
    fn progress_failure_aborts_and_io_errors_after_done_are_not_success() {
        let bytes = stream(vec![root(), file()], json!({}));
        assert!(read(&mut Cursor::new(bytes.clone()), false, |_| Err(
            "view closed".into()
        ))
        .is_err());
        struct NoEof(Cursor<Vec<u8>>);
        impl StreamReader for NoEof {}
        impl Read for NoEof {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.0.position() == self.0.get_ref().len() as u64 {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "peer stayed open",
                    ))
                } else {
                    self.0.read(out)
                }
            }
        }
        assert!(read(&mut NoEof(Cursor::new(bytes)), false, |_| Ok(())).is_err());
    }
}
