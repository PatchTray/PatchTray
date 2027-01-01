#Requires -Version 7

<#
.SYNOPSIS
Builds and tests the Rune edition of PatchTray on Windows x64. See README.md.
.DESCRIPTION
Runs the selected checks in order and stops at the first failure.

  Rust     cargo test with the inspection feature
  Release  the production build, then the plug-in probe inside that PatchTray.exe
  Native   the audio engine's CTest suite, including the cases that load the test VST3
  Session  the Rune controls, event pump, engine, test VST3 and preset store, using in-memory audio

The app never opens normally, and nothing is installed or published.
.PARAMETER Check
Which checks to run. Default: all.
.PARAMETER DevEnv
Optional script that puts the build tools on PATH. Without it, and without cl on PATH, the
newest Visual Studio with the C++ tools is used.
.PARAMETER WorkDir
Where everything but the cargo build goes. Default: rune-checks in the cargo target folder.
.PARAMETER DryRun
Check the tools and versions and print the commands, without building or testing.
.EXAMPLE
./testing/rune-checks/verify.ps1
.EXAMPLE
./testing/rune-checks/verify.ps1 -Check Rust, Native -DryRun
#>
[CmdletBinding()]
param(
    [ValidateSet('Rust', 'Release', 'Native', 'Session')]
    [string[]]$Check = @('Rust', 'Release', 'Native', 'Session'),
    [string]$DevEnv,
    [string]$WorkDir,
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Exit codes are checked here; do not let a user preference turn them into other errors.
$PSNativeCommandUseErrorActionPreference = $false

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$engineSource = Join-Path $repo 'src-cpp'
$fixtureReady = $false

function Invoke-Tool([string]$Tool, [string[]]$Arguments) {
    $shown = $Arguments | ForEach-Object { $_ -match '\s' ? ('"{0}"' -f $_) : $_ }
    Write-Host "> $Tool $($shown -join ' ')"
    if ($DryRun) { return }
    & $Tool @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$Tool failed with exit code $LASTEXITCODE." }
}

# Tests must not see the real settings, presets or crash folder, whatever they do.
function Invoke-WithTestProfile([scriptblock]$Action) {
    $saved = @{}
    foreach ($name in 'APPDATA', 'LOCALAPPDATA') {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name)
        $folder = Join-Path $WorkDir "profile/$name"
        if (-not $DryRun) { New-Item -ItemType Directory -Force $folder | Out-Null }
        [Environment]::SetEnvironmentVariable($name, $folder)
    }
    try { & $Action }
    finally { foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) } }
}

