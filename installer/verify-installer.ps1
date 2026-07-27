<#
.SYNOPSIS
    Phase 3 verification matrix for the PatchTray Burn bootstrapper.

.DESCRIPTION
    Runs the automatable half of the Phase 3 matrix from
    docs/burn-bootstrapper-installer-plan.md: silent install, ARP
    registration, repair, reinstall, silent uninstall, and exit codes.

    THIS MODIFIES THE MACHINE. It performs real per-machine installs and
    uninstalls. Run it on a snapshot-capable VM, elevated, and revert the
    snapshot afterwards. It refuses to run without -Force.

    The interactive cases (cancel mid-apply, files-in-use, UAC parenting,
    uninstall from the Settings UI) cannot be automated because they need a
    human at the keyboard. They are printed as a checklist at the end.

.PARAMETER SetupExe
    Path to PatchTraySetup.exe.

.PARAMETER ExpectedVersion
    Version string expected in the Add/Remove Programs entry, e.g. "0.4.2".

.PARAMETER MsiPath
    Optional. Path to the raw PatchTray MSI. Enables the Phase 4 probes,
    which answer the ARP-coherence question in
    docs/burn-bootstrapper-installer-plan.md.

.PARAMETER UpdateMsiPath
    Optional but strongly recommended. Path to a raw MSI of a HIGHER version
    than the bundle, simulating what the Tauri updater actually downloads.
    Without it, P4-2 installs the same ProductCode the bundle already
    installed, which msiexec treats as a maintenance reinstall — that leaves
    existing ARP values alone and reports a false "coherent" result. Tauri
    regenerates the ProductCode on every build, so only a higher-version MSI
    exercises the major-upgrade path that can strand the bundle registration.

.PARAMETER Force
    Required. Acknowledges that this installs and uninstalls software.

.EXAMPLE
    .\verify-installer.ps1 -SetupExe .\PatchTraySetup.exe -ExpectedVersion 0.4.2 -Force

.EXAMPLE
    .\verify-installer.ps1 -SetupExe .\PatchTraySetup.exe -ExpectedVersion 0.4.2 `
        -MsiPath ..\src-tauri\target\release\bundle\msi\PatchTray_0.4.2_x64_en-US.msi -Force
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [string]$SetupExe,
    [Parameter(Mandatory = $true)] [string]$ExpectedVersion,
    [string]$MsiPath,
    [string]$UpdateMsiPath,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

if (-not $Force) {
    throw "This script installs and uninstalls PatchTray per-machine. Re-run with -Force on a VM you can revert."
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Run elevated: a per-machine bundle cannot install without administrator rights."
}

$SetupExe = (Resolve-Path -LiteralPath $SetupExe).Path
$logDir = Join-Path $env:TEMP "patchtray-verify"
New-Item -ItemType Directory -Force -Path $logDir | Out-Null

$script:Results = [System.Collections.Generic.List[object]]::new()

function Add-Result {
    param([string]$Name, [bool]$Passed, [string]$Detail)
    $script:Results.Add([pscustomobject]@{ Check = $Name; Passed = $Passed; Detail = $Detail })
    $tag = if ($Passed) { "PASS" } else { "FAIL" }
    $colour = if ($Passed) { "Green" } else { "Red" }
    Write-Host ("[{0}] {1} — {2}" -f $tag, $Name, $Detail) -ForegroundColor $colour
}

# Phase 4 probes measure a design question, not a defect in our code, so they
# are reported separately from the pass/fail matrix.
$script:Observations = [System.Collections.Generic.List[object]]::new()

function Add-Observation {
    param([string]$Name, [string]$Finding, [string]$Implication)
    $script:Observations.Add([pscustomobject]@{ Probe = $Name; Finding = $Finding; Implication = $Implication })
    Write-Host ("[DATA] {0} — {1}" -f $Name, $Finding) -ForegroundColor Cyan
    Write-Host ("        => {0}" -f $Implication) -ForegroundColor DarkGray
}

function Invoke-Setup {
    param([string[]]$Arguments, [string]$LogName)
    $log = Join-Path $logDir "$LogName.log"
    $all = @($Arguments) + @("-log", $log)
    $p = Start-Process -FilePath $SetupExe -ArgumentList $all -PassThru -Wait
    # Burn relaunches itself from a clean room; wait for the real process too.
    while (Get-Process -Name "PatchTraySetup" -ErrorAction SilentlyContinue) { Start-Sleep -Milliseconds 500 }
    [pscustomobject]@{ ExitCode = $p.ExitCode; Log = $log }
}

function Get-ArpEntries {
    # HKCU matters: the Tauri MSI lands in %LOCALAPPDATA%\PatchTray, so a
    # per-user install registers under HKCU and an HKLM-only search would
    # wrongly report a clean machine.
    $roots = @(
        "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        "HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"
    )
    $found = @()
    foreach ($root in $roots) {
        if (-not (Test-Path $root)) { continue }
        foreach ($key in Get-ChildItem $root) {
            $props = Get-ItemProperty $key.PSPath -ErrorAction SilentlyContinue
            if ($props.DisplayName -eq "PatchTray") {
                # SystemComponent entries are hidden from the ARP UI; Burn
                # marks the wrapped MSI that way so only the bundle shows.
                $found += [pscustomobject]@{
                    Key             = $key.PSChildName
                    Version         = $props.DisplayVersion
                    SystemComponent = [int]($props.SystemComponent ?? 0)
                    UninstallString = $props.UninstallString
                }
            }
        }
    }
    return $found
}

Write-Host "=== PatchTray installer verification ===" -ForegroundColor Cyan
Write-Host "Setup:    $SetupExe"
Write-Host "Expected: $ExpectedVersion"
Write-Host "Logs:     $logDir"
Write-Host ""

# --- Precondition -----------------------------------------------------------
$pre = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 0 })
Add-Result "Precondition: PatchTray not already installed" ($pre.Count -eq 0) `
    "found $($pre.Count) visible ARP entries"
