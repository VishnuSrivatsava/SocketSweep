//! One verified scan owns all records. UI IDs/cursors require its generation
//! and revision; paths are reconstructed here from exact validated names.
use crate::scan_stream::{Kind, Node, Response, NONE, UNKNOWN_TIME};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::borrow::Cow;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

mod cleanup;

pub const PAGE_SIZE: usize = 128;
pub const MAX_LARGEST_FILES: usize = 100;
/// A search needle longer than any stored name cannot match: the stream
/// decoder rejects entry names over 255 bytes.
pub const MAX_SEARCH_QUERY_BYTES: usize = 255;
pub const MAX_SEARCH_RESULTS: usize = 100;
const CHART_SIZE: usize = 64;
const MAX_QUERY_BYTES: usize = 1024 * 1024;
/// Most duplicate groups on one page of results.
pub const MAX_DUPLICATE_GROUPS: usize = 25;
/// Most copies listed for one group; the rest are counted, not listed.
pub const MAX_DUPLICATE_COPIES_LISTED: usize = 200;
type Key = (Reverse<u64>, Arc<str>, u32);

fn order(nodes: &[Node], id: u32) -> (Reverse<u64>, &str, u32) {
    let node = &nodes[id as usize];
    (Reverse(node.size), &node.name, id)
}

/// Each directory's live children, sorted by size (descending), name and ID.
/// A sorted ID list costs 4 bytes per child. Per-directory BTreeSets allocated
/// a node of several hundred bytes even for one child, which made folder-heavy
/// scans hit the indexing limit (#218). The order is read from the nodes, so a
/// child must be removed before its size changes and inserted again after.
struct ChildIndex(Vec<Vec<u32>>);

impl ChildIndex {
    fn new(nodes: &[Node]) -> Self {
        let mut counts = vec![0u32; nodes.len()];
        for node in nodes.iter().skip(1) {
            counts[node.parent as usize] += 1;
        }
        let mut lists: Vec<Vec<u32>> = counts
            .iter()
            .map(|&count| Vec::with_capacity(count as usize))
            .collect();
        drop(counts);
        for (id, node) in nodes.iter().enumerate().skip(1) {
            lists[node.parent as usize].push(id as u32);
        }
        for list in &mut lists {
            list.sort_unstable_by(|&a, &b| order(nodes, a).cmp(&order(nodes, b)));
        }
        Self(lists)
    }
    fn get(&self, parent: u32) -> &[u32] {
        &self.0[parent as usize]
    }
    fn search(&self, nodes: &[Node], parent: u32, id: u32) -> Result<usize, usize> {
        let key = order(nodes, id);
        self.0[parent as usize].binary_search_by(|&probe| order(nodes, probe).cmp(&key))
    }
    fn position(&self, nodes: &[Node], parent: u32, id: u32) -> Option<usize> {
        self.search(nodes, parent, id).ok()
    }
    fn remove(&mut self, nodes: &[Node], parent: u32, id: u32) -> bool {
        match self.search(nodes, parent, id) {
            Ok(index) => {
                self.0[parent as usize].remove(index);
                true
            }
            Err(_) => false,
        }
    }
    fn insert(&mut self, nodes: &[Node], parent: u32, id: u32) -> bool {
        match self.search(nodes, parent, id) {
            Ok(_) => false,
            Err(index) => {
                self.0[parent as usize].insert(index, id);
                true
            }
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum AppUsageSort {
    ScannedSize,
    PackageId,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FileType {
    Images,
    Videos,
    Audio,
    Documents,
    Archives,
    AndroidPackages,
    NoExtension,
    Other,
}
impl FileType {
    const ALL: [Self; 8] = [
        Self::Images,
        Self::Videos,
        Self::Audio,
        Self::Documents,
        Self::Archives,
        Self::AndroidPackages,
        Self::NoExtension,
        Self::Other,
    ];

    // Filename metadata only: preserve whitespace, inspect the final suffix,
    // and treat a single leading dot or trailing dot as no extension.
    fn of(name: &str) -> Self {
        let Some((stem, suffix)) = name.rsplit_once('.') else {
            return Self::NoExtension;
        };
        if stem.is_empty() || suffix.is_empty() {
            return Self::NoExtension;
        }
        match suffix.to_ascii_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "heif" | "avif" | "bmp" | "tif"
            | "tiff" | "svg" | "ico" | "dng" => Self::Images,
            "mp4" | "m4v" | "mkv" | "webm" | "avi" | "mov" | "3gp" | "3g2" | "mpeg" | "mpg"
            | "wmv" | "flv" => Self::Videos,
            "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus" | "wav" | "wma" | "amr" | "mid"
            | "midi" | "aiff" | "ape" | "oga" => Self::Audio,
            "pdf" | "txt" | "md" | "rtf" | "doc" | "docx" | "odt" | "xls" | "xlsx" | "ods"
            | "csv" | "ppt" | "pptx" | "odp" | "epub" | "mobi" => Self::Documents,
            "zip" | "7z" | "rar" | "tar" | "gz" | "bz2" | "xz" | "zst" | "tgz" | "tbz" | "tbz2"
            | "txz" => Self::Archives,
            "apk" | "apks" | "xapk" | "aab" => Self::AndroidPackages,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy)]
enum SearchFilter<'a> {
    Name(&'a str),
    FileType(FileType),
}

// Directory names identify package folders, including leftovers from removed
// apps. They are never treated as verified installed-app labels.
fn package_folder(path: &str) -> bool {
    let parts: Vec<_> = path.strip_prefix('/').unwrap_or("").split('/').collect();
    let numeric = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let package = match parts.as_slice() {
        ["sdcard", "Android", "data" | "obb" | "media", package] => *package,
        ["storage", "emulated", user, "Android", "data" | "obb" | "media", package]
        | ["data", "media", user, "Android", "data" | "obb" | "media", package]
            if numeric(user) => *package,
        ["data", "user" | "user_de", user, package] if numeric(user) => *package,
        ["data", "data", package] => *package,
        _ => return false,
    };
    package.contains('.') && package.split('.').all(|part| {
        part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

pub struct Catalog {
    /// The ADB serial whose session produced this scan; deletes and exports
    /// go only to that session.
    serial: String,
    generation: String,
    revision: u32,
    response: Response,
    children: ChildIndex,
    /// Host clock, in seconds since the epoch, when this scan was indexed.
    /// Age filters measure from here, so one snapshot pages consistently.
    scanned_at: i64,
    /// The last duplicate check of this scan. Lives with the catalog, so a
    /// rescan discards it; deletions are filtered out when it is read.
    duplicates: Option<DuplicateSet>,
}

/// A file that may have a copy: it shares its nonzero size with another
/// scanned file. `mtime` lets the phone refuse a file that changed since.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DuplicateCandidate {
    pub id: u32,
    pub size: u64,
    pub mtime: i64,
}

/// Groups of node IDs whose contents matched, plus files the phone skipped.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DuplicateSet {
    pub groups: Vec<Vec<u32>>,
    /// Changed since the scan, so not compared.
    pub changed: u32,
    /// Could not be opened or read.
    pub unavailable: u32,
}

/// The file view's order. Size is the stored order; the others are built per
/// page request from that folder's live children.
#[derive(Clone, Copy, Default, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum ViewSort {
    #[default]
    Size,
    Name,
    /// Newest first; entries with no known time come last.
    Date,
}

/// The longest age filter accepted, in days (about 100 years).
pub const MAX_AGE_FILTER_DAYS: u32 = 36_500;

#[derive(Clone, Copy, Default, Deserialize, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct ViewOptions {
    pub sort: ViewSort,
    /// Show only entries with nothing modified in this many days before the
    /// scan. A folder counts by the newest time inside it; entries with no
    /// known time never match.
    pub older_than_days: Option<u32>,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Next,
    Previous,
}
#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    direction: Direction,
    node_id: u32,
}
#[derive(Serialize)]
struct NodeSummary<'a> {
    id: u32,
    parent_id: Option<u32>,
    name: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    size: u64,
    counted: bool,
    child_count: usize,
    can_delete: bool,
    /// Set when this name or a folder above it had bytes that are not UTF-8:
    /// the name is shown escaped and the entry cannot be saved or deleted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    escaped_path: bool,
    /// A folder that files from the computer may be uploaded into.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    can_upload: bool,
    /// Seconds since the epoch: a file's modification time, or the newest
    /// time inside a folder. Null when the phone reported none.
    modified: Option<i64>,
}
#[derive(Serialize)]
struct UnreadableDirectories {
    paths: Vec<String>,
    omitted: u64,
}
#[derive(Serialize)]
struct Summary<'a> {
    #[serde(flatten)]
    stats: &'a Response,
    serial: &'a str,
    generation: &'a str,
    revision: u32,
    root_path: &'a str,
    root: NodeSummary<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unreadable_directories: Option<UnreadableDirectories>,
}
#[derive(Serialize)]
struct Breadcrumb<'a> {
    id: u32,
    name: &'a str,
}
#[derive(Serialize)]
struct Tile<'a> {
    node_id: Option<u32>,
    name: &'a str,
    size: u64,
}
#[derive(Serialize)]
struct View<'a> {
    generation: &'a str,
    revision: u32,
    node: NodeSummary<'a>,
    path: String,
    breadcrumbs: Vec<Breadcrumb<'a>>,
    children: Vec<NodeSummary<'a>>,
    /// Children that pass the view's filter, across all pages.
    matching: usize,
    previous_cursor: Option<Cursor>,
    next_cursor: Option<Cursor>,
    chart: Vec<Tile<'a>>,
}
// Prepared only while the operation lock is held. No frontend path enters a
// destructive command. Queries release their lock before any network I/O.
#[derive(Clone, Copy, Debug)]
pub(crate) enum CheckedTarget {
    File {
        size: u64,
        mtime: i64,
        mtime_nsec: Option<u32>,
        dev: u64,
        ino: u64,
    },
    Directory {
        id: u32,
        dev: u64,
        ino: u64,
        mtime: i64,
        mtime_nsec: Option<u32>,
        check_mtime: bool,
        total_entries: u64,
    },
}

pub struct DeletePlan {
    generation: String,
    revision: u32,
    node_id: u32,
    pub path: String,
    pub(crate) target: CheckedTarget,
}

/// Prepared under the store lock like `DeletePlan`. Export never mutates the
/// catalog: failures downstream must not quarantine the snapshot.
#[derive(Debug)]
pub struct UploadPlan {
    pub(crate) generation: String,
    pub(crate) revision: u32,
    /// The phone folder the files go into.
    pub folder: String,
}

pub struct ExportPlan {
    pub(crate) generation: String,
    pub(crate) revision: u32,
    pub path: String,
    pub name: String,
    pub size: u64,
    /// The scanned modification time, so the phone can tell the file changed.
    pub(crate) mtime: i64,
}

/// ASCII letters compare case-insensitively, matching the file-type
/// classifier's fold rule; every other byte compares exactly. Candidates must
/// start on a UTF-8 character boundary so a multi-byte character can never
/// contribute a partial-byte match. Worst case O(name × needle) byte work.
fn name_matches(name: &str, needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > name.len() {
        return false;
    }
    let hay = name.as_bytes();
    (0..=hay.len() - needle.len()).any(|start| {
        name.is_char_boundary(start)
            && hay[start..start + needle.len()]
                .iter()
                .zip(needle)
                .all(|(h, n)| (n.is_ascii() && h.eq_ignore_ascii_case(n)) || h == n)
    })
}