function Enter-VisualStudio {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { return }
    $found = & $vswhere -latest -products * -property installationPath `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64
    if (-not $found) { return }
    Import-Module (Join-Path $found 'Common7/Tools/Microsoft.VisualStudio.DevShell.dll')
    Enter-VsDevShell -VsInstallPath $found -SkipAutomaticLocation -Arch amd64 -HostArch amd64 | Out-Null
}

# Every build here uses one JUCE checkout: PATCHTRAY_JUCE_DIR, or a clone of the tag src-cpp pins.
function Resolve-Juce {
    $pin = @(Select-String -LiteralPath (Join-Path $engineSource 'CMakeLists.txt') -Pattern '^\s*GIT_TAG\s+(\S+)')
    if ($pin.Count -ne 1) { throw 'Expected exactly one GIT_TAG, for JUCE, in src-cpp/CMakeLists.txt.' }
    $tag = $pin[0].Matches[0].Groups[1].Value
    $folder = $env:PATCHTRAY_JUCE_DIR ? $env:PATCHTRAY_JUCE_DIR : (Join-Path $WorkDir 'juce')
    $project = Join-Path $folder 'CMakeLists.txt'
    if (-not $env:PATCHTRAY_JUCE_DIR -and -not (Test-Path -LiteralPath $project)) {
        Invoke-Tool git @('-c', 'core.longpaths=true', '-c', 'advice.detachedHead=false', 'clone', '--quiet',
            '--depth', '1', '--branch', $tag, 'https://github.com/juce-framework/JUCE.git', $folder)
        if ($DryRun) { return $folder }
    }
    # PATCHTRAY_JUCE_DIR replaces the pinned download without any version check of its own.
    if (-not (Test-Path -LiteralPath $project) -or
        -not (Select-String -Quiet -LiteralPath $project -Pattern "^project\(JUCE VERSION $([regex]::Escape($tag)) ")) {
        throw "$folder is not a JUCE $tag checkout, the version src-cpp pins."
    }
    return $folder
}

# Builds the test plug-in once per run and checks it with the production probe code.
function Invoke-Fixture([string[]]$Extra = @()) {
    Invoke-Tool pwsh (@('-NoProfile', '-File', (Join-Path $repo 'testing/rune-vst3/run.ps1'),
            '-BuildDir', (Join-Path $WorkDir 'fixture')) + $Extra)
    $script:fixtureReady = $true
}

function Test-Rust {
    Invoke-WithTestProfile { Invoke-Tool cargo @('test', '--locked', '--features', 'inspection') }
}

function Test-Release {
    # Default features: this is the program that ships.
    Invoke-Tool cargo @('build', '--release', '--locked')
    Invoke-Fixture @('-PatchTrayExe', (Join-Path $target 'release/PatchTray.exe'), '-RequireVoice')
}

function Test-Session {
    if (-not $fixtureReady) { Invoke-Fixture }
    # Cargo replaces main in its test harness. The isolated probe needs the
    # private child entry point from a build with the same in-memory backend.
    Invoke-Tool cargo @('build', '--locked', '--bin', 'PatchTray', '--features', 'session-fixture')
    $previousGain = $env:PATCHTRAY_TEST_GAIN_VST3
    $previousTrace = $env:PATCHTRAY_FIXTURE_TRACE
    $previousProbe = $env:PATCHTRAY_TEST_PROBE_EXE
    $previousDocs = $env:PATCHTRAY_TEST_DOCUMENTS
    $previousSinks = $env:PATCHTRAY_TEST_SINK_TRACE
    $docs = Join-Path $WorkDir 'session-documents'
    if (-not $DryRun) {
        New-Item -ItemType Directory -Force $docs | Out-Null
        foreach ($name in 'preset', 'settings', 'voice') {
            Remove-Item -LiteralPath (Join-Path $docs "$name.json") -ErrorAction Ignore
        }
    }
    $env:PATCHTRAY_TEST_DOCUMENTS = $docs
    $env:PATCHTRAY_TEST_PROBE_EXE = Join-Path $target 'debug/PatchTray.exe'
    $env:PATCHTRAY_TEST_GAIN_VST3 = Join-Path $WorkDir 'fixture/fixtures/flat/PatchTrayTestGain.vst3'
    try {
        # Each test gets its own process and traces, so that none can pass with the signal or the
        # plug-in loads of another.
        foreach ($test in 'native_signal_roundtrip', 'review_mute_then_remove',
            'a_blank_patch_is_silent_until_it_is_connected', 'a_mute_is_heard_after_a_refused_edit',
            'review_disk_discard_race', 'cancelled_swap_never_saves_old_settings',
            'windows_closing_keeps_what_only_the_plugins_have') {
            $trace = Join-Path $WorkDir "session-trace-$test.log"
            $sinks = Join-Path $docs "sinks-$test.json"
            if (-not $DryRun) { Remove-Item -LiteralPath $trace, $sinks -ErrorAction Ignore }
            $env:PATCHTRAY_FIXTURE_TRACE = $trace
            $env:PATCHTRAY_TEST_SINK_TRACE = $sinks
            Invoke-WithTestProfile {
                Invoke-Tool cargo @('test', '--locked', '--bin', 'PatchTray', '--features', 'session-fixture',
                    '--', '--ignored', '--exact', "scenes::tests::session::$test", '--nocapture')
            }
            if ($DryRun) { continue }
            # An empty filter also returns success. Demand independent loads in the
            # isolated probe and in the host processing the actual signal.
            if (-not (Test-Path -LiteralPath $trace) -or
                -not (Select-String -Quiet -LiteralPath $trace -Pattern ' PatchTray\.exe load$') -or
                -not (Select-String -Quiet -LiteralPath $trace -Pattern ' PatchTray-[0-9a-f]+\.exe load$')) {
                throw "$test did not load the test VST3 in both processes."
            }
            Write-Host "PASS  $test processed the test VST3 with an in-memory audio device"
        }
    } finally {
        $env:PATCHTRAY_TEST_GAIN_VST3 = $previousGain
        $env:PATCHTRAY_FIXTURE_TRACE = $previousTrace
        $env:PATCHTRAY_TEST_PROBE_EXE = $previousProbe
        $env:PATCHTRAY_TEST_DOCUMENTS = $previousDocs
        $env:PATCHTRAY_TEST_SINK_TRACE = $previousSinks
    }
    if ($DryRun) { return }
    $voice = Get-Content -LiteralPath (Join-Path $docs 'voice.json') -Raw
    if (-not (Test-Json -Json $voice -SchemaFile (Join-Path $repo 'json_schema/preset.schema.json')) -or
        $voice -notmatch '"patchtray_effect"\s*:\s*"voice-v1"') {
        throw 'The saved Voice session lacks a valid portable preset.'
    }
    Write-Host 'PASS  PatchTray Voice was discovered, processed audio, bypassed and restored from a valid preset'
    foreach ($name in 'preset', 'settings') {
        $schema = Join-Path $repo "json_schema/$name.schema.json"
        $saved = Get-Content -LiteralPath (Join-Path $docs "$name.json") -Raw
        if (-not (Test-Json -Json $saved -SchemaFile $schema)) {
            throw "The saved $name did not match the JSON schema."
        }
        foreach ($example in (Get-Content -LiteralPath $schema -Raw | ConvertFrom-Json -AsHashtable).examples) {
            if (-not (Test-Json -Json ($example | ConvertTo-Json -Depth 100) -SchemaFile $schema)) {
                throw "The $name schema contains an invalid example."
            }
        }
        Write-Host "PASS  saved $name and examples match the $name schema"
    }
}

function Test-Native {
    if (-not $fixtureReady) { Invoke-Fixture }
    $build = Join-Path $WorkDir 'native'
    $trace = Join-Path $WorkDir 'native-trace.log'
    $configure = @('-S', $engineSource, '-B', $build, '-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release',
        '-DPATCHTRAY_BUILD_TESTS=ON', '-DPATCHTRAY_BUILD_VOICE=ON', '-DPATCHTRAY_VOICE_TESTS=ON',
        "-DFETCHCONTENT_SOURCE_DIR_JUCE:PATH=$juce")
    if ($env:PATCHTRAY_RNNOISE_CACHE) {
        $configure += "-DPATCHTRAY_RNNOISE_CACHE:PATH=$env:PATCHTRAY_RNNOISE_CACHE"
    }
    Invoke-Tool cmake $configure
    # Build every suite registered with CTest, including DirectSound and the optional Voice network.
    Invoke-Tool cmake @('--build', $build)

    $log = Join-Path $build 'Testing/Temporary/LastTest.log'
    if (-not $DryRun) { Remove-Item -LiteralPath $trace, $log -ErrorAction Ignore }
    $env:PATCHTRAY_TEST_GAIN_VST3 = Join-Path $WorkDir 'fixture/fixtures/flat/PatchTrayTestGain.vst3'
    $env:PATCHTRAY_FIXTURE_TRACE = $trace
    try {
        Invoke-WithTestProfile { Invoke-Tool ctest @('--test-dir', $build, '--no-tests=error') }
    } catch {
        # The full log is thousands of lines: show what failed, and the end in case of a crash.
        if (Test-Path -LiteralPath $log) {
            Select-String -LiteralPath $log -SimpleMatch '[  FAILED  ]' -Context 0, 1 | Out-Host
            Write-Host "`nEnd of ${log}:"
            Get-Content -LiteralPath $log -Tail 30 | Out-Host
        }
        throw
    } finally {
        Remove-Item Env:PATCHTRAY_TEST_GAIN_VST3, Env:PATCHTRAY_FIXTURE_TRACE
    }
    if ($DryRun) { return }
    # Skipped cases still pass, so ask the plug-in itself whether the tests loaded it.
    if (-not (Test-Path -LiteralPath $trace) -or
        -not (Select-String -Quiet -LiteralPath $trace -Pattern ' patchtray_engine_tests\.exe load$')) {
        throw 'The engine tests passed without loading the test VST3.'
    }
    Write-Host 'PASS  the engine tests loaded the test VST3'
}