if ($pre.Count -ne 0) {
    throw "Machine is not clean. Revert the VM snapshot before running."
}

# --- 1. Silent install ------------------------------------------------------
$r = Invoke-Setup -Arguments @("/quiet") -LogName "01-install"
Add-Result "Silent install exits 0" ($r.ExitCode -eq 0) "exit=$($r.ExitCode), log=$($r.Log)"

# --- 2. ARP registration ----------------------------------------------------
$visible = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 0 })
$hidden  = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 1 })
Add-Result "Exactly one visible ARP entry" ($visible.Count -eq 1) `
    "visible=$($visible.Count), hidden=$($hidden.Count)"
if ($visible.Count -eq 1) {
    Add-Result "ARP version matches" ($visible[0].Version -eq $ExpectedVersion) `
        "reported '$($visible[0].Version)'"
}

# --- 3. Repair --------------------------------------------------------------
$r = Invoke-Setup -Arguments @("/repair", "/quiet") -LogName "02-repair"
Add-Result "Silent repair exits 0" ($r.ExitCode -eq 0) "exit=$($r.ExitCode)"

# --- 4. Reinstall over existing --------------------------------------------
$r = Invoke-Setup -Arguments @("/quiet") -LogName "03-reinstall"
Add-Result "Reinstall over existing exits 0" ($r.ExitCode -eq 0) "exit=$($r.ExitCode)"
$visible = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 0 })
Add-Result "Reinstall did not duplicate ARP entry" ($visible.Count -eq 1) `
    "visible=$($visible.Count)"

# --- 5. Silent uninstall ----------------------------------------------------
$r = Invoke-Setup -Arguments @("/uninstall", "/quiet") -LogName "04-uninstall"
Add-Result "Silent uninstall exits 0" ($r.ExitCode -eq 0) "exit=$($r.ExitCode)"

$post = @(Get-ArpEntries)
Add-Result "All ARP entries removed" ($post.Count -eq 0) "remaining=$($post.Count)"

# ---------------------------------------------------------------------------
# Phase 4 probes. Machine is clean at this point.
# ---------------------------------------------------------------------------
Write-Host ""
Write-Host "=== Phase 4 probes ===" -ForegroundColor Cyan

# --- P4-1: does Burn's argument pass-through break the chained MSI? ---------
#
# tauri-plugin-updater treats any .exe payload as NSIS and appends
# "/P /R /UPDATE /ARGS <current exe args>" plus our configured installerArgs.
# clear_installer_args() cannot remove /UPDATE or /ARGS.
#
# Burn consumes /UPDATE and honours /quiet, but forwards "/P /R /ARGS ..."
# to the chained MSI. A layout run cannot reveal whether msiexec rejects
# them (layout never executes the package) — a real install can. Expect
# error 1639 (invalid command line) if the pass-through is fatal.
$nsisVector = @("/P", "/R", "/UPDATE", "/ARGS", "/quiet")
$r = Invoke-Setup -Arguments $nsisVector -LogName "05-p4-nsis-argvector"
$installed = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 0 })
$p41Ok = ($r.ExitCode -eq 0 -and $installed.Count -eq 1)
Add-Result "P4-1: install survives the Tauri NSIS argument vector" $p41Ok `
    "exit=$($r.ExitCode), visible ARP=$($installed.Count), log=$($r.Log)"

