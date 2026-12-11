# Builds an x64 MSIX test package from an existing `tauri build` (#222).
# It lays the files out exactly as the MSI installs them (SocketSweep.exe with
# bin\adb.exe, its DLLs and the phone helpers beside it), so the app finds
# them the same way. The package is signed with a throwaway certificate whose
# subject equals the Publisher; the Store re-signs a submitted package.
param(
  [string]$Name = "SocketSweep.Test",
  [string]$Publisher = "CN=SocketSweep Test",
  [string]$PublisherDisplayName = "SocketSweep",
  [Parameter(Mandatory)] [string]$Version,
  [string]$OutDir = "msix-out"
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "Version must be X.Y.Z, got '$Version'" }
$packageVersion = "$Version.0"  # the Store requires the fourth part to be 0

$root = Resolve-Path (Join-Path $PSScriptRoot "..\..")       # src-tauri
$layout = Join-Path $OutDir "layout"
Remove-Item -Recurse -Force $OutDir -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force (Join-Path $layout "bin"), (Join-Path $layout "Assets") | Out-Null

Copy-Item (Join-Path $root "target\release\SocketSweep.exe") $layout
foreach ($file in "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "daemon", "daemon-armeabi-v7a", "daemon-x86", "daemon-x86_64") {
  Copy-Item (Join-Path $root "bin\$file") (Join-Path $layout "bin\$file")
}

# Tile images: `tauri icon` already made them at the sizes the manifest names.
foreach ($asset in "Square44x44Logo.png", "Square150x150Logo.png", "StoreLogo.png") {
  Copy-Item (Join-Path $root "icons\$asset") (Join-Path $layout "Assets\$asset")
}

$escape = { param($text) [System.Security.SecurityElement]::Escape($text) }
$manifest = Get-Content -Raw (Join-Path $PSScriptRoot "AppxManifest.xml")
$manifest = $manifest.Replace("{{NAME}}", (& $escape $Name)).Replace("{{PUBLISHER}}", (& $escape $Publisher))
$manifest = $manifest.Replace("{{PUBLISHER_DISPLAY_NAME}}", (& $escape $PublisherDisplayName)).Replace("{{VERSION}}", $packageVersion)
Set-Content -Path (Join-Path $layout "AppxManifest.xml") -Value $manifest -Encoding utf8

$kit = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" | Sort-Object FullName | Select-Object -Last 1
if (-not $kit) { throw "makeappx.exe not found in the Windows SDK" }
$sdkBin = $kit.DirectoryName
$package = Join-Path $OutDir "SocketSweep_${Version}_x64_test.msix"
& (Join-Path $sdkBin "makeappx.exe") pack /o /d $layout /p $package
if ($LASTEXITCODE) { throw "makeappx failed ($LASTEXITCODE)" }

$certificate = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature `
  -FriendlyName "SocketSweep MSIX test" -CertStoreLocation "Cert:\CurrentUser\My" `
  -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}") -NotAfter (Get-Date).AddDays(90)
& (Join-Path $sdkBin "signtool.exe") sign /fd SHA256 /sha1 $certificate.Thumbprint $package
if ($LASTEXITCODE) { throw "signtool failed ($LASTEXITCODE)" }
Export-Certificate -Cert $certificate -FilePath (Join-Path $OutDir "SocketSweep_test.cer") | Out-Null
Remove-Item "Cert:\CurrentUser\My\$($certificate.Thumbprint)"

Remove-Item -Recurse -Force $layout
Get-ChildItem $OutDir | Format-Table Name, Length
