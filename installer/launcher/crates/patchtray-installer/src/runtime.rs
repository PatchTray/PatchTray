#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Production runtime prerequisites, platform validation, process hardening,
//! and session acquisition guard for the PatchTray Evergreen Installer.

use patchtray_installer_core::FatalErrorCode;

#[cfg(windows)]
use std::os::windows::ffi::OsStringExt;

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, INVALID_HANDLE_VALUE},
    Security::{
        AclSizeInformation,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo,
        },
        GetAce, GetAclInformation, GetSecurityDescriptorControl, GetTokenInformation, IsValidSid,
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
        SECURITY_ATTRIBUTES, SE_DACL_PRESENT, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER,
    },
    System::{
        LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32},
        SystemInformation::{
            GetNativeSystemInfo, GetVersionExW, OSVERSIONINFOEXW, PROCESSOR_ARCHITECTURE_AMD64,
            SYSTEM_INFO,
        },
        Threading::{CreateMutexW, GetCurrentProcess, ReleaseMutex},
    },
};

#[cfg(windows)]
const SDDL_REVISION_1: u32 = 1;
#[cfg(windows)]
const TOKEN_USER_CLASS: i32 = 1;
#[cfg(windows)]
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
#[cfg(windows)]
const GENERIC_ALL: u32 = 0x1000_0000;
#[cfg(windows)]
const MUTEX_ALL_ACCESS: u32 = 0x001F_0001;
#[cfg(windows)]
const SE_KERNEL_OBJECT: i32 = 6;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(
        process_handle: HANDLE,
        desired_access: u32,
        token_handle: *mut HANDLE,
    ) -> i32;
}

/// Fixed canonical session mutex name for single-instance acquisition in the logon session.
pub const SESSION_MUTEX_NAME: &str = r"Local\PatchTrayInstaller-Acquisition-v1";

/// Minimum Windows 10 build required for PatchTray (Windows 10 21H2 / Build 19044).
pub const MINIMUM_WINDOWS_BUILD: u32 = 19044;

/// Target CPU architecture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    /// Native 64-bit AMD64 / x86_64 architecture.
    Amd64,
}

/// Validated runtime host platform properties.
#[derive(Clone, PartialEq, Eq)]
pub struct RuntimePlatform {
    os_build: u32,
    architecture: Architecture,
}

impl RuntimePlatform {
    /// Returns the operating system build number.
    pub fn os_build(&self) -> u32 {
        self.os_build
    }

    /// Returns the validated native processor architecture.
    pub fn architecture(&self) -> Architecture {
        self.architecture
    }
}

impl std::fmt::Debug for RuntimePlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimePlatform")
            .field("os_build", &self.os_build)
            .field("architecture", &self.architecture)
            .finish()
    }
}

/// Scoped acquisition guard that holds the session-local mutex for the lifetime of the process.
///
/// On [`Drop`], releases ownership and closes the mutex handle.
/// Guaranteed to be `!Send` and `!Sync` to ensure mutex release remains on the acquiring thread.
pub struct SessionGuard {
    #[cfg(windows)]
    handle: HANDLE,
    _not_send_sync: std::marker::PhantomData<*const ()>,
}

#[cfg(windows)]
impl Drop for SessionGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe {
                ReleaseMutex(self.handle);
                CloseHandle(self.handle);
            }
        }
    }
}

#[cfg(not(windows))]
impl Drop for SessionGuard {
    fn drop(&mut self) {}
}

impl std::fmt::Debug for SessionGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionGuard").finish()
    }
}

/// Result outcome of attempting to acquire the session-local installer mutex.
pub enum SessionAcquisition {
    /// Successfully acquired exclusive ownership of the session mutex.
    Acquired(SessionGuard),
    /// Another verified installer instance is already running in the current logon session.
    AlreadyRunning,
}

impl std::fmt::Debug for SessionAcquisition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Acquired(guard) => f.debug_tuple("Acquired").field(guard).finish(),
            Self::AlreadyRunning => write!(f, "AlreadyRunning"),
        }
    }
}

impl SessionAcquisition {
    /// Attempts to acquire the production session-local installer mutex (`Local\PatchTrayInstaller-Acquisition-v1`).
    ///
    /// Returns `Ok(SessionAcquisition::Acquired(guard))` if this is the first instance in the logon session,
    /// or `Ok(SessionAcquisition::AlreadyRunning)` if another verified instance is already running.
    pub fn acquire() -> Result<Self, FatalErrorCode> {
        Self::acquire_named(SESSION_MUTEX_NAME)
    }

