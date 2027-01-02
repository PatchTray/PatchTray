#requires -Version 5.1
<#
.SYNOPSIS
    Tests package.ps1 with stand-in programs in a temporary folder.

.DESCRIPTION
    Builds, installs and starts nothing of PatchTray's. The programs being packaged are
    minimal PE files that are only read. cargo is always a stand-in; so is makensis,
    unless -Makensis names a real one, which then also compiles installer.nsi. The
    resulting installer is inspected but never run.

.PARAMETER Makensis
    makensis.exe from NSIS 3, to compile the real installer script as well.

.PARAMETER ScratchDir
    Where to make the temporary folder. Defaults to the system's one.
#>
[CmdletBinding()]
param(
    [string]$Makensis,
    [string]$ScratchDir = [IO.Path]::GetTempPath()
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$package = Join-Path $PSScriptRoot 'package.ps1'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
if ($Makensis) { $Makensis = (Resolve-Path -LiteralPath $Makensis).ProviderPath }

# Spaces, wildcard and variable characters, and letters outside every single code page.
$odd = 'a b [1] $x ' + [char]0xE9 + [char]0x0130 + [char]0x65E5
$root = Join-Path $ScratchDir ('pt-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$scratch = Join-Path $root $odd
$failures = 0

function New-Folder([string]$Name) {
    $path = Join-Path $scratch $Name
    [void][IO.Directory]::CreateDirectory($path)
    return $path
}

# A valid x64 PE with one section that holds an import table. It has no code.
function New-Pe([string]$Path, [string[]]$Imports = @('KERNEL32.dll'), [int]$Subsystem = 2, [int]$Machine = 0x8664, [switch]$Dll) {
    $bytes = New-Object byte[] 0x800
    $put = {
        param([int]$At, [byte[]]$Data)
        [Array]::Copy($Data, 0, $bytes, $At, $Data.Length)
    }
    $u16 = { param([int]$At, [int]$Value) & $put $At ([BitConverter]::GetBytes([uint16]$Value)) }
    $u32 = { param([int]$At, [int]$Value) & $put $At ([BitConverter]::GetBytes([uint32]$Value)) }
    & $u16 0x00 0x5A4D
    & $u32 0x3C 0x80
    & $u32 0x80 0x4550
    & $u16 0x84 $Machine
    & $u16 0x86 1             # sections
    & $u16 0x94 0xF0          # optional header size
    & $u16 0x96 $(if ($Dll) { 0x2022 } else { 0x22 })
    & $u16 0x98 0x20B         # PE32+
    & $put 0x9A ([byte[]](14, 44))
    & $u16 (0x98 + 68) $Subsystem
    & $u32 (0x98 + 108) 16    # data directories
    & $u32 (0x98 + 120) 0x1000
    $section = 0x98 + 0xF0
    & $put $section ([Text.Encoding]::ASCII.GetBytes('.rdata'))
    & $u32 ($section + 8) 0x600
    & $u32 ($section + 12) 0x1000
    & $u32 ($section + 16) 0x600
    & $u32 ($section + 20) 0x200
    $text = 0x200
    for ($i = 0; $i -lt $Imports.Count; $i++) {
        & $u32 (0x200 + 20 * $i + 12) (0x1000 + $text)
        & $put (0x200 + $text) ([Text.Encoding]::ASCII.GetBytes($Imports[$i]))
        $text += $Imports[$i].Length + 1
    }
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Path))
    [IO.File]::WriteAllBytes($Path, $bytes)
}

# A stand-in program that records the digest of an effect, as a real build does. $At places
# the digest at that position in the file; by default it directly follows the PE image.
function New-Host([string]$Path, [string]$Voice, [string[]]$Imports = @('KERNEL32.dll'), [int]$At = 0x800) {
    New-Pe $Path $Imports
    Add-Text $Path (Get-FileHash -LiteralPath $Voice -Algorithm SHA256).Hash.ToLowerInvariant() $At
}

