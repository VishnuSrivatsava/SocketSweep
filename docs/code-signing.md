# Code signing policy

> **Status:** Pending. Standalone Windows releases are currently unsigned.
> SignPath attribution will be added only if and when an application is approved.

This page documents SocketSweep's code signing scope, roles, and privacy
commitments in preparation for free open-source Windows code signing through
SignPath Foundation.

## Distribution and signing status

- **Microsoft Store (Windows x64 MSIX):** Signed and distributed by Microsoft
  via the [Microsoft Store](https://apps.microsoft.com/detail/9nzm7khhsd1n).
- **Standalone Windows installers (x64 and ARM64 `.exe` and `.msi`):** Published
  on [GitHub Releases](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest)
  and currently **unsigned**. Each release includes `SHA256SUMS` for manual
  verification.

## Scope

If approved by SignPath Foundation, signing will cover **only SocketSweep's own
binaries** built directly from tagged commits (`refs/tags/v*`) in
[`VishnuSrivatsava/SocketSweep`](https://github.com/VishnuSrivatsava/SocketSweep)
on GitHub-hosted CI runners:

- `SocketSweep.exe`
- Standalone Windows installers (`SocketSweep_*_x64-setup.exe`,
  `SocketSweep_*_arm64-setup.exe`, `SocketSweep_*_x64_en-US.msi`, and
  `SocketSweep_*_arm64_en-US.msi`)

Bundled upstream third-party binaries from Android Platform-Tools (`adb.exe`,
`AdbWinApi.dll`, and `AdbWinUsbApi.dll`) are **never** submitted for signing.

## Software purpose and authorization model

SocketSweep is a GPL-3.0-only desktop Android storage analyzer inspired by
scrcpy. It operates over the official, user-authorized Android Debug Bridge
(ADB) protocol and requires the user to unlock their phone and explicitly
approve USB debugging. It contains no proprietary code, no commercial
dual-licensing, and no telemetry. Optional root scans run strictly read-only.

## Team roles and controls

- **Author, Reviewer, and Approver:** Vishnu Srivatsava (`@VishnuSrivatsava`,
  solo maintainer).
- Multi-factor authentication (MFA) is enforced on GitHub and required for
  signing access.
- Every signing request will be triggered only from tagged release commits and
  reviewed and approved manually before publication.

## Privacy policy

This program will not transfer any information to other networked systems unless
specifically requested by the user or the person installing or operating it.

In normal USB use, data flows only between the selected Android device and your
computer over the ADB tunnel. ADB itself may perform local-network discovery for
wireless debugging (which can trigger a firewall prompt); choose only a device
and computer you trust. See the full [privacy policy](privacy.md) for details
about local scan history and diagnostics.

## Uninstalling and reporting issues

- **Uninstalling on Windows:** See [install notes](install.md#windows-uninstall).
- **Security vulnerabilities:** See [SECURITY.md](../SECURITY.md).