fn json(value: &impl Serialize) -> Result<String, String> {
    struct Limited(Vec<u8>);
    impl Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if bytes.len() > MAX_QUERY_BYTES.saturating_sub(self.0.len()) {
                return Err(std::io::Error::other("Scan query exceeds response limit"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut output = Limited(Vec::new());
    serde_json::to_writer(&mut output, value).map_err(|e| format!("Cannot display scan: {e}"))?;
    String::from_utf8(output.0).map_err(|_| "Invalid scan encoding".into())
}
impl Catalog {
    pub fn new(mut response: Response, generation: String) -> Self {
        if let Some(unreadable) = &response.unreadable_directories {
            for &id in &unreadable.ids {
                if let Some(node) = response.nodes.get_mut(id as usize) {
                    node.incomplete = true;
                }
            }
        }
        for index in (1..response.nodes.len()).rev() {
            let child = &response.nodes[index];
            let blocks_parent = child.incomplete
                || !child.counted
                || child.kind == Kind::Other
                || child.escaped_path
                || !child.has_identity
                || child.mtime == UNKNOWN_TIME;
            if blocks_parent {
                let parent = child.parent as usize;
                response.nodes[parent].incomplete = true;
            }
        }
        let started = Instant::now();
        let children = ChildIndex::new(&response.nodes);
        response.sort_ms += started.elapsed().as_millis() as u64;
        Self {
            serial: String::new(),
            generation,
            revision: 0,
            response,
            children,
            scanned_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)),
            duplicates: None,
        }
    }
    pub fn for_device(mut self, serial: String) -> Self {
        self.serial = serial;
        self
    }
    pub fn serial(&self) -> &str {
        &self.serial
    }
    fn scope(&self, generation: &str, revision: u32) -> Result<(), String> {
        if generation != self.generation || revision != self.revision {
            return Err("Scan changed; refresh before continuing.".into());
        }
        Ok(())
    }
    /// Public generation/revision gate for sibling modules that serve
    /// snapshot-scoped queries without exposing catalog internals.
    pub fn require_scope(&self, generation: &str, revision: u32) -> Result<(), String> {
        self.scope(generation, revision)
    }
    pub fn coverage(&self) -> (u64, u64) {
        (self.response.errors, self.response.skipped)
    }
    pub fn root_path(&self) -> &str {
        &self.response.root
    }
    pub fn read_only(&self) -> bool {
        self.response.read_only
    }
    pub fn total_files(&self) -> u64 {
        self.response.total_files
    }
    pub fn total_dirs(&self) -> u64 {
        self.response.total_dirs
    }
    pub fn total_size(&self) -> u64 {
        self.response.total_size
    }
    fn node(&self, id: u32) -> Result<&Node, String> {
        let node = self
            .response
            .nodes
            .get(id as usize)
            .ok_or("Invalid scan node")?;
        let mut current = id;
        while current != NONE {
            let ancestor = &self.response.nodes[current as usize];
            if ancestor.deleted {
                return Err("Scan node is no longer available".into());
            }
            current = ancestor.parent;
        }
        Ok(node)
    }
    fn path(&self, id: u32) -> String {
        let mut names = Vec::new();
        let mut current = id;
        while current != 0 {
            let node = &self.response.nodes[current as usize];
            names.push(node.name.as_ref());
            current = node.parent;
        }
        let mut path = self.response.root.clone();
        for name in names.into_iter().rev() {
            if path != "/" {
                path.push('/');
            }
            path.push_str(name);
        }
        path
    }
    pub(crate) fn mark_upload_dirty(&mut self, id: u32) {
        let mut current = id;
        while current != NONE {
            let Some(node) = self.response.nodes.get_mut(current as usize) else {
                break;
            };
            node.dirty_after_upload = true;
            current = node.parent;
        }
    }
    fn delete_blocker(&self, id: u32) -> Option<&'static str> {
        if id == 0 {
            return Some("Cannot delete the scan root directory.");
        }
        if self.response.read_only {
            return Some("Root scans are read-only; deletion is disabled.");
        }
        if !self.response.checked_delete {
            return Some("Update the phone daemon to delete files safely.");
        }
        let node = &self.response.nodes[id as usize];
        if node.escaped_path {
            return Some("This entry's name is not valid text, so it cannot be deleted from the app.");
        }
        if !node.counted {
            return Some("Special entries cannot be deleted from the app.");
        }
        if node.dirty_after_upload {
            return Some("This folder changed after an upload; rescan before deleting it.");
        }
        let path = self.path(id);
        // Line protocol cannot represent CR/LF. Never replace or normalize
        // these bytes: show the entry, but require deletion outside this app.
        if path.len() + "DELETE_CHECKED ".len() > crate::MAX_COMMAND_BYTES
            || path.contains(['\r', '\n', '\0'])
        {
            return Some("This scan entry cannot be deleted from the app.");
        }
        match node.kind {
            Kind::File => {
                if !node.has_identity || node.mtime == UNKNOWN_TIME {
                    return Some("File identity is unavailable from the scan; rescan before deleting.");
                }
                None
            }
            Kind::Directory => {
                if !node.has_identity || (!node.mutated && node.mtime == UNKNOWN_TIME) {
                    return Some("Folder identity is unavailable from the scan; rescan before deleting.");
                }
                if node.incomplete {
                    return Some("This folder was not completely scanned or contains entries that cannot be verified; rescan before deleting.");
                }
                if self.response.unreadable_directories.as_ref().is_none_or(|u| u.omitted > 0) {
                    return Some("Some folders could not be read during the scan, so folder deletion is disabled until a complete scan succeeds.");
                }
                if self.response.skipped > 0 {
                    return Some("Some duplicate directory entries were skipped during the scan, so folder deletion is disabled.");
                }
                None
            }
            Kind::Other => Some("Special entries cannot be deleted from the app."),
        }
    }
    fn can_delete(&self, id: u32) -> bool {
        self.delete_blocker(id).is_none()
    }
    /// The phone path of folder `id` when uploads may land in it: a folder in
    /// shared storage, outside the `Android` folder that holds app data, in a
    /// normal-mode scan, with a name the command line can carry.
    fn upload_folder(&self, id: u32) -> Result<String, String> {
        let node = &self.response.nodes[id as usize];
        if node.kind != Kind::Directory {
            return Err("Choose a folder to upload into.".into());
        }
        if self.response.read_only {
            return Err("Upload is unavailable in read-only root sessions; scan in normal mode instead.".into());
        }
        if node.escaped_path {
            return Err("This folder's name is not valid text, so files cannot be uploaded into it.".into());
        }
        let path = self.path(id);
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        let relative = cleanup::shared_relative(&parts).filter(|_| shared_storage_root(self.response.root()));
        let Some(relative) = relative else {
            return Err("Files can be uploaded into shared storage only.".into());
        };
        if relative.first().is_some_and(|first| first.eq_ignore_ascii_case("Android")) {
            return Err("The Android folder holds app data; upload somewhere else.".into());
        }
        // Room for "PUT <size> <mtime> " and the longest file name.
        if path.len() + "PUT 18446744073709551615 9223372036854775807 /".len() + crate::upload::MAX_NAME_BYTES > crate::MAX_COMMAND_BYTES
            || path.contains(['\r', '\n', '\0'])
        {
            return Err("This folder's path is too long to upload into.".into());
        }
        Ok(path)
    }
    pub fn prepare_upload(&self, generation: &str, revision: u32, id: u32) -> Result<UploadPlan, String> {
        self.scope(generation, revision)?;
        self.node(id)?;
        Ok(UploadPlan { generation: generation.into(), revision, folder: self.upload_folder(id)? })
    }
    fn summary_node(&self, id: u32) -> NodeSummary<'_> {
        let node = &self.response.nodes[id as usize];
        NodeSummary {
            id,
            parent_id: (node.parent != NONE).then_some(node.parent),
            name: &node.name,
            kind: if node.kind == Kind::Directory {
                "directory"
            } else {
                "file"
            },
            size: node.size,
            counted: node.counted,
            child_count: self.children.get(id).len(),
            can_delete: self.can_delete(id),
            escaped_path: node.escaped_path,
            can_upload: self.upload_folder(id).is_ok(),
            modified: (node.newest != UNKNOWN_TIME).then_some(node.newest),
        }
    }
    fn summary(&self) -> Summary<'_> {
        Summary {
            stats: &self.response,
            serial: &self.serial,
            generation: &self.generation,
            revision: self.revision,
            root_path: &self.response.root,
            root: self.summary_node(0),
            unreadable_directories: self.response.unreadable_directories.as_ref().map(|sample| {
                let mut paths: Vec<_> = sample.ids.iter().map(|&id| self.path(id)).collect();
                paths.sort_unstable();
                UnreadableDirectories {
                    paths,
                    omitted: sample.omitted,
                }
            }),
        }
    }
    pub fn summary_json(&self) -> Result<String, String> {
        json(&self.summary())
    }
    fn key(&self, id: u32) -> Key {
        let node = &self.response.nodes[id as usize];
        (Reverse(node.size), node.name.clone(), id)
    }
    #[cfg(test)]
    pub fn view_json(
        &self,
        generation: &str,
        revision: u32,
        id: u32,
        cursor: Option<Cursor>,
    ) -> Result<String, String> {
        self.view_json_with(generation, revision, id, cursor, ViewOptions::default())
    }

    /// A folder's live children in the view's order, after its age filter.
    /// The default view borrows the stored size order without copying.
    fn ordered_children(&self, id: u32, options: ViewOptions) -> Result<Cow<'_, [u32]>, String> {
        let all = self.children.get(id);
        if options.sort == ViewSort::Size && options.older_than_days.is_none() {
            return Ok(Cow::Borrowed(all));
        }
        let nodes = &self.response.nodes;
        let cutoff = match options.older_than_days {
            Some(days) if days == 0 || days > MAX_AGE_FILTER_DAYS => {
                return Err(format!("Choose an age between 1 and {MAX_AGE_FILTER_DAYS} days."));
            }
            Some(days) => Some(self.scanned_at.saturating_sub(i64::from(days) * 86_400)),
            None => None,
        };
        let mut list: Vec<u32> = all
            .iter()
            .copied()
            .filter(|&child| {
                cutoff.is_none_or(|cutoff| {
                    let newest = nodes[child as usize].newest;
                    newest != UNKNOWN_TIME && newest <= cutoff
                })
            })
            .collect();
        match options.sort {
            ViewSort::Size => {}
            ViewSort::Name => list.sort_by_cached_key(|&child| {
                let name = &nodes[child as usize].name;
                (name.to_lowercase(), name.clone(), child)
            }),
            ViewSort::Date => list.sort_by(|&a, &b| {
                nodes[b as usize]
                    .newest
                    .cmp(&nodes[a as usize].newest)
                    .then_with(|| order(nodes, a).cmp(&order(nodes, b)))
            }),
        }
        Ok(Cow::Owned(list))
    }

    pub fn view_json_with(
        &self,
        generation: &str,
        revision: u32,
        id: u32,
        cursor: Option<Cursor>,
        options: ViewOptions,
    ) -> Result<String, String> {
        self.scope(generation, revision)?;
        self.node(id)?;
        let all = self.children.get(id);
        let ordered = self.ordered_children(id, options)?;
        let children: &[u32] = &ordered;
        let (start, end) = if let Some(cursor) = cursor {
            let child = self.node(cursor.node_id)?;
            if child.parent != id {
                return Err("Invalid directory cursor".into());
            }
            let index = match ordered {
                Cow::Borrowed(_) => self.children.position(&self.response.nodes, id, cursor.node_id),
                Cow::Owned(ref list) => list.iter().position(|&child| child == cursor.node_id),
            }
            .ok_or("Invalid directory cursor")?;
            match cursor.direction {
                Direction::Next => (index + 1, (index + 1 + PAGE_SIZE).min(children.len())),
                Direction::Previous => (index.saturating_sub(PAGE_SIZE), index),
            }
        } else {
            (0, PAGE_SIZE.min(children.len()))
        };
        let page = &children[start..end];
        // A fabricated boundary cursor must not hide a nonempty directory.
        if page.is_empty() && !children.is_empty() {
            return Err("Directory cursor has no page".into());
        }
        let previous_cursor = page.first().filter(|_| start > 0).map(|&node_id| Cursor {
            direction: Direction::Previous,
            node_id,
        });
        let next_cursor = page
            .last()
            .filter(|_| end < children.len())
            .map(|&node_id| Cursor {
                direction: Direction::Next,
                node_id,
            });
        let mut breadcrumbs = Vec::new();
        let mut current = id;
        while current != NONE {
            let node = &self.response.nodes[current as usize];
            breadcrumbs.push(Breadcrumb {
                id: current,
                name: &node.name,
            });
            current = node.parent;
        }
        breadcrumbs.reverse();
        // The chart always shows the largest children, whatever the list order.
        let mut chart: Vec<_> = all
            .iter()
            .take(CHART_SIZE)
            .map(|&child| (child, &self.response.nodes[child as usize]))
            .filter(|(_, node)| node.size > 0)
            .map(|(child, node)| Tile {
                node_id: Some(child),
                name: &node.name,
                size: node.size,
            })
            .collect();
        let remainder =
            self.response.nodes[id as usize].size - chart.iter().map(|tile| tile.size).sum::<u64>();
        // File views have no children; their bytes must not become an Other tile.
        if remainder > 0 && !all.is_empty() {
            chart.push(Tile {
                node_id: None,
                name: "Other",
                size: remainder,
            });
        }
        json(&View {
            generation: &self.generation,
            revision: self.revision,
            node: self.summary_node(id),
            path: self.path(id),
            breadcrumbs,
            children: page.iter().map(|&child| self.summary_node(child)).collect(),
            matching: children.len(),
            previous_cursor,
            next_cursor,
            chart,
        })
    }
    /// Rank only live, counted regular files. Walking reachable children also
    /// excludes descendants of removed directories without another live index.
    /// The worst retained key is at the heap root: O(N log K), O(K + depth).
    pub fn largest_json(
        &self,
        generation: &str,
        revision: u32,
        limit: usize,
    ) -> Result<String, String> {
        self.scope(generation, revision)?;
        if !(1..=MAX_LARGEST_FILES).contains(&limit) {
            return Err(format!(
                "Largest-files limit must be between 1 and {MAX_LARGEST_FILES}"
            ));
        }
        let mut best = BinaryHeap::<Key>::with_capacity(limit);
        self.visit_files(|id, node| {
            if best.len() < limit {
                best.push(self.key(id));
            } else {
                let worst = best.peek().unwrap();
                if (Reverse(node.size), &*node.name, id) < (worst.0, &*worst.1, worst.2) {
                    *best.peek_mut().unwrap() = self.key(id);
                }
            }
        });
        #[derive(Serialize)]
        struct File<'a> {
            node: NodeSummary<'a>,
            path: String,
        }
        #[derive(Serialize)]
        struct Largest<'a> {
            generation: &'a str,
            revision: u32,
            limit: usize,
            total_files: u64,
            files: Vec<File<'a>>,
        }
        let files = best
            .into_sorted_vec()
            .into_iter()
            .map(|key| File {
                node: self.summary_node(key.2),
                path: self.path(key.2),
            })
            .collect();
        json(&Largest {
            generation: &self.generation,
            revision: self.revision,
            limit,
            total_files: self.response.total_files,
            files,
        })
        .map_err(|error| format!("{error}. Try a smaller file limit."))
    }
    // Traverse the live index, so removed directories' descendants are absent.
    // Both analyses use O(depth) traversal state rather than copying the tree.
    fn visit_files(&self, mut visit: impl FnMut(u32, &Node)) {
        let mut pending = vec![self.children.get(0).iter()];
        while let Some(children) = pending.last_mut() {
            if let Some(&id) = children.next() {
                let node = &self.response.nodes[id as usize];
                if node.kind == Kind::Directory {
                    pending.push(self.children.get(id).iter());
                } else if node.kind == Kind::File && node.counted {
                    visit(id, node);
                }
            } else {
                pending.pop();
            }
        }
    }

    // Traverse the live index like visit_files, but report every entry kind
    // and counted state, so search mirrors exactly what browsing shows.
    // Returning false stops traversal, including descent into the current node.
    fn visit_entries_from(
        &self,
        folder: u32,
        mut visit: impl FnMut(u32, &Node) -> Result<bool, String>,
    ) -> Result<(), String> {
        let mut pending = vec![self.children.get(folder).iter()];
        while let Some(children) = pending.last_mut() {
            if let Some(&id) = children.next() {
                let node = &self.response.nodes[id as usize];
                if !visit(id, node)? {
                    break;
                }
                if node.kind == Kind::Directory {
                    pending.push(self.children.get(id).iter());
                }
            } else {
                pending.pop();
            }
        }
        Ok(())
    }

    pub(super) fn app_usage_json(
        &self, generation: &str, revision: u32, skip: usize, sort: AppUsageSort,
    ) -> Result<String, String> {
        self.scope(generation, revision)?;
        let mut packages: BTreeMap<Arc<str>, (u64, usize)> = BTreeMap::new();
        let mut collect = |id, node: &Node| -> Result<(), String> {
            if node.kind == Kind::Directory && node.counted && package_folder(&self.path(id)) {
                let usage = packages.entry(node.name.clone()).or_default();
                usage.0 = usage.0.checked_add(node.size).ok_or("Package byte count overflow")?;
                usage.1 += 1;
            }
            Ok(())
        };
        collect(0, &self.response.nodes[0])?;
        self.visit_entries_from(0, |id, node| { collect(id, node)?; Ok(true) })?;
        if skip > 0 && skip >= packages.len() {
            return Err("Package page is no longer available".into());
        }
        let attributed_size = packages.values().try_fold(0u64, |sum, usage| {
            sum.checked_add(usage.0).ok_or("Package byte count overflow")
        })?;
        let unattributed_size = self.response.total_size.checked_sub(attributed_size)
            .ok_or("Package bytes exceed this scan")?;
        #[derive(Serialize)]
        struct Package<'a> { package_id: &'a str, scanned_size: u64, locations: usize }
        #[derive(Serialize)]
        struct Usage<'a> {
            generation: &'a str, revision: u32, total_size: u64,
            attributed_size: u64, unattributed_size: u64, total_packages: usize,
            errors: u64, skipped: u64, skip: usize, next_skip: Option<usize>, sort: AppUsageSort,
            packages: Vec<Package<'a>>,
        }
        let mut packages: Vec<_> = packages.into_iter().collect();
        if matches!(sort, AppUsageSort::ScannedSize) {
            packages.sort_unstable_by(|(left_id, (left_size, _)), (right_id, (right_size, _))| {
                right_size.cmp(left_size).then_with(|| left_id.cmp(right_id))
            });
        }
        let rows: Vec<_> = packages.iter().skip(skip).take(100)
            .map(|(id, (scanned_size, locations))| Package {
                package_id: id.as_ref(), scanned_size: *scanned_size, locations: *locations,
            }).collect();
        let next = skip + rows.len();
        json(&Usage {
            generation: &self.generation, revision: self.revision,
            total_size: self.response.total_size, attributed_size, unattributed_size,
            total_packages: packages.len(), errors: self.response.errors,
            skipped: self.response.skipped, skip, sort,
            next_skip: (next < packages.len()).then_some(next), packages: rows,
        })
    }

    pub fn file_types_json(&self, generation: &str, revision: u32) -> Result<String, String> {
        self.scope(generation, revision)?;
        #[derive(Serialize)]
        struct Category {
            kind: FileType,
            files: u64,
            size: u64,
        }
        let mut categories = FileType::ALL.map(|kind| Category {
            kind,
            files: 0,
            size: 0,
        });
        self.visit_files(|_, node| {
            let category = &mut categories[FileType::of(&node.name) as usize];
            category.files += 1;
            category.size += node.size;
        });
        if categories.iter().map(|c| c.files).sum::<u64>() != self.response.total_files
            || categories.iter().map(|c| c.size).sum::<u64>() != self.response.total_size
        {
            return Err("File-type totals do not match this scan; rescan required".into());
        }
        #[derive(Serialize)]
        struct Breakdown<'a> {
            generation: &'a str,
            revision: u32,
            total_files: u64,
            total_size: u64,
            categories: [Category; 8],
        }
        json(&Breakdown {
            generation: &self.generation,
            revision: self.revision,
            total_files: self.response.total_files,
            total_size: self.response.total_size,
            categories,
        })
    }

    /// Substring search over live entry names with explicit paging; matching,
    /// ordering and bounds are documented in docs/search.md. Results follow
    /// the live index's depth-first order, which is deterministic within a
    /// revision. Traversal stops at the first match beyond the row/byte budget:
    /// O(N) worst-case matching time and O(depth + page) auxiliary state, with
    /// no persistent per-query index. Deleted subtrees are absent because
    /// their keys leave the parent indexes.
    pub fn search_json(
        &self,
        generation: &str,
        revision: u32,
        query: &str,
        skip: u32,
        folder_id: Option<u32>,
    ) -> Result<String, String> {
        self.scope(generation, revision)?;
        let folder = folder_id.unwrap_or(0);
        if self.node(folder)?.kind != Kind::Directory {
            return Err("Search scope must be a directory".into());
        }
        if query.is_empty() {
            return Err("Enter text to search this scan".into());
        }
        if query.len() > MAX_SEARCH_QUERY_BYTES {
            return Err(format!(
                "Search text is longer than any stored name ({MAX_SEARCH_QUERY_BYTES} bytes)"
            ));
        }
        self.entry_results_json(SearchFilter::Name(query), skip, folder_id)
    }

    pub fn file_type_results_json(
        &self,
        generation: &str,
        revision: u32,
        file_type: FileType,
        skip: u32,
    ) -> Result<String, String> {
        self.scope(generation, revision)?;
        self.entry_results_json(SearchFilter::FileType(file_type), skip, None)
    }

    fn entry_results_json(
        &self,
        filter: SearchFilter<'_>,
        skip: u32,
        folder_id: Option<u32>,
    ) -> Result<String, String> {
        #[derive(Serialize)]
        struct Entry<'a> {
            node: NodeSummary<'a>,
            path: String,
        }
        #[derive(Serialize)]
        struct Search<'a> {
            generation: &'a str,
            revision: u32,
            query: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            file_type: Option<FileType>,
            skip: u32,
            folder_id: Option<u32>,
            has_more: bool,
            results: Vec<Entry<'a>>,
        }
        let (query, file_type) = match filter {
            SearchFilter::Name(query) => (query, None),
            SearchFilter::FileType(kind) => ("", Some(kind)),
        };
        let mut page = Search {
            generation: &self.generation,
            revision: self.revision,
            query,
            file_type,
            skip,
            folder_id,
            has_more: false,
            results: Vec::with_capacity(MAX_SEARCH_RESULTS),
        };
        // The empty envelope includes brackets and metadata. `false` is one
        // byte longer than `true`, so this also covers a continuation page.
        let mut remaining = MAX_QUERY_BYTES - json(&page)?.len();
        let mut omitted = 0_usize;
        self.visit_entries_from(folder_id.unwrap_or(0), |id, node| {
            let matches = match filter {
                SearchFilter::Name(query) => name_matches(&node.name, query.as_bytes()),
                SearchFilter::FileType(kind) => {
                    node.kind == Kind::File && node.counted && FileType::of(&node.name) == kind
                }
            };
            if !matches {
                return Ok(true);
            }
            if omitted < skip as usize {
                omitted += 1;
                return Ok(true);
            }
            if page.results.len() == MAX_SEARCH_RESULTS {
                page.has_more = true;
                return Ok(false);
            }
            let entry = Entry {
                node: self.summary_node(id),
                path: self.path(id),
            };
            // Measure JSON escaping as well as raw path/name bytes and commas.
            let bytes = json(&entry)?.len() + usize::from(!page.results.is_empty());
            if bytes > remaining {
                if page.results.is_empty() {
                    return Err("Search result exceeds response limit".into());
                }
                page.has_more = true;
                return Ok(false);
            }
            remaining -= bytes;
            page.results.push(entry);
            Ok(true)
        })?;
        json(&page)
    }

    /// Every live, counted, nonzero file that shares its size with another,
    /// grouped by size, largest first. Files with no known time are left out:
    /// the phone could not prove they are unchanged.
    pub fn duplicate_candidates(
        &self,
        generation: &str,
        revision: u32,
    ) -> Result<Vec<Vec<DuplicateCandidate>>, String> {
        self.scope(generation, revision)?;
        if self.response.read_only {
            return Err("Duplicate checks are available in normal-mode scans only.".into());
        }
        if !shared_storage_root(&self.response.root) {
            return Err("Only files scanned from shared storage can be checked for duplicates.".into());
        }
        let nodes = &self.response.nodes;
        // Parents precede their children, so one pass knows every ancestor.
        let mut alive = vec![false; nodes.len()];
        let mut by_size: HashMap<u64, Vec<DuplicateCandidate>> = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            alive[index] = !node.deleted && (node.parent == NONE || alive[node.parent as usize]);
            if alive[index] && node.kind == Kind::File && node.counted && node.size > 0 && node.mtime != UNKNOWN_TIME
                && !node.escaped_path {
                by_size.entry(node.size).or_default().push(DuplicateCandidate {
                    id: index as u32,
                    size: node.size,
                    mtime: node.mtime,
                });
            }
        }
        let mut groups: Vec<_> = by_size.into_values().filter(|group| group.len() > 1).collect();
        groups.sort_unstable_by_key(|group| Reverse(group[0].size));
        Ok(groups)
    }

    /// The full path of a live node in this scan, for a duplicate check that
    /// started on `generation`. Deleting other entries meanwhile is fine.
    pub fn live_path(&self, generation: &str, id: u32) -> Result<String, String> {
        if generation != self.generation {
            return Err("Scan changed; check for duplicates again.".into());
        }
        self.node(id)?;
        Ok(self.path(id))
    }

    pub fn store_duplicates(&mut self, generation: &str, set: DuplicateSet) -> Result<(), String> {
        if generation != self.generation {
            return Err("Scan changed; check for duplicates again.".into());
        }
        self.duplicates = Some(set);
        Ok(())
    }

    /// One page of the last duplicate check, largest reclaimable space first.
    /// Deleted copies drop out; a group left with one copy disappears.
    pub fn duplicates_json(&self, generation: &str, revision: u32, skip: u32) -> Result<String, String> {
        self.scope(generation, revision)?;
        #[derive(Serialize)]
        struct Copy<'a> {
            node: NodeSummary<'a>,
            path: String,
        }
        #[derive(Serialize)]
        struct Group<'a> {
            size: u64,
            copies: usize,
            reclaimable: u64,
            all_cleanup: bool,
            files: Vec<Copy<'a>>,
        }
        #[derive(Serialize)]
        struct Page<'a> {
            generation: &'a str,
            revision: u32,
            checked: bool,
            skip: u32,
            has_more: bool,
            group_count: usize,
            copy_count: usize,
            reclaimable: u64,
            changed: u32,
            unavailable: u32,
            groups: Vec<Group<'a>>,
        }
        let mut page = Page {
            generation: &self.generation,
            revision: self.revision,
            checked: self.duplicates.is_some(),
            skip,
            has_more: false,
            group_count: 0,
            copy_count: 0,
            reclaimable: 0,
            changed: 0,
            unavailable: 0,
            groups: Vec::new(),
        };
        let Some(set) = &self.duplicates else {
            return json(&page);
        };
        page.changed = set.changed;
        page.unavailable = set.unavailable;
        let apk_cutoff = self.scanned_at.saturating_sub(cleanup::OLD_APK_DAYS * 86_400);
        let mut live: Vec<(u64, Vec<u32>, bool)> = set
            .groups
            .iter()
            .filter_map(|ids| {
                let mut ids: Vec<u32> = ids.iter().copied().filter(|&id| self.node(id).is_ok()).collect();
                if ids.len() < 2 {
                    return None;
                }
                let nodes = &self.response.nodes;
                // Prefer copies outside Safe to clear rules; then oldest
                // first, shorter paths, and stable IDs.
                ids.sort_by_cached_key(|&id| {
                    (self.is_cleanup_candidate(id, apk_cutoff), nodes[id as usize].mtime, self.path(id).len(), id)
                });
                let all_cleanup = self.is_cleanup_candidate(ids[0], apk_cutoff);
                Some((nodes[ids[0] as usize].size, ids, all_cleanup))
            })
            .collect();
        let wasted = |size: u64, copies: usize| size.saturating_mul(copies as u64 - 1);
        live.sort_unstable_by_key(|(size, ids, _)| (Reverse(wasted(*size, ids.len())), Reverse(*size), ids[0]));
        page.group_count = live.len();
        page.copy_count = live.iter().map(|(_, ids, _)| ids.len()).sum();
        page.reclaimable = live.iter().fold(0_u64, |total, (size, ids, _)| total.saturating_add(wasted(*size, ids.len())));
        let mut remaining = MAX_QUERY_BYTES - json(&page)?.len() - 1;
        for (size, ids, all_cleanup) in live.iter().skip(skip as usize) {
            if page.groups.len() == MAX_DUPLICATE_GROUPS {
                page.has_more = true;
                break;
            }
            let group = Group {
                size: *size,
                copies: ids.len(),
                reclaimable: wasted(*size, ids.len()),
                all_cleanup: *all_cleanup,
                files: ids
                    .iter()
                    .take(MAX_DUPLICATE_COPIES_LISTED)
                    .map(|&id| Copy { node: self.summary_node(id), path: self.path(id) })
                    .collect(),
            };
            let bytes = json(&group)?.len() + usize::from(!page.groups.is_empty());
            if bytes > remaining {
                if page.groups.is_empty() {
                    return Err("Duplicate group exceeds response limit".into());
                }
                page.has_more = true;
                break;
            }
            remaining -= bytes;
            page.groups.push(group);
        }
        json(&page)
    }

    pub fn detail_json(&self, generation: &str, revision: u32, id: u32) -> Result<String, String> {
        self.scope(generation, revision)?;
        self.node(id)?;
        #[derive(Serialize)]
        struct Detail<'a> {
            serial: &'a str,
            generation: &'a str,
            revision: u32,
            node: NodeSummary<'a>,
            path: String,
        }
        json(&Detail {
            serial: &self.serial,
            generation: &self.generation,
            revision: self.revision,
            node: self.summary_node(id),
            path: self.path(id),
        })
    }
    pub fn prepare_delete(
        &self,
        generation: &str,
        revision: u32,
        id: u32,
    ) -> Result<DeletePlan, String> {
        self.scope(generation, revision)?;
        let node = self.node(id)?;
        if let Some(reason) = self.delete_blocker(id) {
            return Err(reason.into());
        }
        self.revision
            .checked_add(1)
            .ok_or("Scan revision limit reached; rescan first.")?;
        let mtime_nsec = u32::try_from(node.mtime_nsec).ok();
        let target = match node.kind {
            Kind::File => CheckedTarget::File {
                size: node.size,
                mtime: node.mtime,
                mtime_nsec,
                dev: node.dev,
                ino: node.ino,
            },
            Kind::Directory => CheckedTarget::Directory {
                id,
                dev: node.dev,
                ino: node.ino,
                mtime: node.mtime,
                mtime_nsec,
                check_mtime: !node.mutated,
                total_entries: u64::from(node.files) + u64::from(node.directories).saturating_sub(1),
            },
            Kind::Other => return Err("Special entries cannot be deleted from the app.".into()),
        };
        Ok(DeletePlan {
            generation: generation.into(),
            revision,
            node_id: id,
            path: self.path(id),
            target,
        })
    }
    /// Serializes one directory's direct children for `DELETE_CHECKED`.
    pub(crate) fn checked_dir_batch(
        &self,
        generation: &str,
        revision: u32,
        dir_id: u32,
    ) -> Result<(Vec<String>, Vec<u32>), String> {
        self.scope(generation, revision)?;
        let dir = self.node(dir_id)?;
        if dir.kind != Kind::Directory || dir.incomplete || dir.dirty_after_upload {
            return Err("Folder cannot be verified for checked deletion.".into());
        }
        let mut lines = Vec::new();
        let mut subdirs = Vec::new();
        for &child_id in self.children.get(dir_id) {
            let child = &self.response.nodes[child_id as usize];
            if child.deleted {
                continue;
            }
            if !child.counted || child.escaped_path || !child.has_identity || child.mtime == UNKNOWN_TIME {
                return Err("Folder contains entries that cannot be verified for deletion.".into());
            }
            let nsec = u32::try_from(child.mtime_nsec)
                .map_or_else(|_| "-".to_string(), |v| v.to_string());
            let name_hex = crate::checked_delete::hex_encode(child.name.as_bytes());
            match child.kind {
                Kind::File => {
                    lines.push(format!(
                        "f {} {} {} {} {} {}\n",
                        child.size, child.mtime, nsec, child.dev, child.ino, name_hex
                    ));
                }
                Kind::Directory => {
                    let check_mtime = u8::from(!child.mutated);
                    lines.push(format!(
                        "d {} {} {} {} {} {}\n",
                        child.mtime, nsec, check_mtime, child.dev, child.ino, name_hex
                    ));
                    subdirs.push(child_id);
                }
                Kind::Other => {
                    return Err("Folder contains special entries that cannot be verified for deletion.".into());
                }
            }
        }
        Ok((lines, subdirs))
    }
    /// Checks a whole bulk-delete selection before anything is deleted: every
    /// entry must be deletable on its own, listed once, and not inside another
    /// selected entry, so each later delete targets a node that still exists.
    pub fn check_delete_many(&self, generation: &str, revision: u32, ids: &[u32]) -> Result<(), String> {
        self.scope(generation, revision)?;
        let selected: std::collections::HashSet<u32> = ids.iter().copied().collect();
        if selected.len() != ids.len() {
            return Err("The selection lists an item twice.".into());
        }
        let count = u32::try_from(ids.len()).map_err(|_| "Too many items selected.")?;
        self.revision
            .checked_add(count)
            .ok_or("Scan revision limit reached; rescan first.")?;
        for &id in ids {
            self.prepare_delete(generation, revision, id)?;
            let mut ancestor = self.response.nodes[id as usize].parent;
            while ancestor != NONE {
                if selected.contains(&ancestor) {
                    return Err("The selection includes an item inside another selected folder.".into());
                }
                ancestor = self.response.nodes[ancestor as usize].parent;
            }
        }
        Ok(())
    }
    /// Export eligibility follows the documented shared-storage policy even
    /// when the session runs with root access: only regular files scanned
    /// from shared storage are exportable, and the daemon structurally
    /// re-confines every read to its own pinned root.
    pub fn prepare_export(
        &self,
        generation: &str,
        revision: u32,
        id: u32,
    ) -> Result<ExportPlan, String> {
        self.scope(generation, revision)?;
        let node = self.node(id)?;
        if id == 0 || node.kind != Kind::File {
            return Err("Choose a regular file to export; folders and special entries cannot be exported.".into());
        }
        if !shared_storage_root(self.response.root()) {
            return Err("Only files scanned from shared storage can be exported.".into());
        }
        if node.escaped_path {
            return Err("This file's name is not valid text, so it cannot be saved from the app.".into());
        }
        let path = self.path(id);
        if path.len() + "READ ".len() > crate::MAX_COMMAND_BYTES {
            return Err("This path cannot be sent safely: it is too long.".into());
        }
        Ok(ExportPlan {
            generation: generation.into(),
            revision,
            path,
            name: node.name.to_string(),
            size: node.size,
            mtime: node.mtime,
        })
    }
    fn commit_delete(&mut self, plan: &DeletePlan, message: &str) -> Result<String, String> {
        self.scope(&plan.generation, plan.revision)?;
        let node = self.node(plan.node_id)?;
        let (size, files, dirs, parent) = (node.size, node.files, node.directories, node.parent);
        if !self.children.remove(&self.response.nodes, parent, plan.node_id) {
            return Err("Scan deletion index is inconsistent".into());
        }
        self.response.nodes[plan.node_id as usize].deleted = true;
        // Deleting a child updates its immediate parent's directory timestamps.
        if parent != NONE {
            self.response.nodes[parent as usize].mutated = true;
        }
        let removed_newest = self.response.nodes[plan.node_id as usize].newest;
        let mut ancestor = parent;
        while ancestor != NONE {
            let parent = self.response.nodes[ancestor as usize].parent;
            // Remove while the stored order still matches this ancestor's size.
            if parent != NONE && !self.children.remove(&self.response.nodes, parent, ancestor) {
                return Err("Scan deletion index is inconsistent".into());
            }
            let node = &mut self.response.nodes[ancestor as usize];
            node.size = node
                .size
                .checked_sub(size)
                .ok_or("Invalid scan size after deletion")?;
            node.files = node
                .files
                .checked_sub(files)
                .ok_or("Invalid scan file count after deletion")?;
            node.directories = node
                .directories
                .checked_sub(dirs)
                .ok_or("Invalid scan directory count after deletion")?;
            // Only an ancestor whose newest time came from the removed
            // subtree can change; rebuild it from what is left.
            if removed_newest != UNKNOWN_TIME && self.response.nodes[ancestor as usize].newest == removed_newest {
                let nodes = &self.response.nodes;
                let newest = self
                    .children
                    .get(ancestor)
                    .iter()
                    .map(|&child| nodes[child as usize].newest)
                    .fold(nodes[ancestor as usize].mtime, i64::max);
                self.response.nodes[ancestor as usize].newest = newest;
            }
            if parent != NONE && !self.children.insert(&self.response.nodes, parent, ancestor) {
                return Err("Scan deletion index is inconsistent".into());
            }
            ancestor = parent;
        }
        self.response.total_size = self.response.nodes[0].size;
        self.response.total_files = self.response.nodes[0].files.into();
        self.response.total_dirs = self.response.nodes[0].directories.into();
        self.revision += 1;
        #[derive(Serialize)]
        struct Deleted<'a> {
            summary: Summary<'a>,
            message: &'a str,
            removed: Removed,
        }
        #[derive(Serialize)]
        struct Removed {
            size: u64,
            files: u64,
            dirs: u64,
        }
        json(&Deleted {
            summary: self.summary(),
            message,
            removed: Removed { size, files: files.into(), dirs: dirs.into() },
        })
    }
}

