#requires -Version 5.1
<#
.SYNOPSIS
    Writes the third-party notices for the native (Rune) Windows x64 build of PatchTray.

.DESCRIPTION
    Lists what PatchTray.exe is made of and copies the license texts that came with it:

      - the Rust crates cargo resolves for x86_64-pc-windows-msvc with default features
      - Rune, plus the fonts, images, data and adapted code inside it
      - JUCE and the libraries inside JUCE that are compiled in (ASIO, VST3, FLAC, ...)
      - the Rust standard library

    It also names what is inside PatchTray Voice.vst3, the effect built with PatchTray.

    Everything is read from this PC: the cargo cache, the Rust toolchain, a JUCE checkout
    and the license files in the upstream folder next to this script, whose hashes are
    checked. Nothing is built or downloaded. A license is never guessed: names come
    from the package manifests or from JUCE's own list, and texts are copied.

    Anything that needs a person to look at it is printed as a warning and returned in
    the Review property. It does not stop the script.

    Works in Windows PowerShell 5.1 and PowerShell 7.

.PARAMETER OutputPath
    The text file to write, in UTF-8.

.PARAMETER JuceDir
    JUCE checkout that is built into PatchTray. Defaults to PATCHTRAY_JUCE_DIR.

.PARAMETER NativeBuildDir
    CMake build folder of the audio engine, the one with .ninja_deps. It shows which
    JUCE libraries were really compiled. Defaults to the newest complete one in the
    cargo target folder; without one, a list checked against JUCE 8.0.14 is used.

.PARAMETER Force
    Replace OutputPath if it exists.

.EXAMPLE
    .\packaging\rune\notices\generate-notices.ps1 -OutputPath D:\out\PatchTray-Notices.txt -JuceDir D:\juce
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$OutputPath,
    [string]$JuceDir = $env:PATCHTRAY_JUCE_DIR,
    [string]$NativeBuildDir,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
# Exit codes are checked here; do not let a user preference turn them into other errors.
$PSNativeCommandUseErrorActionPreference = $false

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..\..'))
$manifest = Join-Path $repo 'Cargo.toml'
$target = 'x86_64-pc-windows-msvc'

# --- Facts checked by hand. Recheck them when the version next to them changes. ---

# Rune: which bundled files reach a Windows build, and what its code and tables come from.
$checkedRuneRevision = '29a30bbc0d92a74d8f47f4c1c8ae38da925c35fe'
# JUCE: its bundled libraries that PatchTray's CMake configuration compiles, used when
# there is no build log to read, and the version of HarfBuzz in upstream\sources.json.
$checkedJuceVersion = '8.0.14'
$checkedJuceLibraries = 'FLAC', 'Ogg Vorbis', 'jpeglib', 'pslextensions', 'VST3', 'pnglib', 'zlib',
    'HarfBuzz', 'SheenBidi', 'ASIO'
# License files next to the one that JUCE's list points to.
$moreJuceFiles = @{
    'Ogg Vorbis' = 'modules/juce_audio_formats/codecs/oggvorbis/libvorbis-1.3.7/COPYING'
    'pslextensions' = 'modules/juce_audio_processors_headless/format_types/pslextensions/ipslviewembedding.h'
    'VST3' = 'modules/juce_audio_processors_headless/format_types/VST3_SDK/public.sdk/source/vst/moduleinfo/json.h'
    'zlib' = 'modules/juce_core/zip/zlib/LICENSE'
}

# PatchTray Voice: where the VST3 SDK is inside JUCE, and the parts of it that the effect
# uses when there is no build log to read.
$sdkFolder = 'juce_audio_processors_headless/format_types/VST3_SDK'
$checkedVoiceParts = 'base', 'pluginterfaces', 'public.sdk'

# --- Helpers ------------------------------------------------------------------

$review = New-Object Collections.Generic.List[string]
$texts = New-Object Collections.Generic.List[object]
$textIds = New-Object 'Collections.Generic.Dictionary[string,int]' ([StringComparer]::Ordinal)
$out = New-Object Collections.Generic.List[string]

