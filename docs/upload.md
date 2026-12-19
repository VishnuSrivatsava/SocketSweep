# Uploading files to the phone

Tracked in [#204](https://github.com/VishnuSrivatsava/SocketSweep/issues/204)
(files) and [#292](https://github.com/VishnuSrivatsava/SocketSweep/issues/292)
(folders, drag and drop).

Three ways copy from the computer into a folder on the phone:

- **Upload** on a folder row: pick one or more files in the file picker.
- **Upload folder** on a folder row: pick one or more folders. Each is copied
  whole, with everything inside it.
- **Drag** files and folders from Finder or Explorer onto a folder row. The row
  lights up while it would take them; a drop anywhere else in the list says
  why nothing was uploaded.

Each phone copy keeps the computer file's modification date, so galleries
sort photos where they belong. The new files show up in the app after a
rescan.

The page never chooses what is uploaded. The picker runs in Rust, and a drop
is held in Rust too: the page only names the folder row it landed on, and a
drop can be claimed once, within 30 seconds.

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

## Folders

- A picked folder is created on the phone as a **new** folder. When the name is
  taken, the app tries `Name (2)`, `Name (3)`… like files. An existing folder
  is never reused, so a folder upload only ever writes into folders it created
  itself. The phone's `MKDIR` refuses any name that exists.
- Inside, subfolders and files keep their names and layout, empty folders
  included. Two names that differ only in case get a number, since shared
  storage ignores case.
- **Links are never followed** inside a picked folder: links and special files
  are skipped, and the result says how many. `.DS_Store`, `Thumbs.db` and
  `desktop.ini` are left behind silently.
- At most 1,000 files and 1,000 folders, 32 levels deep. Every file and folder
  is measured before anything is sent, so a name the phone cannot take, a file
  over 64 GB or a tree that is too big stops the upload before it starts.
- A file that changed size after it was measured stops the run, and nothing of
  it is saved.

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
  stay, and the message says how many files and folders that was. Folders the
  run created stay too, possibly empty.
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

Protocol version 6 adds two commands. The first uploads one file:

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

The second creates one new folder, for folder uploads. `PING` advertises it
as `"upload_folders":true`. The desktop app rejects a batch containing folders
before any transfer if the daemon omits this capability or reports false.
File-only uploads remain available.

```text
MKDIR <absolute-path-under-scan-root>
→ {"status":"ok"}               a new, empty folder was created
```

Its parent is reached the same way as `PUT`'s, and the name must be free: an
existing file, folder or link is refused with `exists`.

## Compared with the forks

Two forks added upload before this, and #204 lists them. Both were read
before this design was kept:

| | matu6968/SocketSweep | ApolloorZ/SocketSweepAtlas | SocketSweep |
| --- | --- | --- | --- |
| Transport | Daemon `PUT` | `adb push` | Authenticated daemon `PUT` |
| Existing file | Overwritten (`ofstream` with `trunc`) | `test -e` in a shell, then push: a name that appears in between is overwritten, and a failed check counts as free | Refused by a no-replace rename |
| Folder check | Text prefix `/sdcard`, so `/sdcard/../…` passes and links are followed | Text prefix `/sdcard`, the same | Folders opened one by one from the scan root, links never followed |
| Partial file | Under the real name, removed on error | Under the real name, `rm -f` on error | Hidden staging file, named only when complete |

Taken from them: keeping the file's date and uploading whole folders
(matu6968), and dragging files onto the window (Atlas). Unlike matu6968's
folder upload, an existing phone folder is never merged into, and links in
the computer folder are not followed.

## Drag positions

Tauri labels every drag position as physical pixels, but the webviews differ:
WebView2 (Windows) sends physical pixels from the page's corner, WebKitGTK
(Linux) sends page pixels, and WKWebView (macOS) sends points from the top of
the window, title bar included. Rust converts what it can and sends the page
a `socketsweep://drag` event without any paths. On macOS it adds the window's
height, and the page takes off the difference to its own height (the title
bar). The page then finds the row under the point, looking past toasts above
it, and ignores drops while a dialog is open.

## Tests

- `tests/test_daemon.py` runs the real daemon on disposable files: exact bytes,
  the kept date, no replacing a file, link or folder, refusing paths outside the scan and
  swapped folders, bad sizes, read-only sessions, and a connection closed
  mid-upload leaving nothing.
- `src-tauri/src/upload.rs` tests numbering of taken names, the phone's
  refusals, a phone that hangs up, Cancel and refused names against a fake
  daemon, plus folder trees: a numbered top folder, empty folders, skipped
  links, depth and size limits, and a file that changes mid-run.
  `scan_store.rs` tests which folders accept uploads, and `lib.rs` that a drop
  is claimed once and drag points are converted per platform.
- `tests/scan_ui_fixture.js` checks the Upload folder button, the drop
  highlight, a missed drop, a macOS-style point, and that the folder name
  keeps room while all four row buttons show.
- On a Galaxy S24 Ultra (Android shared storage over FUSE), a probe confirmed
  that the shell user can create the hidden staging file in `Download`, `DCIM`,
  `Pictures` and the top level, and that `RENAME_NOREPLACE` publishes a fresh
  name and refuses an existing one. Through the app, a 3 MB file arrived with a
  matching SHA-256, uploading it again saved `name (2).jpg` and left the first
  untouched, cancelling a 1.5 GB upload at 293 MB left no file behind, and a
file dated 14 July 2017 kept that date on the phone. For #292, **Upload
folder** on `Download`, which already held a `SS Trip` folder, created
`SS Trip (2)` with its subfolder, an empty folder and a 3 MB file (matching
SHA-256, 2017 date kept), skipped the link and `.DS_Store`, and left the
existing folder untouched. Dragging a folder and a file from Finder onto
`Download` uploaded both. A drop on `Android` was refused with a reason.
