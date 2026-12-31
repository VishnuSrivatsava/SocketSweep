# Duplicate files

Tracked in [#271](https://github.com/VishnuSrivatsava/SocketSweep/issues/271).

Choose **Duplicates** in the results, then **Find duplicates**. The phone
compares file contents where they are: no file is copied to the computer.
Checks run only on normal-mode scans of shared storage (`/sdcard` and
`/storage/...`); root and read-only scans offer no deletion, so they offer no
check either.

## How files are compared

1. **Sizes, on the computer.** Only live, counted files with a nonzero size
   and a known modification time are candidates. Files whose size no other
   file shares are dropped without touching the phone.
2. **Samples, on the phone.** Each candidate's first and last 64 KiB are
   hashed with SHA-256. A file of at most 128 KiB is hashed whole in this
   step and needs nothing more.
3. **Whole files, on the phone.** Only files whose samples still match
   another file are read in full and hashed again.

Files with equal full hashes form a set. Hard links to the same inode
(same device and inode number) count as one file: deleting a link frees
nothing, so a set needs two distinct inodes.

## Changed and unreadable files

The daemon checks each file's type, size and modification time against the
scan before hashing and again after. A file that differs either time is
reported as changed and never contributes a hash; one that cannot be opened
(removed, permission denied, a component became a link) is reported as
unavailable. Both are counted in the results and left out of every set. Rescan
to include them.

## Choosing what to delete

Sets are ranked by the space their extra copies use. Within a set, copies
outside **Safe to clear** locations come first; otherwise the oldest copy comes
first (then shorter paths, then stable IDs) and is the one kept by default. Pick
another with its **Keep** button. If every copy in a set matches a **Safe to
clear** rule, SocketSweep warns and requires an explicit **Keep** choice before
that set can be selected. Tick the sets to clean up, then **Delete extra copies**: the
chosen copies go through the same reviewed delete as everything else
(one dialog listing every path, at most 1,000 items, deleted by scan ID).
Deleted copies leave their sets at once; a set left with one copy disappears.
The results stay attached to the scan until the next scan or check.

Pages hold 25 sets. A set lists at most 200 copies; delete those to see the
rest.

## Progress and cancelling

Progress shows the step, files done and bytes read on the phone. **Cancel**
closes the connection; the daemon notices between reads and stops hashing
even inside a large file. While a check runs, the scan cannot be changed:
deletes, rescans and exports wait.

## Protocol

Protocol version 5 adds one command:

```
HASH <edges|full> <size> <mtime> <hex path> [<size> <mtime> <hex path> ...]
```

At most 256 files per command, within the 16 KiB command limit; the app splits
larger checks into batches and treats a single path too long to send as
unavailable. Paths are hex-encoded and opened as `READ` opens them: one
component at a time beneath the pinned scan root, never following links. The
reply is a header (`{"status":"ok","uid":…,"read_only":…,"count":N}`), then
per file any number of `{"progress":B}` lines and exactly one
`{"hash":"<64 hex>","complete":C,"dev":D,"ino":I}` or
`{"error":"changed"|"unavailable"}`, then `{"status":"done"}` and EOF.
Read-only sessions refuse `HASH`. The app rejects any reply that names the
wrong session, count or file, reports progress past a file's size, or ends
early.
