#![deny(unsafe_op_in_unsafe_fn)]

//! Rollback state storage in HKCU and user-scoped cross-session finalization synchronization.

use crate::storage::OwnedHandle;
use crate::{FatalErrorCode, WarningCode};
use semver::Version;
use std::ffi::OsString;
use std::fmt;
use std::os::windows::ffi::OsStringExt;

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA,
        ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, INVALID_HANDLE_VALUE, WAIT_ABANDONED,
        WAIT_OBJECT_0,
    },
    Security::{
        Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, SECURITY_ATTRIBUTES,
    },
    System::{
        Registry::{
            RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
            KEY_READ, REG_DWORD, REG_SZ,
        },
        Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObjectEx},
    },
};

#[cfg(windows)]
use windows_sys::Win32::System::Registry::{
    RegCreateKeyExW, RegSetValueExW, KEY_WRITE, REG_OPTION_NON_VOLATILE,
};

#[cfg(windows)]
const SDDL_REVISION_1: u32 = 1;
#[cfg(windows)]
const SE_KERNEL_OBJECT: i32 = 6;
#[cfg(windows)]
const DACL_SECURITY_INFORMATION: u32 = 0x00000004;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn GetSecurityInfo(
        handle: HANDLE,
        object_type: i32,
        security_info: u32,
        ppsid_owner: *mut *mut std::ffi::c_void,
        ppsid_group: *mut *mut std::ffi::c_void,
        pp_dacl: *mut *mut std::ffi::c_void,
        pp_sacl: *mut *mut std::ffi::c_void,
        pp_security_descriptor: *mut *mut std::ffi::c_void,
    ) -> u32;
    fn ConvertSidToStringSidW(p_sid: *mut std::ffi::c_void, string_sid: *mut *mut u16) -> i32;
    fn GetSecurityDescriptorControl(
        p_security_descriptor: *mut std::ffi::c_void,
        p_control: *mut u16,
        lpdw_revision: *mut u32,
    ) -> i32;
    fn GetAce(
        p_acl: *mut std::ffi::c_void,
        ace_index: u32,
        p_ace: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn IsValidSid(p_sid: *mut std::ffi::c_void) -> i32;
}

/// Fixed canonical registry subkey root for production rollback records under `HKCU`.
pub const PRODUCTION_ROLLBACK_REGISTRY_ROOT: &str = r"Software\PatchTray\Installer\v1";
/// Expected schema version for installer rollback state.
pub const ROLLBACK_SCHEMA_VERSION: u32 = 1;

/// An immutable snapshot of the maximum recorded version and read status in the rollback store,
/// captured under the cross-session finalization mutex.
#[derive(Clone, PartialEq, Eq)]
pub struct GuardedRollbackSnapshot {
    max_version: Option<Version>,
    warning: Option<WarningCode>,
}

impl GuardedRollbackSnapshot {
    /// Creates a new guarded snapshot from an optional maximum version and warning code.
    pub(crate) const fn new(max_version: Option<Version>, warning: Option<WarningCode>) -> Self {
        Self {
            max_version,
            warning,
        }
    }

    /// Returns the maximum recorded version observed under the finalization guard,
    /// or `None` if no versions are recorded or the store was unavailable.
    pub fn max_version(&self) -> Option<&Version> {
        self.max_version.as_ref()
    }

    /// Returns the optional non-fatal warning code encountered when reading the store (e.g. registry access denied).
    pub fn warning(&self) -> Option<WarningCode> {
        self.warning
    }
}

impl fmt::Debug for GuardedRollbackSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuardedRollbackSnapshot")
            .field("max_version", &self.max_version)
            .field("warning", &self.warning)
            .finish()
    }
}

/// Represents errors encountered during rollback state retrieval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RollbackReadError {
    /// Rollback key or records are malformed, schema invalid, or contain non-canonical versions (fails closed).
    Malformed(FatalErrorCode),
    /// Rollback key could not be opened due to permission or registry access failure (nonfatal).
    Unavailable(WarningCode),
}

/// Persistent rollback version store backed by the Windows Registry under `HKEY_CURRENT_USER`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackStore {
    root_key_path: String,
}

impl RollbackStore {
    /// Creates a store referencing the fixed production registry path (`HKCU\Software\PatchTray\Installer\v1`).
    pub fn production() -> Self {
        Self {
            root_key_path: PRODUCTION_ROLLBACK_REGISTRY_ROOT.to_string(),
        }
    }

    /// Internal test-only constructor allowing isolated subkey paths.
    #[cfg(test)]
    pub(crate) fn new_isolated(test_root_path: &str) -> Self {
        Self {
            root_key_path: test_root_path.to_string(),
        }
    }

    /// Returns the registry root key path.
    pub fn root_key_path(&self) -> &str {
        &self.root_key_path
    }

    /// Acquires the user-scoped cross-session finalization mutex, reads the maximum recorded version
    /// and any read warning under the lock, drops the mutex guard, and returns an immutable `GuardedRollbackSnapshot`.
    ///
    /// - Fails with `FatalErrorCode` if the rollback store is malformed or if the mutex cannot be acquired.
    /// - Registry access or permission errors are non-fatal: returns a snapshot with `max_version: None` and `warning: Some(WarningCode::RollbackReadWarning)`.
    pub fn read_guarded_snapshot(&self) -> Result<GuardedRollbackSnapshot, FatalErrorCode> {
        let guard = FinalizationGuard::acquire(self)?;
        let snapshot =
            GuardedRollbackSnapshot::new(guard.observed_max().cloned(), guard.read_warning());
        drop(guard);
        Ok(snapshot)
    }

    /// Reads all recorded versions from HKCU and computes the maximum version.
    ///
    /// - If the root key is missing, returns `Ok(None)` (first installation run).
    /// - If the root key exists, enforces `SchemaVersion == 1` and strictly canonical 3-part SemVer records.
    /// - Validates that each record is `REG_SZ` with exact UTF-16 data `"1\0"`.
    /// - Rejects prerelease, build metadata, leading zeros, wrong data, or invalid schema with `FatalErrorCode::RollbackStateMalformed`.
    /// - If registry access is denied, returns `RollbackReadError::Unavailable(WarningCode::RollbackReadWarning)`.
    pub(crate) fn read_max_version(&self) -> Result<Option<Version>, RollbackReadError> {
        #[cfg(windows)]
        {
            let root_wide: Vec<u16> = self
                .root_key_path
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let mut hkey_root: HKEY = std::ptr::null_mut();
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    root_wide.as_ptr(),
                    0,
                    KEY_READ,
                    &mut hkey_root,
                )
            };

