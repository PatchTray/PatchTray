#requires -Version 5.1
<#
.SYNOPSIS
    Checks the finished portable zip and installer without running or unpacking them.

.DESCRIPTION
    Reads both packages of the version in Cargo.toml and compares every file in the
    installer with the portable zip. Contents are hashed in memory. Nothing is
    written, installed, started or loaded. Throws if any check fails.

.PARAMETER PackageDir
    Folder with the zip, the setup and SHA256SUMS.txt. Defaults to dist\rune in the
    repository.

.PARAMETER SevenZip
    7z.exe from 7-Zip or NanaZip. Defaults to PATH, then to 7-Zip in Program Files.

.EXAMPLE
    .\testing\rune-package\verify.ps1 -PackageDir D:\out -SevenZip D:\7zip\7z.exe
#>
[CmdletBinding()]
param(
    [string]$PackageDir,
    [string]$SevenZip
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression

$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\..'))
$exeName = 'PatchTray.exe'
$voiceName = 'PatchTray Voice.vst3'
$problems = New-Object Collections.Generic.List[string]

function Resolve-FullPath([string]$Path) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Get-Sha256($Data) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha.ComputeHash($Data)).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

# Runs 7z and returns its raw output. Any exit code but 0, including 7z's warnings, is an error.
function Read-SevenZip([string]$Arguments) {
    $start = New-Object Diagnostics.ProcessStartInfo $sevenZipPath, $Arguments
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $process = [Diagnostics.Process]::Start($start)
    try {
        $process.StandardInput.Close()
        $errors = $process.StandardError.ReadToEndAsync()
        $output = New-Object IO.MemoryStream
        $process.StandardOutput.BaseStream.CopyTo($output)
        $process.WaitForExit()
        if ($process.ExitCode -ne 0) {
            throw "7z $Arguments`nfailed with exit code $($process.ExitCode). $($errors.Result.Trim())"
        }
        return , $output.ToArray()
    }
    finally { $process.Dispose() }
}

