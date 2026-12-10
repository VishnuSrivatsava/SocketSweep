<div align="center">
  <img src="assets/socket_sweep_logo.png" alt="SocketSweep Logo" width="200" />
  <h1>SocketSweep</h1>
  <p><strong>See what's eating your Android storage in seconds, not minutes.</strong></p>
  
  <img src="https://img.shields.io/badge/License-GPL_3.0-blue.svg" alt="License: GPL 3.0" />
  <img src="https://img.shields.io/badge/Tauri-v2-FFC131.svg?logo=tauri&logoColor=white" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/React-19-61DAFB.svg?logo=react&logoColor=black" alt="React 19" />
  <img src="https://img.shields.io/badge/C%2B%2B-17-00599C.svg?logo=c%2B%2B&logoColor=white" alt="C++17" />
  <img src="https://img.shields.io/badge/Rust-1.94+-000000.svg?logo=rust&logoColor=white" alt="Rust" />
  <br />
  <a href="https://github.com/sponsors/VishnuSrivatsava"><img src="https://img.shields.io/badge/♥_Sponsor-EA4AAA?style=for-the-badge&logo=github-sponsors&logoColor=white" alt="Sponsor" /></a>
</div>

<br />

<div align="center">
  <a href="https://youtu.be/ttsc6Xf6Xb4">
    <img src="https://img.youtube.com/vi/ttsc6Xf6Xb4/maxresdefault.jpg" alt="SocketSweep Demo Video" width="70%" />
  </a>
  <br />
  <a href="https://youtu.be/ttsc6Xf6Xb4"><img src="https://img.shields.io/badge/Watch_the_demo_%26_architecture_breakdown-FF0000?style=for-the-badge&logo=youtube&logoColor=white" alt="Watch the demo and architecture breakdown on YouTube" /></a>
</div>

---

## 😤 The Problem

Ever plugged your Android phone into your PC to figure out what's eating all your storage?

Here's what happens with the standard USB connection (MTP):

- You open the phone in File Explorer / Finder
- Click on a folder with lots of files
- **"Calculating size..."** — hangs for 4+ minutes
- Eventually shows sizes, but navigating is painfully slow
- Trying to find large files? Good luck scrolling through hundreds of folders one by one

This is because **MTP (Media Transfer Protocol)** — the protocol your OS uses to talk to Android over USB — was designed in 2008 for MP3 players. It transfers file metadata one item at a time, with no caching, no parallel requests, and no way to do a fast recursive scan. It was never built for phones with 100GB+ of photos, videos, and apps.

**SocketSweep bypasses MTP entirely.**

---

## ⚡ How Fast?

