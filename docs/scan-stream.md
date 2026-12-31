# Scan stream v2

Version 2 adds each entry's modification time (`mtime`); everything else is
unchanged from version 1. The file keeps its v1 name so existing links work.

`PING` reports authenticated protocol version 6 and advertises
`scan_stream_version: 2`. The desktop bridge requires both. Each connection
still begins with `AUTH <64-hex-character session secret>\n`. The new command
is `SCAN_STREAM <absolute root>\n`; legacy `SCAN` remains available for
reference tests and diagnostics. Keep the client's write side open until the
response finishes: half-close, disconnect, and extra command bytes abort the
stream. Commands cannot contain CR, LF, or NUL, and retain the 16 KiB limit.

Command input is read in bounded 4 KiB chunks. The daemon peeks before consuming
through one newline, leaving surplus bytes in the socket for the next AUTH/command
read or the stream's extra-byte check. The command line has one absolute
30-second deadline; short reads and interrupted syscalls do not reset it.

The daemon runs one command at a time, but it reads `AUTH` lines without
blocking. Up to 16 connections can wait to authenticate at once, the oldest
dropped first, and each has 5 seconds to send its line. A connection that never
authenticates, or sends its line slowly, cannot delay one that authenticates.
The secret is compared in constant time.

On Android, the daemon first checks who opened the connection. It looks up the
peer socket's owner in `/proc/net/tcp` and closes the connection at once unless
it belongs to `adbd`: UID 2000 (shell), or 0 on rooted and userdebug builds. So
another app on the phone cannot take the 16 waiting slots. If the table can't be
read, every connection is accepted, as before.

## Framing and records

Each frame is a four-byte unsigned big-endian byte length followed by UTF-8
JSON. Length must be between 1 and 131,072 bytes. The envelope has exactly
`type` and `data`; the daemon writes `type` first so the receiver can decode the
selected payload directly. A batch contains 1–128 entries.

```json
{"type":"started","data":{"stream_version":2,"root":"/sdcard","read_only":false}}
{"type":"entries","data":{"entries":[{"id":0,"parent":null,"name":"sdcard","kind":"directory","size":0,"mtime":1733700000,"counted":true}]}}
{"type":"entries","data":{"entries":[{"id":1,"parent":0,"name":"photo.jpg","kind":"file","size":7,"mtime":1733712345,"counted":true}]}}
```

IDs are contiguous from zero in stream order. A parent must already exist and
be a counted directory. ID zero is the sole root, with the name derived from
the `started` root (`/` names itself). Names remain exact UTF-8 bytes; child
names cannot be empty, `.`, `..`, contain slash/NUL, or exceed 255 bytes.

Names are raw filesystem bytes, so a name may not be UTF-8. Android refuses
such names in shared storage, but ext4 accepts them elsewhere, for example under
`/data` in a root scan. JSON syntax is ASCII, so these bytes can only appear
inside strings. The host reads a frame that is not UTF-8 by decoding each such
byte as its own marker, then:

- shows the name with each such byte as `\xHH` (for example `bad\xFFname`);
- checks the 255-byte limit, and the path's length and depth, against the
  bytes on the phone;
- still counts the entry's bytes, files and folders in every total;
- marks the entry and everything below it with `escaped_path`. Their shown path
  is not the path on the phone, so they are never deleted, saved, archived or
  hashed for duplicates, and the UI offers none of those actions.

A `started` or `done` frame that is not UTF-8 is still refused. An `error`
message is shown with the same escapes.

Kinds are `file`, `directory`, and `other`. File sizes are logical bytes.
Directory and other record sizes are zero: the host derives directory sums.
`counted` distinguishes regular files/directories from zero-byte placeholders
and root-mode deduplicated entries. Uncounted entries cannot have children or
nonzero sizes. A zero-byte regular file still counts as a file. Excluded root
mount aliases are omitted, and the terminal `skipped` counter reports them.

`mtime` is the entry's modification time in whole seconds since the Unix
epoch, taken from the `fstatat` (or root-mode `lstat`) the scan already makes,
so it costs no extra system call. It is omitted when that stat failed. The host
treats an omitted time, or one beyond what a JavaScript date can show
(±8.64 × 10¹² seconds), as unknown rather than rejecting the scan. Each folder
also gets the newest time of anything beneath it, which the file view shows,
sorts by and filters on; deleting an entry recomputes it for the folders above.

Successful completion is exactly one `done` frame, followed by socket EOF:

```json
{"type":"done","data":{"total_files":1,"total_dirs":1,"total_size":7,"errors":0,"skipped":0,"scan_time_ms":1,"scan_threads":4,"serialize_ms":0,"send_ms":0,"bytes_sent":123}}
```

`bytes_sent` above is illustrative. Its real value must equal the received
bytes of all preceding frames, including length prefixes; the completion
frame itself is excluded. The host checks file/directory/byte totals against
records and subtree sums, rejects duplicate filenames within a directory,
and checks negotiated read-only mode and worker count. Root/read-only scans
retain one worker, mount exclusions and scan-wide inode deduplication.

An error may appear before or during a scan:

```json
{"type":"error","data":{"message":"Scan root changed during scan; scan again"}}
```

Missing/truncated headers or payloads, malformed JSON, unknown fields/types,
invalid ordering, mismatched counts, and any data after completion are errors.
Error counts and exclusions remain visible even for a successfully completed
scan with unreadable areas. Partial/cancelled scans are never successful
baselines. The bridge clears its deletion root before each attempt and only
publishes its scan store after valid completion/EOF and bounded metadata serialization.
The daemon pins its pending root separately and promotes it only after an
unchanged-root check and successful completion write. Existing descriptor-
anchored deletion and root read-only checks remain in force.

