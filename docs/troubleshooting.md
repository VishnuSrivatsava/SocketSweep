# Troubleshooting

### "0 Files" or Missing Folders
Android storage permissions can limit what the ADB shell can read. SocketSweep attempts to grant shared-storage access during connection:
```bash
adb shell appops set com.android.shell MANAGE_EXTERNAL_STORAGE allow
```
If scanning still shows nothing, check if your OEM requires extra toggles (e.g., Xiaomi needs "USB Debugging (Security settings)" enabled).

### Samsung Auto Blocker
If **USB debugging** is greyed out on a Samsung Galaxy, check **Settings → Security and privacy → Auto Blocker**. Samsung enables Auto Blocker by default on Galaxy devices released with One UI 6.1.1. The feature can block the USB commands SocketSweep needs. If you choose to turn it off for a scan, re-enable it afterward. [Samsung’s Auto Blocker guide](https://www.samsung.com/us/support/answer/ANS10003636/)

### AppImage Fails to Launch on Arch Linux (Wayland)
If the AppImage crashes or fails to start on Arch Linux under a Wayland session, launch it with the Wayland client library preloaded:
```bash
LD_PRELOAD=/usr/lib/libwayland-client.so ./SocketSweep.AppImage
```
See [this issue](https://github.com/gitbutlerapp/gitbutler/issues/5282#issuecomment-3598600651) for more context.

### Daemon Fails to Start
If you get `Permission denied`, make sure the daemon is being pushed to `/data/local/tmp/`. Modern Android blocks execution from `/sdcard/`. SocketSweep handles this automatically.

### Device Not Listed or Won't Connect
The device picker reports each state directly — match it here:

| Picker state | Cause and fix |
| --- | --- |
| `unauthorized` | Approve the "Allow USB debugging?" prompt on the phone (check "Always allow" to skip it next time), then refresh. |
| `offline` | Reconnect the cable or try another USB port, then refresh. |
| `no permissions` (Linux) | Install your distro's ADB udev rules (e.g., `android-sdk-udev-rules`), replug, and refresh. |
| Phone missing entirely | Check that the cable supports data and USB debugging is enabled. See the platform checks below. |

Additional checks:

- **Xiaomi / MIUI**: enable "USB debugging (security settings)" in addition to regular USB debugging — without it, devices may connect but scans come back empty (see "0 Files" above).
- **Samsung**: Check [Auto Blocker](#samsung-auto-blocker) if USB debugging is unavailable.
- **Windows hosts**: install the Google USB driver or your OEM's ADB driver in Device Manager if the phone never enumerates.
