# Windows MSIX pilot

The x64 pilot tests packaged USB discovery and scan history for [#222](https://github.com/VishnuSrivatsava/SocketSweep/issues/222). The package needs the [Evergreen WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/#download-section). Windows 11 normally includes it. If it is missing, install the x64 Evergreen Runtime before launching SocketSweep. The MSIX does not run the Tauri installer bootstrapper.

## Test on Windows 11 x64

1. Download and extract `msix-test-x64` from one successful GitHub Actions run. Both packages and `SocketSweep_test.cer` must come from that run.
2. Open PowerShell as administrator from the extracted folder and import the public test certificate:

   ```powershell
   Import-Certificate -FilePath .\SocketSweep_test.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
   ```

3. In PowerShell as your normal Windows user, install the first package:

   ```powershell
   Add-AppxPackage -Path .\SocketSweep_1.0.0_x64_test.msix
   ```

4. Open SocketSweep from Start. Connect an Android 12+ phone by USB with USB debugging enabled, authorize the PC on the phone, and complete a scan. Disconnect and reconnect in SocketSweep and rescan. Confirm the completed scan shows a comparison with the previous scan.
5. Quit SocketSweep and install the second package over the first:

   ```powershell
   Add-AppxPackage -Path .\SocketSweep_1.0.1_x64_test.msix
   Get-AppxPackage -Name SocketSweep.Test | Select-Object Name, Version
   ```

6. Reopen it and scan the same phone and location. Confirm the comparison still uses the previous scan from before the upgrade. Report the Windows version, phone model, and whether discovery, scanning, reconnecting and history all worked.

## Build and source

Use a clean checkout, the Windows SDK, and the [development setup](development.md). Stage the pinned Windows Platform-Tools files and build all four Android daemon ABIs as in `build.yml`. Run `npm run tauri -- build` on Windows x64, then run:

```powershell
& src-tauri/windows/msix/build-msix.ps1 -Version 1.0.0 -UpgradeVersion 1.0.1 -OutDir msix-out
& src-tauri/windows/msix/test-msix.ps1 -Version 1.0.0 -UpgradeVersion 1.0.1 -OutDir msix-out
```

The smoke script installs both versions on the runner, launches the upgraded app, checks that it starts its bundled ADB, and requires a passing WACK report. Use a fresh Windows VM or runner for the smoke script.

CI separately installs two fixture packages under the `SocketSweep.HistoryTest`
identity. The first app writes a baseline through the regular history code using
a verified scan stream with zero access errors. After an in-place upgrade, the
second app must find that baseline and report the expected delta. This exercises
the packaged app data directory and real history persistence without phone
hardware. The fixture packages are kept out of the tester download.

For a Store upload build, use `-StoreUpload -Version <release-version> -OutDir msix-upload` from a checkout with the release version recorded in the source. This switches to the Partner Center identity and produces an unsigned package. Before submission, publish the matching source and give the Store listing a link to it. The package includes `LICENSE` and `SOURCE.txt` with the exact commit. The build puts a Git archive of that commit alongside the packages.

For builds with **Support development**, disclose the external support options in
Partner Center certification notes. The setup button opens the [README Support
section](https://github.com/VishnuSrivatsava/SocketSweep#support) in the default
browser. GitHub Sponsors and PayPal handle optional contributions externally.
SocketSweep collects no payment details and unlocks no features for contributors.
Recheck [Store policy 10.8](https://learn.microsoft.com/en-us/windows/apps/publish/store-policies#108-financial-transactions)
if the payment flow or sponsor benefits change.

On the pilot PR, Windows CI checks an unsigned x64 package with the reserved
Store identity and a trial version of 1.8.2.0, along with its matching source
archive. This checks package structure and identity before Partner Center
certification. Use only the signed test packages for local install testing.

## Windows Platform-Tools notices

The workflow pins and verifies Google's r37.0.1 Windows archive. All three Windows installer formats copy the unmodified archive notice as `bin\platform-tools-NOTICE.txt`. The [SDK terms §3.5](https://developer.android.com/tools/releases/platform-tools/) assign open-source components to their own license terms.

- `adb.exe` maps to AOSP's [ADB build and Apache-2.0 license metadata](https://android.googlesource.com/platform/packages/modules/adb/+/refs/heads/main/Android.bp).
- `AdbWinApi.dll` maps to the AOSP [AdbWinApi module](https://android.googlesource.com/platform/development/+/57af4d93d/host/windows/Android.bp) and [USB API source](https://android.googlesource.com/platform/development/+/57af4d93d/host/windows/usb/api/), under Apache-2.0.
- `AdbWinUsbApi.dll` maps to the AOSP [AdbWinUsbApi module](https://android.googlesource.com/platform/development/+/57af4d93d/host/windows/Android.bp) and [WinUSB API source](https://android.googlesource.com/platform/development/+/57af4d93d/host/windows/usb/winusb/), under Apache-2.0.

The module definitions identify the upstream licenses. The older AOSP prebuilt DLLs at that revision have different hashes from the r37.0.1 DLLs. The official archive and its original notice identify the distribution used by this build.

The `v1.9.0` tag workflow also builds and checks the unsigned x64 Store MSIX
from that tag. Download `msix-store-1.9.0-x64` from the tag run for Partner
Center. It is a separate artifact from the public GitHub installers.
