# Development

How to build, run and test SocketSweep from source.

## Prerequisites

1. **Node.js** `^20.19.0`, `^22.13.0`, or `>=24` (including frontend lint tooling)
2. **Rust** 1.94+ with Cargo (native file locking for scan history)
3. **Android NDK** r26d or newer
4. **Android SDK platform-tools** (for `adb`)
5. **Python 3** for building the daemon

## 1. Build the phone daemon

```bash
# Optional: override a configured or auto-detected NDK
# export NDK="/path/to/your/android-ndk-r26d"
bash engine/build.sh
```

On Windows, run `python engine/build_daemon.py` from the repository root.

The script prefers `NDK`, then `ANDROID_NDK_LATEST_HOME`, then `ANDROID_NDK_HOME`.
If none is set, it searches configured and default Android SDK directories. An
invalid configured path fails explicitly rather than selecting a different
toolchain.

By default it builds stripped binaries for all four Android ABIs and copies them
into `src-tauri/bin/` (`daemon` for arm64-v8a, `daemon-<abi>` for the others),
which Tauri bundles; the arm64 build is also left at `engine/daemon`. Pass `--abi arm64-v8a`, `--abi armeabi-v7a`, `--abi x86` or
`--abi x86_64` to rebuild one. Rebuild after changing the daemon so local
development uses the current protocol (v6). See [architecture](architecture.md)
for ABIs, scan workers and the scan stream.

## 2. Host ADB files and dependencies

A fresh checkout needs the host platform-tools files before building or running
Tauri; the app uses these bundled copies, not `adb` on your `PATH`. On Linux and
macOS, copy the executable `adb` from your Android SDK's `platform-tools` to
`src-tauri/bin/adb`. On Windows, copy `adb.exe`, `AdbWinApi.dll` and
`AdbWinUsbApi.dll` to `src-tauri/bin/`, and copy the archive’s `NOTICE.txt` there
as `platform-tools-NOTICE.txt`. Tauri picks up the Windows resource list
automatically.

```bash
npm ci
```

## 3. Run the app

```bash
npm run tauri:dev
```

Connect the phone over USB with USB debugging enabled.

This runs as "SocketSweep Dev" (`com.mathcuber.socketsweep.dev`), separate from
an installed SocketSweep: it has its own scan history and can run alongside it.
`npm run tauri:test-app` builds the same identity as a standalone debug `.app`.
Any debug build keeps its scan history apart from installed releases.

Tagged builds use the `vX.Y.Z` Git tag as the release version. CI applies that
version to the frontend package and Tauri configuration before packaging.

## 4. Tests, lint and CI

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
[the file-transfer baseline and export plan](file-transfer.md). Regression
tests use offline fixtures and mocked ADB calls; they do not contact a phone.

CI also preserves [matching daemon crash symbols](daemon-symbols.md)
separately from the stripped binary bundled with the app.
