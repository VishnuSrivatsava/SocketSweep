# Architecture

SocketSweep pushes a small C++ daemon to the phone over ADB, talks to it over a
forwarded TCP port, and shows the results in a Tauri 2 (Rust) app with a React 19 frontend.
The pattern comes from [scrcpy](https://github.com/Genymobile/scrcpy).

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
    R->>D: TCP Send: `SCAN_DETAIL /sdcard\n`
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

## Session authentication

Each connection authenticates with a fresh 256-bit session secret before the
daemon accepts a command. The secret reaches the phone through a shell-owned
startup file with mode `0600`; the daemon reads and removes that file before
listening. The app and daemon must use the same protocol version.

## Android ABIs and versions

The default build creates all four Android ABIs and copies them into the Tauri
resources. Use `--abi arm64-v8a`, `--abi armeabi-v7a`, `--abi x86`, or
`--abi x86_64` to rebuild one target. The app chooses the first supported ABI
advertised by the selected device. All binaries target Android API 31
(Android 12) or newer. ARMv7 support therefore covers 32-bit Android 12+
systems; Android versions below 12 remain unsupported.
Startup checks the selected device's API level before requesting root access
or uploading the daemon and reports this minimum directly on older versions.

## Scan workers

Ordinary storage scans use a bounded pool of four workers. For daemon-level
comparisons, append `--threads N` (1–8) after `PORT TOKEN_FILE`; one worker
provides a serial reference. The pending directory queue holds at most 64 jobs
and does not keep directory descriptors open. Root and `--read-only` scans
remain serial, retaining their exclusions and scan-wide inode deduplication.
The authenticated protocol and deletion checks apply to every worker setting.

For a controlled phone experiment across 1, 2, 4 and 8 workers, see
[the verified scan benchmark](scan-benchmark.md). It checks matching trees
and reports scan/stream medians without changing the app's default.

## Scan stream

The app uses scan stream v2 (advertised alongside protocol v6): bounded JSON
frames arrive during traversal, with partial counts/recent entries and a cancel
button. Successful results require verified totals, a terminal completion frame
and EOF. Rebuild the daemon before running this version locally; older
binaries without the streaming capability are refused. See
[the stream contract](scan-stream.md) for bounds, completion rules,
cancellation and timing semantics. Results use the
[host-owned scan store](scan-store.md) with bounded queries for the frontend.

Current startup also requires the rebuilt daemon for
[owned session files, allocated ports, and lifetime cleanup](daemon-sessions.md).
