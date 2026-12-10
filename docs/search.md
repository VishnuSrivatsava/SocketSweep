# Search from a completed scan

Choose **Search** in the results to look for entry names anywhere in the
current scan. The query runs against the existing host catalog: it does not
rescan the phone, read file contents, or issue ADB commands. Switching from a
zoomed storage map searches the whole scan, not the visible directory.
Zoom into a folder in the storage map and choose **Search this folder** to
search its descendants. Switch between that folder and the entire scan without
retyping the query. Changing scope starts at the first page.

## Matching rules

- The query matches as a **substring of the entry's exact stored name**.
  ASCII letters compare case-insensitively (`PHOTO.JPG` matches `photo.jpg`);
  every other byte, including all non-ASCII UTF-8, compares exactly. Matching
  bytes must start on a UTF-8 character boundary, so a multi-byte character
  can never contribute a partial-byte match.
- Names are never trimmed, normalized, or locale-collated. A query with
  leading/trailing spaces only matches names that contain those spaces.
- Names that are valid UTF-8 are shown as they are. A name with other bytes
  shows each such byte as `\xHH`, and search matches that shown form (see
  [scan stream](scan-stream.md)). Full paths shown under each result are
  reconstructed by Rust from validated names, exactly as browsing shows them.
- An empty query is rejected. A query longer than 255 bytes is rejected:
  the stream decoder rejects entry names over 255 bytes, so nothing can match.

## What is searched

Every live entry of the current scan except the root: counted and uncounted
files, directories, and symlink/special placeholders — the same entries
browsing shows. Deleted subtrees are absent because their keys leave the
catalog's parent indexes. Directory results offer **Show folder** on the
directory itself; file results open the parent.

After inspecting a folder, choose **Back to search results** to return to the
same query, scope, page, and selection. If a deletion changes the scan, the
query and scope are retained, paging returns to the first page, and selection
is cleared.

## Pagination and scope

- Pages hold at most 100 results in the live index's deterministic
  depth-first order (children sorted by size descending, then name, then ID).
  Pages can be shorter to keep serialized responses within 1 MiB, including
  JSON escaping. Next advances by the returned row count; Previous returns
  to the actual preceding page offset.
  **Previous**/**Next** step whole pages, and `has_more` gates Next; every
  matching entry stays reachable, with no fixed result cutoff.
- Requests are scoped to the current scan generation and revision. Deleting
  anything advances the revision and automatically restarts pagination from
  the first page while retaining the query. A stale or malformed reply is
  rejected by the frontend parser and shown through the existing error/retry view.
- Deletion uses the existing node-ID confirmation flow with the same
  eligibility rules as browsing: disabled for read-only scans and for names
  containing line-protocol delimiters.

## Selecting files

Use the checkboxes beside counted files to select them. Press Space to toggle
a focused checkbox. **Select this page** and **Deselect this page** apply to
the files on the visible page. The selection count includes all pages of the
current search. Choose **Clear selection** to start over. A different query, folder
scope, or scan clears the selection. Deleting a file also clears it by
advancing the current scan revision.

**Delete selected** opens one review dialog. It lists every selected file
with its size, and the total space freed. Up to 1,000 files can be deleted
at once. On confirm, `delete_items` checks the whole selection before it
deletes anything: each item must be deletable on its own, listed once, and
not inside another selected folder. It then deletes the items one at a time,
in order, through the same anchored daemon `DELETE` as a single delete. The
first failure stops the run, and the scan is discarded as for any failed
delete, because the phone may have changed. The error says how many items
were deleted first.

**Save selected** saves up to 1,000 selected files into one folder chosen in
the native folder picker. The frontend sends node IDs only; `export_files`
prepares every file as a single export would, then saves them one at a time
through the same staged, verified, no-clobber flow (see
[file-transfer.md](file-transfer.md)). Each file keeps its phone name, made
portable: characters Windows forbids become `_`, and trailing dots and spaces
are dropped. A name that already exists in the folder, or was already used in
this save, gets a number, like `photo (2).jpg`; nothing is ever overwritten.
Progress counts bytes across all the files. The first failure, or Cancel,
stops the rest; files already saved stay, and the message says how many.
Saving never changes the scan, so the selection stays.

## Bounds and measurements

The response is bounded by the 1 MiB scan-query limit. The backend measures
each serialized row and reserves space for the response envelope and commas.
Traversal stops at the first match that exceeds the row or byte budget;
that match starts the next page. Each request walks from the root — O(N)
worst-case matching time and O(depth + page) auxiliary state — with no
persistent per-query index and no whole-tree copy.

`python3 tests/benchmark_search.py` measures an 86,666-file fixture
(32 directories) built from the production sources on the host — no app,
device, or ADB; warm cache; three runs. These baseline timings predate
byte-budget paging and early traversal termination:

| Query shape | Median response time |
| --- | ---: |
| First page of 894 scattered matches, ASCII-folded query | ~2.2 ms |
| First page of 85,772 common matches | ~0.5 ms |
| Worst-case deep skip (page 858 of 858) | ~1.3 ms |
| No match | ~1.3 ms |

Catalog ingestion of the same fixture took 34–51 ms, and the process peak
RSS including the full catalog was 17.7–19.9 MB. These are host pipeline
measurements, not Android/USB or Tauri IPC benchmarks; worst-case time grows
linearly with scan size and skip depth, so a 2,000,000-record scan should still serve
a deep page in tens of milliseconds, but that projection is not measured
here.
