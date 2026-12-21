# Launch both fixture versions under their installed MSIX identities.
param(
  [ValidateSet("x64", "arm64")] [string]$Architecture = "x64",
  [Parameter(Mandatory)] [string]$OutDir
)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
$Architecture = $Architecture.ToLowerInvariant()

$outPath = (Resolve-Path $OutDir).Path
$name = "SocketSweep.HistoryTest"
Import-Certificate -FilePath (Join-Path $outPath "SocketSweep_test.cer") -CertStoreLocation "Cert:\LocalMachine\TrustedPeople" | Out-Null

function Invoke-HistoryFixture([string]$Version) {
  $report = Join-Path $outPath "history-$Version.json"
  if (Test-Path -LiteralPath $report) { Remove-Item -LiteralPath $report }
  Add-AppxPackage -Path (Join-Path $outPath "SocketSweep_${Version}_${Architecture}_history-test.msix") -ForceApplicationShutdown
  $installed = Get-AppxPackage -Name $name | Where-Object { $_.Version -eq "$Version.0" -and $_.Architecture -eq $Architecture }
  if (-not $installed) { throw "$name $Version.0 did not install" }

  Start-Process "explorer.exe" "shell:AppsFolder\$($installed.PackageFamilyName)!SocketSweep"
  $deadline = (Get-Date).AddSeconds(60)
  do {
    if (Test-Path -LiteralPath $report) {
      $result = Get-Content -Raw -LiteralPath $report | ConvertFrom-Json -AsHashtable
      if ($result.Contains("error")) { throw "MSIX history fixture $Version failed: $($result.error)" }
      return $result.comparison
    }
    Start-Sleep -Milliseconds 250
  } while ((Get-Date) -lt $deadline)
  throw "$name $Version.0 did not produce a history report"
}

$first = Invoke-HistoryFixture "1.0.0"
if ($first.first -ne $true -or $null -ne $first.previous) {
  throw "The first scan did not create a new history baseline"
}
Write-Host "1.0.0.0 wrote a new scan baseline"

$after = Invoke-HistoryFixture "1.0.1"
if ($after.first -ne $false -or $after.previous.total_size -ne 17 -or
    $after.delta.size -ne 12 -or $after.delta.files -ne 0 -or $after.delta.dirs -ne 0) {
  throw "The upgrade did not recover the expected baseline: $($after | ConvertTo-Json -Compress)"
}
Write-Host "1.0.1.0 recovered the pre-upgrade scan (17 bytes) and reported a 12-byte delta"
