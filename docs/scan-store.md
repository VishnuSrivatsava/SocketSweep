# Host-owned scan store

A successful stream transfers verified records to Rust. `run_scan` returns
statistics, the root summary, and a fresh public generation rather than a
nested tree. Generations use independent random IDs; the daemon's secret
session token never crosses IPC.

Results keep scan statistics compact and show the map beside the scrollable file
list at desktop widths. Narrower windows use a short map above the list.
Diagnostics start collapsed; open **Diagnostics** to inspect the retained log.

`get_scan_view` accepts a generation, revision, node ID and optional cursor.
It returns the current node, exact path, breadcrumbs, up to 128 children, and
previous/next cursors. Directory indexes sort by size descending, name, then
stable ID. Default-order cursor seeks binary-search a sorted `Vec<u32>` child index instead of walking earlier pages; custom sorted or age-filtered views build that folder's list per request and locate the cursor linearly.
All entries remain reachable; there is no silent 500-entry cutoff.

An optional `options` object changes the list, not the chart: `sort` is `size`
(the stored order), `name` (case-insensitive, then exact name and ID) or `date`
(newest first by the newest time inside, unknown times last), and
`older_than_days` (1–36,500) keeps only entries with nothing modified in that
many days before the scan was indexed. Measuring from the scan, not the current
clock, keeps a snapshot's pages stable. A folder counts by the newest time
inside it, so a folder with one recent file is not old; entries with no known
time never match. Other orders are built per page request from that folder's
live children (O(n log n) for n children), and a cursor naming an entry the
filter hides is refused. Each page reports `matching`, the filtered child count.
Every node summary carries `modified`: a file's time, or the newest inside a
folder, or null. The chosen sort and age filter are saved in `localStorage`
(`socketsweep.fileView.v1`) and validated on load; anything unexpected falls back
to size order with no filter.

The SVG chart contains the largest 64 positive children plus an exact **Other**
remainder. Other has no node ID and cannot zoom or delete.

Expanded trees with more than 1,024 rows use TanStack Virtual to mount viewport
rows plus ten rows of overscan on each side. Directory queries live separately
from rendered rows, so scrolling preserves requests, pages and error/retry state.
The active entry and focused controls stay mounted, including deletion-dialog
triggers. Small trees render directly. Paging remains complete in both modes.

Arrow keys move between logical entries and expand/collapse folders. Home/End
reach the first/last entry; Tab reaches the active entry's actions. Keyboard
jumps scroll the target into view. Existing snapshot checks and read-only
deletion restrictions apply before rendering and before any mutation.
Keyboard paging restores focus to the same direction, or the other available
direction at the first/last page. Failed page queries focus Retry; retries
without paging controls return focus to the directory row. Restoration waits
for the matching rendered request and is cancelled when focus moves elsewhere,
the folder collapses, or the view/snapshot changes.

## Snapshot and deletion invariants

- Starting a scan, reconnecting or stopping invalidates the current store
  before fallible I/O. Completion publishes only after verified counts,
  terminal EOF, bounded metadata serialization and the cancellation gate.
- Every query, detail request, cursor and delete requires the current generation
  and revision. IDs never renumber within a generation. Deleted nodes and their
  descendants become unavailable; revision changes invalidate older cursors.
- Before showing deletion confirmation, the UI validates node details against
  the requested snapshot and ID, including node shape, exact root-relative path,
  UTF-8 limits and deletion eligibility flags. Invalid details show an error
  without opening the dialog or issuing a delete. The largest-files query shares
  the same node/path validation. Rust remains the final deletion authority.
- `delete_item` accepts IDs, never a frontend path. Rust reconstructs the exact
  accepted UTF-8 path, refuses the root/read-only entries and line-protocol
  delimiters/oversized commands, then uses the existing authenticated command
  and descriptor-anchored C++ deletion boundary.
- Successful deletion adjusts subtree counts/sizes along the ancestor chain,
  updates directory indexes and advances the revision. JavaScript receives a
  new summary and reloads visible pages; it does not clone a full tree.