            if status != ERROR_SUCCESS {
                if status == ERROR_FILE_NOT_FOUND {
                    return Ok(None);
                }
                return Err(RollbackReadError::Unavailable(
                    WarningCode::RollbackReadWarning,
                ));
            }

            struct RegKeyGuard(HKEY);
            impl Drop for RegKeyGuard {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe {
                            RegCloseKey(self.0);
                        }
                    }
                }
            }
            let _root_guard = RegKeyGuard(hkey_root);

            // Verify SchemaVersion DWORD value
            let schema_val_name: Vec<u16> = "SchemaVersion"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut schema_type: u32 = 0;
            let mut schema_val: u32 = 0;
            let mut schema_size: u32 = std::mem::size_of::<u32>() as u32;

            let query_status = unsafe {
                RegQueryValueExW(
                    hkey_root,
                    schema_val_name.as_ptr(),
                    std::ptr::null_mut(),
                    &mut schema_type,
                    &mut schema_val as *mut _ as *mut u8,
                    &mut schema_size,
                )
            };

            if query_status != ERROR_SUCCESS
                || schema_type != REG_DWORD
                || schema_size != (std::mem::size_of::<u32>() as u32)
                || schema_val != ROLLBACK_SCHEMA_VERSION
            {
                return Err(RollbackReadError::Malformed(
                    FatalErrorCode::RollbackStateMalformed,
                ));
            }

            // Open Versions subkey
            let versions_path = format!(r"{}\Versions", self.root_key_path);
            let versions_wide: Vec<u16> = versions_path
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let mut hkey_versions: HKEY = std::ptr::null_mut();
            let sub_status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    versions_wide.as_ptr(),
                    0,
                    KEY_READ,
                    &mut hkey_versions,
                )
            };

            if sub_status != ERROR_SUCCESS {
                if sub_status == ERROR_FILE_NOT_FOUND {
                    return Ok(None);
                }
                return Err(RollbackReadError::Unavailable(
                    WarningCode::RollbackReadWarning,
                ));
            }
            let _versions_guard = RegKeyGuard(hkey_versions);

            let mut index: u32 = 0;
            let mut max_ver: Option<Version> = None;

            loop {
                let mut name_buf = [0u16; 256];
                let mut name_len = name_buf.len() as u32;
                let mut val_type: u32 = 0;
                let mut data_buf = [0u8; 128];
                let mut data_len = data_buf.len() as u32;

                let enum_status = unsafe {
                    RegEnumValueW(
                        hkey_versions,
                        index,
                        name_buf.as_mut_ptr(),
                        &mut name_len,
                        std::ptr::null_mut(),
                        &mut val_type,
                        data_buf.as_mut_ptr(),
                        &mut data_len,
                    )
                };

                if enum_status == ERROR_NO_MORE_ITEMS {
                    break;
                }
                if enum_status == ERROR_MORE_DATA {
                    return Err(RollbackReadError::Malformed(
                        FatalErrorCode::RollbackStateMalformed,
                    ));
                }
                if enum_status != ERROR_SUCCESS {
                    return Err(RollbackReadError::Unavailable(
                        WarningCode::RollbackReadWarning,
                    ));
                }

                // Strictly validate value type and exact UTF-16 data "1\0" (4 bytes)
                if val_type != REG_SZ || data_len != 4 {
                    return Err(RollbackReadError::Malformed(
                        FatalErrorCode::RollbackStateMalformed,
                    ));
                }

                let data_u16 =
                    unsafe { std::slice::from_raw_parts(data_buf.as_ptr() as *const u16, 2) };
                if data_u16 != ['1' as u16, 0] {
                    return Err(RollbackReadError::Malformed(
                        FatalErrorCode::RollbackStateMalformed,
                    ));
                }

                let slice = &name_buf[..name_len as usize];
                let os_str = OsString::from_wide(slice);
                let ver_str = match os_str.into_string() {
                    Ok(s) => s,
                    Err(_) => {
                        return Err(RollbackReadError::Malformed(
                            FatalErrorCode::RollbackStateMalformed,
                        ));
                    }
                };

                if !is_canonical_stable_semver(&ver_str) {
                    return Err(RollbackReadError::Malformed(
                        FatalErrorCode::RollbackStateMalformed,
                    ));
                }

                let parsed_ver = match Version::parse(&ver_str) {
                    Ok(v) => v,
                    Err(_) => {
                        return Err(RollbackReadError::Malformed(
                            FatalErrorCode::RollbackStateMalformed,
                        ));
                    }
                };

                max_ver = Some(match max_ver {
                    Some(cur) => cur.max(parsed_ver),
                    None => parsed_ver,
                });

                index += 1;
            }

            Ok(max_ver)
        }
        #[cfg(not(windows))]
        {
            Ok(None)
        }
    }

    /// Appends a new canonical version record to the registry store.
    ///
    /// If an existing root key has an invalid/corrupt SchemaVersion, refuses to overwrite it
    /// and returns `Err(WarningCode::RollbackWriteWarning)`.
    pub(crate) fn append_version(&self, version: &Version) -> Result<(), WarningCode> {
        let ver_str = version.to_string();
        if !is_canonical_stable_semver(&ver_str) {
            return Err(WarningCode::RollbackWriteWarning);
        }

        #[cfg(windows)]
        {
            struct RegKeyGuard(HKEY);
            impl Drop for RegKeyGuard {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe {
                            RegCloseKey(self.0);
                        }
                    }
                }
            }

            let root_wide: Vec<u16> = self
                .root_key_path
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            // First check if root exists and has valid SchemaVersion
            let mut hkey_root_check: HKEY = std::ptr::null_mut();
            let open_res = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    root_wide.as_ptr(),
                    0,
                    KEY_READ,
                    &mut hkey_root_check,
                )
            };

            if open_res == ERROR_SUCCESS {
                let _check_guard = RegKeyGuard(hkey_root_check);
                let schema_val_name: Vec<u16> = "SchemaVersion"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let mut schema_type: u32 = 0;
                let mut schema_val: u32 = 0;
                let mut schema_size: u32 = std::mem::size_of::<u32>() as u32;

                let query_status = unsafe {
                    RegQueryValueExW(
                        hkey_root_check,
                        schema_val_name.as_ptr(),
                        std::ptr::null_mut(),
                        &mut schema_type,
                        &mut schema_val as *mut _ as *mut u8,
                        &mut schema_size,
                    )
                };

                if query_status != ERROR_SUCCESS
                    || schema_type != REG_DWORD
                    || schema_size != (std::mem::size_of::<u32>() as u32)
                    || schema_val != ROLLBACK_SCHEMA_VERSION
                {
                    // Malformed schema: do not overwrite!
                    return Err(WarningCode::RollbackWriteWarning);
                }
            }

            // Create/open root key
            let mut hkey_root: HKEY = std::ptr::null_mut();
            let mut disp: u32 = 0;
            let status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    root_wide.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE | KEY_READ,
                    std::ptr::null_mut(),
                    &mut hkey_root,
                    &mut disp,
                )
            };

            if status != ERROR_SUCCESS || hkey_root.is_null() {
                return Err(WarningCode::RollbackWriteWarning);
            }
            let _root_guard = RegKeyGuard(hkey_root);

            let schema_val_name: Vec<u16> = "SchemaVersion"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let schema_val = ROLLBACK_SCHEMA_VERSION;
            let set_schema = unsafe {
                RegSetValueExW(
                    hkey_root,
                    schema_val_name.as_ptr(),
                    0,
                    REG_DWORD,
                    &schema_val as *const _ as *const u8,
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if set_schema != ERROR_SUCCESS {
                return Err(WarningCode::RollbackWriteWarning);
            }

            // Open or create Versions subkey
            let versions_path = format!(r"{}\Versions", self.root_key_path);
            let versions_wide: Vec<u16> = versions_path
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let mut hkey_versions: HKEY = std::ptr::null_mut();
            let sub_status = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    versions_wide.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE | KEY_READ,
                    std::ptr::null_mut(),
                    &mut hkey_versions,
                    &mut disp,
                )
            };

            if sub_status != ERROR_SUCCESS || hkey_versions.is_null() {
                return Err(WarningCode::RollbackWriteWarning);
            }
            let _versions_guard = RegKeyGuard(hkey_versions);

            let ver_name_wide: Vec<u16> =
                ver_str.encode_utf16().chain(std::iter::once(0)).collect();

            let val_data_wide = ['1' as u16, 0];
            let val_data_bytes = (val_data_wide.len() * std::mem::size_of::<u16>()) as u32;

            let set_status = unsafe {
                RegSetValueExW(
                    hkey_versions,
                    ver_name_wide.as_ptr(),
                    0,
                    REG_SZ,
                    val_data_wide.as_ptr() as *const u8,
                    val_data_bytes,
                )
            };

            if set_status != ERROR_SUCCESS {
                return Err(WarningCode::RollbackWriteWarning);
            }

            Ok(())
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }
}

