# Security Policy

SocketSweep runs a temporary native daemon under ADB shell (`UID 2000`, or read-only `UID 0` when root mode is explicitly selected) and performs file deletions, uploads, and verified archives on connected devices.

## Supported versions

Security fixes are shipped on the [latest published release](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest) only (no backports).

## Reporting a vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

1. **Primary (preferred):** Use [GitHub Private Vulnerability Reporting](https://github.com/VishnuSrivatsava/SocketSweep/security/advisories/new).
2. **Fallback:** Email **vishnusrivatsava@gmail.com** if you cannot use GitHub advisories.

SocketSweep is a solo-maintained open-source project and does **not** offer a bug bounty. Please allow up to **5–7 days** (best effort) for an initial acknowledgement and coordinated time for a fix before public disclosure.

## What to include

Please provide a concrete, locally reproduced proof of concept with:
- Affected SocketSweep version, host OS, and Android version
- Exact reproduction steps and observed impact
- Any relevant sanitized error/log output (remove serials and personal paths)

Unverified automated-scanner or LLM-generated reports without a working reproduction may be closed without further investigation.

## Scope

**In scope:**
- Path traversal, symlink escape, or cross-filesystem violations against [docs/safety.md](docs/safety.md)
- Command or argument injection in ADB calls or daemon wire framing
- Any write or delete reachable during read-only root mode (`UID 0` read-only invariant violation is treated as high severity)
- Local daemon bridge exposure beyond authenticated loopback (`AUTH` bypass or unauthenticated access)
- Filename-triggered injection or code execution in the Tauri WebView

**Out of scope:**
- The fact that user-authorized ADB executes a temporary binary as `UID 2000` (requires unlocked phone + explicit USB Debugging approval)
- Vulnerabilities solely in upstream Android, `adb` / Platform-Tools, WebView2 / WebKit, or OS USB drivers
- Physical-access attacks against an unlocked, USB-Debugging-authorized device

## Design references

- [Deletion and filesystem safety](docs/safety.md)
- [Owned daemon sessions and authentication](docs/daemon-sessions.md)
- [Privacy](docs/privacy.md)