- Transport errors, malformed results and partial deletion failures quarantine
  the snapshot. The UI discards results and returns to setup after stopping the
  session. An obsolete result cannot clear a newer generation. Disconnect
  reports a phone-side shutdown only after its authenticated acknowledgement;
  unreachable or invalid replies clear local state without claiming it stopped.
- Each phone has its own catalog, keyed by ADB serial. Every query, delete and
  export names the serial along with the generation and revision, and a serial
  with no current scan is refused ("No scan for this device. Connect it and
  rescan."). Scan summaries and node details include their serial, and the UI
  compares all three, so an ID from one phone's scan never acts on another's.
  Rescanning, stopping or a failed delete on one phone discards only that
  phone's catalog and comparison.
- Connection/scan/delete operations take the phone's own operation lock, so one
  phone's scan never blocks another phone. These locks are created on demand
  and never removed. Stopping a phone cancels its in-flight scan before taking
  the lock. Queries take only the store lock, with no network I/O while holding
  it. Queries see a complete revision or fail as stale. Late UI responses
  cannot replace newer requests, and old confirmations cannot survive a rescan.

Names that are not valid UTF-8 are kept with each such byte marked, shown as
`\xHH`, and flagged `escaped_path` so no file operation can use them (see
[scan stream](scan-stream.md)). Other names retain their bytes;
full paths are reconstructed transiently, not stored on every UI row. Deleted
subtree records remain allocated until the next scan/disconnect; tombstones
preserve ID safety.

The decoder keeps its 2,000,000-entry, depth-64 and 16-KiB-path bounds and a
256-MiB ingestion estimate. The estimate charges each record's retained node,
child-index and name bytes; it does not charge reconstructed paths. Each
directory's children are a sorted list of 4-byte IDs ordered by size, name and
ID. Per-directory ordered sets allocated a tree node of several hundred bytes
even for one child, so folder-heavy scans hit the earlier 128-MiB limit at about
220,000 folders (#218). Each query/summary/deletion response has a 1-MiB serialized
limit; small daemon command replies have a 128-KiB read limit. These are data
budgets, not a total-process RSS guarantee. `sort_ms` includes host aggregation,
sorting and index construction; daemon timing fields retain their meanings.

## Validation

```sh
npm test
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --lib --tests -- -D warnings
python3 -m unittest discover -s tests -v
python3 tests/check_scan_ui.py
python3 tests/benchmark_scan_store.py
```

The last two commands support macOS/Linux. The UI harness uses installed
Chrome/Chromium (an executable may be passed as its first argument), the actual
built frontend, and mocked IPC. It checks forward/backward paging, nested
paging, delayed zoom, the Other tile, stale confirmation after rescan, ID-only
deletion, revision refresh, partial-error recovery and read-only controls. It
never launches Tauri or contacts ADB. Linux CI runs it after the desktop build;
all three desktop targets run Rust and Node tests.

The expanded-tree fixture represents 16,513 logical entries (128 folders with
128 files each). Before windowing it mounted all 16,513 rows; afterward it
mounted 25 rows at the default display setting. One local expansion measured
104 ms versus about 1.3 s in the baseline. These are mocked Chromium UI timings,
not device scan benchmarks or native-WebView guarantees. Checks cover scrolling
focus, keyboard jumps, collapse and exact confirmation-trigger restoration,
and run at all three CI display settings. TanStack adds approximately 39 KB
of production JavaScript (12 KB compressed) in this build.

The UI harness logs its selected browser/version. Missing-report failures include
the expected fixture, browser exit status, elapsed time, first/latest HTTP
requests and a bounded browser-log tail. An exited browser fails promptly;
the existing 40-second report deadline and fixture assertions remain in force.

Rust fixtures compare ordering, paths, parents and totals against the previous
recursive representation, including repeated file/directory deletions,
placeholders, a 64-level path, stale references and concurrent reads. Host daemon
fixtures verify non-UTF-8 bytes on filesystems that support them; unsupported
filesystems skip that case. The decoder also rejects invalid encoding directly.

Native WebView behavior and connected-device interaction remain manual checks.
To try the rebuilt host with the existing daemon:

```sh
npm run tauri dev
```

Check expansion, both page directions in a large directory, zoom/breadcrumbs,
rescan/cancel, reconnect and read-only mode. If testing deletion, create a
throwaway file/directory first and confirm its exact path and updated totals.
The Android engine has not changed and does not need rebuilding for this PR.

## Large-scan benchmark

Run this offline on macOS or Linux with the app's Rust dependencies already
cached:

```sh
python3 tests/benchmark_scan_store.py --capacity
```

The benchmark runs three release-mode samples per fixture in fresh processes.
It measures the decoder, catalog construction, and summary and directory
queries. Successful runs verify totals, the first file page, and chart bytes.
The output includes peak RSS for the Rust process. It excludes Tauri and the
WebView, and budget-exhausted runs stop before catalog construction.

The fixtures include wide folders of 360,000, 460,000, 480,000 and 1,900,000
files and nested cases with 300,000 or 360,000 files below four or sixteen
32-byte directory names. Three fixtures use one file per directory (210,000,
230,000 and 950,000 folders) to exercise catalogs with many small child
indexes. A 2,000,000-file fixture must stop with the indexing-limit error. The default invocation compares the
current store with the historical full-tree implementation.

## Host fixture measurements

### Folder-heavy capacity (#218)

On 2026-12-06, Darwin arm64, `--capacity` mode, median peak Rust-process RSS of
three runs. Before is `main` at `fe672b9`; after replaces per-directory ordered
sets with sorted ID lists and charges retained bytes against 256 MiB.

| Fixture | Before | After |
| --- | ---: | ---: |
| 360,000 files, one folder | 69.1 MiB | 46.5 MiB |
| 460,000 files, one folder | 86.3 MiB | 58.7 MiB |
| 480,000 files, one folder | Limit reached | 61.1 MiB |
| 210,000 folders, one file each | 144.6 MiB | 56.2 MiB |
| 230,000 folders, one file each | Limit reached | 61.3 MiB |
| 1,900,000 files, one folder | Limit reached | 236.6 MiB |
| 950,000 folders, one file each | Limit reached | 247.5 MiB |
| 2,000,000 files, one folder | Limit reached | Limit reached after 1,924,537 files |

The 1,900,000-file run decoded in 0.91 s and built its index in 0.23 s; root
and folder queries took about 0.1 ms. These exclude Tauri and the WebView,
which receive bounded pages rather than the tree.

### Full-tree baseline comparison

On 2026-10-14, Darwin arm64, Rust 1.95.0 and Node 26.7.0, three release-harness
runs used identical stream-v1 bytes: 86,666 synthetic files in 32 directories
plus their root. Sizes are generated values; these are not phone measurements.
Baseline: `9326b4221adb410c3cbf8562e2777471a4c30083`.

| Metric (median of three runs) | Full-tree baseline | Host store |
| --- | ---: | ---: |
| IPC payload | 8,660,446 bytes | 27,606 bytes |
| Host decode/build/serialize/file-write time | 58.80 ms | 32.36 ms |
| Peak host RSS | 19,169,280 bytes | 17,317,888 bytes |
| Node parse time | 27.21 ms | 0.17 ms |
| Node full-tree clone time | 26.75 ms | No full-tree clone |
| Node heap growth at measurement | 35,155,320 bytes | 248,272 bytes |
| Peak Node RSS | 135,216 KiB | 49,184 KiB |

The store payload includes the summary, root page and one 128-entry directory
page. The baseline sends the whole tree. Node retains the baseline plus its
copy to represent the old deletion path; the new model retains metadata/pages.
RSS includes each runtime, and heap growth is a sampled value, not a GC-adjusted
retained-size or peak-heap claim. These measurements exclude Tauri string
encoding, WebView/React rendering, ADB and daemon traversal. Visiting every
page creates additional bounded requests; the table measures initial browsing.
The benchmark verifies totals, sample directory ordering and exact chart sums.
It does not establish a change in Android scan speed or compare C++ with Rust.

The ownership/query idea is inspired by
[Shanmukh's fork](https://github.com/ksaishanmukh/SocketSweep/tree/d677b530e00dec75c305fc56318720aa8c161692),
particularly `e7a7383`, `b0087a9` and `b03ae60`. The C++ daemon, authenticated
transport and existing secure deletion boundary remain in place.
