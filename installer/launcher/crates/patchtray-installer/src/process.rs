#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Secure process execution boundary and canonical environment block construction.
//!
//! Enforces canonical execution constraints for launching the verified installer bundle
//! via the sole `CreateProcessW` production boundary:
//! - Canonical Unicode environment allowlist strictly isolating the child from parent variables
//! - Restricted PATH overridden strictly to `<SystemRoot>\System32`
//! - Complete exclusion of profiling, runtime injection, and compatibility hooks
//! - Single-use `VerifiedPayload` capability consumption ensuring pre-handoff cleanup on failure
//! - Absolute path and argv0 validation rejecting controls, quotes, and switches
//! - Disarmed handle inheritance (`bInheritHandles = FALSE`)
//! - Immediate handle closure without blocking on installation lifecycle

use patchtray_installer_core::{
    AttemptId, FatalErrorCode, LauncherError, RedactedDiagnostic, VerifiedPayload,
};
use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(windows)]
use std::ffi::OsString;
#[cfg(windows)]
use std::os::windows::ffi::{OsStrExt, OsStringExt};

/// Authoritative canonical environment variable allowlist defined by spec section 11.1.
pub const CANONICAL_ALLOWLIST: [&str; 22] = [
    "ALLUSERSPROFILE",
    "APPDATA",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMSPEC",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "PATH",
    "PATHEXT",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "SYSTEMDRIVE",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERDOMAIN",
    "USERNAME",
    "USERPROFILE",
    "windir",
];

/// KnownFolder GUID for `ProgramData` / `ALLUSERSPROFILE`.
#[cfg(windows)]
const FOLDERID_PROGRAM_DATA: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x62AB5D82,
    data2: 0xFDC1,
    data3: 0x4DC3,
    data4: [0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49, 0x5D, 0x97],
};

/// KnownFolder GUID for `ProgramFiles`.
#[cfg(windows)]
const FOLDERID_PROGRAM_FILES: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x905E63B6,
    data2: 0xC1BF,
    data3: 0x494E,
    data4: [0xB2, 0x9C, 0x65, 0xB7, 0x32, 0xD3, 0xD2, 0x1A],
};

/// KnownFolder GUID for `ProgramFiles (x86)`.
#[cfg(windows)]
const FOLDERID_PROGRAM_FILES_X86: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x7C5A40EF,
    data2: 0xA0FB,
    data3: 0x4BFC,
    data4: [0x87, 0x4A, 0xC0, 0xF2, 0xE0, 0xB9, 0xFA, 0x8E],
};

/// KnownFolder GUID for `ProgramFiles (x64)`.
#[cfg(windows)]
const FOLDERID_PROGRAM_FILES_X64: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x6D809377,
    data2: 0x6AF0,
    data3: 0x444B,
    data4: [0x89, 0x57, 0xA3, 0x77, 0x3F, 0x02, 0x20, 0x0E],
};

/// KnownFolder GUID for `CommonProgramFiles`.
#[cfg(windows)]
const FOLDERID_PROGRAM_FILES_COMMON: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0xF7F1ED05,
    data2: 0x9F6D,
    data3: 0x47A2,
    data4: [0xAA, 0xAE, 0x29, 0xD3, 0x17, 0xC6, 0xF0, 0x66],
};

/// KnownFolder GUID for `CommonProgramFiles (x86)`.
#[cfg(windows)]
const FOLDERID_PROGRAM_FILES_COMMON_X86: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0xDE974D24,
    data2: 0xD9C6,
    data3: 0x4D3E,
    data4: [0xBF, 0x91, 0xF4, 0x45, 0x51, 0x20, 0xB9, 0x17],
};

/// KnownFolder GUID for `LocalAppData`.
#[cfg(windows)]
const FOLDERID_LOCAL_APP_DATA: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0xF1B32785,
    data2: 0x6FBA,
    data3: 0x4FCF,
    data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
};

/// KnownFolder GUID for `AppData` (Roaming).
#[cfg(windows)]
const FOLDERID_ROAMING_APP_DATA: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x3EB685DB,
    data2: 0x65F9,
    data3: 0x4CF6,
    data4: [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D],
};

/// KnownFolder GUID for `UserProfile`.
#[cfg(windows)]
const FOLDERID_PROFILE: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x5E6C858F,
    data2: 0x0E22,
    data3: 0x4760,
    data4: [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73],
};

/// Represents a successfully spawned installer child process.
///
/// Holds the operating system process ID. All process and thread handles
/// returned by `CreateProcessW` are closed immediately via RAII upon launch.
pub struct LaunchedProcess {
    process_id: u32,
}

impl LaunchedProcess {
    /// Returns the operating system process ID of the launched child process.
    pub const fn process_id(&self) -> u32 {
        self.process_id
    }
}

impl fmt::Debug for LaunchedProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchedProcess")
            .field("process_id", &"[redacted]")
            .finish()
    }
}

/// An immutable point-in-time snapshot of process launch attempt evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaunchAttemptSnapshot {
    attempt_id: AttemptId,
    capability_handoffs: u64,
    create_process_calls: u64,
    create_process_successes: u64,
}

impl LaunchAttemptSnapshot {
    /// Returns the opaque attempt correlation ID associated with this snapshot.
    pub const fn attempt_id(&self) -> AttemptId {
        self.attempt_id
    }

    /// Returns the number of capability handoffs recorded at the snapshot point.
    pub const fn capability_handoffs(&self) -> u64 {
        self.capability_handoffs
    }

    /// Returns the number of CreateProcess calls recorded at the snapshot point.
    pub const fn create_process_calls(&self) -> u64 {
        self.create_process_calls
    }

    /// Returns the number of CreateProcess successes recorded at the snapshot point.
    pub const fn create_process_successes(&self) -> u64 {
        self.create_process_successes
    }
}

/// Represents an execution boundary tracking attempt-level evidence and authorization for process launch.
///
/// Encapsulates per-attempt monotonic telemetry counters ([`capability_handoffs`], [`create_process_calls`],
/// [`create_process_successes`]) associated with an immutable [`AttemptId`]. This object is strictly non-Clone
/// and un-resettable, ensuring passive, tamper-resistant evidence capture across the launch lifecycle.
pub struct LaunchAttemptBoundary {
    attempt_id: AttemptId,
    capability_handoffs: AtomicU64,
    create_process_calls: AtomicU64,
    create_process_successes: AtomicU64,
}