# --- Check every input first: the builds take minutes --------------------------------------------

if ($DevEnv) { & $DevEnv }
elseif (-not (Get-Command cl -ErrorAction Ignore)) { Enter-VisualStudio }

$tools = 'cargo', 'cl', 'cmake', 'ctest', 'ninja', 'git', 'pwsh'
$missing = @($tools | Where-Object { -not (Get-Command $_ -CommandType Application -ErrorAction Ignore) })
if ($missing) { throw "Not on PATH: $($missing -join ', '). See testing/rune-checks/README.md." }
foreach ($tool in $tools) {
    Write-Host ('{0,-8}{1}' -f $tool, (Get-Command $tool -CommandType Application | Select-Object -First 1).Source)
}

Push-Location -LiteralPath $repo
try {
    # Cargo knows its target folder, whether it comes from the environment, a config file or the default.
    $metadata = cargo metadata --no-deps --locked --format-version 1
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed with exit code $LASTEXITCODE." }
    $target = ($metadata | ConvertFrom-Json).target_directory
} finally { Pop-Location }

$WorkDir = $WorkDir ?
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($WorkDir) : (Join-Path $target 'rune-checks')
if (-not $DryRun) { New-Item -ItemType Directory -Force $WorkDir | Out-Null }
$previousJuce = $env:PATCHTRAY_JUCE_DIR
$previousGenerator = $env:CMAKE_GENERATOR
$juce = Resolve-Juce
Write-Host ('{0,-8}{1}' -f 'JUCE', $juce)
Write-Host ('{0,-8}{1}' -f 'work', $WorkDir)

