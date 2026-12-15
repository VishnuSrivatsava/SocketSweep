# SocketSweep for Windows x64

## Notes for certification

SocketSweep is a Windows desktop storage analyzer for Android. No account,
subscription, credentials or root access are required. Use an x64 Windows PC
with the Evergreen WebView2 Runtime, a USB data cable and an Android 12 or newer
phone with a few files in shared storage. Windows may need the phone maker's
USB driver. Without a phone, the app opens to device selection.

1. Enable Developer options and USB debugging on the test phone. Unlock it,
   connect it by USB and approve the phone's USB debugging prompt for this PC.
   Windows may separately prompt about local network access for the bundled
   Android Debug Bridge (`adb.exe`). Wireless pairing is unnecessary.
2. Open SocketSweep. Click **Refresh** if needed, choose the phone under
   **Android device**, leave root access off and click **Connect Device**.
   A scan starts automatically. Expect a storage map, counts and a folder list.
3. Open **Largest files** or **Search**, then **Rescan**. A first scan has no
   prior comparison. Unreadable folders can prevent history comparisons even
   when the storage map is available.
4. Click **Disconnect**, reconnect to the same device and confirm the map
   loads again. Unplugging during Setup or after a scan reports **Connection
   lost** and returns to Setup when results are closed; normal **Disconnect**
   cleans up immediately. No file changes are needed for this test. Use
   disposable files only if testing deletion or archiving.

## Restricted capability justification

SocketSweep uses `runFullTrust` to run its Win32 desktop executable and bundled
Android Debug Bridge as the signed-in user. It starts a temporary native scanner
on the authorized Android device and communicates over a localhost port
forwarded through ADB. No Android APK or Windows service is installed.
The app uses native file access for user-selected transfers. It removes the
forward and temporary scanner on normal disconnect or when the last window
closes (leaving any shared ADB server on port 5037 running for other Android
tools). If the cable is pulled, cleanup is retried on the next connection.

## Maintainer checklist before submission

- Use the [Store build instructions](windows-msix.md) from the exact release
  revision. Verify the reserved Partner Center identity, x64 architecture,
  version and bundled notices. Exclude test packages and certificates.
- Publish the [privacy policy](privacy.md) at a stable public URL and verify
  it while signed out. Link the corresponding source revision from
  `SOURCE.txt` in the listing, including the build scripts.
- Confirm WebView2 availability and launch on the oldest supported Windows
  build. Repeat the USB disconnect and reconnect test on a clean PC.
- Provide real screenshots with no device identifiers or private filenames.
  Complete age ratings, select manual publication and review the
  [certification process](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-certification-process).
  Paste only the reviewer notes and capability justification into their
  respective fields.
