<#
.SYNOPSIS
    Builds the PatchTray Burn bootstrapper (PatchTraySetup.exe).

.DESCRIPTION
    Orchestrates three steps:
      1. dotnet publish the WPF managed bootstrapper application (MBA)
         self-contained for win-x64.
      2. wix build the Burn bundle, embedding the signed MSI.
      3. (CI only) detach/sign engine/reattach/sign bundle.

    The Geist + Geist Mono font files under installer/src/Resources/ are
    real TTFs downloaded from the Geist font v1.7.2 release. If they are
    ever replaced with placeholders, re-download them before building:

      $zip = "$env:TEMP\geist-font-v1.7.2.zip"
      Invoke-WebRequest "https://github.com/vercel/geist-font/releases/download/v1.7.2/geist-font-v1.7.2.zip" -OutFile $zip
      Expand-Archive $zip -DestinationPath "$env:TEMP\geist-font-extract" -Force
      Copy-Item "$env:TEMP\geist-font-extract\geist-font\Geist\ttf\Geist-Regular.ttf"   "installer\src\Resources\Geist-Regular.ttf" -Force
      Copy-Item "$env:TEMP\geist-font-extract\geist-font\Geist\ttf\Geist-Bold.ttf"      "installer\src\Resources\Geist-Bold.ttf" -Force
      Copy-Item "$env:TEMP\geist-font-extract\geist-font\GeistMono\ttf\GeistMono-Regular.ttf" "installer\src\Resources\GeistMono-Regular.ttf" -Force
      Copy-Item "$env:TEMP\geist-font-extract\geist-font\GeistMono\ttf\GeistMono-Bold.ttf"    "installer\src\Resources\GeistMono-Bold.ttf" -Force

.PARAMETER Version
    Semver version string (e.g. "1.0.0") baked into the bundle.

.PARAMETER MsiPath
    Absolute path to the signed MSI to embed in the bundle.

.PARAMETER OutputPath
    Output path for the bootstrapper exe. Defaults to
    installer/PatchTraySetup.exe.

.EXAMPLE
    .\installer\build.ps1 -Version 1.0.0 -MsiPath .\src-tauri\target\release\bundle\msi\PatchTray_1.0.0_x64_en-US.msi
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Version,

    [Parameter(Mandatory = $true)]
    [string]$MsiPath,

    [Parameter(Mandatory = $false)]
    [string]$OutputPath = (Join-Path $PSScriptRoot "PatchTraySetup.exe")
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path $PSScriptRoot -Parent
$csproj   = Join-Path $PSScriptRoot "src\PatchTrayInstaller.csproj"
$bundle   = Join-Path $PSScriptRoot "bundle.wxs"
$publish  = Join-Path $PSScriptRoot "publish"

Write-Host "=== PatchTray Burn bootstrapper build ===" -ForegroundColor Cyan
Write-Host "Version:    $Version"
Write-Host "MSI:        $MsiPath"
Write-Host "Output:     $OutputPath"
Write-Host ""

# ---------------------------------------------------------------------------
# Step 1 — Publish the MBA self-contained for win-x64.
# ---------------------------------------------------------------------------
Write-Host "[1/2] Publishing managed bootstrapper application…" -ForegroundColor Yellow

if (-not (Test-Path -LiteralPath $MsiPath)) {
    throw "MSI not found at '$MsiPath'."
}

& dotnet publish $csproj `
    -c Release `
    -r win-x64 `
    --self-contained true `
    -o $publish

if ($LASTEXITCODE -ne 0) {
    throw "dotnet publish failed with exit code $LASTEXITCODE."
}

if (-not (Test-Path -LiteralPath (Join-Path $publish "PatchTrayInstaller.dll"))) {
    throw "Expected PatchTrayInstaller.dll in publish output '$publish'."
}

# ---------------------------------------------------------------------------
# The MBA is a library (OutputType=Library), so dotnet publish does not
# generate a runtimeconfig.json. The WiX Burn .NET host
# (WixDotNetCoreBootstrapperApplicationHost) requires one to load the
# runtime. Generate a minimal self-contained runtimeconfig.json.
# ---------------------------------------------------------------------------
$runtimeConfigPath = Join-Path $publish "PatchTrayInstaller.runtimeconfig.json"
if (-not (Test-Path -LiteralPath $runtimeConfigPath)) {
    $runtimeConfig = @{
        runtimeOptions = @{
            tfm = "net8.0"
            includedFrameworks = @(
                @{
                    name = "Microsoft.WindowsDesktop.App"
                    version = "8.0.0"
                },
                @{
                    name = "Microsoft.NETCore.App"
                    version = "8.0.0"
                }
            )
            configProperties = @{
                System.Runtime.Loader.UseRidFile = $true
            }
        }
    }
    $runtimeConfig | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $runtimeConfigPath -Encoding UTF8
    Write-Host "    Generated runtimeconfig.json" -ForegroundColor DarkGray
}

Write-Host "    Published to $publish" -ForegroundColor Green
Write-Host ""

# ---------------------------------------------------------------------------
# Step 2 — Build the Burn bundle.
# ---------------------------------------------------------------------------
Write-Host "[2/2] Building Burn bundle…" -ForegroundColor Yellow

# Ensure wix CLI is available.
$wixExe = (Get-Command wix -ErrorAction SilentlyContinue)?.Source
if (-not $wixExe) {
    $wixExe = Join-Path $env:USERPROFILE ".dotnet\tools\wix.exe"
}
if (-not (Test-Path -LiteralPath $wixExe)) {
    throw "WiX v4 CLI not found. Install with: dotnet tool install -g wix --version 4.0.5"
}

$wixArgs = @(
    "build",
    $bundle,
    "-ext", "WixToolset.Bal.wixext",
    "-d", "Version=$Version",
    "-d", "MsiPath=$MsiPath",
    "-d", "BAPublishDir=$publish",
    "-o", $OutputPath
)

Write-Host "    wix $wixArgs" -ForegroundColor DarkGray
& $wixExe $wixArgs

if ($LASTEXITCODE -ne 0) {
    throw "wix build failed with exit code $LASTEXITCODE."
}

if (-not (Test-Path -LiteralPath $OutputPath)) {
    throw "Bundle output not found at '$OutputPath'."
}

Write-Host "    Bundle: $OutputPath" -ForegroundColor Green
Write-Host ""
Write-Host "=== Build complete ===" -ForegroundColor Cyan

# ---------------------------------------------------------------------------
# CI signing sequence (documentation — executed by release.yml, not here).
# ---------------------------------------------------------------------------
Write-Host @"
CI signing sequence (detach / reattach):
  1. wix burn detach -engine `"$OutputPath.engine.exe`" -input `"$OutputPath`"
  2. Sign the detached engine via Azure Artifact Signing.
  3. wix burn reattach -engine `"$OutputPath.engine.exe`" -input `"$OutputPath`" -output `"$OutputPath.signed.exe`"
  4. Sign the reattached bundle via Azure Artifact Signing.
  5. Replace $OutputPath with $OutputPath.signed.exe for staging.
"@ -ForegroundColor DarkGray