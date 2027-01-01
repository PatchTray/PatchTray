[CmdletBinding()]
param(
    [string]$ArtifactDirectory
)

$ErrorActionPreference = "Stop"
$fixtureRoot = $PSScriptRoot
$evidence = Get-Content -LiteralPath (Join-Path $fixtureRoot "artifact-signing-evidence.json") -Raw |
    ConvertFrom-Json

if ($evidence.certificates.Count -lt 2) {
    throw "At least two daily Artifact Signing certificate fixtures are required."
}

$thumbprints = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$issuers = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($entry in $evidence.certificates) {
    $fixturePath = Join-Path $fixtureRoot $entry.fixture
    $fixtureHash = (Get-FileHash -LiteralPath $fixturePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($fixtureHash -cne $entry.fixtureSha256) {
        throw "Certificate fixture hash changed: $($entry.fixture)"
    }

    $certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new($fixturePath)
    # The evidence only has the name. The address of the publisher comes after it.
    if (-not $certificate.Subject.StartsWith("$($evidence.normalizedSubjectDiagnostic), ", [StringComparison]::Ordinal)) {
        throw "Unexpected normalized subject in $($entry.fixture): $($certificate.Subject)"
    }
    if ($certificate.Issuer -cne $entry.issuer -or $certificate.SerialNumber -cne $entry.serialNumber -or
        $certificate.Thumbprint -cne $entry.thumbprint) {
        throw "Certificate identity evidence changed: $($entry.fixture)"
    }

    $eku = $certificate.Extensions |
        Where-Object { $_.Oid.Value -eq "2.5.29.37" } |
        Select-Object -First 1
    if (-not $eku) { throw "Enhanced Key Usage is absent: $($entry.fixture)" }
    $formattedEku = $eku.Format($false)
    foreach ($requiredOid in @(
        $evidence.requiredEnhancedKeyUsages.codeSigning,
        $evidence.requiredEnhancedKeyUsages.microsoftArtifactSigning,
        $evidence.requiredEnhancedKeyUsages.durableIdentity
    )) {
        if ($formattedEku -notmatch [Regex]::Escape($requiredOid)) {
            throw "Required EKU $requiredOid is absent: $($entry.fixture)"
        }
    }

    [void]$thumbprints.Add($certificate.Thumbprint)
    [void]$issuers.Add($certificate.Issuer)

    if ($ArtifactDirectory) {
        $artifactPath = Join-Path $ArtifactDirectory "v$($entry.releaseVersion)\PatchTraySetup.exe"
        $artifactHash = (Get-FileHash -LiteralPath $artifactPath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($artifactHash -cne $entry.releaseArtifactSha256) {
            throw "Release artifact hash changed: v$($entry.releaseVersion)"
        }
        $signature = Get-AuthenticodeSignature -LiteralPath $artifactPath
        if ($signature.Status -ne [Management.Automation.SignatureStatus]::Valid -or
            $signature.SignerCertificate.Thumbprint -cne $entry.thumbprint) {
            throw "Authenticode evidence is invalid: v$($entry.releaseVersion)"
        }
    }
}

if ($thumbprints.Count -ne $evidence.certificates.Count -or $issuers.Count -lt 2) {
    throw "Fixtures do not prove rotation across separately issued daily certificates."
}

Write-Host "Validated $($evidence.certificates.Count) Artifact Signing certificate fixtures and the durable identity EKU."