impl LaunchAttemptBoundary {
    /// Creates a fresh per-attempt process execution boundary bound to the specified attempt ID.
    pub fn new(attempt_id: AttemptId) -> Self {
        Self {
            attempt_id,
            capability_handoffs: AtomicU64::new(0),
            create_process_calls: AtomicU64::new(0),
            create_process_successes: AtomicU64::new(0),
        }
    }

    /// Returns the opaque attempt correlation ID associated with this boundary.
    pub const fn attempt_id(&self) -> AttemptId {
        self.attempt_id
    }

    /// Returns the number of capability handoffs recorded on this boundary.
    pub fn capability_handoffs(&self) -> u64 {
        self.capability_handoffs.load(Ordering::SeqCst)
    }

    /// Returns the number of `CreateProcessW` invocations attempted through this boundary.
    pub fn create_process_calls(&self) -> u64 {
        self.create_process_calls.load(Ordering::SeqCst)
    }

    /// Returns the number of successful `CreateProcessW` invocations completed through this boundary.
    pub fn create_process_successes(&self) -> u64 {
        self.create_process_successes.load(Ordering::SeqCst)
    }

    /// Captures an immutable point-in-time snapshot of the boundary execution counters.
    pub fn snapshot(&self) -> LaunchAttemptSnapshot {
        LaunchAttemptSnapshot {
            attempt_id: self.attempt_id,
            capability_handoffs: self.capability_handoffs(),
            create_process_calls: self.create_process_calls(),
            create_process_successes: self.create_process_successes(),
        }
    }

    /// Launches the verified installer payload via the canonical `CreateProcessW` boundary.
    ///
    /// Consumes the single-use `VerifiedPayload` capability by value, holding it across the
    /// process creation call. If process creation succeeds, `complete_handoff_after_process_creation()`
    /// is invoked on the payload to disarm deletion, and the captured process ID is returned in
    /// [`LaunchedProcess`]. If process creation fails or pre-validation fails, the capability is
    /// dropped (preserving pre-handoff cleanup) and returns `FatalErrorCode::ProcessCreationFailed`
    /// with only a numeric Win32 error in a redacted diagnostic.
    pub fn launch_verified_payload(
        &self,
        mut payload: VerifiedPayload,
    ) -> Result<LaunchedProcess, LauncherError> {
        self.capability_handoffs.fetch_add(1, Ordering::SeqCst);

        let env_entries = build_canonical_environment().map_err(LauncherError::from_code)?;
        let env_block =
            serialize_environment_block(&env_entries).map_err(LauncherError::from_code)?;

        let pid =
            create_process_internal(self, payload.final_path(), payload.run_dir(), &env_block)?;

        payload.complete_handoff_after_process_creation();

        Ok(LaunchedProcess { process_id: pid })
    }
}

impl fmt::Debug for LaunchAttemptBoundary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchAttemptBoundary")
            .field("attempt_id", &self.attempt_id)
            .field("capability_handoffs", &self.capability_handoffs())
            .field("create_process_calls", &self.create_process_calls())
            .field("create_process_successes", &self.create_process_successes())
            .finish()
    }
}

/// Validates whether a path string represents a valid, non-empty, absolute Windows path.
pub fn is_valid_absolute_path_str(p: &str) -> bool {
    if p.is_empty()
        || p.chars()
            .any(|c| (c as u32) < 0x20 || c == '\x7F' || c == '\0')
    {
        return false;
    }
    let bytes = p.as_bytes();
    // Drive path: C:\ or C:/
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // UNC path: \\server\share
    if bytes.len() >= 3 && bytes[0] == b'\\' && bytes[1] == b'\\' && bytes[2] != b'\\' {
        return true;
    }
    false
}

