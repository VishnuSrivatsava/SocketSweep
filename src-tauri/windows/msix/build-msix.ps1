# Builds an x64 or ARM64 MSIX from an existing release Tauri build (#222).
param(
  [ValidateSet("x64", "arm64")] [string]$Architecture = "x64",
  [Parameter(Mandatory)] [string]$Version,
  [string]$UpgradeVersion,
  [switch]$StoreUpload,
  [string]$HistoryTestExe,
  [string]$OutDir = "msix-out"
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Architecture = $Architecture.ToLowerInvariant()

if ($StoreUpload -and $UpgradeVersion) {
  throw "UpgradeVersion is only for test packages"
}
if ($HistoryTestExe -and ($StoreUpload -or $Version -ne "1.0.0" -or $UpgradeVersion -ne "1.0.1")) {
  throw "The CI history test requires versions 1.0.0 and 1.0.1 and the test identity"
}
$versions = @($Version)
if ($UpgradeVersion) { $versions += $UpgradeVersion }
foreach ($value in $versions) {
  if ($value -notmatch '^(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})\.(0|[1-9][0-9]{0,4})$' -or
      [version]$value -ge [version]'65536.0.0' -or
      ([version]$value).Minor -gt 65535 -or ([version]$value).Build -gt 65535 -or
      ([version]$value).Major -eq 0) {
    throw "MSIX version must be X.Y.Z with components up to 65535 and a nonzero major version: $value"
  }
}
if ($UpgradeVersion -and [version]$UpgradeVersion -le [version]$Version) {
  throw "UpgradeVersion must be higher than Version"
}

$name = "SocketSweep.Test"
$publisher = "CN=SocketSweep Test"
$publisherDisplayName = "SocketSweep"
$variant = "test"
if ($StoreUpload) {
  $name = "VishnuSrivatsava.SocketSweep"
  $publisher = "CN=B07ABFAD-050D-4E30-B879-DF8887CC8B10"
  $publisherDisplayName = "Vishnu Srivatsava"
  $variant = "store-upload"
}

$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path # src-tauri
$targetDir = Join-Path $root "target"
if ($Architecture -eq "arm64") {
  $targetDir = Join-Path $targetDir "aarch64-pc-windows-msvc"
}
$appBinary = Join-Path $targetDir "release\SocketSweep.exe"
if ($HistoryTestExe) {
  $appBinary = (Resolve-Path -LiteralPath $HistoryTestExe).Path
  $name = "SocketSweep.HistoryTest"
  $variant = "history-test"
}

# Refuse mismatched payloads even for locally built or fixture packages.
function Assert-PeMachine([string]$Path, [int]$Expected) {
  $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
  try {
    $reader.BaseStream.Position = 0x3c
    $reader.BaseStream.Position = $reader.ReadUInt32()
    if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne $Expected) {
      throw "Unexpected PE architecture in $Path (expected machine $Expected)"
    }
  } finally {
    $reader.Dispose()
  }
}
$machine = if ($Architecture -eq "arm64") { 0xaa64 } else { 0x8664 }
Assert-PeMachine $appBinary $machine
foreach ($file in "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll") {
  Assert-PeMachine (Join-Path $root "bin\$file") 0x014c
}

