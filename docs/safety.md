# Deletion safety

How SocketSweep makes sure a delete removes exactly what the scan showed, and
nothing else. Uploads follow the same confinement rules; see
[upload](upload.md).

The line-based protocol preserves spaces in filenames. Paths containing a
newline, carriage return, or null byte are rejected before sending, so they
cannot cause a different file to be deleted. A name that is not valid UTF-8 is shown with
the odd bytes written as `\xHH`; that entry and everything below it can't be
deleted, saved or hashed (see [scan stream](scan-stream.md)).

Deletion is anchored to the directory opened for the successful scan. Child
directories are opened one component at a time without following symlinks, and
removal uses those handles instead of resolving the original full path again.
Detected changes to roots or directory entries stop deletion. Parent symlinks
and traversal into another filesystem are rejected. `/sdcard` root aliases remain supported.
Recursive deletion has a depth limit of 64 directories.

Deleting a folder uses the same worker count as scanning (four by default).
Android's storage layer handles deletions in one folder one at a time, but
separate folders in parallel, so workers empty different subfolders at once.
Every entry still gets the same checks: the opened folder chain is re-verified
before each open and each removal. A waiting subfolder is opened only when a
worker takes it, so open descriptors stay near workers × depth. On a Galaxy S24
Ultra, deleting 10,000 files in 20 folders took 31 s, down from 60 s serially
(`rm -rf` on the phone took 48 s).

Deletion is not transactional: concurrent filesystem changes or permission
errors can stop it after some entries were removed. Rescan before retrying.
An operation already in progress uses the opened directory identities; renaming
a path cannot redirect it into a different directory through a new symlink.

## Checked deletion (`checked_delete_v1`)

With a daemon advertising `checked_delete_v1: true` (protocol 6, stream 2),
SocketSweep scans via `SCAN_CHECKED` and deletes exclusively via
`DELETE_CHECKED` — never falling back to legacy `DELETE`.

- **Identity matching (`#351`):** `SCAN_CHECKED` sends scan-time `dev`, `ino`,
  and nanosecond `mtime_nsec` (when available). Single-file deletion verifies
  the live target is a regular file with matching `dev`, `ino`, `size`, `mtime`,
  and `mtime_nsec` before unlinking (never recursing into a replacement folder).
- **Two-pass directory verification (`#352`):** Directory deletion streams the
  expected subtree in pre-order DFS from the desktop (zero retained manifest on
  Android) in two passes: a read-only preflight that checks every entry before
  any unlink, followed by a re-streamed serial post-order removal that re-checks
  every directory and file before removing it. Uploads invalidate the target
  folder and its ancestors until the next scan. Deleting a direct child marks
  only its immediate parent mutated so deleting that parent afterward does not
  fail on its own timestamp change while still verifying every remaining child.
- **Incomplete subtrees (`#364`):** Depth-limited and unreadable directories
  are reported in `unreadable_directories` (deduplicated) and propagate
  incompleteness to their ancestors. Directories with unreadable/omitted errors,
  `skipped` duplicate entries, `other`/uncounted entries, `escaped_path`
  descendants, or missing identity metadata cannot be recursively deleted until
  a complete scan succeeds.
- **Compatibility and limits:** `SCAN_STREAM` and `SCAN_DETAIL` never emit
  extended identity fields. Older daemons without `checked_delete_v1` remain
  browseable with deletion disabled. Frames stay within 128 KiB, with bounded
  per-directory (100,000 entries / 16 MiB), stack (32 MiB), and total
  (2,000,000 entries) limits and per-step 120-second idle timeouts.