# The BA, not the elevated MSI custom action, owns updater relaunch. This
# verifies the trigger and registered install-path lookup. Because this whole
# script is intentionally elevated, the final end-to-end user-token check must
# still be performed by initiating a real update from PatchTray itself.
$launchDeadline = [DateTime]::UtcNow.AddSeconds(15)
do {
    $relaunched = @(Get-Process -Name "patchtray" -ErrorAction SilentlyContinue)
    if ($relaunched.Count -gt 0) { break }
    Start-Sleep -Milliseconds 250
} while ([DateTime]::UtcNow -lt $launchDeadline)

Add-Result "P4-1: updater vector relaunches PatchTray" ($relaunched.Count -gt 0) `
    "processes=$($relaunched.Count), log=$($r.Log)"

# Do not let the relaunched app interfere with the direct-MSI probe below.
if ($relaunched.Count -gt 0) {
    $imagePaths = @($relaunched | ForEach-Object {
        try { $_.MainModule.FileName } catch { $null }
    } | Where-Object { $_ } | Select-Object -Unique)

    foreach ($imagePath in $imagePaths) {
        Start-Process -FilePath $imagePath -ArgumentList @("--quit") -Wait | Out-Null
    }

    foreach ($process in $relaunched) {
        try { $process.WaitForExit(20000) | Out-Null } catch { }
        $process.Dispose()
    }
}

Add-Observation "P4-1 argument pass-through" `
    "exit=$($r.ExitCode)" `
    $(if ($p41Ok) {
        "Burn can be driven by the updater as-is. Option A viable: point latest.json at PatchTraySetup.exe with installerArgs ['/quiet']."
      } else {
        "The updater cannot drive the bundle directly. Fall back to the app downloading and launching PatchTraySetup.exe /quiet itself."
      })

# --- P4-2: does a bare-MSI update over a bundle install corrupt ARP? --------
#
# This is the failure mode Phase 4 exists to answer. The bundle registers
# itself in ARP and hides the wrapped MSI as a SystemComponent. If the
# updater then installs the MSI directly, that hidden flag is not reapplied,
# so a second visible entry is expected to appear and the bundle entry goes
# stale.
$probeMsi = if ($UpdateMsiPath) { $UpdateMsiPath } else { $MsiPath }

if (-not $probeMsi) {
    Write-Host "[SKIP] P4-2 needs -MsiPath (ideally -UpdateMsiPath)." -ForegroundColor Yellow
} else {
    $probeMsi = (Resolve-Path -LiteralPath $probeMsi).Path

    if (-not $UpdateMsiPath) {
        Write-Host "[WARN] P4-2 is running against the SAME version the bundle installed." -ForegroundColor Yellow
        Write-Host "       Same ProductCode = maintenance reinstall, which does not touch" -ForegroundColor Yellow
        Write-Host "       existing ARP values. A 'coherent' result here is NOT meaningful." -ForegroundColor Yellow
        Write-Host "       Pass -UpdateMsiPath with a higher-version MSI for a real answer." -ForegroundColor Yellow
    }

    $before = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 0 })
    $hiddenBefore = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 1 })

    $msiLog = Join-Path $logDir "06-p4-direct-msi.log"
    $m = Start-Process -FilePath "$env:SYSTEMROOT\System32\msiexec.exe" `
        -ArgumentList @("/i", "`"$probeMsi`"", "/quiet", "/l*v", "`"$msiLog`"") -PassThru -Wait

    $after = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 0 })
    $hiddenAfter = @(Get-ArpEntries | Where-Object { $_.SystemComponent -eq 1 })

    $qualifier = if ($UpdateMsiPath) { "genuine major upgrade" } else { "SAME-VERSION reinstall — result not meaningful" }

    Add-Observation "P4-2 bare MSI over bundle install ($qualifier)" `
        "msiexec exit=$($m.ExitCode); visible ARP $($before.Count) -> $($after.Count), hidden $($hiddenBefore.Count) -> $($hiddenAfter.Count)" `
        $(if (-not $UpdateMsiPath) {
            "Inconclusive by construction. Re-run with -UpdateMsiPath before deciding anything."
          } elseif ($after.Count -le 1) {
            "ARP stays coherent across a real upgrade. Option B viable: keep the updater on the MSI, no release-flow change."
          } else {
            "ARP is incoherent — a duplicate visible entry appears after a real upgrade. The updater must NOT install the bare MSI over a bundle install; adopt Option A."
          })

    $after | ForEach-Object { Write-Host ("        visible entry: {0} v{1}" -f $_.Key, $_.Version) -ForegroundColor DarkGray }
    $hiddenAfter | ForEach-Object { Write-Host ("        hidden entry:  {0} v{1}" -f $_.Key, $_.Version) -ForegroundColor DarkGray }
}