$repo = Split-Path -Parent $root
$revision = git -C $repo rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $revision -notmatch '^[0-9a-f]{40}$') {
  throw "Cannot identify the source revision"
}
# Cross-compilation overwrites the checked-in arm64 daemon with a build output.
$changes = git -C $repo status --porcelain --untracked-files=no -- . ':(exclude)src-tauri/bin/daemon'
if ($LASTEXITCODE -ne 0 -or $changes) {
  throw "Build MSIX from a clean checkout so SOURCE.txt identifies the packaged source"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$outPath = (Resolve-Path $OutDir).Path
$layout = Join-Path $outPath "layout-$([guid]::NewGuid())"
$priConfig = Join-Path $outPath "priconfig-$([guid]::NewGuid()).xml"
$certificate = $null

try {
  New-Item -ItemType Directory -Force (Join-Path $layout "bin"), (Join-Path $layout "Assets") | Out-Null

  Copy-Item -LiteralPath $appBinary -Destination (Join-Path $layout "SocketSweep.exe")
  foreach ($file in "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "platform-tools-NOTICE.txt", "daemon", "daemon-armeabi-v7a", "daemon-x86", "daemon-x86_64") {
    Copy-Item (Join-Path $root "bin\$file") (Join-Path $layout "bin\$file")
  }

  # Tile images: base assets plus scale/unplated MSIX qualifiers indexed into resources.pri.
  foreach ($asset in "Square44x44Logo.png", "Square150x150Logo.png", "StoreLogo.png") {
    Copy-Item (Join-Path $root "icons\$asset") (Join-Path $layout "Assets\$asset")
  }
  $msixIcons = Join-Path $root "icons\msix"
  if (Test-Path -LiteralPath $msixIcons) {
    Copy-Item (Join-Path $msixIcons "*.png") (Join-Path $layout "Assets")
  }

  Copy-Item (Join-Path $repo "LICENSE") $layout
  @"
SocketSweep is distributed under the GNU General Public License, version 3.
Corresponding source, including the build and packaging scripts:
https://github.com/VishnuSrivatsava/SocketSweep/tree/$revision

socketsweep-source.zip alongside the package contains
the source of that exact revision.
"@ | Set-Content -LiteralPath (Join-Path $layout "SOURCE.txt") -Encoding utf8

  $template = Get-Content -Raw (Join-Path $PSScriptRoot "AppxManifest.xml")
  $template = $template.Replace("{{NAME}}", $name).Replace("{{PUBLISHER}}", $publisher)
  $template = $template.Replace("{{PUBLISHER_DISPLAY_NAME}}", $publisherDisplayName)
  $template = $template.Replace("{{ARCH}}", $Architecture)

  # SDK tools run on the build host. Some ARM runners only have complete x64 kits.
  $hostArch = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString().ToLowerInvariant()
  $toolArchs = if ($hostArch -eq "arm64") { "arm64", "x64" } else { "x64" }
  $sdkBin = $null
  foreach ($toolArch in $toolArchs) {
    $kits = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\$toolArch\makeappx.exe" |
      Sort-Object FullName -Descending
    foreach ($kit in $kits) {
      if ((Test-Path (Join-Path $kit.DirectoryName "makepri.exe")) -and
          ($StoreUpload -or (Test-Path (Join-Path $kit.DirectoryName "signtool.exe")))) {
        $sdkBin = $kit.DirectoryName
        break
      }
    }
    if ($sdkBin) { break }
  }
  if (-not $sdkBin) { throw "No complete Windows SDK toolset found for $hostArch" }
  Write-Host "Packaging $Architecture using $sdkBin"
  $makepri = Join-Path $sdkBin "makepri.exe"
  & $makepri createconfig /cf $priConfig /dq en-US /o
  if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed ($LASTEXITCODE)" }

  if (-not $StoreUpload) {
    $certificate = New-SelfSignedCertificate -Type Custom -Subject $publisher -KeyUsage DigitalSignature `
      -FriendlyName "SocketSweep MSIX test" -CertStoreLocation "Cert:\CurrentUser\My" `
      -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}") -NotAfter (Get-Date).AddDays(90)
  }

  $serial = "msix-fixture-$([guid]::NewGuid())"
  foreach ($value in $versions) {
    if ($HistoryTestExe) {
      @{
        report = Join-Path $outPath "history-$value.json"
        serial = $serial
        after_upgrade = $value -eq $UpgradeVersion
      } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $layout "history-test.json") -Encoding utf8
    }
    $manifest = $template.Replace("{{VERSION}}", "$value.0")
    Set-Content -LiteralPath (Join-Path $layout "AppxManifest.xml") -Value $manifest -Encoding utf8
    & $makepri new /pr $layout /cf $priConfig /mn (Join-Path $layout "AppxManifest.xml") /in $name /of (Join-Path $layout "resources.pri") /o
    if ($LASTEXITCODE -ne 0) { throw "makepri new failed ($LASTEXITCODE)" }
    $package = Join-Path $outPath "SocketSweep_${value}_${Architecture}_${variant}.msix"
    & (Join-Path $sdkBin "makeappx.exe") pack /o /d $layout /p $package
    if ($LASTEXITCODE -ne 0) { throw "makeappx failed ($LASTEXITCODE)" }

    if ($certificate) {
      & (Join-Path $sdkBin "signtool.exe") sign /fd SHA256 /sha1 $certificate.Thumbprint $package
      if ($LASTEXITCODE -ne 0) { throw "signtool failed ($LASTEXITCODE)" }
    }
  }

  if ($certificate) {
    Export-Certificate -Cert $certificate -FilePath (Join-Path $outPath "SocketSweep_test.cer") | Out-Null
  }
  if (-not $HistoryTestExe) {
    $sourceArchive = Join-Path $outPath "socketsweep-source.zip"
    git -C $repo archive --format=zip --output $sourceArchive $revision
    if ($LASTEXITCODE -ne 0) { throw "Cannot archive the corresponding source" }
  }
} finally {
  if ($certificate) { Remove-Item "Cert:\CurrentUser\My\$($certificate.Thumbprint)" }
  if (Test-Path -LiteralPath $priConfig) { Remove-Item -Force -LiteralPath $priConfig }
  if (Test-Path -LiteralPath $layout) { Remove-Item -Recurse -Force -LiteralPath $layout }
}
Get-ChildItem -LiteralPath $outPath | Format-Table Name, Length
