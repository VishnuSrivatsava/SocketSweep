# Installs the test MSIX on the CI runner, checks the packaged app starts its
# own adb.exe, and runs the Windows App Certification Kit (#222). Needs admin.
param([string]$OutDir = "msix-out")
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$package = Get-ChildItem (Join-Path $OutDir "*.msix") | Select-Object -First 1
Import-Certificate -FilePath (Join-Path $OutDir "SocketSweep_test.cer") -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" | Out-Null
Add-AppxPackage -Path $package.FullName
$installed = Get-AppxPackage | Where-Object { $_.Name -like "SocketSweep*" } | Select-Object -First 1
if (-not $installed) { throw "The package did not install" }
Write-Host "Installed $($installed.PackageFullName) at $($installed.InstallLocation)"
foreach ($file in "SocketSweep.exe", "bin\adb.exe", "bin\AdbWinApi.dll", "bin\AdbWinUsbApi.dll", "bin\daemon") {
  if (-not (Test-Path (Join-Path $installed.InstallLocation $file))) { throw "Missing from the package: $file" }
}

# Launch it the way the Start menu does; at start the app runs `adb track-devices`.
Start-Process "explorer.exe" "shell:AppsFolder\$($installed.PackageFamilyName)!SocketSweep"
$adb = $null
foreach ($attempt in 1..60) {
  Start-Sleep -Seconds 1
  $adb = Get-CimInstance Win32_Process -Filter "Name = 'adb.exe'" |
    Where-Object { $_.ExecutablePath -and $_.ExecutablePath.StartsWith($installed.InstallLocation, [StringComparison]::OrdinalIgnoreCase) }
  if ($adb) { break }
}
$app = Get-Process -Name SocketSweep -ErrorAction SilentlyContinue
if (-not $app) { throw "The packaged app did not start" }
if (-not $adb) { throw "The packaged app did not start its bundled adb.exe" }
Write-Host "Packaged app is running and started $(@($adb)[0].ExecutablePath)"
Stop-Process -Name SocketSweep -Force
Get-Process -Name adb -ErrorAction SilentlyContinue | Stop-Process -Force

# Windows App Certification Kit, against the installed package.
$appcert = "${env:ProgramFiles(x86)}\Windows Kits\10\App Certification Kit\appcert.exe"
if (-not (Test-Path $appcert)) {
  Write-Warning "Windows App Certification Kit is not installed on this runner; skipped"
  return
}
$report = Join-Path (Resolve-Path $OutDir) "wack-report.xml"
& $appcert reset | Out-Null
& $appcert test -appxpackagepath $package.FullName -reportoutputpath $report
Write-Host "appcert exit code: $LASTEXITCODE"
if (Test-Path $report) {
  [xml]$xml = Get-Content $report
  Write-Host "Overall result: $($xml.REPORT.OVERALL_RESULT)"
  foreach ($test in $xml.SelectNodes("//TEST")) {
    if ($test.RESULT.InnerText -ne "PASS") { Write-Host "  $($test.NAME): $($test.RESULT.InnerText)" }
  }
}