/// Checks that a version string is strictly a canonical stable three-part SemVer (X.Y.Z)
/// with non-negative integers, no leading zeros, no prerelease identifiers, and no build metadata.
fn is_canonical_stable_semver(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    for part in parts {
        if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
    }
    true
}

#[cfg(windows)]
fn verify_mutex_security(h_mutex: HANDLE, user_sid: &str) -> bool {
    if user_sid == "S-1-5-18" || user_sid == "S-1-5-32-544" {
        return false;
    }

    unsafe {
        let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_dacl: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_owner: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_group: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_sacl: *mut std::ffi::c_void = std::ptr::null_mut();

        let status = GetSecurityInfo(
            h_mutex,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            &mut p_owner,
            &mut p_group,
            &mut p_dacl,
            &mut p_sacl,
            &mut p_sd,
        );

        if status != ERROR_SUCCESS || p_sd.is_null() || p_dacl.is_null() {
            if !p_sd.is_null() {
                LocalFree(p_sd);
            }
            return false;
        }

        struct LocalMemGuard(*mut std::ffi::c_void);
        impl Drop for LocalMemGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        LocalFree(self.0);
                    }
                }
            }
        }
        let _sd_guard = LocalMemGuard(p_sd);

        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if GetSecurityDescriptorControl(p_sd, &mut control, &mut revision) == 0 {
            return false;
        }

        const SE_DACL_PRESENT: u16 = 0x0004;
        const SE_DACL_PROTECTED: u16 = 0x1000;
        if (control & SE_DACL_PRESENT) == 0 || (control & SE_DACL_PROTECTED) == 0 {
            return false;
        }

        #[repr(C)]
        struct Acl {
            acl_revision: u8,
            sbz1: u8,
            acl_size: u16,
            ace_count: u16,
            sbz2: u16,
        }

        #[repr(C)]
        struct AceHeader {
            ace_type: u8,
            ace_flags: u8,
            ace_size: u16,
        }

        #[repr(C)]
        struct AccessAllowedAce {
            header: AceHeader,
            mask: u32,
            sid_start: u32,
        }

        let dacl = &*(p_dacl as *const Acl);
        if dacl.ace_count != 3 {
            return false;
        }

        const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
        const GENERIC_ALL: u32 = 0x10000000;
        const MUTEX_ALL_ACCESS: u32 = 0x001F0001;

        let mut seen_user = false;
        let mut seen_system = false;
        let mut seen_admins = false;

        for i in 0..3 {
            let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(p_dacl, i, &mut p_ace) == 0 || p_ace.is_null() {
                return false;
            }

            let ace = &*(p_ace as *const AccessAllowedAce);
            if ace.header.ace_type != ACCESS_ALLOWED_ACE_TYPE {
                return false;
            }
            if ace.header.ace_flags != 0 {
                return false;
            }
            if ace.mask != GENERIC_ALL && ace.mask != MUTEX_ALL_ACCESS {
                return false;
            }

            let sid_ptr = &ace.sid_start as *const u32 as *mut std::ffi::c_void;
            if IsValidSid(sid_ptr) == 0 {
                return false;
            }

            let mut string_sid_ptr: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(sid_ptr, &mut string_sid_ptr) == 0 || string_sid_ptr.is_null()
            {
                return false;
            }
            let _str_guard = LocalMemGuard(string_sid_ptr as *mut std::ffi::c_void);

            let mut len = 0;
            while *string_sid_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(string_sid_ptr, len);
            let ace_sid_str = OsString::from_wide(slice).to_string_lossy().into_owned();

            if ace_sid_str == user_sid {
                if seen_user {
                    return false;
                }
                seen_user = true;
            } else if ace_sid_str == "S-1-5-18" {
                if seen_system {
                    return false;
                }
                seen_system = true;
            } else if ace_sid_str == "S-1-5-32-544" {
                if seen_admins {
                    return false;
                }
                seen_admins = true;
            } else {
                return false;
            }
        }

        seen_user && seen_system && seen_admins
    }
}