    /// Internal helper allowing acquisition with an explicit mutex name (used for isolated unit tests).
    pub(crate) fn acquire_named(name: &str) -> Result<Self, FatalErrorCode> {
        acquire_session_mutex_internal(name)
    }
}

/// Initializes process-level security hardening at earliest entry before argument parsing or subsystem init.
///
/// Restricts DLL search resolution exclusively to `%SystemRoot%\System32` via `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`.
/// Non-Windows targets fail closed.
pub fn initialize_process_hardening() -> Result<(), FatalErrorCode> {
    #[cfg(windows)]
    {
        let ok = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if ok == 0 {
            return Err(FatalErrorCode::ProcessDllHardeningFailed);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(FatalErrorCode::ProcessDllHardeningFailed)
    }
}

/// Validates that the host runtime platform satisfies minimum operating system build and architecture requirements.
///
/// Requires Windows major 10 and build >= 19044 (or `minimum_build`, whichever is higher).
/// Verifies native AMD64 CPU architecture via `GetNativeSystemInfo`, rejecting ARM64 emulation.
/// Non-Windows targets fail closed.
pub fn validate_runtime_platform(minimum_build: u32) -> Result<RuntimePlatform, FatalErrorCode> {
    #[cfg(windows)]
    {
        let effective_minimum = minimum_build.max(MINIMUM_WINDOWS_BUILD);

        let mut os_info: OSVERSIONINFOEXW = unsafe { std::mem::zeroed() };
        os_info.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOEXW>() as u32;

        let ok = unsafe { GetVersionExW(&mut os_info as *mut OSVERSIONINFOEXW as *mut _) };
        if ok == 0 {
            return Err(FatalErrorCode::UnsupportedOsVersion);
        }

        if os_info.dwMajorVersion != 10 || os_info.dwBuildNumber < effective_minimum {
            return Err(FatalErrorCode::UnsupportedOsVersion);
        }

        let mut sys_info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
        unsafe {
            GetNativeSystemInfo(&mut sys_info);
        }

        let arch = unsafe { sys_info.Anonymous.Anonymous.wProcessorArchitecture };
        if arch != PROCESSOR_ARCHITECTURE_AMD64 {
            return Err(FatalErrorCode::UnsupportedArchitecture);
        }

        Ok(RuntimePlatform {
            os_build: os_info.dwBuildNumber,
            architecture: Architecture::Amd64,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = minimum_build;
        Err(FatalErrorCode::UnsupportedOsVersion)
    }
}

#[cfg(windows)]
struct OwnedLocalMemory(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for OwnedLocalMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

#[cfg(windows)]
struct OwnedHandle(HANDLE);

#[cfg(windows)]
impl OwnedHandle {
    unsafe fn from_raw(h: HANDLE) -> Self {
        Self(h)
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

#[cfg(windows)]
impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn get_current_user_sid() -> Result<String, FatalErrorCode> {
    let mut token_handle: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_handle) };
    if ok == 0 || token_handle.is_null() {
        return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
    }
    let token = unsafe { OwnedHandle::from_raw(token_handle) };

    let mut return_length: u32 = 0;
    unsafe {
        GetTokenInformation(
            token.raw(),
            TOKEN_USER_CLASS,
            std::ptr::null_mut(),
            0,
            &mut return_length,
        );
    }
    if return_length == 0 {
        return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
    }

    let mut buf = vec![0u8; return_length as usize];
    let ok = unsafe {
        GetTokenInformation(
            token.raw(),
            TOKEN_USER_CLASS,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            return_length,
            &mut return_length,
        )
    };
    if ok == 0 {
        return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
    }

    let token_user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid = token_user.User.Sid;

    let mut string_sid_ptr: *mut u16 = std::ptr::null_mut();
    let conv_ok = unsafe { ConvertSidToStringSidW(sid, &mut string_sid_ptr) };
    if conv_ok == 0 || string_sid_ptr.is_null() {
        return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
    }
    let _mem_guard = OwnedLocalMemory(string_sid_ptr as *mut std::ffi::c_void);

    let mut len = 0;
    unsafe {
        while *string_sid_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(string_sid_ptr, len);
        let os_str = std::ffi::OsString::from_wide(slice);
        os_str
            .into_string()
            .map_err(|_| FatalErrorCode::SessionMutexAcquisitionFailed)
    }
}

#[cfg(windows)]
fn verify_mutex_security(handle: HANDLE, user_sid: &str) -> Result<bool, FatalErrorCode> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Ok(false);
    }

    unsafe {
        let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_dacl: *mut ACL = std::ptr::null_mut();
        let mut p_sacl: *mut ACL = std::ptr::null_mut();
        let mut p_owner: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_group: *mut std::ffi::c_void = std::ptr::null_mut();

        let status = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            &mut p_owner,
            &mut p_group,
            &mut p_dacl as *mut _ as *mut *mut _,
            &mut p_sacl as *mut _ as *mut *mut _,
            &mut p_sd,
        );

        if status != 0 || p_sd.is_null() || p_dacl.is_null() {
            if !p_sd.is_null() {
                LocalFree(p_sd);
            }
            return Ok(false);
        }
        let _sd_guard = OwnedLocalMemory(p_sd);

        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if GetSecurityDescriptorControl(p_sd, &mut control, &mut revision) == 0 {
            return Ok(false);
        }

        if (control & SE_DACL_PROTECTED) == 0 || (control & SE_DACL_PRESENT) == 0 {
            return Ok(false);
        }

        let mut acl_size_info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        let acl_info_ok = GetAclInformation(
            p_dacl as *const ACL,
            &mut acl_size_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        );
        if acl_info_ok == 0 || acl_size_info.AceCount != 3 {
            return Ok(false);
        }

        let mut found_user = false;
        let mut found_system = false;
        let mut found_admins = false;

        for i in 0..acl_size_info.AceCount {
            let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(p_dacl as *const ACL, i, &mut p_ace) == 0 || p_ace.is_null() {
                return Ok(false);
            }

            let ace_header = &*(p_ace as *const ACE_HEADER);
            if ace_header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                return Ok(false);
            }

            if ace_header.AceFlags != 0 {
                return Ok(false);
            }

            let ace = &*(p_ace as *const ACCESS_ALLOWED_ACE);

            if ace.Mask != MUTEX_ALL_ACCESS && ace.Mask != GENERIC_ALL {
                return Ok(false);
            }

            let sid_ptr = &ace.SidStart as *const u32 as *mut std::ffi::c_void;
            if IsValidSid(sid_ptr) == 0 {
                return Ok(false);
            }

            let mut string_sid_ptr: *mut u16 = std::ptr::null_mut();
            if ConvertSidToStringSidW(sid_ptr, &mut string_sid_ptr) == 0 || string_sid_ptr.is_null()
            {
                return Ok(false);
            }
            let _str_guard = OwnedLocalMemory(string_sid_ptr as *mut std::ffi::c_void);

            let mut len = 0;
            while *string_sid_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(string_sid_ptr, len);
            let ace_sid_str = std::ffi::OsString::from_wide(slice)
                .to_string_lossy()
                .into_owned();

            if ace_sid_str == user_sid {
                if found_user {
                    return Ok(false);
                }
                found_user = true;
            } else if ace_sid_str == "S-1-5-18" {
                if found_system {
                    return Ok(false);
                }
                found_system = true;
            } else if ace_sid_str == "S-1-5-32-544" {
                if found_admins {
                    return Ok(false);
                }
                found_admins = true;
            } else {
                return Ok(false);
            }
        }

        Ok(found_user && found_system && found_admins)
    }
}