## Unreadable directory diagnostics

A daemon that advertises `scan_directory_errors: true` in `PING` accepts
`SCAN_DETAIL <absolute root>`. It follows the same stream rules as
`SCAN_STREAM` and adds one field to the `done` payload:

```json
{"unreadable_directories":{"ids":[42,51],"omitted":0}}
```

The daemon records directory-open, iteration, depth-limit, and entry-stat
failures (deduplicated per directory ID; `skipped` duplicate names remain
separate from `errors`). The sample holds at most eight distinct directory IDs.
Additional failures increment `omitted`, which is zero until the sample is
full. The order in which parallel workers encounter failures can change which
directories appear. A directory that could only be read in part may contain some
scanned entries. Empty folders, exclusions, and duplicate inodes do not produce
unreadable-directory diagnostics. Existing error and exclusion counters and scan
totals keep their meanings.

A daemon that advertises `checked_delete_v1: true` in `PING` also accepts
`SCAN_CHECKED <absolute root>`. It sets `"identity":true` in `started` and
emits optional `dev`, `ino`, and `mtime_nsec` fields per entry alongside
`unreadable_directories` in `done`. `SCAN_STREAM` and `SCAN_DETAIL` never emit
those extended fields so older clients keep their strict schemas.

The host validates the IDs against counted directories in the completed tree,
checks the sample and omitted count against the aggregate error count, and
reconstructs paths from the verified root and entry names. The results screen
displays those paths as text and keeps the details attached to the completed
scan until a rescan. Older clients and daemons can continue using
`SCAN_STREAM`, which retains its original payload.

## Bounds and cancellation

Normal scanning retains immediate directory jobs rather than completed file
subtrees. The queue holds at most 64 jobs with no descriptors; worker count is
1–8. Inline fallback closes enumeration descriptors first. Shared directory
staging has a conservative 64 MiB budget; exceeding it fails the scan instead
of publishing partial success. Root-mode inode deduplication still requires a
scan-wide set. Output batches flush on count/size limits, after 50 ms of scan
activity, and immediately for the root and first discovered entry.

Socket writes have an absolute 30-second deadline per complete frame, and
host reads an absolute 120-second deadline per complete frame, including its
header. Disconnect/write failure stops further traversal between filesystem
operations. A filesystem operation already blocked in the kernel is not
interruptible by this socket cancellation mechanism.

The host accepts at most 2,000,000 records, depth 64, and path length 16 KiB.
A catalog estimate is capped at 256 MiB. Each record is charged the bytes the
host retains for it: its node record, its slot and child-list header in the
catalog's child index, a name allocation header, and its name length. That is
148 bytes plus the name on 64-bit hosts (including the 24 bytes added for
checked-delete identity and safety flags). Complete paths are assembled on
demand and never stored, so path length is not charged. With typical names,
around 1.8M entries fit before the 256 MiB estimate is reached. Both limits
report the file and folder counts indexed so far.
Each UI query is capped at 1 MiB. Integer values and
computed totals must fit JavaScript's exact integer range. These are data
budgets, not promises that total process RSS equals those limits.

Progress uses scan IDs, at most five recent names, and a 100 ms update interval
plus first/final updates. Only one message may await acknowledgement from the
webview; subsequent updates coalesce. Late progress/ack/cancel operations
cannot affect a different scan ID. Cancellation bypasses the serialized
operation lock and closes the active socket. The UI discards failed rescan
results and returns to setup, avoiding actions based on an obsolete tree.

The host retains compact verified records and directory indexes in a
[generation-scoped scan store](scan-store.md). The frontend receives metadata,
128-entry directory pages, and a bounded chart instead of the whole tree.
Deletion updates host totals and advances the revision; JavaScript does not
clone or edit a full tree. Scanning still shows partial counts/recent entries,
not a browsable incomplete dashboard. Virtualized rows and the separate SVG
chart work remain #30/#31.

## Timing and attribution

For streamed scans, `scan_time_ms`/`traverse_ms` measure daemon traversal with
interleaved encoding/writes. `serialize_ms` and `send_ms` are cumulative daemon
encoding/write times; `sort_ms` measures host aggregation/sorting and directory index construction. These overlap
and must not be added or compared directly with the old exclusive phase split.
Final host response serialization and frontend rendering are not included.

Directory streaming and compact host construction are inspired by
[Shanmukh's reviewed fork](https://github.com/ksaishanmukh/SocketSweep/tree/d677b530e00dec75c305fc56318720aa8c161692),
particularly `e21a430`, `ec0679f` and `e7a7383`. This implementation keeps the
current C++ engine, authenticated session, anchored reads/deletion and root
safeguards rather than adopting the fork's daemon/transport wholesale.


## Canonical root metadata for scan history

After a verified stream reaches EOF, the host may send authenticated
`SCAN_ROOT_INFO` on a fresh connection to the same owned daemon. A successful
reply is small-command JSON, not a scan frame:

```json
{"status":"ok","version":1,"scan_root":"/sdcard","canonical_root":"/storage/emulated/0","read_only":false}
```

The paths above are illustrative. The daemon resolves only its pinned scan
root and verifies the resolved path and original path against that root's
device/inode identity. A missing or changed root returns an error. Resolving
metadata does not grant deletion authority or replace deletion paths.

The host checks the exact stream root, access mode, metadata version and
canonical path before using it for history. Metadata failure does not invalidate
a completed scan, but it cannot create or select a history baseline. Older
daemons return Unknown command: scans continue, history remains unavailable
until the daemon is rebuilt. The command was added without changing the
protocol version (then v3, stream v1); older clients do not need to request it.