/// An exclusive, non-cloneable synchronization guard for payload finalization and rollback state inspection.
///
/// Holds a user-scoped cross-session native mutex (`Global\PatchTrayInstaller-Finalize-<SID>`).
/// Re-reads max rollback state under the lock to prevent concurrent downgrade races and observes the current max version.
///
/// Explicitly `!Send` and `!Sync` to ensure the mutex is released exclusively on the acquiring thread.
#[derive(Debug)]
pub struct FinalizationGuard {
    mutex_handle: OwnedHandle,
    observed_max: Option<Version>,
    read_warning: Option<WarningCode>,
    _marker: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl FinalizationGuard {
    /// Acquires the user-scoped global cross-session finalization mutex, verifies mutex DACL if existing,
    /// and reads the maximum recorded version from the rollback store under the lock.
    pub fn acquire(rollback_store: &RollbackStore) -> Result<Self, FatalErrorCode> {
        #[cfg(windows)]
        {
            let user_sid = crate::storage::get_current_user_sid_string()
                .map_err(|_| FatalErrorCode::FinalizationMutexFailed)?;

            let sanitized_sid: String = user_sid
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();

            // Genuinely user-wide / cross-session Global\ namespace mutex
            let mutex_name = format!(r"Global\PatchTrayInstaller-Finalize-{}", sanitized_sid);
            let mutex_name_wide: Vec<u16> = mutex_name
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            // Mutex DACL: User, SYSTEM, Administrators
            let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)", user_sid);
            let mut sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            let conv_ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_wide.as_mut_ptr(),
                    SDDL_REVISION_1,
                    &mut p_sd,
                    std::ptr::null_mut(),
                )
            };
            if conv_ok == 0 || p_sd.is_null() {
                return Err(FatalErrorCode::FinalizationMutexFailed);
            }

            struct LocalMemGuard(*mut std::ffi::c_void);
            impl Drop for LocalMemGuard {
                fn drop(&mut self) {
                    if !self.0.is_null() {
                        unsafe {
                            LocalFree(self.0);
                        }
                    }
                }
            }
            let _sd_guard = LocalMemGuard(p_sd);

            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            let h_mutex = unsafe { CreateMutexW(&sa, 0, mutex_name_wide.as_ptr()) };

            if h_mutex.is_null() || h_mutex == INVALID_HANDLE_VALUE {
                return Err(FatalErrorCode::FinalizationMutexFailed);
            }

            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS && !verify_mutex_security(h_mutex, &user_sid) {
                unsafe {
                    CloseHandle(h_mutex);
                }
                return Err(FatalErrorCode::FinalizationMutexFailed);
            }

            let owned_mutex = unsafe { OwnedHandle::from_raw(h_mutex) };

            // Wait up to 10 seconds to acquire exclusive finalization ownership
            let wait_res = unsafe { WaitForSingleObjectEx(owned_mutex.raw(), 10_000, 0) };

            if wait_res != WAIT_OBJECT_0 && wait_res != WAIT_ABANDONED {
                return Err(FatalErrorCode::FinalizationMutexFailed);
            }

            // Read max version under the mutex lock to prevent TOCTOU downgrade race
            let (observed_max, read_warning) = match rollback_store.read_max_version() {
                Ok(max) => (max, None),
                Err(RollbackReadError::Unavailable(warn)) => (None, Some(warn)),
                Err(RollbackReadError::Malformed(err)) => {
                    unsafe {
                        ReleaseMutex(owned_mutex.raw());
                    }
                    return Err(err);
                }
            };

            Ok(Self {
                mutex_handle: owned_mutex,
                observed_max,
                read_warning,
                _marker: std::marker::PhantomData,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = rollback_store;
            Ok(Self {
                mutex_handle: unsafe { OwnedHandle::from_raw(std::ptr::null_mut()) },
                observed_max: None,
                read_warning: None,
                _marker: std::marker::PhantomData,
            })
        }
    }

    /// Returns the maximum recorded version observed in the rollback store under this guard,
    /// or `None` if no versions were recorded or the store was unavailable.
    pub fn observed_max(&self) -> Option<&Version> {
        self.observed_max.as_ref()
    }

    /// Returns the optional non-fatal read warning if reading the rollback store failed due to registry access/permission errors.
    pub fn read_warning(&self) -> Option<WarningCode> {
        self.read_warning
    }
}

impl Drop for FinalizationGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            if self.mutex_handle.is_valid() {
                unsafe {
                    ReleaseMutex(self.mutex_handle.raw());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::generate_secure_random_hex;

    #[test]
    fn test_rollback_store_missing_returns_none() {
        let test_subkey = format!(
            r"Software\PatchTrayTest_{}\v1",
            generate_secure_random_hex().unwrap()
        );
        let store = RollbackStore::new_isolated(&test_subkey);
        let max_ver = store.read_max_version().expect("Read missing key");
        assert_eq!(max_ver, None);
    }

    #[test]
    fn test_rollback_store_append_and_compute_max() {
        let test_subkey = format!(
            r"Software\PatchTrayTest_{}\v1",
            generate_secure_random_hex().unwrap()
        );
        let store = RollbackStore::new_isolated(&test_subkey);

        let v1 = Version::parse("0.5.4").unwrap();
        let v2 = Version::parse("0.5.5").unwrap();
        let v3 = Version::parse("0.5.3").unwrap();

        store.append_version(&v1).expect("Append v1");
        store.append_version(&v2).expect("Append v2");
        store.append_version(&v3).expect("Append v3");

        let max_ver = store.read_max_version().expect("Read max version").unwrap();
        assert_eq!(max_ver, Version::parse("0.5.5").unwrap());

        // Cleanup test registry key
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
            let versions_subkey = format!(r"{}\Versions", test_subkey);
            let versions_wide: Vec<u16> = versions_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            RegDeleteKeyW(HKEY_CURRENT_USER, versions_wide.as_ptr());
            let subkey_wide: Vec<u16> = test_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            RegDeleteKeyW(HKEY_CURRENT_USER, subkey_wide.as_ptr());
        }
    }

