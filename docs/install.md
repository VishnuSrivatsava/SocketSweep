# Install notes

Downloads are on the [latest release](https://github.com/VishnuSrivatsava/SocketSweep/releases/latest).
Your phone needs Android 12 or newer. Each release lists SHA-256 checksums in
`SHA256SUMS`.

## AppImage updates

AppImages include update information and a matching `.zsync` release asset for delta updates with [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate). Updates follow the latest published stable release. An AppImage from v1.1.1 or earlier needs one manual download of the current release first.

## Arch Linux (x86_64)

Use the Linux AppImage. Make the downloaded AppImage executable, then open it ([AppImage instructions](https://docs.appimage.org/introduction/quickstart.html)). The `.deb` download is for Debian/Ubuntu; `pacman` requires an Arch package. The unofficial `socketsweep-bin` AUR package is currently orphaned and stuck on v1.1.0 (which still has the old Linux scan freeze), so use the AppImage instead.

## Windows updates

Quit SocketSweep before upgrading and use the same installer format (`.exe` or `.msi`) as your existing installation.

`winget install VishnuSrivatsava.SocketSweep` installs and upgrades the setup `.exe` on Windows x64 and ARM64. Continue using the `.msi` for an existing MSI installation, or the Microsoft Store (`winget install --id 9NZM7KHHSD1N --source msstore`) for an existing Store installation.

## Windows uninstall

Open **Settings → Apps → Installed apps**, find **SocketSweep**, and choose
**Uninstall**. This works for both the Microsoft Store version and standalone
`.exe` / `.msi` installations.

To also remove saved scan-history totals, close all SocketSweep windows and
delete `scan-history.json` (and any `scan-history.invalid-*.json` copies) from
`%APPDATA%\com.mathcuber.socketsweep` — or, for the Microsoft Store package,
the redirected app data folder under `%LOCALAPPDATA%\Packages`. See
[privacy policy](privacy.md).

## macOS note

Drag SocketSweep to **Applications** and open it. The app is signed ad hoc, not
by an Apple developer account, so the first time macOS says it cannot verify
the developer. Verify your DMG against `SHA256SUMS` first, then:

1. Click **Done** on the "Not Opened" message.
2. Open **System Settings → Privacy & Security**.
3. Next to the line about SocketSweep, click **Open Anyway**, and confirm.

Or skip the settings and run this command, then open SocketSweep again. It is
also the only way past the **damaged** message that releases up to v1.8.0
showed:
```bash
xattr -cr /Applications/SocketSweep.app
```

If macOS asks for Local Network access, that permission is for ADB's wireless device discovery. Choose **Don’t Allow** if you connect over USB.
