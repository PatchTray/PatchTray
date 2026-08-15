[CmdletBinding()]
param(
    [string]$ExecutablePath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Find-Dumpbin {
    # 1. Check PATH
    $cmd = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }

    # 2. Check VS Install paths
    $vsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $vsWhere) {
        $vsPath = & $vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($vsPath) {
            $msvcTools = Join-Path $vsPath 'VC\Tools\MSVC'
            if (Test-Path -LiteralPath $msvcTools) {
                $versions = Get-ChildItem -LiteralPath $msvcTools | Sort-Object Name -Descending
                foreach ($v in $versions) {
                    $candidate = Join-Path $v.FullName 'bin\Hostx64\x64\dumpbin.exe'
                    if (Test-Path -LiteralPath $candidate) {
                        return $candidate
                    }
                }
            }
        }
    }

    # 3. Fallback search
    $fallback = Get-ChildItem -Path "C:\Program Files\Microsoft Visual Studio" -Filter "dumpbin.exe" -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -like "*Hostx64\x64\dumpbin.exe" } |
        Select-Object -First 1
    if ($fallback) {
        return $fallback.FullName
    }

    throw "dumpbin.exe not found. Ensure MSVC C++ build tools are installed."
}

$repositoryRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..\..')).Path

if (-not $ExecutablePath) {
    $candidates = @(
        (Join-Path $repositoryRoot 'installer\launcher\target\x86_64-pc-windows-msvc\release\PatchTrayInstaller.exe'),
        (Join-Path $repositoryRoot 'installer\launcher\target\release\PatchTrayInstaller.exe')
    )
    foreach ($cand in $candidates) {
        if (Test-Path -LiteralPath $cand) {
            $ExecutablePath = $cand
            break
        }
    }
}

if (-not $ExecutablePath -or -not (Test-Path -LiteralPath $ExecutablePath)) {
    throw "Target executable not found at '$ExecutablePath'. Build release target first."
}

$fileItem = Get-Item -LiteralPath $ExecutablePath
Write-Output "Verifying Launcher PE: $($fileItem.FullName)"

# 1. File Size Check (<= 5,000,000 bytes)
$maxSize = 5000000
if ($fileItem.Length -gt $maxSize) {
    throw "Executable size ($($fileItem.Length) bytes) exceeds maximum allowable ($maxSize bytes)."
}
Write-Output "  [PASS] Size: $($fileItem.Length) bytes (<= $maxSize bytes)"

# 2. Native Version Info
$vi = $fileItem.VersionInfo
if ($vi.FileVersion -cne '1.0.0.0') {
    throw "FileVersion mismatch: expected '1.0.0.0', found '$($vi.FileVersion)'"
}
if ($vi.ProductVersion -cne '1.0.0.0') {
    throw "ProductVersion mismatch: expected '1.0.0.0', found '$($vi.ProductVersion)'"
}
if ($vi.ProductName -cne 'PatchTray Online Installer') {
    throw "ProductName mismatch: expected 'PatchTray Online Installer', found '$($vi.ProductName)'"
}
if ($vi.OriginalFilename -cne 'PatchTrayInstaller.exe') {
    throw "OriginalFilename mismatch: expected 'PatchTrayInstaller.exe', found '$($vi.OriginalFilename)'"
}
if ($vi.CompanyName -cne 'CyR1en') {
    throw "CompanyName mismatch: expected 'CyR1en', found '$($vi.CompanyName)'"
}
Write-Output "  [PASS] Native version resource: 1.0.0.0, ProductName: $($vi.ProductName)"

# Locate dumpbin.exe
$dumpbin = Find-Dumpbin
Write-Output "  Using dumpbin: $dumpbin"

# 3. GUI Subsystem & Basename-only PDB check
$headersOutput = & $dumpbin /headers $ExecutablePath
$headersText = $headersOutput -join "`n"

if ($headersText -notmatch 'subsystem\s*\(Windows GUI\)' -and $headersText -notmatch '2\s+subsystem\s+\(Windows GUI\)') {
    throw "PE Subsystem is not Windows GUI (/SUBSYSTEM:WINDOWS)."
}
Write-Output "  [PASS] Subsystem: Windows GUI"

