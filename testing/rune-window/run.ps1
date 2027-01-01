#Requires -Version 7
<#
.SYNOPSIS
Runs the window test in an already built PatchTray.exe. See README.md. Builds nothing.
.PARAMETER PatchTrayExe
A Rune PatchTray.exe built with `--features inspection`.
.PARAMETER RequireGpu
Fail if only Rune's CPU painter drew.
.PARAMETER RequireUia
Read the actual Windows UI Automation tree for the isolated test window.
.PARAMETER CpuOnly
Ask Rune to stay on the CPU renderer and verify the result.
.PARAMETER StartHidden
Verify background setup and wake handling before opening the editor.
.PARAMETER EndSession
Leave as Windows ends a session, with the window open, instead of by quitting.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PatchTrayExe,
    [switch]$RequireGpu,
    [switch]$RequireUia,
    [switch]$CpuOnly,
    [switch]$StartHidden,
    [switch]$EndSession
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$exe = (Resolve-Path -LiteralPath $PatchTrayExe).Path
# A build without the test would ignore the flag and open the normal app, so look for the flag first.
# Latin-1 maps every byte to one character, which makes a plain text search reliable.
$bytes = [IO.File]::ReadAllBytes($exe)
if (-not [Text.Encoding]::Latin1.GetString($bytes).Contains('usage: --inspect-window')) {
    throw "$exe has no window test. Build it with --features inspection."
}

$start = [Diagnostics.ProcessStartInfo]::new($exe)
if ($CpuOnly -and $RequireGpu) { throw '-CpuOnly and -RequireGpu are mutually exclusive.' }
$start.ArgumentList.Add('--inspect-window')
if ($CpuOnly) { $start.ArgumentList.Add('--cpu-only') }
if ($RequireGpu) { $start.ArgumentList.Add('--require-gpu') }
if ($RequireUia) { $start.ArgumentList.Add('--require-uia') }
if ($StartHidden) { $start.ArgumentList.Add('--start-hidden') }
if ($EndSession) { $start.ArgumentList.Add('--end-session') }
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true

$process = [Diagnostics.Process]::Start($start)
$output = $process.StandardOutput.ReadToEndAsync()
$errors = $process.StandardError.ReadToEndAsync()
# The test stops itself after 75 seconds. This is only for a parent process that is stuck.
if (-not $process.WaitForExit(100000)) {
    $process.Kill($true)
    throw 'The window test did not finish and was stopped.'
}

$text = $output.GetAwaiter().GetResult().Trim()
$text
$problem = $errors.GetAwaiter().GetResult().Trim()
if ($problem) { Write-Host $problem }
if ($process.ExitCode -eq 0 -and $text -notmatch '(?m)^PASS \{') {
    Write-Host 'FAIL  The test exited with 0 but printed no PASS line.'
    exit 1
}
if ($process.ExitCode -eq 0 -and ($RequireUia -or $CpuOnly)) {
    $report = ($text -split "`n" | Where-Object { $_ -match '^PASS \{' }) -replace '^PASS ', '' | ConvertFrom-Json
    if ($RequireUia -and $report.uia.checked -ne $true) { throw 'The UI Automation client did not validate the window.' }
    if ($CpuOnly -and $report.renderer -ne 'cpu') { throw 'Rune did not stay on the CPU painter.' }
}
exit $process.ExitCode