function Resolve-FullPath([string]$Path) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Read-TextFile([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    try {
        $text = (New-Object Text.UTF8Encoding $false, $true).GetString($bytes)
    }
    catch [Text.DecoderFallbackException] {
        $review.Add("$Path is not UTF-8. It was read as Latin-1; check its accented letters in the output.")
        $text = [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    }
    return $text.TrimStart([char]0xFEFF)
}

# Stores a license text once and returns its reference, such as [12]. Texts that differ
# only in line breaks and spacing count as the same.
function Add-Text([string]$Text, [string]$Title) {
    $lines = $Text -replace "\r\n?|\f", "`n" -split "`n" | ForEach-Object { $_.TrimEnd() }
    $clean = ($lines -join "`n").Trim("`n")
    if (-not $clean.Trim()) { throw "The license text '$Title' is empty." }
    $key = [regex]::Replace($clean, '\s+', ' ').Trim()
    if (-not $textIds.ContainsKey($key)) {
        $textIds[$key] = $texts.Count + 1
        $texts.Add([pscustomobject]@{ Title = $Title; Text = $clean })
    }
    return "[$($textIds[$key])]"
}

function Add-TextFile([string]$Path, [string]$Owner) {
    Add-Text (Read-TextFile $Path) "$([IO.Path]::GetFileName($Path)) from $Owner"
}

# The projects in upstream\sources.json, by id. Every file must still be the original.
function Read-UpstreamProjects {
    $folder = Join-Path $PSScriptRoot 'upstream'
    $projects = @{}
    foreach ($project in (Read-TextFile (Join-Path $folder 'sources.json') | ConvertFrom-Json).projects) {
        foreach ($file in $project.files) {
            $path = Join-Path $folder "$($project.id)/$($file.path)"
            if (-not [IO.File]::Exists($path)) { throw "$path is missing. It comes from $($file.url)." }
            if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $file.sha256) {
                throw "$path is not the file from $($file.url): its SHA-256 differs from upstream\sources.json."
            }
        }
        $projects[$project.id] = $project
    }
    return $projects
}

# Adds license files of an upstream project and returns their references.
function Add-UpstreamFiles([string]$Id, [string[]]$Files) {
    $project = $upstream[$Id]
    foreach ($file in $Files) {
        $path = Join-Path $PSScriptRoot "upstream/$Id/$file"
        if (@($project.files | ForEach-Object { $_.path }) -cnotcontains $file) { throw "$file of $Id is not in upstream\sources.json." }
        Add-TextFile $path "$($project.name) $($project.version)"
    }
}

function Write-Upstream([string]$Name, [string]$License, [string]$Id, [string[]]$Files, [string[]]$MoreTexts) {
    $project = $upstream[$Id]
    Write-Entry $Name ([ordered]@{
        License = $License
        Source = if ($project.commit) { "$($project.repository) at $($project.commit)" } else { $project.repository }
        Texts = Join-References (@($MoreTexts | Where-Object { $_ }) + @(Add-UpstreamFiles $Id $Files)) })
}

function Write-Heading([string]$Title) {
    foreach ($line in '', ('=' * 80), $Title, ('=' * 80), '') { $out.Add($line) }
}

function Write-Entry([string]$Name, $Fields) {
    $out.Add($Name)
    foreach ($key in $Fields.Keys) {
        if ($Fields[$key]) { $out.Add(('  {0,-10} {1}' -f "${key}:", $Fields[$key])) }
    }
    $out.Add('')
}

# Unique, in the same order in every PowerShell version and language.
function Sort-Text($Items) {
    $set = New-Object 'Collections.Generic.SortedSet[string]' ([StringComparer]::Ordinal)
    foreach ($item in $Items) { [void]$set.Add($item) }
    return $set
}

function Join-References($Ids) {
    @($Ids | Select-Object -Unique) -join ' '
}

function Invoke-Tool([string]$Name, [string[]]$Arguments) {
    $previous = $null
    try {
        # cargo prints UTF-8. Without a console this setting fails and is not needed.
        $previous = [Console]::OutputEncoding
        [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false
    }
    catch { $previous = $null }
    try {
        $lines = @(& $Name @Arguments)
        if ($LASTEXITCODE -ne 0) { throw "$Name $($Arguments -join ' ') failed with exit code $LASTEXITCODE." }
    }
    finally {
        if ($previous) { [Console]::OutputEncoding = $previous }
    }
    return $lines
}

# --- Cargo --------------------------------------------------------------------

# 'name version' for every package reached through the given kinds of dependencies.
# cargo tree applies the same feature resolution as cargo build; metadata does not.
function Get-TreePackages([string]$Edges) {
    $lines = Invoke-Tool cargo @('tree', '--offline', '--locked', '--manifest-path', $manifest,
        '--target', $target, '--edges', $Edges, '--prefix', 'none', '--format', '{p}')
    Sort-Text ($lines | ForEach-Object { if ($_ -cmatch '^(\S+) v(\S+)') { "$($Matches[1]) $($Matches[2])" } })
}

function Test-LicenseFileName([string]$Name) {
    $Name -match '^((un)?licen[sc]e|copying|copyright|notice|patents|third[-_ ]?party)|licen[sc]e(\.(txt|md))?$' -and
        $Name -notmatch '\.(rs|c|cc|cpp|h|hpp|js|ts|py|json|toml|ya?ml|sh|ps1|html?)$'
}

# License files anywhere in a package, except in folders that are not compiled into it.
function Get-LicenseFiles([string]$Folder) {
    foreach ($file in [IO.Directory]::EnumerateFiles($Folder, '*', [IO.SearchOption]::AllDirectories)) {
        if ((Test-LicenseFileName ([IO.Path]::GetFileName($file))) -and
            $file.Substring($Folder.Length) -notmatch '\\(\.git|target|tests?|benches|examples|fuzz)\\') { $file }
    }
}

# The top folder of cargo's checkout of a git dependency, or $null.
function Get-CheckoutRoot([string]$Folder) {
    while ($Folder) {
        if ([IO.File]::Exists((Join-Path $Folder '.cargo-ok'))) { return $Folder }
        $Folder = [IO.Path]::GetDirectoryName($Folder)
    }
}

# Words that must be in a license text, to notice when a declared license has no text.
$licenseMarks = @{
    'MIT' = 'Permission is hereby granted, free of charge'
    'Apache-2.0' = 'Apache License'
    'BSD-2-Clause' = 'Redistribution and use in source and binary forms'
    'BSD-3-Clause' = 'Neither the name'
    'BSL-1.0' = 'Boost Software License'
    'ISC' = 'Permission to use, copy, modify, and(/or)? distribute this software'
    'OFL-1.1' = 'SIL OPEN FONT LICENSE'
    'Unicode-3.0' = 'UNICODE LICENSE V3'
    'Unlicense' = 'released into the public domain'
    'Zlib' = 'provided .as-is., without any express or implied'
}

# Compares a license expression with the texts found. Returns the parts without a text.
function Get-UncoveredLicenses([string]$Expression, [string]$AllText) {
    foreach ($part in $Expression -split '\s+AND\s+') {
        $covered = $false
        foreach ($id in $part.Trim('( )'.ToCharArray()) -split '\s+OR\s+|/') {
            if ($licenseMarks.ContainsKey($id) -and $AllText -match $licenseMarks[$id]) { $covered = $true }
        }
        if (-not $covered) { $part }
    }
}

# Reads one cargo package into what the notices need. Adds its license texts.
function Read-Package($Package) {
    $label = "$($Package.name) $($Package.version)"
    $folder = [IO.Path]::GetDirectoryName($Package.manifest_path)
    $files = @(Get-LicenseFiles $folder)
    $isRune = "$($Package.source)" -clike 'git+https://github.com/anomalyco/rune[?#]*'
    if ($isRune) {
        # Compiled into web builds only.
        $files = @($files | Where-Object { [IO.Path]::GetFileName($_) -cne 'IBMPlexMono-LICENSE.txt' })
    }
    $checkout = Get-CheckoutRoot $folder
    if ($checkout -and $checkout -ne $folder) {
        # Crates of a repository usually rely on the license file at its top.
        $files += @([IO.Directory]::GetFiles($checkout) |
            Where-Object { [IO.Path]::GetFileName($_) -match '^(un)?licen[sc]e' })
    }
    if ($Package.license_file) {
        $files += [IO.Path]::GetFullPath([IO.Path]::Combine($folder, $Package.license_file))
    }
    $files = @(Sort-Text $files)

    $references = @(foreach ($file in $files) { Add-TextFile $file $label })
    $license = $Package.license
    if (-not $license) {
        $license = 'not declared in the package'
        $review.Add("$label declares no license.")
    }
    if ($files.Count -eq 0) {
        $review.Add("$label ($license) has no license file. The notices only name its license and authors.")
    }
    elseif ($Package.license) {
        $all = @($files | ForEach-Object { Read-TextFile $_ }) -join "`n"
        foreach ($part in Get-UncoveredLicenses $license $all) {
            $review.Add("$label declares $license, but no text for '$part' was recognized in its files.")
        }
    }
    $source = "$($Package.source)"
    if ($source -clike 'registry+https://github.com/rust-lang/crates.io-index*') {
        $source = "https://crates.io/crates/$($Package.name)/$($Package.version)"
    }
    [pscustomobject]@{
        Label = $label; Name = $Package.name; License = $license; Source = $source; IsRune = $isRune
        Folder = $folder; Checkout = $checkout; Files = $files; Texts = Join-References $references
        Authors = if ($files.Count -eq 0) { $Package.authors -join ', ' }
    }
}

function Write-Package($Package) {
    Write-Entry $Package.Label ([ordered]@{
        License = $Package.License; Source = $Package.Source; Authors = $Package.Authors; Texts = $Package.Texts })
}

# --- JUCE ---------------------------------------------------------------------

# Reads ninja's dependency log: the files each object file was compiled from. Returns the
# paths below JUCE's modules folder, for PatchTray.exe and for PatchTray Voice, and whether
# the build used PatchTray's change to JUCE. Returns nothing for a log that does not cover
# every module with bundled libraries.
function Read-CompiledJuceFiles([string]$Log) {
    # A running build may have the log open.
    $stream = New-Object IO.FileStream $Log, ([IO.FileMode]::Open), ([IO.FileAccess]::Read), ([IO.FileShare]'ReadWrite, Delete')
    try {
        $memory = New-Object IO.MemoryStream
        $stream.CopyTo($memory)
    }
    finally { $stream.Dispose() }
    $bytes = $memory.ToArray()
    $latin1 = [Text.Encoding]::GetEncoding(28591)
    if ($bytes.Length -lt 16 -or $latin1.GetString($bytes, 0, 12) -cne "# ninjadeps`n" -or [BitConverter]::ToInt32($bytes, 12) -ne 4) { return }

    # Records: a path, whose number is its position, or an object file with its inputs.
    $paths = New-Object Collections.Generic.List[string]
    $inputs = @{}
    $at = 16
    while ($at + 4 -le $bytes.Length) {
        $size = [BitConverter]::ToInt32($bytes, $at)
        $length = $size -band 0x7FFFFFFF
        $at += 4
        if ($at + $length -gt $bytes.Length) { break }
        if ($size -ge 0) {
            # The path is padded with zeros and followed by a checksum.
            $paths.Add($latin1.GetString($bytes, $at, $length - 4).TrimEnd([char]0).Replace('\', '/'))
        }
        else {
            # The object's number and an 8-byte time come before the inputs. A later record wins.
            $ids = New-Object int[] (($length - 12) / 4)
            [Buffer]::BlockCopy($bytes, $at + 12, $ids, 0, $length - 12)
            $inputs[[BitConverter]::ToInt32($bytes, $at)] = $ids
        }
        $at += $length
    }

    $used = @{ Host = New-Object Collections.Generic.HashSet[int]; Voice = New-Object Collections.Generic.HashSet[int] }
    foreach ($object in $inputs.Keys) {
        $part = if ($paths[$object] -cmatch '(^|/)CMakeFiles/PatchTrayVoice(Sdk|RNNoise)?\.dir/') { 'Voice' } else { 'Host' }
        [void]$used[$part].Add($object)
        $used[$part].UnionWith([int[]]$inputs[$object])
    }
    $files = @{}
    foreach ($part in 'Host', 'Voice') {
        $files[$part] = @(foreach ($id in $used[$part]) {
            if ($paths[$id] -cmatch '/modules/(juce_.+)$') { $Matches[1] }
            # CMake can hash the path through modules/ or through the module itself.
            elseif ($part -ceq 'Host' -and $paths[$id] -cmatch '/patchtray_engine\.dir/[0-9a-f]{32}/(juce_[a-z_]+/juce_[a-zA-Z0-9_]+\.cpp\.obj)$') {
                $Matches[1]
            }
            elseif ($part -ceq 'Host' -and $paths[$id] -cmatch '/patchtray_engine\.dir/[0-9a-f]{32}/(juce_[a-z_]+)\.cpp\.obj$') {
                "$($Matches[1])/$($Matches[1]).cpp.obj"
            }
            # CMake shortens the start of long object paths.
            elseif ($part -ceq 'Voice' -and $paths[$id] -cmatch '/VST3_SDK/(.+)$') { "$sdkFolder/$($Matches[1])" }
        })
    }
    $objects = @($inputs.Keys | ForEach-Object { $paths[$_] })
    $patched = @($objects -clike '*juce_patched/patchtray_juce_audio_devices.cpp.obj').Count -gt 0
    foreach ($module in 'core', 'audio_devices', 'audio_formats', 'graphics', 'audio_processors_headless') {
        if ($module -ceq 'audio_devices' -and $patched) { continue }
        if (-not ($files.Host -clike "juce_$module/juce_$module.cpp.obj")) { return }
    }
    [pscustomobject]@{
        Log = $Log; Files = $files.Host; Patched = $patched
        Voice = @($objects -clike '*CMakeFiles/PatchTrayVoice.dir/src/VoicePlugin.cpp.obj').Count -gt 0
        VoiceFiles = $files.Voice
        NoiseFiles = @(
            foreach ($id in $used.Voice) {
                if ($paths[$id] -cmatch '(?:^|/)rnn/((?:src|include)/.+\.[ch])(?:\.obj)?$') { $Matches[1] }
            }
        ) | Sort-Object -Unique
    }
}
# Prefers a build that has the same parts as the sources do now.
function Find-CompiledJuceFiles([bool]$Patched, [bool]$Voice) {
    if ($NativeBuildDir) {
        $log = Join-Path (Resolve-FullPath $NativeBuildDir) '.ninja_deps'
        if (-not [IO.File]::Exists($log)) { throw "$log does not exist." }
        $found = Read-CompiledJuceFiles $log
        if (-not $found) { throw "$log does not cover all JUCE modules. Finish the build first." }
        return $found
    }
    $folder = if ($env:CARGO_TARGET_DIR) { [IO.Path]::Combine($repo, $env:CARGO_TARGET_DIR) } else { Join-Path $repo 'target' }
    $other = $null
    foreach ($profileName in 'release', 'debug') {
        $builds = Join-Path $folder "$profileName\build"
        if (-not [IO.Directory]::Exists($builds)) { continue }
        $logs = Get-ChildItem -LiteralPath $builds -Directory -Filter 'patchtray*' |
            ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Recurse -Force -File -Filter '.ninja_deps' } |
            Sort-Object LastWriteTime -Descending
        foreach ($log in $logs) {
            $found = Read-CompiledJuceFiles $log.FullName
            if ($found -and $found.Patched -eq $Patched -and $found.Voice -eq $Voice) { return $found }
            if ($found -and -not $other) { $other = $found }
        }
    }
    return $other
}

# Whether the sources build PatchTray's change into juce_audio_devices.
function Test-JuceChange {
    $folder = Join-Path $repo 'src-cpp'
    if ((Read-TextFile (Join-Path $folder 'CMakeLists.txt')) -cnotmatch '(?m)^\s*patchtray_patch_juce_wasapi\(patchtray_engine\)') { return $false }
    foreach ($file in 'PatchJuceWasapi.cmake', 'WasapiCaptureWait.inl', 'DirectSoundWait.h', 'DirectSoundWait.cpp', 'DirectSoundRing.h') {
        if (-not [IO.File]::Exists((Join-Path $folder "src\juce\$file"))) { throw "src-cpp\src\juce\$file is missing." }
    }
    return $true
}

# Whether the build puts PatchTray Voice.vst3 next to PatchTray.exe.
function Test-VoiceBundled {
    $script = Join-Path $repo 'src-rune\build.rs'
    return [IO.File]::Exists($script) -and (Read-TextFile $script) -cmatch '"PATCHTRAY_BUILD_VOICE",\s*"ON"'
}

# The comment that opens a source file.
function Get-OpeningComment([string]$Path, [string]$Pattern) {
    $match = [regex]::Match((Read-TextFile $Path), $Pattern)
    if (-not $match.Success) { throw "$Path does not start with a comment." }
    return $match.Value
}

function Write-JuceSection {
    $version = [regex]::Match((Read-TextFile (Join-Path $JuceDir 'CMakeLists.txt')), 'project\(JUCE VERSION ([0-9.]+)').Groups[1].Value
    if (-not $version) { throw "$JuceDir is not a JUCE checkout: its CMakeLists.txt names no JUCE version." }
    $pinned = [regex]::Match((Read-TextFile (Join-Path $repo 'src-cpp\CMakeLists.txt')),
        'juce-framework/JUCE\.git\s+GIT_TAG\s+(\S+)').Groups[1].Value
    if ($version -cne $pinned) {
        $review.Add("The JUCE checkout is version $version, but src-cpp\CMakeLists.txt asks for '$pinned'.")
    }

    # What the project itself says about the licenses it holds.
    $statements = @()
    $statementFile = Join-Path $repo 'src\data\licenses.curated.json'
    if ([IO.File]::Exists($statementFile)) { $statements = @(Read-TextFile $statementFile | ConvertFrom-Json | ForEach-Object { $_ }) }
    $juceStatement = $statements | Where-Object { $_.name -like 'JUCE*' } | Select-Object -First 1
    $asioStatement = $statements | Where-Object { $_.name -like '*ASIO*' } | Select-Object -First 1

    $header = Get-OpeningComment (Join-Path $JuceDir 'modules\juce_core\juce_core.h') '^\s*/\*[\s\S]*?\*/'
    $holder = [regex]::Match($header, 'Copyright \(c\) .+').Value.Trim()
    $note = if ($juceStatement) { $juceStatement.note }
    if (-not $note) { $review.Add('Project decision: JUCE is offered under the AGPLv3 or a commercial license, and src\data\licenses.curated.json does not say which one PatchTray uses.') }
    if ($juceStatement -and $juceStatement.copyright -cne $holder) {
        $review.Add("Project decision: src\data\licenses.curated.json credits JUCE as '$($juceStatement.copyright)'; the JUCE $version sources say '$holder'. The notices use the sources.")
    }
    Write-Entry "JUCE $version" ([ordered]@{
        Copyright = $holder -replace '^Copyright ', ''; License = 'AGPLv3 or the commercial JUCE licence, as offered by JUCE'
        PatchTray = $note; Source = 'https://github.com/juce-framework/JUCE'
        Texts = Add-Text $header "License notice in the JUCE $version sources" })

    $changed = Test-JuceChange
    if ($changed) {
        foreach ($line in @(
            "PatchTray builds a private copy of JUCE $version's juce_audio_devices module."
            'On Windows, src-cpp/src/juce/PatchJuceWasapi.cmake adjusts WASAPI device names,'
            'endpoint lookup and capture waits (native/juce_WASAPI_windows.cpp). It also uses'
            'DirectSoundWait for 64-sample buffer notifications and timed cursor checks,'
            'and DirectSoundRing to resume at safe positions, limit queued playback,'
            'clear unused playback space and reserve a silent block when needed'
            '(native/juce_DirectSound_windows.cpp). The JUCE checkout stays unchanged.'
            ''
        )) { $out.Add($line) }
    }

    if ($version -cne $checkedJuceVersion) {
        $review.Add("JUCE is now $version. The HarfBuzz file in upstream\sources.json was chosen for JUCE $checkedJuceVersion.")
    }
    $compiled = Find-CompiledJuceFiles $changed $hasVoice
    if (-not $compiled) {
        $review.Add("No finished native build was found, so the libraries inside JUCE come from a list checked against JUCE $checkedJuceVersion. Run this again after building.")
    }
    elseif ($compiled.Patched -ne $changed -or $compiled.Voice -ne $hasVoice) {
        $review.Add("The build log $($compiled.Log) is from before or after a change to how PatchTray builds JUCE or PatchTray Voice. Run this again after building.")
    }
    $out.Add("Libraries bundled with JUCE $version and compiled into PatchTray.exe:")
    $out.Add('')

    # - [Name](folder or file) ([License](license file)), ...
    $listed = [regex]::Matches((Read-TextFile (Join-Path $JuceDir 'LICENSE.md')),
        '(?m)^- \[(?<name>[^\]]+)\]\((?<path>modules/[^)]+)\) \(\[(?<license>[^\]]+)\]\((?<file>modules/[^)]+)\)\)')
    if ($listed.Count -eq 0) { throw "$JuceDir\LICENSE.md no longer has the list of bundled libraries this script reads." }
    $names = @(foreach ($entry in $listed) {
        $name = $entry.Groups['name'].Value
        # Where JUCE names one file, its neighbors belong to the same library.
        $path = [Uri]::UnescapeDataString($entry.Groups['path'].Value).Substring('modules/'.Length) -replace '[^/]+$', ''
        $used = if ($compiled) { @($compiled.Files -clike "$([Management.Automation.WildcardPattern]::Escape($path))*").Count -gt 0 }
        else { $checkedJuceLibraries -ccontains $name }
        if (-not $used) { continue }
        $name

        $files = @([Uri]::UnescapeDataString($entry.Groups['file'].Value)) + @($moreJuceFiles[$name] | Where-Object { $_ })
        $references = @(foreach ($file in $files) {
            $full = Join-Path $JuceDir $file
            if (-not [IO.File]::Exists($full)) {
                $review.Add("JUCE's license file for $name is missing: $full")
            }
            elseif ($file -match '\.(h|c|cpp)$') {
                Add-Text (Get-OpeningComment $full '^(\s|//[^\n]*(\n|$)|/\*[\s\S]*?\*/)+') "$([IO.Path]::GetFileName($file)) from JUCE $version ($name)"
            }
            else { Add-TextFile $full "JUCE $version ($name)" }
        })
        # JUCE's copy of HarfBuzz lacks the license of the Microsoft data in one of its tables.
        if ($name -ceq 'HarfBuzz') { $references += Add-UpstreamFiles 'harfbuzz' 'src/ms-use/COPYING' }
        $fields = [ordered]@{ License = "$($entry.Groups['license'].Value) (as listed by JUCE)"; Texts = Join-References $references }
        if ($name -ceq 'jpeglib') { $fields['Note'] = 'This software is based in part on the work of the Independent JPEG Group.' }
        if ($name -ceq 'ASIO' -and $asioStatement) { $fields['PatchTray'] = $asioStatement.note }
        Write-Entry $name $fields
    })
    if ($names -ccontains 'HarfBuzz' -or $names -ccontains 'SheenBidi') {
        Write-Upstream 'Unicode Character Database (tables in HarfBuzz and SheenBidi)' 'Unicode-3.0' 'unicode' 'license.txt'
    }
    if ($hasVoice) {
        $license = $listed | Where-Object { $_.Groups['name'].Value -ceq 'VST3' } | ForEach-Object { $_.Groups['license'].Value }
        Write-VoiceEntry $version $license $(if ($compiled -and $compiled.Voice) { $compiled.VoiceFiles })
        if ($compiled -and $compiled.Voice) {
            Write-VoiceNoiseEntry $compiled
        } else {
            $review.Add('The native build log is missing Voice inputs. RNNoise notices are omitted because the AI setting is unknown.')
        }
    }
    if ($names -ccontains 'ASIO' -and -not $asioStatement) {
        $review.Add('Project decision: ASIO is compiled in. Its license offers the Steinberg ASIO License, which asks for a signed agreement before publishing, or the GPLv3. The repository does not say which one PatchTray uses.')
    }
    [pscustomobject]@{ Version = $version; Log = if ($compiled) { $compiled.Log }; Libraries = $names }
}

# PatchTray Voice.vst3. $Files are the files from JUCE's modules folder it was compiled from.
function Write-VoiceEntry([string]$JuceVersion, [string]$License, [string[]]$Files) {
    $sdk = Join-Path $JuceDir "modules/$sdkFolder"
    $parts = $checkedVoiceParts
    $other = @()
    if ($Files) {
        $fromSdk = @($Files -clike "$sdkFolder/*" | ForEach-Object { $_.Substring($sdkFolder.Length + 1) -creplace '\.obj$', '' })
        $parts = @(Sort-Text ($fromSdk | ForEach-Object { $_.Split('/')[0] } | Select-Object -Unique))
        # Steinberg's license covers the files that refer to it.
        $other = @($Files -cnotlike "$sdkFolder/*") + @($fromSdk | Where-Object {
            (Read-TextFile (Join-Path $sdk $_)) -cnotmatch 'subject to the license terms\s+(//\s*)?in the LICENSE file' })
    }

    $out.Add('PatchTray Voice.vst3, the effect that comes with PatchTray.exe, is PatchTray''s own work.')
    $out.Add("It is a separate file, built with the VST3 SDK that is bundled with JUCE $JuceVersion.")
    if ($other.Count -eq 0) {
        $out.Add('The effect uses the SDK without JUCE code.')
    }
    else {
        $review.Add("PatchTray Voice.vst3 was also compiled from files that the VST3 SDK's license may not cover: $($other -join ', '). The notices do not list them.")
    }
    $out.Add('')

    $references = @(foreach ($file in @('LICENSE.txt') + @($parts | ForEach-Object { "$_/LICENSE.txt" })) {
        $path = Join-Path $sdk $file
        if ([IO.File]::Exists($path)) { Add-TextFile $path "JUCE $JuceVersion (VST3)" }
    })
    if ($references.Count -eq 0) { throw "The license of the VST3 SDK is missing from $sdk." }
    $sdkVersion = [regex]::Match((Read-TextFile (Join-Path $sdk 'pluginterfaces/vst/vsttypes.h')), 'kVstVersionString\s+"VST ([0-9.]+)"').Groups[1].Value
    Write-Entry "VST3 SDK $sdkVersion in PatchTray Voice.vst3" ([ordered]@{
        Copyright = [regex]::Match((Read-TextFile (Join-Path $sdk 'LICENSE.txt')), 'Copyright\s+(\(c\).+)').Groups[1].Value.Trim() -replace '\s+', ' '
        License = "$License (as listed by JUCE)"
        Source = "https://github.com/juce-framework/JUCE/tree/$JuceVersion/modules/$sdkFolder"
        Texts = Join-References $references
        Note = "Only code from its folders $($parts -join ', ') is used." })
}

# Include the exact opening per-file terms, not just the names in the top-level COPYING.
# The Ninja log can also contain stale dependencies after switching an existing tree to OFF.
function Write-VoiceNoiseEntry($Compiled) {
    $build = [IO.Path]::GetDirectoryName($Compiled.Log)
    $cache = Read-TextFile (Join-Path $build 'CMakeCache.txt')
    if ($cache -cmatch '(?m)^PATCHTRAY_VOICE_AI:BOOL=OFF\s*$') { return }
    if ($cache -cnotmatch '(?m)^PATCHTRAY_VOICE_AI:BOOL=ON\s*$') {
        throw "Unknown Voice AI configuration in $build. Rebuild the host first."
    }
    $source = Join-Path $build 'voice/rnn'
    $manifest = Join-Path $repo 'src-voice/cmake/RNNoise.sha256'
    $pins = [ordered]@{}
    foreach ($line in [IO.File]::ReadAllLines($manifest)) {
        if ($line -cnotmatch '^([a-f0-9]{64})  ((?:src|include)/[A-Za-z0-9_./]+)$') {
            throw "Invalid RNNoise inventory line in $manifest."
        }
        $pins.Add($Matches[2], $Matches[1])
    }
    if (-not $Compiled.NoiseFiles -or (Compare-Object @($pins.Keys) @($Compiled.NoiseFiles) -CaseSensitive)) {
        throw "Ninja's RNNoise inputs do not match $manifest."
    }
    $textsForVoice = @(Add-UpstreamFiles 'rnnoise' @('COPYING'))
    foreach ($file in $pins.Keys) {
        $path = Join-Path $source $file
        if ((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $pins[$file]) {
            throw "RNNoise input $file differs from its SHA-256 in $manifest."
        }
        # Generated inputs and the common macros carry no separate license header.
        if ($file -cin 'src/common.h','src/rnnoise_data.h','src/rnnoise_data_little.c','src/rnnoise_tables.c') {
            continue
        }
        $header = Get-OpeningComment $path '(?s)\A\s*(?:/\*.*?\*/\s*)+'
        $textsForVoice += Add-Text $header "RNNoise $file"
    }
    $model = (Read-TextFile (Join-Path $source 'model_version')).Trim()
    if ($model -cne '0a8755f8e2d834eff6a54714ecc7d75f9932e845df35f8b59bc52a7cfe6e8b37') {
        throw 'The embedded RNNoise model identifier differs from the one pinned in the notices.'
    }
    $project = $upstream.rnnoise
    $credits = (Read-TextFile (Join-Path $PSScriptRoot 'upstream/rnnoise/COPYING')) -split '\r?\n' |
        Where-Object { $_ -clike 'Copyright *' }
    Write-Entry 'Xiph RNNoise Little in PatchTray Voice.vst3' ([ordered]@{
        Copyright = ($credits -creplace '^Copyright ', '') -join ' / '
        Note = 'PatchTray Voice uses the RNNoise library and Little model weights for local AI noise reduction.'
        License = 'BSD-3-Clause (library and weights), with the individual source notices below'
        Source = "$($project.repository) at $($project.commit)"
        Model = "https://media.xiph.org/rnnoise/models/rnnoise_data-$model.tar.gz"
        SHA256 = $pins['src/rnnoise_data_little.c']
        Weights = 'https://github.com/xiph/rnnoise/issues/284#issuecomment-7873150126'
        Speech = "OpenSLR datasets cited by RNNoise (CC BY-SA 4.0 and CC BY 4.0) $($project.repository)/blob/$($project.commit)/datasets.txt"
        Noise = 'RNNoise recording contributors (CC0 1.0) https://media.xiph.org/rnnoise/README.txt'
        Changes = 'PatchTray adds Windows CPU selection, streaming conversion and linked stereo filtering.'
        Texts = Join-References ($textsForVoice | Select-Object -Unique)
    })
}

# --- Rune ---------------------------------------------------------------------

function Write-RuneSection($Crates) {
    $checkout = $Crates[0].Checkout
    $revision = [regex]::Match($Crates[0].Source, '#([0-9a-f]{40})$').Groups[1].Value
    if ($revision -cne $checkedRuneRevision) {
        $review.Add("Rune is now at $revision. What this script says about its bundled fonts, images and Unicode data was checked at $checkedRuneRevision.")
    }
    $names = @($Crates | ForEach-Object { $_.Name })
    $rootLicense = @([IO.Directory]::GetFiles($checkout) | Where-Object { [IO.Path]::GetFileName($_) -match '^licen[sc]e' })
    if ($rootLicense.Count -eq 0) { throw "Rune's license file is missing from $checkout." }

    Write-Entry 'Rune' ([ordered]@{
        License = 'MIT'; Source = "https://github.com/anomalyco/rune at $revision"
        Texts = Join-References @($rootLicense | ForEach-Object { Add-TextFile $_ 'Rune' }) })
    $out.Add('Rune crates in PatchTray.exe:')
    foreach ($crate in $Crates) { $out.Add("  $($crate.Label) ($($crate.License))") }
    $out.Add('')
    $out.Add('Third-party material inside Rune:')
    $out.Add('')

    # The files Rune ships for it, next to the crates that use it.
    $known = [ordered]@{
        'rune-text-fonts\assets\Inter-LICENSE.txt' = 'Inter fonts (Regular, Medium, SemiBold), embedded in PatchTray.exe|OFL-1.1'
        'rune-svg\LICENSE-BSD-3-CLAUSE' = 'Path stroking derived from Skia and tiny-skia-path|BSD-3-Clause'
        'rune-win32\LICENSE-MIT' = 'Windows bindings derived from windows-sys and windows-link|MIT'
        'rune-a11y\THIRD_PARTY_NOTICES.md' = 'Accessibility code adapted from AccessKit, Chromium and kurbo|see the text'
    }
    $described = @($rootLicense | ForEach-Object { Add-TextFile $_ 'Rune' })
    foreach ($relative in $known.Keys) {
        if ($names -cnotcontains ($relative -split '\\')[0]) { continue }
        $file = Join-Path $checkout "crates\$relative"
        if (-not [IO.File]::Exists($file)) {
            $review.Add("Rune no longer has the license file $relative.")
            continue
        }
        $description, $license = $known[$relative] -split '\|'
        $reference = Add-TextFile $file "Rune ($relative)"
        $described += $reference
        Write-Entry $description ([ordered]@{ License = $license; Texts = $reference })
    }
    foreach ($file in Sort-Text ($Crates | ForEach-Object { $_.Files })) {
        $relative = $file.Substring($checkout.Length + 1)
        $reference = Add-TextFile $file "Rune ($relative)"
        if ($described -ccontains $reference) { continue }
        $described += $reference
        Write-Entry "Material covered by $relative" ([ordered]@{ Texts = $reference })
        $review.Add("Rune has a license file this script does not know: $relative. It is included; add a description.")
    }

    # Rune's own list, without the parts about crates that PatchTray does not use.
    $sections = @([regex]::Split((Read-TextFile (Join-Path $checkout 'THIRD_PARTY_NOTICES.md')), '(?m)^(?=## )') | Select-Object -Skip 1)
    foreach ($section in $sections) {
        $title = [regex]::Match($section, '^## (?:\d+\. )?([^(\r\n]+)').Groups[1].Value.Trim()
        $user = switch -Wildcard ($title) {
            'KaTeX Math Fonts*' { 'rune-kit-core' }
            'Sandboxed LaTeX*' { 'rune-kit-core' }
            'Chromium Windows Cursor*' { 'rune-el' }
            'Minimal Win32 FFI*' { 'rune-win32' }
            default { $review.Add("Rune's notices have a new section, '$title'. It is included; check whether PatchTray uses it."); $names[0] }
        }
        if ($names -ccontains $user) {
            $body = $section -replace '\s*(\r?\n---\s*)?$', ''
            Write-Entry $title ([ordered]@{ License = 'see the text'; Texts = Add-Text $body "THIRD_PARTY_NOTICES.md from Rune, section '$title'" })
        }
    }

    # Rune credits these projects, or cites their data, without shipping their license files.
    if ($names -ccontains 'rune-a11y') {
        Write-Upstream 'AccessKit (accessibility code in rune-a11y)' 'Apache-2.0 OR MIT' 'accesskit' 'LICENSE-APACHE', 'LICENSE-MIT', 'AUTHORS'
        Write-Upstream 'Chromium (accessibility model in rune-a11y, through AccessKit)' 'BSD-style, see the text' 'accesskit' 'LICENSE.chromium'
        Write-Upstream 'kurbo (geometry types in rune-a11y)' 'Apache-2.0 OR MIT' 'kurbo' 'LICENSE-APACHE', 'LICENSE-MIT', 'AUTHORS'
    }
    if ($names -ccontains 'rune-unicode') {
        # The generated tables carry their own notice, with the years of the data they use.
        $notice = Get-OpeningComment (Join-Path $checkout 'crates\rune-unicode\src\tables\mod.rs') '^(//[^\n]*(\n|$))+'
        if ($notice -notmatch 'UNICODE LICENSE V3') { throw 'The tables in rune-unicode no longer start with the Unicode license.' }
        Write-Upstream 'Unicode Character Database (tables in rune-unicode)' 'Unicode-3.0' 'unicode' 'license.txt' (
            Add-Text $notice 'Notice in the rune-unicode tables')
    }
    if ($names -ccontains 'rune-font') {
        Write-Upstream 'Unicode Character Database (tables in rune-font)' 'Unicode-3.0' 'unicode' 'license.txt'
        Write-Upstream 'Microsoft Universal Shaping Engine data (table in rune-font)' 'MIT, from the HarfBuzz sources' 'harfbuzz' 'src/ms-use/COPYING'
    }
    if ($names -ccontains 'rune-core') {
        Write-Upstream 'Unicode CLDR (locale rules in rune-core)' 'Unicode-3.0' 'cldr' 'LICENSE'
    }
}
# --- Rust standard library ----------------------------------------------------

function Write-StandardLibrarySection {
    $documents = Join-Path $sysroot 'share\doc\rust'
    $page = Join-Path $documents 'COPYRIGHT-library.html'
    if (-not [IO.File]::Exists($page)) {
        $review.Add("The Rust toolchain has no $page, so the notices of the Rust standard library are missing.")
        $out.Add('The license files of the Rust standard library were not available when this file was made.')
        return
    }
    $release = (Invoke-Tool rustc @('--version')) -join ' '
    $html = Read-TextFile $page
    $start = '<h2 id="longer-version">Longer version</h2>'
    $body = $html.Substring($html.IndexOf($start, [StringComparison]::Ordinal) + $start.Length)

    # Move each embedded license file into the list of texts and leave its number behind.
    $script:stdPackage = ''
    $body = [regex]::Replace($body, '<h3>(?<name>[^<]+)</h3>|<details>\s*<summary><code>(?<file>[^<]+)</code></summary>\s*<pre>(?<text>[\s\S]*?)</pre>\s*</details>', {
        param($match)
        if ($match.Groups['name'].Success) {
            $script:stdPackage = ($match.Groups['name'].Value -replace '[^\x20-\x7E]', '').Trim()
            return "<h3>$script:stdPackage</h3>"
        }
        $file = $match.Groups['file'].Value
        " $(Add-Text ([Net.WebUtility]::HtmlDecode($match.Groups['text'].Value)) "$file from the Rust standard library ($script:stdPackage)")"
    })

    # Each paragraph becomes one line. A box inside a box is an exception to the outer one.
    $parts = '<div[^>]*>|</div>|<(h2|h3|p)\b[^>]*>[\s\S]*?</\1>'
    if ([regex]::Replace($body, $parts, '') -replace '</?(body|html)>', '' -match '\S') {
        throw "$page has a layout this script does not read."
    }
    $depth = 0
    $plain = @(foreach ($part in [regex]::Matches($body, $parts)) {
        $value = $part.Value
        if ($value -ceq '</div>') { $depth--; continue }
        if ($value -clike '<div*') { $depth++ }
        if ($value -cnotlike '<p*') { '' }
        $line = ([Net.WebUtility]::HtmlDecode(($value -replace '<[^>]+>', '')) -replace '\s+', ' ').Trim()
        if ($line -and $line -cne 'Authors:') { ('  ' * [Math]::Max(0, $depth - 1)) + $line }
    })
    # The first part of the page names these licenses without their texts.
    $inTree = $html.Substring(0, $html.IndexOf('<h2 id="out-of-tree-dependencies">', [StringComparison]::Ordinal))
    $named = [regex]::Matches($inTree, '<b>License:</b>([^<]+)') | ForEach-Object { $_.Groups[1].Value }
    $references = @(foreach ($file in Get-ChildItem -LiteralPath (Join-Path $documents 'licenses') -File -Filter '*.txt') {
        $id = [regex]::Escape($file.BaseName)
        if ($named -match "(^|[\s(])$id($|[\s)])") { "$($file.BaseName) $(Add-TextFile $file.FullName 'the Rust toolchain')" }
    })
    $out.Add($release)
    $out.Add('')
    $out.Add('The rest of this section comes from the Rust project. It covers the standard library')
    $out.Add('for every platform, so it names packages that are not in PatchTray.exe.')
    $out.Add("Licenses named for the in-tree files: $($references -join ', ')")
    $out.Add('')
    foreach ($line in $plain) { $out.Add($line) }
}

# --- Main ---------------------------------------------------------------------

$output = Resolve-FullPath $OutputPath
if ([IO.File]::Exists($output) -and -not $Force) { throw "$output exists. Choose another name or pass -Force." }
if (-not $JuceDir) { throw 'Pass -JuceDir <JUCE checkout>, or set PATCHTRAY_JUCE_DIR.' }
$JuceDir = Resolve-FullPath $JuceDir
foreach ($file in 'LICENSE.md', 'CMakeLists.txt') {
    if (-not [IO.File]::Exists((Join-Path $JuceDir $file))) { throw "$JuceDir is not a JUCE checkout: it has no $file." }
}

$upstream = Read-UpstreamProjects

# rustup must not fetch a missing toolchain.
$previousAutoInstall = $env:RUSTUP_AUTO_INSTALL
$env:RUSTUP_AUTO_INSTALL = '0'
Push-Location -LiteralPath $repo
try {
    $metadata = (Invoke-Tool cargo @('metadata', '--offline', '--locked', '--format-version', '1',
        '--filter-platform', $target, '--manifest-path', $manifest)) -join "`n" | ConvertFrom-Json
    $linked = @(Get-TreePackages 'normal,no-proc-macro')
    $all = @(Get-TreePackages 'normal,build')
    $sysroot = "$(Invoke-Tool rustc @('--print', 'sysroot'))".Trim()

    $root = $metadata.packages | Where-Object { $_.id -ceq $metadata.resolve.root }
    $packages = @{}
    foreach ($package in $metadata.packages) { $packages["$($package.name) $($package.version)"] += @($package) }
    # Two sources can hold the same name and version; then both are listed.
    $select = {
        param($Labels)
        foreach ($label in $Labels) {
            if (-not $packages.ContainsKey($label)) { throw "cargo tree names $label, but cargo metadata does not." }
            $packages[$label] | Where-Object { $_.id -cne $root.id }
        }
    }

    $lockHash = (Get-FileHash -LiteralPath (Join-Path $repo 'Cargo.lock') -Algorithm SHA256).Hash.ToLowerInvariant()
    $hasVoice = Test-VoiceBundled
    foreach ($line in @(
        "PatchTray $($root.version) - third-party notices for the native Windows x64 build"
        ''
        'PatchTray.exe contains the third-party software listed here. Numbers in brackets'
        'refer to the license texts at the end, copied from each component. Where a component'
        'offers a choice of licenses, the texts it ships are all included; this file does not'
        'make a choice. A line that starts with "PatchTray:" repeats what the PatchTray project'
        'already states about the license it uses.'
        ''
        if ($hasVoice) {
            'Section 1 also says what is in PatchTray Voice.vst3, the effect next to PatchTray.exe.'
            ''
        }
        'Generated by packaging/rune/notices/generate-notices.ps1'
        "from Cargo.lock with SHA-256 $lockHash"
        ''
        'If this package includes Microsoft Visual C++ runtime files (vcruntime140*.dll,'
        'msvcp140*.dll, concrt140*.dll, vccorlib140*.dll, vcomp140*.dll), they are Microsoft'
        'components and are not covered by the texts below.'
    )) { $out.Add($line) }

    Write-Heading '1. AUDIO ENGINE'
    $juce = Write-JuceSection

    $crates = @(& $select $linked | ForEach-Object { Read-Package $_ })
    $rune = @($crates | Where-Object { $_.IsRune })
    Write-Heading '2. USER INTERFACE TOOLKIT'
    if ($rune.Count -eq 0) { throw 'Rune is not among the dependencies. This script is for the native build.' }
    Write-RuneSection $rune
    # The typefaces PatchTray adds itself, see register_fonts in src-rune\main.rs.
    Write-Entry 'Geist and Geist Mono fonts (variable, version 1.900), embedded in PatchTray.exe' ([ordered]@{
        License = 'OFL-1.1'; Source = 'https://github.com/vercel/geist-font, release v1.10.0'
        Texts = Add-TextFile (Join-Path $repo 'assets\fonts\Geist-LICENSE.txt') 'Geist' })

    Write-Heading '3. RUST CRATES'
    foreach ($crate in $crates | Where-Object { -not $_.IsRune }) { Write-Package $crate }

    Write-Heading '4. RUST STANDARD LIBRARY'
    Write-StandardLibrarySection

    Write-Heading '5. RUST CRATES USED TO BUILD'
    $out.Add('These run while PatchTray is compiled: build scripts and code generators. They are not')
    $out.Add('linked into PatchTray.exe, which can contain code they generate.')
    $out.Add('')
    $buildOnly = @(& $select ($all | Where-Object { $linked -cnotcontains $_ }) | ForEach-Object { Read-Package $_ })
    foreach ($crate in $buildOnly) { Write-Package $crate }

    Write-Heading '6. LICENSE TEXTS'
    $out.Add('Components with the same text share one number. Its title names the first of them.')
    $out.Add('')
    for ($i = 0; $i -lt $texts.Count; $i++) {
        foreach ($line in ('-' * 80), "[$($i + 1)] $($texts[$i].Title)", ('-' * 80), '') { $out.Add($line) }
        foreach ($line in $texts[$i].Text -split "`n") { $out.Add($line) }
        $out.Add('')
    }
}
finally {
    Pop-Location
    $env:RUSTUP_AUTO_INSTALL = $previousAutoInstall
}

[void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($output))
$temporary = "$output.$([guid]::NewGuid().ToString('N').Substring(0, 8)).tmp"
try {
    [IO.File]::WriteAllText($temporary, ($out -join "`r`n") + "`r`n", (New-Object Text.UTF8Encoding $false))
    if ($Force) { [IO.File]::Delete($output) }
    [IO.File]::Move($temporary, $output)
}
finally {
    [IO.File]::Delete($temporary)
}

foreach ($item in $review) { Write-Warning $item }
[pscustomobject]@{
    Path = $output
    LinkedCrates = $crates.Count
    BuildOnlyCrates = $buildOnly.Count
    JuceVersion = $juce.Version
    JuceLibraries = $juce.Libraries
    JuceBuildLog = $juce.Log
    LicenseTexts = $texts.Count
    Review = $review.ToArray()
}