# Check PDB reference in RSDS debug directory
$pdbMatches = [regex]::Matches($headersText, 'Format:\s*RSDS,\s*\{[0-9A-Fa-f\-]+\},\s*\d+,\s*([^\r\n]+)')
if ($pdbMatches.Count -gt 0) {
    $pdbPath = $pdbMatches[0].Groups[1].Value.Trim()
    if ($pdbPath.Contains('\') -or $pdbPath.Contains('/')) {
        throw "PDB reference is not basename-only: '$pdbPath'"
    }
    if ($pdbPath -cne 'PatchTrayInstaller.pdb') {
        throw "Unexpected PDB filename: expected 'PatchTrayInstaller.pdb', found '$pdbPath'"
    }
    Write-Output "  [PASS] PDB path is basename-only: $pdbPath"
} else {
    throw "RSDS debug directory with PDB reference not found in PE headers."
}

# 4. Dependent Load Flags 0x800
$loadConfigOutput = & $dumpbin /loadconfig $ExecutablePath
$loadConfigText = $loadConfigOutput -join "`n"
if ($loadConfigText -notmatch '0800\s+Dependent Load Flag' -and $loadConfigText -notmatch 'Dependent load flags\s+00000800') {
    throw "PE is missing /DEPENDENTLOADFLAG:0x800 (LOAD_LIBRARY_SEARCH_SYSTEM32)."
}
Write-Output "  [PASS] Dependent load flags: 0x800 (LOAD_LIBRARY_SEARCH_SYSTEM32)"

# 5. Import Verification (sole CreateProcessW from KERNEL32/KERNELBASE, reject ShellExecute*, WinExec, and dynamic CRT)
$importsOutput = & $dumpbin /imports $ExecutablePath
$importsText = $importsOutput -join "`n"

$forbiddenDlls = @('vcruntime', 'msvcr', 'ucrtbase', 'msvcp')
foreach ($dll in $forbiddenDlls) {
    if ($importsText -match "(?i)$dll[0-9a-z_]*\.dll") {
        throw "PE imports dynamic C/C++ runtime library: '$($Matches[0])'. Statically linked CRT (+crt-static) required."
    }
}

if ($importsText -notmatch '\bCreateProcessW\b') {
    throw "PE does not import required CreateProcessW symbol."
}

$kernelSections = [regex]::Matches($importsText, '(?ms)^\s*(KERNEL32\.dll|KERNELBASE\.dll)\s*$.*?(?=^\s*[a-zA-Z0-9_\-\.]+\.dll|\Z)')
$kernelImportsCreateProcess = $false
foreach ($match in $kernelSections) {
    if ($match.Value -match '\bCreateProcessW\b') {
        $kernelImportsCreateProcess = $true
        break
    }
}
if (-not $kernelImportsCreateProcess) {
    throw "CreateProcessW is not imported from KERNEL32.dll or KERNELBASE.dll."
}

$forbiddenExecutionSymbols = @(
    'ShellExecute', 'ShellExecuteA', 'ShellExecuteW', 'ShellExecuteEx', 'ShellExecuteExA', 'ShellExecuteExW',
    'WinExec', 'CreateProcessA', 'CreateProcessAsUserA', 'CreateProcessAsUserW',
    'CreateProcessWithLogonW', 'CreateProcessWithTokenW'
)
foreach ($sym in $forbiddenExecutionSymbols) {
    if ($importsText -match "\b$sym\b") {
        throw "PE imports forbidden process creation symbol: '$sym'."
    }
}
Write-Output "  [PASS] Import verification: sole CreateProcessW imported via KERNEL32/KERNELBASE, zero ShellExecute*/WinExec/CreateProcessA, zero dynamic CRT"

# 6. Embedded Manifest asInvoker
$peBytes = [System.IO.File]::ReadAllBytes($ExecutablePath)
$peText = [System.Text.Encoding]::UTF8.GetString($peBytes)
if ($peText -notmatch '<requestedExecutionLevel\s+level="asInvoker"\s+uiAccess="false"') {
    throw "Embedded manifest is missing '<requestedExecutionLevel level=""asInvoker"" uiAccess=""false""'."
}
if ($peText -notmatch '<assemblyIdentity\s+type="win32"\s+name="PatchTray\.Installer"') {
    throw "Embedded manifest is missing assemblyIdentity name='PatchTray.Installer'."
}
if ($peText -notmatch '<dpiAwareness[^>]*>PerMonitorV2</dpiAwareness>') {
    throw "Embedded manifest is missing PerMonitorV2 DPI awareness."
}
if ($peText -notmatch '<assemblyIdentity\s+type="win32"\s+name="Microsoft\.Windows\.Common-Controls"\s+version="6\.0\.0\.0"\s+processorArchitecture="amd64"') {
    throw "Embedded manifest is missing the x64 Common Controls v6 dependency."
}
Write-Output "  [PASS] Embedded manifest: asInvoker, PerMonitorV2, and Common Controls v6 verified"

# 7. Embedded Third-Party Notices RCDATA Verification
$extractorDefinition = @'
using System;
using System.Runtime.InteropServices;

public static class Win32ResourceHelper {
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    public static extern IntPtr LoadLibraryEx(string lpFileName, IntPtr hFile, uint dwFlags);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr FindResource(IntPtr hModule, IntPtr lpName, IntPtr lpType);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr LoadResource(IntPtr hModule, IntPtr hResInfo);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern IntPtr LockResource(IntPtr hResData);

    [DllImport("kernel32.dll", SetLastError = true)]
    public static extern uint SizeofResource(IntPtr hModule, IntPtr hResInfo);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool FreeLibrary(IntPtr hModule);

    public static byte[] ExtractRcData(string pePath, int resourceId) {
        IntPtr hModule = LoadLibraryEx(pePath, IntPtr.Zero, 0x00000002 | 0x00000020);
        if (hModule == IntPtr.Zero) {
            throw new Exception("LoadLibraryEx failed with error " + Marshal.GetLastWin32Error());
        }
        try {
            IntPtr RT_RCDATA = new IntPtr(10);
            IntPtr resId = new IntPtr(resourceId);
            IntPtr hResInfo = FindResource(hModule, resId, RT_RCDATA);
            if (hResInfo == IntPtr.Zero) {
                throw new Exception("FindResource for RCDATA " + resourceId + " failed with error " + Marshal.GetLastWin32Error());
            }
            uint size = SizeofResource(hModule, hResInfo);
            if (size == 0) {
                throw new Exception("SizeofResource returned 0");
            }
            IntPtr hResData = LoadResource(hModule, hResInfo);
            if (hResData == IntPtr.Zero) {
                throw new Exception("LoadResource failed with error " + Marshal.GetLastWin32Error());
            }
            IntPtr pData = LockResource(hResData);
            if (pData == IntPtr.Zero) {
                throw new Exception("LockResource failed");
            }
            byte[] bytes = new byte[size];
            Marshal.Copy(pData, bytes, 0, (int)size);
            return bytes;
        } finally {
            FreeLibrary(hModule);
        }
    }
}
'@

if (-not ([System.Management.Automation.PSTypeName]'Win32ResourceHelper').Type) {
    Add-Type -TypeDefinition $extractorDefinition
}

$extractedNotices = [Win32ResourceHelper]::ExtractRcData($fileItem.FullName, 1)
$noticesFile = Join-Path $repositoryRoot 'installer\launcher\resources\THIRD_PARTY_NOTICES.txt'
$expectedNotices = [System.IO.File]::ReadAllBytes($noticesFile)

if ($extractedNotices.Length -ne $expectedNotices.Length) {
    throw "Embedded RCDATA notices length mismatch: expected $($expectedNotices.Length) bytes, extracted $($extractedNotices.Length) bytes."
}
for ($i = 0; $i -lt $expectedNotices.Length; $i++) {
    if ($extractedNotices[$i] -ne $expectedNotices[$i]) {
        throw "Embedded RCDATA notices byte mismatch at offset $i (expected 0x$($expectedNotices[$i].ToString('X2')), got 0x$($extractedNotices[$i].ToString('X2')))."
    }
}
Write-Output "  [PASS] Embedded RCDATA resource 1: exact byte match ($($extractedNotices.Length) bytes) with THIRD_PARTY_NOTICES.txt"

Write-Output "All Launcher PE verification checks passed successfully."