#[cfg(windows)]
fn acquire_session_mutex_internal(name: &str) -> Result<SessionAcquisition, FatalErrorCode> {
    let user_sid = get_current_user_sid()?;
    let sddl = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)", user_sid);
    let mut sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

    let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_mut_ptr(),
            SDDL_REVISION_1,
            &mut p_sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || p_sd.is_null() {
        return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
    }
    let _sd_guard = OwnedLocalMemory(p_sd);

    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: p_sd,
        bInheritHandle: 0,
    };

    let name_wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe { CreateMutexW(&mut sa, 1, name_wide.as_ptr()) };

    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
    }

    let last_err = unsafe { GetLastError() };

    if last_err == ERROR_ALREADY_EXISTS {
        let valid = verify_mutex_security(handle, &user_sid)?;
        unsafe {
            CloseHandle(handle);
        }
        if !valid {
            return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
        }
        Ok(SessionAcquisition::AlreadyRunning)
    } else {
        let valid = verify_mutex_security(handle, &user_sid)?;
        if !valid {
            unsafe {
                ReleaseMutex(handle);
                CloseHandle(handle);
            }
            return Err(FatalErrorCode::SessionMutexAcquisitionFailed);
        }
        Ok(SessionAcquisition::Acquired(SessionGuard {
            handle,
            _not_send_sync: std::marker::PhantomData,
        }))
    }
}

