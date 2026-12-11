# Install notes

Downloads are on the [latest release](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest).
Your phone needs Android 12 or newer. Each release lists SHA-256 checksums in
`SHA256SUMS`.

## AppImage updates

AppImages include update information and a matching `.zsync` release asset for delta updates with [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate). Updates follow the latest published stable release. An AppImage from v1.1.1 or earlier needs one manual download of the current release first.

## Arch Linux (x86_64)

Use the Linux AppImage. Make the downloaded AppImage executable, then open it ([AppImage instructions](https://docs.appimage.org/introduction/quickstart.html)). The `.deb` download is for Debian/Ubuntu; `pacman` requires an Arch package.

## Windows updates

Quit SocketSweep before upgrading and use the same installer format (`.exe` or `.msi`) as your existing installation.

## macOS note

Drag SocketSweep to **Applications** and open it. The app is signed ad hoc, not
by an Apple developer account, so the first time macOS says it cannot verify
the developer. Verify your DMG against `SHA256SUMS` first, then:

1. Open **System Settings → Privacy & Security**.
2. Next to the message about SocketSweep, click **Open Anyway**, and confirm.

Releases up to v1.8.0 were not signed as a whole, and macOS called them
**damaged** instead. For those, run this command and reopen SocketSweep:
```bash
xattr -cr /Applications/SocketSweep.app
```

If macOS asks for Local Network access, that permission is for ADB's wireless device discovery. Choose **Don’t Allow** if you connect over USB.
