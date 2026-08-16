<#
.SYNOPSIS
    Runs the fast local gate for the Windows release workflow.

.DESCRIPTION
    SHA-256 verifies and caches the official actionlint Windows binary, checks
    the workflow YAML and expressions, runs the release utility tests, and
    rehearses Tauri's signing hook with a local probe. It does not contact
    Azure or compile Rust.
#>

[CmdletBinding()]
param(
    [string]$NodePath = "node"
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$actionlintVersion = "1.7.12"
$actionlintArchiveName = "actionlint_${actionlintVersion}_windows_amd64.zip"
$actionlintSha256 = "6e7241b51e6817ea6a047693d8e6fed13b31819c9a0dd6c5a726e1592d22f6e9"
$actionlintUrl = "https://github.com/rhysd/actionlint/releases/download/v$actionlintVersion/$actionlintArchiveName"
$actionlintRoot = Join-Path $repoRoot "node_modules\.cache\patchtray\actionlint\$actionlintVersion"
$actionlintArchivePath = Join-Path $actionlintRoot $actionlintArchiveName
$actionlintPath = Join-Path $actionlintRoot "actionlint.exe"

New-Item -ItemType Directory -Path $actionlintRoot -Force | Out-Null
if (-not (Test-Path -LiteralPath $actionlintArchivePath -PathType Leaf)) {
    Write-Host "Downloading actionlint $actionlintVersion..."
    Invoke-WebRequest -Uri $actionlintUrl -OutFile $actionlintArchivePath
}

$actualActionlintHash = (Get-FileHash -LiteralPath $actionlintArchivePath -Algorithm SHA256).
    Hash.ToLowerInvariant()
if ($actualActionlintHash -ne $actionlintSha256) {
    throw "actionlint archive digest mismatch: $actualActionlintHash"
}

if (-not (Test-Path -LiteralPath $actionlintPath -PathType Leaf)) {
    Expand-Archive -LiteralPath $actionlintArchivePath -DestinationPath $actionlintRoot -Force
}

Push-Location $repoRoot
try {
    Write-Host "Linting GitHub Actions workflow..."
    $releaseWorkflows = @(
        ".github/workflows/beta-release.yml",
        ".github/workflows/freeze-launcher-candidate.yml",
        ".github/workflows/finalize-launcher-freeze.yml",
        ".github/workflows/freeze-launcher.yml",
        ".github/workflows/freeze-launcher-r2-reusable.yml",
        ".github/workflows/phase3-feed-rehearsal.yml",
        ".github/workflows/publish-installer-r2-reusable.yml",
        ".github/workflows/refresh-installer-feed.yml",
        ".github/workflows/refresh-installer-feed-reusable.yml"
    )
    & $actionlintPath @releaseWorkflows
    if ($LASTEXITCODE -ne 0) {
        throw "actionlint failed with exit code $LASTEXITCODE."
    }

    Write-Host "Running release utility tests..."
    $testFiles = @(
        Get-ChildItem -LiteralPath "scripts/release" -Filter "*.test.mjs" -File
        Get-ChildItem -LiteralPath "scripts/licenses" -Filter "*.test.mjs" -File
    ) | ForEach-Object { $_.FullName }
    & $NodePath --test @testFiles
    if ($LASTEXITCODE -ne 0) {
        throw "Release utility tests failed with exit code $LASTEXITCODE."
    }

    Write-Host "Rehearsing the Tauri signing hook and MSI bundle..."
    & (Join-Path $PSScriptRoot "rehearse-tauri-signing.ps1") -NodePath $NodePath
}
finally {
    Pop-Location
}

Write-Host "Local release-workflow gate passed."
