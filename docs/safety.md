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
