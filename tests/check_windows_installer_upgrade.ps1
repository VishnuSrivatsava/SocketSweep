$ErrorActionPreference = 'Stop'
$version = '1.4.1'
$baselineVersion = '1.4.0'
$arch = if ($env:WINDOWS_ARM64 -eq 'true') { 'arm64' } else { 'x64' }
$bundle = if ($arch -eq 'arm64') {
    'src-tauri/target/aarch64-pc-windows-msvc/release/bundle'
} else {
    'src-tauri/target/release/bundle'
}
$msiexec = Join-Path $env:SystemRoot 'System32/msiexec.exe'
$shell = New-Object -ComObject WScript.Shell
$installRegistryKey = 'HKCU:\Software\mathcuber\SocketSweep'
$hashes = @{
    'arm64-setup.exe' = 'd2f9d12c1744f1c9987e17cd651bfec8788cbf1bcac81772e45bfaf5ebac1f4c'
    'arm64_en-US.msi' = '83558eb73c426f2e4b22a5823e0c056d11fe863692cb1a83cd326b93fee48fce'
    'x64-setup.exe' = '2d339eece8905df3534d39e511f280f92b01840706d9661066f5ecf09f5fd30e'
    'x64_en-US.msi' = '1b3bfd70fca221582d26b32f86a48fe728092e5b655c6710a67eb92c7efd0e25'
}

function Invoke-Installer($exe, $arguments) {
    $log = $null
    if ($exe -eq $msiexec) {
        $log = Join-Path $env:RUNNER_TEMP "SocketSweep-msi-$([guid]::NewGuid()).log"
        $arguments += " /l*v `"$log`""
    }
    $process = Start-Process -FilePath $exe -ArgumentList $arguments -Wait -PassThru
    if ($process.ExitCode -notin 0, 3010) {
        if ($log -and (Test-Path -LiteralPath $log)) {
            Select-String -Path $log -Pattern 'Return value 3' -Context 10, 2 | Write-Host
        }
        throw "${exe}: exit code $($process.ExitCode)"
    }
}

foreach ($format in 'nsis', 'msi') {
    $suffix = if ($format -eq 'nsis') { "$arch-setup.exe" } else { "${arch}_en-US.msi" }
    $folder = Join-Path $env:RUNNER_TEMP "SocketSweep $format"
    $name = "SocketSweep_${baselineVersion}_$suffix"
    $baseline = Join-Path $env:RUNNER_TEMP $name
    $candidate = (Resolve-Path "$bundle/$format/SocketSweep_${version}_$suffix").Path
    $executable = Join-Path $folder 'SocketSweep.exe'
    $legacy = Join-Path $folder 'tauri-app.exe'
    $uninstaller = Join-Path $folder 'uninstall.exe'

    Write-Host "Clean install: $arch $format"
    if ($format -eq 'nsis') {
        Invoke-Installer $candidate "/S /D=$folder"
    } else {
        Invoke-Installer $msiexec "/i `"$candidate`" /qn /norestart INSTALLDIR=`"$folder`""
    }
    if (!(Test-Path -LiteralPath $executable -PathType Leaf)) {
        throw "Clean installation is missing $executable"
    }
    & (Join-Path $folder 'bin/adb.exe') version
    if ($LASTEXITCODE -ne 0) {
        throw "The installed ADB sidecar failed to start"
    }
    $app = Start-Process -FilePath $executable -PassThru
    try {
        $deadline = (Get-Date).AddSeconds(25)
        do {
            Start-Sleep -Milliseconds 250
            $app.Refresh()
        } until ($app.HasExited -or $app.MainWindowTitle -eq 'SocketSweep' -or (Get-Date) -gt $deadline)
        if ($app.HasExited -or $app.MainWindowTitle -ne 'SocketSweep') {
            throw "The installed app did not open a SocketSweep window"
        }
    } finally {
        if (!$app.HasExited) {
            $null = $app.CloseMainWindow()
            if (!$app.WaitForExit(5000)) {
                Stop-Process -Id $app.Id
                $app.WaitForExit()
            }
        }
    }
    if ($format -eq 'nsis') {
        Invoke-Installer $uninstaller '/S'
    } else {
        Invoke-Installer $msiexec "/x `"$candidate`" /qn /norestart"
    }
    if (Test-Path -LiteralPath $executable) {
        throw "Clean uninstall left $executable behind"
    }

    Write-Host "Upgrade from ${baselineVersion}: $arch $format"
    $url = "https://github.com/VishnuSrivatsava/SocketSweep/releases/download/v$baselineVersion/$name"
    curl.exe --fail --silent --show-error --location --retry 2 --output $baseline $url
    if ($LASTEXITCODE -ne 0 -or (Get-FileHash $baseline).Hash -ne $hashes[$suffix]) {
        throw "Download or checksum failed for $name"
    }
    if ($format -eq 'nsis') {
        Invoke-Installer $baseline "/S /D=$folder"
    } else {
        Invoke-Installer $msiexec "/i `"$baseline`" /qn /norestart INSTALLDIR=`"$folder`""
    }
    if (!(Test-Path -LiteralPath $legacy -PathType Leaf)) {
        throw "Baseline installation is missing $legacy"
    }
    if ($format -eq 'nsis') {
        Invoke-Installer $candidate '/S /UPDATE'
    } else {
        Invoke-Installer $msiexec "/i `"$candidate`" /qn /norestart"
    }
    if (!(Test-Path -LiteralPath $executable -PathType Leaf) -or (Test-Path -LiteralPath $legacy)) {
        throw "Upgrade did not replace the executable in $folder"
    }
    $programs = if ($format -eq 'nsis') {
        [Environment]::GetFolderPath('Programs')
    } else {
        [Environment]::GetFolderPath('CommonPrograms')
    }
    $shortcuts = @(Get-ChildItem -Path $programs -Filter SocketSweep.lnk -Recurse)
    if ($shortcuts.Count -ne 1 -or $shell.CreateShortcut($shortcuts[0].FullName).TargetPath -ne $executable) {
        throw "Upgrade left an unexpected Start Menu shortcut in $programs"
    }
    if ($format -eq 'nsis') {
        Invoke-Installer $uninstaller '/S'
        # NSIS retains the installation location after uninstall. The MSI
        # reads it on launch, so reset it before the clean MSI test.
        Remove-Item -LiteralPath $installRegistryKey -Recurse
    } else {
        Invoke-Installer $msiexec "/x `"$candidate`" /qn /norestart"
    }
    Write-Host "Passed: $arch $format installation and upgrade"
}
