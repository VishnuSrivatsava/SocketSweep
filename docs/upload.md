# Uploading files to the phone

Tracked in [#204](https://github.com/VishnuSrivatsava/SocketSweep/issues/204).

**Upload** on a folder row in the file tree copies files from the computer
into that folder on the phone. Pick one or more files (up to 1,000) in the
computer's file picker. Each phone copy keeps the computer file's
modification date, so galleries sort photos where they belong. The new files
show up in the app after a rescan.

## Where files may land

- Only folders from a **normal-mode scan of shared storage** (`/sdcard`,
  `/storage/emulated/N`). Root (read-only) sessions never upload, and the
  phone refuses `PUT` in them too.
- Never inside the top-level **`Android`** folder, which holds app data
  (`Android/data`, `Android/obb`, `Android/media`). Such folders get no Upload
  button, and the app refuses them if asked.
- Only into a folder that is still the scanned folder. The phone reaches it the
  way export reads a file: one name at a time from the scan root it holds open,
  never following a symlink and never crossing onto another filesystem. A
  folder replaced by a link after the scan is refused.
- The daemon runs as the `shell` user, so Android's own permissions apply as
  well. It never uses root or changes permissions to make an upload work.

## Never replacing a file

A file already on the phone is never opened for writing, replaced or truncated:

1. Before any bytes move, the phone refuses a name that already exists, whether
   it is a file, folder or link.
2. The bytes go into a new hidden file beside the target,
   `.socketsweep-upload-<random>.part`, created exclusively.
3. The finished file gets its name with a rename that **refuses an existing
   name** (`renameat2` with `RENAME_NOREPLACE`). A file that appears under that
   name during the upload is therefore never overwritten. A phone whose storage
   cannot do this refuses the upload instead of falling back to a replacing
   rename.

When a name is taken, the app tries `name (2).ext`, `name (3).ext`… up to
`name (99).ext`. Shared storage ignores case, so `Photo.JPG` counts as taken
by `photo.jpg`. Two picked files with the same name are numbered the same way.

## Size limits

- One file may be at most **64 GB**.
- An upload must leave at least **512 MB** free on the phone. The phone checks
  the space before it accepts any bytes.
- A file name may be at most 255 bytes. Names with `/`, control characters
  that the command line cannot carry, or the staging prefix are refused before
  anything is sent.

## Partial and failed uploads

- **Cancel** closes the connection. The phone then removes the hidden staging
  file, so nothing of that file is left. Files already uploaded in the same run
  stay, and the message says how many.
- An unplugged cable or a computer that stops sending for 30 seconds ends the
  upload the same way, and the phone removes the staging file.
- A file that gets shorter on the computer while it is being sent fails, and
  nothing is saved for it.
- The phone publishes a file only after every byte arrived and was synced to
  storage, and the app reports success only after the phone confirms it.
- If the daemon itself is killed mid-upload (for example by a force-quit of
  the phone's shell), a hidden `.socketsweep-upload-*.part` file can stay in
  that folder. It is never shown under a real name, and it can be deleted like
  any other file.

## Protocol

Protocol version 6 adds one command:

```text
PUT <size> <mtime> <absolute-path-under-scan-root>
→ {"status":"ready"}            the name is free and there is space
← exactly <size> bytes
→ {"status":"ok","size":N}      published under the requested name
```

`<mtime>` is the file's modification time in seconds since the epoch, set on
the staging file before it is synced and published, or `-` to keep the phone's
own time. A filesystem that refuses the date still gets the file.

Any refusal is `{"status":"error","code":…,"message":…}` instead, with these
codes: `exists`, `no_space`, `too_large`, `invalid_name`, `invalid_path`,
`folder_unavailable`, `no_scan_root`, `scan_root_changed`, `write_failed`,
`unsupported`, `upload_disabled` and `invalid_request`.

## Compared with the forks

Two forks added upload before this, and #204 lists them. Both were read
before this design was kept:

| | matu6968/SocketSweep | ApolloorZ/SocketSweepAtlas | SocketSweep |
| --- | --- | --- | --- |
| Transport | Daemon `PUT` | `adb push` | Authenticated daemon `PUT` |
| Existing file | Overwritten (`ofstream` with `trunc`) | `test -e` in a shell, then push: a name that appears in between is overwritten, and a failed check counts as free | Refused by a no-replace rename |
| Folder check | Text prefix `/sdcard`, so `/sdcard/../…` passes and links are followed | Text prefix `/sdcard`, the same | Folders opened one by one from the scan root, links never followed |
| Partial file | Under the real name, removed on error | Under the real name, `rm -f` on error | Hidden staging file, named only when complete |

Taken from them: keeping the file's date (matu6968). Not yet taken: uploading
whole folders (matu6968) and dragging files onto the window (Atlas).

## Tests

- `tests/test_daemon.py` runs the real daemon on disposable files: exact bytes,
  the kept date, no replacing a file, link or folder, refusing paths outside the scan and
  swapped folders, bad sizes, read-only sessions, and a connection closed
  mid-upload leaving nothing.
- `src-tauri/src/upload.rs` tests numbering of taken names, the phone's
  refusals, a phone that hangs up, Cancel and refused names against a fake
  daemon. `scan_store.rs` tests which folders accept uploads.
- On a Galaxy S24 Ultra (Android shared storage over FUSE), a probe confirmed
  that the shell user can create the hidden staging file in `Download`, `DCIM`,
  `Pictures` and the top level, and that `RENAME_NOREPLACE` publishes a fresh
  name and refuses an existing one. Through the app, a 3 MB file arrived with a
  matching SHA-256, uploading it again saved `name (2).jpg` and left the first
  untouched, cancelling a 1.5 GB upload at 293 MB left no file behind, and a
file dated 14 July 2017 kept that date on the phone.