#[cfg(not(windows))]
fn acquire_session_mutex_internal(_name: &str) -> Result<SessionAcquisition, FatalErrorCode> {
    Err(FatalErrorCode::SessionMutexAcquisitionFailed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    fn make_unique_test_mutex_name() -> String {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        format!(r"Local\PatchTrayInstaller-UnitTest-{pid}-{id}")
    }

    #[test]
    fn test_platform_current_host_pass() {
        let platform = validate_runtime_platform(0)
            .expect("Host platform validation should succeed on supported OS");
        assert!(platform.os_build() >= MINIMUM_WINDOWS_BUILD);
        assert_eq!(platform.architecture(), Architecture::Amd64);
        assert_eq!(platform.os_build, platform.os_build());
        assert_eq!(platform.architecture, platform.architecture());
    }

    #[test]
    fn test_platform_unsupported_high_build_fails() {
        let err = validate_runtime_platform(999_999).expect_err("High build requirement must fail");
        assert_eq!(err, FatalErrorCode::UnsupportedOsVersion);
    }

    #[test]
    fn test_unique_session_mutex_first_acquired_second_already_running() {
        let mutex_name = make_unique_test_mutex_name();

        let first = SessionAcquisition::acquire_named(&mutex_name)
            .expect("First acquisition should succeed");
        match first {
            SessionAcquisition::Acquired(ref _guard) => {
                let second = SessionAcquisition::acquire_named(&mutex_name)
                    .expect("Second acquisition check should succeed");
                match second {
                    SessionAcquisition::AlreadyRunning => {}
                    SessionAcquisition::Acquired(_) => {
                        panic!("Second acquisition while guard is held must return AlreadyRunning");
                    }
                }
            }
            SessionAcquisition::AlreadyRunning => {
                panic!("First acquisition on unique name must return Acquired");
            }
        }
    }

    #[test]
    fn test_session_mutex_release_and_reacquire() {
        let mutex_name = make_unique_test_mutex_name();

        {
            let first = SessionAcquisition::acquire_named(&mutex_name)
                .expect("First acquisition should succeed");
            assert!(matches!(first, SessionAcquisition::Acquired(_)));
        } // guard dropped here, releasing mutex and closing handle

        let second = SessionAcquisition::acquire_named(&mutex_name)
            .expect("Re-acquisition after drop should succeed");
        assert!(matches!(second, SessionAcquisition::Acquired(_)));
    }

    #[test]
    fn test_insecure_precreated_mutex_rejected() {
        let mutex_name = make_unique_test_mutex_name();
        let name_wide: Vec<u16> = mutex_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // Create an insecure mutex with null DACL / Everyone access: D:(A;;GA;;;WD) without protection
        let sddl = "D:(A;;GA;;;WD)";
        let mut sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();

        let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(ok, 0);
        let _sd_guard = OwnedLocalMemory(p_sd);

        let mut sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: p_sd,
            bInheritHandle: 0,
        };

        let handle = unsafe { CreateMutexW(&mut sa, 1, name_wide.as_ptr()) };
        assert!(!handle.is_null() && handle != INVALID_HANDLE_VALUE);
        let _handle_guard = unsafe { OwnedHandle::from_raw(handle) };

        // Attempting to acquire the squatted/insecure mutex must fail with SessionMutexAcquisitionFailed
        let res = SessionAcquisition::acquire_named(&mutex_name);
        assert_eq!(
            res.unwrap_err(),
            FatalErrorCode::SessionMutexAcquisitionFailed
        );
    }

    #[test]
    fn test_debug_redaction() {
        let platform = RuntimePlatform {
            os_build: 19044,
            architecture: Architecture::Amd64,
        };
        let debug_str = format!("{platform:?}");
        assert_eq!(
            debug_str,
            "RuntimePlatform { os_build: 19044, architecture: Amd64 }"
        );

        let mutex_name = make_unique_test_mutex_name();
        let acq = SessionAcquisition::acquire_named(&mutex_name).unwrap();
        let acq_debug = format!("{acq:?}");
        assert_eq!(acq_debug, "Acquired(SessionGuard)");
        assert!(!acq_debug.contains(&mutex_name));

        let already_running = SessionAcquisition::AlreadyRunning;
        let ar_debug = format!("{already_running:?}");
        assert_eq!(ar_debug, "AlreadyRunning");
    }

    #[test]
    fn test_hardening_function_success() {
        let res = initialize_process_hardening();
        assert!(res.is_ok());
    }
}
