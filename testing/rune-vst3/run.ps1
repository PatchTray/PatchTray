#Requires -Version 7
<#
.SYNOPSIS
Builds the test-only VST3 fixture and checks that PatchTray really loads it. See README.md.
.PARAMETER BuildDir
Where everything is built and run. Nothing is written to the repository.
.PARAMETER DevEnv
Optional script that puts MSVC, CMake and Ninja on PATH. It is dot-sourced first.
.PARAMETER PatchTrayExe
A Rune PatchTray.exe to test. Without it, only the fixture's own host is run.
.PARAMETER SkipBuild
Reuse what an earlier run built in BuildDir.
#>
[CmdletBinding()]
param(
    [string]$BuildDir = (Join-Path ([IO.Path]::GetTempPath()) 'patchtray-rune-vst3'),
    [string]$DevEnv,
    [string]$PatchTrayExe,
    [switch]$RequireVoice,
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$failed = 0

function Assert-That([bool]$Passed, [string]$What) {
    Write-Host "$($Passed ? 'PASS' : 'FAIL')  $What"
    if (-not $Passed) { $script:failed++ }
}

# Runs one process without a window and with its own profile and temp folders, then returns its
# exit code, its output and what the fixture wrote to its trace.
function Invoke-Isolated([string]$Exe, [string[]]$Arguments, [int]$TimeoutMs = 60000) {
    $root = Join-Path $work ([guid]::NewGuid().ToString('N'))
    $trace = Join-Path $root 'trace.log'
    $start = [Diagnostics.ProcessStartInfo]::new($Exe)
    foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.WorkingDirectory = (New-Item -ItemType Directory -Force $root).FullName
    foreach ($name in 'APPDATA', 'LOCALAPPDATA', 'USERPROFILE', 'TEMP', 'TMP') {
        $start.Environment[$name] = (New-Item -ItemType Directory -Force (Join-Path $root $name)).FullName
    }
    $start.Environment['PATCHTRAY_FIXTURE_TRACE'] = $trace

    $process = [Diagnostics.Process]::Start($start)
    $output = $process.StandardOutput.ReadToEndAsync()
    $errors = $process.StandardError.ReadToEndAsync()
    if (-not $process.WaitForExit($TimeoutMs)) {
        $process.Kill($true)
        throw "$Exe did not finish within $TimeoutMs ms and was stopped."
    }
    [pscustomobject]@{
        ExitCode = $process.ExitCode
        Output   = $output.GetAwaiter().GetResult().Trim()
        Errors   = $errors.GetAwaiter().GetResult().Trim()
        Trace    = @(if (Test-Path $trace) { Get-Content $trace })
        Profile  = @(Get-ChildItem -Recurse -File (Join-Path $root 'APPDATA'), (Join-Path $root 'LOCALAPPDATA'))
    }
}

# Probes one path with PatchTray.exe and returns { Success, Stage, Message, Run }.
function Invoke-PatchTrayProbe([string]$Path, [int]$SampleRate, [int]$BlockSize) {
    if ($diagnostic) {
        $run = Invoke-Isolated $PatchTrayExe @('--probe-plugin', $Path, $SampleRate, $BlockSize, 2, 2, 30000)
        $json = $run.Output | ConvertFrom-Json
        return [pscustomobject]@{ Success = $json.success; Stage = $json.stage; Message = $json.message; Run = $run }
    }
    # The private child protocol: PatchTray waits for the go file, then writes its result.
    $files = (New-Item -ItemType Directory (Join-Path $work ([guid]::NewGuid().ToString('N')))).FullName
    $result, $go, $progress = 'result.json', 'go', 'progress.log' | ForEach-Object { Join-Path $files $_ }
    New-Item -ItemType File $go | Out-Null
    $run = Invoke-Isolated $PatchTrayExe @(
        '--patchtray-plugin-probe-v1', $Path, $SampleRate, $BlockSize, 2, 2, $result, $go, $progress)
    if (-not (Test-Path $result)) { throw "PatchTray.exe exited with $($run.ExitCode) and no probe result." }
    $json = Get-Content -Raw $result | ConvertFrom-Json
    [pscustomobject]@{
        Success = $json.success; Stage = @(Get-Content $progress)[-1]; Message = $json.message; Run = $run
    }
}

if ($DevEnv) { . $DevEnv }
$BuildDir = [IO.Path]::GetFullPath($BuildDir)
$work = Join-Path $BuildDir 'run'

if (-not $SkipBuild) {
    foreach ($tool in 'cl', 'cmake', 'ninja') {
        if (-not (Get-Command $tool -ErrorAction Ignore)) { throw "$tool is not on PATH. Pass -DevEnv or use a developer shell." }
    }
    # One job: this may share a machine with the main build.
    cmake -S $PSScriptRoot -B $BuildDir -G Ninja -DCMAKE_BUILD_TYPE=Release
    if ($LASTEXITCODE) { throw 'CMake configure failed.' }
    cmake --build $BuildDir --parallel 1
    if ($LASTEXITCODE) { throw 'Build failed.' }
}

$hostExe = Join-Path $BuildDir 'vst3_fixture_host.exe'
$flat = Join-Path $BuildDir 'fixtures\flat\PatchTrayTestGain.vst3'
$bundle = Join-Path $BuildDir 'fixtures\bundle layout\PatchTrayTestGain.vst3'
$control = Join-Path $BuildDir 'fixtures\control\NoFactory.vst3'
foreach ($path in $hostExe, $flat, $bundle, $control) {
    if (-not (Test-Path $path)) { throw "Missing $path. Run without -SkipBuild first." }
}
if (Test-Path $work) { Remove-Item -Recurse -Force $work }
New-Item -ItemType Directory $work | Out-Null

# A crash must fail the run, not open a Windows error dialog. Child processes inherit this.
Add-Type -Namespace PatchTrayFixture -Name Native -MemberDefinition `
    '[DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint mode);'
$previousMode = [PatchTrayFixture.Native]::SetErrorMode(0x8003)
try {
    Write-Host "`n== Fixture host: production probe, samples and state =="
    $run = Invoke-Isolated $hostExe @($flat, $bundle, $control)
    Write-Host $run.Output
    if ($run.Errors) { Write-Host $run.Errors }
    Assert-That ($run.ExitCode -eq 0) "fixture host exits 0 (got $($run.ExitCode))"

    Write-Host "`n== PatchTray.exe =="
    if (-not $PatchTrayExe) {
        if ($RequireVoice) { throw '-RequireVoice needs -PatchTrayExe.' }
        Write-Host 'NOT RUN  pass -PatchTrayExe to test the application itself'
    } else {
        $PatchTrayExe = (Resolve-Path $PatchTrayExe).ProviderPath
        foreach ($folder in $env:ProgramFiles, ${env:ProgramFiles(x86)}) {
            if ($folder -and $PatchTrayExe.StartsWith("$folder\", 'OrdinalIgnoreCase')) {
                throw 'Refusing to run an installed PatchTray. Pass a build output.'
            }
        }
        # A build that does not know an argument ignores it and opens the real application, so
        # look for each entry point in the file before starting it.
        $image = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($PatchTrayExe))
        $diagnostic = $image.Contains('usage: plugin-probe-diagnostic')
        if (-not $image.Contains('--patchtray-plugin-probe-v1')) {
            throw "$PatchTrayExe has no plug-in probe. It was not started."
        }
        Write-Host ($diagnostic ? 'Using --probe-plugin' :
            'Built without the plugin-probe-diagnostic feature: using the private probe child directly')

        $exeName = Split-Path -Leaf $PatchTrayExe
        foreach ($case in @(
                @{ Name = 'single-file plug-in'; Path = $flat; Rate = 48000; Block = 512 },
                @{ Name = 'bundle'; Path = $bundle; Rate = 44100; Block = 64 })) {
            $probe = Invoke-PatchTrayProbe $case.Path $case.Rate $case.Block
            Assert-That ($probe.Run.ExitCode -eq 0 -and $probe.Success -and $probe.Stage -eq 'cleanup') `
                "$($case.Name): $($probe.Message)"
            # The fixture's own account of who loaded it and what the host asked for.
            $events = @($probe.Run.Trace | ForEach-Object { ($_ -split ' ', 3)[2] })
            $hosts = @($probe.Run.Trace | ForEach-Object { ($_ -split ' ', 3)[1] } | Sort-Object -Unique)
            $wanted = 'load', 'initialize', "setup $($case.Rate) $($case.Block)", 'active 1', 'active 0', 'terminate', 'unload'
            $missing = @($wanted | Where-Object { $_ -notin $events })
            Assert-That ($hosts.Count -eq 1 -and $hosts[0] -eq $exeName -and -not $missing) `
                "$($case.Name): loaded, prepared and unloaded inside $exeName$(if ($missing) { "; missing: $($missing -join ', ')" })"
            Assert-That (-not $probe.Run.Profile) "$($case.Name): no profile files written"
        }
        if ($RequireVoice) {
            $voice = Join-Path (Split-Path -Parent $PatchTrayExe) 'PatchTray Voice.vst3'
            if (-not (Test-Path -LiteralPath $voice -PathType Leaf)) {
                throw "Bundled effect missing from $voice"
            }
            $digest = (Get-FileHash -LiteralPath $voice -Algorithm SHA256).Hash.ToLowerInvariant()
            if (-not $image.Contains($digest)) {
                throw 'The bundled effect does not match this PatchTray.exe build.'
            }
            foreach ($rate in 44100, 48000, 96000) {
                $probe = Invoke-PatchTrayProbe $voice $rate 128
                Assert-That ($probe.Run.ExitCode -eq 0 -and $probe.Success -and $probe.Stage -eq 'cleanup') `
                    "PatchTray Voice at $rate Hz, 128 samples, loaded and cleaned up. $($probe.Message)"
                Assert-That (-not $probe.Run.Profile) 'Voice probe left the profile alone'
            }
        }
        $probe = Invoke-PatchTrayProbe $control 48000 512
        Assert-That (-not $probe.Success -and $probe.Stage -eq 'discovery') `
            "DLL without a factory is rejected: $($probe.Message)"
    }
} finally {
    [void][PatchTrayFixture.Native]::SetErrorMode($previousMode)
}

Write-Host "`n$($failed ? "$failed check(s) FAILED" : 'All checks that ran passed')"
exit ($failed ? 1 : 0)
