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

.PARAMETER PrepareOnly
    Publishes the managed bootstrapper payloads and stops before building the
    Burn bundle. CI uses this pause to Authenticode-sign the project-owned
    bootstrapper assembly before it is embedded.

.PARAMETER SkipPublish
    Reuses an existing installer/publish directory instead of publishing it
    again. CI uses this after PrepareOnly and signing so the signed assembly is
    preserved while the Burn bundle is built.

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
    [string]$OutputPath = (Join-Path $PSScriptRoot "PatchTraySetup.exe"),

    [Parameter(Mandatory = $false)]
    [switch]$PrepareOnly,

    [Parameter(Mandatory = $false)]
    [switch]$SkipPublish
)

$ErrorActionPreference = "Stop"

if ($PrepareOnly -and $SkipPublish) {
    throw "PrepareOnly and SkipPublish cannot be used together."
}

$repoRoot = Split-Path $PSScriptRoot -Parent
$csproj   = Join-Path $PSScriptRoot "src\PatchTrayInstaller.csproj"
$bundle   = Join-Path $PSScriptRoot "bundle.wxs"
$publish  = Join-Path $PSScriptRoot "publish"

# Burn needs a real .ico. Passed as a bind variable rather than written as a
# relative path in bundle.wxs, because wix resolves relative source paths
# against the working directory, not the .wxs location.
$iconPath = Join-Path $repoRoot "src-tauri\icons\icon.ico"
if (-not (Test-Path -LiteralPath $iconPath)) {
    throw "Bundle icon not found at '$iconPath'."
}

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

if (-not $SkipPublish) {
    # Clean the publish directory. dotnet publish does not remove stale output,
    # and every leftover file would be harvested into the generated payload group.
    if (Test-Path -LiteralPath $publish) {
        Remove-Item -LiteralPath $publish -Recurse -Force
    }

    & dotnet publish $csproj `
        -c Release `
        -r win-x64 `
        --self-contained true `
        -o $publish

    if ($LASTEXITCODE -ne 0) {
        throw "dotnet publish failed with exit code $LASTEXITCODE."
    }
} else {
    Write-Host "    Reusing prepared payloads in $publish" -ForegroundColor DarkGray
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
                # Key must be quoted: an unquoted dotted key is a parse error.
                "System.Runtime.Loader.UseRidFile" = $true
            }
        }
    }
    $runtimeConfig | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $runtimeConfigPath -Encoding UTF8
    Write-Host "    Generated runtimeconfig.json" -ForegroundColor DarkGray
}

Write-Host "    Published to $publish" -ForegroundColor Green
Write-Host ""

# ---------------------------------------------------------------------------
# Generate the BA payload group.
#
# WiX 4.0.5 has no glob-harvesting element for Burn payloads — the compiler
# only implements singular <Payload>, <PayloadGroup> and <PayloadGroupRef>.
# So enumerate the publish output and emit a fragment declaring one <Payload>
# per file. bundle.wxs pulls it in via <PayloadGroupRef Id="BootstrapperPayloads" />.
#
# The five payloads bundle.wxs declares explicitly (the BA factory assembly
# and its immediate dependencies) are excluded here to avoid duplicates.
# ---------------------------------------------------------------------------
$explicitPayloads = @(
    "PatchTrayInstaller.dll",
    "mbanative.dll",
    "WixToolset.Mba.Core.dll",
    "PatchTrayInstaller.deps.json",
    "PatchTrayInstaller.runtimeconfig.json"
)

$objDir = Join-Path $PSScriptRoot "obj"
New-Item -ItemType Directory -Force -Path $objDir | Out-Null
$payloadsWxs = Join-Path $objDir "payloads.wxs"

$publishRoot = (Resolve-Path -LiteralPath $publish).Path.TrimEnd('\')
$payloadFiles = Get-ChildItem -LiteralPath $publish -File -Recurse

$lines = [System.Collections.Generic.List[string]]::new()
$lines.Add('<?xml version="1.0" encoding="UTF-8"?>')
$lines.Add('<!-- Generated by installer/build.ps1. Do not edit. -->')
$lines.Add('<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">')
$lines.Add('  <Fragment>')
$lines.Add('    <PayloadGroup Id="BootstrapperPayloads">')

$payloadCount = 0
foreach ($file in $payloadFiles) {
    # Path relative to the publish root; becomes the payload's layout name so
    # satellite subdirectories (cs/, de/, …) keep their structure.
    $relative = $file.FullName.Substring($publishRoot.Length + 1)

    if ($explicitPayloads -contains $relative) {
        continue
    }

    # Debug symbols have no place in a shipped bootstrapper.
    if ($file.Extension -eq ".pdb") {
        continue
    }

    $sourceAttr = [System.Security.SecurityElement]::Escape($file.FullName)
    $nameAttr   = [System.Security.SecurityElement]::Escape($relative)
    $lines.Add("      <Payload SourceFile=""$sourceAttr"" Name=""$nameAttr"" />")
    $payloadCount++
}

$lines.Add('    </PayloadGroup>')
$lines.Add('  </Fragment>')
$lines.Add('</Wix>')

Set-Content -LiteralPath $payloadsWxs -Value $lines -Encoding UTF8
Write-Host "    Generated payloads.wxs ($payloadCount payloads)" -ForegroundColor DarkGray
Write-Host ""

if ($PrepareOnly) {
    Write-Host "=== Bootstrapper payload preparation complete ===" -ForegroundColor Cyan
    return
}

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
    $payloadsWxs,
    # wix build defaults to x86. An x86 Burn engine cannot load the x64
    # hostfxr.dll from the self-contained win-x64 BA publish: it fails with
    # 0x800700C1 (ERROR_BAD_EXE_FORMAT), reports "The self-contained .NET Core
    # runtime failed to load. This is an unrecoverable error", and falls back
    # to the prerequisite BA. The bundle must match the BA and the MSI.
    "-arch", "x64",
    "-ext", "WixToolset.Bal.wixext",
    "-d", "Version=$Version",
    "-d", "MsiPath=$MsiPath",
    "-d", "IconPath=$iconPath",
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
