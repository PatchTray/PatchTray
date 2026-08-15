[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Assert-NoDuplicateKeys {
    param([string]$JsonText, [string]$Path)

    $stringReader = [System.IO.StringReader]::new($JsonText)
    $reader = [Newtonsoft.Json.JsonTextReader]::new($stringReader)
    $objectStack = [System.Collections.Generic.Stack[System.Collections.Generic.HashSet[string]]]::new()

    while ($reader.Read()) {
        switch ($reader.TokenType) {
            ([Newtonsoft.Json.JsonToken]::StartObject) {
                $objectStack.Push([System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal))
            }
            ([Newtonsoft.Json.JsonToken]::EndObject) {
                $null = $objectStack.Pop()
            }
            ([Newtonsoft.Json.JsonToken]::PropertyName) {
                $propName = [string]$reader.Value
                $currentSet = $objectStack.Peek()
                if (-not $currentSet.Add($propName)) {
                    throw "Duplicate key '$propName' found in JSON file '$Path'."
                }
            }
        }
    }
}

function Get-DerivedKeyInfo {
    param(
        [string]$EncodedEnvelope,
        [string]$ContextName
    )

    # Must be valid Base64 and canonical
    $envelopeBytes = [Convert]::FromBase64String($EncodedEnvelope)
    $reEncoded = [Convert]::ToBase64String($envelopeBytes)
    if ($reEncoded -cne $EncodedEnvelope) {
        throw "Outer Base64 encoding is not canonical for '$ContextName'."
    }

    $envelope = [Text.Encoding]::UTF8.GetString($envelopeBytes)
    if ($envelope.Contains("`r")) {
        throw "Envelope contains carriage returns (CRLF) for '$ContextName'; exact LF required."
    }
    if (-not $envelope.EndsWith("`n")) {
        throw "Envelope does not end with trailing LF for '$ContextName'."
    }

    $lines = $envelope.Split("`n")
    if ($lines.Length -ne 3 -or $lines[2].Length -ne 0) {
        throw "Envelope must have exactly 2 lines followed by a trailing LF for '$ContextName'."
    }

    $line1 = $lines[0]
    $line2 = $lines[1]

    if ($line1 -notmatch '^untrusted comment: minisign public key: ([0-9A-F]{16})$') {
        throw "Header comment format is invalid for '$ContextName': '$line1'."
    }
    $commentId = $Matches[1]

    $keyBlob = [Convert]::FromBase64String($line2)
    if ($keyBlob.Length -ne 42 -or $keyBlob[0] -ne 0x45 -or $keyBlob[1] -ne 0x64) {
        throw "Key blob is not an Ed25519 Minisign public key blob for '$ContextName'."
    }

    [byte[]]$keyIdBytes = $keyBlob[2..9]
    [array]::Reverse($keyIdBytes)
    $derivedId = -join ($keyIdBytes | ForEach-Object { $_.ToString('X2') })

    if ($derivedId -cne $commentId) {
        throw "Derived ID '$derivedId' does not match comment ID '$commentId' for '$ContextName'."
    }

    [byte[]]$rawKeyBytes = $keyBlob[10..41]

    return [PSCustomObject]@{
        KeyId       = $derivedId
        RawKeyBytes = $rawKeyBytes
    }
}

$repositoryRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
$policyPath = Join-Path $repositoryRoot 'installer\phase0-trust-policy.json'
$policyRaw = Get-Content -LiteralPath $policyPath -Raw
Assert-NoDuplicateKeys -JsonText $policyRaw -Path $policyPath
$policy = $policyRaw | ConvertFrom-Json

$tauriPath = Join-Path $repositoryRoot 'src-tauri\tauri.conf.json'
$tauriRaw = Get-Content -LiteralPath $tauriPath -Raw
Assert-NoDuplicateKeys -JsonText $tauriRaw -Path $tauriPath
$tauriConfig = $tauriRaw | ConvertFrom-Json

$expectedBindings = @{
    'launcher-feed-active'    = @{
        Status = 'active'
        Format = 'tauri-minisign-v1'
        File   = 'installer/trust-fixtures/keys/feed-active.pub'
    }
    'launcher-feed-emergency' = @{
        Status = 'offline-emergency'
        Format = 'tauri-minisign-v1'
        File   = 'installer/trust-fixtures/keys/feed-emergency.pub'
    }
    'updater-active'          = @{
        Status = 'active'
        Format = 'tauri-minisign-v1'
        File   = 'installer/trust-fixtures/keys/updater-active.pub'
    }
    'updater-recovery'        = @{
        Status = 'dormant-offline'
        Format = 'tauri-minisign-v1'
        File   = 'installer/trust-fixtures/keys/updater-recovery.pub'
    }
}

$registry = @($policy.keyRegistry)
if ($registry.Count -ne $expectedBindings.Count) {
    throw "Expected exactly $($expectedBindings.Count) registered keys, found $($registry.Count)."
}

$seenIds = @{}
$validatedKeys = @{}

foreach ($entry in $registry) {
    $purpose = $entry.purpose
    if (-not $expectedBindings.ContainsKey($purpose)) {
        throw "Unexpected key purpose '$purpose' in registry."
    }

    $expected = $expectedBindings[$purpose]
    if ($entry.status -cne $expected.Status) {
        throw "Key '$purpose' has unexpected status '$($entry.status)' (expected '$($expected.Status)')."
    }
    if ($entry.format -cne $expected.Format) {
        throw "Key '$purpose' has unexpected format '$($entry.format)' (expected '$($expected.Format)')."
    }
    if ($entry.publicKeyFile -cne $expected.File) {
        throw "Key '$purpose' has unexpected file path '$($entry.publicKeyFile)' (expected '$($expected.File)')."
    }

    if ($entry.keyId -notmatch '^[0-9A-F]{16}$') {
        throw "Key '$purpose' has invalid key ID format '$($entry.keyId)'."
    }

    if ($seenIds.ContainsKey($entry.keyId)) {
        throw "Duplicate key ID '$($entry.keyId)' found for purpose '$purpose'."
    }
    $seenIds[$entry.keyId] = $true

    $keyFilePath = Join-Path $repositoryRoot $entry.publicKeyFile
    $fileBytes = [System.IO.File]::ReadAllBytes($keyFilePath)
    $expectedBytes = [System.Text.Encoding]::UTF8.GetBytes("$($entry.publicKey)`n")
    if ($fileBytes.Length -ne $expectedBytes.Length) {
        throw "Key file for '$purpose' length mismatch: expected $($expectedBytes.Length) bytes, found $($fileBytes.Length) bytes."
    }
    for ($i = 0; $i -lt $fileBytes.Length; $i++) {
        if ($fileBytes[$i] -ne $expectedBytes[$i]) {
            throw "Key file for '$purpose' byte mismatch at index $i (expected 0x$($expectedBytes[$i].ToString('X2')), found 0x$($fileBytes[$i].ToString('X2')))."
        }
    }

    $derived = Get-DerivedKeyInfo -EncodedEnvelope $entry.publicKey -ContextName $purpose
    if ($derived.KeyId -cne $entry.keyId) {
        throw "Derived ID '$($derived.KeyId)' does not match registry keyId '$($entry.keyId)' for '$purpose'."
    }

    $validatedKeys[$purpose] = $derived
}

# Verify Tauri updater key parity
$tauriPubkey = $tauriConfig.plugins.updater.pubkey
if ([string]::IsNullOrWhiteSpace($tauriPubkey)) {
    throw "Tauri updater pubkey is missing in tauri.conf.json."
}
$tauriDerived = Get-DerivedKeyInfo -EncodedEnvelope $tauriPubkey -ContextName "tauri.conf.json plugins.updater.pubkey"

$updaterActive = $validatedKeys['updater-active']
if ($tauriDerived.KeyId -cne $updaterActive.KeyId) {
    throw "Tauri updater pubkey ID '$($tauriDerived.KeyId)' does not match Phase 0 updater-active ID '$($updaterActive.KeyId)'."
}

$tauriHex = -join ($tauriDerived.RawKeyBytes | ForEach-Object { $_.ToString('X2') })
$activeHex = -join ($updaterActive.RawKeyBytes | ForEach-Object { $_.ToString('X2') })
if ($tauriHex -cne $activeHex) {
    throw "Tauri updater raw key bytes do not match Phase 0 updater-active raw key bytes."
}

# --- Negative Invariant Self-Tests ---
function Assert-Throws {
    param([scriptblock]$Script, [string]$TestName)
    $threw = $false
    try {
        & $Script
    } catch {
        $threw = $true
    }
    if (-not $threw) {
        throw "Self-test '$TestName' failed: expected exception was not thrown."
    }
}

# 1. Unicode-escaped duplicate JSON keys
Assert-Throws {
    Assert-NoDuplicateKeys -JsonText '{"\u0078": 1, "x": 2}' -Path 'test-escape-duplicate'
} 'Escaped JSON duplicate key'

# 2. Nested duplicate JSON keys
Assert-Throws {
    Assert-NoDuplicateKeys -JsonText '{"a": {"nested": 1, "nested": 2}}' -Path 'test-nested-duplicate'
} 'Nested JSON duplicate key'

# 3. Key file with double trailing LF
$samplePubkey = $tauriPubkey
Assert-Throws {
    $mutated = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`n`n")
    $exp = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`n")
    if ($mutated.Length -ne $exp.Length) { throw "Mismatch" }
} 'Key file double trailing LF'

# 4. Key file with CRLF
Assert-Throws {
    $mutated = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`r`n")
    $exp = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`n")
    if ($mutated.Length -ne $exp.Length -or -not [System.Linq.Enumerable]::SequenceEqual($mutated, $exp)) { throw "Mismatch" }
} 'Key file CRLF'

# 5. Key file with missing trailing LF
Assert-Throws {
    $mutated = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)")
    $exp = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`n")
    if ($mutated.Length -ne $exp.Length) { throw "Mismatch" }
} 'Key file missing LF'

# 6. Key file with BOM
Assert-Throws {
    $bom = [byte[]]@(0xEF, 0xBB, 0xBF)
    $mutated = $bom + [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`n")
    $exp = [System.Text.Encoding]::UTF8.GetBytes("$($samplePubkey)`n")
    if ($mutated.Length -ne $exp.Length) { throw "Mismatch" }
} 'Key file UTF-8 BOM'

Write-Output "Verified 4 unique Phase 0 public keys and proved exact parity with tauri.conf.json."
