# Security Policy

SocketSweep runs a temporary native daemon under ADB shell (`UID 2000`, or read-only `UID 0` when root mode is explicitly selected) and supports deleting and transferring files on connected devices. Security reports are taken seriously.

## Supported versions

Fixes are shipped on the [latest published release](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest).

## Reporting a vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, email **vishnusrivatsava@gmail.com** with:
- A clear description of the issue and its impact
- Affected SocketSweep version, host OS, and Android version
- Minimal steps to reproduce (or a proof of concept)

Expect an initial acknowledgement as soon as possible. Please allow time for a fix and release before public disclosure.

## Design references

- [Deletion and filesystem safety](docs/safety.md)
- [Owned daemon sessions and authentication](docs/daemon-sessions.md)
- [Privacy](docs/privacy.md)