/// Validates general string characters, rejecting controls, NULs, and empty values.
pub fn validate_string_characters(s: &str) -> Result<(), FatalErrorCode> {
    if s.is_empty()
        || s.chars()
            .any(|c| (c as u32) < 0x20 || c == '\x7F' || c == '\0')
    {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    Ok(())
}

/// Builds and validates the quoted argv0 string containing solely the payload path.
pub fn build_quoted_argv0(path_str: &str) -> Result<String, FatalErrorCode> {
    validate_string_characters(path_str)?;
    if path_str.contains('"') {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    if !is_valid_absolute_path_str(path_str) {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    Ok(format!("\"{path_str}\""))
}

/// Validates raw key-value environment pairs, enforces canonical allowlist membership,
/// dedupes case-insensitively, and sorts the result case-insensitively.
pub fn validate_and_sort_environment(
    entries: Vec<(String, String)>,
) -> Result<Vec<(String, String)>, FatalErrorCode> {
    let mut seen_keys = HashSet::new();
    let mut validated = Vec::with_capacity(entries.len());

    for (k, v) in entries {
        let upper_k = k.to_ascii_uppercase();
        if !CANONICAL_ALLOWLIST
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(&k))
        {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }
        if !seen_keys.insert(upper_k.clone()) {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }
        if k.is_empty()
            || k.contains('=')
            || k.chars()
                .any(|c| (c as u32) < 0x20 || c == '\x7F' || c == '\0')
        {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }
        validate_string_characters(&v)?;

        match upper_k.as_str() {
            "SYSTEMROOT"
            | "WINDIR"
            | "ALLUSERSPROFILE"
            | "PROGRAMDATA"
            | "PROGRAMFILES"
            | "PROGRAMFILES(X86)"
            | "PROGRAMW6432"
            | "COMMONPROGRAMFILES"
            | "COMMONPROGRAMFILES(X86)"
            | "LOCALAPPDATA"
            | "APPDATA"
            | "USERPROFILE"
            | "TEMP"
            | "TMP"
            | "COMSPEC"
            | "PATH" => {
                if !is_valid_absolute_path_str(&v) {
                    return Err(FatalErrorCode::ProcessCreationFailed);
                }
            }
            "SYSTEMDRIVE" => {
                let b = v.as_bytes();
                if !(b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
                    return Err(FatalErrorCode::ProcessCreationFailed);
                }
            }
            "HOMEDRIVE" => {
                let b = v.as_bytes();
                if !(is_valid_absolute_path_str(&v)
                    || b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
                {
                    return Err(FatalErrorCode::ProcessCreationFailed);
                }
            }
            "HOMEPATH" => {
                if !(v.starts_with('\\') || v.starts_with('/')) {
                    return Err(FatalErrorCode::ProcessCreationFailed);
                }
            }
            "PATHEXT" | "USERNAME" | "USERDOMAIN" => {}
            _ => return Err(FatalErrorCode::ProcessCreationFailed),
        }

        let canonical_key = CANONICAL_ALLOWLIST
            .iter()
            .find(|allowed| allowed.eq_ignore_ascii_case(&k))
            .copied()
            .unwrap_or(&k);

        validated.push((canonical_key.to_string(), v));
    }

    if validated.len() != CANONICAL_ALLOWLIST.len() {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }

    validated.sort_by_key(|a| a.0.to_ascii_uppercase());

    Ok(validated)
}

/// Serializes sorted environment key-value pairs into a double-NUL terminated UTF-16 block.
pub fn serialize_environment_block(
    entries: &[(String, String)],
) -> Result<Vec<u16>, FatalErrorCode> {
    let mut block: Vec<u16> = Vec::new();
    for (k, v) in entries {
        let entry_str = format!("{k}={v}");
        for ch in entry_str.encode_utf16() {
            block.push(ch);
        }
        block.push(0);
    }
    block.push(0);

    if block.len() > 32767 {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    Ok(block)
}

#[cfg(windows)]
fn get_system_root() -> Result<String, FatalErrorCode> {
    use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buf = [0u16; 32768];
    let len = unsafe { GetSystemWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 || len as usize >= buf.len() {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    let slice = &buf[..len as usize];
    let path = PathBufFromWide(slice)?;
    if !is_valid_absolute_path_str(&path) {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    Ok(path)
}

#[cfg(windows)]
fn get_known_folder(folder_id: &windows_sys::core::GUID) -> Result<String, FatalErrorCode> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

    let mut path_ptr: *mut u16 = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(folder_id, 0, std::ptr::null_mut(), &mut path_ptr) };
    if hr < 0 || path_ptr.is_null() {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    struct CoMemGuard(*mut u16);
    impl Drop for CoMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(self.0 as *mut std::ffi::c_void) };
            }
        }
    }
    let _guard = CoMemGuard(path_ptr);
    let mut len = 0;
    let mut found_nul = false;
    unsafe {
        for i in 0..=32767 {
            if *path_ptr.add(i) == 0 {
                len = i;
                found_nul = true;
                break;
            }
        }
        if !found_nul || len == 0 {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }
        let slice = std::slice::from_raw_parts(path_ptr, len);
        let s = PathBufFromWide(slice)?;
        if !is_valid_absolute_path_str(&s) {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }
        Ok(s)
    }
}

#[cfg(windows)]
fn get_env_var(name: &str) -> Option<String> {
    use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
    let wide_name: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = [0u16; 32768];
    let len =
        unsafe { GetEnvironmentVariableW(wide_name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 || len as usize >= buf.len() {
        return None;
    }
    PathBufFromWide(&buf[..len as usize]).ok()
}

#[cfg(windows)]
fn get_env_var_path(name: &str) -> Result<String, FatalErrorCode> {
    let s = get_env_var(name).ok_or(FatalErrorCode::ProcessCreationFailed)?;
    if !is_valid_absolute_path_str(&s) {
        return Err(FatalErrorCode::ProcessCreationFailed);
    }
    Ok(s)
}

#[cfg(windows)]
#[allow(non_snake_case)]
fn PathBufFromWide(wide: &[u16]) -> Result<String, FatalErrorCode> {
    let os_str = OsString::from_wide(wide);
    os_str
        .into_string()
        .map_err(|_| FatalErrorCode::ProcessCreationFailed)
}

/// Builds the canonical environment from live Windows system APIs and validated variables.
pub fn build_canonical_environment() -> Result<Vec<(String, String)>, FatalErrorCode> {
    #[cfg(windows)]
    {
        // 1. Resolve SystemRoot from Windows system API
        let system_root = get_system_root()?;

        // 2. Derive SYSTEMDRIVE from trusted SystemRoot
        let system_drive = if system_root.len() >= 2 && system_root.as_bytes()[1] == b':' {
            format!(
                "{}:",
                system_root.chars().next().unwrap().to_ascii_uppercase()
            )
        } else {
            return Err(FatalErrorCode::ProcessCreationFailed);
        };

        // 3. Force PATH to <SystemRoot>\System32
        let path_val = format!("{system_root}\\System32");
        if !is_valid_absolute_path_str(&path_val) {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }

        // 4. Derive COMSPEC from trusted SystemRoot
        let comspec_val = format!("{system_root}\\System32\\cmd.exe");
        if !is_valid_absolute_path_str(&comspec_val) {
            return Err(FatalErrorCode::ProcessCreationFailed);
        }

        // 5. Resolve Known Folders
        let program_data = get_known_folder(&FOLDERID_PROGRAM_DATA)?;
        let all_users_profile = program_data.clone();

        let program_files = get_known_folder(&FOLDERID_PROGRAM_FILES)?;

        let program_files_x86 = get_known_folder(&FOLDERID_PROGRAM_FILES_X86)?;

        let program_w6432 =
            get_known_folder(&FOLDERID_PROGRAM_FILES_X64).unwrap_or_else(|_| program_files.clone());

        let common_program_files = get_known_folder(&FOLDERID_PROGRAM_FILES_COMMON)?;

        let common_program_files_x86 = get_known_folder(&FOLDERID_PROGRAM_FILES_COMMON_X86)?;

        let local_app_data = get_known_folder(&FOLDERID_LOCAL_APP_DATA)?;

        let app_data = get_known_folder(&FOLDERID_ROAMING_APP_DATA)?;

        let user_profile = get_known_folder(&FOLDERID_PROFILE)?;

        // 6. Identity & Temp variables
        let username = get_env_var("USERNAME").ok_or(FatalErrorCode::ProcessCreationFailed)?;
        let userdomain = get_env_var("USERDOMAIN").ok_or(FatalErrorCode::ProcessCreationFailed)?;
        let homedrive = get_env_var("HOMEDRIVE").unwrap_or_else(|| system_drive.clone());
        let homepath = get_env_var("HOMEPATH").unwrap_or_else(|| {
            if user_profile.len() >= 2 && user_profile.as_bytes()[1] == b':' {
                user_profile[2..].to_string()
            } else {
                "\\Users".to_string()
            }
        });
        let temp_val = get_env_var_path("TEMP")
            .or_else(|_| get_env_var_path("TMP"))
            .or_else(|_| Ok(format!("{local_app_data}\\Temp")))?;
        let tmp_val = get_env_var_path("TMP").or_else(|_| Ok(temp_val.clone()))?;
        let pathext = get_env_var("PATHEXT")
            .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".to_string());

        let raw_entries = vec![
            ("ALLUSERSPROFILE".to_string(), all_users_profile),
            ("APPDATA".to_string(), app_data),
            ("COMMONPROGRAMFILES".to_string(), common_program_files),
            (
                "COMMONPROGRAMFILES(X86)".to_string(),
                common_program_files_x86,
            ),
            ("COMSPEC".to_string(), comspec_val),
            ("HOMEDRIVE".to_string(), homedrive),
            ("HOMEPATH".to_string(), homepath),
            ("LOCALAPPDATA".to_string(), local_app_data),
            ("PATH".to_string(), path_val),
            ("PATHEXT".to_string(), pathext),
            ("PROGRAMDATA".to_string(), program_data),
            ("PROGRAMFILES".to_string(), program_files),
            ("PROGRAMFILES(X86)".to_string(), program_files_x86),
            ("PROGRAMW6432".to_string(), program_w6432),
            ("SYSTEMDRIVE".to_string(), system_drive),
            ("SystemRoot".to_string(), system_root.clone()),
            ("TEMP".to_string(), temp_val),
            ("TMP".to_string(), tmp_val),
            ("USERDOMAIN".to_string(), userdomain),
            ("USERNAME".to_string(), username),
            ("USERPROFILE".to_string(), user_profile),
            ("windir".to_string(), system_root),
        ];

        validate_and_sort_environment(raw_entries)
    }
    #[cfg(not(windows))]
    {
        Err(FatalErrorCode::ProcessCreationFailed)
    }
}

/// Internal execution helper performing the sole production `CreateProcessW` call.
#[cfg(windows)]
fn create_process_internal(
    boundary: &LaunchAttemptBoundary,
    app_path: &Path,
    run_dir: &Path,
    env_block: &[u16],
) -> Result<u32, LauncherError> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let app_path_str = app_path
        .to_str()
        .ok_or_else(|| LauncherError::from_code(FatalErrorCode::ProcessCreationFailed))?;
    if !is_valid_absolute_path_str(app_path_str) {
        return Err(LauncherError::from_code(
            FatalErrorCode::ProcessCreationFailed,
        ));
    }

    let run_dir_str = run_dir
        .to_str()
        .ok_or_else(|| LauncherError::from_code(FatalErrorCode::ProcessCreationFailed))?;
    if !is_valid_absolute_path_str(run_dir_str) {
        return Err(LauncherError::from_code(
            FatalErrorCode::ProcessCreationFailed,
        ));
    }

    let argv0 = build_quoted_argv0(app_path_str).map_err(LauncherError::from_code)?;

    let app_name_u16: Vec<u16> = app_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut cmd_line_u16: Vec<u16> = argv0.encode_utf16().chain(std::iter::once(0)).collect();
    let run_dir_u16: Vec<u16> = run_dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;

    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    boundary.create_process_calls.fetch_add(1, Ordering::SeqCst);

    let success = unsafe {
        CreateProcessW(
            app_name_u16.as_ptr(),
            cmd_line_u16.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            env_block.as_ptr() as *const std::ffi::c_void,
            run_dir_u16.as_ptr(),
            &si,
            &mut pi,
        )
    };

    if success == 0 {
        let err = unsafe { GetLastError() };
        return Err(LauncherError::new(
            FatalErrorCode::ProcessCreationFailed,
            Some(RedactedDiagnostic::new(&err.to_string())),
        ));
    }

    boundary
        .create_process_successes
        .fetch_add(1, Ordering::SeqCst);

    let pid = pi.dwProcessId;

    // Immediately close child process and thread handles
    if !pi.hProcess.is_null() && pi.hProcess != INVALID_HANDLE_VALUE {
        unsafe { CloseHandle(pi.hProcess) };
    }
    if !pi.hThread.is_null() && pi.hThread != INVALID_HANDLE_VALUE {
        unsafe { CloseHandle(pi.hThread) };
    }

    Ok(pid)
}

#[cfg(not(windows))]
fn create_process_internal(
    boundary: &LaunchAttemptBoundary,
    _app_path: &Path,
    _run_dir: &Path,
    _env_block: &[u16],
) -> Result<u32, LauncherError> {
    let _ = boundary;
    Err(LauncherError::from_code(
        FatalErrorCode::ProcessCreationFailed,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exact_allowlist_contents() {
        assert_eq!(CANONICAL_ALLOWLIST.len(), 22);
        let expected = [
            "ALLUSERSPROFILE",
            "APPDATA",
            "COMMONPROGRAMFILES",
            "COMMONPROGRAMFILES(X86)",
            "COMSPEC",
            "HOMEDRIVE",
            "HOMEPATH",
            "LOCALAPPDATA",
            "PATH",
            "PATHEXT",
            "PROGRAMDATA",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "PROGRAMW6432",
            "SYSTEMDRIVE",
            "SystemRoot",
            "TEMP",
            "TMP",
            "USERDOMAIN",
            "USERNAME",
            "USERPROFILE",
            "windir",
        ];
        for var in expected {
            assert!(
                CANONICAL_ALLOWLIST.contains(&var),
                "Allowlist must contain {var}"
            );
        }
    }

    #[test]
    fn test_case_insensitive_sort_and_dedup() {
        let valid_entries = vec![
            ("SystemRoot".to_string(), r"C:\Windows".to_string()),
            ("systemdrive".to_string(), "C:".to_string()),
            ("ALLUSERSPROFILE".to_string(), r"C:\ProgramData".to_string()),
            ("PROGRAMDATA".to_string(), r"C:\ProgramData".to_string()),
            ("programfiles".to_string(), r"C:\Program Files".to_string()),
            (
                "programfiles(x86)".to_string(),
                r"C:\Program Files (x86)".to_string(),
            ),
            ("PROGRAMW6432".to_string(), r"C:\Program Files".to_string()),
            (
                "COMMONPROGRAMFILES".to_string(),
                r"C:\Program Files\Common Files".to_string(),
            ),
            (
                "COMMONPROGRAMFILES(X86)".to_string(),
                r"C:\Program Files (x86)\Common Files".to_string(),
            ),
            (
                "LOCALAPPDATA".to_string(),
                r"C:\Users\test\AppData\Local".to_string(),
            ),
            (
                "APPDATA".to_string(),
                r"C:\Users\test\AppData\Roaming".to_string(),
            ),
            ("USERPROFILE".to_string(), r"C:\Users\test".to_string()),
            ("USERNAME".to_string(), "test".to_string()),
            ("USERDOMAIN".to_string(), "DOMAIN".to_string()),
            ("HOMEDRIVE".to_string(), "C:".to_string()),
            ("HOMEPATH".to_string(), r"\Users\test".to_string()),
            ("TEMP".to_string(), r"C:\Temp".to_string()),
            ("TMP".to_string(), r"C:\Temp".to_string()),
            (
                "COMSPEC".to_string(),
                r"C:\Windows\System32\cmd.exe".to_string(),
            ),
            ("PATHEXT".to_string(), ".COM;.EXE".to_string()),
            ("PATH".to_string(), r"C:\Windows\System32".to_string()),
            ("windir".to_string(), r"C:\Windows".to_string()),
        ];

        let sorted = validate_and_sort_environment(valid_entries).expect("valid environment");
        assert_eq!(sorted.len(), 22);
        assert_eq!(sorted[0].0, "ALLUSERSPROFILE");
        assert_eq!(sorted[1].0, "APPDATA");
        assert_eq!(sorted[8].0, "PATH");
        assert_eq!(sorted[9].0, "PATHEXT");
        assert_eq!(sorted[20].0, "USERPROFILE");
        assert_eq!(sorted[21].0, "windir");

        // Duplicate rejection
        let mut dup_entries = sorted.clone();
        dup_entries.push(("path".to_string(), r"C:\Windows\System32".to_string()));
        assert_eq!(
            validate_and_sort_environment(dup_entries).unwrap_err(),
            FatalErrorCode::ProcessCreationFailed
        );
    }

    #[test]
    fn test_explicit_exclusions_rejected() {
        let excluded_vars = [
            "COR_PROFILER",
            "CORECLR_PROFILER",
            "COR_ENABLE_PROFILING",
            "CORECLR_ENABLE_PROFILING",
            "DOTNET_STARTUP_HOOKS",
            "PYTHONPATH",
            "NODE_OPTIONS",
            "PERL5LIB",
            "__COMPAT_LAYER",
            "CUSTOM_VAR",
        ];

        for excluded in excluded_vars {
            let entries = vec![(excluded.to_string(), "malicious_value".to_string())];
            let err = validate_and_sort_environment(entries).unwrap_err();
            assert_eq!(err, FatalErrorCode::ProcessCreationFailed);
        }
    }

    #[test]
    fn test_invalid_controls_and_nuls_rejected() {
        assert!(validate_string_characters("valid_string").is_ok());
        assert!(validate_string_characters("has\0nul").is_err());
        assert!(validate_string_characters("has\rnewline").is_err());
        assert!(validate_string_characters("has\nnewline").is_err());
        assert!(validate_string_characters("has\x01ctrl").is_err());
        assert!(validate_string_characters("").is_err());
    }

    #[test]
    fn test_relative_paths_rejected() {
        assert!(!is_valid_absolute_path_str("relative/path"));
        assert!(!is_valid_absolute_path_str(r"relative\path"));
        assert!(!is_valid_absolute_path_str(""));
        assert!(is_valid_absolute_path_str(r"C:\Windows\System32"));
        assert!(is_valid_absolute_path_str(r"\\server\share\file"));
    }

    #[test]
    fn test_exact_argv0_quoting() {
        let quoted = build_quoted_argv0(r"C:\Program Files\Installer.exe").unwrap();
        assert_eq!(quoted, r#""C:\Program Files\Installer.exe""#);

        // Reject quotes inside path
        assert!(build_quoted_argv0(r#"C:\Path"With"Quotes\app.exe"#).is_err());
        // Reject relative paths
        assert!(build_quoted_argv0(r"relative\app.exe").is_err());
    }

    #[test]
    fn test_double_nul_block_serialization() {
        let entries = vec![
            ("PATH".to_string(), r"C:\Windows\System32".to_string()),
            ("SystemRoot".to_string(), r"C:\Windows".to_string()),
        ];
        let block = serialize_environment_block(&entries).expect("serialized block");
        let decoded = String::from_utf16(&block).unwrap();
        let parts: Vec<&str> = decoded.split('\0').collect();
        assert_eq!(parts[0], r"PATH=C:\Windows\System32");
        assert_eq!(parts[1], r"SystemRoot=C:\Windows");
        assert_eq!(parts[2], ""); // Double NUL terminator
    }

    #[test]
    fn test_boundary_initial_state_and_snapshot() {
        let attempt_id = AttemptId::generate().expect("generate attempt ID");
        let boundary = LaunchAttemptBoundary::new(attempt_id);

        assert_eq!(boundary.attempt_id(), attempt_id);
        assert_eq!(boundary.capability_handoffs(), 0);
        assert_eq!(boundary.create_process_calls(), 0);
        assert_eq!(boundary.create_process_successes(), 0);

        let snap = boundary.snapshot();
        assert_eq!(snap.attempt_id(), attempt_id);
        assert_eq!(snap.capability_handoffs(), 0);
        assert_eq!(snap.create_process_calls(), 0);
        assert_eq!(snap.create_process_successes(), 0);
    }

    #[test]
    fn test_boundary_debug_formatting() {
        let attempt_id = AttemptId::generate().expect("generate attempt ID");
        let boundary = LaunchAttemptBoundary::new(attempt_id);
        let debug_str = format!("{boundary:?}");

        assert!(debug_str.contains("LaunchAttemptBoundary"));
        assert!(debug_str.contains(&attempt_id.to_hex()));
        assert!(debug_str.contains("capability_handoffs: 0"));
        assert!(debug_str.contains("create_process_calls: 0"));
        assert!(debug_str.contains("create_process_successes: 0"));

        let snap = boundary.snapshot();
        let snap_debug_str = format!("{snap:?}");
        assert!(snap_debug_str.contains("LaunchAttemptSnapshot"));
        assert!(snap_debug_str.contains(&attempt_id.to_hex()));
        assert!(snap_debug_str.contains("capability_handoffs: 0"));
        assert!(snap_debug_str.contains("create_process_calls: 0"));
        assert!(snap_debug_str.contains("create_process_successes: 0"));
    }

    #[test]
    fn test_launched_process_debug_redacted() {
        let proc = LaunchedProcess { process_id: 12345 };
        assert_eq!(proc.process_id(), 12345);
        let debug_str = format!("{proc:?}");
        assert!(
            !debug_str.contains("12345"),
            "LaunchedProcess debug output must redact process ID"
        );
        assert!(debug_str.contains("[redacted]"));
    }

    /// Calibrates child process execution, handle inheritance isolation, file sharing transitions,
    /// and canonical environment construction using a dynamically compiled sentinel binary.
    ///
    /// # Direct Helper Calibration vs Signed Capability Control
    ///
    /// NOTE: Direct invocation of `create_process_internal` is a low-level calibration test
    /// validating OS process creation semantics, file sharing transitions (A -> B -> C), and environment
    /// isolation. Because it directly exercises the internal helper rather than the high-level
    /// `LaunchAttemptBoundary::launch_verified_payload` method, it records zero capability handoffs
    /// (`capability_handoffs = 0`). This calibration is NOT the production-signed capability positive
    /// control (which requires a cryptographically signed payload bundle and produces a 1/1/1 snapshot).
    #[cfg(windows)]
    #[test]
    fn test_child_execution_contract_with_sentinel() {
        use std::fs;
        use std::process::Command;
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
            WAIT_OBJECT_0, WAIT_TIMEOUT,
        };
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FileIdInfo, GetFileInformationByHandleEx, ReOpenFile, DELETE,
            FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::Threading::{
            CreateEventW, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_SYNCHRONIZE,
        };

        struct EnvVarGuard {
            saved: Vec<(String, Option<String>)>,
        }

        impl EnvVarGuard {
            fn new(keys: &[&str]) -> Self {
                let mut saved = Vec::new();
                for &k in keys {
                    saved.push((k.to_string(), std::env::var(k).ok()));
                }
                Self { saved }
            }
        }

        impl Drop for EnvVarGuard {
            fn drop(&mut self) {
                for (k, val) in &self.saved {
                    match val {
                        Some(v) => std::env::set_var(k, v),
                        None => std::env::remove_var(k),
                    }
                }
            }
        }

        struct TempDirGuard {
            path: std::path::PathBuf,
        }

        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }

        struct HandleGuard(windows_sys::Win32::Foundation::HANDLE);

        impl Drop for HandleGuard {
            fn drop(&mut self) {
                if !self.0.is_null()
                    && self.0 != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
                {
                    unsafe { CloseHandle(self.0) };
                }
            }
        }

        // Preserve and restore any parent environment variables mutated by the test
        let _env_guard = EnvVarGuard::new(&["CUSTOM_TEST_VAR", "COR_ENABLE_PROFILING"]);
        std::env::set_var("CUSTOM_TEST_VAR", "leaked_secret");
        std::env::set_var("COR_ENABLE_PROFILING", "1");

        // 1. Build canonical environment
        let env_entries = build_canonical_environment().expect("build canonical environment");
        let env_block = serialize_environment_block(&env_entries).expect("serialize env block");

        // 2. Set up test temp run dir with unique timestamp + PID
        let unique_id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir =
            std::env::temp_dir().join(format!("pti_test_{}_{}", std::process::id(), unique_id));
        fs::create_dir_all(&temp_dir).expect("create temp dir");
        let _dir_guard = TempDirGuard {
            path: temp_dir.clone(),
        };

        // Generate a fresh random per-run challenge nonce observed from the child without args or env pollution
        let nonce_attempt = AttemptId::generate().expect("generate challenge nonce ID");
        let challenge_nonce = format!("nonce-challenge-{}", nonce_attempt.to_hex());
        let challenge_file = temp_dir.join("challenge.txt");
        fs::write(&challenge_file, &challenge_nonce).expect("write challenge nonce file");

        let sentinel_src = temp_dir.join("sentinel.rs");
        let sentinel_exe = temp_dir.join("sentinel.exe");
        let report_file = temp_dir.join("report.txt");

        // Create an inheritable manual-reset event, initially nonsignaled in the parent process
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1, // TRUE - marked inheritable
        };
        let parent_event = unsafe { CreateEventW(&sa, 1, 0, std::ptr::null()) };
        assert!(!parent_event.is_null());
        let _event_guard = HandleGuard(parent_event);
        let handle_val = parent_event as usize;

        // Raw template with __HANDLE_VALUE__ substitution (avoids format! macro colliding with child code)
        let sentinel_template = r#"
use std::fs::File;
use std::io::Write;

#[link(name = "kernel32")]
extern "system" {
    fn SetEvent(hEvent: *mut std::ffi::c_void) -> i32;
}

fn main() {
    let cwd = std::env::current_dir().unwrap().to_string_lossy().to_string();
    let args: Vec<String> = std::env::args().collect();
    let vars: std::collections::BTreeMap<String, String> = std::env::vars().collect();

    let set_event_succeeded = unsafe {
        SetEvent(__HANDLE_VALUE__ as *mut std::ffi::c_void) != 0
    };

    let mut env_keys: Vec<String> = vars.keys().map(|k| k.to_ascii_uppercase()).collect();
    env_keys.sort();

    let path_val = vars
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let windir_val = vars
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("windir"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let custom_var_present = vars.keys().any(|k| k.eq_ignore_ascii_case("CUSTOM_TEST_VAR"));
    let profiler_present = vars.keys().any(|k| k.eq_ignore_ascii_case("COR_ENABLE_PROFILING"));
    let challenge_val = std::fs::read_to_string("challenge.txt").unwrap_or_default();

    let mut lines = Vec::new();
    lines.push(format!("CWD={cwd}"));
    lines.push(format!("ARGV_COUNT={}", args.len()));
    if let Some(a0) = args.first() {
        lines.push(format!("ARGV0={a0}"));
    }
    lines.push(format!("PATH={path_val}"));
    lines.push(format!("WINDIR={windir_val}"));
    lines.push(format!("CUSTOM_VAR_PRESENT={custom_var_present}"));
    lines.push(format!("PROFILER_PRESENT={profiler_present}"));
    lines.push(format!("SET_EVENT_SUCCEEDED={set_event_succeeded}"));
    lines.push(format!("CHALLENGE={challenge_val}"));
    lines.push(format!("ENV_KEYS={}", env_keys.join(",")));

    let mut f = File::create("report.txt").unwrap();
    f.write_all(lines.join("\n").as_bytes()).unwrap();
}
"#;

        let sentinel_code = sentinel_template.replace("__HANDLE_VALUE__", &handle_val.to_string());
        fs::write(&sentinel_src, sentinel_code).expect("write sentinel source");

        // Compile sentinel with rustc
        let compile_status = Command::new("rustc")
            .arg(&sentinel_src)
            .arg("-o")
            .arg(&sentinel_exe)
            .status()
            .expect("compile sentinel");
        assert!(compile_status.success(), "rustc compilation succeeded");

        // 3. Sharing transition evidence:
        // Step A: Retain A-style handle (GENERIC_READ | GENERIC_WRITE | DELETE, share READ)
        let attempt_a = AttemptId::generate().expect("generate attempt ID A");
        let boundary_a = LaunchAttemptBoundary::new(attempt_a);
        assert_eq!(boundary_a.attempt_id(), attempt_a);
        assert_eq!(boundary_a.capability_handoffs(), 0);
        assert_eq!(boundary_a.create_process_calls(), 0);
        assert_eq!(boundary_a.create_process_successes(), 0);

        let wide_exe: Vec<u16> = sentinel_exe
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let handle_a = unsafe {
            CreateFileW(
                wide_exe.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(
            handle_a, INVALID_HANDLE_VALUE,
            "Opening A-style handle must succeed"
        );
        let mut guard_a = Some(HandleGuard(handle_a));

        // Assert process creation fails with ProcessCreationFailed while A is retained and no report is created
        let fail_res = create_process_internal(&boundary_a, &sentinel_exe, &temp_dir, &env_block);
        assert!(
            fail_res.is_err(),
            "create_process_internal must fail while A-style handle is retained"
        );
        let fail_err = fail_res.unwrap_err();
        assert_eq!(
            fail_err.code(),
            FatalErrorCode::ProcessCreationFailed,
            "Error code must be ProcessCreationFailed"
        );
        assert!(
            !report_file.exists(),
            "No sentinel report must exist on failed process creation"
        );

        let snap_a = boundary_a.snapshot();
        assert_eq!(snap_a.attempt_id(), attempt_a);
        assert_eq!(
            snap_a.capability_handoffs(),
            0,
            "Direct helper invocation must record 0 capability handoffs"
        );
        assert_eq!(
            snap_a.create_process_calls(),
            1,
            "Failed invocation must record 1 CreateProcess call"
        );
        assert_eq!(
            snap_a.create_process_successes(),
            0,
            "Failed invocation must record 0 CreateProcess successes"
        );

        // Step B: Transition A -> B via ReOpenFile (GENERIC_READ, share READ|WRITE|DELETE)
        let raw_a = guard_a.as_ref().unwrap().0;
        let handle_b = unsafe {
            ReOpenFile(
                raw_a,
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_OPEN_REPARSE_POINT,
            )
        };
        assert_ne!(
            handle_b, INVALID_HANDLE_VALUE,
            "ReOpenFile A->B must succeed"
        );
        let mut guard_b = Some(HandleGuard(handle_b));

        // Verify FileId equality between A and B
        let mut info_a: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let info_a_ok = unsafe {
            GetFileInformationByHandleEx(
                raw_a,
                FileIdInfo,
                &mut info_a as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        assert_ne!(
            info_a_ok,
            0,
            "GetFileInformationByHandleEx on A must succeed: error {}",
            unsafe { GetLastError() }
        );

        let raw_b = guard_b.as_ref().unwrap().0;
        let mut info_b: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let info_b_ok = unsafe {
            GetFileInformationByHandleEx(
                raw_b,
                FileIdInfo,
                &mut info_b as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        assert_ne!(
            info_b_ok,
            0,
            "GetFileInformationByHandleEx on B must succeed: error {}",
            unsafe { GetLastError() }
        );

        assert_eq!(
            info_a.VolumeSerialNumber, info_b.VolumeSerialNumber,
            "Volume serial number must match between A and B"
        );
        assert_eq!(
            info_a.FileId.Identifier, info_b.FileId.Identifier,
            "FileId identifier must match between A and B"
        );

        // Close handle A
        drop(guard_a.take());

        // Step C: Transition B -> C via ReOpenFile (GENERIC_READ | DELETE, share READ)
        let handle_c = unsafe {
            ReOpenFile(
                raw_b,
                GENERIC_READ | DELETE,
                FILE_SHARE_READ,
                FILE_FLAG_OPEN_REPARSE_POINT,
            )
        };
        assert_ne!(
            handle_c, INVALID_HANDLE_VALUE,
            "ReOpenFile B->C must succeed"
        );
        let guard_c = HandleGuard(handle_c);

        // Verify FileId equality between B and C
        let mut info_c: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let info_c_ok = unsafe {
            GetFileInformationByHandleEx(
                guard_c.0,
                FileIdInfo,
                &mut info_c as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        assert_ne!(
            info_c_ok,
            0,
            "GetFileInformationByHandleEx on C must succeed: error {}",
            unsafe { GetLastError() }
        );

        assert_eq!(
            info_b.VolumeSerialNumber, info_c.VolumeSerialNumber,
            "Volume serial number must match between B and C"
        );
        assert_eq!(
            info_b.FileId.Identifier, info_c.FileId.Identifier,
            "FileId identifier must match between B and C"
        );

        // Close handle B
        drop(guard_b.take());

        // Retain C and call the sole production CreateProcessW boundary with a fresh boundary
        let attempt_c = AttemptId::generate().expect("generate attempt ID C");
        let boundary_c = LaunchAttemptBoundary::new(attempt_c);
        assert_eq!(boundary_c.attempt_id(), attempt_c);
        assert_eq!(boundary_c.capability_handoffs(), 0);
        assert_eq!(boundary_c.create_process_calls(), 0);
        assert_eq!(boundary_c.create_process_successes(), 0);

        let pid = create_process_internal(&boundary_c, &sentinel_exe, &temp_dir, &env_block)
            .expect("create_process_internal must succeed with C retained");

        let snap_c = boundary_c.snapshot();
        assert_eq!(snap_c.attempt_id(), attempt_c);
        assert_eq!(
            snap_c.capability_handoffs(),
            0,
            "Direct helper invocation must record 0 capability handoffs (direct calibration, not signed capability positive control)"
        );
        assert_eq!(
            snap_c.create_process_calls(),
            1,
            "Successful invocation must record 1 CreateProcess call"
        );
        assert_eq!(
            snap_c.create_process_successes(),
            1,
            "Successful invocation must record 1 CreateProcess success"
        );

        // Wait for child to complete within 10s via OpenProcess
        let child_proc = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if !child_proc.is_null() {
            let wait_res = unsafe { WaitForSingleObject(child_proc, 10_000) };
            unsafe { CloseHandle(child_proc) };
            assert_eq!(
                wait_res, WAIT_OBJECT_0,
                "Child process must complete within 10s"
            );
        } else {
            let start = std::time::Instant::now();
            while !report_file.exists() && start.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(
                report_file.exists(),
                "report.txt must be generated within 10s"
            );
        }

        // After child exits, parent calls WaitForSingleObject(parent_event, 0) and requires WAIT_TIMEOUT
        let wait_event = unsafe { WaitForSingleObject(parent_event, 0) };
        assert_eq!(
            wait_event, WAIT_TIMEOUT,
            "Parent event must remain nonsignaled (not inherited/signaled by child)"
        );

        // Read and parse deterministic report
        let report_content = fs::read_to_string(&report_file).expect("read report.txt");
        let mut report_map = std::collections::HashMap::new();
        for line in report_content.lines() {
            if let Some((k, v)) = line.split_once('=') {
                report_map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }

        // Assert cwd equals test run dir
        let reported_cwd = report_map.get("CWD").expect("CWD present in report");
        let reported_cwd_path = Path::new(reported_cwd);
        assert!(
            reported_cwd_path == temp_dir
                || reported_cwd.eq_ignore_ascii_case(temp_dir.to_str().unwrap()),
            "CWD must match test run dir. reported: {reported_cwd}, expected: {}",
            temp_dir.display()
        );

        // Assert argv count exactly 1 and argv0 resolves to sentinel executable
        let argv_count = report_map
            .get("ARGV_COUNT")
            .expect("ARGV_COUNT present in report");
        assert_eq!(argv_count, "1", "Argv count must be exactly 1");

        let argv0 = report_map.get("ARGV0").expect("ARGV0 present in report");
        let argv0_path = Path::new(argv0);
        assert!(
            argv0_path == sentinel_exe
                || argv0.eq_ignore_ascii_case(sentinel_exe.to_str().unwrap()),
            "argv0 must resolve to sentinel executable. reported: {argv0}, expected: {}",
            sentinel_exe.display()
        );

        // Assert PATH equals <SystemRoot>\System32
        let system_root = get_system_root().expect("get_system_root");
        let expected_path = format!("{system_root}\\System32");
        let reported_path = report_map.get("PATH").expect("PATH present in report");
        assert!(
            reported_path.eq_ignore_ascii_case(&expected_path),
            "PATH must be <SystemRoot>\\System32. reported: {reported_path}, expected: {expected_path}"
        );
        let reported_windir = report_map.get("WINDIR").expect("WINDIR present in report");
        assert!(
            reported_windir.eq_ignore_ascii_case(&system_root),
            "windir must equal trusted SystemRoot. reported: {reported_windir}, expected: {system_root}"
        );

        // Assert excluded parent variables absent
        assert_eq!(
            report_map.get("CUSTOM_VAR_PRESENT").map(|s| s.as_str()),
            Some("false"),
            "CUSTOM_TEST_VAR must not be present in child"
        );
        assert_eq!(
            report_map.get("PROFILER_PRESENT").map(|s| s.as_str()),
            Some("false"),
            "COR_ENABLE_PROFILING must not be present in child"
        );

        // Assert inheritable parent handle not inherited (child SetEvent failed)
        assert_eq!(
            report_map.get("SET_EVENT_SUCCEEDED").map(|s| s.as_str()),
            Some("false"),
            "Parent inheritable handle must not be inherited by child (SetEvent must fail)"
        );

        // Assert challenge nonce matches parent challenge
        let reported_challenge = report_map
            .get("CHALLENGE")
            .expect("CHALLENGE present in report");
        assert_eq!(
            reported_challenge, &challenge_nonce,
            "Challenge nonce in child report must match parent challenge nonce"
        );

        // Assert environment key set equals exactly canonical allowlist (case-insensitive) with no extras
        let reported_env_keys_str = report_map
            .get("ENV_KEYS")
            .expect("ENV_KEYS present in report");
        let mut reported_env_keys: Vec<String> = reported_env_keys_str
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase())
            .collect();
        reported_env_keys.sort();

        let mut expected_env_keys: Vec<String> = CANONICAL_ALLOWLIST
            .iter()
            .map(|s| s.to_ascii_uppercase())
            .collect();
        expected_env_keys.sort();

        assert_eq!(
            reported_env_keys, expected_env_keys,
            "Environment key set in child must exactly equal canonical allowlist"
        );
    }
}
