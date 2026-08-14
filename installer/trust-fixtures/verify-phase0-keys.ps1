[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repositoryRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$policyPath = Join-Path $repositoryRoot 'installer\phase0-trust-policy.json'
$policy = Get-Content -LiteralPath $policyPath -Raw | ConvertFrom-Json
$expectedPurposes = @(
    'launcher-feed-active',
    'launcher-feed-emergency',
    'updater-recovery'
)

$registry = @($policy.keyRegistry)
if ($registry.Count -ne $expectedPurposes.Count) {
    throw "Expected $($expectedPurposes.Count) registered keys, found $($registry.Count)."
}

$seenIds = @{}
foreach ($purpose in $expectedPurposes) {
    $matches = @($registry | Where-Object { $_.purpose -eq $purpose })
    if ($matches.Count -ne 1) {
        throw "Expected exactly one key for purpose '$purpose'."
    }

    $entry = $matches[0]
    if ($entry.keyId -notmatch '^[0-9A-F]{16}$') {
        throw "Key '$purpose' has an invalid key ID."
    }
    if ($seenIds.ContainsKey($entry.keyId)) {
        throw "Duplicate key ID '$($entry.keyId)'."
    }
    $seenIds[$entry.keyId] = $true

    $publicKeyPath = Join-Path $repositoryRoot $entry.publicKeyFile
    $encodedEnvelope = (Get-Content -LiteralPath $publicKeyPath -Raw).Trim()
    if ($encodedEnvelope -cne $entry.publicKey) {
        throw "Public key file and registry differ for '$purpose'."
    }

    $envelope = [Text.Encoding]::UTF8.GetString(
        [Convert]::FromBase64String($encodedEnvelope)
    )
    $lines = @($envelope -split "`r?`n" | Where-Object { $_.Length -gt 0 })
    if ($lines.Count -ne 2) {
        throw "Public key '$purpose' is not a two-line Minisign envelope."
    }
    if ($lines[0] -cne "untrusted comment: minisign public key: $($entry.keyId)") {
        throw "Public key comment does not match registry ID for '$purpose'."
    }

    $keyBlob = [Convert]::FromBase64String($lines[1])
    if ($keyBlob.Length -ne 42 -or $keyBlob[0] -ne 0x45 -or $keyBlob[1] -ne 0x64) {
        throw "Public key '$purpose' is not an Ed25519 Minisign key blob."
    }

    [byte[]]$keyIdBytes = $keyBlob[2..9]
    [array]::Reverse($keyIdBytes)
    $derivedId = -join ($keyIdBytes | ForEach-Object { $_.ToString('X2') })
    if ($derivedId -cne $entry.keyId) {
        throw "Key blob ID '$derivedId' does not match '$($entry.keyId)' for '$purpose'."
    }
}

Write-Output "Verified $($registry.Count) unique Phase 0 public keys and registry bindings."
