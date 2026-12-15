# Installs the test MSIX on the CI runner, checks the packaged app starts its
# own adb.exe, and runs the Windows App Certification Kit (#222). Needs admin.
param(
  [Parameter(Mandatory)] [string]$Version,
  [string]$UpgradeVersion,
  [string]$OutDir = "msix-out"
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$versions = @($Version)
if ($UpgradeVersion) { $versions += $UpgradeVersion }
$outPath = (Resolve-Path $OutDir).Path
Import-Certificate -FilePath (Join-Path $outPath "SocketSweep_test.cer") -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" | Out-Null

foreach ($value in $versions) {
  $package = (Get-Item -LiteralPath (Join-Path $outPath "SocketSweep_${value}_x64_test.msix")).FullName
  Add-AppxPackage -Path $package
  $installed = Get-AppxPackage -Name "SocketSweep.Test" |
    Where-Object { $_.Version -eq "$value.0" -and $_.Architecture -eq "X64" } |
    Select-Object -First 1
  if (-not $installed) { throw "SocketSweep.Test $value.0 did not install" }
  Write-Host "Installed $($installed.PackageFullName) at $($installed.InstallLocation)"
}

foreach ($file in "SocketSweep.exe", "resources.pri", "bin\adb.exe", "bin\AdbWinApi.dll", "bin\AdbWinUsbApi.dll",
                    "bin\daemon", "bin\daemon-armeabi-v7a", "bin\daemon-x86", "bin\daemon-x86_64",
                    "bin\platform-tools-NOTICE.txt", "LICENSE", "SOURCE.txt") {
  if (-not (Test-Path -LiteralPath (Join-Path $installed.InstallLocation $file) -PathType Leaf)) {
    throw "Missing from the package: $file"
  }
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
$app = Get-CimInstance Win32_Process -Filter "Name = 'SocketSweep.exe'" |
  Where-Object { $_.ExecutablePath -eq (Join-Path $installed.InstallLocation "SocketSweep.exe") }
if (-not $app) { throw "The packaged app did not start" }
if (-not $adb) { throw "The packaged app did not start its bundled adb.exe" }
Write-Host "Packaged app is running and started $(@($adb)[0].ExecutablePath)"
foreach ($process in @($app) + @($adb)) {
  Stop-Process -Id $process.ProcessId -Force -ErrorAction SilentlyContinue
}

# Windows App Certification Kit, against the installed package.
$appcert = "${env:ProgramFiles(x86)}\Windows Kits\10\App Certification Kit\appcert.exe"
if (-not (Test-Path -LiteralPath $appcert -PathType Leaf)) {
  throw "Windows App Certification Kit is not installed on this runner"
}
$report = Join-Path $outPath "wack-report.xml"
if (Test-Path -LiteralPath $report) { Remove-Item -LiteralPath $report }
& $appcert reset | Out-Null
if ($LASTEXITCODE -ne 0) { throw "appcert reset failed ($LASTEXITCODE)" }
& $appcert test -appxpackagepath $package -reportoutputpath $report
$exitCode = $LASTEXITCODE
Write-Host "appcert exit code: $exitCode"
if (-not (Test-Path -LiteralPath $report -PathType Leaf)) {
  throw "Windows App Certification Kit did not produce a report"
}
[xml]$xml = Get-Content -Raw -LiteralPath $report
$result = $xml.SelectSingleNode("/REPORT/@OVERALL_RESULT")
$overall = if ($result) { $result.Value.Trim() } else { "<missing>" }
Write-Host "Overall result: $overall"
foreach ($test in $xml.SelectNodes("//TEST")) {
  $result = $test.SelectSingleNode("RESULT")
  if ($result -and $result.InnerText -ne "PASS") {
    Write-Host "  $($test.NAME): $($result.InnerText)"
  }
}
if ($overall -cne "PASS" -or $exitCode -ne 0) {
  throw "Windows App Certification Kit failed (result: $overall, exit code: $exitCode)"
}
