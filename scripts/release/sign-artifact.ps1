<#
.SYNOPSIS
    Signs one Windows artifact with Azure Artifact Signing.

.DESCRIPTION
    This is Tauri's bundle.windows.signCommand for release builds. The workflow
    installs Microsoft's Artifact Signing Client Tools and supplies the SignTool,
    signing DLIB, and metadata paths through environment variables. Authentication
    comes from the Azure CLI session established by azure/login (OIDC).
#>

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$FilePath
)

$ErrorActionPreference = "Stop"
$artifact = (Resolve-Path -LiteralPath $FilePath).Path
$artifactName = [System.IO.Path]::GetFileName($artifact)
$artifactExtension = [System.IO.Path]::GetExtension($artifact)

# Tauri passes every PE it touches to the custom signer, including the WiX
# extension DLLs used only to build the MSI. Sign only PatchTray's installed
# application and the MSI users receive.
if ($artifactName -ine "patchtray.exe" -and $artifactExtension -ine ".msi") {
    Write-Host "Skipping non-release Tauri signing target: $artifact"
    return
}

$requiredEnvironment = @(
    "ARTIFACT_SIGNTOOL_PATH",
    "ARTIFACT_SIGNING_DLIB_PATH",
    "ARTIFACT_SIGNING_METADATA_PATH"
)

foreach ($name in $requiredEnvironment) {
    $value = [Environment]::GetEnvironmentVariable($name)
    if ([string]::IsNullOrWhiteSpace($value)) {
        throw "$name is required for Azure Artifact Signing."
    }
    if (-not (Test-Path -LiteralPath $value -PathType Leaf)) {
        throw "$name points to a missing file: $value"
    }
}

& $env:ARTIFACT_SIGNTOOL_PATH sign `
    /v `
    /fd SHA256 `
    /d "PatchTray" `
    /tr http://timestamp.acs.microsoft.com `
    /td SHA256 `
    /dlib $env:ARTIFACT_SIGNING_DLIB_PATH `
    /dmdf $env:ARTIFACT_SIGNING_METADATA_PATH `
    $artifact

if ($LASTEXITCODE -ne 0) {
    throw "Azure Artifact Signing failed for '$artifact' with exit code $LASTEXITCODE."
}

$signature = Get-AuthenticodeSignature -LiteralPath $artifact
if ($signature.Status -ne [System.Management.Automation.SignatureStatus]::Valid) {
    throw "Authenticode verification failed for '$artifact': $($signature.StatusMessage)"
}

Write-Host "Signed and verified $artifact"
