# Installs the test MSIX on the CI runner, checks the packaged app starts its
# own adb.exe, and runs the Windows App Certification Kit (#222). Needs admin.
param(
  [ValidateSet("x64", "arm64")] [string]$Architecture = "x64",
  [Parameter(Mandatory)] [string]$Version,
  [string]$UpgradeVersion,
  [string]$OutDir = "msix-out"
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Architecture = $Architecture.ToLowerInvariant()

$versions = @($Version)
if ($UpgradeVersion) { $versions += $UpgradeVersion }
$outPath = (Resolve-Path $OutDir).Path
Import-Certificate -FilePath (Join-Path $outPath "SocketSweep_test.cer") -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" | Out-Null

foreach ($value in $versions) {
  $package = (Get-Item -LiteralPath (Join-Path $outPath "SocketSweep_${value}_${Architecture}_test.msix")).FullName
  Add-AppxPackage -Path $package
  $installed = Get-AppxPackage -Name "SocketSweep.Test" |
    Where-Object { $_.Version -eq "$value.0" -and $_.Architecture -eq $Architecture } |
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

# WindowsApps blocks direct execution from outside the package. Exercise
# the staged tools first, then check the app starts the installed tracker.
& (Join-Path $PSScriptRoot "..\..\bin\adb.exe") version
if ($LASTEXITCODE -ne 0) { throw "Staged ADB failed to run" }
$adbPath = Join-Path $installed.InstallLocation "bin\adb.exe"

Start-Process "explorer.exe" "shell:AppsFolder\$($installed.PackageFamilyName)!SocketSweep"
foreach ($attempt in 1..60) {
  Start-Sleep -Seconds 1
  $app = Get-CimInstance Win32_Process -Filter "Name = 'SocketSweep.exe'" |
    Where-Object { $_.ExecutablePath -eq (Join-Path $installed.InstallLocation "SocketSweep.exe") } |
    Select-Object -First 1
  if (-not $app) { continue }
  $children = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($app.ProcessId)"
  $adb = $children | Where-Object { $_.ExecutablePath -eq $adbPath -and $_.CommandLine -match 'track-devices' }
  $webview = $children | Where-Object { $_.Name -eq 'msedgewebview2.exe' }
  $window = Get-Process -Id $app.ProcessId
  if ($adb -and $webview -and $window.MainWindowHandle -ne 0) { break }
}
if (-not $app) { throw "The packaged app did not start" }
if (-not $adb) { throw "The packaged app did not start its bundled ADB tracker" }
if (-not $webview) { throw "The packaged app did not start WebView2" }
Write-Host "$Architecture app started WebView2 and $adbPath"
if (-not $window.CloseMainWindow() -or -not $window.WaitForExit(15000)) {
  throw "Packaged app did not exit on window close"
}
# The shared ADB server can outlive the app, but its tracker must exit.
foreach ($tracker in $adb) {
  $client = Get-Process -Id $tracker.ProcessId -ErrorAction SilentlyContinue
  if ($client -and -not $client.WaitForExit(5000)) { throw "ADB tracker survived window close" }
}

# Windows App Certification Kit, against the installed package.
$appcert = "${env:ProgramFiles(x86)}\Windows Kits\10\App Certification Kit\appcert.exe"
if (-not (Test-Path -LiteralPath $appcert -PathType Leaf)) {
  # The SDK ships WACK for x86/x64 hosts only. Keep x64 mandatory, and
  # require a passing report on ARM64 too if the kit becomes available.
  if ($Architecture -eq "arm64" -and [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq "Arm64") {
    Write-Warning "ARM64 WACK unavailable on this host. No certification report was generated."
    if ($env:GITHUB_ACTIONS) {
      "### ARM64 WACK unavailable" >> $env:GITHUB_STEP_SUMMARY
      "No kit installed on the native ARM64 runner. Package activation and shutdown passed." >> $env:GITHUB_STEP_SUMMARY
    }
    return
  }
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