# --- Cleanup ----------------------------------------------------------------
Write-Host ""
Write-Host "Cleaning up..." -ForegroundColor DarkGray
$r = Invoke-Setup -Arguments @("/uninstall", "/quiet") -LogName "07-cleanup"
$leftover = @(Get-ArpEntries)
if ($leftover.Count -gt 0 -and $probeMsi) {
    # After a major upgrade the bundle no longer owns the installed product,
    # so its uninstall cannot remove it.
    Start-Process -FilePath "$env:SYSTEMROOT\System32\msiexec.exe" `
        -ArgumentList @("/x", "`"$probeMsi`"", "/quiet") -PassThru -Wait | Out-Null
    $leftover = @(Get-ArpEntries)
}
Add-Result "Cleanup left no ARP entries" ($leftover.Count -eq 0) `
    "remaining=$($leftover.Count) (revert the VM snapshot regardless)"

# --- Summary ----------------------------------------------------------------
Write-Host ""
Write-Host "=== Summary ===" -ForegroundColor Cyan
$script:Results | Format-Table -AutoSize
$failed = @($script:Results | Where-Object { -not $_.Passed })
Write-Host ("{0}/{1} automated checks passed." -f ($script:Results.Count - $failed.Count), $script:Results.Count)

if ($script:Observations.Count -gt 0) {
    Write-Host ""
    Write-Host "=== Phase 4 findings (paste these back) ===" -ForegroundColor Cyan
    $script:Observations | Format-List
}

Write-Host ""
Write-Host "=== Manual checks (need a human at the keyboard) ===" -ForegroundColor Yellow
@(
    "Orphan check before starting: confirm no patchtray.exe process is running. Uninstalling while the app runs removes the files and the ARP entry but leaves the process alive, running from a deleted image — it holds nothing registered, so nothing detects it. Do NOT delete %LOCALAPPDATA%\PatchTray to 'clean up': that is the app's WebView2 profile and crash data, not install output.",
    "Interactive install: launch with no arguments. Confirm the window appears, stops at 'Ready to install', and installs NOTHING until [ install ] is clicked.",
    "Interactive launch-after-install: after a successful fresh install, choose [ finish ]. PatchTray should start automatically in the signed-in desktop session.",
    "UAC parenting: the elevation prompt should be owned by the installer window, not float free.",
    "Cancel mid-apply: click [ cancel ] while the bar is moving. Expect rollback, 'Install cancelled', and exit code 1602.",
    "Files in use (INSTALL): start PatchTray, leave it in the tray, then run the installer. Expect 'Closing PatchTray...', the app to exit on its own, and the install to complete. Confirm the tray icon disappears rather than the app being killed.",
    "Files in use (UNINSTALL): same, but uninstall. Same expectation.",
    "Quit handshake fallback: if the app does NOT exit, expect the error block to say to quit it from the system tray, and [ retry ] to succeed after you do.",
    "Graceful vs killed: after a --quit-triggered exit, check the app's own log for a clean audio-engine teardown. A hard termination would leave the ASIO device claimed.",
    "Uninstall from Settings > Installed apps: must UNINSTALL, not reinstall. This is the regression that motivated honouring LaunchAction.",
    "Modify from Settings > Installed apps: must open the maintenance screen with [ uninstall ] and [ repair ], not a no-op [ modify ] action.",
    "Passive: run with /passive. Progress should show with no footer buttons, and the window should close itself on completion.",
    "Real updater relaunch: initiate an update from an unelevated PatchTray process. After UAC and a successful install, confirm the new app process is unelevated and visible in the signed-in desktop session.",
    "Upgrade over an MSI-only install: install the raw MSI first, then run the bootstrapper. Check the ARP entry is coherent afterwards (this feeds the Phase 4 decision)."
) | ForEach-Object { Write-Host "  - $_" }

if ($failed.Count -gt 0) { exit 1 }
