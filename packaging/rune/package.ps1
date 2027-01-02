#requires -Version 5.1
<#
.SYNOPSIS
    Packages PatchTray as a portable zip and a per-user installer.

.DESCRIPTION
    Builds PatchTray.exe and PatchTray Voice.vst3 (unless -SkipBuild), checks that
    they are shippable x64 release files from the same build, and writes to the
    output folder:

      PatchTray-<version>-windows-x64-portable.zip
      PatchTray-<version>-windows-x64-setup.exe     (unless -PortableOnly)
      SHA256SUMS.txt                                (the files made by this run)

    The version comes from Cargo.toml. Nothing is installed or published, and
    nothing is signed without -Sign. Everything is assembled in a temporary folder
    inside the output folder, and existing packages are replaced only after every
    step succeeded.

    Works in Windows PowerShell 5.1 and PowerShell 7.

.PARAMETER SkipBuild
    Package the executable and effect already in the target folder.

.PARAMETER TargetDir
    Cargo target folder: the one that contains release\PatchTray.exe. Defaults to
    CARGO_TARGET_DIR, then to target in the repository.

.PARAMETER RuntimeDir
    Folder with the x64 Visual C++ runtime DLLs to ship next to PatchTray.exe,
    such as ...\VC\Redist\MSVC\<version>\x64\Microsoft.VC143.CRT.

.PARAMETER Makensis
    makensis.exe from NSIS 3. Defaults to PATH, then to NSIS in Program Files.

.PARAMETER OutputDir
    Where the packages go. Defaults to dist\rune in the repository.

.PARAMETER Notices
    Text file with the third-party notices, as notices\generate-notices.ps1 writes it.
    The packages have it as THIRD_PARTY_NOTICES.txt.

.PARAMETER Sign
    PowerShell script that signs the file it gets as its only argument, such as
    sign.ps1. It gets PatchTray Voice.vst3, PatchTray.exe, the uninstaller and the
    setup, in this order. PatchTray.exe records the digest of the signed effect, so
    it is built twice, and -SkipBuild is refused. Needs NSIS 3.08 or later.

.PARAMETER PortableOnly
    Make only the portable zip. NSIS is not needed.

.EXAMPLE
    .\packaging\rune\package.ps1 -SkipBuild -PortableOnly

.EXAMPLE
    .\packaging\rune\package.ps1 -RuntimeDir D:\crt\x64 -Notices D:\notices.txt -Makensis D:\nsis\makensis.exe
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$TargetDir,
    [string]$RuntimeDir,
    [string]$Makensis,
    [string]$OutputDir,
    [string]$Notices,
    [string]$Sign,
    [switch]$PortableOnly
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Exit codes are checked here; do not let a user preference turn them into other errors.
$PSNativeCommandUseErrorActionPreference = $false

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$exeName = 'PatchTray.exe'
$voiceName = 'PatchTray Voice.vst3'

# The redistributable release runtime. Matched against lower-case names.
$runtimePattern = '^(vcruntime140|msvcp140|concrt140|vccorlib140|vcomp140)(_[a-z0-9_]+)?\.dll$'
$debugRuntimePattern = '^(ucrtbased|(vcruntime140|msvcp140|concrt140|vccorlib140|vcomp140)(_[0-9a-z_]+)?d)\.dll$'

