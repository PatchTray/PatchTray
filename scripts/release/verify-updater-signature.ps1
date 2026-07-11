param(
  [Parameter(Mandatory = $true)]
  [string]$MsiPath,

  [Parameter(Mandatory = $true)]
  [string]$SignaturePath,

  [Parameter(Mandatory = $true)]
  [string]$OutputDirectory
)

$ErrorActionPreference = "Stop"
$resolvedMsi = (Resolve-Path -LiteralPath $MsiPath).Path
$resolvedSignature = (Resolve-Path -LiteralPath $SignaturePath).Path

if (Test-Path -LiteralPath $OutputDirectory) {
  Remove-Item -LiteralPath $OutputDirectory -Recurse -Force
}

node (Join-Path $PSScriptRoot "prepare-minisign-verification.mjs") `
  --signature $resolvedSignature `
  --output-dir $OutputDirectory
if ($LASTEXITCODE -ne 0) {
  throw "Failed to decode the Tauri updater signature for verification."
}

$publicKeyPath = Join-Path $OutputDirectory "updater.pub"
$minisignPath = Join-Path $OutputDirectory "updater.minisig"
minisign -V -m $resolvedMsi -p $publicKeyPath -x $minisignPath
if ($LASTEXITCODE -ne 0) {
  throw "The Tauri updater signature is invalid or does not cover the final signed MSI."
}

Write-Output "Verified the final signed MSI against TAURI_UPDATER_PUBLIC_KEY."
