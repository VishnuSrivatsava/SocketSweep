# SocketSweep privacy policy for Windows

Last updated December 15, 2026

SocketSweep analyzes Android storage on your phone and Windows PC. You do not
need an account. SocketSweep does not send your scans, files, device identifiers
or usage analytics to the developer or an advertising service. I do not sell
your data.

This program will not transfer any information to other networked systems unless
specifically requested by the user or the person installing or operating it.

## Connecting and scanning

SocketSweep uses Android Debug Bridge (ADB) to list devices and display their
models, serial numbers and authorization status. ADB may discover devices on
your local network, which can trigger a Windows Firewall prompt. For USB use,
authorize only a computer you trust on the phone.

When you connect, SocketSweep runs a temporary scanner on the selected phone.
It sends file and folder names, paths, sizes, modification times and access
errors to your PC through an ADB tunnel. Paths can reveal app names or other
personal information. The detailed scan stays in memory during use. An optional
read-only root scan on a rooted phone can see more locations.

Duplicate checks read file contents on the phone. Saving and archiving copy
selected files to the destination you choose. Archiving also removes verified
originals from the phone. Uploads copy selected files or folders to the phone.
If you choose a synced folder, your sync provider may receive those files.

## What stays on your PC

- **Scan history.** For eligible scans, SocketSweep saves the device serial,
  scan root, time, scan settings, skipped counts and totals in plain text in
  `scan-history.json`. It excludes individual file listings and contents.
  The app keeps up to 10 entries per comparison group and 200 overall,
  limited to 256 KiB. Older entries are removed as limits are reached.
- **Preferences and diagnostics.** The app remembers your sort and age filters
  in local web storage. Its on-screen diagnostic log can include device
  identifiers and paths. The app discards that log when you quit. ADB may
  keep its own logs and authorization keys separately.

To clear history, close all SocketSweep windows and delete `scan-history.json`
and any `scan-history.invalid-*.json` copies in SocketSweep's app data.
Check `%APPDATA%\com.mathcuber.socketsweep` and, for packaged Windows apps,
the package's redirected app data under `%LOCALAPPDATA%\Packages`.
Delete saved files separately. You can revoke USB debugging authorizations
in Android Developer options.

## Support and contact

If you send a support request, I use the information you provide to respond
and troubleshoot. GitHub issues are public. Remove device serials, personal
paths and filenames before sharing screenshots or logs. For privacy questions
or to request deletion of information you emailed me, contact
[Vishnu Srivatsava](mailto:vishnusrivatsava@gmail.com).
