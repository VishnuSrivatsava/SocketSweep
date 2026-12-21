# AGENTS.md

SocketSweep is a GPL-3.0 desktop Android storage analyzer (inspired by scrcpy).
React 19 + TypeScript → Tauri 2 (Rust) → authenticated ADB-forwarded TCP → C++17 daemon.
Android 12+ (API 31). Current wire contract: **protocol 6**, **scan stream 2** (includes `mtime`).

## Where to work

| Area | Entry points |
|---|---|
| UI and device tabs | `src/App.tsx`, `useScanSession.ts`, `useDeviceWorkspace.ts` |
| Scan lifecycle and views | `src/useScanRequest.ts`, `useScanView.ts`, `FileTree.tsx`, `StorageMap.tsx` |
| IPC and runtime validation | `src/scanIpc.ts`, `daemonIpc.ts`, `scanView.ts`, feature-specific parsers |
| Tauri commands and shared state | `src-tauri/src/lib.rs` (`generate_handler!`) |
| Device discovery and lifetime | `devices.rs`, `device_watch.rs`, `session.rs` |
| Stream decoding, indexing, history | `scan_stream.rs`, `scan_store.rs`, `scan_history.rs` |
| Transfers and file operations | `export.rs`, `upload.rs`, `archive.rs`, `duplicates.rs` |
| Android command dispatch | `engine/daemon.cpp` |
| Traversal and framing | `engine/parallel_scan.h`, `stream_scan.h`, `scan_output.h` |
| Filesystem boundaries | `engine/safe_delete.h`, `file_read.h`, `file_write.h`, `file_hash.h` |

Bare Rust filenames above are relative to `src-tauri/src/`.

- Search large Rust files by symbol first; `scan_store.rs`, `lib.rs`, `export.rs`, `scan_history.rs`, and `session.rs` contain large inline `#[cfg(test)]` modules.
- Skip `repomix-output.xml` (~970 KB), `node_modules/`, `dist/`, `src-tauri/target/`, `output/`, `tmp/`, and binary resources during normal exploration.
- `tests/` holds Node helpers, Python host-daemon tests, mocked ADB, browser fixtures, and manual benchmarks.

## Build and verify

Run from the repository root. CI uses Node 24; prerequisites are Rust 1.94+, Python 3, a C++17 compiler, and Android NDK r26d+. Install frontend deps with `npm ci`. Linux native deps are listed in `.github/workflows/build.yml`.

### Offline checks (no phone required)

Before `cargo test`, stage the bundled host ADB resources; macOS and Windows also require all four daemon binaries (`tauri.conf.json`, `tauri.windows.conf.json`). Linux declares only `bin/adb` as a build resource (`tauri.linux.conf.json`), but packaging still needs all four daemons. Rust, Python daemon, and UI integration tests require localhost socket access.

```bash
npm test
npm run lint
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib

# macOS/Linux: unprivileged host daemon and disposable filesystem fixtures
python3 -m unittest discover -s tests -v

# Windows CI Python subset
python -m unittest discover -s tests -p 'test_*benchmark.py' -v
```

- `npm run build` runs strict TypeScript checking and Vite; required before UI checks and recommended before `cargo test` to match the documented workflow.
- `npm test` explicitly enumerates test files in `package.json` — register new ones or they will not run.
- `npm run lint` runs ESLint with `--max-warnings 0` (covers `src/`, browser fixtures, Node tests, and configs; unused `eslint-disable` directives and explicit `any` fail CI, enforced by `tests/lint_gate.test.mjs`).

### Headless UI checks (macOS/Linux; run `npm run build` first)

```bash
python3 tests/check_scan_ui.py
UI_TEST_WINDOW=1024,768 python3 tests/check_scan_ui.py
UI_TEST_SCALE=2 python3 tests/check_scan_ui.py
```

Requires Chrome or Chromium (`check_scan_ui.py` accepts an explicit browser path as its first argument). Copies `dist/`, injects mocked IPC, and keeps production CSP (adding only `connect-src 'self'` for its local report endpoint). For async failures, wait for the real response/rendered state rather than widening hang-guard timeouts (120 s startup fixture, 90 s others). Expanded folders load independently, and earlier view requests can finish last.

### Android resources and native app

```bash
bash engine/build.sh                    # all four ABIs (Windows: python engine/build_daemon.py)
bash engine/build.sh --abi arm64-v8a    # one ABI: arm64-v8a | armeabi-v7a | x86 | x86_64
npm run tauri:dev
npm run tauri:test-app                  # standalone debug macOS .app
```

