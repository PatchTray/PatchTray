[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$OutputDirectory
)

$ErrorActionPreference = "Stop"
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$outputRoot = [System.IO.Path]::GetFullPath((Join-Path $repoRoot $OutputDirectory))
$manifestPath = Join-Path $outputRoot "installer-manifest-v1.json"
$signaturePath = Join-Path $outputRoot "installer-manifest-v1.json.sig"
$payloadPath = Join-Path $outputRoot "PatchTraySetup.exe"
$updaterSignaturePath = "$payloadPath.sig"

New-Item -ItemType Directory -Path $outputRoot -Force | Out-Null
$client = [System.Net.Http.HttpClient]::new()
try {
    $manifestResponse = $client.GetAsync(
        "https://download.patchtray.io/installer/v1/manifest.json"
    ).GetAwaiter().GetResult()
    if (-not $manifestResponse.IsSuccessStatusCode) {
        throw "Stable manifest returned HTTP $([int]$manifestResponse.StatusCode)."
    }
    $feedIds = @($manifestResponse.Headers.GetValues("X-PatchTray-Feed-Id"))
    if ($feedIds.Count -ne 1 -or $feedIds[0] -notmatch '^[a-f0-9]{64}$') {
        throw "Stable manifest omitted one valid feed ID."
    }
    $feedId = $feedIds[0]
    [System.IO.File]::WriteAllBytes(
        $manifestPath,
        $manifestResponse.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
    )
    if ((Get-FileHash -LiteralPath $manifestPath -Algorithm SHA256).Hash.ToLowerInvariant() -cne $feedId) {
        throw "Stable manifest bytes do not match the feed ID header."
    }

    $signatureResponse = $client.GetAsync(
        "https://download.patchtray.io/installer/v1/manifest.json.sig?feed=$feedId"
    ).GetAwaiter().GetResult()
    if (-not $signatureResponse.IsSuccessStatusCode) {
        throw "Stable feed signature returned HTTP $([int]$signatureResponse.StatusCode)."
    }
    $signatureFeedIds = @($signatureResponse.Headers.GetValues("X-PatchTray-Feed-Id"))
    if ($signatureFeedIds.Count -ne 1 -or $signatureFeedIds[0] -cne $feedId) {
        throw "Stable feed pair has inconsistent feed IDs."
    }
    [System.IO.File]::WriteAllBytes(
        $signaturePath,
        $signatureResponse.Content.ReadAsByteArrayAsync().GetAwaiter().GetResult()
    )
}
finally {
    $client.Dispose()
}

$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
Push-Location (Join-Path $repoRoot "installer\launcher")
try {
    cargo run --locked -p patchtray-installer --example validate_feed -- `
        $manifestPath $signaturePath $now
    if ($LASTEXITCODE -ne 0) { throw "Stable feed authentication failed." }
}
finally {
    Pop-Location
}

$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json
Invoke-WebRequest -Uri $manifest.payload.url -OutFile $payloadPath
[System.IO.File]::WriteAllText(
    $updaterSignaturePath,
    $manifest.payload.updater_signature + "`n",
    [System.Text.UTF8Encoding]::new($false)
)

$now = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
Push-Location (Join-Path $repoRoot "installer\launcher")
try {
    cargo run --locked -p patchtray-installer --example validate_feed -- `
        $manifestPath $signaturePath $now $payloadPath
    if ($LASTEXITCODE -ne 0) { throw "Stable payload verification failed." }
}
finally {
    Pop-Location
}

Write-Host "Verified stable installer feed $feedId and payload $($manifest.payload.version)."
