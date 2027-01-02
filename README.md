<div align="center">
  <img src="assets/socket_sweep_mark.png" alt="" width="120" />
  <h1>SocketSweep</h1>
  <p>See what is using your Android phone's storage, from your computer, in seconds.</p>
  <p>
    <a href="https://github.com/VishnuSrivatsava/SocketSweep/releases/latest"><img src="https://img.shields.io/github/v/release/VishnuSrivatsava/SocketSweep?label=release" alt="Latest release" /></a>
    <img src="https://img.shields.io/badge/license-GPL--3.0-blue" alt="License: GPL-3.0" />
    <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey" alt="Windows, macOS and Linux" />
  </p>
  <p>
    <a href="https://apps.microsoft.com/detail/9nzm7khhsd1n"><img src="https://get.microsoft.com/images/en-us%20dark.svg" alt="Get SocketSweep from the Microsoft Store" width="200" /></a>
  </p>
  <img src="assets/tree.png" alt="SocketSweep showing the storage map and folder sizes of a Galaxy S24 Ultra" width="85%" />
</div>

## Why

Opening a phone in Finder or File Explorer goes through MTP, which lists files
one at a time. Folder sizes take minutes, and finding what is large means
clicking through folders by hand.

SocketSweep skips MTP. It runs a small scanner on the phone over ADB and sends
the results back over the USB cable. On a Galaxy S24 Ultra it scanned 93,239
files (51 GB) in 7.7 seconds
([recorded timings](https://github.com/VishnuSrivatsava/SocketSweep/issues/2#issuecomment-6640521775)).
Times vary with storage contents, device load and cache state; the scan in the
screenshot above took 13.7 seconds.

## Demo

<div align="center">
  <a href="https://youtu.be/ttsc6Xf6Xb4">
    <img src="https://img.youtube.com/vi/ttsc6Xf6Xb4/maxresdefault.jpg" alt="Watch the SocketSweep demo and architecture walkthrough on YouTube" width="60%" />
  </a>
  <p><a href="https://youtu.be/ttsc6Xf6Xb4">Demo and architecture walkthrough on YouTube</a></p>
</div>

## Download

| Platform | Files |
| --- | --- |
| Windows (x64) | [Microsoft Store](https://apps.microsoft.com/detail/9nzm7khhsd1n), [WinGet](https://github.com/microsoft/winget-pkgs/tree/master/manifests/v/VishnuSrivatsava/SocketSweep), `.exe` installer, `.msi` |
| Windows (ARM64) | [WinGet](https://github.com/microsoft/winget-pkgs/tree/master/manifests/v/VishnuSrivatsava/SocketSweep), `.exe` installer, `.msi` |
| macOS 13.3+ (Apple Silicon, Intel) | `.dmg` |
| Linux | AppImage, `.deb` |

Get standalone installers from the [latest release](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest).

To install the standalone setup `.exe` on Windows (x64 or ARM64) using WinGet:

```powershell
winget install VishnuSrivatsava.SocketSweep
```

Or install the Microsoft Store version on Windows x64:

```powershell
winget install --id 9NZM7KHHSD1N --source msstore
```

To install on macOS using the Homebrew tap:

```bash
brew install --cask vishnusrivatsava/tap/socketsweep
```

First launch on macOS: the app is ad hoc signed, so follow the [macOS first-launch note](docs/install.md#macos-note) (**Open Anyway** in System Settings or `xattr -cr /Applications/SocketSweep.app`).

Your phone needs Android 12 or newer. See [install notes](docs/install.md)
for opening the app on macOS the first time, AppImage updates, Arch Linux and
Windows upgrades.

See [privacy policy](docs/privacy.md) and
[code signing policy](docs/code-signing.md) for Windows signing status and
data handling.

## Use

1. On the phone, open **Settings → About phone** and tap **Build number** seven
   times (on Samsung it is under **Software information**). Then turn on
   **Developer options → USB debugging**.
2. Connect the phone with a data cable and open SocketSweep. Approve
   **Allow USB debugging?** on the phone.
3. Pick the phone under **Android device** (click **Refresh** if it is missing)
   and click **Connect Device**. The scan starts on its own; **Rescan** runs it
   again.

Nothing is installed on the phone, and there is no Wi-Fi setup or root needed.
A small scanner (under 1 MB) runs from a temporary folder while connected.
Clicking **Disconnect** or quitting removes it; if the cable is pulled first, the
next connection cleans it up. See [daemon sessions](docs/daemon-sessions.md).

<div align="center">
  <img src="assets/ui.png" alt="SocketSweep setup with a Galaxy S24 Ultra ready to connect" width="45%" />
  <img src="assets/clear.png" alt="Safe to clear listing WhatsApp sent media and Telegram downloads" width="45%" />
</div>

## Features

- **Storage map and folders:** click a block or folder to drill in. Hover a row to delete an item.
- **USB transfers:** [Save files](docs/file-transfer.md) from Android to your
  computer. To [upload files or entire folders](docs/upload.md), drag them
  from your computer onto a folder in the scan or use the folder’s upload controls.
- **[Largest files](docs/largest-files.md)** and
  **[file types](docs/file-types.md)** across the whole scan.
- **[Search](docs/search.md)** the whole scan or one folder. Selected results
  can be deleted, saved, or **[archived](docs/archive.md)**: copied to the
  computer, checked, then deleted from the phone.
- **[Safe to clear](docs/cleanup.md):** WhatsApp sent media, Telegram downloads,
  thumbnails, trash and old installers, with why each is usually safe.
- **[Duplicates](docs/duplicates.md):** identical files, compared on the phone
  without copying them off.
- **[Package folders](docs/package-folders.md):** app data folders
  (`Android/data`, `obb`, `media`) grouped by package ID.
- **[Scan history](docs/scan-history.md):** what changed since the last scan.
- **[Several phones](docs/device-selection.md)** at once, each in its own tab.
- **[Root scans](docs/root-scans.md):** read-only scans of `/data` or `/` on a
  rooted phone.

Every file operation stays inside the scanned folder and never follows links.
See [deletion safety](docs/safety.md).

## Troubleshooting

- **Phone not listed or "unauthorized":** approve the USB debugging prompt,
  try another cable or port, then click Refresh.
- **USB debugging greyed out on Samsung:** turn off
  [Auto Blocker](docs/troubleshooting.md#samsung-auto-blocker) for the scan.
- **Scan shows 0 files:** some phones need an extra setting, such as
  Xiaomi's "USB debugging (Security settings)".

More in [troubleshooting](docs/troubleshooting.md).

## Build from source

You need Node.js (`^20.19.0`, `^22.13.0` or `>=24`), Rust 1.94+, the Android
NDK (r26d+), Android platform-tools and Python 3.

```bash
bash engine/build.sh      # build the phone scanner (Windows: python engine/build_daemon.py)
npm ci
npm run tauri:dev
```

First copy `adb` from your Android SDK's `platform-tools` into `src-tauri/bin/`
(on Windows: `adb.exe`, `AdbWinApi.dll` and `AdbWinUsbApi.dll`).
[Development](docs/development.md) covers tests, CI and the details;
[architecture](docs/architecture.md) explains how the pieces fit.

## Support

[![Sponsor on GitHub](https://img.shields.io/badge/Sponsor-GitHub-db61a2?style=flat&logo=githubsponsors&logoColor=white)](https://github.com/sponsors/VishnuSrivatsava)
[![Donate via PayPal](https://img.shields.io/badge/Donate-PayPal-0070BA?style=flat&logo=paypal&logoColor=white)](https://paypal.me/mathcuber)

## License

[GPL-3.0](LICENSE). The design was inspired by
[scrcpy](https://github.com/Genymobile/scrcpy).

## Author

Built by Vishnu Srivatsava, who is looking for backend and systems engineering
roles. Reach out on [LinkedIn](https://www.linkedin.com/in/vishnusrivatsava/)
or by [email](mailto:vishnusrivatsava@gmail.com).