- Rebuild after any `engine/` change. The handshake rejects incompatible protocol/stream versions, but feature changes can share the same versions.
- NDK lookup checks `NDK`, `ANDROID_NDK_LATEST_HOME`, `ANDROID_NDK_HOME`, then SDK discovery; an invalid explicit override fails instead of falling back.
- Tauri uses bundled `src-tauri/bin/adb` (not `PATH`). Windows also needs `adb.exe`, `AdbWinApi.dll`, `AdbWinUsbApi.dll`, and `platform-tools-NOTICE.txt`.
- `src-tauri/bin/daemon` is tracked in git; other `daemon-*` and `adb*` files are gitignored. Never commit local binaries, `out*.json`, or secrets.
- Dev builds isolate scan history under `com.mathcuber.socketsweep.dev`.

### Opt-in integration checks

- Linux root scan (CI runs both under `sudo`; ordinary discovery runs `test_owned_session.py` unprivileged and skips `test_root_scan.py`):
  ```bash
  sudo -n env CXX=g++ python3 -m unittest discover -s tests -p test_root_scan.py -v
  sudo -n env CXX=g++ python3 -m unittest discover -s tests -p test_owned_session.py -v
  ```
- Emulator smoke (Android 13 x86_64 `emulator-5554`; see `.github/workflows/emulator-smoke.yml`):
  ```bash
  SOCKETSWEEP_EMULATOR_SMOKE=1 SOCKETSWEEP_EMULATOR_ADB="$ANDROID_HOME/platform-tools/adb" \
    cargo test --locked --manifest-path src-tauri/Cargo.toml --lib \
    session::emulator_smoke::owned_session -- --ignored --exact --nocapture
  ```
- Device benchmark: `python3 tests/benchmark_device_scan.py --serial YOUR_DEVICE_SERIAL` (sets `SOCKETSWEEP_DEVICE_BENCH=1`). Keep device tests opt-in.

## Non-negotiable invariants

### Filesystem and transfers

- Rust resolves reviewed node IDs against the current catalog; never accept a frontend-supplied phone path as deletion authority. Refuse the scan root.
- Anchor delete/upload ops to the pinned scan-root descriptor; traverse one component at a time without following symlinks, re-verify identities, reject cross-filesystem traversal, and preserve `/sdcard` root aliases and depth cap 64.
- Preserve filename whitespace; reject CR, LF, and NUL in protocol commands. Invalid UTF-8 displays as `\xHH` and propagates `escaped_path` to descendants — count them, but block file ops on them.
- UID 0 always implies read-only; disable delete, export, upload, and duplicate hashing in read-only sessions. Preserve root mount exclusions and inode deduplication.
- Export/upload use exclusive staging and no-overwrite publication; Rust owns native picker paths and dropped files. Upload rejects top-level `Android` (case-insensitive).
- Archive deletes only after SHA-256 verification of the published local copy and a matching fresh full-file hash (`HASH full`) on the phone.

### Sessions and transport

- Sessions belong to the app (not the window), keyed by ADB serial (max 8), and deduplicated by valid `ro.serialno` across USB/Wi-Fi. Always target the selected serial.
- Preserve owned `adb shell -T` stdin lifetime, allocated loopback ports, and `forward --no-rebind tcp:0`; clean up only that session's resources.
- Every connection starts with `AUTH <64-hex secret>\n` (256-bit secret via `0600` startup file, unlinked before listen, constant-time compare). Never expose it over IPC. Preserve Android peer UID filtering: when resolved via `/proc/net/tcp`, only UID 2000 or 0 is accepted; unavailable peer info does not bypass `AUTH`.
- `adopt_sessions` cancels orphaned scans/exports and waits for active deletes under each phone's operation lock; it must not restart daemons.

### Wire contract and scan publication

