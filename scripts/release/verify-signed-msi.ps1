<#
.SYNOPSIS
    Verifies the MSI and the PatchTray executable embedded inside it.

.DESCRIPTION
    Tauri restores the original build executable after bundling, so the file in
    target/release is not the same lifecycle state as the patched, signed copy
    placed in the MSI. This script uses WiX dark.exe to extract the MSI, reads
    the decompiled File table to locate patchtray.exe, and verifies the two
    release artifacts that users actually receive.
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$MsiPath,

    [Parameter(Mandatory = $true)]
    [string]$DarkPath,

    [switch]$AllowUnsignedForLocalRehearsal
)

$ErrorActionPreference = "Stop"
$resolvedMsiPath = (Resolve-Path -LiteralPath $MsiPath).Path
$resolvedDarkPath = (Resolve-Path -LiteralPath $DarkPath).Path
$extractionRoot = Join-Path ([System.IO.Path]::GetTempPath()) (
    "patchtray-msi-verification-" + [guid]::NewGuid().ToString("N")
)
$payloadPath = Join-Path $extractionRoot "payload"
$decompiledPath = Join-Path $extractionRoot "decompiled.wxs"

function Assert-ValidAuthenticodeSignature {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )

    $signature = Get-AuthenticodeSignature -LiteralPath $Path
    if ($signature.Status -ne [System.Management.Automation.SignatureStatus]::Valid) {
        throw "Authenticode verification failed for '$Path': $($signature.StatusMessage)"
    }
    Write-Host "Verified Authenticode signature: $Path"
}

New-Item -ItemType Directory -Path $extractionRoot | Out-Null
try {
    & $resolvedDarkPath `
        -nologo `
        -sw1059 `
        -x $payloadPath `
        -o $decompiledPath `
        $resolvedMsiPath
    if ($LASTEXITCODE -ne 0) {
        throw "WiX dark.exe failed to extract the MSI with exit code $LASTEXITCODE."
    }

    [xml]$decompiled = Get-Content -LiteralPath $decompiledPath -Raw
    $applicationNodes = @($decompiled.SelectNodes(
        "//*[local-name()='File' and translate(@Name, 'ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz')='patchtray.exe']"
    ))
    if ($applicationNodes.Count -ne 1) {
        throw "Expected exactly one patchtray.exe in the MSI, found $($applicationNodes.Count)."
    }

    $installedApplicationPath = $applicationNodes[0].Source
    if (-not (Test-Path -LiteralPath $installedApplicationPath -PathType Leaf)) {
        throw "The decompiled MSI references a missing PatchTray executable: $installedApplicationPath"
    }

    if ($AllowUnsignedForLocalRehearsal) {
        $msiStatus = (Get-AuthenticodeSignature -LiteralPath $resolvedMsiPath).Status
        $applicationStatus = (Get-AuthenticodeSignature -LiteralPath $installedApplicationPath).Status
        Write-Host "Local probe signature states: MSI=$msiStatus, installed app=$applicationStatus"
    }
    else {
        Assert-ValidAuthenticodeSignature -Path $resolvedMsiPath
        Assert-ValidAuthenticodeSignature -Path $installedApplicationPath
    }

    Write-Host "Verified MSI payload executable: $installedApplicationPath"
}
finally {
    if (Test-Path -LiteralPath $extractionRoot) {
        Remove-Item -LiteralPath $extractionRoot -Recurse -Force
    }
}