function Resolve-FullPath([string]$Path) {
    # Relative to the caller's location, with wildcard characters taken literally.
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Get-PackageVersion([string]$Manifest) {
    $section = ''
    foreach ($line in [IO.File]::ReadAllLines($Manifest)) {
        if ($line -cmatch '^\s*\[+([^\[\]]+)\]') {
            $section = $Matches[1].Trim()
        }
        elseif ($section -ceq 'package' -and $line -cmatch '^\s*version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "No package version found in $Manifest."
}

# Installer version resources need four numbers of at most 16 bits.
function Get-NumericVersion([string]$Version) {
    if ($Version -cnotmatch '^([0-9]{1,5})\.([0-9]{1,5})\.([0-9]{1,5})([-+][0-9A-Za-z.+-]+)?$') {
        throw "Cargo.toml has the version '$Version', which is not major.minor.patch with an optional suffix."
    }
    $parts = @($Matches[1], $Matches[2], $Matches[3])
    foreach ($part in $parts) {
        if ([int]$part -gt 65535) { throw "Version '$Version' does not fit a Windows version resource." }
    }
    return ($parts -join '.') + '.0'
}

function Find-Makensis([string]$Requested) {
    if ($Requested) {
        $path = Resolve-FullPath $Requested
        if (-not [IO.File]::Exists($path)) { throw "makensis was not found at $path." }
        return $path
    }
    $command = Get-Command makensis -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($command) { return $command.Source }
    foreach ($root in ${env:ProgramFiles(x86)}, $env:ProgramFiles) {
        if ($root) {
            $path = Join-Path $root 'NSIS\makensis.exe'
            if ([IO.File]::Exists($path)) { return $path }
        }
    }
    throw 'NSIS was not found. Pass -Makensis <path to makensis.exe>, or -PortableOnly to make just the zip.'
}

function Invoke-Build {
    Push-Location -LiteralPath $repo
    try {
        & cargo build --release --locked --target-dir $target | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE." }
    }
    finally {
        Pop-Location
    }
}

# Signs a file in place. The script gets a process of its own, as it does from makensis.
function Invoke-Signing([string]$Path) {
    Write-Host "Signing   $([IO.Path]::GetFileName($Path))"
    $before = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash
    & $powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $signer $Path | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "Signing $Path failed with exit code $LASTEXITCODE." }
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ceq $before) { throw "$signer did not change $Path." }
}

# The few PE header fields that tell a shippable build from a wrong one.
function Read-PeInfo([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    try {
        $pe = [BitConverter]::ToInt32($bytes, 0x3C)
        $valid = $bytes[0] -eq 0x4D -and $bytes[1] -eq 0x5A -and
            [BitConverter]::ToUInt32($bytes, $pe) -eq 0x4550
        if ($valid) {
            $optional = $pe + 24
            $x64 = [BitConverter]::ToUInt16($bytes, $pe + 4) -eq 0x8664 -and
                [BitConverter]::ToUInt16($bytes, $optional) -eq 0x20B
        }
        if ($valid -and $x64) {
            $sections = @(
                $first = $optional + [BitConverter]::ToUInt16($bytes, $pe + 20)
                $count = [BitConverter]::ToUInt16($bytes, $pe + 6)
                for ($at = $first; $at -lt $first + 40 * $count; $at += 40) {
                    $virtualSize = [int64][BitConverter]::ToUInt32($bytes, $at + 8)
                    $rawSize = [int64][BitConverter]::ToUInt32($bytes, $at + 16)
                    [pscustomobject]@{
                        Start = [int64][BitConverter]::ToUInt32($bytes, $at + 12)
                        Size = [Math]::Max($virtualSize, $rawSize)
                        Raw = [int64][BitConverter]::ToUInt32($bytes, $at + 20)
                    }
                }
            )
            $offsetOf = {
                param([int64]$Rva)
                foreach ($section in $sections) {
                    if ($Rva -ge $section.Start -and $Rva -lt $section.Start + $section.Size) {
                        return [int]($Rva - $section.Start + $section.Raw)
                    }
                }
                throw 'address outside every section'
            }
            $imports = @(
                $directories = [BitConverter]::ToUInt32($bytes, $optional + 108)
                $table = if ($directories -gt 1) { [BitConverter]::ToUInt32($bytes, $optional + 120) } else { 0 }
                if ($table -ne 0) {
                    $descriptor = & $offsetOf $table
                    while (($name = [BitConverter]::ToUInt32($bytes, $descriptor + 12)) -ne 0) {
                        $start = & $offsetOf $name
                        $end = [Array]::IndexOf($bytes, [byte]0, $start)
                        [Text.Encoding]::ASCII.GetString($bytes, $start, $end - $start).ToLowerInvariant()
                        $descriptor += 20
                    }
                }
            )
            $info = [pscustomobject]@{
                IsDll = ([BitConverter]::ToUInt16($bytes, $pe + 22) -band 0x2000) -ne 0
                # 2 is a GUI program, 3 a console program.
                Subsystem = [BitConverter]::ToUInt16($bytes, $optional + 68)
                Linker = New-Object Version ([int]$bytes[$optional + 2]), ([int]$bytes[$optional + 3])
                Imports = $imports
            }
        }
    }
    catch {
        throw "$Path is not a valid Windows program: $($_.Exception.Message)"
    }
    if (-not $valid) { throw "$Path is not a valid Windows program." }
    if (-not $x64) { throw "$Path is not an x64 program." }
    return $info
}

function Assert-ShippableExe([string]$Path, $Info, [string]$Version) {
    if ($Info.IsDll) { throw "$Path is a DLL. Expected the PatchTray application." }
    if (@($Info.Imports | Where-Object { $_ -cmatch $debugRuntimePattern }).Count -gt 0) {
        throw "$Path uses the debug Visual C++ runtime, which may not be shipped. Build with --release."
    }
    if ($Info.Subsystem -ne 2) {
        throw "$Path is a console program. Debug builds and the inspection feature do that; build with --release and default features."
    }
    $built = [Diagnostics.FileVersionInfo]::GetVersionInfo($Path).ProductVersion
    if ([string]::IsNullOrWhiteSpace($built)) {
        Write-Warning "$exeName has no version resource, so it cannot be checked against Cargo.toml ($Version)."
    }
    elseif ($built.Trim() -cne $Version) {
        throw "$Path is version $($built.Trim()), but Cargo.toml says $Version. Build again."
    }
}

# The build records the effect's SHA-256 in the program as lower-case ASCII (src-rune/build.rs),
# and the program hides an effect that differs. Both files are only read, a piece at a time.
function Assert-MatchingVoice([string]$Exe, [string]$Voice) {
    $digest = (Get-FileHash -LiteralPath $Voice -Algorithm SHA256).Hash.ToLowerInvariant()
    $buffer = New-Object byte[] 32768
    $kept = 0
    $stream = [IO.File]::OpenRead($Exe)
    try {
        while (($read = $stream.Read($buffer, $kept, $buffer.Length - $kept)) -gt 0) {
            $length = $kept + $read
            if ([Text.Encoding]::ASCII.GetString($buffer, 0, $length).Contains($digest)) { return }
            # Keep enough of the end to find a digest that continues in the next piece.
            $kept = [Math]::Min($digest.Length - 1, $length)
            [Array]::Copy($buffer, $length - $kept, $buffer, 0, $kept)
        }
    }
    finally {
        $stream.Dispose()
    }
    throw "$voiceName does not match $exeName; they come from different builds. Build again and keep the two files together."
}

# Checks that the runtime folder has everything the program needs, and returns its files.
function Get-RuntimeFiles([string]$Folder, $ExeInfo) {
    $needed = @($ExeInfo.Imports | Where-Object { $_ -cmatch $runtimePattern })
    if (-not $Folder) {
        if ($needed.Count -gt 0) {
            Write-Warning ("$exeName needs $($needed -join ', '). Without -RuntimeDir it starts only where " +
                'the Visual C++ 2015-2022 x64 redistributable is installed.')
        }
        return
    }
    $path = Resolve-FullPath $Folder
    if (-not [IO.Directory]::Exists($path)) { throw "The runtime folder $path does not exist." }

    # Ship the whole set, not only what PatchTray needs: plug-ins share these DLLs, and
    # a mix with the ones in System32 is unsupported.
    $files = @([IO.Directory]::GetFiles($path) |
        Where-Object { [IO.Path]::GetFileName($_).ToLowerInvariant() -cmatch $runtimePattern } |
        Where-Object { [IO.Path]::GetFileName($_).ToLowerInvariant() -cnotmatch $debugRuntimePattern } |
        Sort-Object)
    if ($files.Count -eq 0) { throw "$path has no Visual C++ runtime DLLs such as vcruntime140.dll." }

    $names = @($files | ForEach-Object { [IO.Path]::GetFileName($_).ToLowerInvariant() })
    foreach ($file in $files) {
        $needed += @((Read-PeInfo $file).Imports | Where-Object { $_ -cmatch $runtimePattern })
    }
    $missing = @($needed | Sort-Object -Unique | Where-Object { $names -cnotcontains $_ })
    if ($missing.Count -gt 0) { throw "$path does not have $($missing -join ', '), which PatchTray needs." }

    foreach ($file in $files) {
        $version = [Diagnostics.FileVersionInfo]::GetVersionInfo($file)
        $actual = New-Object Version $version.FileMajorPart, $version.FileMinorPart
        if ($ExeInfo.Linker.Major -eq 14 -and $actual.Major -eq 14 -and $actual -lt $ExeInfo.Linker) {
            Write-Warning ("$([IO.Path]::GetFileName($file)) is version $actual, older than the $($ExeInfo.Linker) " +
                'tools that linked PatchTray. The runtime must be at least as new.')
        }
    }
    return $files
}

function New-PortableZip([string]$Payload, [string]$Destination) {
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::Open($Destination, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($file in [IO.Directory]::GetFiles($Payload) | Sort-Object) {
            [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $file,
                'PatchTray/' + [IO.Path]::GetFileName($file), [IO.Compression.CompressionLevel]::Optimal)
        }
    }
    finally {
        $zip.Dispose()
    }
}

# Compiles in $Work with relative paths only, so no path ever needs NSIS escaping.
function New-Installer([string]$Compiler, [string]$Work, [string]$Version, [string]$NumericVersion) {
    $payload = [IO.Directory]::GetFiles((Join-Path $Work 'payload'))
    # The program goes last when installing and first when removing, so an interrupted
    # run never leaves one that looks complete.
    $names = @($payload | ForEach-Object { [IO.Path]::GetFileName($_) } | Sort-Object { $_ -ceq $exeName }, { $_ })
    $bytes = ($payload | ForEach-Object { (New-Object IO.FileInfo $_).Length } | Measure-Object -Sum).Sum

    $lines = @(
        '; Generated by package.ps1.'
        "!define APP_VERSION `"$Version`""
        "!define APP_VERSION_NUMERIC `"$NumericVersion`""
        "!define APP_SIZE_KB $([int64][Math]::Ceiling($bytes / 1024))"
        if ($signer) { '!define SIGN_UNINSTALLER' }
        '!macro INSTALL_PAYLOAD'
        foreach ($name in $names) { "  File `"payload\$name`"" }
        '!macroend'
        '!macro REMOVE_PAYLOAD'
        for ($i = $names.Count - 1; $i -ge 0; $i--) { "  Delete `"`$INSTDIR\$($names[$i])`"" }
        '!macroend'
    )
    [IO.File]::WriteAllLines((Join-Path $Work 'payload.nsh'), [string[]]$lines, (New-Object Text.UTF8Encoding $true))
    [IO.File]::Copy((Join-Path $PSScriptRoot 'installer.nsi'), (Join-Path $Work 'installer.nsi'))
    [IO.File]::Copy((Join-Path $repo 'assets\app-icon.ico'), (Join-Path $Work 'icon.ico'))
    if ($signer) {
        # Only makensis has the uninstaller as a file. It hands it to this one.
        [IO.File]::WriteAllText((Join-Path $Work 'sign.cmd'), "@echo off`r`n" +
            '"%PATCHTRAY_SIGN_HOST%" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "%PATCHTRAY_SIGN_SCRIPT%" "%~1"' + "`r`n")
        $env:PATCHTRAY_SIGN_HOST = $powershell
        $env:PATCHTRAY_SIGN_SCRIPT = $signer
    }

    Push-Location -LiteralPath $Work
    try {
        # Host output only: a function returns whatever its commands print.
        & $Compiler /V2 /INPUTCHARSET UTF8 installer.nsi | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE." }
    }
    finally {
        Pop-Location
        $env:PATCHTRAY_SIGN_HOST = $null
        $env:PATCHTRAY_SIGN_SCRIPT = $null
    }
    if (-not [IO.File]::Exists((Join-Path $Work 'PatchTray-Install.exe'))) { throw 'makensis reported success but wrote no installer.' }
}

# --- Check every input first: a build takes minutes ---------------------------

$version = Get-PackageVersion (Join-Path $repo 'Cargo.toml')
$numericVersion = Get-NumericVersion $version

$target = if ($TargetDir) { Resolve-FullPath $TargetDir }
elseif ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath([IO.Path]::Combine($repo, $env:CARGO_TARGET_DIR)) }
else { Join-Path $repo 'target' }
$output = if ($OutputDir) { Resolve-FullPath $OutputDir } else { Join-Path $repo 'dist\rune' }

$documents = [ordered]@{}
$documents['START_HERE.txt'] = Join-Path $PSScriptRoot 'START_HERE.txt'
$documents['LICENSE'] = Join-Path $repo 'LICENSE'
if ($Notices) { $documents['THIRD_PARTY_NOTICES.txt'] = Resolve-FullPath $Notices }
else { Write-Warning 'No -Notices file: the packages will lack the third-party notices, so do not give them to anyone.' }
foreach ($path in $documents.Values) {
    if (-not [IO.File]::Exists($path)) { throw "$path does not exist." }
    if ((New-Object IO.FileInfo $path).Length -eq 0) { throw "$path is empty." }
}

$signer = $null
$powershell = (Get-Process -Id $PID).Path
if ($Sign) {
    if ($SkipBuild) { throw '-Sign needs a build: PatchTray.exe records the digest of the signed effect. Leave out -SkipBuild.' }
    $signer = Resolve-FullPath $Sign
    if (-not [IO.File]::Exists($signer)) { throw "The signing script $signer does not exist." }
}

$compiler = $null
if (-not $PortableOnly) {
    $compiler = Find-Makensis $Makensis
    # Read to the end: cutting the pipeline short would lose the exit code.
    $compilerVersion = "$(& $compiler /VERSION)".Trim()
    if ($LASTEXITCODE -ne 0) { throw "$compiler /VERSION failed with exit code $LASTEXITCODE." }
    $needed = if ($signer) { '3.08' } else { '3.0' }
    if ($compilerVersion -cmatch '^v([0-9]+\.[0-9]+)' -and [version]$Matches[1] -lt [version]$needed) {
        throw "$compiler is NSIS $compilerVersion; version $needed or later is needed."
    }
    Write-Host "NSIS      $compilerVersion ($compiler)"
}

# --- Build --------------------------------------------------------------------

$exe = Join-Path $target "release\$exeName"
$voice = Join-Path $target "release\$voiceName"
if (-not $SkipBuild) {
    Write-Host "Building  PatchTray $version"
    Invoke-Build
    if ($signer) {
        # Signing changes the effect, so the program is built again around the signed one.
        # src-rune/build.rs takes it from here instead of from CMake.
        $signed = Join-Path ([IO.Path]::GetTempPath()) ('patchtray-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
        [void][IO.Directory]::CreateDirectory($signed)
        try {
            $env:PATCHTRAY_SIGNED_VOICE = Join-Path $signed $voiceName
            [IO.File]::Copy($voice, $env:PATCHTRAY_SIGNED_VOICE)
            Invoke-Signing $env:PATCHTRAY_SIGNED_VOICE
            Invoke-Build
        }
        finally {
            $env:PATCHTRAY_SIGNED_VOICE = $null
            Remove-Item -LiteralPath $signed -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}

if (-not [IO.File]::Exists($exe)) {
    throw "$exe does not exist. -TargetDir is the folder that contains release\$exeName."
}
$exeInfo = Read-PeInfo $exe
Assert-ShippableExe $exe $exeInfo $version
if (-not [IO.File]::Exists($voice)) { throw "$voice is missing. Build PatchTray again with its bundled effect." }
$voiceInfo = Read-PeInfo $voice
if (-not $voiceInfo.IsDll) { throw "$voice is not a VST3 DLL." }
if (@($voiceInfo.Imports | Where-Object { $_ -cmatch $debugRuntimePattern }).Count) {
    throw "$voice uses the debug Visual C++ runtime, which may not be shipped."
}
$exeInfo.Imports = @($exeInfo.Imports + $voiceInfo.Imports | Select-Object -Unique)
if ($voiceInfo.Linker -gt $exeInfo.Linker) { $exeInfo.Linker = $voiceInfo.Linker }
$runtime = @(Get-RuntimeFiles $RuntimeDir $exeInfo)
Write-Host "Packaging $exe"

# --- Assemble, then replace the previous packages in one go -------------------

$base = "PatchTray-$version-windows-x64"
$work = Join-Path $output ('.staging-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$payload = Join-Path $work 'payload'
[void][IO.Directory]::CreateDirectory($payload)
try {
    $sources = [ordered]@{ $exeName = $exe; $voiceName = $voice }
    foreach ($file in $runtime) { $sources[[IO.Path]::GetFileName($file).ToLowerInvariant()] = $file }
    foreach ($name in $documents.Keys) { $sources[$name] = $documents[$name] }
    foreach ($name in $sources.Keys) {
        $copy = Join-Path $payload $name
        [IO.File]::Copy($sources[$name], $copy)
        [IO.File]::SetAttributes($copy, [IO.FileAttributes]::Normal)
        Write-Host "  + $name"
    }
    # The copies, not the originals: a build that runs meanwhile could replace one of the pair.
    Assert-MatchingVoice (Join-Path $payload $exeName) (Join-Path $payload $voiceName)
    # The effect is signed already, and Microsoft has signed its runtime.
    if ($signer) { Invoke-Signing (Join-Path $payload $exeName) }

    $packages = [ordered]@{ "$base-portable.zip" = 'portable.zip' }
    New-PortableZip $payload (Join-Path $work 'portable.zip')
    if (-not $PortableOnly) {
        New-Installer $compiler $work $version $numericVersion
        if ($signer) { Invoke-Signing (Join-Path $work 'PatchTray-Install.exe') }
        $packages["$base-setup.exe"] = 'PatchTray-Install.exe'
    }

    $sums = @(foreach ($name in $packages.Keys) {
        $hash = Get-FileHash -LiteralPath (Join-Path $work $packages[$name]) -Algorithm SHA256
        '{0}  {1}' -f $hash.Hash.ToLowerInvariant(), $name
    })
    [IO.File]::WriteAllText((Join-Path $work 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")
    $packages['SHA256SUMS.txt'] = 'SHA256SUMS.txt'

    foreach ($name in $packages.Keys) {
        $final = Join-Path $output $name
        [IO.File]::Delete($final)
        [IO.File]::Move((Join-Path $work $packages[$name]), $final)
    }
}
finally {
    # Only ever the folder created above.
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    if ([IO.Directory]::Exists($work)) { Write-Warning "Could not remove the temporary folder $work." }
}

Write-Host "Wrote to  $output"
$sums | ForEach-Object { Write-Host "  $_" }
$packages.Keys | ForEach-Object { New-Object IO.FileInfo (Join-Path $output $_) }
