# Development

How to build, run and test SocketSweep from source.

## Prerequisites
1. **Node.js** (`^20.19.0`, `^22.13.0`, or `>=24`, including frontend lint tooling)
2. **Rust** (v1.94+ with Cargo; native file locking for scan history)
3. **Android NDK** (v26d or newer)
4. **Android SDK / ADB** installed and added to your system `$PATH`.
5. **Python 3** for building the daemon.

## 1. Compile the C++ Daemon
Cross-compile the daemon for `aarch64-linux-android`:
```bash
# Optional: uncomment and replace to override a configured or auto-detected NDK
# export NDK="/path/to/your/android-ndk-r26d"

# Build the daemon
bash engine/build.sh
```
On Windows, run `python engine/build_daemon.py`. This builds all four Android
ABIs into `src-tauri/bin/`. See [Building the daemon](#building-the-daemon) for NDK
lookup and single-ABI builds.

## 2. Prepare ADB and install frontend dependencies

Copy `adb` (Windows: `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll`) from your
Android SDK's `platform-tools` into `src-tauri/bin/`.

From the repository root:

```bash
npm ci
```

## 3. Run the App
```bash
npm run tauri:dev
```
*Ensure your Android device is plugged in via USB and **USB Debugging** is enabled.*

This runs as "SocketSweep Dev", separate from an installed SocketSweep.

## 4. Run regression tests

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

## Building the daemon

On Windows, run `python engine/build_daemon.py` from the repository root.
The script prefers `NDK`, then `ANDROID_NDK_LATEST_HOME`, then `ANDROID_NDK_HOME`.
If none is set, it searches configured and default Android SDK directories. An invalid
configured path fails explicitly rather than selecting a different toolchain.

*This generates the stripped `daemon` binary in the `engine/` directory and
copies it into `src-tauri/bin/daemon`, which Tauri bundles. Rebuild after changing
the daemon so local development uses the current protocol (v6).*

See [architecture](architecture.md) for ABIs, scan workers and the scan stream.

## Host ADB files

A fresh checkout requires the host Platform-Tools files before building or
running Tauri. On Linux and macOS, copy the executable `adb` from your installed Android SDK's
`platform-tools` directory to `src-tauri/bin/adb`. On Windows, copy
`adb.exe`, `AdbWinApi.dll`, and `AdbWinUsbApi.dll` from the same
`platform-tools` installation to `src-tauri/bin/`. Tauri picks up the
Windows resource list automatically.

## Development builds

This runs as "SocketSweep Dev" (`com.mathcuber.socketsweep.dev`), separate from an
installed SocketSweep: it has its own scan history and can run alongside it.
`npm run tauri:test-app` builds the same identity as a standalone debug `.app`.
Any debug build keeps its scan history apart from installed releases.

Tagged builds use the `vX.Y.Z` Git tag as the release version. CI applies
that version to the frontend package and Tauri configuration before packaging.

## Tests, lint and CI

Lint uses the recommended ESLint/TypeScript rules and React's hook-order and
effect-dependency rules. Warnings fail the gate. It does not reformat files;
keep mechanical formatting separate from behavior changes. Frontend helper
tests and lint run on every desktop CI platform; the Linux job also checks the
built UI with mocked IPC at normal size, 1024×768, and 2× scale.
EditorConfig supplies UTF-8/LF files with a final newline and the existing
two-space frontend/config and four-space Rust/C++/Python indentation defaults.

For the optional, manually run ADB/MTP copy experiment, see
[the file-transfer baseline and export plan](file-transfer.md). Regression
tests use offline fixtures and mocked ADB calls; they do not contact a phone.

CI also preserves [matching daemon crash symbols](daemon-symbols.md)
separately from the stripped binary bundled with the app.
