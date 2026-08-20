# PatchTray Launcher Verification Sentinel (`patchtray-installer-signed-sentinel`)

## Overview

The **PatchTray Launcher Verification Sentinel** is an inert, benign verification binary specifically designed for end-to-end launcher execution validation (Phase C verification). It is **not** an installer, contains no installation or update capabilities, does not enter the production dependency closure, and performs no installation, elevation, system file modifications, or persistent system configuration. Its operations are strictly limited to reading `challenge.txt`, attempting a `SetEvent` signal on the caller-supplied handle, and atomically writing `report.txt` in its working directory.

The source code in this repository (`installer/launcher/signed-sentinel`) is the authoritative definition of the sentinel binary.

## Security & Inertness Properties

The sentinel binary is strictly sandboxed by construction:
- **No Installation / Setup APIs**: Contains zero package installation, file extraction, or updater logic.
- **No Persistent System Configuration**: Inert with no registry, service, task scheduler, or persistence APIs; filesystem operations are strictly confined to reading `challenge.txt` and writing `report.txt` (via a temporary file) in the current working directory, and Win32 API calls are limited to the non-inheritable event signal test.
- **No Network Access**: Performs no network requests or socket creation.
- **No Subprocesses**: Performs no child process execution (`CreateProcess`, `ShellExecute`, `WinExec`, etc.).
- **No Elevation**: Configured with `asInvoker` requested execution level and `uiAccess="false"`.
- **Static CRT & Linker Hardening**: Statically linked against the C runtime (`+crt-static`), built with `/DEPENDENTLOADFLAG:0x800` (LOAD_LIBRARY_SEARCH_SYSTEM32), and embed-only manifest.
- **No Wall-Clock Timestamps / Machine Identifiers / Secrets**: Output report contains no timestamps, machine identifiers, credentials, or internal secrets; the only dynamic values are environment variable presence flags and echoing the caller-supplied verification nonce.

## Execution Contract

1. **CLI Arguments**: Accepts strictly zero additional command-line arguments (`argv0` only). Any extra arguments cause an immediate non-zero exit.
2. **Challenge Ingestion**: Obtains current working directory and reads `challenge.txt` in that directory (maximum 4096 bytes, strict UTF-8).
3. **Challenge Parsing**: Strictly parses:
   - `NONCE`: Exactly 64 lowercase hexadecimal ASCII characters (`[0-9a-f]{64}`).
   - `HANDLE`: Non-negative decimal integer representing a Win32 event handle.
   - Any missing, duplicate, or unrecognized fields cause an immediate non-zero exit.
4. **Handle Noninheritance Check**: Calls `kernel32!SetEvent` on the supplied handle to test handle inheritance properties without leaking or acquiring process privileges.
5. **Environment Capture**: Observes execution metadata:
   - `ARGV0`
   - `CWD`
   - `PATH`
   - `CUSTOM_TEST_VAR_PRESENT` / `CUSTOM_VAR_PRESENT`
   - `COR_ENABLE_PROFILING_PRESENT` / `PROFILER_PRESENT`
   - `SET_EVENT_SUCCEEDED`
   - `NONCE` / `CHALLENGE_NONCE`
   - `ENV_KEYS` (alphabetically sorted list of uppercase environment variable names)
6. **Atomic Report Write**: Writes `report.txt` atomically in the working directory via temporary file creation, synchronization, and atomic rename.

## Local Unsigned Build Instructions

To build the sentinel binary locally (unsigned):

```powershell
cargo build --manifest-path installer/launcher/Cargo.toml --package patchtray-installer-signed-sentinel --release --target x86_64-pc-windows-msvc
```

Expected binary output:
```
installer/launcher/target/x86_64-pc-windows-msvc/release/PatchTrayLauncherSentinel.exe
```

### Version Resource Specification
- **ProductVersion**: `0.5.6.0` (build component zero is mandatory)
- **FileVersion**: `0.5.6.0`
- **ProductName**: `PatchTray Launcher Verification Sentinel`
- **FileDescription**: `PatchTray Launcher Verification Sentinel`
- **OriginalFilename**: `PatchTrayLauncherSentinel.exe`
- **InternalName**: `PatchTrayLauncherSentinel`

## Signing Policy & Production Artifacts

- **Production Signing Pipeline**: The approved production-signed fixture is immutable; its source workflow was removed after the successful one-time ceremony.
- **Signing Sequence Constraint**: Authenticode signing must occur **before** minisign / updater hash signing because Authenticode injection mutates PE file bytes (specifically the PE checksum, certificate table directory entry, and security directory).
- **Prohibition on Historical Bundles**: Never use historical WiX Burn bundles or obsolete installer executables as verification sentinels. The Phase C verification sentinel must always be built from this exact minimal source package.

The completed handoff is preserved under `fixtures/`: the signed executable,
updater signature, and signing evidence must not be regenerated or modified.
