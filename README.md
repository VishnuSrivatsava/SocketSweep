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
    <img src="assets/tree.png" alt="SocketSweep storage map of a Galaxy S24 Ultra; opens the demo video" width="70%" />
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
  <img src="assets/ui.png" alt="SocketSweep setup with a Galaxy S24 Ultra ready to connect" width="45%" />
  <img src="assets/clear.png" alt="Safe to clear listing app caches and old files on a Galaxy S24 Ultra" width="45%" />
  <br />
  <p><em>Left: choosing the phone | Right: Safe to clear. The storage map is at the top of this page.</em></p>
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

### Features

- **Storage map and file list:** click a block or folder to drill in; delete, save to the computer, or upload into a folder from its row. See [upload](docs/upload.md) and [file transfer](docs/file-transfer.md).
- **Largest files:** the biggest files in the scan. See [largest files](docs/largest-files.md).
- **File types:** counts and bytes by category. See [classification rules](docs/file-types.md).
- **Search:** find names across the scan. See [matching rules](docs/search.md).
- **Package folders:** app folders grouped by package ID. See [recognized paths](docs/package-folders.md).
- **Safe to clear:** WhatsApp sent media, Telegram downloads, thumbnails, trash and old installers, each with why it is usually safe. See [the rules](docs/cleanup.md).
- **Duplicates:** files with identical contents, compared on the phone. See [how files are compared](docs/duplicates.md).
- **Archive:** copy files to the computer, then delete each from the phone once its copy is checked. See [what is checked](docs/archive.md).
- **Scan history:** compares each scan with the previous one of the same phone and folder. See [scan history](docs/scan-history.md).
- **Several phones:** each connected phone gets its own tab; a phone is never swapped for another. See [device selection](docs/device-selection.md).
- **Root scans (optional):** read-only scans of `/data` or `/` on a rooted phone. See [root scans](docs/root-scans.md).

---

## 🧠 How It Works (The Short Version)

Instead of going through MTP, SocketSweep does something completely different:

1. **Pushes a tiny C++ program** (under 1 MB) to your phone via ADB
2. **That program scans the filesystem directly** on the phone using native POSIX calls — this is why it's so fast (no MTP bottleneck)
3. **Streams the results back** to your PC over a TCP socket through the USB cable
4. **Renders an interactive treemap** in a React frontend so you can visually see what's taking space

The architecture was inspired by [scrcpy](https://github.com/Genymobile/scrcpy) — the "push a native binary via ADB, communicate over a local socket" pattern.

Every connection is authenticated with a fresh session secret, and deletes and
uploads stay inside the scanned folder without following links. See
[architecture](docs/architecture.md) and [deletion safety](docs/safety.md).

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
On Windows, run `python engine/build_daemon.py`. This builds all four Android
ABIs into `src-tauri/bin/`. See [development](docs/development.md) for NDK
lookup and single-ABI builds.

### 2. Prepare ADB and install frontend dependencies

Copy `adb` (Windows: `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll`) from your
Android SDK's `platform-tools` into `src-tauri/bin/`.

From the repository root:

```bash
npm ci
```

### 3. Run the App
```bash
npm run tauri:dev
```
*Ensure your Android device is plugged in via USB and **USB Debugging** is enabled.*

This runs as "SocketSweep Dev", separate from an installed SocketSweep.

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

See [development](docs/development.md) for lint, CI and benchmark details.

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
