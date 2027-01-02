#requires -Version 5.1
<#
.SYNOPSIS
    Installs the finished setup, checks the installed program and uninstalls it again.

.DESCRIPTION
    Changes the current user's account, so it is for a machine that is thrown away, such as
    the one of the release workflow. It refuses to run where PatchTray is installed. The
    program opens no window and no audio stream: it only runs with --check-engine.

.PARAMETER PackageDir
    Folder with the setup. Defaults to dist\rune in the repository.

.PARAMETER Signed
    Also require a valid signature on the setup and on every program and DLL it installs.
#>
[CmdletBinding()]
param(
    [string]$PackageDir,
    [switch]$Signed
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
if (-not $PackageDir) { $PackageDir = Join-Path $repo 'dist\rune' }
if ([IO.File]::ReadAllText((Join-Path $repo 'Cargo.toml')) -cnotmatch '(?m)^\[package\][^\[]*?^version\s*=\s*"([^"]+)"') {
    throw 'No package version found in Cargo.toml.'
}
$version = $Matches[1]
$setup = (Get-Item -LiteralPath (Join-Path $PackageDir "PatchTray-$version-windows-x64-setup.exe")).FullName

# The same places as in packaging\rune\installer.nsi.
$entry = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\io.patchtray.desktop'
$folder = Join-Path $env:LOCALAPPDATA 'Programs\PatchTray'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'PatchTray.lnk'
foreach ($path in $entry, $folder, $shortcut) {
    if (Test-Path -LiteralPath $path) { throw "$path exists: PatchTray is installed here. Nothing was changed." }
}

# The way version 0.5.7 installs an update: with these switches, and it closes only after the setup
# has started. Its mutex stands for it here. /S is for this check; 0.5.7 lets the setup show its pages.
$older = New-Object Threading.Mutex $false, 'io.patchtray.desktop-sim'
try {
    $process = Start-Process -FilePath $setup -ArgumentList '/P /R /UPDATE /ARGS /passive /S' -PassThru
    # Keeps the handle, without which the exit code is lost in Windows PowerShell.
    [void]$process.Handle
    if ($process.WaitForExit(3000)) { throw "Setup did not wait for the older version. It ended with exit code $($process.ExitCode)." }
    if (Test-Path -LiteralPath $folder) { throw 'Setup did not wait for the older version. It installed beside it.' }
}
finally { $older.Dispose() }
Write-Host 'ok    waited    until the older version had closed'
if (-not $process.WaitForExit(120000)) {
    $process.Kill()
    throw 'Setup did not finish within two minutes.'
}
if ($process.ExitCode -ne 0) { throw "Setup ended with exit code $($process.ExitCode)." }
foreach ($path in $entry, $shortcut) {
    if (-not (Test-Path -LiteralPath $path)) { throw "Setup did not create $path." }
}
$installed = (Get-ItemProperty -LiteralPath $entry).DisplayVersion
if ($installed -cne $version) { throw "Setup registered version '$installed', not $version." }
Write-Host "ok    installed $version in $folder"

if ($Signed) {
    $files = @($setup) + @(Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Extension -in '.exe', '.dll', '.vst3' } |
            ForEach-Object { $_.FullName })
    foreach ($file in $files) {
        $signature = Get-AuthenticodeSignature -LiteralPath $file
        if ($signature.Status -ne 'Valid') { throw "$file has no valid signature: $($signature.StatusMessage)" }
        Write-Host "ok    signed    $([IO.Path]::GetFileName($file))  by $($signature.SignerCertificate.GetNameInfo('SimpleName', $false))"
    }
}

# The program answers in JSON whether it can use its engine and its own effect.
$answer = [IO.Path]::GetTempFileName()
$errors = [IO.Path]::GetTempFileName()
try {
    $process = Start-Process -FilePath (Join-Path $folder 'PatchTray.exe') -ArgumentList '--check-engine' -PassThru `
        -RedirectStandardOutput $answer -RedirectStandardError $errors
    [void]$process.Handle
    if (-not $process.WaitForExit(120000)) {
        $process.Kill()
        throw 'PatchTray.exe --check-engine did not finish within two minutes.'
    }
    $text = [IO.File]::ReadAllText($answer).Trim()
    if ($process.ExitCode -ne 0) {
        throw "PatchTray.exe --check-engine ended with exit code $($process.ExitCode). $([IO.File]::ReadAllText($errors).Trim())"
    }
    if (-not ($text | ConvertFrom-Json).voice_available) { throw "The installed program does not accept its own effect: $text" }
    Write-Host "ok    engine    $text"
}
finally { Remove-Item -LiteralPath $answer, $errors -ErrorAction SilentlyContinue }

# The uninstaller continues in a copy of itself, so its exit says nothing.
Start-Process -FilePath (Join-Path $folder 'Uninstall.exe') -ArgumentList '/S' -Wait
$clock = [Diagnostics.Stopwatch]::StartNew()
do {
    $left = @($entry, $folder, $shortcut | Where-Object { Test-Path -LiteralPath $_ })
    if (-not $left.Count) { break }
    Start-Sleep -Milliseconds 250
} while ($clock.Elapsed.TotalSeconds -lt 60)
if ($left.Count) { throw "Uninstalling left $($left -join ', ')." }
Write-Host 'ok    uninstalled'