- `PING` must confirm protocol 6, stream 2, UID, and read-only state. Use `SCAN_DETAIL` when `scan_directory_errors` is advertised, else `SCAN_STREAM`.
- Commands are bounded to 16 KiB. Keep the client's write side open until streaming finishes; half-close, disconnect, or extra command bytes abort the scan.
- Frames: 4-byte big-endian length (`1..=131_072`) + JSON with `type` before `data`, `1..=128` entries per batch, contiguous IDs from `0`, parents first; stream v2 carries optional Unix-second `mtime`. Preserve the decoder's invalid-byte handling for entry names and error messages; invalid UTF-8 in `started` or `done` remains an error.
- Verify totals, preceding wire-byte count, exactly one `done`, and EOF. Invalidate the old catalog before scanning; publish only after validation, bounded summary serialization, and the cancellation gate.
- Ordinary scans and directory deletions default to 4 workers (CLI `--threads 1..8`); scans cap pending jobs at 64. Root and `--read-only` scans stay serial. Production stream limits: `MAX_NODES = 2_000_000`, `MAX_TREE_BYTES = 256 MiB`.
- Progress/cancellation use scan IDs. Acknowledge even ignored progress messages to release backpressure (at most one unacknowledged update in flight).

### Catalog and UI

- Rust owns the tree; IPC carries summaries and bounded queries (`MAX_QUERY_BYTES = 1 MiB`). Scope snapshot ops by `(serial, generation, revision)` with independently random generations; reject stale replies, cursors, and confirmations.
- Keep node IDs stable. A successful single delete advances `revision` by `+1`; a successful bulk delete of `N` items advances `revision` by `+N`, updating ancestor totals/times and affected child indexes. Rust rejects invalid selections before sending `DELETE`; once sent, failures may be partial and discard that phone's snapshot. The UI ends the affected session on confirmed delete errors.
- `ChildIndex` stores sorted `Vec<u32>` lists (remove an ancestor from its parent's index before changing its size, then reinsert). Default-order cursor lookup uses binary search; custom sorted or filtered views build a per-request list and locate cursors linearly.
- Page up to 128 children (no silent 500-entry cutoff). SVG chart shows top 64 positive children plus inert `Other`. Above 1,024 expanded rows, retain TanStack Virtual, overscan 10, and mounted active/focused controls.
- Scan history requires zero access errors and a daemon-verified canonical root; history failure must not fail a completed scan. Bump `COUNTING_SEMANTICS` (currently `2`) when changing counting/exclusion semantics.

## Contracts and conventions

- Rust `generate_handler!` / Serde ↔ TS invoke wrappers and runtime parsers (`src/scanIpc.ts`, `daemonIpc.ts`, `scanView.ts`) ↔ mocked IPC fixtures. Most commands return JSON strings, though some return structured values directly (e.g., `list_devices`, `adopt_sessions`). Never substitute `as` casts for runtime validation (casts are allowed only after validation).
- Keep shared limits aligned across Rust and TypeScript. The Rust test `rust_payloads_match_frontend_contracts` runs `tests/check_ipc_contract.mjs` with actual serialized catalog and progress payloads and shared constant values; it requires Node and installed frontend dependencies.
- C++ command/framing changes ↔ Rust handshake/decoder ↔ protocol docs, `tests/test_daemon.py`, `tests/test_stream_scan.py`, and Rust fixtures, plus daemon rebuild.
- Formatting (`.editorconfig`): UTF-8, LF, final newline; 2 spaces for JS/TS/JSX/MJS/JSON/CSS/HTML/YAML, 4 spaces for Rust/C++/Python. Keep mechanical formatting separate from behavior changes.
- TypeScript (`tsconfig.json`): `strict: true`, `noUnusedLocals`, `noUnusedParameters`, `noFallthroughCasesInSwitch`.

## CI and packaging traps

- macOS builds universal (`x86_64` + `arm64`, min 13.3) and ad-hoc signs the whole app.
- Ubuntu 22.04 repacks only `SocketSweep_*.AppImage`, fixing `.DirIcon`, `0755`/`0644` modes, and the final image's `.zsync`.
- Windows ARM uses emulated x86 `adb.exe` and downloads NDK r29. Keep the 120 s cold ESLint timeout in `tests/lint_gate.test.mjs`.
- Windows x64 and ARM64 MSIX packaging and upgrade tests live in `src-tauri/windows/msix/`; `msix-history-test` is a CI-only Cargo feature.

## Read on demand (`docs/`)

- Build & release: `development.md`, `architecture.md`, `daemon-symbols.md`, `windows-msix.md`
- Connection: `daemon-sessions.md`, `device-selection.md`, `root-scans.md`
- Scan contracts: `scan-stream.md`, `scan-store.md`, `scan-history.md`
- File ops: `safety.md`, `file-transfer.md`, `upload.md`, `archive.md`
- Analysis: `duplicates.md`, `cleanup.md`, `search.md`, `scan-benchmark.md`
