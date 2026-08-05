<#
.SYNOPSIS
    Rehearses Tauri's Windows signing hook locally without compiling Rust.

.DESCRIPTION
    Generates the real release overlay, verifies that its custom signer uses
    Tauri's object-form command, and replaces only the signer with a local
    probe. Tauri then bundles the existing release executable into an MSI.

    The probe records every artifact Tauri asks it to sign. The rehearsal
    fails unless Tauri invokes it for both the patched application executable
    and the completed MSI. No Azure credentials or certificates are required.

    Run a normal release build once before using this script so
    src-tauri/target/release/patchtray.exe exists.
#>

[CmdletBinding()]
param(
    [string]$NodePath = "node",
    [switch]$KeepTemporaryFiles
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$applicationPath = Join-Path $repoRoot "src-tauri\target\release\patchtray.exe"
$tauriCliPath = Join-Path $repoRoot "node_modules\@tauri-apps\cli\tauri.js"
$prepareReleasePath = Join-Path $PSScriptRoot "prepare-release.mjs"
$realSignerPath = (Resolve-Path (Join-Path $PSScriptRoot "sign-artifact.ps1")).Path

foreach ($requiredPath in @($applicationPath, $tauriCliPath, $prepareReleasePath)) {
    if (-not (Test-Path -LiteralPath $requiredPath -PathType Leaf)) {
        throw "Required local rehearsal input is missing: $requiredPath"
    }
}

$temporaryRoot = Join-Path ([System.IO.Path]::GetTempPath()) (
    "patchtray-signing-rehearsal-" + [guid]::NewGuid().ToString("N")
)
$releaseOverlayPath = Join-Path $temporaryRoot "tauri.release.conf.json"
$probeOverlayPath = Join-Path $temporaryRoot "tauri.signing-probe.conf.json"
$probeSignerPath = Join-Path $temporaryRoot "signing probe.ps1"
$probeLogPath = Join-Path $temporaryRoot "signing-probe.log"
$applicationBackupPath = Join-Path $temporaryRoot "patchtray.exe.backup"

New-Item -ItemType Directory -Path $temporaryRoot | Out-Null
Copy-Item -LiteralPath $applicationPath -Destination $applicationBackupPath

try {
    $version = (Get-Content -LiteralPath (Join-Path $repoRoot "package.json") -Raw |
        ConvertFrom-Json).version

    & $NodePath $prepareReleasePath `
        --channel release `
        --version $version `
        --output $releaseOverlayPath
    if ($LASTEXITCODE -ne 0) {
        throw "Release overlay generation failed with exit code $LASTEXITCODE."
    }

    $releaseOverlay = Get-Content -LiteralPath $releaseOverlayPath -Raw |
        ConvertFrom-Json
    $signCommand = $releaseOverlay.bundle.windows.signCommand
    if ($signCommand -is [string] -or $signCommand.cmd -ne "pwsh") {
        throw "The release overlay must use Tauri's object-form pwsh signCommand."
    }

    $signArguments = @($signCommand.args)
    $fileSwitch = [Array]::IndexOf($signArguments, "-File")
    if ($fileSwitch -lt 0 -or $signArguments[$fileSwitch + 1] -ne $realSignerPath) {
        throw "The release overlay does not reference the expected absolute signing wrapper."
    }
    if ($signArguments[-1] -ne "%1") {
        throw "The release overlay does not pass Tauri's artifact placeholder to the signer."
    }

    @'
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$FilePath
)

$ErrorActionPreference = "Stop"
if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) {
    throw "Tauri passed a missing signing target: $FilePath"
}
$resolvedPath = (Resolve-Path -LiteralPath $FilePath).Path
[System.IO.File]::AppendAllText(
    $env:PATCHTRAY_SIGNING_PROBE_LOG,
    $resolvedPath + [Environment]::NewLine
)
Write-Host "Signing probe accepted $resolvedPath"
'@ | Set-Content -LiteralPath $probeSignerPath -Encoding utf8

    @{
        bundle = @{
            windows = @{
                signCommand = @{
                    cmd = "pwsh"
                    args = @(
                        "-NoProfile"
                        "-ExecutionPolicy"
                        "Bypass"
                        "-File"
                        $probeSignerPath
                        "-FilePath"
                        "%1"
                    )
                }
            }
        }
    } | ConvertTo-Json -Depth 6 |
        Set-Content -LiteralPath $probeOverlayPath -Encoding utf8

    $env:PATCHTRAY_SIGNING_PROBE_LOG = $probeLogPath
    $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
    Push-Location $repoRoot
    try {
        & $NodePath $tauriCliPath bundle `
            --bundles msi `
            --config $releaseOverlayPath `
            --config $probeOverlayPath `
            --ci
        if ($LASTEXITCODE -ne 0) {
            throw "Tauri's local signing rehearsal failed with exit code $LASTEXITCODE."
        }
    }
    finally {
        Pop-Location
        $stopwatch.Stop()
    }

    if (-not (Test-Path -LiteralPath $probeLogPath -PathType Leaf)) {
        throw "Tauri completed without invoking the signing probe."
    }

    $signedPaths = @(Get-Content -LiteralPath $probeLogPath |
        Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $applicationInvocations = @($signedPaths | Where-Object {
        [System.IO.Path]::GetFileName($_) -ieq "patchtray.exe"
    })
    $msiInvocations = @($signedPaths | Where-Object {
        [System.IO.Path]::GetExtension($_) -ieq ".msi"
    })

    if ($applicationInvocations.Count -lt 1) {
        throw "Tauri never invoked the signing hook for patchtray.exe."
    }
    if ($msiInvocations.Count -lt 1) {
        throw "Tauri never invoked the signing hook for the MSI."
    }
    foreach ($signedPath in $signedPaths) {
        if (-not (Test-Path -LiteralPath $signedPath -PathType Leaf)) {
            throw "A signing target disappeared before verification: $signedPath"
        }
    }

    $darkPath = Get-ChildItem `
        -LiteralPath (Join-Path $repoRoot "src-tauri\target\release\wix") `
        -Filter "dark.exe" `
        -File `
        -Recurse |
        Select-Object -First 1
    if (-not $darkPath) {
        throw "Tauri bundled the MSI without leaving a local WiX dark.exe for payload verification."
    }
    & $realSignerPath -FilePath $darkPath.FullName
    & (Join-Path $PSScriptRoot "verify-signed-msi.ps1") `
        -MsiPath $msiInvocations[-1] `
        -DarkPath $darkPath.FullName `
        -AllowUnsignedForLocalRehearsal

    Write-Host "Local Tauri signing rehearsal passed in $([math]::Round($stopwatch.Elapsed.TotalSeconds, 1)) seconds."
    Write-Host "Signing hook invocations:"
    $signedPaths | ForEach-Object { Write-Host "  $_" }
}
finally {
    Remove-Item Env:PATCHTRAY_SIGNING_PROBE_LOG -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $applicationBackupPath -PathType Leaf) {
        Copy-Item -LiteralPath $applicationBackupPath -Destination $applicationPath -Force
    }
    if ($KeepTemporaryFiles) {
        Write-Host "Kept temporary rehearsal files at $temporaryRoot"
    }
    elseif (Test-Path -LiteralPath $temporaryRoot) {
        Remove-Item -LiteralPath $temporaryRoot -Recurse -Force
    }
}