function Add-Text([string]$Path, [string]$Text, [int]$At = 0x800) {
    $stream = [IO.File]::OpenWrite($Path)
    try {
        $stream.Position = $At
        $bytes = [Text.Encoding]::ASCII.GetBytes($Text)
        $stream.Write($bytes, 0, $bytes.Length)
    }
    finally { $stream.Dispose() }
}

function Assert([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
}

function Assert-Equal($Actual, $Expected, [string]$What) {
    $a = @($Actual) -join '|'
    $e = @($Expected) -join '|'
    if ($a -cne $e) { throw "${What}: expected '$e', got '$a'" }
}

function Test([string]$Name, [scriptblock]$Body) {
    try {
        & $Body
        Write-Host "ok    $Name"
    }
    catch {
        $script:failures++
        Write-Host "FAIL  $Name`n      $($_.Exception.Message)`n      $($_.ScriptStackTrace)" -ForegroundColor Red
    }
}

# Runs package.ps1 quietly; returns its files, warnings and error.
function Invoke-Package([hashtable]$Arguments) {
    $result = [pscustomobject]@{ Files = @(); Warnings = @(); Error = '' }
    $warnings = $null
    try {
        $result.Files = @(& $package @Arguments -WarningVariable warnings -WarningAction SilentlyContinue 6>$null)
    }
    catch {
        $result.Error = $_.Exception.Message
    }
    # The stand-ins have no version resource; that warning is expected throughout.
    $result.Warnings = @($warnings | ForEach-Object { "$_" } | Where-Object { $_ -cnotmatch 'has no version resource' })
    return $result
}

function Assert-Refused([hashtable]$Arguments, [string]$Pattern) {
    $out = New-Folder ('refused ' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    $result = Invoke-Package ($Arguments + @{ OutputDir = $out })
    Assert ($result.Error -cmatch $Pattern) "expected an error like '$Pattern', got '$($result.Error)'"
    Assert-Equal ([IO.Directory]::GetFileSystemEntries($out)) @() 'files left after a refusal'
}

function Get-ZipNames([string]$Path) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($Path)
    try { return @($zip.Entries | ForEach-Object { $_.FullName }) } finally { $zip.Dispose() }
}

function Write-Script([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText($Path, $Text.Replace("`r`n", "`n").Replace("`n", "`r`n"))
}

$environment = @{}
foreach ($name in 'PATH', 'CARGO_TARGET_DIR', 'PT_TEST_CAPTURE', 'PT_TEST_EXE', 'PT_TEST_SIGNER') {
    $environment[$name] = [Environment]::GetEnvironmentVariable($name)
}
$culture = [Threading.Thread]::CurrentThread.CurrentCulture

try {
    $manifest = [IO.File]::ReadAllText((Join-Path $repo 'Cargo.toml'))
    $version = [regex]::Match($manifest, '(?m)^version = "([^"]+)"').Groups[1].Value
    $base = "PatchTray-$version-windows-x64"

    $crtImports = 'KERNEL32.dll', 'VCRUNTIME140.dll', 'VCRUNTIME140_1.dll', 'MSVCP140.dll'
    $target = New-Folder 'target'
    New-Pe (Join-Path $target 'release\PatchTray Voice.vst3') $crtImports -Dll
    New-Host (Join-Path $target 'release\PatchTray.exe') (Join-Path $target 'release\PatchTray Voice.vst3') $crtImports
    $crt = New-Folder 'crt'
    New-Pe (Join-Path $crt 'msvcp140.dll') 'KERNEL32.dll', 'VCRUNTIME140.dll'
    foreach ($name in 'VCRUNTIME140.dll', 'vcruntime140_1.dll', 'msvcp140_atomic_wait.dll', 'msvcp140d.dll', 'other.dll') {
        New-Pe (Join-Path $crt $name)
    }
    $notices = Join-Path (New-Folder 'notices') 'notices [2].txt'
    [IO.File]::WriteAllText($notices, 'third-party notices')

    $tools = New-Folder 'tools'
    $capture = New-Folder 'capture'
    $env:PT_TEST_CAPTURE = $capture
    $fakeNsis = Join-Path $tools 'makensis.cmd'
    Write-Script $fakeNsis @'
@echo off
if "%~1"=="/VERSION" (echo v3.10& exit /b 0)
echo %*>"%PT_TEST_CAPTURE%\arguments.txt"
copy /y payload.nsh "%PT_TEST_CAPTURE%" >nul
copy /y installer.nsi PatchTray-Install.exe >nul
findstr /c:"!define SIGN_UNINSTALLER" payload.nsh >nul || exit /b 0
rem What !uninstfinalize in installer.nsi does.
echo uninstaller>"a b.tmp"
call .\sign.cmd "a b.tmp"
'@

    $everything = @('PatchTray.exe', 'PatchTray Voice.vst3', 'msvcp140.dll', 'msvcp140_atomic_wait.dll', 'vcruntime140.dll',
        'vcruntime140_1.dll', 'START_HERE.txt', 'LICENSE', 'THIRD_PARTY_NOTICES.txt')

    Test 'portable zip has the program, release runtime, quick start and notices' {
        $out = Join-Path $scratch 'portable'
        $result = Invoke-Package @{ SkipBuild = $true; PortableOnly = $true; TargetDir = $target
            RuntimeDir = $crt; Notices = $notices; OutputDir = $out }
        Assert-Equal $result.Error '' 'error'
        Assert-Equal $result.Warnings @() 'warnings'
        Assert-Equal $result.Files.Name @("$base-portable.zip", 'SHA256SUMS.txt') 'returned files'
        Assert-Equal ([IO.Directory]::GetFileSystemEntries($out).Count) 2 'entries in the output folder'
        $names = Get-ZipNames (Join-Path $out "$base-portable.zip")
        Assert-Equal @($names | Sort-Object) @($everything | ForEach-Object { "PatchTray/$_" } | Sort-Object) 'zip'
        $sum = [IO.File]::ReadAllText((Join-Path $out 'SHA256SUMS.txt'))
        $hash = (Get-FileHash -LiteralPath (Join-Path $out "$base-portable.zip")).Hash.ToLowerInvariant()
        Assert-Equal $sum "$hash  $base-portable.zip`n" 'checksums'
    }

    Test 'installer gets the same files, the program last in and first out' {
        $out = Join-Path $scratch 'full'
        $arguments = @{ SkipBuild = $true; TargetDir = $target; RuntimeDir = $crt; Notices = $notices
            OutputDir = $out; Makensis = $fakeNsis }
        Assert-Equal (Invoke-Package $arguments).Error '' 'error'
        # Again, over the first run's packages.
        $result = Invoke-Package $arguments
        Assert-Equal $result.Error '' 'error on the second run'
        Assert-Equal $result.Files.Name @("$base-portable.zip", "$base-setup.exe", 'SHA256SUMS.txt') 'returned files'
        Assert-Equal ([IO.Directory]::GetFileSystemEntries($out).Count) 3 'entries in the output folder'
        $script = [IO.File]::ReadAllText((Join-Path $capture 'payload.nsh'))
        $in = @([regex]::Matches($script, '(?m)^  File "payload\\([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
        $gone = @([regex]::Matches($script, '(?m)^  Delete "\$INSTDIR\\([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
        Assert-Equal @($in | Sort-Object) @($everything | Sort-Object) 'installed files'
        Assert-Equal @($gone | Sort-Object) @($everything | Sort-Object) 'removed files'
        Assert-Equal $in[-1] 'PatchTray.exe' 'last file installed'
        Assert-Equal $gone[0] 'PatchTray.exe' 'first file removed'
        Assert ($script.Contains("!define APP_VERSION `"$version`"")) 'version missing'
        Assert ($script -cmatch '!define APP_VERSION_NUMERIC "[0-9]+\.[0-9]+\.[0-9]+\.0"') 'numeric version missing'
        Assert ($script -cmatch '!define APP_SIZE_KB [1-9][0-9]*\r?\n') 'size missing'
        Assert (-not $script.Contains('SIGN_UNINSTALLER')) 'the uninstaller would be signed'
    }

    Test 'Turkish casing and German numbers change nothing' {
        foreach ($name in 'tr-TR', 'de-DE') {
            [Threading.Thread]::CurrentThread.CurrentCulture = New-Object Globalization.CultureInfo $name
            $result = Invoke-Package @{ SkipBuild = $true; TargetDir = $target; RuntimeDir = $crt
                Notices = $notices; OutputDir = (Join-Path $scratch $name); Makensis = $fakeNsis }
            Assert-Equal "$($result.Error)$($result.Warnings)" '' $name
            Assert-Equal (Get-ZipNames $result.Files[0].FullName).Count $everything.Count "$name files"
        }
    }

    Test 'relative paths start at the current folder' {
        Push-Location -LiteralPath $scratch
        try {
            $result = Invoke-Package @{ SkipBuild = $true; PortableOnly = $true; TargetDir = 'target'
                RuntimeDir = 'crt'; Notices = '.\notices\notices [2].txt'; OutputDir = 'relative' }
        }
        finally { Pop-Location }
        Assert-Equal $result.Error '' 'error'
        Assert ([IO.File]::Exists((Join-Path $scratch "relative\$base-portable.zip"))) 'zip is somewhere else'
    }

    Test 'builds with the release command and honors CARGO_TARGET_DIR' {
        $built = Join-Path $scratch 'built'
        Write-Script (Join-Path $tools 'cargo.cmd') @'
@echo off
cd>"%PT_TEST_CAPTURE%\cargo-folder.txt"
echo %*>"%PT_TEST_CAPTURE%\cargo-arguments.txt"
if "%PT_TEST_EXE%"=="" exit /b 101
mkdir "%CARGO_TARGET_DIR%\release"
copy /y "%PT_TEST_EXE%" "%CARGO_TARGET_DIR%\release\PatchTray.exe" >nul
for %%F in ("%PT_TEST_EXE%") do copy /y "%%~dpFPatchTray Voice.vst3" "%CARGO_TARGET_DIR%\release\PatchTray Voice.vst3" >nul
'@
        $env:PATH = $tools + ';' + $env:PATH
        $env:CARGO_TARGET_DIR = $built
        $env:PT_TEST_EXE = Join-Path $target 'release\PatchTray.exe'
        $result = Invoke-Package @{ PortableOnly = $true; RuntimeDir = $crt; OutputDir = (Join-Path $scratch 'from build') }
        Assert-Equal $result.Error '' 'error'
        $arguments = [IO.File]::ReadAllText((Join-Path $capture 'cargo-arguments.txt'))
        Assert ($arguments.StartsWith('build --release --locked --target-dir ')) "cargo got: $arguments"
        $folder = [IO.File]::ReadAllText((Join-Path $capture 'cargo-folder.txt')).Trim()
        Assert-Equal $folder.TrimEnd('\') $repo.TrimEnd('\') 'cargo folder'
        $env:PT_TEST_EXE = $null
        Assert-Refused @{ PortableOnly = $true; RuntimeDir = $crt } 'cargo build failed with exit code 101'
    }

    # Like the real build script: the program records the digest of the effect it is built with,
    # which is the one in PATCHTRAY_SIGNED_VOICE if that is set.
    $signing = New-Folder 'signing'
    $signer = Join-Path $signing 'sign [3].ps1'
    Write-Script (Join-Path $signing 'cargo.ps1') @'
$ErrorActionPreference = 'Stop'
$source = [IO.Path]::GetDirectoryName($env:PT_TEST_EXE)
$release = [IO.Directory]::CreateDirectory("$env:CARGO_TARGET_DIR\release").FullName
$voice = if ($env:PATCHTRAY_SIGNED_VOICE) { $env:PATCHTRAY_SIGNED_VOICE } else { "$source\PatchTray Voice.vst3" }
[IO.File]::Copy($voice, "$release\PatchTray Voice.vst3", $true)
$digest = (Get-FileHash -LiteralPath $voice -Algorithm SHA256).Hash.ToLowerInvariant()
$program = [IO.File]::ReadAllBytes($env:PT_TEST_EXE)
[IO.File]::WriteAllBytes("$release\PatchTray.exe", [byte[]]($program[0..0x7FF] + [Text.Encoding]::ASCII.GetBytes($digest)))
[IO.File]::AppendAllText("$env:PT_TEST_CAPTURE\steps.txt", "build|")
'@
    Write-Script $signer @'
param([string]$Path)
$name = [IO.Path]::GetFileName($Path)
[IO.File]::AppendAllText("$env:PT_TEST_CAPTURE\steps.txt", "$name|")
if ("fails at $name" -like $env:PT_TEST_SIGNER) { exit 7 }
if ("skips $name" -notlike $env:PT_TEST_SIGNER) { [IO.File]::AppendAllText($Path, 'SIGNED') }
'@
    $steps = Join-Path $capture 'steps.txt'
    $signed = @{ Sign = $signer; RuntimeDir = $crt; Notices = $notices; Makensis = $fakeNsis }

    Test 'signs the effect, the program built around it, the uninstaller and the setup' {
        Write-Script (Join-Path $signing 'cargo.cmd') "@echo off`n`"$((Get-Process -Id $PID).Path)`" -NoProfile -ExecutionPolicy Bypass -File `"%~dp0cargo.ps1`"`n"
        $env:PATH = $signing + ';' + $env:PATH
        $env:CARGO_TARGET_DIR = Join-Path $scratch 'signed build'
        $env:PT_TEST_EXE = Join-Path $target 'release\PatchTray.exe'
        $out = Join-Path $scratch 'signed'
        $result = Invoke-Package ($signed + @{ OutputDir = $out })
        Assert-Equal "$($result.Error)$($result.Warnings)" '' 'error and warnings'
        Assert-Equal ([IO.File]::ReadAllText($steps)) 'build|PatchTray Voice.vst3|build|PatchTray.exe|a b.tmp|PatchTray-Install.exe|' 'steps'
        Assert ([IO.File]::ReadAllText((Join-Path $capture 'payload.nsh')).Contains('!define SIGN_UNINSTALLER')) 'the uninstaller is not signed'

        $zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $out "$base-portable.zip"))
        try {
            foreach ($name in 'PatchTray.exe', 'PatchTray Voice.vst3') {
                [IO.Compression.ZipFileExtensions]::ExtractToFile($zip.GetEntry("PatchTray/$name"), (Join-Path $signing $name))
            }
        }
        finally { $zip.Dispose() }
        $program = [IO.File]::ReadAllText((Join-Path $signing 'PatchTray.exe'))
        $digest = (Get-FileHash -LiteralPath (Join-Path $signing 'PatchTray Voice.vst3')).Hash.ToLowerInvariant()
        Assert ($program.EndsWith("${digest}SIGNED")) 'the program is not signed or has the digest of another effect'
        Assert ([IO.File]::ReadAllText((Join-Path $signing 'PatchTray Voice.vst3')).EndsWith('SIGNED')) 'the effect is not signed'
        $setup = Join-Path $out "$base-setup.exe"
        Assert ([IO.File]::ReadAllText($setup).EndsWith('SIGNED')) 'the setup is not signed'
        # Made last, so the checksums are those of the signed files.
        Assert ([IO.File]::ReadAllText((Join-Path $out 'SHA256SUMS.txt')).Contains((Get-FileHash -LiteralPath $setup).Hash.ToLowerInvariant())) 'checksum of the setup'
        foreach ($name in 'PATCHTRAY_SIGNED_VOICE', 'PATCHTRAY_SIGN_HOST', 'PATCHTRAY_SIGN_SCRIPT') {
            Assert ($null -eq [Environment]::GetEnvironmentVariable($name)) "$name is still set"
        }
    }

    Test 'makes nothing if a file is not signed' {
        foreach ($name in 'PatchTray Voice.vst3', 'PatchTray.exe', 'PatchTray-Install.exe') {
            $env:PT_TEST_SIGNER = "fails at $name"
            Assert-Refused $signed 'Signing .* failed with exit code 7'
            $env:PT_TEST_SIGNER = "skips $name"
            Assert-Refused $signed 'did not change'
        }
        $env:PT_TEST_SIGNER = 'fails at a b.tmp'
        Assert-Refused $signed 'makensis failed with exit code 7'
        $env:PT_TEST_SIGNER = $null

        Assert-Refused ($signed + @{ SkipBuild = $true }) '-Sign needs a build'
        Assert-Refused @{ Sign = (Join-Path $signing 'none.ps1'); PortableOnly = $true } 'none\.ps1 does not exist'
        $old = Join-Path $tools 'old.cmd'
        Write-Script $old "@echo off`necho v3.07`n"
        $signed['Makensis'] = $old
        Assert-Refused $signed 'version 3\.08 or later is needed'
    }
    $env:PATH = $environment['PATH']
    $env:CARGO_TARGET_DIR = $environment['CARGO_TARGET_DIR']

    Test 'warns about what the packages lack' {
        $result = Invoke-Package @{ SkipBuild = $true; PortableOnly = $true; TargetDir = $target
            OutputDir = (Join-Path $scratch 'bare') }
        Assert-Equal $result.Error '' 'error'
        Assert ("$($result.Warnings)" -cmatch 'No -Notices file') 'no warning about notices'
        Assert ("$($result.Warnings)" -cmatch 'needs vcruntime140\.dll') 'no warning about the runtime'
    }

    $common = @{ SkipBuild = $true; PortableOnly = $true }
    Test 'refuses programs that must not ship' {
        $bad = New-Folder 'bad'
        $exe = Join-Path $bad 'release\PatchTray.exe'
        Assert-Refused ($common + @{ TargetDir = $bad }) 'PatchTray\.exe does not exist'
        New-Pe $exe -Machine 0x14C
        Assert-Refused ($common + @{ TargetDir = $bad }) 'not an x64 program'
        New-Pe $exe -Subsystem 3
        Assert-Refused ($common + @{ TargetDir = $bad }) 'console program'
        New-Pe $exe 'VCRUNTIME140_1D.dll'
        Assert-Refused ($common + @{ TargetDir = $bad }) 'debug Visual C\+\+ runtime'
        [IO.File]::WriteAllText($exe, 'not a program')
        Assert-Refused ($common + @{ TargetDir = $bad }) 'not a valid Windows program'
    }

    Test 'checks the bundled VST3 binary and its own runtime requirements' {
        $fx = New-Folder 'voice'
        $with = $common + @{ TargetDir = $fx; RuntimeDir = $crt }
        New-Pe (Join-Path $fx 'release\PatchTray.exe') $crtImports
        $module = Join-Path $fx 'release\PatchTray Voice.vst3'
        Assert-Refused $with 'Voice\.vst3 is missing'
        New-Pe $module
        Assert-Refused $with 'not a VST3 DLL'
        New-Pe $module -Dll -Machine 0x14C
        Assert-Refused $with 'not an x64 program'
        New-Pe $module 'MSVCP140D.dll' -Dll
        Assert-Refused $with 'debug Visual C\+\+ runtime'
        New-Pe $module 'vcomp140.dll' -Dll
        Assert-Refused $with 'does not have vcomp140\.dll'
    }

    Test 'refuses an effect from another build' {
        $pair = New-Folder 'pair'
        $exe = Join-Path $pair 'release\PatchTray.exe'
        $module = Join-Path $pair 'release\PatchTray Voice.vst3'
        $with = $common + @{ TargetDir = $pair; RuntimeDir = $crt }
        $mismatch = 'Voice\.vst3 does not match PatchTray\.exe'
        New-Pe $module -Dll
        $digest = (Get-FileHash -LiteralPath $module -Algorithm SHA256).Hash.ToLowerInvariant()

        New-Pe $exe
        Assert-Refused $with $mismatch
        foreach ($almost in $digest.ToUpperInvariant(), $digest.Substring(0, 63), $digest.Substring(1)) {
            New-Pe $exe
            Add-Text $exe $almost
            Assert-Refused $with $mismatch
        }

        New-Host $exe $module
        $out = New-Folder 'matched pair'
        Assert-Equal (Invoke-Package ($with + @{ OutputDir = $out })).Error '' 'error for the matching pair'
        $before = [IO.File]::ReadAllText((Join-Path $out 'SHA256SUMS.txt'))

        # One byte differs: still a valid x64 release DLL, and only the digest can tell.
        Add-Text $module 'x' 0x7FF
        [IO.File]::Delete((Join-Path $capture 'payload.nsh'))
        $result = Invoke-Package @{ SkipBuild = $true; TargetDir = $pair; RuntimeDir = $crt; OutputDir = $out; Makensis = $fakeNsis }
        Assert ($result.Error -cmatch $mismatch) "got '$($result.Error)'"
        Assert (-not [IO.File]::Exists((Join-Path $capture 'payload.nsh'))) 'the installer was compiled anyway'
        Assert-Equal ([IO.File]::ReadAllText((Join-Path $out 'SHA256SUMS.txt'))) $before 'previous checksums'
        Assert-Equal ([IO.Directory]::GetFileSystemEntries($out).Count) 2 'entries in the output folder'
    }

    Test 'finds the recorded digest wherever the program has it' {
        $pair = New-Folder 'anywhere'
        $module = Join-Path $pair 'release\PatchTray Voice.vst3'
        New-Pe $module -Dll
        # Across, up to and after the ends of the pieces the program is read in.
        foreach ($at in 0x7FC0, 0x7FC1, 0x7FE0, 0x7FFF, 0x8000, 0xFF81, 0xFFC0, 0xFFE0) {
            New-Host (Join-Path $pair 'release\PatchTray.exe') $module -At $at
            $result = Invoke-Package ($common + @{ TargetDir = $pair; RuntimeDir = $crt; OutputDir = (Join-Path $scratch 'found') })
            Assert-Equal $result.Error '' "error with the digest at $at"
        }
    }

    Test 'refuses an effect replaced while packaging' {
        $pair = New-Folder 'replaced'
        $module = Join-Path $pair 'release\PatchTray Voice.vst3'
        New-Pe $module -Dll
        New-Host (Join-Path $pair 'release\PatchTray.exe') $module
        # Stands in for a build that finishes after the checks, just before the files are copied.
        $swap = { Add-Text $module 'x' 0x7FF }
        $breakpoint = Set-PSBreakpoint -Script $package -Variable work -Mode Write -Action $swap
        try { Assert-Refused ($common + @{ TargetDir = $pair; RuntimeDir = $crt }) 'does not match' }
        finally { Remove-PSBreakpoint -Breakpoint $breakpoint }
        Assert ($breakpoint.HitCount -gt 0) 'the effect was never replaced'
    }

    Test 'refuses an incomplete runtime and bad notices' {
        $with = $common + @{ TargetDir = $target }
        $partial = New-Folder 'partial crt'
        Assert-Refused ($with + @{ RuntimeDir = $partial }) 'has no Visual C\+\+ runtime'
        New-Pe (Join-Path $partial 'vcruntime140.dll')
        Assert-Refused ($with + @{ RuntimeDir = $partial }) 'does not have msvcp140\.dll, vcruntime140_1\.dll'
        Assert-Refused ($with + @{ RuntimeDir = (Join-Path $scratch 'nowhere') }) 'does not exist'
        Assert-Refused ($with + @{ Notices = (Join-Path $scratch 'nowhere.txt') }) 'does not exist'
        $empty = Join-Path $partial 'empty.txt'
        [IO.File]::WriteAllText($empty, '')
        Assert-Refused ($with + @{ Notices = $empty }) 'is empty'
    }

    Test 'refuses a program of another version' {
        $csc = Join-Path $env:windir 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        if (-not [IO.File]::Exists($csc)) { Write-Host '      (skipped: no .NET Framework compiler)'; return }
        # The compiler gets plain paths; the odd folder is package.ps1's to handle.
        $source = Join-Path $root 'old.cs'
        [IO.File]::WriteAllText($source,
            '[assembly: System.Reflection.AssemblyInformationalVersion("0.0.1")] class P { static void Main() { } }')
        & $csc /nologo /target:winexe /platform:x64 "/out:$(Join-Path $root 'old.exe')" $source | Out-Host
        Assert ($LASTEXITCODE -eq 0) 'could not compile the stand-in'
        $old = New-Folder 'old\release'
        [IO.File]::Copy((Join-Path $root 'old.exe'), (Join-Path $old 'PatchTray.exe'))
        Assert-Refused ($common + @{ TargetDir = (Split-Path $old -Parent) }) 'is version 0\.0\.1, but Cargo\.toml says'
    }

    Test 'a failed compile leaves the previous packages alone' {
        $out = New-Folder 'kept'
        $kept = Join-Path $out "$base-portable.zip"
        [IO.File]::WriteAllText($kept, 'previous')
        $broken = Join-Path $tools 'broken.cmd'
        Write-Script $broken "@echo off`nif `"%~1`"==`"/VERSION`" (echo v3.10& exit /b 0)`nexit /b 1`n"
        $result = Invoke-Package @{ SkipBuild = $true; TargetDir = $target; RuntimeDir = $crt; OutputDir = $out; Makensis = $broken }
        Assert ($result.Error -cmatch 'makensis failed with exit code 1') "got '$($result.Error)'"
        Assert-Equal ([IO.File]::ReadAllText($kept)) 'previous' 'previous zip'
        Assert-Equal ([IO.Directory]::GetFileSystemEntries($out).Count) 1 'entries in the output folder'
        Assert-Refused @{ SkipBuild = $true; TargetDir = $target; Makensis = (Join-Path $tools 'none.exe') } 'makensis was not found'
    }

    if ($Makensis) {
        Test 'NSIS compiles the real installer' {
            # Not quiet: this shows the compiler's warnings.
            $files = @(& $package -SkipBuild -TargetDir $target -RuntimeDir $crt -Notices $notices -Makensis $Makensis `
                    -OutputDir (Join-Path $scratch 'nsis'))
            $setup = $files | Where-Object { $_.Name -ceq "$base-setup.exe" }
            Assert ($null -ne $setup -and $setup.Length -gt 50KB) 'no plausible installer'
            Assert-Equal ([Diagnostics.FileVersionInfo]::GetVersionInfo($setup.FullName).ProductVersion.Trim()) $version 'version'
        }

        Test 'NSIS has the uninstaller signed' {
            $env:PATH = $signing + ';' + $env:PATH
            $env:CARGO_TARGET_DIR = Join-Path $scratch 'nsis build'
            [IO.File]::Delete($steps)
            $signed['Makensis'] = $Makensis
            Assert-Equal (Invoke-Package ($signed + @{ OutputDir = (Join-Path $scratch 'nsis signed') })).Error '' 'error'
            $names = [IO.File]::ReadAllText($steps).Split('|')
            Assert-Equal $names.Count 7 'signed files and builds'
            Assert-Equal @($names[0..3] + $names[5]) @('build', 'PatchTray Voice.vst3', 'build', 'PatchTray.exe', 'PatchTray-Install.exe') 'steps'
            Assert ($names[4] -clike '*.tmp') "NSIS had $($names[4]) signed"
            $env:PT_TEST_SIGNER = 'fails at *.tmp'
            Assert-Refused $signed 'makensis failed with exit code'
        }
    }
    else {
        Write-Host 'skip  NSIS compiles the real installer (pass -Makensis)'
    }
}
finally {
    [Threading.Thread]::CurrentThread.CurrentCulture = $culture
    foreach ($name in $environment.Keys) { [Environment]::SetEnvironmentVariable($name, $environment[$name]) }
    # Only ever the folder made above.
    Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
}

if ($failures -gt 0) {
    Write-Host "$failures failed" -ForegroundColor Red
    exit 1
}
Write-Host 'All passed'
exit 0