# Adds a file to a name-to-hash table. Refuses names that could leave the folder, that Windows
# would change, or that 7z would read as a pattern.
function Add-File($Table, [string]$Name, [byte[]]$Bytes, [string]$Package) {
    foreach ($part in $Name.Split('\')) {
        if ($part -cnotmatch '^[^\x00-\x1F<>:"/|?*]*[^\x00-\x1F<>:"/|?*. ]$' -or
            $part -match '^(con|prn|aux|nul|com[0-9]|lpt[0-9])(\.|$)') {
            throw "The $Package has an unsafe file name: '$Name'"
        }
    }
    if (@($Table.Keys | Where-Object { $_ -ieq $Name }).Count) { throw "The $Package has '$Name' more than once." }
    # 7z also writes nothing, and reports success, for a name it does not find.
    if ($Bytes.Length -eq 0) { throw "'$Name' in the $Package is empty." }
    $Table.Add($Name, (Get-Sha256 $Bytes))
}

# The DLLs an x64 program or DLL links to, read from its import table.
function Get-Imports([byte[]]$Bytes) {
    $pe = [BitConverter]::ToInt32($Bytes, 0x3C)
    if ([BitConverter]::ToUInt32($Bytes, $pe) -ne 0x4550 -or [BitConverter]::ToUInt16($Bytes, $pe + 4) -ne 0x8664 -or
        [BitConverter]::ToUInt16($Bytes, $pe + 24) -ne 0x20B) {
        throw 'no x64 header'
    }
    $sections = $pe + 24 + [BitConverter]::ToUInt16($Bytes, $pe + 20)
    $end = $sections + 40 * [BitConverter]::ToUInt16($Bytes, $pe + 6)
    $offsetOf = {
        param([int64]$Rva)
        for ($at = $sections; $at -lt $end; $at += 40) {
            $offset = $Rva - [BitConverter]::ToUInt32($Bytes, $at + 12)
            if ($offset -ge 0 -and $offset -lt [BitConverter]::ToUInt32($Bytes, $at + 16)) {
                return [int]($offset + [BitConverter]::ToUInt32($Bytes, $at + 20))
            }
        }
        throw 'damaged import table'
    }
    $table = [BitConverter]::ToUInt32($Bytes, $pe + 24 + 120)
    if ($table -eq 0) { return }
    for ($at = & $offsetOf $table; ($rva = [BitConverter]::ToUInt32($Bytes, $at + 12)) -ne 0; $at += 20) {
        $from = & $offsetOf $rva
        [Text.Encoding]::ASCII.GetString($Bytes, $from, [Array]::IndexOf($Bytes, [byte]0, $from) - $from).ToLowerInvariant()
    }
}

# --- Find everything -----------------------------------------------------------

$folder = if ($PackageDir) { Resolve-FullPath $PackageDir } else { Join-Path $repo 'dist\rune' }
if ([IO.File]::ReadAllText((Join-Path $repo 'Cargo.toml')) -cnotmatch '(?m)^\[package\][^\[]*?^version\s*=\s*"([^"]+)"') {
    throw 'No package version found in Cargo.toml.'
}
$version = $Matches[1]
$zipName = "PatchTray-$version-windows-x64-portable.zip"
$setupName = "PatchTray-$version-windows-x64-setup.exe"
foreach ($name in $zipName, $setupName, 'SHA256SUMS.txt') {
    if (-not [IO.File]::Exists((Join-Path $folder $name))) { throw "$name is missing from $folder." }
}

if ($SevenZip) { $sevenZipPath = Resolve-FullPath $SevenZip }
else {
    $command = Get-Command 7z.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    $sevenZipPath = if ($command) { $command.Source } else { Join-Path $env:ProgramFiles '7-Zip\7z.exe' }
}
if (-not [IO.File]::Exists($sevenZipPath)) { throw "7z.exe was not found at $sevenZipPath. Pass -SevenZip <path to 7z.exe>." }

$result = 'PASS'
$streams = @{}
try {
    # --- Checksums -------------------------------------------------------------

    $sums = @{}
    foreach ($line in [IO.File]::ReadAllLines((Join-Path $folder 'SHA256SUMS.txt'))) {
        if ($line -cnotmatch '^([0-9A-Fa-f]{64}) [ *](\S.*)$') { throw "SHA256SUMS.txt has an invalid line: '$line'" }
        if ($sums.ContainsKey($Matches[2])) { throw "SHA256SUMS.txt lists $($Matches[2]) more than once." }
        $sums[$Matches[2]] = $Matches[1].ToLowerInvariant()
    }
    $listed = @($sums.Keys | Sort-Object) -join ', '
    if ($listed -cne (@($zipName, $setupName | Sort-Object) -join ', ')) {
        throw "SHA256SUMS.txt must list exactly $zipName and $setupName. It lists: $listed"
    }
    foreach ($name in $zipName, $setupName) {
        # Stays open until the end, so neither package can be replaced between two checks.
        $streams[$name] = [IO.File]::Open((Join-Path $folder $name), 'Open', 'Read', 'Read')
        $hash = Get-Sha256 $streams[$name]
        if ($hash -cne $sums[$name]) { throw "$name does not match SHA256SUMS.txt. It is $hash." }
        Write-Host "ok    checksum  $hash  $name"
    }
    foreach ($path in [IO.Directory]::GetFiles($folder, 'PatchTray-*')) {
        $name = [IO.Path]::GetFileName($path)
        if (-not $sums.ContainsKey($name)) { Write-Warning "$name is not in SHA256SUMS.txt and was not checked." }
    }

    # --- Portable zip ----------------------------------------------------------

    [void](Read-SevenZip "t -tzip -- `"$(Join-Path $folder $zipName)`"")
    $portable = New-Object 'Collections.Generic.SortedDictionary[string,string]' ([StringComparer]::Ordinal)
    $imports = @{}
    $exeText = ''
    [void]$streams[$zipName].Seek(0, 'Begin')
    $zip = New-Object IO.Compression.ZipArchive $streams[$zipName], 'Read', $true
    try {
        foreach ($entry in $zip.Entries) {
            if ($entry.FullName -cnotmatch '^PatchTray/([^\\]+)$') { throw "The zip has an entry outside its PatchTray folder: '$($entry.FullName)'" }
            $name = $Matches[1].Replace('/', '\')
            $content = New-Object IO.MemoryStream
            $source = $entry.Open()
            try { $source.CopyTo($content) } finally { $source.Dispose() }
            $bytes = $content.ToArray()
            Add-File $portable $name $bytes 'zip'
            if ($name -match '\.(exe|dll|vst3)$') {
                try { $imports[$name] = @(Get-Imports $bytes) }
                catch { throw "$name is not a valid x64 program or DLL: $($_.Exception.Message)" }
            }
            if ($name -ceq $exeName) { $exeText = [Text.Encoding]::GetEncoding(28591).GetString($bytes) }
        }
    }
    finally { $zip.Dispose() }

    foreach ($name in $exeName, $voiceName, 'START_HERE.txt', 'LICENSE', 'THIRD_PARTY_NOTICES.txt') {
        if (-not $portable.ContainsKey($name)) { $problems.Add("The zip has no $name.") }
    }
    if (-not @($portable.Keys -cmatch '^THIRD_PARTY_NOTICES_NATIVE\.[a-z]+$').Count) {
        $problems.Add('The zip has no THIRD_PARTY_NOTICES_NATIVE file.')
    }
    # The program hides an effect whose SHA-256 is not the one recorded in it at build time.
    if ($exeText -and $portable.ContainsKey($voiceName) -and -not $exeText.Contains($portable[$voiceName])) {
        $problems.Add("$voiceName is not the effect that $exeName was built with.")
    }
    # The Visual C++ runtime is not part of Windows, so whatever is linked to must be included.
    $runtime = @($imports.Values | ForEach-Object { $_ } | Sort-Object -Unique |
        Where-Object { $_ -cmatch '^(vcruntime|msvcp|concrt|vccorlib|vcomp|ucrtbased)' })
    foreach ($dll in $runtime) {
        if (@($portable.Keys) -inotcontains $dll) {
            $users = @($imports.Keys | Where-Object { $imports[$_] -ccontains $dll } | Sort-Object) -join ', '
            $problems.Add("The zip has no $dll, which $users needs.")
        }
    }
    Write-Host "ok    read      $($portable.Count) files in the zip"
    Write-Host "      runtime   $(if ($runtime.Count) { $runtime -join ', ' } else { 'no Visual C++ runtime DLL is linked' })"

    # --- Installer -------------------------------------------------------------

    $setup = Join-Path $folder $setupName
    $built = "$([Diagnostics.FileVersionInfo]::GetVersionInfo($setup).ProductVersion)".Trim()
    if ($built -cne $version) { $problems.Add("The setup says it is version '$built', not $version.") }

    # -tNsis refuses anything that 7z does not recognize as an NSIS installer.
    $listing = [Text.Encoding]::UTF8.GetString((Read-SevenZip "l -slt -sccUTF-8 -tNsis -- `"$setup`"")) -split '\r?\n'
    $first = [Array]::IndexOf($listing, '----------')
    if ($first -lt 0) { throw 'The file list that 7z printed for the setup was not understood.' }
    $installed = New-Object 'Collections.Generic.SortedDictionary[string,string]' ([StringComparer]::Ordinal)
    $extras = @()
    foreach ($line in $listing[$first..($listing.Count - 1)]) {
        if (-not $line.StartsWith('Path = ')) { continue }
        $path = $line.Substring(7)
        # Temporary files of the setup itself, the uninstaller, and the script some 7z builds reconstruct.
        if ($path -cmatch '^\$PLUGINSDIR\\[^\\]+$|^(\$INSTDIR\\)?Uninstall\.exe$|^\[NSIS\]\.nsi$') {
            $extras += $path
            continue
        }
        # Older 7z builds may keep the prefix. Any other folder is reported as a difference below.
        $name = $path -creplace '^\$INSTDIR\\', ''
        if ($path.Contains('"')) { throw "The setup has an unsafe file name: '$path'" }
        Add-File $installed $name (Read-SevenZip "x -so -bd -y -tNsis `"-i!$path`" -- `"$setup`"") 'setup'
    }
    Write-Host "ok    read      $($installed.Count) files in the setup"
    foreach ($path in $extras) { Write-Host "      not in the zip, not compared: $path" }
    $uninstallers = @($extras | Where-Object { $_ -cmatch '^(\$INSTDIR\\)?Uninstall\.exe$' }).Count
    # Official 7-Zip misreads some commands of newer NSIS versions, says so, and may then leave files out.
    if (@($listing[0..$first] -cmatch '^SubType = .*BadCmd=').Count) {
        $result = 'PASS (limited by this 7z)'
        Write-Warning ("This 7z misread the installer's script and shows $uninstallers Uninstall.exe files. It may have " +
            'missed other files that only the setup has. Use NanaZip for the full check.')
    }
    elseif ($uninstallers -ne 1) { $problems.Add("The setup has $uninstallers Uninstall.exe files instead of one.") }

    foreach ($name in $portable.Keys) {
        if (-not $installed.ContainsKey($name)) { $problems.Add("Only the zip has $name.") }
        elseif ($installed[$name] -cne $portable[$name]) { $problems.Add("$name differs between the zip and the setup.") }
        else { Write-Host "ok    same      $($portable[$name])  $name" }
    }
    foreach ($name in $installed.Keys) {
        if (-not $portable.ContainsKey($name)) { $problems.Add("Only the setup has $name.") }
    }
}
finally {
    foreach ($stream in $streams.Values) { $stream.Dispose() }
}

if ($problems.Count) { throw "PatchTray $version failed:`n- $($problems -join "`n- ")" }
Write-Host "$result  PatchTray $version"