/// Once DELETE is sent, any failure may mean a partially changed filesystem.
/// Quarantine the snapshot instead of offering stale IDs or retrying blindly.
pub fn finish_delete(
    store: &mut Option<Catalog>,
    plan: &DeletePlan,
    response: Result<String, String>,
) -> Result<String, String> {
    // A late result belongs only to its original snapshot. Never quarantine
    // a newer generation if a caller violated the operation-lock ordering.
    store
        .as_ref()
        .ok_or("Scan is unavailable; rescan required")?
        .scope(&plan.generation, plan.revision)?;
    let result = (|| {
        let raw = response?;
        let value: serde_json::Value =
            serde_json::from_str(&raw).map_err(|_| "Invalid deletion response")?;
        if value["status"] != "ok" {
            return Err(value["message"]
                .as_str()
                .unwrap_or("Deletion failed; rescan required")
                .to_string());
        }
        let message = value["message"]
            .as_str()
            .ok_or("Invalid deletion response")?;
        store
            .as_mut()
            .ok_or("Scan is unavailable; rescan required")?
            .commit_delete(plan, message)
    })();
    if result.is_err() {
        *store = None;
    }
    result
}

/// Shared storage is the only export-eligible source, whatever privilege the
/// session scanned with. The daemon structurally re-confines each read to
/// its pinned root; this policy check selects which scans may export at all.
pub(crate) fn shared_storage_root(root: &str) -> bool {
    root == "/sdcard" || root.starts_with("/storage/emulated/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan_stream;
    use serde_json::{json, Value};
    use std::collections::BTreeSet;
    use std::io::Cursor as Reader;

    fn frame(kind: &str, data: Value) -> Vec<u8> {
        let data = serde_json::to_vec(&json!({"type":kind,"data":data})).unwrap();
        let mut bytes = (data.len() as u32).to_be_bytes().to_vec();
        bytes.extend(data);
        bytes
    }
    fn entry(
        id: usize,
        parent: Option<usize>,
        name: &str,
        kind: &str,
        size: u64,
        counted: bool,
    ) -> Value {
        json!({"id":id,"parent":parent,"name":name,"kind":kind,"size":size,"counted":counted})
    }
    fn fixture(entries: &[Value], read_only: bool) -> Response {
        rooted_fixture("/fixture", entries, read_only)
    }
    /// A scan of `root`, whose entry 0 must be named after its last component.
    fn rooted_fixture(root: &str, entries: &[Value], read_only: bool) -> Response {
        let enriched: Vec<Value> = entries
            .iter()
            .map(|item| {
                let mut e = item.clone();
                let obj = e.as_object_mut().unwrap();
                let id = obj["id"].as_u64().unwrap();
                match obj.get("mtime") {
                    Some(Value::Null) => { obj.remove("mtime"); }
                    None => { obj.insert("mtime".into(), json!(1)); }
                    Some(_) => {}
                }
                obj.entry("mtime_nsec").or_insert_with(|| json!(0));
                if obj["kind"] != "other" {
                    obj.entry("dev").or_insert_with(|| json!(1));
                    obj.entry("ino").or_insert_with(|| json!(id + 1));
                }
                e
            })
            .collect();
        let mut bytes = frame(
            "started",
            json!({"stream_version":2,"root":root,"identity":true,"read_only":read_only}),
        );
        for batch in enriched.chunks(128) {
            bytes.extend(frame("entries", json!({"entries":batch})));
        }
        let files = enriched
            .iter()
            .filter(|e| e["kind"] == "file" && e["counted"] == true)
            .count();
        let dirs = enriched
            .iter()
            .filter(|e| e["kind"] == "directory" && e["counted"] == true)
            .count();
        let size: u64 = enriched.iter().map(|e| e["size"].as_u64().unwrap()).sum();
        bytes.extend(frame("done", json!({"total_files":files,"total_dirs":dirs,"total_size":size,
            "errors":0,"skipped":0,"scan_time_ms":1,"scan_threads":1,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len(),
            "unreadable_directories":{"ids":[],"omitted":0}})));
        scan_stream::read_checked(&mut Reader::new(bytes), read_only, true, |_| Ok(())).unwrap()
    }
    fn root() -> Value {
        entry(0, None, "fixture", "directory", 0, true)
    }
    fn wide(count: usize) -> Vec<Value> {
        let mut entries = vec![root()];
        // Lots of size ties and reversed insertion order exercise cursor keys.
        for id in 1..=count {
            entries.push(entry(
                id,
                Some(0),
                &format!("file-{:05}", count - id),
                "file",
                (id % 7) as u64,
                true,
            ));
        }
        entries
    }
    #[test]
    fn rust_payloads_match_frontend_contracts() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        // Exercise the normal stream decoder and catalog serializers with a
        // directory wide enough to hit the view, largest-file and search limits.
        let file_count = PAGE_SIZE.max(MAX_LARGEST_FILES).max(MAX_SEARCH_RESULTS) + 2;
        let mut entries = vec![entry(0, None, "sdcard", "directory", 0, true)];
        for id in 1..=file_count {
            entries.push(timed(entry(id, Some(0), &format!("file-{id}.jpg"), "file", 12, true), 1));
        }
        let mut store = Catalog::new(rooted_fixture("/sdcard", &entries, false), "contract-generation".into())
            .for_device("contract-phone".into());
        let generation = "contract-generation";
        store.store_duplicates(generation, DuplicateSet {
            groups: vec![vec![1, 2]], changed: 0, unavailable: 0,
        }).unwrap();

        let payload = json!({
            "limits": {
                "MAX_BULK_DELETE": crate::MAX_BULK_DELETE,
                "MAX_BULK_EXPORT": crate::MAX_BULK_EXPORT,
                "MAX_SEARCH_RESULTS": MAX_SEARCH_RESULTS,
                "MAX_SEARCH_QUERY_BYTES": MAX_SEARCH_QUERY_BYTES,
                "MAX_DUPLICATE_GROUPS": MAX_DUPLICATE_GROUPS,
                "MAX_DUPLICATE_COPIES_LISTED": MAX_DUPLICATE_COPIES_LISTED,
                "MAX_CLEANUP_ITEMS": cleanup::MAX_CLEANUP_ITEMS,
            },
            "file_count": file_count,
            "page_size": PAGE_SIZE,
            "largest_limit": MAX_LARGEST_FILES,
            "summary": store.summary_json().unwrap(),
            "view": store.view_json(generation, 0, 0, None).unwrap(),
            "detail": store.detail_json(generation, 0, 1).unwrap(),
            "largest": store.largest_json(generation, 0, MAX_LARGEST_FILES).unwrap(),
            "search": store.search_json(generation, 0, "file-", 0, None).unwrap(),
            "file_types": store.file_types_json(generation, 0).unwrap(),
            "app_usage": store.app_usage_json(generation, 0, 0, AppUsageSort::PackageId).unwrap(),
            "cleanup": store.cleanup_json(generation, 0).unwrap(),
            "duplicates": store.duplicates_json(generation, 0, 0).unwrap(),
            "export_progress": crate::export::ExportProgress {
                export_id: "contract-export".into(), stage: "transferring", bytes_copied: 3,
                total_bytes: 12, item: Some(1), items: Some(2),
            },
            "scan_progress": crate::ScanProgress {
                scan_id: "contract-scan".into(),
                progress: scan_stream::Progress {
                    files: 1, directories: 1, total_size: 12, recent_names: vec!["file-1.jpg".into()],
                },
            },
        });
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut child = Command::new("node")
            .arg(repo.join("tests/check_ipc_contract.mjs"))
            .current_dir(repo)
            .stdin(Stdio::piped())
            .spawn()
            .expect("Node.js is required for the IPC contract test");
        child.stdin.take().unwrap().write_all(payload.to_string().as_bytes()).unwrap();
        assert!(child.wait().unwrap().success(), "Rust IPC payloads or limits do not match the frontend");
    }

    fn value(raw: Result<String, String>) -> Value {
        serde_json::from_str(&raw.unwrap()).unwrap()
    }
    fn view(store: &Catalog, id: u32) -> Value {
        value(store.view_json("generation-a", store.revision, id, None))
    }
    fn success() -> Result<String, String> {
        Ok(r#"{"status":"ok","message":"Deleted fixture entry"}"#.into())
    }

    fn app_fixture(scan_root: &str, leaves: &[(&str, &str, u64, bool)]) -> Response {
        let mut paths = BTreeMap::new();
        for &(path, kind, size, counted) in leaves {
            let mut parent = path;
            while let Some((prefix, _)) = parent.rsplit_once('/') {
                paths.entry(prefix.to_string()).or_insert(("directory", 0, true));
                parent = prefix;
            }
            paths.insert(path.to_string(), (kind, size, counted));
        }
        let mut ids = BTreeMap::new();
        ids.insert("", 0);
        let mut entries = vec![root()];
        for (path, &(kind, size, counted)) in &paths {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let id = entries.len();
            entries.push(entry(id, Some(ids[parent]), name, kind, size, counted));
            ids.insert(path, id);
        }
        let mut response = fixture(&entries, false);
        response.root = scan_root.into();
        response.nodes[0].name = scan_root.rsplit('/').next().filter(|name| !name.is_empty())
            .unwrap_or("/").into();
        response
    }

    #[test]
    fn package_folders_reconcile_shared_roots_and_unknown_coverage() {
        for path in ["/sdcard", "/storage/emulated/10", "/data/media/0"] {
            let mut response = app_fixture(path, &[
                ("Android/data/com.example/files/photo", "file", 7, true),
                ("Android/obb/com.example/asset", "file", 3, true),
                ("Android/media/com.denied", "directory", 0, true),
                ("Android/data/unrelated/file", "file", 5, true),
            ]);
            response.errors = 1;
            let store = Catalog::new(response, "generation-a".into());
            let usage = value(store.app_usage_json("generation-a", 0, 0, AppUsageSort::PackageId));
            assert_eq!(usage["total_size"], 15);
            assert_eq!(usage["attributed_size"], 10);
            assert_eq!(usage["unattributed_size"], 5);
            assert_eq!(usage["errors"], 1);
            assert_eq!(usage["packages"], json!([
                {"package_id":"com.denied", "scanned_size":0, "locations":1},
                {"package_id":"com.example", "scanned_size":10, "locations":2},
            ]));
        }
    }

    #[test]
    fn package_folders_handle_data_full_root_aliases_and_narrow_roots() {
        for scan_root in ["/data", "/"] {
            let prefix = if scan_root == "/" { "data/" } else { "" };
            let leaves = [
                (format!("{prefix}user/0/com.example/file"), "file", 7, true),
                (format!("{prefix}user_de/0/com.example/file"), "file", 3, true),
                (format!("{prefix}media/0/Android/data/com.example/file"), "file", 2, true),
                (format!("{prefix}data/com.example"), "directory", 0, false),
                (format!("{prefix}arbitrary/com.fake/file"), "file", 13, true),
            ];
            let leaves: Vec<_> = leaves.iter().map(|(path, kind, size, counted)| (path.as_str(), *kind, *size, *counted)).collect();
            let mut response = app_fixture(scan_root, &leaves);
            response.read_only = true;
            let store = Catalog::new(response, "generation-a".into());
            let usage = value(store.app_usage_json("generation-a", 0, 0, AppUsageSort::ScannedSize));
            assert_eq!(usage["attributed_size"], 12);
            assert_eq!(usage["unattributed_size"], 13);
            assert_eq!(usage["packages"][0]["locations"], 3);
        }
        let store = Catalog::new(app_fixture("/data/user/0/com.example", &[
            ("files/photo", "file", 7, true),
        ]), "generation-a".into());
        assert_eq!(value(store.app_usage_json("generation-a", 0, 0, AppUsageSort::ScannedSize))["attributed_size"], 7);
        let store = Catalog::new(app_fixture("/unrelated", &[
            ("Android/data/com.example/file", "file", 7, true),
        ]), "generation-a".into());
        assert_eq!(value(store.app_usage_json("generation-a", 0, 0, AppUsageSort::ScannedSize))["attributed_size"], 0);
    }

    #[test]
    fn package_pages_are_complete_and_follow_deletion_revisions() {
        let leaves: Vec<_> = (0..204).map(|id| (format!("com.app{id:03}/file"), "file", 1, true))
            .chain(std::iter::once(("com.app204/large-file".into(), "file", 3, true))).collect();
        let leaves: Vec<_> = leaves.iter().map(|(path, kind, size, counted)| (path.as_str(), *kind, *size, *counted)).collect();
        let store = Catalog::new(app_fixture("/sdcard/Android/data", &leaves), "generation-a".into());
        for (sort, order, ids) in [
            (AppUsageSort::ScannedSize, "scanned_size", std::iter::once(204).chain(0..204).collect::<Vec<_>>()),
            (AppUsageSort::PackageId, "package_id", (0..205).collect()),
        ] {
            let mut names = Vec::new();
            let mut skip = 0;
            loop {
                let page = value(store.app_usage_json("generation-a", 0, skip, sort));
                let rows = page["packages"].as_array().unwrap();
                assert_eq!(page["sort"], order);
                assert_eq!(page["attributed_size"], 207);
                assert!(rows.len() <= 100);
                names.extend(rows.iter().map(|row| row["package_id"].as_str().unwrap().to_string()));
                match page["next_skip"].as_u64() {
                    Some(next) => skip = next as usize,
                    None => break,
                }
            }
            assert_eq!(names, ids.into_iter().map(|id| format!("com.app{id:03}")).collect::<Vec<_>>());
        }
        let sort = AppUsageSort::ScannedSize;
        assert!(store.app_usage_json("generation-a", 0, 205, sort).is_err());
        assert!(store.app_usage_json("old", 0, 0, sort).is_err());
        let large_file = store.response.nodes.iter().position(|node| node.name.as_ref() == "large-file").unwrap();
        let plan = store.prepare_delete("generation-a", 0, large_file as u32).unwrap();
        let mut store = Some(store);
        finish_delete(&mut store, &plan, success()).unwrap();
        let store = store.unwrap();
        assert!(store.app_usage_json("generation-a", 0, 0, sort).is_err());
        let page = value(store.app_usage_json("generation-a", 1, 0, sort));
        assert_eq!(page["total_packages"], 205);
        assert_eq!(page["attributed_size"], 204);
        assert_eq!(page["packages"][0]["package_id"], "com.app000");
        let last = value(store.app_usage_json("generation-a", 1, 200, sort));
        assert_eq!(last["packages"][4], json!({"package_id":"com.app204", "scanned_size":0, "locations":1}));
    }

    #[test]
    fn file_type_rules_preserve_filename_boundaries() {
        for (name, expected) in [
            ("photo.JPG", "images"),
            ("影像.heIC", "images"),
            ("movie.MP4", "videos"),
            ("song.FLAC", "audio"),
            ("report.PdF", "documents"),
            ("backup.tar.gz", "archives"),
            ("app.XAPK", "android_packages"),
            ("README", "no_extension"),
            (".nomedia", "no_extension"),
            (".apk", "no_extension"),
            ("trailing.", "no_extension"),
            (".config.JPG", "images"),
            ("photo.jpg ", "other"),
            ("name.İMG", "other"),
            ("script.ts", "other"),
            ("image.jpg.exe", "other"),
        ] {
            assert_eq!(
                serde_json::to_value(FileType::of(name)).unwrap(),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn file_types_reconcile_counting_modes_zero_bytes_and_placeholders() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder.pdf", "directory", 0, true),
            entry(2, Some(1), "photo.JPG", "file", 5, true),
            entry(3, Some(1), "song.FLAC", "file", 0, true),
            entry(4, Some(0), ".nomedia", "file", 7, true),
            entry(5, Some(0), "unknown.abc", "file", 0, true),
            entry(6, Some(0), "uncounted.jpg", "file", 0, false),
            entry(7, Some(0), "special.zip", "other", 0, false),
            entry(8, Some(1), "movie.mp4", "file", 1, true),
            entry(9, Some(1), "notes.pdf", "file", 2, true),
            entry(10, Some(1), "backup.tar.gz", "file", 3, true),
            entry(11, Some(1), "app.APK", "file", 4, true),
        ];
        for read_only in [false, true] {
            let store = Catalog::new(fixture(&entries, read_only), "generation-a".into());
            let result = value(store.file_types_json("generation-a", 0));
            assert_eq!(result["total_files"], 8);
            assert_eq!(result["total_size"], 22);
            let categories = result["categories"].as_array().unwrap();
            assert_eq!(categories.len(), 8);
            for (kind, files, size) in [
                ("images", 1, 5),
                ("audio", 1, 0),
                ("videos", 1, 1),
                ("documents", 1, 2),
                ("archives", 1, 3),
                ("android_packages", 1, 4),
                ("no_extension", 1, 7),
                ("other", 1, 0),
            ] {
                let category = categories.iter().find(|c| c["kind"] == kind).unwrap();
                assert_eq!(category["files"], files);
                assert_eq!(category["size"], size);
            }
            assert_eq!(
                categories
                    .iter()
                    .map(|c| c["files"].as_u64().unwrap())
                    .sum::<u64>(),
                8
            );
            assert_eq!(
                categories
                    .iter()
                    .map(|c| c["size"].as_u64().unwrap())
                    .sum::<u64>(),
                22
            );
            assert!(!result.to_string().contains("photo.JPG"));
        }
        let empty = Catalog::new(fixture(&[root()], false), "generation-a".into());
        let result = value(empty.file_types_json("generation-a", 0));
        assert!(result["categories"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["files"] == 0 && c["size"] == 0));
        let mut inconsistent = fixture(&entries, false);
        inconsistent.total_size += 1;
        assert!(Catalog::new(inconsistent, "generation-a".into())
            .file_types_json("generation-a", 0)
            .is_err());
    }

    #[test]
    fn bulk_delete_selections_are_checked_before_anything_is_deleted() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder", "directory", 0, true),
            entry(2, Some(1), "inside.jpg", "file", 5, true),
            entry(3, Some(0), "a.jpg", "file", 7, true),
            entry(4, Some(0), "b.jpg", "file", 9, true),
        ];
        let mut store = Some(Catalog::new(fixture(&entries, false), "generation-a".into()));
        let catalog = store.as_ref().unwrap();
        catalog.check_delete_many("generation-a", 0, &[3, 4, 2]).unwrap();
        assert!(catalog.check_delete_many("old", 0, &[3]).is_err(), "stale scope accepted");
        assert!(catalog.check_delete_many("generation-a", 0, &[3, 3]).is_err(), "duplicate accepted");
        assert!(catalog.check_delete_many("generation-a", 0, &[0]).is_err(), "scan root accepted");
        assert!(catalog.check_delete_many("generation-a", 0, &[9]).is_err(), "unknown id accepted");
        let nested = catalog.check_delete_many("generation-a", 0, &[2, 1]).unwrap_err();
        assert!(nested.contains("inside another"), "{nested}");

        // Deleting one by one keeps the other selected IDs valid at each new revision.
        for (revision, id) in [3_u32, 4].into_iter().enumerate() {
            let plan = store.as_ref().unwrap().prepare_delete("generation-a", revision as u32, id).unwrap();
            finish_delete(&mut store, &plan, success()).unwrap();
        }
        let catalog = store.as_ref().unwrap();
        assert_eq!(catalog.total_size(), 5);
        assert!(catalog.check_delete_many("generation-a", 2, &[3]).is_err(), "deleted entry accepted");
        catalog.check_delete_many("generation-a", 2, &[2]).unwrap();

        let read_only = Catalog::new(fixture(&entries, true), "generation-b".into());
        assert!(read_only.check_delete_many("generation-b", 0, &[3]).is_err(), "read-only scan accepted");
    }

    #[test]
    fn file_types_follow_deleted_subtrees_and_reject_stale_scopes() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder", "directory", 0, true),
            entry(2, Some(1), "large.jpg", "file", 99, true),
            entry(3, Some(0), "small.apk", "file", 1, true),
        ];
        let mut store = Some(Catalog::new(
            fixture(&entries, false),
            "generation-a".into(),
        ));
        assert!(store.as_ref().unwrap().file_types_json("old", 0).is_err());
        let plan = store
            .as_ref()
            .unwrap()
            .prepare_delete("generation-a", 0, 1)
            .unwrap();
        finish_delete(&mut store, &plan, success()).unwrap();
        let current = store.as_ref().unwrap();
        assert!(current.file_types_json("generation-a", 0).is_err());
        let result = value(current.file_types_json("generation-a", 1));
        assert_eq!(result["total_files"], 1);
        assert_eq!(result["total_size"], 1);
        assert_eq!(result["categories"][0]["files"], 0);
        assert_eq!(result["categories"][5]["files"], 1);
        let plan = current.prepare_delete("generation-a", 1, 3).unwrap();
        finish_delete(&mut store, &plan, success()).unwrap();
        let result = value(store.as_ref().unwrap().file_types_json("generation-a", 2));
        assert_eq!(result["total_files"], 0);
        assert_eq!(result["total_size"], 0);
    }

    #[test]
    fn file_type_pages_match_totals_and_restart_after_deletion() {
        let folder_name = "\u{1}".repeat(255);
        let depth = 12;
        let mut entries = vec![root(), entry(1, Some(0), "album.JPG", "directory", 0, true)];
        for id in 2..=depth {
            entries.push(entry(id, Some(id - 1), &folder_name, "directory", 0, true));
        }
        let mut expected = BTreeSet::new();
        for index in 0..=130 {
            let id = entries.len();
            expected.insert(id as u64);
            entries.push(entry(id, Some(depth), &format!("photo-{index}.JPG"), "file", index as u64, true));
            entries.push(entry(id + 1, Some(depth), &format!("photo-{index}.txt"), "file", 1000, true));
        }
        entries.push(entry(entries.len(), Some(depth), "duplicate.jpg", "file", 0, false));
        entries.push(entry(entries.len(), Some(depth), "special.png", "other", 0, false));

        let mut store = Some(Catalog::new(fixture(&entries, false), "generation-a".into()));
        let catalog = store.as_ref().unwrap();
        let category = |catalog: &Catalog, revision| {
            value(catalog.file_types_json("generation-a", revision))["categories"][0].clone()
        };
        let totals = category(catalog, 0);
        let (mut skip, mut bytes) = (0, 0);
        let mut seen = BTreeSet::new();
        loop {
            let raw = catalog.file_type_results_json("generation-a", 0, FileType::Images, skip).unwrap();
            let page: Value = serde_json::from_str(&raw).unwrap();
            let rows = page["results"].as_array().unwrap();
            assert!(raw.len() <= MAX_QUERY_BYTES && !rows.is_empty() && rows.len() < MAX_SEARCH_RESULTS);
            assert_eq!(page["file_type"], "images");
            assert_eq!(page["skip"], skip);
            for row in rows {
                let node = &row["node"];
                assert!(seen.insert(node["id"].as_u64().unwrap()));
                assert_eq!(node["type"], "file");
                assert_eq!(node["counted"], true);
                bytes += node["size"].as_u64().unwrap();
            }
            skip += rows.len() as u32;
            assert_eq!(page["has_more"], (skip as usize) < expected.len());
            if page["has_more"] == false {
                break;
            }
        }
        assert_eq!(seen, expected);
        assert_eq!(totals["files"], skip);
        assert_eq!(totals["size"], bytes);

        let removed = depth as u32 + 1;
        let plan = catalog.prepare_delete("generation-a", 0, removed).unwrap();
        finish_delete(&mut store, &plan, success()).unwrap();
        let catalog = store.as_ref().unwrap();
        assert!(catalog.file_type_results_json("generation-a", 0, FileType::Images, 0).is_err());
        assert!(catalog.file_type_results_json("older", 1, FileType::Images, 0).is_err());
        let page = value(catalog.file_type_results_json("generation-a", 1, FileType::Images, 0));
        assert_eq!(page["revision"], 1);
        let last = value(catalog.file_type_results_json("generation-a", 1, FileType::Images, skip - 2));
        assert_eq!(last["results"].as_array().unwrap().len(), 1);
        assert_ne!(last["results"][0]["node"]["id"], removed);
        assert_eq!(last["has_more"], false);
        assert_eq!(category(catalog, 1)["files"], skip - 1);
    }

    #[test]
    fn file_types_response_is_bounded_independent_of_extension_cardinality() {
        let mut entries = vec![root()];
        for id in 1..=20_000 {
            entries.push(entry(id, Some(0), &format!("file.{id}"), "file", 1, true));
        }
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let output = store.file_types_json("generation-a", 0).unwrap();
        assert!(output.len() < 1024);
        let result = value(Ok(output));
        assert_eq!(result["categories"].as_array().unwrap().len(), 8);
        assert_eq!(result["categories"][7]["files"], 20_000);
        assert_eq!(result["categories"][7]["size"], 20_000);
    }

    #[test]
    fn largest_matches_exhaustive_sort_for_every_limit() {
        let mut entries = wide(1037);
        entries.push(entry(1038, Some(0), "nested", "directory", 0, true));
        // Same name and size in different directories exercises the ID tie.
        entries.push(entry(1039, Some(1038), "file-00001", "file", 0, true));
        entries.push(entry(1040, Some(1038), "not-counted", "file", 0, false));
        entries.push(entry(1041, Some(1038), "special", "other", 0, false));
        entries.push(entry(1042, Some(0), "aaa", "file", 6, true));
        entries.push(entry(1043, Some(1038), "aaa", "file", 6, true));
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let mut expected: Vec<_> = entries
            .iter()
            .filter(|e| e["kind"] == "file" && e["counted"] == true)
            .collect();
        expected.sort_by_key(|e| {
            (
                Reverse(e["size"].as_u64().unwrap()),
                e["name"].as_str().unwrap(),
                e["id"].as_u64().unwrap(),
            )
        });
        for limit in 1..=MAX_LARGEST_FILES {
            let result = value(store.largest_json("generation-a", 0, limit));
            let ids: Vec<_> = result["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["node"]["id"].clone())
                .collect();
            assert_eq!(
                ids,
                expected
                    .iter()
                    .take(limit)
                    .map(|e| e["id"].clone())
                    .collect::<Vec<_>>()
            );
            assert_eq!(result["total_files"], expected.len());
        }
        for limit in [0, MAX_LARGEST_FILES + 1, usize::MAX] {
            assert!(store.largest_json("generation-a", 0, limit).is_err());
        }
        assert!(store.largest_json("old", 0, 10).is_err());
        assert!(store.largest_json("generation-a", 1, 10).is_err());
    }

    #[test]
    fn largest_empty_zero_byte_exact_paths_and_read_only() {
        let empty = Catalog::new(fixture(&[root()], false), "generation-a".into());
        assert_eq!(
            value(empty.largest_json("generation-a", 0, 10))["files"],
            json!([])
        );
        let entries = vec![
            root(),
            entry(1, Some(0), " folder ", "directory", 0, true),
            entry(2, Some(1), " ü <>&\r\n ", "file", 0, true),
            entry(3, Some(0), "zero", "file", 0, true),
        ];
        for read_only in [false, true] {
            let store = Catalog::new(fixture(&entries, read_only), "generation-a".into());
            let files = value(store.largest_json("generation-a", 0, 100))["files"].clone();
            assert_eq!(files.as_array().unwrap().len(), 2);
            assert_eq!(files[0]["path"], "/fixture/ folder / ü <>&\r\n ");
            assert_eq!(files[0]["node"]["can_delete"], false);
            assert_eq!(files[1]["node"]["can_delete"], !read_only);
        }
    }

    #[test]
    fn largest_preserves_the_response_byte_limit_for_deep_paths() {
        let mut entries = vec![root()];
        for id in 1..=60 {
            entries.push(entry(
                id,
                Some(id - 1),
                &"d".repeat(250),
                "directory",
                0,
                true,
            ));
        }
        for id in 61..=160 {
            entries.push(entry(id, Some(60), &format!("file-{id}"), "file", 1, true));
        }
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        assert!(store
            .largest_json("generation-a", 0, 100)
            .unwrap_err()
            .contains("Try a smaller file limit"));
        let small = store.largest_json("generation-a", 0, 10).unwrap();
        assert!(small.len() < MAX_QUERY_BYTES);
        assert_eq!(value(Ok(small))["files"].as_array().unwrap().len(), 10);
    }

    #[test]
    fn largest_tracks_deleted_subtrees_and_quarantines_missing_files() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder", "directory", 0, true),
            entry(2, Some(1), "large", "file", 99, true),
            entry(3, Some(0), "small", "file", 1, true),
        ];
        let mut store = Some(Catalog::new(
            fixture(&entries, false),
            "generation-a".into(),
        ));
        let plan = store
            .as_ref()
            .unwrap()
            .prepare_delete("generation-a", 0, 1)
            .unwrap();
        finish_delete(&mut store, &plan, success()).unwrap();
        let current = store.as_ref().unwrap();
        assert!(current.largest_json("generation-a", 0, 10).is_err());
        let result = value(current.largest_json("generation-a", 1, 10));
        assert_eq!(result["total_files"], 1);
        assert_eq!(result["files"].as_array().unwrap().len(), 1);
        assert_eq!(result["files"][0]["node"]["id"], 3);
        let plan = current.prepare_delete("generation-a", 1, 3).unwrap();
        assert!(finish_delete(
            &mut store,
            &plan,
            Ok(r#"{"status":"error","message":"File no longer exists"}"#.into())
        )
        .is_err());
        assert!(store.is_none());
    }

    #[test]
    fn complete_wide_paging_forward_backward_matches_legacy_order() {
        let response = fixture(&wide(1037), false);
        let legacy = value(response.json());
        let expected: Vec<_> = legacy["tree"]["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].clone())
            .collect();
        let store = Catalog::new(response, "generation-a".into());
        assert!(store.summary_json().unwrap().len() < 2048);
        let mut page = view(&store, 0);
        let mut all = Vec::new();
        let mut pages = Vec::new();
        loop {
            let names: Vec<_> = page["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["name"].clone())
                .collect();
            assert!(names.len() <= PAGE_SIZE);
            all.extend(names.clone());
            pages.push(names);
            if page["next_cursor"].is_null() {
                break;
            }
            page = value(store.view_json(
                "generation-a",
                0,
                0,
                Some(serde_json::from_value(page["next_cursor"].clone()).unwrap()),
            ));
        }
        assert_eq!(all, expected);
        for expected in pages.iter().rev().skip(1) {
            assert!(!page["previous_cursor"].is_null());
            page = value(store.view_json(
                "generation-a",
                0,
                0,
                Some(serde_json::from_value(page["previous_cursor"].clone()).unwrap()),
            ));
            let names: Vec<_> = page["children"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["name"].clone())
                .collect();
            assert_eq!(&names, expected);
        }
        assert!(page["previous_cursor"].is_null());
    }
    #[test]
    fn chart_has_exact_remainder_and_no_destructive_synthetic_id() {
        let store = Catalog::new(fixture(&wide(600), false), "generation-a".into());
        let page = view(&store, 0);
        let chart = page["chart"].as_array().unwrap();
        assert_eq!(chart.len(), CHART_SIZE + 1);
        assert_eq!(
            chart
                .iter()
                .map(|e| e["size"].as_u64().unwrap())
                .sum::<u64>(),
            page["node"]["size"].as_u64().unwrap()
        );
        assert_eq!(chart.last().unwrap()["name"], "Other");
        assert!(chart.last().unwrap()["node_id"].is_null());
        assert!(view(&store, 1)["chart"].as_array().unwrap().is_empty());
    }
    #[test]
    fn deep_paths_parents_totals_and_placeholders_match_legacy_tree() {
        let mut entries = vec![root()];
        for id in 1..32 {
            entries.push(entry(
                id,
                Some(id - 1),
                &format!(" 写真 {id}"),
                "directory",
                0,
                true,
            ));
        }
        entries.push(entry(32, Some(31), " leaf ", "file", 13, true));
        entries.push(entry(33, Some(0), "fifo", "other", 0, false));
        let response = fixture(&entries, false);
        let legacy = value(response.json());
        let store = Catalog::new(response, "generation-a".into());
        let mut expected = &legacy["tree"];
        for id in 0..=32 {
            let page = view(&store, id);
            assert_eq!(page["path"], expected["path"]);
            assert_eq!(page["node"]["size"], expected["size"]);
            assert_eq!(page["node"]["name"], expected["name"]);
            assert_eq!(
                page["node"]["parent_id"],
                if id == 0 { Value::Null } else { json!(id - 1) }
            );
            assert_eq!(
                page["breadcrumbs"].as_array().unwrap().len(),
                id as usize + 1
            );
            if id < 32 {
                expected = &expected["children"][0];
            }
        }
        assert!(!view(&store, 33)["node"]["counted"].as_bool().unwrap());
        assert_eq!(store.response.nodes[0].files, 1);
        assert_eq!(store.response.nodes[0].directories, 32);
    }
    #[test]
    fn maximum_depth_and_paths_stay_exact_without_recursive_ipc() {
        let mut entries = vec![root()];
        let mut expected = "/fixture".to_string();
        for id in 1..=64 {
            let length = if id == 64 { 247 } else { 255 };
            let name = "x".repeat(length);
            expected.push('/');
            expected.push_str(&name);
            entries.push(entry(
                id,
                Some(id - 1),
                &name,
                if id == 64 { "file" } else { "directory" },
                if id == 64 { 1 } else { 0 },
                true,
            ));
        }
        assert_eq!(expected.len(), 16 * 1024);
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let page = view(&store, 64);
        assert_eq!(page["path"], expected);
        assert_eq!(page["breadcrumbs"].as_array().unwrap().len(), 65);
        assert!(store.prepare_delete("generation-a", 0, 64).is_err());
        assert_eq!(page["node"]["can_delete"], false);
        assert_eq!(store.response.total_dirs, 64);
    }
    #[test]
    fn bridge_queries_and_deletion_reject_invalidated_or_reconnected_snapshots() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _reset = crate::tests::SessionsReset;
        let publish = |generation: &str| crate::scan_stores().unwrap().insert("phone".into(),
            Catalog::new(fixture(&wide(2), false), generation.into()).for_device("phone".into()));
        publish("generation-a");
        assert!(crate::get_scan_view("phone".into(), "generation-a".into(), 0, 0, None, None).is_ok());
        assert!(crate::get_scan_node("phone".into(), "generation-a".into(), 0, 1).is_ok());
        crate::invalidate_scan("phone").unwrap();
        assert!(crate::get_scan_view("phone".into(), "generation-a".into(), 0, 0, None, None).is_err());
        assert!(crate::get_scan_node("phone".into(), "generation-a".into(), 0, 1).is_err());
        publish("generation-b");
        assert!(crate::get_scan_view("phone".into(), "generation-a".into(), 0, 0, None, None).is_err());
        assert!(crate::get_scan_node("phone".into(), "generation-a".into(), 0, 1).is_err());
        assert!(crate::with_catalog("phone", |catalog| catalog.prepare_delete("generation-a", 0, 1)).is_err());
    }
    #[test]
    fn each_phone_has_its_own_scan_and_comparison() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _reset = crate::tests::SessionsReset;
        for (serial, generation) in [("phone-a", "generation-a"), ("phone-b", "generation-b")] {
            crate::scan_stores().unwrap().insert(serial.into(),
                Catalog::new(fixture(&wide(2), false), generation.into()).for_device(serial.into()));
            crate::scan_history::note_comparison(serial, generation.into(), None);
        }
        let comparison = |serial: &str, generation: &str| crate::get_scan_comparison(serial.into(), generation.into(), 0);
        assert!(comparison("phone-a", "generation-a").is_ok());
        assert!(comparison("phone-b", "generation-b").is_ok());
        // A scope never crosses phones, even with a valid generation from another.
        assert!(crate::get_scan_view("phone-a".into(), "generation-b".into(), 0, 0, None, None).is_err());
        assert!(crate::get_scan_node("phone-b".into(), "generation-a".into(), 0, 1).is_err());
        assert!(crate::with_catalog("phone-b", |catalog| catalog.prepare_delete("generation-a", 0, 1)).is_err());
        assert!(crate::with_catalog("phone-b", |catalog| catalog.prepare_export("generation-a", 0, 1)).is_err());
        let error = crate::get_largest_files("phone-c".into(), "generation-a".into(), 0, 10).unwrap_err();
        assert_eq!(error, crate::NO_SCAN_FOR_DEVICE);
        // Summaries and node details name their phone.
        let detail: Value = serde_json::from_str(&crate::get_scan_node("phone-a".into(), "generation-a".into(), 0, 1).unwrap()).unwrap();
        assert_eq!(detail["serial"], "phone-a");
        let summary: Value = serde_json::from_str(&crate::with_catalog("phone-b", Catalog::summary_json).unwrap()).unwrap();
        assert_eq!(summary["serial"], "phone-b");
        // Rescanning phone A (which starts by invalidating it) keeps B intact.
        crate::invalidate_scan("phone-a").unwrap();
        assert!(comparison("phone-a", "generation-a").is_err());
        assert!(comparison("phone-b", "generation-b").is_ok());
        assert!(crate::get_scan_view("phone-b".into(), "generation-b".into(), 0, 0, None, None).is_ok());
    }
    #[test]
    fn a_reloaded_window_adopts_each_session_and_cancels_orphaned_work() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _reset = crate::tests::SessionsReset;
        for serial in ["phone-a", "phone-b"] {
            crate::publish_session(serial.into(), crate::tests::fixture(serial, None)).unwrap();
        }
        crate::sessions().unwrap().get_mut("phone-a").unwrap().note_scan_root("/sdcard/DCIM");
        crate::scan_stores().unwrap().insert("phone-a".into(),
            Catalog::new(fixture(&wide(2), false), "generation-a".into()).for_device("phone-a".into()));
        // Work the previous window started, which nothing can now receive.
        let scan = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let export = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        crate::ACTIVE_SCANS.lock().unwrap().insert("orphan-scan".into(), crate::ActiveScan {
            serial: "phone-b".into(), cancelled: scan.clone(), progress_pending: Default::default(), socket: None,
        });
        crate::ACTIVE_EXPORTS.lock().unwrap().insert("orphan-export".into(), crate::export::ActiveExport {
            cancelled: export.clone(), progress_pending: Default::default(), socket: None,
        });
        let adopted = crate::adopt_sessions().unwrap();
        crate::ACTIVE_SCANS.lock().unwrap().clear();
        crate::ACTIVE_EXPORTS.lock().unwrap().clear();
        assert!(scan.load(std::sync::atomic::Ordering::SeqCst) && export.load(std::sync::atomic::Ordering::SeqCst));
        let adopted: Value = serde_json::to_value(adopted).unwrap();
        assert_eq!(adopted.as_array().unwrap().len(), 2);
        assert_eq!(adopted[0]["serial"], "phone-a");
        assert_eq!(adopted[0]["read_only"], true);
        assert_eq!(adopted[0]["scan_root"], "/sdcard/DCIM");
        let summary: Value = serde_json::from_str(adopted[0]["scan"].as_str().unwrap()).unwrap();
        assert_eq!((summary["serial"].as_str(), summary["generation"].as_str()), (Some("phone-a"), Some("generation-a")));
        assert_eq!(adopted[1]["serial"], "phone-b");
        assert!(adopted[1]["scan"].is_null() && adopted[1]["scan_root"].is_null());
        // Adopting changes nothing: both sessions and A's scan stay usable.
        assert_eq!(crate::sessions().unwrap().len(), 2);
        assert!(crate::get_scan_view("phone-a".into(), "generation-a".into(), 0, 0, None, None).is_ok());
    }
    #[test]
    fn a_failed_delete_discards_only_that_phones_scan() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _reset = crate::tests::SessionsReset;
        for serial in ["phone-a", "phone-b"] {
            crate::scan_stores().unwrap().insert(serial.into(),
                Catalog::new(fixture(&wide(3), false), "generation".into()).for_device(serial.into()));
            crate::scan_history::note_comparison(serial, "generation".into(), None);
        }
        let plan = crate::with_catalog("phone-a", |catalog| catalog.prepare_delete("generation", 0, 1)).unwrap();
        assert!(crate::finish_delete("phone-a", &plan, Err("Phone disconnected".into())).is_err());
        assert!(crate::get_scan_view("phone-a".into(), "generation".into(), 0, 0, None, None).is_err());
        assert!(crate::get_scan_comparison("phone-a".into(), "generation".into(), 0).is_err());
        assert!(crate::get_scan_view("phone-b".into(), "generation".into(), 0, 0, None, None).is_ok());
        assert!(crate::get_scan_comparison("phone-b".into(), "generation".into(), 0).is_ok());
        // A successful delete on B commits to B only.
        let plan = crate::with_catalog("phone-b", |catalog| catalog.prepare_delete("generation", 0, 1)).unwrap();
        crate::finish_delete("phone-b", &plan, Ok(r#"{"status":"ok","message":"deleted"}"#.into())).unwrap();
        assert!(crate::get_scan_view("phone-b".into(), "generation".into(), 1, 0, None, None).is_ok());
    }
    /// A daemon that answers each DELETE_CHECKED with the next reply and
    /// records the paths it was asked to delete.
    fn delete_daemon(replies: Vec<&'static str>) -> (std::net::SocketAddr, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (paths, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((socket, _)) = listener.accept() else { return };
                let mut reader = BufReader::new(socket.try_clone().unwrap());
                let (mut auth, mut command) = (String::new(), String::new());
                reader.read_line(&mut auth).unwrap();
                reader.read_line(&mut command).unwrap();
                let mut header = [0u8; 4];
                reader.read_exact(&mut header).unwrap();
                let mut spec = vec![0u8; u32::from_be_bytes(header) as usize];
                reader.read_exact(&mut spec).unwrap();
                let _ = paths.send(command.trim_end().trim_start_matches("DELETE_CHECKED ").to_string());
                let mut socket = socket;
                socket.write_all(reply.as_bytes()).unwrap();
            }
        });
        (address, received)
    }

    #[test]
    fn incomplete_upload_dirty_and_legacy_scans_block_checked_deletes() {
        let entries = vec![
            root(),
            entry(1, Some(0), "incomplete", "directory", 0, true),
            entry(2, Some(1), "child", "directory", 0, true),
            entry(3, Some(0), "clean-empty", "directory", 0, true),
            entry(4, Some(0), "sibling-file", "file", 10, true),
            entry(5, Some(0), "special-dir", "directory", 0, true),
            entry(6, Some(5), "fifo", "other", 0, false),
            entry(7, Some(0), "upload-parent", "directory", 0, true),
            entry(8, Some(7), "upload-target", "directory", 0, true),
            entry(9, Some(0), "extra-dir", "directory", 0, true),
        ];
        // Build with node 2 marked unreadable (#364) and verify ancestor propagation.
        let make = |unreadable: Value, skipped: u64, identity: bool| {
            let enriched: Vec<Value> = entries.iter().map(|item| {
                let mut e = item.clone();
                let obj = e.as_object_mut().unwrap();
                let id = obj["id"].as_u64().unwrap();
                obj.entry("mtime").or_insert_with(|| json!(100));
                if identity && obj["kind"] != "other" {
                    obj.entry("mtime_nsec").or_insert_with(|| json!(42));
                    obj.entry("dev").or_insert_with(|| json!(1));
                    obj.entry("ino").or_insert_with(|| json!(id + 1));
                }
                e
            }).collect();
            let mut bytes = frame("started", json!({"stream_version":2,"root":"/fixture","identity":identity,"read_only":false}));
            bytes.extend(frame("entries", json!({"entries":enriched})));
            let done = if identity {
                json!({"total_files":1,"total_dirs":8,"total_size":10,"errors":unreadable["ids"].as_array().unwrap().len() as u64 + unreadable["omitted"].as_u64().unwrap(),
                    "skipped":skipped,"scan_time_ms":1,"scan_threads":1,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len(),"unreadable_directories":unreadable})
            } else {
                json!({"total_files":1,"total_dirs":8,"total_size":10,"errors":0,
                    "skipped":skipped,"scan_time_ms":1,"scan_threads":1,"serialize_ms":0,"send_ms":0,"bytes_sent":bytes.len()})
            };
            bytes.extend(frame("done", done));
            Catalog::new(scan_stream::read_checked(&mut Reader::new(bytes), false, identity, |_| Ok(())).unwrap(), "g".into())
        };

        // Incomplete node + ancestor are blocked; empty folder & sibling file remain allowed.
        let mut catalog = make(json!({"ids":[2],"omitted":0}), 0, true);
        assert!(catalog.prepare_delete("g", 0, 2).is_err());
        assert!(catalog.prepare_delete("g", 0, 1).is_err());
        assert!(catalog.prepare_delete("g", 0, 3).is_ok());
        assert!(catalog.prepare_delete("g", 0, 4).is_ok());
        assert!(catalog.prepare_delete("g", 0, 5).is_err(), "directory with Kind::Other blocked");

        // Upload invalidates target folder and its ancestors, not unrelated siblings.
        catalog.mark_upload_dirty(8);
        assert!(catalog.prepare_delete("g", 0, 8).is_err());
        assert!(catalog.prepare_delete("g", 0, 7).is_err());
        assert!(catalog.prepare_delete("g", 0, 3).is_ok());

        // omitted > 0 or skipped > 0 blocks all directory deletes while keeping file delete valid.
        let omitted = make(json!({"ids":[1,2,3,5,7,8,9,0],"omitted":1}), 0, true);
        assert!(omitted.prepare_delete("g", 0, 3).is_err());
        let skipped = make(json!({"ids":[],"omitted":0}), 1, true);
        assert!(skipped.prepare_delete("g", 0, 3).is_err());
        assert!(skipped.prepare_delete("g", 0, 4).is_ok());

        // Non-checked legacy scan disables all deletes without falling back to DELETE.
        let legacy = make(json!({"ids":[],"omitted":0}), 0, false);
        assert!(legacy.prepare_delete("g", 0, 4).is_err());
        assert!(legacy.prepare_delete("g", 0, 3).is_err());
    }

    #[test]
    fn deleting_a_child_marks_only_its_parent_mutated_for_mtime_checks() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder-a", "directory", 0, true),
            entry(2, Some(1), "child.txt", "file", 5, true),
            entry(3, Some(0), "folder-b", "directory", 0, true),
        ];
        let mut catalog = Catalog::new(fixture(&entries, false), "g".into());
        let child = catalog.prepare_delete("g", 0, 2).unwrap();
        catalog.commit_delete(&child, "Deleted 1 items").unwrap();
        match catalog.prepare_delete("g", 1, 1).unwrap().target {
            CheckedTarget::Directory { check_mtime, .. } => assert!(!check_mtime),
            CheckedTarget::File { .. } => panic!("expected directory"),
        }
        match catalog.prepare_delete("g", 1, 3).unwrap().target {
            CheckedTarget::Directory { check_mtime, .. } => assert!(check_mtime),
            CheckedTarget::File { .. } => panic!("expected directory"),
        }
    }

    #[test]
    fn bulk_delete_runs_in_order_and_stops_at_the_first_failure() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _reset = crate::tests::SessionsReset;
        let ok = "{\"status\":\"ok\",\"message\":\"deleted\"}\n";
        let failed = "{\"status\":\"error\",\"message\":\"Permission denied\"}\n";
        let install = |replies| {
            let (address, paths) = delete_daemon(replies);
            crate::sessions().unwrap().clear();
            crate::publish_session("phone".into(), crate::session::Session::test_session_at("phone", address)).unwrap();
            crate::scan_stores().unwrap().insert("phone".into(),
                Catalog::new(fixture(&wide(4), false), "generation".into()).for_device("phone".into()));
            paths
        };

        let paths = install(vec![ok, ok, ok]);
        let raw = crate::delete_items("phone".into(), "generation".into(), 0, vec![3, 1, 4]).unwrap();
        let result: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(result["summary"]["revision"], 3);
        assert_eq!(result["message"], "Deleted 3 items");
        assert_eq!(result["removed"], json!({ "size": 3 + 1 + 4, "files": 3, "dirs": 0 }));
        let sent: Vec<String> = paths.try_iter().collect();
        assert_eq!(sent, ["/fixture/file-00001", "/fixture/file-00003", "/fixture/file-00000"]);

        // A failure stops the run and discards the scan.
        let paths = install(vec![ok, failed, ok]);
        let error = crate::delete_items("phone".into(), "generation".into(), 0, vec![1, 2, 3]).unwrap_err();
        assert!(error.starts_with("Deleted 1 confirmed of 3 items (1 unconfirmed; rescan required): Permission denied"), "{error}");
        assert_eq!(paths.try_iter().count(), 2, "kept deleting after a failure");
        assert!(crate::get_scan_view("phone".into(), "generation".into(), 1, 0, None, None).is_err());

        // A bad selection deletes nothing and keeps the scan.
        let paths = install(vec![ok]);
        assert!(crate::delete_items("phone".into(), "generation".into(), 0, vec![1, 1]).is_err());
        assert!(crate::delete_items("phone".into(), "generation".into(), 0, vec![]).is_err());
        assert!(crate::delete_items("phone".into(), "generation".into(), 0, vec![1; crate::MAX_BULK_DELETE + 1]).is_err());
        assert!(crate::get_scan_view("phone".into(), "generation".into(), 0, 0, None, None).is_ok());
        assert_eq!(paths.try_iter().count(), 0, "a rejected selection reached the phone");
    }

    #[test]
    fn exact_names_are_preserved_and_unrepresentable_deletes_are_blocked() {
        let entries = vec![
            root(),
            entry(1, Some(0), " 写真 \" $() ", "directory", 0, true),
            entry(2, Some(1), "ok", "file", 7, true),
            entry(3, Some(0), "line\nbreak", "directory", 0, true),
            entry(4, Some(3), "child", "file", 2, true),
        ];
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let plan = store.prepare_delete("generation-a", 0, 2).unwrap();
        assert_eq!(plan.path, "/fixture/ 写真 \" $() /ok");
        assert_eq!(
            value(store.detail_json("generation-a", 0, 2))["path"],
            plan.path
        );
        assert!(store.prepare_delete("generation-a", 0, 0).is_err());
        for id in [3, 4] {
            assert!(store.prepare_delete("generation-a", 0, id).is_err());
            assert_eq!(view(&store, id)["node"]["can_delete"], false);
        }
        let readonly = Catalog::new(fixture(&entries, true), "generation-a".into());
        assert!(readonly.prepare_delete("generation-a", 0, 2).is_err());
        assert_eq!(view(&readonly, 2)["node"]["can_delete"], false);
    }
    #[test]
    fn delete_updates_ancestors_order_and_invalidates_descendants_and_cursors() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder", "directory", 0, true),
            entry(2, Some(1), "sub", "directory", 0, true),
            entry(3, Some(2), "large", "file", 70, true),
            entry(4, Some(1), "small", "file", 10, true),
            entry(5, Some(0), "other", "file", 40, true),
        ];
        let mut store = Some(Catalog::new(
            fixture(&entries, false),
            "generation-a".into(),
        ));
        let plan = store
            .as_ref()
            .unwrap()
            .prepare_delete("generation-a", 0, 2)
            .unwrap();
        let result = value(finish_delete(&mut store, &plan, success()));
        assert_eq!(result["removed"], json!({"size":70,"files":1,"dirs":1}));
        assert_eq!(result["summary"]["total_size"], 50);
        assert_eq!(result["summary"]["total_files"], 2);
        assert_eq!(result["summary"]["total_dirs"], 2);
        let current = store.as_ref().unwrap();
        assert_eq!(view(current, 0)["children"][0]["id"], 5);
        assert_eq!(view(current, 1)["node"]["size"], 10);
        for id in [2, 3] {
            assert!(current.view_json("generation-a", 1, id, None).is_err());
            assert!(current.prepare_delete("generation-a", 1, id).is_err());
        }
        assert!(current.view_json("generation-a", 0, 0, None).is_err());
        assert!(current
            .view_json(
                "generation-a",
                0,
                0,
                Some(Cursor {
                    direction: Direction::Next,
                    node_id: 1
                })
            )
            .is_err());
        let plan = current.prepare_delete("generation-a", 1, 1).unwrap();
        let result = value(finish_delete(&mut store, &plan, success()));
        assert_eq!(result["summary"]["total_dirs"], 1);
        assert_eq!(result["summary"]["total_files"], 1);
        assert_eq!(result["summary"]["total_size"], 40);
    }
    #[test]
    fn child_order_and_paging_match_an_ordered_set_through_random_deletes() {
        // The sorted ID lists must page exactly like the previous per-directory
        // BTreeSet<(Reverse(size), name, id)>, including after deletions move
        // ancestors. Deterministic xorshift; no randomness between runs.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        // (parent, name, is_dir, own size)
        let mut model: Vec<(Option<usize>, String, bool, u64)> = vec![(None, "fixture".into(), true, 0)];
        let mut dirs = vec![0usize];
        while model.len() < 700 {
            let parent = dirs[next(dirs.len() as u64) as usize];
            let id = model.len();
            // Few distinct sizes and names force ties broken by name, then ID.
            let name = format!("n{}", next(6));
            let name = format!("{name}-{id}");
            if next(4) == 0 {
                model.push((Some(parent), name, true, 0));
                dirs.push(id);
            } else {
                model.push((Some(parent), name, false, next(5)));
            }
        }
        // One directory wider than two pages.
        let wide = model.len();
        model.push((Some(0), "wide".into(), true, 0));
        for index in 0..300 {
            model.push((Some(wide), format!("w{}-{index}", index % 9), false, next(3)));
        }
        let entries: Vec<Value> = model
            .iter()
            .enumerate()
            .map(|(id, (parent, name, is_dir, size))| {
                entry(id, *parent, name, if *is_dir { "directory" } else { "file" }, *size, true)
            })
            .collect();
        let mut store = Some(Catalog::new(fixture(&entries, false), "generation-a".into()));
        let mut live = vec![true; model.len()];
        for round in 0..=80 {
            let current = store.as_ref().unwrap();
            let mut size = vec![0u64; model.len()];
            for id in (1..model.len()).rev() {
                if live[id] {
                    size[id] += model[id].3;
                    let parent = model[id].0.unwrap();
                    size[parent] += size[id];
                }
            }
            for dir in (0..model.len()).filter(|&id| live[id] && model[id].2) {
                let expected: Vec<u32> = (1..model.len())
                    .filter(|&id| live[id] && model[id].0 == Some(dir))
                    .map(|id| (Reverse(size[id]), model[id].1.as_str(), id as u32))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .map(|key| key.2)
                    .collect();
                let ids = |page: &Value| -> Vec<u32> {
                    page["children"].as_array().unwrap().iter().map(|c| c["id"].as_u64().unwrap() as u32).collect()
                };
                let first = value(current.view_json("generation-a", current.revision, dir as u32, None));
                assert_eq!(first["node"]["child_count"], expected.len(), "round {round} dir {dir}");
                assert!(first["previous_cursor"].is_null());
                let mut forward = ids(&first);
                let mut page = first;
                while !page["next_cursor"].is_null() {
                    let cursor: Cursor = serde_json::from_value(page["next_cursor"].clone()).unwrap();
                    page = value(current.view_json("generation-a", current.revision, dir as u32, Some(cursor)));
                    forward.extend(ids(&page));
                }
                assert_eq!(forward, expected, "round {round} dir {dir} forward");
                let mut backward = ids(&page);
                while !page["previous_cursor"].is_null() {
                    let cursor: Cursor = serde_json::from_value(page["previous_cursor"].clone()).unwrap();
                    page = value(current.view_json("generation-a", current.revision, dir as u32, Some(cursor)));
                    let mut earlier = ids(&page);
                    earlier.extend(backward);
                    backward = earlier;
                }
                assert_eq!(backward, expected, "round {round} dir {dir} backward");
            }
            assert_eq!(current.summary_node(0).size, size[0]);
            let candidates: Vec<usize> = (1..model.len()).filter(|&id| live[id]).collect();
            if round == 80 || candidates.is_empty() {
                break;
            }
            let target = candidates[next(candidates.len() as u64) as usize];
            let plan = current.prepare_delete("generation-a", current.revision, target as u32).unwrap();
            finish_delete(&mut store, &plan, success()).unwrap();
            let mut stack = vec![target];
            while let Some(id) = stack.pop() {
                live[id] = false;
                stack.extend((1..model.len()).filter(|&child| model[child].0 == Some(id)));
            }
        }
    }
    #[test]
    fn repeated_file_and_directory_deletes_match_recursive_reference_totals() {
        fn remove(tree: &mut Value, path: &str) -> bool {
            let Some(children) = tree.get_mut("children").and_then(Value::as_array_mut) else {
                return false;
            };
            if let Some(index) = children.iter().position(|node| node["path"] == path) {
                children.remove(index);
                return true;
            }
            children.iter_mut().any(|child| remove(child, path))
        }
        fn totals(tree: &mut Value) -> (u64, u64, u64) {
            if tree["type"] == "file" {
                return (
                    tree["size"].as_u64().unwrap(),
                    u64::from(tree["counted"] != false),
                    0,
                );
            }
            let mut result = (0, 0, u64::from(tree["counted"] != false));
            for child in tree["children"].as_array_mut().unwrap() {
                let (size, files, dirs) = totals(child);
                result.0 += size;
                result.1 += files;
                result.2 += dirs;
            }
            tree["size"] = json!(result.0);
            result
        }
        let mut entries = vec![root()];
        for id in 1..=10 {
            entries.push(entry(
                id,
                Some(0),
                &format!("dir-{id}"),
                "directory",
                0,
                true,
            ));
        }
        for id in 11..=610 {
            entries.push(entry(
                id,
                Some(id % 10 + 1),
                &format!("file-{id}"),
                "file",
                (id * 71 % 1000) as u64,
                true,
            ));
        }
        let response = fixture(&entries, false);
        let mut reference = value(response.json())["tree"].take();
        let mut store = Some(Catalog::new(response, "generation-a".into()));
        for id in [1, 47, 123, 304, 2, 457, 602, 3, 9, 10] {
            let current = store.as_ref().unwrap();
            let plan = current
                .prepare_delete("generation-a", current.revision, id)
                .unwrap();
            assert!(remove(&mut reference, &plan.path));
            let expected = totals(&mut reference);
            let result = value(finish_delete(&mut store, &plan, success()));
            assert_eq!(result["summary"]["total_size"], expected.0);
            assert_eq!(result["summary"]["total_files"], expected.1);
            assert_eq!(result["summary"]["total_dirs"], expected.2);
        }
    }
    #[test]
    fn generation_replacement_invalidates_all_old_queries_and_delete_plans() {
        let entries = wide(3);
        let old = Catalog::new(fixture(&entries, false), "generation-a".into());
        let plan = old.prepare_delete("generation-a", 0, 1).unwrap();
        let new = Catalog::new(fixture(&entries, false), "generation-b".into());
        assert!(new.view_json("generation-a", 0, 0, None).is_err());
        assert!(new.detail_json("generation-a", 0, 1).is_err());
        assert!(new.prepare_delete("generation-a", 0, 1).is_err());
        let mut store = Some(new);
        assert!(finish_delete(&mut store, &plan, success()).is_err());
        assert_eq!(store.as_ref().unwrap().generation, "generation-b");
    }
    #[test]
    fn invalid_nodes_and_wrong_parent_or_empty_page_cursors_fail() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder", "directory", 0, true),
            entry(2, Some(1), "file", "file", 1, true),
        ];
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        assert!(store.view_json("generation-a", 0, u32::MAX, None).is_err());
        assert!(store
            .view_json(
                "generation-a",
                0,
                0,
                Some(Cursor {
                    direction: Direction::Next,
                    node_id: 2
                })
            )
            .is_err());
        assert!(store
            .view_json(
                "generation-a",
                0,
                0,
                Some(Cursor {
                    direction: Direction::Next,
                    node_id: 1
                })
            )
            .is_err());
        assert!(store
            .view_json(
                "generation-a",
                0,
                0,
                Some(Cursor {
                    direction: Direction::Previous,
                    node_id: 1
                })
            )
            .is_err());
        assert!(serde_json::from_value::<Cursor>(
            json!({"direction":"next","node_id":1,"extra":1})
        )
        .is_err());
        assert!(
            serde_json::from_value::<Cursor>(json!({"direction":"offset","node_id":1})).is_err()
        );
    }
    #[test]
    fn transport_partial_and_malformed_delete_failures_quarantine_snapshot() {
        for response in [
            Err("connection lost".into()),
            Ok(r#"{"status":"error","message":"partially deleted directory"}"#.into()),
            Ok("truncated".into()),
            Ok(r#"{"status":"ok"}"#.into()),
        ] {
            let mut store = Some(Catalog::new(
                fixture(&wide(2), false),
                "generation-a".into(),
            ));
            let plan = store
                .as_ref()
                .unwrap()
                .prepare_delete("generation-a", 0, 1)
                .unwrap();
            assert!(finish_delete(&mut store, &plan, response).is_err());
            assert!(store.is_none());
        }
    }
    #[test]
    fn concurrent_reads_and_revision_commit_return_consistent_snapshots() {
        use std::sync::{Barrier, Mutex};
        let store = Arc::new(Mutex::new(Some(Catalog::new(
            fixture(&wide(300), false),
            "generation-a".into(),
        ))));
        let barrier = Arc::new(Barrier::new(5));
        std::thread::scope(|threads| {
            for _ in 0..4 {
                let store = store.clone();
                let barrier = barrier.clone();
                threads.spawn(move || {
                    barrier.wait();
                    for _ in 0..40 {
                        let guard = store.lock().unwrap();
                        let result = guard
                            .as_ref()
                            .unwrap()
                            .view_json("generation-a", 0, 0, None);
                        if let Ok(raw) = result {
                            let page: Value = serde_json::from_str(&raw).unwrap();
                            assert_eq!(page["revision"], 0);
                            assert_eq!(page["node"]["child_count"], 300);
                        } else {
                            assert_eq!(guard.as_ref().unwrap().revision, 1);
                        }
                    }
                });
            }
            barrier.wait();
            let mut guard = store.lock().unwrap();
            let plan = guard
                .as_ref()
                .unwrap()
                .prepare_delete("generation-a", 0, 1)
                .unwrap();
            finish_delete(&mut guard, &plan, success()).unwrap();
        });
        assert_eq!(
            view(store.lock().unwrap().as_ref().unwrap(), 0)["node"]["child_count"],
            299
        );
    }
    #[test]
    fn stop_releases_only_that_devices_authority_even_when_unconfirmed() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _guard = crate::tests::SessionsReset;
        let catalog = |serial: &str| { crate::scan_stores().unwrap().insert(serial.into(),
            Catalog::new(fixture(&wide(2), true), "generation-a".into()).for_device(serial.into())); };
        crate::sessions().unwrap().extend([
            ("phone-a".to_string(), crate::session::Session::test_session_for("phone-a", None)),
            ("phone-b".to_string(), crate::session::Session::test_session_for("phone-b", None)),
        ]);
        catalog("phone-a");
        assert!(crate::active_connection("phone-a").unwrap().read_only);
        // The fixture daemon is unreachable: shutdown is unconfirmed, yet the
        // app still drops its own authority for that phone.
        assert!(crate::stop_session("phone-a").is_err());
        assert!(crate::scan_stores().unwrap().is_empty());
        assert!(crate::active_connection("phone-a").is_err());
        assert!(crate::get_scan_view("phone-a".into(), "generation-a".into(), 0, 0, None, None).is_err());
        assert!(crate::active_connection("phone-b").is_ok());
        // Stopping one phone never discards another phone's scan.
        catalog("phone-b");
        assert_eq!(crate::stop_session("phone-a").unwrap_err(), "No active daemon session");
        assert!(crate::get_scan_view("phone-b".into(), "generation-a".into(), 0, 0, None, None).is_ok());
        assert!(crate::stop_session("phone-b").is_err());
        assert!(crate::scan_stores().unwrap().is_empty());
        assert!(crate::sessions().unwrap().is_empty());
    }
    #[test]
    fn quitting_ends_every_session_and_scan() {
        let _globals = crate::TEST_GLOBALS.lock().unwrap();
        let _reset = crate::tests::SessionsReset;
        for serial in ["a", "b", "c"] {
            crate::publish_session(serial.into(), crate::tests::fixture(serial, None)).unwrap();
        }
        crate::scan_stores().unwrap().insert("b".into(),
            Catalog::new(fixture(&wide(2), true), "generation-a".into()).for_device("b".into()));
        crate::clear_sessions();
        assert!(crate::sessions().unwrap().is_empty());
        assert!(crate::scan_stores().unwrap().is_empty());
    }
    #[test]
    fn response_writer_is_bounded_even_when_serialization_escapes_expand() {
        assert!(json(&"\u{0001}".repeat(MAX_QUERY_BYTES / 6 + 1)).is_err());
        let store = Catalog::new(fixture(&wide(1000), false), "generation-a".into());
        assert!(store.view_json("generation-a", 0, 0, None).unwrap().len() < MAX_QUERY_BYTES);
    }

    #[test]
    fn search_matches_ascii_folded_exact_bytes_and_every_entry_kind() {
        let entries = vec![
            root(),
            entry(1, Some(0), "Photo.JPG", "file", 5, true),
            entry(2, Some(0), "photo.jpg", "file", 3, true),
            entry(3, Some(0), "phöt", "file", 1, true),
            entry(4, Some(0), "Photos", "directory", 0, true),
            entry(5, Some(4), "link", "other", 0, false),
            entry(6, Some(0), "a\nb", "file", 0, true),
        ];
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let ids = |raw: Result<String, String>| {
            json!(value(raw)["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["node"]["id"].clone())
                .collect::<Vec<_>>())
        };
        // ASCII letters fold; non-ASCII bytes compare exactly.
        assert_eq!(ids(store.search_json("generation-a", 0, "PHOTO.JPG", 0, None)), json!([1, 2]));
        assert_eq!(ids(store.search_json("generation-a", 0, "photo", 0, None)), json!([1, 2, 4]));
        assert_eq!(ids(store.search_json("generation-a", 0, "PHÖ", 0, None)), json!([]));
        assert_eq!(ids(store.search_json("generation-a", 0, "phö", 0, None)), json!([3]));
        // Other/uncounted entries and newline names stay searchable; the root
        // itself never matches.
        assert_eq!(ids(store.search_json("generation-a", 0, "link", 0, None)), json!([5]));
        assert_eq!(ids(store.search_json("generation-a", 0, "\n", 0, None)), json!([6]));
        assert_eq!(ids(store.search_json("generation-a", 0, "fixture", 0, None)), json!([]));
        for query in ["", "x".repeat(256).as_str()] {
            assert!(store.search_json("generation-a", 0, query, 0, None).is_err());
        }
        assert!(store.search_json("generation-a", 0, &"x".repeat(255), 0, None).is_ok());
        assert!(store.search_json("old", 0, "photo", 0, None).is_err());
        assert!(store.search_json("generation-a", 1, "photo", 0, None).is_err());
    }

    #[test]
    fn search_pagination_reaches_every_match_in_deterministic_order() {
        let store = Catalog::new(fixture(&wide(250), false), "generation-a".into());
        let page = |skip: u32| value(store.search_json("generation-a", 0, "FILE-", skip, None));
        // Every root child is a matched sibling, so pages follow the child
        // index order: size descending, then name, then ID.
        let mut seen = Vec::new();
        let mut skip = 0;
        loop {
            let result = page(skip);
            let results = result["results"].as_array().unwrap();
            assert!(results.len() <= MAX_SEARCH_RESULTS);
            assert_eq!(result["query"], "FILE-");
            assert_eq!(result["skip"], skip);
            for (left, right) in results.iter().zip(results.iter().skip(1)) {
                let order = |row: &Value| {
                    (
                        Reverse(row["node"]["size"].as_u64().unwrap()),
                        row["node"]["name"].as_str().unwrap().to_string(),
                        row["node"]["id"].as_u64().unwrap(),
                    )
                };
                assert!(order(left) <= order(right));
            }
            let ids: Vec<_> = results.iter().map(|row| row["node"]["id"].clone()).collect();
            assert!(!ids.iter().any(|id| seen.contains(id)));
            let done = !result["has_more"].as_bool().unwrap();
            seen.extend(ids);
            if done {
                break;
            }
            skip += MAX_SEARCH_RESULTS as u32;
        }
        assert_eq!(seen.len(), 250);
        assert_eq!(page(250)["results"], json!([]));
        assert_eq!(page(250)["has_more"], false);
        assert_eq!(page(400)["results"], json!([]));
        assert_eq!(page(0), page(0));
    }

    #[test]
    fn search_pages_fit_the_byte_budget_and_reach_every_long_path_match() {
        for (name, depth) in [
            ("d".repeat(255), 43),
            ("\u{1}".repeat(250), 8),
            ("\u{1}".repeat(255), 63),
        ] {
            let mut entries = vec![root()];
            for id in 1..=depth {
                entries.push(entry(id, Some(id - 1), &name, "directory", 0, true));
            }
            for index in 0..250 {
                entries.push(entry(
                    depth + index + 1,
                    Some(depth),
                    &format!("needle-{index:03}"),
                    "file",
                    1,
                    true,
                ));
            }
            let store = Catalog::new(fixture(&entries, false), "generation-a".into());
            let mut seen = BTreeSet::new();
            let mut skip = 0;
            loop {
                let raw = store.search_json("generation-a", 0, "needle", skip, None).unwrap();
                assert!(raw.len() <= MAX_QUERY_BYTES);
                let page: Value = serde_json::from_str(&raw).unwrap();
                let rows = page["results"].as_array().unwrap();
                assert!(!rows.is_empty() && rows.len() < MAX_SEARCH_RESULTS);
                assert_eq!(page["skip"], skip);
                for row in rows {
                    assert!(seen.insert(row["node"]["id"].as_u64().unwrap()));
                }
                skip += rows.len() as u32;
                assert_eq!(page["has_more"], skip < 250);
                if page["has_more"] == false {
                    break;
                }
            }
            assert_eq!(seen.len(), 250);
        }
    }

    #[test]
    fn entry_traversal_stops_at_lookahead_without_descending_further() {
        let entries = vec![
            root(),
            entry(1, Some(0), "folder", "directory", 0, true),
            entry(2, Some(1), "child", "file", 1, true),
            entry(3, Some(0), "sibling", "file", 0, true),
        ];
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let mut visited = Vec::new();
        store
            .visit_entries_from(0, |id, _| {
                visited.push(id);
                Ok(false)
            })
            .unwrap();
        assert_eq!(visited, [1]);
        let store = Catalog::new(fixture(&wide(250), false), "generation-a".into());
        let mut matches = 0;
        store
            .visit_entries_from(0, |_, node| {
                matches += usize::from(name_matches(&node.name, b"file-"));
                Ok(matches <= MAX_SEARCH_RESULTS)
            })
            .unwrap();
        assert_eq!(matches, MAX_SEARCH_RESULTS + 1);
    }

    #[test]
    fn folder_search_pages_only_live_descendants() {
        let mut entries = vec![
            root(),
            entry(1, Some(0), "Logs", "directory", 0, true),
            entry(2, Some(0), "Logs-old", "directory", 0, true),
            entry(3, Some(2), "log-outside", "file", 500, true),
            entry(4, Some(1), "Nested", "directory", 0, true),
        ];
        for id in 5..106 {
            entries.push(entry(id, Some(4), &format!("log-{id:03}"), "file", 1, true));
        }
        let mut store = Some(Catalog::new(fixture(&entries, false), "generation-a".into()));
        let catalog = store.as_ref().unwrap();
        let search = |skip| value(catalog.search_json("generation-a", 0, "log", skip, Some(1)));
        let first = search(0);
        assert_eq!(first["folder_id"], 1);
        assert_eq!(first["has_more"], true);
        let rows = first["results"].as_array().unwrap();
        assert_eq!(rows.len(), MAX_SEARCH_RESULTS);
        assert_eq!(rows[0]["node"]["id"], 5);
        assert_eq!(rows[99]["node"]["id"], 104);
        let last = search(100);
        assert_eq!(last["has_more"], false);
        assert_eq!(last["results"].as_array().unwrap().len(), 1);
        assert_eq!(last["results"][0]["node"]["id"], 105);
        for invalid in [3, 999] {
            assert!(catalog.search_json("generation-a", 0, "log", 0, Some(invalid)).is_err());
        }
        let plan = catalog.prepare_delete("generation-a", 0, 1).unwrap();
        finish_delete(&mut store, &plan, success()).unwrap();
        assert!(store.as_ref().unwrap().search_json("generation-a", 1, "log", 0, Some(1)).is_err());
    }

    #[test]
    fn search_excludes_deleted_subtrees_and_requires_current_revision() {
        let entries = vec![
            root(),
            entry(1, Some(0), "Music", "directory", 0, true),
            entry(2, Some(1), "song.mp3", "file", 4, true),
            entry(3, Some(0), "readme.txt", "file", 2, true),
        ];
        let mut store = Some(Catalog::new(fixture(&entries, false), "generation-a".into()));
        let results = |store: &Option<Catalog>, revision: u32, query: &str| {
            json!(value(
                store.as_ref().unwrap().search_json("generation-a", revision, query, 0, None)
            )["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["node"]["id"].clone())
                .collect::<Vec<_>>())
        };
        assert_eq!(results(&store, 0, "song"), json!([2]));
        let plan = store
            .as_ref()
            .unwrap()
            .prepare_delete("generation-a", 0, 1)
            .unwrap();
        finish_delete(&mut store, &plan, success()).unwrap();
        assert_eq!(results(&store, 1, "song"), json!([]));
        assert_eq!(results(&store, 1, "readme"), json!([3]));
        assert!(store.as_ref().unwrap().search_json("generation-a", 0, "song", 0, None).is_err());
    }


    // ── modification times, sorting and age filters (#270) ────────────────
    fn timed(mut value: Value, mtime: i64) -> Value {
        value["mtime"] = mtime.into();
        value
    }
    fn modified_by_name(view: &Value) -> BTreeMap<String, Value> {
        view["children"]
            .as_array()
            .unwrap()
            .iter()
            .map(|child| (child["name"].as_str().unwrap().to_string(), child["modified"].clone()))
            .collect()
    }

    #[test]
    fn folders_show_their_newest_time_and_deletes_recompute_it() {
        let entries = vec![
            timed(root(), 100),
            timed(entry(1, Some(0), "old", "directory", 0, true), 50),
            timed(entry(2, Some(1), "a.txt", "file", 5, true), 10),
            timed(entry(3, Some(1), "b.txt", "file", 1, true), 900),
            timed(entry(4, Some(0), "new.txt", "file", 3, true), 500),
            {
                let mut u = entry(5, Some(0), "unknown.bin", "file", 2, true);
                u["mtime"] = Value::Null;
                u
            },
            // Beyond what a JavaScript date can hold: kept as unknown.
            timed(entry(6, Some(0), "far.bin", "file", 4, true), 9_000_000_000_000),
            timed(entry(7, Some(0), "empty", "directory", 0, true), 70),
        ];
        let store = Catalog::new(fixture(&entries, false), "generation-a".into());
        let root_view = view(&store, 0);
        assert_eq!(root_view["node"]["modified"], 900);
        let modified = modified_by_name(&root_view);
        assert_eq!(modified["old"], 900);
        assert_eq!(modified["new.txt"], 500);
        assert_eq!(modified["unknown.bin"], Value::Null);
        assert_eq!(modified["far.bin"], Value::Null);
        assert_eq!(modified["empty"], 70);
        assert_eq!(modified_by_name(&view(&store, 1))["a.txt"], 10);

        // Removing the newest file falls back to what is left, up the tree.
        let plan = store.prepare_delete("generation-a", 0, 3).unwrap();
        let mut store = Some(store);
        finish_delete(&mut store, &plan, success()).unwrap();
        let store = store.unwrap();
        let root_view = value(store.view_json("generation-a", 1, 0, None));
        assert_eq!(root_view["node"]["modified"], 500);
        assert_eq!(modified_by_name(&root_view)["old"], 50, "the folder's own time remains");

        // Removing something older changes nothing above it.
        let plan = store.prepare_delete("generation-a", 1, 2).unwrap();
        let mut store = Some(store);
        finish_delete(&mut store, &plan, success()).unwrap();
        let store = store.unwrap();
        let root_view = value(store.view_json("generation-a", 2, 0, None));
        assert_eq!(root_view["node"]["modified"], 500);
        assert_eq!(modified_by_name(&root_view)["old"], 50);
    }

    fn sdcard(entries: &mut [Value]) {
        entries[0]["name"] = "sdcard".into();
    }

    #[test]
    fn uploads_land_in_shared_storage_folders_outside_android() {
        let mut entries = vec![
            root(),
            entry(1, Some(0), "Download", "directory", 0, true),
            entry(2, Some(0), "Android", "directory", 0, true),
            entry(3, Some(2), "media", "directory", 0, true),
            entry(4, Some(1), "a.jpg", "file", 5, true),
        ];
        sdcard(&mut entries);
        let store = Catalog::new(rooted_fixture("/sdcard", &entries, false), "generation-a".into());
        assert_eq!(store.prepare_upload("generation-a", 0, 1).unwrap().folder, "/sdcard/Download");
        assert_eq!(store.prepare_upload("generation-a", 0, 0).unwrap().folder, "/sdcard");
        assert!(store.prepare_upload("generation-a", 0, 2).unwrap_err().contains("Android folder"));
        assert!(store.prepare_upload("generation-a", 0, 3).unwrap_err().contains("Android folder"));
        assert!(store.prepare_upload("generation-a", 0, 4).unwrap_err().contains("Choose a folder"));
        assert!(store.prepare_upload("generation-b", 0, 1).is_err());
        assert_eq!(view(&store, 1)["node"]["can_upload"], true);
        assert!(view(&store, 2)["node"].get("can_upload").is_none());
        assert!(view(&store, 4)["node"].get("can_upload").is_none());

        let root_scan = Catalog::new(rooted_fixture("/sdcard", &entries, true), "generation-a".into());
        assert!(root_scan.prepare_upload("generation-a", 0, 1).unwrap_err().contains("read-only"));
        let other = Catalog::new(fixture(&[root()], false), "generation-a".into());
        assert!(other.prepare_upload("generation-a", 0, 0).unwrap_err().contains("shared storage"));
    }

    #[test]
    fn duplicate_candidates_share_a_nonzero_size_and_a_known_time() {
        let mut entries = vec![
            timed(root(), 1),
            timed(entry(1, Some(0), "DCIM", "directory", 0, true), 1),
            timed(entry(2, Some(1), "a.jpg", "file", 500, true), 10),
            timed(entry(3, Some(0), "a copy.jpg", "file", 500, true), 20),
            timed(entry(4, Some(0), "unique.bin", "file", 501, true), 30),
            timed(entry(5, Some(0), "empty-1", "file", 0, true), 40),
            timed(entry(6, Some(0), "empty-2", "file", 0, true), 40),
            {
                let mut u = entry(7, Some(0), "no-time.jpg", "file", 500, true);
                u["mtime"] = Value::Null;
                u
            },
            timed(entry(8, Some(0), "big-1", "file", 9_000, true), 50),
            timed(entry(9, Some(1), "big-2", "file", 9_000, true), 60),
            timed(entry(10, Some(1), "big-3", "file", 9_000, true), 70),
        ];
        sdcard(&mut entries);
        let store = Catalog::new(rooted_fixture("/sdcard", &entries, false), "generation-a".into());
        let candidate = |id, size, mtime| DuplicateCandidate { id, size, mtime };
        let mut groups = store.duplicate_candidates("generation-a", 0).unwrap();
        for group in &mut groups {
            group.sort_by_key(|file| file.id);
        }
        assert_eq!(groups, vec![
            vec![candidate(8, 9_000, 50), candidate(9, 9_000, 60), candidate(10, 9_000, 70)],
            vec![candidate(2, 500, 10), candidate(3, 500, 20)],
        ]);
        assert_eq!(store.live_path("generation-a", 2).unwrap(), "/sdcard/DCIM/a.jpg");
        assert!(store.live_path("generation-b", 2).is_err());

        // Files below a deleted folder are no longer candidates.
        let plan = store.prepare_delete("generation-a", 0, 1).unwrap();
        let mut store = Some(store);
        finish_delete(&mut store, &plan, success()).unwrap();
        let store = store.unwrap();
        assert!(store.duplicate_candidates("generation-a", 0).is_err(), "an old revision is refused");
        assert_eq!(store.duplicate_candidates("generation-a", 1).unwrap(), Vec::<Vec<DuplicateCandidate>>::new());
        assert!(store.live_path("generation-a", 2).is_err());

        // Only normal-mode scans of shared storage are checked.
        let other = Catalog::new(fixture(&[root()], false), "generation-a".into());
        assert!(other.duplicate_candidates("generation-a", 0).unwrap_err().contains("shared storage"));
        let root_scan = Catalog::new(rooted_fixture("/sdcard", &entries[..1], true), "generation-a".into());
        assert!(root_scan.duplicate_candidates("generation-a", 0).unwrap_err().contains("normal-mode"));
    }

    #[test]
    fn duplicate_pages_rank_groups_by_space_and_drop_deleted_copies() {
        let mut entries = vec![timed(root(), 1)];
        // Group A: three 100-byte copies (200 reclaimable). Group B: two
        // 1,000-byte copies (1,000 reclaimable). Then many small groups.
        for (id, name, size, mtime) in [(1, "a3", 100, 30), (2, "a1", 100, 10), (3, "a2", 100, 20), (4, "b-new", 1_000, 90), (5, "b-old", 1_000, 5)] {
            entries.push(timed(entry(id, Some(0), name, "file", size, true), mtime));
        }
        for group in 0..30 {
            for copy in 0..2 {
                let id = 6 + group * 2 + copy;
                entries.push(timed(entry(id, Some(0), &format!("s{group:02}-{copy}"), "file", 10 + group as u64, true), 1));
            }
        }
        sdcard(&mut entries);
        let mut store = Catalog::new(rooted_fixture("/sdcard", &entries, false), "generation-a".into());
        let before = value(store.duplicates_json("generation-a", 0, 0));
        assert_eq!((before["checked"].clone(), before["groups"].as_array().unwrap().len()), (Value::Bool(false), 0));
        let mut groups = vec![vec![1, 2, 3], vec![4, 5]];
        groups.extend((0..30).map(|group| vec![6 + group * 2, 7 + group * 2]));
        store.store_duplicates("generation-a", DuplicateSet { groups, changed: 2, unavailable: 1 }).unwrap();
        assert!(store.store_duplicates("generation-b", DuplicateSet::default()).is_err());

        let page = value(store.duplicates_json("generation-a", 0, 0));
        assert_eq!(page["checked"], true);
        assert_eq!((page["group_count"].clone(), page["copy_count"].clone()), (json!(32), json!(65)));
        assert_eq!(page["reclaimable"], 1_000 + 200 + (10..40).sum::<u64>());
        assert_eq!((page["changed"].clone(), page["unavailable"].clone()), (json!(2), json!(1)));
        assert_eq!(page["has_more"], true);
        let groups = page["groups"].as_array().unwrap();
        assert_eq!(groups.len(), MAX_DUPLICATE_GROUPS);
        let names = |group: &Value| group["files"].as_array().unwrap().iter()
            .map(|file| file["node"]["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        // Largest reclaimable space first; within a group, oldest first.
        assert_eq!(names(&groups[0]), ["b-old", "b-new"]);
        assert_eq!((groups[0]["copies"].clone(), groups[0]["reclaimable"].clone()), (json!(2), json!(1_000)));
        assert_eq!(names(&groups[1]), ["a1", "a2", "a3"]);
        assert_eq!(groups[1]["files"][0]["path"], "/sdcard/a1");
        assert_eq!(names(&groups[2]), ["s29-0", "s29-1"]);
        let rest = value(store.duplicates_json("generation-a", 0, MAX_DUPLICATE_GROUPS as u32));
        assert_eq!((rest["has_more"].clone(), rest["groups"].as_array().unwrap().len()), (json!(false), 32 - MAX_DUPLICATE_GROUPS));

        // Deleting copies shrinks a group; one copy left is no duplicate.
        for (revision, id) in [(0, 5), (1, 3)] {
            let plan = store.prepare_delete("generation-a", revision, id).unwrap();
            let mut slot = Some(store);
            finish_delete(&mut slot, &plan, success()).unwrap();
            store = slot.unwrap();
        }
        let page = value(store.duplicates_json("generation-a", 2, 0));
        assert_eq!(page["group_count"], 31);
        let groups = page["groups"].as_array().unwrap();
        assert_eq!(names(&groups[0]), ["a1", "a3"]);
        assert!(groups.iter().all(|group| !names(group).contains(&"b-new".to_string())));
    }

    #[test]
    fn duplicate_defaults_prefer_copies_outside_cleanup_candidates() {
        let mut entries = vec![
            timed(root(), 1),
            timed(entry(1, Some(0), "DCIM", "directory", 0, true), 1),
            timed(entry(2, Some(1), "photo.jpg", "file", 500, true), 200),
            timed(entry(3, Some(0), "WhatsApp", "directory", 0, true), 1),
            timed(entry(4, Some(3), "Media", "directory", 0, true), 1),
            timed(entry(5, Some(4), "WhatsApp Images", "directory", 0, true), 1),
            timed(entry(6, Some(5), "Sent", "directory", 0, true), 1),
            timed(entry(7, Some(6), "sub", "directory", 0, true), 1),
            // Older copy nested inside WhatsApp Sent.
            timed(entry(8, Some(7), "shared.jpg", "file", 500, true), 50),
            // Two copies that are both cleanup candidates.
            timed(entry(9, Some(0), "Pictures", "directory", 0, true), 1),
            timed(entry(10, Some(9), ".trashed-1900000000-a.jpg", "file", 300, true), 10),
            timed(entry(11, Some(6), "sent-only.jpg", "file", 300, true), 20),
        ];
        sdcard(&mut entries);
        let mut store = Catalog::new(rooted_fixture("/sdcard", &entries, false), "generation-a".into());
        store.store_duplicates("generation-a", DuplicateSet {
            groups: vec![vec![8, 2], vec![10, 11]],
            changed: 0,
            unavailable: 0,
        }).unwrap();
        let page = value(store.duplicates_json("generation-a", 0, 0));
        let groups = page["groups"].as_array().unwrap();
        // Group 0 (500 bytes): newer DCIM copy beats older WhatsApp Sent copy.
        assert_eq!(groups[0]["all_cleanup"], false);
        assert_eq!(groups[0]["files"][0]["path"], "/sdcard/DCIM/photo.jpg");
        assert_eq!(groups[0]["files"][1]["path"], "/sdcard/WhatsApp/Media/WhatsApp Images/Sent/sub/shared.jpg");
        // Group 1 (300 bytes): every copy is in Safe to clear.
        assert_eq!(groups[1]["all_cleanup"], true);
        assert_eq!(groups[1]["files"][0]["path"], "/sdcard/Pictures/.trashed-1900000000-a.jpg");
    }

    fn names(view: &Value) -> Vec<String> {
        view["children"].as_array().unwrap().iter().map(|child| child["name"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn the_file_view_sorts_by_size_name_or_date_and_filters_by_age() {
        const DAY: i64 = 86_400;
        let now = 1_000 * DAY;
        let entries = vec![
            timed(root(), now),
            timed(entry(1, Some(0), "beta.txt", "file", 50, true), now - 10 * DAY),
            timed(entry(2, Some(0), "Alpha.txt", "file", 10, true), now - 400 * DAY),
            timed(entry(3, Some(0), "camera", "directory", 0, true), now - 900 * DAY),
            timed(entry(4, Some(3), "recent.jpg", "file", 30, true), now - DAY),
            timed(entry(5, Some(3), "ancient.jpg", "file", 5, true), now - 800 * DAY),
            timed(entry(6, Some(0), "delta.bin", "file", 20, true), now - 400 * DAY),
            {
                let mut u = entry(7, Some(0), "mystery", "file", 1, true);
                u["mtime"] = Value::Null;
                u
            },
        ];
        let mut store = Catalog::new(fixture(&entries, false), "generation-a".into());
        store.scanned_at = now;
        let page = |sort, older_than_days| {
            value(store.view_json_with("generation-a", 0, 0, None, ViewOptions { sort, older_than_days }))
        };
        assert_eq!(names(&page(ViewSort::Size, None)), ["beta.txt", "camera", "delta.bin", "Alpha.txt", "mystery"]);
        assert_eq!(names(&page(ViewSort::Name, None)), ["Alpha.txt", "beta.txt", "camera", "delta.bin", "mystery"]);
        // Newest first by the newest time inside; equal times fall back to
        // size; unknown times come last.
        assert_eq!(names(&page(ViewSort::Date, None)), ["camera", "beta.txt", "delta.bin", "Alpha.txt", "mystery"]);

        // A folder with anything recent inside is not old, whatever its own
        // time; entries with no known time never match an age filter.
        let old = page(ViewSort::Date, Some(365));
        assert_eq!(names(&old), ["delta.bin", "Alpha.txt"]);
        assert_eq!(old["matching"], 2);
        assert_eq!(old["node"]["child_count"], 5);
        assert_eq!(names(&page(ViewSort::Size, Some(5))), ["beta.txt", "delta.bin", "Alpha.txt"]);
        assert_eq!(names(&page(ViewSort::Name, Some(5000))), Vec::<String>::new());
        assert_eq!(page(ViewSort::Size, None)["matching"], 5);
        // The chart keeps showing the largest children whatever the order.
        assert_eq!(page(ViewSort::Name, Some(365))["chart"][0]["name"], "beta.txt");
        for days in [0, MAX_AGE_FILTER_DAYS + 1] {
            let options = ViewOptions { sort: ViewSort::Size, older_than_days: Some(days) };
            assert!(store.view_json_with("generation-a", 0, 0, None, options).is_err());
        }
        let options: ViewOptions = serde_json::from_value(json!({"sort":"date"})).unwrap();
        assert_eq!(options.sort, ViewSort::Date);
        assert!(serde_json::from_value::<ViewOptions>(json!({"sort":"color"})).is_err());
        assert!(serde_json::from_value::<ViewOptions>(json!({"sort":"size","extra":1})).is_err());
    }

    #[test]
    fn sorted_and_filtered_pages_reach_every_match_in_both_directions() {
        let count = PAGE_SIZE * 2 + 17;
        let mut entries = vec![timed(root(), 10_000)];
        for id in 1..=count {
            // Repeating times and sizes exercise the tie-breakers.
            entries.push(timed(
                entry(id, Some(0), &format!("Item-{:04}", (id * 37) % count), "file", (id % 5) as u64, true),
                (id % 9) as i64 * 100,
            ));
        }
        let mut store = Catalog::new(fixture(&entries, false), "generation-a".into());
        store.scanned_at = 400 + 3 * 86_400;
        for options in [
            ViewOptions { sort: ViewSort::Name, older_than_days: None },
            ViewOptions { sort: ViewSort::Date, older_than_days: None },
            ViewOptions { sort: ViewSort::Date, older_than_days: Some(3) },
            ViewOptions { sort: ViewSort::Size, older_than_days: Some(3) },
        ] {
            let mut forward = Vec::new();
            let mut cursor = None;
            let last = loop {
                let page = value(store.view_json_with("generation-a", 0, 0, cursor, options));
                forward.extend(page["children"].as_array().unwrap().iter().map(|child| child["id"].as_u64().unwrap()));
                if page["next_cursor"].is_null() {
                    break page;
                }
                cursor = Some(serde_json::from_value(page["next_cursor"].clone()).unwrap());
            };
            let expected = last["matching"].as_u64().unwrap() as usize;
            assert_eq!(forward.len(), expected, "{options:?}");
            assert_eq!(forward.iter().collect::<std::collections::BTreeSet<_>>().len(), expected);
            let mut backward = Vec::new();
            let mut page = last;
            loop {
                let ids: Vec<u64> = page["children"].as_array().unwrap().iter().map(|child| child["id"].as_u64().unwrap()).collect();
                backward.splice(0..0, ids);
                if page["previous_cursor"].is_null() {
                    break;
                }
                let cursor = serde_json::from_value(page["previous_cursor"].clone()).unwrap();
                page = value(store.view_json_with("generation-a", 0, 0, Some(cursor), options));
            }
            assert_eq!(backward, forward, "{options:?}");
            let nodes = &store.response.nodes;
            for pair in forward.windows(2) {
                let (a, b) = (&nodes[pair[0] as usize], &nodes[pair[1] as usize]);
                match options.sort {
                    ViewSort::Name => assert!(a.name.to_lowercase() <= b.name.to_lowercase()),
                    ViewSort::Date => assert!(a.newest >= b.newest),
                    ViewSort::Size => assert!(a.size >= b.size),
                }
            }
            if let Some(days) = options.older_than_days {
                let cutoff = store.scanned_at - i64::from(days) * 86_400;
                assert!(forward.iter().all(|&id| nodes[id as usize].newest <= cutoff));
                assert!(expected < count, "the filter removed nothing");
            }
        }
        // A cursor for an entry the filter hides is refused, not reinterpreted.
        let hidden = (1..=count as u32).find(|&id| store.response.nodes[id as usize].newest > 400).unwrap();
        let options = ViewOptions { sort: ViewSort::Size, older_than_days: Some(3) };
        let cursor = Cursor { direction: Direction::Next, node_id: hidden };
        assert!(store.view_json_with("generation-a", 0, 0, Some(cursor), options).is_err());
    }
}