In the `/sdcard` scan shown below on a **Samsung Galaxy S24 Ultra**, SocketSweep scanned **93,239 files (51 GB) in 7.7 seconds** with its default four workers. A later run on the same phone took 7.99 s for 93,194 files ([recorded scan timings](https://github.com/VishnuSrivatsava/SocketSweep/issues/2#issuecomment-6640521775)). Both figures are the phone-side scan time the app shows; scan time varies with storage contents, device load, and cache state.

Traversal scales with worker count: on a **Samsung Galaxy S24 Ultra**, a 30,000-file synthetic tree measured **4.51 s → 2.95 s** going from one to two daemon workers. Four (the app default) and eight workers were no faster, at 3.61 s and 3.52 s, within run-to-run variance on that tree. [Worker-scaling record](https://github.com/VishnuSrivatsava/SocketSweep/issues/46#issuecomment-6695374231) — reproduce it yourself with the [scan worker benchmark](docs/scan-benchmark.md).

Measure ADB and MTP file copy throughput separately using the [transfer benchmark](docs/file-transfer.md).

---

## 📸 What It Looks Like

<div align="center">
  <img src="assets/ui.png" alt="SocketSweep device setup" width="45%" />
  <img src="assets/tree.png" alt="SocketSweep storage analysis" width="45%" />
  <br />
  <p><em>Left: Device setup | Right: Interactive Treemap — click any block to drill down</em></p>
</div>

---

## 🚀 How to Use

### 1. Download
**[Download the latest SocketSweep release](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest)** · Your phone needs **Android 12 or newer**.

| Platform | Download |
|----------|----------|
| 🪟 **Windows** (x64 & ARM64) | [Installer (.exe)](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest) · [Enterprise (.msi)](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest) |
| 🍎 **macOS 13.3 or later** (Apple Silicon & Intel) | [Disk Image (.dmg)](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest) |
| 🐧 **Linux** | [AppImage](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest) · [.deb](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest) |

> **AppImage updates:** AppImages include update information and a matching `.zsync` release asset for delta updates with [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate). Updates follow the latest published stable release. An AppImage from v1.1.1 or earlier needs one manual download of the current release first.

> **Arch Linux (x86_64):** Use the **Linux AppImage** linked above. Make the downloaded AppImage executable, then open it ([AppImage instructions](https://docs.appimage.org/introduction/quickstart.html)). The `.deb` download is for Debian/Ubuntu; `pacman` requires an Arch package.

> **Windows updates:** Quit SocketSweep before upgrading and use the same installer format (`.exe` or `.msi`) as your existing installation.

> **macOS note:** Drag SocketSweep to **Applications** and open it. If Gatekeeper says the ad-hoc-signed app is damaged, verify your official DMG against `SHA256SUMS` before running this command, then reopen SocketSweep:
> ```bash
> xattr -cr /Applications/SocketSweep.app
> ```
>
> If macOS asks for Local Network access, that permission is for ADB's wireless device discovery. Choose **Don’t Allow** if you connect over USB.

### 2. Enable USB Debugging on your phone
SocketSweep requires **Android 12 (API 31) or newer**.

In **Settings → About phone**, tap **Build number** seven times to unlock Developer options. On Samsung Galaxy phones, **Build number** is under **About phone → Software information**. Open **Developer options** and turn on **USB debugging**. If USB debugging is greyed out on a Galaxy, check [Samsung Auto Blocker](#samsung-auto-blocker).

### 3. Plug in and scan
1. Unlock your phone and connect it with a USB cable that supports data.
2. Open SocketSweep. If your phone asks **Allow USB debugging?**, approve the prompt for your computer.
3. Choose your phone under **Android device**. Click **Refresh** after approving the prompt or if the device is missing.
4. Click **Connect Device** to start the scan automatically. Use **Rescan** to scan again.
5. Click on any block in the treemap to drill down. Found something huge you don't need? Delete it right from the app.

That's it. No apps to install on your phone, no Wi-Fi setup, no root required.

**File types** shows file counts and bytes by category from the completed scan.
See [classification rules and coverage](docs/file-types.md).

**Search** finds entry names across the completed scan
with bounded, fully paginated results. See [matching rules and bounds](docs/search.md).

**Duplicates** finds files with identical contents. The phone compares them in
place, so nothing is copied to the computer; you pick the copy to keep and
review the rest before deleting. See [how files are compared](docs/duplicates.md).

**Archive selected** in Search copies files to a folder on the computer and
deletes each from the phone only after its copy is checked against the phone.
See [what is checked and what stays](docs/archive.md).

**Upload** on a folder in the file tree copies files from the computer into
that folder on the phone. A file on the phone is never replaced: a clashing
name gets a number, and Cancel leaves nothing behind. See
[where files may land and the limits](docs/upload.md).

**Safe to clear** lists WhatsApp sent media, Telegram downloads, gallery
thumbnails, Android trash and old installers in Download, each with its size
and why it is usually safe to remove. Anything you pick goes through the same
reviewed delete. See [the exact rules](docs/cleanup.md).

The Package folders view groups scanned app-related folders by package ID.
See [coverage and recognized paths](docs/package-folders.md) for its limits.

Verified scans without access errors are recorded locally when history storage
is available. The results header compares compatible scans of the same device,
folder and access mode; failed or cancelled scans never become baselines. See
[successful-scan history](docs/scan-history.md) for the storage location,
durability and comparison rules.

Choose the device in setup before connecting when multiple
devices are ready. Refresh after plugging in or authorizing a phone. A selected
device that disappears stays selected and blocks connection; another phone is
never substituted automatically. See [device selection](docs/device-selection.md)
for behavior and manual checks.

To scan several phones, open the **Setup** tab after connecting one, choose the
next phone and connect it. Each phone gets its own tab with its own results,
and switching tabs keeps each one's view, folder and scroll position. A phone
that fails or is disconnected closes only its own tab.

### Optional: scan with root access

On an already-rooted device, enable **Scan with root access (read-only)** before
connecting. Choose **App and user data (`/data`)** to include private app files,
**Internal data and system (`/`)** for a broader internal scan, or **Shared storage
(`/sdcard`)**. Rescan keeps the current scan location.

SocketSweep uses an already-root ADB shell when available; otherwise it requests
access through `su`. Approve shell access in your phone's root manager when
prompted. On supported debug builds, you can run `adb root` yourself before
connecting. SocketSweep does not restart ADB or root your device, and refuses a
root session unless the daemon confirms UID 0 and read-only mode.

Root scans disable deletion in the UI, bridge, and daemon. A daemon running as
root is always read-only, even if the root option was left off. Disconnect and
use an ordinary non-root ADB shell to restore the normal shared-storage workflow.

The internal `/` scan excludes `/proc`, `/sys`, `/dev`, `/mnt`, `/storage`,
`/data_mirror`, and `/apex` to avoid virtual files and duplicate views of storage.
It includes internal shared media through `/data/media`; removable storage is
outside this scan's scope. Virtual filesystems are skipped elsewhere too, and
files or directories with the same device/inode identity are counted once per
root scan. Symlinks are not followed below the scan root. Totals use logical file
sizes, rather than allocated blocks, so they need not match `du` or Android's
storage screen exactly. Access errors and excluded entries are shown in results.

---

## 🧠 How It Works (The Short Version)

Instead of going through MTP, SocketSweep does something completely different:

1. **Pushes a tiny C++ program** (under 1 MB) to your phone via ADB
2. **That program scans the filesystem directly** on the phone using native POSIX calls — this is why it's so fast (no MTP bottleneck)
3. **Streams the results back** to your PC over a TCP socket through the USB cable
4. **Renders an interactive treemap** in a React frontend so you can visually see what's taking space

The architecture was inspired by [scrcpy](https://github.com/Genymobile/scrcpy) — the "push a native binary via ADB, communicate over a local socket" pattern.

Each connection authenticates with a fresh 256-bit session secret before the
daemon accepts a command. The secret reaches the phone through a shell-owned
startup file with mode `0600`; the daemon reads and removes that file before
listening. The app and daemon must use the same protocol version.

---

## 🏗 Architecture (For Developers)

SocketSweep has three layers:

```mermaid
flowchart TB
    subgraph Host["Host Desktop"]
        UI["React + SVG<br>Interactive Dashboard"]
        Bridge["Rust / Tauri Backend<br>Command Orchestrator"]
        
        UI <--> Bridge
    end

    subgraph Transport["ADB Protocol"]
        Tunnel["Targeted ADB Port Forwarding<br>Allocated loopback ports"]
    end

    subgraph Device["Android Device"]
        Daemon["C++17 Daemon<br>Headless Socket Server"]
        Storage[("POSIX Filesystem<br>/sdcard")]
        
        Daemon <--> Storage
    end

    Bridge <--> Tunnel
    Tunnel <--> Daemon
```

### Interaction Lifecycle

```mermaid
sequenceDiagram
    participant U as React UI
    participant R as Rust (Tauri)
    participant A as ADB Shell
    participant D as C++ Daemon (Android)
    
    %% Connect Phase
    U->>R: invoke("list_devices")
    R->>A: adb devices -l
    R-->>U: Serials, models and states
    U->>R: invoke("init_daemon", { serial, rootMode })
    R->>D: PING this serial's existing session, if any (live: refuse; dead: release)
    R->>A: Revalidate the chosen serial with adb devices -l
    R->>A: -s serial: private directory, binary and startup secret
    R->>A: -s serial: shell -T launch, allocate device port
    R->>A: -s serial: forward --no-rebind tcp:0 tcp:device-port
    R->>D: AUTH session secret (on every connection)
    R->>D: PING with a bounded deadline
    D-->>R: Protocol, UID and read-only handshake
    R-->>U: Connected to selected serial
    
    %% Scan Phase
    U->>R: invoke("run_scan", { serial, path, scanId, onProgress })
    R->>D: TCP Send: `SCAN_STREAM /sdcard\n`
    Note over D: Bounded POSIX Traversal
    loop During traversal
        D-->>R: Length-prefixed entry batches
        R-->>U: Partial counts and recent entries
    end
    D-->>R: Completion totals, then EOF
    R-->>U: Validated scan summary and bounded directory pages
    
    %% Delete Phase
    U->>R: invoke("delete_item", { generation, revision, nodeId })
    Note over R: Resolve the allowed path from the current host scan
    R->>D: TCP Send: `DELETE /sdcard/... \n`
    Note over D: Descriptor-relative traversal and unlinkat<br/>Child symlinks are never followed
    D-->>R: {"status":"ok"}
    R-->>U: Update summary/revision and refresh affected pages
```

---

## 🔧 Development Setup (Building from Source)

### Prerequisites
1. **Node.js** (`^20.19.0`, `^22.13.0`, or `>=24`, including frontend lint tooling)
2. **Rust** (v1.94+ with Cargo; native file locking for scan history)
3. **Android NDK** (v26d or newer)
4. **Android SDK / ADB** installed and added to your system `$PATH`.
5. **Python 3** for building the daemon.

### 1. Compile the C++ Daemon
Cross-compile the daemon for `aarch64-linux-android`:
```bash
# Optional: uncomment and replace to override a configured or auto-detected NDK
# export NDK="/path/to/your/android-ndk-r26d"

# Build the daemon
bash engine/build.sh
```
On Windows, run `python engine/build_daemon.py` from the repository root.
The script prefers `NDK`, then `ANDROID_NDK_LATEST_HOME`, then `ANDROID_NDK_HOME`.
If none is set, it searches configured and default Android SDK directories. An invalid
configured path fails explicitly rather than selecting a different toolchain.

*This generates the stripped `daemon` binary in the `engine/` directory and
copies it into `src-tauri/bin/daemon`, which Tauri bundles. Rebuild after changing
the daemon so local development uses the current protocol (v5).*

The default build creates all four Android ABIs and copies them into the Tauri
resources. Use `--abi arm64-v8a`, `--abi armeabi-v7a`, `--abi x86`, or
`--abi x86_64` to rebuild one target. The app chooses the first supported ABI
advertised by the selected device. All binaries target Android API 31
(Android 12) or newer. ARMv7 support therefore covers 32-bit Android 12+
systems; Android versions below 12 remain unsupported.
Startup checks the selected device's API level before requesting root access
or uploading the daemon and reports this minimum directly on older versions.

Ordinary storage scans use a bounded pool of four workers. For daemon-level
comparisons, append `--threads N` (1–8) after `PORT TOKEN_FILE`; one worker
provides a serial reference. The pending directory queue holds at most 64 jobs
and does not keep directory descriptors open. Root and `--read-only` scans
remain serial, retaining their exclusions and scan-wide inode deduplication.
The authenticated protocol and deletion checks apply to every worker setting.

For a controlled phone experiment across 1, 2, 4 and 8 workers, see
[the verified scan benchmark](docs/scan-benchmark.md). It checks matching trees
and reports scan/stream medians without changing the app's default.

The app uses scan stream v2 (advertised alongside protocol v6): bounded JSON
frames arrive during traversal, with partial counts/recent entries and a cancel
button. Successful results require verified totals, a terminal completion frame
and EOF. Rebuild the daemon before running this version locally; older
binaries without the streaming capability are refused. See
[the stream contract](docs/scan-stream.md) for bounds, completion rules,
cancellation and timing semantics. Results use the
[host-owned scan store](docs/scan-store.md) with bounded queries for the frontend.

Current startup also requires the rebuilt daemon for
[owned session files, allocated ports, and lifetime cleanup](docs/daemon-sessions.md).


### 2. Prepare ADB and install frontend dependencies

A fresh checkout requires the host Platform-Tools files before building or
running Tauri. On Linux and macOS, copy the executable `adb` from your installed Android SDK's
`platform-tools` directory to `src-tauri/bin/adb`. On Windows, copy
`adb.exe`, `AdbWinApi.dll`, and `AdbWinUsbApi.dll` from the same
`platform-tools` installation to `src-tauri/bin/`. Tauri picks up the
Windows resource list automatically.

From the repository root:

```bash
npm ci
```

### 3. Run the App
```bash
npm run tauri:dev
```
*Ensure your Android device is plugged in via USB and **USB Debugging** is enabled.*

This runs as "SocketSweep Dev" (`com.mathcuber.socketsweep.dev`), separate from an
installed SocketSweep: it has its own scan history and can run alongside it.
`npm run tauri:test-app` builds the same identity as a standalone debug `.app`.
Any debug build keeps its scan history apart from installed releases.

Tagged builds use the `vX.Y.Z` Git tag as the release version. CI applies
that version to the frontend package and Tauri configuration before packaging.

### 4. Run regression tests

```bash
# macOS/Linux: compiles the host daemon and uses disposable local files
python3 -m unittest discover -s tests -v

# Frontend helper tests; no app or connected device required
npm test

# Frontend, browser fixtures, Node helpers, and Vite/ESLint configuration
npm run lint

# Build the frontend first when testing from a clean checkout
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
```

Lint uses the recommended ESLint/TypeScript rules and React's hook-order and
effect-dependency rules. Warnings fail the gate. It does not reformat files;
keep mechanical formatting separate from behavior changes. Frontend helper
tests and lint run on every desktop CI platform; the Linux job also checks the
built UI with mocked IPC at normal size, 1024×768, and 2× scale.
EditorConfig supplies UTF-8/LF files with a final newline and the existing
two-space frontend/config and four-space Rust/C++/Python indentation defaults.

For the optional, manually run ADB/MTP copy experiment, see
[the file-transfer baseline and export plan](docs/file-transfer.md). Regression
tests use offline fixtures and mocked ADB calls; they do not contact a phone.

CI also preserves [matching daemon crash symbols](docs/daemon-symbols.md)
separately from the stripped binary bundled with the app.

The line-based protocol preserves spaces in filenames. Paths containing a
newline, carriage return, or null byte are rejected before sending, so they
cannot cause a different file to be deleted. Scan responses containing invalid
UTF-8 filenames are also rejected rather than replacing filename bytes.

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

---

## 🛠 Troubleshooting

### "0 Files" or Missing Folders
Android storage permissions can limit what the ADB shell can read. SocketSweep attempts to grant shared-storage access during connection:
```bash
adb shell appops set com.android.shell MANAGE_EXTERNAL_STORAGE allow
```
If scanning still shows nothing, check if your OEM requires extra toggles (e.g., Xiaomi needs "USB Debugging (Security settings)" enabled).

### Samsung Auto Blocker
If **USB debugging** is greyed out on a Samsung Galaxy, check **Settings → Security and privacy → Auto Blocker**. Samsung enables Auto Blocker by default on Galaxy devices released with One UI 6.1.1. The feature can block the USB commands SocketSweep needs. If you choose to turn it off for a scan, re-enable it afterward. [Samsung’s Auto Blocker guide](https://www.samsung.com/us/support/answer/ANS10003636/)

### AppImage Fails to Launch on Arch Linux (Wayland)
If the AppImage crashes or fails to start on Arch Linux under a Wayland session, launch it with the Wayland client library preloaded:
```bash
LD_PRELOAD=/usr/lib/libwayland-client.so ./SocketSweep.AppImage
```
See [this issue](https://github.com/gitbutlerapp/gitbutler/issues/5282#issuecomment-3598600651) for more context.

### Daemon Fails to Start
If you get `Permission denied`, make sure the daemon is being pushed to `/data/local/tmp/`. Modern Android blocks execution from `/sdcard/`. SocketSweep handles this automatically.

### Device Not Listed or Won't Connect
The device picker reports each state directly — match it here:

| Picker state | Cause and fix |
| --- | --- |
| `unauthorized` | Approve the "Allow USB debugging?" prompt on the phone (check "Always allow" to skip it next time), then refresh. |
| `offline` | Reconnect the cable or try another USB port, then refresh. |
| `no permissions` (Linux) | Install your distro's ADB udev rules (e.g., `android-sdk-udev-rules`), replug, and refresh. |
| Phone missing entirely | Check that the cable supports data and USB debugging is enabled. See the platform checks below. |

Additional checks:

- **Xiaomi / MIUI**: enable "USB debugging (security settings)" in addition to regular USB debugging — without it, devices may connect but scans come back empty (see "0 Files" above).
- **Samsung**: Check [Auto Blocker](#samsung-auto-blocker) if USB debugging is unavailable.
- **Windows hosts**: install the Google USB driver or your OEM's ADB driver in Device Manager if the phone never enumerates.

---

## 💖 Support This Project

If SocketSweep saved you from the nightmare of MTP, consider supporting its development:

<div align="center">
  <a href="https://github.com/sponsors/VishnuSrivatsava"><img src="https://img.shields.io/badge/♥_Sponsor_on_GitHub-EA4AAA?style=for-the-badge&logo=github-sponsors&logoColor=white" alt="Sponsor on GitHub" /></a>
  &nbsp;&nbsp;
  <a href="https://paypal.me/mathcuber"><img src="https://img.shields.io/badge/PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white" alt="PayPal" /></a>
</div>

---

## 📄 License

SocketSweep is released under the **GNU General Public License v3.0**. See the [LICENSE](LICENSE) file for more details.

---

## 👋 Author

Built by **Vishnu Srivatsava**. Inspired by the architecture of [scrcpy](https://github.com/Genymobile/scrcpy). Currently looking for Backend / Systems Engineering roles. Feel free to reach out on [LinkedIn](https://www.linkedin.com/in/vishnusrivatsava/) or via [email](mailto:vishnusrivatsava@gmail.com).
