#requires -Version 5.1
<#
.SYNOPSIS
    Signs one file with Azure Artifact Signing, for package.ps1 -Sign.

.DESCRIPTION
    The release workflow installs Microsoft's signing tools, names them in three environment
    variables and signs in to Azure with the Azure CLI. See .github\RELEASE_SETUP.md.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Path
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

foreach ($name in 'ARTIFACT_SIGNTOOL_PATH', 'ARTIFACT_SIGNING_DLIB_PATH', 'ARTIFACT_SIGNING_METADATA_PATH') {
    if (-not [IO.File]::Exists([Environment]::GetEnvironmentVariable($name))) { throw "$name does not name a file." }
}

& $env:ARTIFACT_SIGNTOOL_PATH sign /v /fd SHA256 /d PatchTray /tr http://timestamp.acs.microsoft.com /td SHA256 `
    /dlib $env:ARTIFACT_SIGNING_DLIB_PATH /dmdf $env:ARTIFACT_SIGNING_METADATA_PATH $Path
if ($LASTEXITCODE -ne 0) { throw "signtool failed with exit code $LASTEXITCODE for $Path." }

$signature = Get-AuthenticodeSignature -LiteralPath $Path
if ($signature.Status -ne 'Valid') { throw "The signature of $Path is not valid: $($signature.StatusMessage)" }