    #[test]
    fn test_rollback_store_rejects_prerelease_and_malformed() {
        let test_subkey = format!(
            r"Software\PatchTrayTest_{}\v1",
            generate_secure_random_hex().unwrap()
        );
        let store = RollbackStore::new_isolated(&test_subkey);

        // Pre-initialize root with valid schema
        let v1 = Version::parse("1.0.0").unwrap();
        store.append_version(&v1).unwrap();

        // 1. Writing prerelease version directly to Versions subkey must fail closed
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{
                RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
                REG_OPTION_NON_VOLATILE, REG_SZ,
            };
            let versions_subkey = format!(r"{}\Versions", test_subkey);
            let versions_wide: Vec<u16> = versions_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut hkey: HKEY = std::ptr::null_mut();
            let mut disp = 0;
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                versions_wide.as_ptr(),
                0,
                std::ptr::null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null_mut(),
                &mut hkey,
                &mut disp,
            );

            let bad_ver_wide: Vec<u16> = "1.0.1-beta.1"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let val_wide = ['1' as u16, 0];
            RegSetValueExW(
                hkey,
                bad_ver_wide.as_ptr(),
                0,
                REG_SZ,
                val_wide.as_ptr() as *const u8,
                4,
            );
            RegCloseKey(hkey);
        }

        let err = store.read_max_version().unwrap_err();
        assert_eq!(
            err,
            RollbackReadError::Malformed(FatalErrorCode::RollbackStateMalformed)
        );

        // 2. Writing wrong value data (e.g. data = "2" instead of "1") must fail closed
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{
                RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
                REG_OPTION_NON_VOLATILE, REG_SZ,
            };
            let versions_subkey = format!(r"{}\Versions", test_subkey);
            let versions_wide: Vec<u16> = versions_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut hkey: HKEY = std::ptr::null_mut();
            let mut disp = 0;
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                versions_wide.as_ptr(),
                0,
                std::ptr::null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null_mut(),
                &mut hkey,
                &mut disp,
            );

            let ver_wide: Vec<u16> = "1.0.2".encode_utf16().chain(std::iter::once(0)).collect();
            let bad_val_wide = ['2' as u16, 0];
            RegSetValueExW(
                hkey,
                ver_wide.as_ptr(),
                0,
                REG_SZ,
                bad_val_wide.as_ptr() as *const u8,
                4,
            );
            RegCloseKey(hkey);
        }

        let err2 = store.read_max_version().unwrap_err();
        assert_eq!(
            err2,
            RollbackReadError::Malformed(FatalErrorCode::RollbackStateMalformed)
        );

        // 3. Writing wrong data byte length (e.g. 2 bytes instead of 4) must fail closed
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{
                RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
                REG_OPTION_NON_VOLATILE, REG_SZ,
            };
            let versions_subkey = format!(r"{}\Versions", test_subkey);
            let versions_wide: Vec<u16> = versions_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut hkey: HKEY = std::ptr::null_mut();
            let mut disp = 0;
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                versions_wide.as_ptr(),
                0,
                std::ptr::null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null_mut(),
                &mut hkey,
                &mut disp,
            );

            let ver_wide: Vec<u16> = "1.0.3".encode_utf16().chain(std::iter::once(0)).collect();
            let bad_bytes = [0x31u8, 0x00];
            RegSetValueExW(hkey, ver_wide.as_ptr(), 0, REG_SZ, bad_bytes.as_ptr(), 2);
            RegCloseKey(hkey);
        }

        let err3 = store.read_max_version().unwrap_err();
        assert_eq!(
            err3,
            RollbackReadError::Malformed(FatalErrorCode::RollbackStateMalformed)
        );

        // Cleanup
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
            let versions_subkey = format!(r"{}\Versions", test_subkey);
            let versions_wide: Vec<u16> = versions_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            RegDeleteKeyW(HKEY_CURRENT_USER, versions_wide.as_ptr());
            let subkey_wide: Vec<u16> = test_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            RegDeleteKeyW(HKEY_CURRENT_USER, subkey_wide.as_ptr());
        }
    }

    #[test]
    fn test_rollback_store_rejects_malformed_schema_version() {
        let test_subkey = format!(
            r"Software\PatchTrayTest_{}\v1",
            generate_secure_random_hex().unwrap()
        );
        let store = RollbackStore::new_isolated(&test_subkey);

        // 1. Missing SchemaVersion in root key
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{
                RegCloseKey, RegCreateKeyExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
                REG_OPTION_NON_VOLATILE,
            };
            let root_wide: Vec<u16> = test_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut hkey: HKEY = std::ptr::null_mut();
            let mut disp = 0;
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                root_wide.as_ptr(),
                0,
                std::ptr::null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null_mut(),
                &mut hkey,
                &mut disp,
            );
            RegCloseKey(hkey);
        }

        let err_missing_schema = store.read_max_version().unwrap_err();
        assert_eq!(
            err_missing_schema,
            RollbackReadError::Malformed(FatalErrorCode::RollbackStateMalformed)
        );

        // 2. SchemaVersion = 2 (unsupported/invalid schema version)
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{
                RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE,
                REG_DWORD,
            };
            let root_wide: Vec<u16> = test_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut hkey: HKEY = std::ptr::null_mut();
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                root_wide.as_ptr(),
                0,
                KEY_WRITE,
                &mut hkey,
            );
            let schema_val_name: Vec<u16> = "SchemaVersion"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let val: u32 = 2;
            RegSetValueExW(
                hkey,
                schema_val_name.as_ptr(),
                0,
                REG_DWORD,
                &val as *const _ as *const u8,
                4,
            );
            RegCloseKey(hkey);
        }

        let err_wrong_schema = store.read_max_version().unwrap_err();
        assert_eq!(
            err_wrong_schema,
            RollbackReadError::Malformed(FatalErrorCode::RollbackStateMalformed)
        );

        // Cleanup
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
            let subkey_wide: Vec<u16> = test_subkey
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            RegDeleteKeyW(HKEY_CURRENT_USER, subkey_wide.as_ptr());
        }
    }

    #[test]
    fn test_canonical_stable_semver_validation() {
        assert!(is_canonical_stable_semver("0.0.0"));
        assert!(is_canonical_stable_semver("1.0.0"));
        assert!(is_canonical_stable_semver("0.5.6"));
        assert!(is_canonical_stable_semver("10.20.30"));

        // Leading zeros rejected
        assert!(!is_canonical_stable_semver("01.0.0"));
        assert!(!is_canonical_stable_semver("1.02.0"));
        assert!(!is_canonical_stable_semver("1.0.03"));
        assert!(!is_canonical_stable_semver("00.0.0"));

        // Prerelease & metadata rejected
        assert!(!is_canonical_stable_semver("1.0.0-alpha"));
        assert!(!is_canonical_stable_semver("1.0.0-beta.1"));
        assert!(!is_canonical_stable_semver("1.0.0+build"));
        assert!(!is_canonical_stable_semver("1.0.0-rc1+build123"));

        // Non-3-part and non-numeric rejected
        assert!(!is_canonical_stable_semver("1.0"));
        assert!(!is_canonical_stable_semver("1"));
        assert!(!is_canonical_stable_semver("1.0.0.0"));
        assert!(!is_canonical_stable_semver("v1.0.0"));
        assert!(!is_canonical_stable_semver("-1.0.0"));
        assert!(!is_canonical_stable_semver(""));
        assert!(!is_canonical_stable_semver("a.b.c"));
    }

    #[test]
    fn test_finalization_guard_observed_max_and_read_warning_with_valid_store() {
        #[cfg(windows)]
        {
            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                generate_secure_random_hex().unwrap()
            );
            let store = RollbackStore::new_isolated(&test_subkey);

            let v1 = Version::parse("1.2.3").unwrap();
            let v2 = Version::parse("1.2.4").unwrap();
            store.append_version(&v1).unwrap();
            store.append_version(&v2).unwrap();

            let guard = FinalizationGuard::acquire(&store).expect("Acquire guard");
            assert_eq!(
                guard.observed_max(),
                Some(&Version::parse("1.2.4").unwrap())
            );
            assert_eq!(guard.read_warning(), None);

            // Cleanup
            unsafe {
                use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
                let versions_subkey = format!(r"{}\Versions", test_subkey);
                let versions_wide: Vec<u16> = versions_subkey
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                RegDeleteKeyW(HKEY_CURRENT_USER, versions_wide.as_ptr());
                let subkey_wide: Vec<u16> = test_subkey
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                RegDeleteKeyW(HKEY_CURRENT_USER, subkey_wide.as_ptr());
            }
        }
    }

    #[test]
    fn test_finalization_guard_fails_on_malformed_store() {
        #[cfg(windows)]
        {
            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                generate_secure_random_hex().unwrap()
            );
            let store = RollbackStore::new_isolated(&test_subkey);

            // Create root key with corrupt SchemaVersion = 99
            unsafe {
                use windows_sys::Win32::System::Registry::{
                    RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
                    KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE,
                };
                let root_wide: Vec<u16> = test_subkey
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let mut hkey: HKEY = std::ptr::null_mut();
                let mut disp = 0;
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    root_wide.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    std::ptr::null_mut(),
                    &mut hkey,
                    &mut disp,
                );
                let schema_val_name: Vec<u16> = "SchemaVersion"
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let bad_val: u32 = 99;
                RegSetValueExW(
                    hkey,
                    schema_val_name.as_ptr(),
                    0,
                    REG_DWORD,
                    &bad_val as *const _ as *const u8,
                    4,
                );
                RegCloseKey(hkey);
            }

            let result = FinalizationGuard::acquire(&store);
            assert_eq!(result.unwrap_err(), FatalErrorCode::RollbackStateMalformed);

            // Cleanup
            unsafe {
                use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
                let subkey_wide: Vec<u16> = test_subkey
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                RegDeleteKeyW(HKEY_CURRENT_USER, subkey_wide.as_ptr());
            }
        }
    }

    #[test]
    fn test_finalization_guard_read_warning_preservation_on_unavailable_read() {
        #[cfg(windows)]
        {
            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                generate_secure_random_hex().unwrap()
            );
            let store = RollbackStore::new_isolated(&test_subkey);

            // Create test key and apply Deny DACL for current user
            unsafe {
                use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
                use windows_sys::Win32::System::Registry::{
                    RegCloseKey, RegCreateKeyExW, RegSetKeySecurity, HKEY, HKEY_CURRENT_USER,
                    KEY_WRITE, REG_OPTION_NON_VOLATILE,
                };

                let root_wide: Vec<u16> = test_subkey
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let mut hkey: HKEY = std::ptr::null_mut();
                let mut disp = 0;
                // WRITE_DAC access needed to set security
                const WRITE_DAC: u32 = 0x00040000;
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    root_wide.as_ptr(),
                    0,
                    std::ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE | WRITE_DAC,
                    std::ptr::null_mut(),
                    &mut hkey,
                    &mut disp,
                );

                // Deny KEY_READ (KR) to current user
                let deny_sddl = format!("D:P(D;;KR;;;{})", sid);
                let mut deny_sddl_wide: Vec<u16> =
                    deny_sddl.encode_utf16().chain(std::iter::once(0)).collect();
                let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    deny_sddl_wide.as_mut_ptr(),
                    SDDL_REVISION_1,
                    &mut p_sd,
                    std::ptr::null_mut(),
                );

                const DACL_SECURITY_INFORMATION: u32 = 0x00000004;
                RegSetKeySecurity(hkey, DACL_SECURITY_INFORMATION, p_sd);
                LocalFree(p_sd);
                RegCloseKey(hkey);
            }

            // Now read_max_version must return Unavailable(RollbackReadWarning) due to access denied
            let read_res = store.read_max_version();
            assert_eq!(
                read_res,
                Err(RollbackReadError::Unavailable(
                    WarningCode::RollbackReadWarning
                ))
            );

            // FinalizationGuard::acquire must succeed, observe None, and preserve the read warning
            let guard = FinalizationGuard::acquire(&store).expect("Acquire guard");
            assert_eq!(guard.observed_max(), None);
            assert_eq!(guard.read_warning(), Some(WarningCode::RollbackReadWarning));

            // Restore write permissions to allow cleanup
            unsafe {
                use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
                use windows_sys::Win32::System::Registry::{
                    RegCloseKey, RegDeleteKeyW, RegOpenKeyExW, RegSetKeySecurity, HKEY,
                    HKEY_CURRENT_USER,
                };

                const WRITE_DAC: u32 = 0x00040000;
                let root_wide: Vec<u16> = test_subkey
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect();
                let mut hkey: HKEY = std::ptr::null_mut();
                if RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    root_wide.as_ptr(),
                    0,
                    WRITE_DAC,
                    &mut hkey,
                ) == ERROR_SUCCESS
                {
                    let allow_sddl = format!("D:P(A;;GA;;;{})", sid);
                    let mut allow_sddl_wide: Vec<u16> = allow_sddl
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
                    ConvertStringSecurityDescriptorToSecurityDescriptorW(
                        allow_sddl_wide.as_mut_ptr(),
                        SDDL_REVISION_1,
                        &mut p_sd,
                        std::ptr::null_mut(),
                    );
                    RegSetKeySecurity(hkey, DACL_SECURITY_INFORMATION, p_sd);
                    LocalFree(p_sd);
                    RegCloseKey(hkey);
                }

                RegDeleteKeyW(HKEY_CURRENT_USER, root_wide.as_ptr());
            }
        }
    }

    #[test]
    fn test_named_mutex_serialization_same_session() {
        // Evidence note: cross-process same-session is not cross-session execution;
        // this test verifies mutual exclusion serialization across threads in the same session.
        #[cfg(windows)]
        {
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::Arc;
            use std::time::Duration;

            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                generate_secure_random_hex().unwrap()
            );
            let store = RollbackStore::new_isolated(&test_subkey);
            let store_clone = store.clone();

            let holder_has_lock = Arc::new(AtomicBool::new(false));
            let holder_released = Arc::new(AtomicBool::new(false));
            let waiter_acquired = Arc::new(AtomicBool::new(false));

            let holder_has_lock_t1 = Arc::clone(&holder_has_lock);
            let holder_released_t1 = Arc::clone(&holder_released);

            let t1 = std::thread::spawn(move || {
                let guard = FinalizationGuard::acquire(&store_clone).expect("t1 acquire");
                holder_has_lock_t1.store(true, Ordering::SeqCst);
                // Hold lock for 200ms
                std::thread::sleep(Duration::from_millis(200));
                holder_released_t1.store(true, Ordering::SeqCst);
                drop(guard);
            });

            // Wait until t1 has acquired the lock
            while !holder_has_lock.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }

            let holder_released_t2 = Arc::clone(&holder_released);
            let waiter_acquired_t2 = Arc::clone(&waiter_acquired);

            let t2 = std::thread::spawn(move || {
                let guard = FinalizationGuard::acquire(&store).expect("t2 acquire");
                // When t2 acquires, t1 MUST have already released the lock
                assert!(
                    holder_released_t2.load(Ordering::SeqCst),
                    "t2 acquired before t1 released lock!"
                );
                waiter_acquired_t2.store(true, Ordering::SeqCst);
                drop(guard);
            });

            t1.join().expect("t1 join");
            t2.join().expect("t2 join");

            assert!(waiter_acquired.load(Ordering::SeqCst));
        }
    }

    #[cfg(windows)]
    fn create_test_mutex_with_sddl(
        sddl: &str,
    ) -> (
        windows_sys::Win32::Foundation::HANDLE,
        *mut std::ffi::c_void,
    ) {
        use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
        use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let unique_name = format!(
            r"Global\PatchTrayTest_Mutex_{}",
            generate_secure_random_hex().unwrap()
        );
        let unique_name_wide: Vec<u16> = unique_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let mut sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
        let conv_ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(conv_ok, 0);
        assert!(!p_sd.is_null());

        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: p_sd,
            bInheritHandle: 0,
        };

        let h_mutex = unsafe { CreateMutexW(&sa, 0, unique_name_wide.as_ptr()) };
        assert!(!h_mutex.is_null() && h_mutex != INVALID_HANDLE_VALUE);
        (h_mutex, p_sd)
    }

    #[test]
    fn test_verify_mutex_security_accepts_valid_dacl() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)", sid);
            let (h_mutex, p_sd) = create_test_mutex_with_sddl(&sddl);
            assert!(verify_mutex_security(h_mutex, &sid));
            unsafe {
                CloseHandle(h_mutex);
                LocalFree(p_sd);
            }
        }
    }

    #[test]
    fn test_verify_mutex_security_rejects_extra_everyone() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;WD)", sid);
            let (h_mutex, p_sd) = create_test_mutex_with_sddl(&sddl);
            assert!(!verify_mutex_security(h_mutex, &sid));
            unsafe {
                CloseHandle(h_mutex);
                LocalFree(p_sd);
            }
        }
    }

    #[test]
    fn test_verify_mutex_security_rejects_wrong_mask() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let sddl = format!("D:P(A;;GR;;;{})(A;;GA;;;SY)(A;;GA;;;BA)", sid);
            let (h_mutex, p_sd) = create_test_mutex_with_sddl(&sddl);
            assert!(!verify_mutex_security(h_mutex, &sid));
            unsafe {
                CloseHandle(h_mutex);
                LocalFree(p_sd);
            }
        }
    }

    #[test]
    fn test_verify_mutex_security_rejects_unprotected_dacl() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let sddl = format!("D:(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)", sid);
            let (h_mutex, p_sd) = create_test_mutex_with_sddl(&sddl);
            assert!(!verify_mutex_security(h_mutex, &sid));
            unsafe {
                CloseHandle(h_mutex);
                LocalFree(p_sd);
            }
        }
    }

    #[test]
    fn test_verify_mutex_security_rejects_duplicate_ace() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;{})(A;;GA;;;SY)", sid, sid);
            let (h_mutex, p_sd) = create_test_mutex_with_sddl(&sddl);
            assert!(!verify_mutex_security(h_mutex, &sid));
            unsafe {
                CloseHandle(h_mutex);
                LocalFree(p_sd);
            }
        }
    }

    #[test]
    fn test_finalization_guard_rejects_existing_mutex_with_insecure_dacl() {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
            use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
            use windows_sys::Win32::System::Threading::CreateMutexW;

            let sid = crate::storage::get_current_user_sid_string().unwrap();
            let sanitized_sid: String = sid
                .chars()
                .map(|c| {
                    if c.is_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let mutex_name = format!(r"Global\PatchTrayInstaller-Finalize-{}", sanitized_sid);
            let mutex_name_wide: Vec<u16> = mutex_name
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            // Create mutex with insecure DACL granting Everyone (WD) generic all
            let insecure_sddl = "D:(A;;GA;;;WD)\0".encode_utf16().collect::<Vec<u16>>();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            let conv_ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    insecure_sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut p_sd,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(conv_ok, 0);

            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            let h_insecure = unsafe { CreateMutexW(&sa, 0, mutex_name_wide.as_ptr()) };
            assert!(!h_insecure.is_null() && h_insecure != INVALID_HANDLE_VALUE);

            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                generate_secure_random_hex().unwrap()
            );
            let store = RollbackStore::new_isolated(&test_subkey);

            // Attempt to acquire guard: must fail because existing mutex DACL is insecure
            let acquire_res = FinalizationGuard::acquire(&store);
            assert_eq!(
                acquire_res.unwrap_err(),
                FatalErrorCode::FinalizationMutexFailed
            );

            unsafe {
                CloseHandle(h_insecure);
                LocalFree(p_sd);
            }
        }
    }

    #[test]
    fn test_guarded_rollback_snapshot_isolated_and_concurrency() {
        #[cfg(windows)]
        {
            use std::sync::{Arc, Barrier};

            struct TestRegistryCleanup(String);
            impl Drop for TestRegistryCleanup {
                fn drop(&mut self) {
                    unsafe {
                        use windows_sys::Win32::System::Registry::{
                            RegDeleteKeyW, HKEY_CURRENT_USER,
                        };
                        let versions_subkey = format!(r"{}\Versions", self.0);
                        let versions_wide: Vec<u16> = versions_subkey
                            .encode_utf16()
                            .chain(std::iter::once(0))
                            .collect();
                        RegDeleteKeyW(HKEY_CURRENT_USER, versions_wide.as_ptr());
                        let subkey_wide: Vec<u16> =
                            self.0.encode_utf16().chain(std::iter::once(0)).collect();
                        RegDeleteKeyW(HKEY_CURRENT_USER, subkey_wide.as_ptr());
                    }
                }
            }

            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                generate_secure_random_hex().unwrap()
            );
            let _cleanup = TestRegistryCleanup(test_subkey.clone());
            let store = RollbackStore::new_isolated(&test_subkey);

            // 1. Snapshot on empty/missing store returns None with no warning
            let snap0 = store.read_guarded_snapshot().expect("Initial snapshot");
            assert_eq!(snap0.max_version(), None);
            assert_eq!(snap0.warning(), None);

            // 2. Append versions 1.0.0 and 1.5.0
            let v1 = Version::parse("1.0.0").unwrap();
            let v2 = Version::parse("1.5.0").unwrap();
            store.append_version(&v1).expect("Append v1");
            store.append_version(&v2).expect("Append v2");

            // 3. Snapshot sees append-only maximum version under Global mutex
            let snap1 = store.read_guarded_snapshot().expect("Guarded snapshot 1");
            assert_eq!(snap1.max_version(), Some(&v2));
            assert_eq!(snap1.warning(), None);

            // 4. Multithreaded concurrency test:
            // Acquire a FinalizationGuard in the main thread capturing the state at 1.5.0.
            let guard_initial =
                FinalizationGuard::acquire(&store).expect("Acquire initial finalization guard");
            assert_eq!(guard_initial.observed_max(), Some(&v2));

            // A later attempt waits to acquire its own guard, then appends 2.0.0 while holding it.
            let store_worker = store.clone();
            let v2_clone = v2.clone();
            let v3 = Version::parse("2.0.0").unwrap();
            let v3_clone = v3.clone();

            let barrier_ready = Arc::new(Barrier::new(2));
            let barrier_worker_ready = Arc::clone(&barrier_ready);
            let (worker_finished_tx, worker_finished_rx) = std::sync::mpsc::channel();

            let worker_thread = std::thread::spawn(move || {
                barrier_worker_ready.wait();
                let worker_guard = FinalizationGuard::acquire(&store_worker)
                    .expect("Worker acquire finalization guard");
                assert_eq!(
                    worker_guard.observed_max(),
                    Some(&v2_clone),
                    "Later attempt must observe the existing maximum under its guard"
                );
                store_worker
                    .append_version(&v3_clone)
                    .expect("Worker append v3 under finalization guard");
                drop(worker_guard);
                worker_finished_tx
                    .send(())
                    .expect("Signal worker finalization complete");
            });

            // Ensure the later attempt is ready before the original releases its guard.
            barrier_ready.wait();

            // The original attempt still observes 1.5.0 until it releases and re-acquires.
            assert_eq!(
                guard_initial.observed_max(),
                Some(&v2),
                "Held guard's immutable observed state must not retroactively change"
            );

            // Let the later attempt acquire, append under its guard, and release.
            drop(guard_initial);
            worker_finished_rx
                .recv()
                .expect("Wait for worker finalization complete");

            worker_thread.join().expect("Worker thread join");

            // 5. Prove stale-snapshot reasoning prevention:
            // The previously captured initial snapshot (snap1) still holds 1.5.0
            assert_eq!(
                snap1.max_version(),
                Some(&v2),
                "Initial snapshot must remain unchanged as an immutable snapshot"
            );

            // The original attempt re-acquires and re-reads after the later guarded finalization.
            let guard_subsequent =
                FinalizationGuard::acquire(&store).expect("Acquire subsequent finalization guard");
            assert_eq!(
                guard_subsequent.observed_max(),
                Some(&v3),
                "Subsequent FinalizationGuard must observe 2.0.0 appended after initial snapshot"
            );
            drop(guard_subsequent);

            // Subsequent guarded snapshot also observes 2.0.0
            let snap2 = store.read_guarded_snapshot().expect("Guarded snapshot 2");
            assert_eq!(snap2.max_version(), Some(&v3));
            assert_eq!(snap2.warning(), None);
        }
    }
}
