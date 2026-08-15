[CmdletBinding()]
param(
    [Parameter(Mandatory)] [string]$CargoPath,
    [Parameter(Mandatory)] [string]$WorkspacePath,
    [Parameter(Mandatory)] [string]$FixturePath,
    [Parameter(Mandatory)] [string]$CargoHome,
    [Parameter(Mandatory)] [string]$RustupHome,
    [Parameter(Mandatory)] [string]$LogPath,
    [Parameter(Mandatory)] [string]$ResultPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$exitCode = 1

try {
    $identity = (whoami.exe).Trim()
    if ($identity -ne 'nt authority\system') {
        throw "Expected SYSTEM identity, got '$identity'"
    }

    $env:CARGO_HOME = $CargoHome
    $env:RUSTUP_HOME = $RustupHome
    $env:PATH = "$(Split-Path -Parent $CargoPath);$env:PATH"
    $env:CARGO_TERM_COLOR = 'always'
    $env:PATCHTRAY_ALLOW_EPHEMERAL_TEST_CA = '1'
    $env:PATCHTRAY_SIGNED_FIXTURE_DIR = $FixturePath
    Set-Location -LiteralPath $WorkspacePath

    "PATCHTRAY_ENV_TLS task identity: $identity" | Tee-Object -FilePath $LogPath
    & $CargoPath test --locked -p patchtray-installer-protocol-harness tests::test_real_winhttp_local_https_environmental -- --exact --ignored --nocapture 2>&1 |
        Tee-Object -FilePath $LogPath -Append
    $exitCode = $LASTEXITCODE

    if ($exitCode -eq 0) {
        & $CargoPath test --locked -p patchtray-installer-protocol-harness tests::test_historical_production_signed_payload_environmental -- --exact --ignored --nocapture 2>&1 |
            Tee-Object -FilePath $LogPath -Append
        $exitCode = $LASTEXITCODE
    }
} catch {
    $_ | Out-String | Tee-Object -FilePath $LogPath -Append
    $exitCode = 1
} finally {
    Set-Content -LiteralPath $ResultPath -Value $exitCode -NoNewline
}

exit $exitCode