# --- Run -----------------------------------------------------------------------------------------

$results = [ordered]@{}
Push-Location -LiteralPath $repo
try {
    $env:PATCHTRAY_JUCE_DIR = $juce
    # Without a choice, cargo builds the engine with Visual Studio, and CMake then refuses a folder
    # that an earlier build has made with Ninja.
    if (-not $env:CMAKE_GENERATOR) { $env:CMAKE_GENERATOR = 'Ninja' }
    # A fixed order, so that Native can reuse the plug-in Release has built.
    foreach ($name in 'Rust', 'Release', 'Native', 'Session' | Where-Object { $_ -in $Check }) {
        Write-Host "`n== $name =="
        $clock = [Diagnostics.Stopwatch]::StartNew()
        & "Test-$name"
        $results[$name] = $clock.Elapsed
    }
} finally {
    $env:PATCHTRAY_JUCE_DIR = $previousJuce
    $env:CMAKE_GENERATOR = $previousGenerator
    Pop-Location
}

Write-Host "`n$($DryRun ? 'Dry run: nothing was built or tested' : 'All selected checks passed')"
if (-not $DryRun) {
    foreach ($name in $results.Keys) { Write-Host ('{0,-8}{1:hh\:mm\:ss}' -f $name, $results[$name]) }
}
exit 0
