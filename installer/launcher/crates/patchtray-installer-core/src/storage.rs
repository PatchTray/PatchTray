#![deny(unsafe_op_in_unsafe_fn)]

//! Secure Windows filesystem storage, run directory management, locked payload sink,
//! and conservative deferred cleanup.

use crate::payload::ApprovedPayload;
use crate::{FatalErrorCode, ResponseSink, WarningCode};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use subtle::ConstantTimeEq;

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND,
        ERROR_PATH_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    },
    Security::{
        AclSizeInformation,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SE_FILE_OBJECT,
        },
        GetAce, GetAclInformation, GetSecurityDescriptorControl, GetTokenInformation, IsValidSid,
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, CONTAINER_INHERIT_ACE,
        DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES, SE_DACL_PRESENT,
        SE_DACL_PROTECTED, SYSTEM_MANDATORY_LABEL_ACE, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, FileAttributeTagInfo, FileDispositionInfo, FileIdInfo,
        FileRenameInfo, FlushFileBuffers, GetFileInformationByHandleEx, GetFileSizeEx, ReOpenFile,
        RemoveDirectoryW, SetEndOfFile, SetFileInformationByHandle, SetFilePointerEx, CREATE_NEW,
        DELETE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
        FILE_BEGIN, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
        WRITE_DAC, WRITE_OWNER,
    },
    System::{Com::CoTaskMemFree, Threading::GetCurrentProcess},
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

#[cfg(windows)]
const SDDL_REVISION_1: u32 = 1;
#[cfg(windows)]
const TOKEN_USER_CLASS: i32 = 1;

// Win32 Security and FileSystem constants not present in windows-sys 0.59
#[cfg(windows)]
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
#[cfg(windows)]
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
#[cfg(windows)]
const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x1;
#[cfg(windows)]
const SYSTEM_MANDATORY_LABEL_NO_READ_UP: u32 = 0x2;
#[cfg(windows)]
const REQUIRED_MANDATORY_LABEL_MASK: u32 =
    SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_READ_UP;
#[cfg(windows)]
const GENERIC_ALL: u32 = 0x1000_0000;
#[cfg(windows)]
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn WriteFile(
        h_file: HANDLE,
        lp_buffer: *const u8,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn ReadFile(
        h_file: HANDLE,
        lp_buffer: *mut u8,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut std::ffi::c_void,
    ) -> i32;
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

/// Fixed ownership marker file name placed in every launcher run directory.
pub const LAUNCHER_OWNER_MARKER: &str = ".pti-owner";
/// Expected exact contents of the launcher v1 ownership marker.
pub const LAUNCHER_OWNER_MARKER_CONTENT: &[u8] = b"PatchTray-Launcher-v1\n";
/// Partial download payload filename.
pub const PAYLOAD_PART_FILENAME: &str = "PatchTraySetup.exe.part";
/// Final verified payload executable filename.
pub const PAYLOAD_FINAL_FILENAME: &str = "PatchTraySetup.exe";

/// Stable 128-bit volume and file identity captured from an open handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    /// Volume serial number.
    pub volume_serial_number: u64,
    /// 128-bit file ID.
    pub file_id: [u8; 16],
}

/// Crate-private RAII wrapper around a Win32 `HANDLE` ensuring safe release on drop.
#[derive(Debug)]
pub(crate) struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Wraps a raw Win32 HANDLE.
    ///
    /// # Safety
    /// Caller must guarantee `handle` is a valid, owned Win32 handle or `INVALID_HANDLE_VALUE` / null.
    pub(crate) unsafe fn from_raw(handle: HANDLE) -> Self {
        Self(handle)
    }

    /// Returns the raw underlying HANDLE.
    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// Returns whether the handle is valid.
    pub(crate) fn is_valid(&self) -> bool {
        self.0 != std::ptr::null_mut() && self.0 != INVALID_HANDLE_VALUE
    }

    /// Consumes the wrapper and returns the raw HANDLE without closing it.
    pub(crate) fn into_raw(mut self) -> HANDLE {
        let h = self.0;
        self.0 = INVALID_HANDLE_VALUE;
        h
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.is_valid() {
            #[cfg(windows)]
            unsafe {
                CloseHandle(self.0);
            }
            self.0 = INVALID_HANDLE_VALUE;
        }
    }
}

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

/// Purpose-built RAII wrapper for LocalFree memory.
#[cfg(windows)]
struct OwnedLocalMemory(*mut std::ffi::c_void);

#[cfg(windows)]
impl Drop for OwnedLocalMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Purpose-built RAII wrapper for CoTaskMemFree memory.
#[cfg(windows)]
struct OwnedCoTaskMemory(*mut u16);

#[cfg(windows)]
impl Drop for OwnedCoTaskMemory {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(self.0 as *mut std::ffi::c_void);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Helper to convert a Rust Path to a null-terminated UTF-16 wide string.
pub fn to_wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Generates a cryptographically random 16-byte identifier using OS RNG.
pub fn generate_secure_random_hex() -> Result<String, FatalErrorCode> {
    let mut bytes = [0u8; 16];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        extern "system" {
            fn BCryptGenRandom(
                h_algorithm: *mut std::ffi::c_void,
                pb_buffer: *mut u8,
                cb_buffer: u32,
                dw_flags: u32,
            ) -> i32;
        }
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x00000002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(FatalErrorCode::StorageRandomnessFailed);
        }
    }
    #[cfg(not(windows))]
    {
        return Err(FatalErrorCode::StorageRandomnessFailed);
    }

    let mut hex = String::with_capacity(32);
    for b in bytes {
        hex.push_str(&format!("{b:02x}"));
    }
    Ok(hex)
}

/// Resolves `%LOCALAPPDATA%` strictly via the Windows Known Folder API.
///
/// Never relies on `%LOCALAPPDATA%` environment variable expansion.
pub fn get_known_folder_local_appdata() -> Result<PathBuf, FatalErrorCode> {
    #[cfg(windows)]
    {
        let mut path_ptr: *mut u16 = std::ptr::null_mut();
        let hr = unsafe {
            SHGetKnownFolderPath(
                &FOLDERID_LocalAppData,
                0,
                std::ptr::null_mut(),
                &mut path_ptr,
            )
        };
        if hr < 0 || path_ptr.is_null() {
            return Err(FatalErrorCode::StorageDaclInitFailed);
        }
        let _guard = OwnedCoTaskMemory(path_ptr);

        let mut len = 0;
        unsafe {
            while *path_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(path_ptr, len);
            Ok(PathBuf::from(OsString::from_wide(slice)))
        }
    }
    #[cfg(not(windows))]
    {
        Err(FatalErrorCode::StorageDaclInitFailed)
    }
}

/// Inspects whether a given path is an NTFS reparse point (symlink, junction, mount point).
pub fn is_reparse_point(path: &Path) -> Result<bool, FatalErrorCode> {
    #[cfg(windows)]
    {
        let wide = to_wide_path(path);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let err = unsafe { GetLastError() };
            if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
                return Ok(false);
            }
            return Err(FatalErrorCode::StorageDaclInitFailed);
        }
        let owned = unsafe { OwnedHandle::from_raw(handle) };
        let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                owned.raw(),
                FileAttributeTagInfo,
                &mut tag_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(FatalErrorCode::StorageDaclInitFailed);
        }
        Ok((tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(false)
    }
}

/// Obtains the current user's SID formatted as an SDDL SID string.
#[cfg(windows)]
pub fn get_current_user_sid_string() -> Result<String, FatalErrorCode> {
    let mut token_handle: HANDLE = std::ptr::null_mut();
    let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_handle) };
    if ok == 0 {
        return Err(FatalErrorCode::StorageDaclInitFailed);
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
        return Err(FatalErrorCode::StorageDaclInitFailed);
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
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }

    let token_user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let sid = token_user.User.Sid;

    let mut string_sid_ptr: *mut u16 = std::ptr::null_mut();
    let conv_ok = unsafe { ConvertSidToStringSidW(sid, &mut string_sid_ptr) };
    if conv_ok == 0 || string_sid_ptr.is_null() {
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    let _mem_guard = OwnedLocalMemory(string_sid_ptr as *mut std::ffi::c_void);

    let mut len = 0;
    unsafe {
        while *string_sid_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(string_sid_ptr, len);
        let os_str = OsString::from_wide(slice);
        os_str
            .into_string()
            .map_err(|_| FatalErrorCode::StorageDaclInitFailed)
    }
}

/// Creates a secure directory with protected DACL (User, SYSTEM, Administrators) with inheritable ACEs and Medium MIC label.
#[cfg(windows)]
pub(crate) fn create_secure_directory(
    dir_path: &Path,
    user_sid: &str,
) -> Result<(), FatalErrorCode> {
    // SDDL Explanation:
    // D:P                          - Protected DACL (SE_DACL_PROTECTED), blocks broader inheritance from parent
    // (A;OICI;GA;;;{user_sid})     - Allow Generic All to Current User (Object Inherit + Container Inherit)
    // (A;OICI;GA;;;SY)             - Allow Generic All to NT AUTHORITY\SYSTEM (OI + CI)
    // (A;OICI;GA;;;BA)             - Allow Generic All to BUILTIN\Administrators (OI + CI)
    // S:(ML;OICI;NWNR;;;ME)        - SACL: Mandatory Label, No-Write-Up + No-Read-Up, Medium integrity (ME), Inheritable (OI + CI)
    let sddl = format!(
        "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)",
        user_sid
    );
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
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    let _sd_guard = OwnedLocalMemory(p_sd);

    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: p_sd,
        bInheritHandle: 0,
    };

    let path_wide = to_wide_path(dir_path);
    let created = unsafe { CreateDirectoryW(path_wide.as_ptr(), &mut sa) };
    if created == 0 {
        let err = unsafe { GetLastError() };
        if err != ERROR_ALREADY_EXISTS {
            return Err(FatalErrorCode::StorageDaclInitFailed);
        }
    }

    Ok(())
}

/// Builds the Win32 `SECURITY_ATTRIBUTES` for a secure ordinary file with protected DACL
/// (User, SYSTEM, Administrators) with non-inheritable full control (AceFlags = 0) and Medium MIC label.
#[cfg(windows)]
fn build_file_security_attributes(
    user_sid: &str,
) -> Result<(OwnedLocalMemory, SECURITY_ATTRIBUTES), FatalErrorCode> {
    let sddl = format!(
        "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NWNR;;;ME)",
        user_sid
    );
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
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    let guard = OwnedLocalMemory(p_sd);

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: p_sd,
        bInheritHandle: 0,
    };

    Ok((guard, sa))
}

/// Creates an ordinary file with `CREATE_NEW`, explicit protected file DACL (User, SYSTEM, Administrators)
/// with non-inheritable full control (AceFlags = 0), Medium MIC label (AceFlags = 0), and caller-provided
/// desired access and share mode.
///
/// Verifies no-reparse point and exact file DACL and MIC by retained handle before returning `OwnedHandle`.
#[cfg(windows)]
pub(crate) fn create_secure_file(
    file_path: &Path,
    user_sid: &str,
    desired_access: u32,
    share_mode: u32,
) -> Result<OwnedHandle, FatalErrorCode> {
    let (_sd, mut sa) = build_file_security_attributes(user_sid)?;
    let wide = to_wide_path(file_path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            desired_access,
            share_mode,
            &mut sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    let owned = unsafe { OwnedHandle::from_raw(handle) };
    let verified = verify_file_handle_security(owned.raw(), user_sid)?;
    if !verified {
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    Ok(owned)
}

#[cfg(not(windows))]
pub(crate) fn create_secure_file(
    _file_path: &Path,
    _user_sid: &str,
    _desired_access: u32,
    _share_mode: u32,
) -> Result<OwnedHandle, FatalErrorCode> {
    Err(FatalErrorCode::StorageDaclInitFailed)
}

/// Verifies that an open ordinary file handle has a protected DACL granting access exclusively
/// to Current User, SYSTEM, and Administrators, with non-inheritable full control (AceFlags = 0),
/// Medium MIC label (AceFlags = 0), and is not an NTFS reparse point.
#[cfg(windows)]
pub(crate) fn verify_file_handle_security(
    handle: HANDLE,
    user_sid: &str,
) -> Result<bool, FatalErrorCode> {
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Ok(false);
    }

    unsafe {
        // 1. Verify no reparse point by FileAttributeTagInfo
        let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = std::mem::zeroed();
        let ok = GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            &mut tag_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        );
        if ok == 0 || (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Ok(false);
        }

        // 2. Query DACL and SACL (LABEL_SECURITY_INFORMATION)
        let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_dacl: *mut ACL = std::ptr::null_mut();
        let mut p_sacl: *mut ACL = std::ptr::null_mut();
        let mut p_owner: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_group: *mut std::ffi::c_void = std::ptr::null_mut();

        let status = GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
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

        // 3. Verify SE_DACL_PROTECTED control flag and SE_DACL_PRESENT
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if GetSecurityDescriptorControl(p_sd, &mut control, &mut revision) == 0 {
            return Ok(false);
        }

        if (control & SE_DACL_PROTECTED) == 0 || (control & SE_DACL_PRESENT) == 0 {
            return Ok(false);
        }

        // 4. Verify DACL ACEs: exactly 3 ACEs with AceFlags = 0 and full control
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

            // Verify full control mask
            if ace.Mask != FILE_ALL_ACCESS && ace.Mask != GENERIC_ALL {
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
            let ace_sid_str = OsString::from_wide(slice).to_string_lossy().into_owned();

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
                // Unexpected/broader SID!
                return Ok(false);
            }
        }

        if !found_user || !found_system || !found_admins {
            return Ok(false);
        }

        // 5. Verify Mandatory Label (MIC) in SACL: exactly one ACE, type mandatory label, exact Medium SID, exact NW|NR mask, AceFlags = 0
        if p_sacl.is_null() {
            return Ok(false);
        }

        let mut sacl_size_info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        let sacl_info_ok = GetAclInformation(
            p_sacl as *const ACL,
            &mut sacl_size_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        );
        if sacl_info_ok == 0 || sacl_size_info.AceCount != 1 {
            return Ok(false);
        }

        let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
        if GetAce(p_sacl as *const ACL, 0, &mut p_ace) == 0 || p_ace.is_null() {
            return Ok(false);
        }

        let ace_header = &*(p_ace as *const ACE_HEADER);
        if ace_header.AceType != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
            return Ok(false);
        }

        if ace_header.AceFlags != 0 {
            return Ok(false);
        }

        let ace = &*(p_ace as *const SYSTEM_MANDATORY_LABEL_ACE);
        if ace.Mask != REQUIRED_MANDATORY_LABEL_MASK {
            return Ok(false);
        }

        let sid_ptr = &ace.SidStart as *const u32 as *mut std::ffi::c_void;
        if IsValidSid(sid_ptr) == 0 {
            return Ok(false);
        }

        let mut string_sid_ptr: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid_ptr, &mut string_sid_ptr) == 0 || string_sid_ptr.is_null() {
            return Ok(false);
        }
        let _str_guard = OwnedLocalMemory(string_sid_ptr as *mut std::ffi::c_void);

        let mut len = 0;
        while *string_sid_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(string_sid_ptr, len);
        let mic_sid_str = OsString::from_wide(slice).to_string_lossy().into_owned();

        // Medium Mandatory Level: S-1-16-8192
        if mic_sid_str != "S-1-16-8192" {
            return Ok(false);
        }

        Ok(true)
    }
}

/// Verifies that an open handle has a protected DACL granting access exclusively
/// to Current User, SYSTEM, and Administrators, with inheritable full control and Medium MIC label.
#[cfg(windows)]
pub(crate) fn verify_handle_security(
    handle: HANDLE,
    user_sid: &str,
) -> Result<bool, FatalErrorCode> {
    unsafe {
        let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_dacl: *mut ACL = std::ptr::null_mut();
        let mut p_sacl: *mut ACL = std::ptr::null_mut();
        let mut p_owner: *mut std::ffi::c_void = std::ptr::null_mut();
        let mut p_group: *mut std::ffi::c_void = std::ptr::null_mut();

        let status = GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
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

        // 1. Verify SE_DACL_PROTECTED control flag and SE_DACL_PRESENT
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        if GetSecurityDescriptorControl(p_sd, &mut control, &mut revision) == 0 {
            return Ok(false);
        }

        if (control & SE_DACL_PROTECTED) == 0 || (control & SE_DACL_PRESENT) == 0 {
            return Ok(false);
        }

        // 2. Verify DACL ACEs: exactly 3 ACEs with exact OI|CI inheritance and full control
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

        const EXPECTED_INHERITANCE: u8 = (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE) as u8;

        for i in 0..acl_size_info.AceCount {
            let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
            if GetAce(p_dacl as *const ACL, i, &mut p_ace) == 0 || p_ace.is_null() {
                return Ok(false);
            }

            let ace_header = &*(p_ace as *const ACE_HEADER);
            if ace_header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                return Ok(false);
            }

            if ace_header.AceFlags != EXPECTED_INHERITANCE {
                return Ok(false);
            }

            let ace = &*(p_ace as *const ACCESS_ALLOWED_ACE);

            // Verify full control mask
            if ace.Mask != FILE_ALL_ACCESS && ace.Mask != GENERIC_ALL {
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
            let ace_sid_str = OsString::from_wide(slice).to_string_lossy().into_owned();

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
                // Unexpected/broader SID!
                return Ok(false);
            }
        }

        if !found_user || !found_system || !found_admins {
            return Ok(false);
        }

        // 3. Verify Mandatory Label (MIC) in SACL: exactly one ACE, type mandatory label, exact Medium SID, exact NW|NR mask, exact OI|CI flags
        if p_sacl.is_null() {
            return Ok(false);
        }

        let mut sacl_size_info: ACL_SIZE_INFORMATION = std::mem::zeroed();
        let sacl_info_ok = GetAclInformation(
            p_sacl as *const ACL,
            &mut sacl_size_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        );
        if sacl_info_ok == 0 || sacl_size_info.AceCount != 1 {
            return Ok(false);
        }

        let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
        if GetAce(p_sacl as *const ACL, 0, &mut p_ace) == 0 || p_ace.is_null() {
            return Ok(false);
        }

        let ace_header = &*(p_ace as *const ACE_HEADER);
        if ace_header.AceType != SYSTEM_MANDATORY_LABEL_ACE_TYPE {
            return Ok(false);
        }

        if ace_header.AceFlags != EXPECTED_INHERITANCE {
            return Ok(false);
        }

        let ace = &*(p_ace as *const SYSTEM_MANDATORY_LABEL_ACE);
        if ace.Mask != REQUIRED_MANDATORY_LABEL_MASK {
            return Ok(false);
        }

        let sid_ptr = &ace.SidStart as *const u32 as *mut std::ffi::c_void;
        if IsValidSid(sid_ptr) == 0 {
            return Ok(false);
        }

        let mut string_sid_ptr: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid_ptr, &mut string_sid_ptr) == 0 || string_sid_ptr.is_null() {
            return Ok(false);
        }
        let _str_guard = OwnedLocalMemory(string_sid_ptr as *mut std::ffi::c_void);

        let mut len = 0;
        while *string_sid_ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(string_sid_ptr, len);
        let mic_sid_str = OsString::from_wide(slice).to_string_lossy().into_owned();

        // Medium Mandatory Level: S-1-16-8192
        if mic_sid_str != "S-1-16-8192" {
            return Ok(false);
        }

        Ok(true)
    }
}

/// Verifies that a directory or file has a protected DACL granting access exclusively
/// to Current User, SYSTEM, and Administrators, with inheritable full control and Medium MIC label.
pub fn verify_directory_security(dir_path: &Path, user_sid: &str) -> Result<bool, FatalErrorCode> {
    #[cfg(windows)]
    {
        let wide = to_wide_path(dir_path);
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Ok(false);
        }
        let owned = unsafe { OwnedHandle::from_raw(handle) };

        let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                owned.raw(),
                FileAttributeTagInfo,
                &mut tag_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 || (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Ok(false);
        }

        verify_handle_security(owned.raw(), user_sid)
    }
    #[cfg(not(windows))]
    {
        let _ = (dir_path, user_sid);
        Ok(true)
    }
}

#[cfg(windows)]
fn set_secure_directory_security(dir_path: &Path, user_sid: &str) -> Result<(), FatalErrorCode> {
    let sddl = format!(
        "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)",
        user_sid
    );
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
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    let _sd_guard = OwnedLocalMemory(p_sd);

    let wide = to_wide_path(dir_path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            WRITE_DAC | WRITE_OWNER | READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    let owned = unsafe { OwnedHandle::from_raw(handle) };

    let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            owned.raw(),
            FileAttributeTagInfo,
            &mut tag_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }
    if (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(FatalErrorCode::StorageReparsePointDetected);
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn SetKernelObjectSecurity(
            handle: HANDLE,
            security_information: u32,
            security_descriptor: *mut std::ffi::c_void,
        ) -> i32;
    }

    let status = unsafe {
        SetKernelObjectSecurity(
            owned.raw(),
            DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION
                | LABEL_SECURITY_INFORMATION,
            p_sd,
        )
    };

    if status == 0 {
        return Err(FatalErrorCode::StorageDaclInitFailed);
    }

    Ok(())
}

/// Recursively verifies ancestor hierarchy against reparse points, creates launcher-owned directories securely,
/// and verifies exact protected DACL and Medium MIC security after creation or discovery.
pub fn ensure_secure_storage_roots(
    local_appdata: &Path,
) -> Result<(PathBuf, PathBuf), FatalErrorCode> {
    #[cfg(windows)]
    {
        let patchtray_root = local_appdata.join("PatchTray");
        if patchtray_root.exists() {
            if is_reparse_point(&patchtray_root)? {
                return Err(FatalErrorCode::StorageReparsePointDetected);
            }
        } else {
            std::fs::create_dir(&patchtray_root)
                .map_err(|_| FatalErrorCode::StorageDaclInitFailed)?;
            if is_reparse_point(&patchtray_root)? {
                return Err(FatalErrorCode::StorageReparsePointDetected);
            }
        }

        let installer_root = patchtray_root.join("Installer");
        let temp_root = installer_root.join("Temp");
        let logs_root = installer_root.join("Logs");

        let launcher_ancestors = [&installer_root, &temp_root, &logs_root];
        let user_sid = get_current_user_sid_string()?;

        for dir in launcher_ancestors {
            if dir.exists() {
                if is_reparse_point(dir)? {
                    return Err(FatalErrorCode::StorageReparsePointDetected);
                }
                if !verify_directory_security(dir, &user_sid)? {
                    set_secure_directory_security(dir, &user_sid)?;
                    if !verify_directory_security(dir, &user_sid)? {
                        return Err(FatalErrorCode::StorageDaclInitFailed);
                    }
                }
            } else {
                create_secure_directory(dir, &user_sid)?;
                if is_reparse_point(dir)? {
                    return Err(FatalErrorCode::StorageReparsePointDetected);
                }
                if !verify_directory_security(dir, &user_sid)? {
                    return Err(FatalErrorCode::StorageDaclInitFailed);
                }
            }
        }

        Ok((temp_root, logs_root))
    }
    #[cfg(not(windows))]
    {
        let temp_root = local_appdata
            .join("PatchTray")
            .join("Installer")
            .join("Temp");
        let logs_root = local_appdata
            .join("PatchTray")
            .join("Installer")
            .join("Logs");
        std::fs::create_dir_all(&temp_root).map_err(|_| FatalErrorCode::StorageDaclInitFailed)?;
        std::fs::create_dir_all(&logs_root).map_err(|_| FatalErrorCode::StorageDaclInitFailed)?;
        Ok((temp_root, logs_root))
    }
}

/// Represents an isolated, secure launcher run directory beneath `%LOCALAPPDATA%\PatchTray\Installer\Temp`.
pub struct RunDirectory {
    path: PathBuf,
    user_sid: String,
    dir_handle: OwnedHandle,
    armed: bool,
    retained: bool,
    cleaning: bool,
}

impl std::fmt::Debug for RunDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunDirectory")
            .field("path", &"[redacted]")
            .field("user_sid", &"[redacted]")
            .finish()
    }
}

impl RunDirectory {
    /// Returns the crate-private directory handle.
    #[allow(dead_code)]
    pub(crate) fn dir_handle(&self) -> &OwnedHandle {
        &self.dir_handle
    }

    /// Arms best-effort failure cleanup on drop if not explicitly retained.
    pub fn arm_failure_cleanup(&mut self) {
        self.armed = true;
    }

    /// Retains the run directory and its contents after successful execution handoff.
    pub fn retain_after_successful_handoff(&mut self) {
        self.retained = true;
    }

    /// Returns whether failure cleanup is currently armed.
    pub fn is_armed(&self) -> bool {
        self.armed
    }

    /// Returns whether retention after successful handoff has been requested.
    pub fn is_retained(&self) -> bool {
        self.retained
    }

    /// Creates a fresh atomically initialized run directory with protected DACL, MIC, and marker file.
    ///
    /// Fails with `FatalErrorCode::StorageDaclInitFailed` on any name collision or creation failure.
    pub fn create_in_temp_root(temp_root: &Path) -> Result<Self, FatalErrorCode> {
        if is_reparse_point(temp_root)? {
            return Err(FatalErrorCode::StorageReparsePointDetected);
        }

        #[cfg(windows)]
        let user_sid = get_current_user_sid_string()?;
        #[cfg(not(windows))]
        let user_sid = "S-1-5-21-mock-sid".to_string();

        #[cfg(windows)]
        {
            if !verify_directory_security(temp_root, &user_sid)? {
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }
        }

        let random_name = generate_secure_random_hex()?;
        let run_path = temp_root.join(random_name);

        #[cfg(windows)]
        let dir_handle = {
            // Atomically create directory with security attributes; MUST fail on collision
            let sddl = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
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
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }
            let _sd_guard = OwnedLocalMemory(p_sd);

            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            let path_wide = to_wide_path(&run_path);
            let created = unsafe { CreateDirectoryW(path_wide.as_ptr(), &mut sa) };
            if created == 0 {
                // Fails on collision or any creation error
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }

            // Open the fresh directory no-follow with READ_CONTROL | FILE_READ_ATTRIBUTES | DELETE,
            // omitting FILE_SHARE_DELETE to prevent rename or deletion while the handle is retained.
            let handle = unsafe {
                CreateFileW(
                    path_wide.as_ptr(),
                    READ_CONTROL | FILE_READ_ATTRIBUTES | DELETE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                let _ = unsafe { RemoveDirectoryW(path_wide.as_ptr()) };
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }
            let owned_dir_handle = unsafe { OwnedHandle::from_raw(handle) };

            let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    owned_dir_handle.raw(),
                    FileAttributeTagInfo,
                    &mut tag_info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                )
            };
            if ok == 0 || (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                drop(owned_dir_handle);
                let _ = unsafe { RemoveDirectoryW(path_wide.as_ptr()) };
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }

            // Immediately verify created directory security by open handle
            let verified = verify_handle_security(owned_dir_handle.raw(), &user_sid)?;
            if !verified {
                drop(owned_dir_handle);
                let _ = unsafe { RemoveDirectoryW(path_wide.as_ptr()) };
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }

            owned_dir_handle
        };
        #[cfg(not(windows))]
        let dir_handle = {
            std::fs::create_dir(&run_path).map_err(|_| FatalErrorCode::StorageDaclInitFailed)?;
            unsafe { OwnedHandle::from_raw(std::ptr::null_mut()) }
        };

        // Write launcher-v1 ownership marker with create-new and exclusive locking semantics
        let marker_path = run_path.join(LAUNCHER_OWNER_MARKER);
        #[cfg(windows)]
        {
            let marker_file = match create_secure_file(
                &marker_path,
                &user_sid,
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ,
            ) {
                Ok(h) => h,
                Err(_) => {
                    drop(dir_handle);
                    let _ = unsafe { RemoveDirectoryW(to_wide_path(&run_path).as_ptr()) };
                    return Err(FatalErrorCode::StorageDaclInitFailed);
                }
            };

            let mut written: u32 = 0;
            let write_ok = unsafe {
                WriteFile(
                    marker_file.raw(),
                    LAUNCHER_OWNER_MARKER_CONTENT.as_ptr(),
                    LAUNCHER_OWNER_MARKER_CONTENT.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            if write_ok == 0 || (written as usize) != LAUNCHER_OWNER_MARKER_CONTENT.len() {
                drop(marker_file);
                drop(dir_handle);
                let _ = unsafe { RemoveDirectoryW(to_wide_path(&run_path).as_ptr()) };
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }
            let flush_ok = unsafe { FlushFileBuffers(marker_file.raw()) };
            if flush_ok == 0 {
                drop(marker_file);
                drop(dir_handle);
                let _ = unsafe { RemoveDirectoryW(to_wide_path(&run_path).as_ptr()) };
                return Err(FatalErrorCode::StorageDaclInitFailed);
            }
        }
        #[cfg(not(windows))]
        {
            std::fs::write(&marker_path, LAUNCHER_OWNER_MARKER_CONTENT)
                .map_err(|_| FatalErrorCode::StorageDaclInitFailed)?;
        }

        Ok(Self {
            path: run_path,
            user_sid,
            dir_handle,
            armed: false,
            retained: false,
            cleaning: false,
        })
    }

    /// Returns the absolute path to this run directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the user SID string bound to this run directory.
    pub fn user_sid(&self) -> &str {
        &self.user_sid
    }
}

impl Drop for RunDirectory {
    fn drop(&mut self) {
        if self.armed && !self.retained && !self.cleaning {
            self.cleaning = true;
            // Close and release the retained directory handle first so conservative cleanup
            // can open the directory with DELETE access without sharing violations.
            let _ = std::mem::replace(&mut self.dir_handle, unsafe {
                #[cfg(windows)]
                {
                    OwnedHandle::from_raw(INVALID_HANDLE_VALUE)
                }
                #[cfg(not(windows))]
                {
                    OwnedHandle::from_raw(std::ptr::null_mut())
                }
            });

            if let Some(temp_root) = self.path.parent() {
                let _ = clean_deferred_temp_directories(temp_root, Duration::ZERO);
            }
        }
    }
}

/// Internal expected metadata for locked payload finalization.
struct ExpectedPayloadMetadata<'a> {
    size: u64,
    sha256_bytes: &'a [u8; 32],
    version: semver::Version,
    feed_id: &'a str,
    feed_key_id: &'a str,
    updater_signature_envelope: &'a str,
}

/// Concrete locked download sink holding an exclusive-write file handle (handle A).
///
/// Implements [`ResponseSink`] to stream downloaded chunks, maintain running SHA-256,
/// support safe truncate/reset on request retries, and atomically rename on finalization.
/// Holds handle A (`GENERIC_READ | GENERIC_WRITE | DELETE`, `FILE_SHARE_READ`) during streaming.
pub struct LockedPayloadSink {
    handle: OwnedHandle,
    part_path: PathBuf,
    final_path: PathBuf,
    run_dir: PathBuf,
    user_sid: String,
    hasher: Sha256,
    bytes_written: u64,
    expected_size: u64,
    finalized: bool,
}

impl std::fmt::Debug for LockedPayloadSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockedPayloadSink")
            .field("part_path", &"[redacted]")
            .field("final_path", &"[redacted]")
            .field("run_dir", &"[redacted]")
            .field("user_sid", &"[redacted]")
            .field("bytes_written", &self.bytes_written)
            .field("expected_size", &self.expected_size)
            .field("finalized", &self.finalized)
            .finish()
    }
}

impl LockedPayloadSink {
    /// Creates a new locked payload sink in the provided run directory.
    ///
    /// Opens `PatchTraySetup.exe.part` with `CREATE_NEW`, `GENERIC_READ | GENERIC_WRITE | DELETE`,
    /// and `FILE_SHARE_READ` sharing mode (denying shared write and shared delete).
    pub fn create(run_dir: &RunDirectory, expected_size: u64) -> Result<Self, FatalErrorCode> {
        let part_path = run_dir.path().join(PAYLOAD_PART_FILENAME);
        let final_path = run_dir.path().join(PAYLOAD_FINAL_FILENAME);

        #[cfg(windows)]
        {
            let owned_handle = create_secure_file(
                &part_path,
                run_dir.user_sid(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ,
            )
            .map_err(|_| FatalErrorCode::PayloadStorageWriteFailed)?;

            Ok(Self {
                handle: owned_handle,
                part_path,
                final_path,
                run_dir: run_dir.path().to_path_buf(),
                user_sid: run_dir.user_sid().to_string(),
                hasher: Sha256::new(),
                bytes_written: 0,
                expected_size,
                finalized: false,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (part_path, final_path, expected_size);
            Err(FatalErrorCode::PayloadStorageWriteFailed)
        }
    }

    /// Returns the path to the partial download file.
    pub fn part_path(&self) -> &Path {
        &self.part_path
    }

    /// Verifies exact size and constant-time SHA-256 hash match against `ApprovedPayload`,
    /// flushes file buffers, performs atomic handle-based rename to fully qualified final path,
    /// captures stable file identity, transitions handle chain A -> B -> C, binds the path
    /// back to C, and rereads C from offset zero before returning `LockedPayload` holding C.
    pub fn finalize(self, approved: &ApprovedPayload) -> Result<LockedPayload, FatalErrorCode> {
        let expected = ExpectedPayloadMetadata {
            size: approved.size(),
            sha256_bytes: approved.sha256_bytes(),
            version: approved.version().clone(),
            feed_id: approved.feed_id(),
            feed_key_id: approved.feed_key_id(),
            updater_signature_envelope: approved.updater_signature_envelope(),
        };
        self.finalize_internal(expected)
    }

    /// Internal finalization implementation accepting decoupled expected metadata.
    fn finalize_internal(
        mut self,
        expected: ExpectedPayloadMetadata<'_>,
    ) -> Result<LockedPayload, FatalErrorCode> {
        if self.bytes_written != expected.size {
            return Err(FatalErrorCode::PayloadSizeMismatch);
        }

        let computed_hash = self.hasher.clone().finalize();
        let expected_hash = expected.sha256_bytes;
        if computed_hash.as_slice().ct_eq(expected_hash).unwrap_u8() != 1 {
            return Err(FatalErrorCode::PayloadHashMismatch);
        }

        #[cfg(windows)]
        {
            // 1. Flush file buffers on handle A
            let flush_ok = unsafe { FlushFileBuffers(self.handle.raw()) };
            if flush_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // 2. Verify file size by handle A
            let mut file_size: i64 = 0;
            let size_ok = unsafe { GetFileSizeEx(self.handle.raw(), &mut file_size) };
            if size_ok == 0 || file_size < 0 || (file_size as u64) != expected.size {
                return Err(FatalErrorCode::PayloadSizeMismatch);
            }

            // 3. Atomic same-directory rename by handle supplying the fully qualified final path
            let final_path_wide: Vec<u16> = to_wide_path(&self.final_path);
            let rename_chars_len = final_path_wide.len() - 1;
            let rename_bytes_len = rename_chars_len * std::mem::size_of::<u16>();
            let info_size = std::mem::size_of::<FILE_RENAME_INFO>() + rename_bytes_len;
            let mut info_buf = vec![0u8; info_size];

            let rename_info = unsafe { &mut *(info_buf.as_mut_ptr() as *mut FILE_RENAME_INFO) };
            rename_info.Anonymous.ReplaceIfExists = 0; // Reject existing target
            rename_info.RootDirectory = std::ptr::null_mut();
            rename_info.FileNameLength = rename_bytes_len as u32;

            unsafe {
                let dest_ptr = rename_info.FileName.as_mut_ptr();
                std::ptr::copy_nonoverlapping(final_path_wide.as_ptr(), dest_ptr, rename_chars_len);
            }

            let rename_ok = unsafe {
                SetFileInformationByHandle(
                    self.handle.raw(),
                    FileRenameInfo,
                    info_buf.as_ptr() as *const std::ffi::c_void,
                    info_size as u32,
                )
            };
            if rename_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // 4. Capture stable Volume and File ID on handle A
            let mut file_id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
            let id_ok = unsafe {
                GetFileInformationByHandleEx(
                    self.handle.raw(),
                    FileIdInfo,
                    &mut file_id_info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            };
            if id_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            let file_identity = FileIdentity {
                volume_serial_number: file_id_info.VolumeSerialNumber,
                file_id: file_id_info.FileId.Identifier,
            };

            // 5. Transition A -> B:
            // B via ReOpenFile(A, GENERIC_READ, FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE, FILE_FLAG_OPEN_REPARSE_POINT)
            // Note: Do NOT pass FILE_ATTRIBUTE_NORMAL to ReOpenFile.
            let handle_b_raw = unsafe {
                ReOpenFile(
                    self.handle.raw(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    FILE_FLAG_OPEN_REPARSE_POINT,
                )
            };
            if handle_b_raw == INVALID_HANDLE_VALUE {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            let owned_b = unsafe { OwnedHandle::from_raw(handle_b_raw) };

            // Verify B: no-reparse / exact DACL + MIC
            if !verify_file_handle_security(owned_b.raw(), &self.user_sid)? {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // Verify B: FileId equals A
            let mut b_id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
            let b_id_ok = unsafe {
                GetFileInformationByHandleEx(
                    owned_b.raw(),
                    FileIdInfo,
                    &mut b_id_info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            };
            if b_id_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            if b_id_info.VolumeSerialNumber != file_identity.volume_serial_number
                || b_id_info.FileId.Identifier != file_identity.file_id
            {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // Close A deterministically only after B is valid.
            let old_a = std::mem::replace(&mut self.handle, unsafe {
                OwnedHandle::from_raw(INVALID_HANDLE_VALUE)
            });
            drop(old_a);

            // 6. Transition B -> C:
            // C via ReOpenFile(B, GENERIC_READ | DELETE, FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT)
            let handle_c_raw = unsafe {
                ReOpenFile(
                    owned_b.raw(),
                    GENERIC_READ | DELETE,
                    FILE_SHARE_READ,
                    FILE_FLAG_OPEN_REPARSE_POINT,
                )
            };
            if handle_c_raw == INVALID_HANDLE_VALUE {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            let owned_c = unsafe { OwnedHandle::from_raw(handle_c_raw) };

            // Verify C: no-reparse / exact DACL + MIC
            if !verify_file_handle_security(owned_c.raw(), &self.user_sid)? {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // Verify C: FileId equals A/B
            let mut c_id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
            let c_id_ok = unsafe {
                GetFileInformationByHandleEx(
                    owned_c.raw(),
                    FileIdInfo,
                    &mut c_id_info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            };
            if c_id_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            if c_id_info.VolumeSerialNumber != file_identity.volume_serial_number
                || c_id_info.FileId.Identifier != file_identity.file_id
            {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // Close B only after C is valid.
            drop(owned_b);

            // 7. Path binding check:
            // Bind the path used by CreateProcess back to C: open final_path no-follow with
            // read-attributes/control desired access and a share mode compatible with C
            // (must share delete because C requests DELETE), verify exact security/reparse
            // and same FileId, then close path-check handle.
            let path_check_raw = unsafe {
                CreateFileW(
                    final_path_wide.as_ptr(),
                    READ_CONTROL | FILE_READ_ATTRIBUTES,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if path_check_raw == INVALID_HANDLE_VALUE {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            let path_check_handle = unsafe { OwnedHandle::from_raw(path_check_raw) };

            if !verify_file_handle_security(path_check_handle.raw(), &self.user_sid)? {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            let mut path_check_id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
            let path_check_id_ok = unsafe {
                GetFileInformationByHandleEx(
                    path_check_handle.raw(),
                    FileIdInfo,
                    &mut path_check_id_info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            };
            if path_check_id_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            if path_check_id_info.VolumeSerialNumber != file_identity.volume_serial_number
                || path_check_id_info.FileId.Identifier != file_identity.file_id
            {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            drop(path_check_handle);

            // 8. Reread C from offset zero, enforcing exact expected size and constant-time SHA-256
            let mut seek_pos: i64 = 0;
            let seek_ok = unsafe { SetFilePointerEx(owned_c.raw(), 0, &mut seek_pos, FILE_BEGIN) };
            if seek_ok == 0 || seek_pos != 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            let mut reread_hasher = Sha256::new();
            let mut total_read: u64 = 0;
            let mut read_buf = [0u8; 65536];
            loop {
                let mut bytes_read: u32 = 0;
                let read_ok = unsafe {
                    ReadFile(
                        owned_c.raw(),
                        read_buf.as_mut_ptr(),
                        read_buf.len() as u32,
                        &mut bytes_read,
                        std::ptr::null_mut(),
                    )
                };
                if read_ok == 0 {
                    return Err(FatalErrorCode::PayloadStorageWriteFailed);
                }
                if bytes_read == 0 {
                    break;
                }
                reread_hasher.update(&read_buf[..bytes_read as usize]);
                total_read = total_read
                    .checked_add(bytes_read as u64)
                    .ok_or(FatalErrorCode::PayloadSizeMismatch)?;
                if total_read > expected.size {
                    return Err(FatalErrorCode::PayloadSizeMismatch);
                }
            }

            if total_read != expected.size {
                return Err(FatalErrorCode::PayloadSizeMismatch);
            }

            let reread_hash = reread_hasher.finalize();
            if reread_hash
                .as_slice()
                .ct_eq(expected.sha256_bytes)
                .unwrap_u8()
                != 1
            {
                return Err(FatalErrorCode::PayloadHashMismatch);
            }

            let mut reset_pos: i64 = 0;
            let reset_ok =
                unsafe { SetFilePointerEx(owned_c.raw(), 0, &mut reset_pos, FILE_BEGIN) };
            if reset_ok == 0 || reset_pos != 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }

            // 9. All verification passed; mark sink finalized and mint LockedPayload holding C
            self.finalized = true;

            Ok(LockedPayload {
                handle: owned_c,
                final_path: self.final_path.clone(),
                run_dir: self.run_dir.clone(),
                file_identity,
                version: expected.version,
                feed_id: expected.feed_id.to_string(),
                feed_key_id: expected.feed_key_id.to_string(),
                expected_size: expected.size,
                expected_sha256: *expected.sha256_bytes,
                updater_signature_envelope: expected.updater_signature_envelope.to_string(),
                handoff_completed: false,
                _sealed: (),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = expected;
            Err(FatalErrorCode::PayloadStorageWriteFailed)
        }
    }
}

impl ResponseSink for LockedPayloadSink {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), FatalErrorCode> {
        if chunk.len() > (u32::MAX as usize) {
            return Err(FatalErrorCode::PayloadStorageWriteFailed);
        }

        let new_total = self
            .bytes_written
            .checked_add(chunk.len() as u64)
            .ok_or(FatalErrorCode::PayloadSizeMismatch)?;

        if new_total > self.expected_size {
            return Err(FatalErrorCode::PayloadSizeMismatch);
        }

        #[cfg(windows)]
        {
            let mut offset = 0;
            while offset < chunk.len() {
                let to_write = (chunk.len() - offset).min(u32::MAX as usize) as u32;
                let mut written: u32 = 0;
                let ok = unsafe {
                    WriteFile(
                        self.handle.raw(),
                        chunk[offset..].as_ptr(),
                        to_write,
                        &mut written,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    return Err(FatalErrorCode::PayloadStorageWriteFailed);
                }
                offset += written as usize;
            }
        }

        self.hasher.update(chunk);
        self.bytes_written = new_total;
        Ok(())
    }

    fn reset(&mut self) -> Result<(), FatalErrorCode> {
        #[cfg(windows)]
        {
            let mut new_pos: i64 = 0;
            let seek_ok =
                unsafe { SetFilePointerEx(self.handle.raw(), 0, &mut new_pos, FILE_BEGIN) };
            if seek_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
            let trunc_ok = unsafe { SetEndOfFile(self.handle.raw()) };
            if trunc_ok == 0 {
                return Err(FatalErrorCode::PayloadStorageWriteFailed);
            }
        }

        self.hasher = Sha256::new();
        self.bytes_written = 0;
        Ok(())
    }

    fn bytes_written(&self) -> u64 {
        self.bytes_written
    }
}

impl Drop for LockedPayloadSink {
    fn drop(&mut self) {
        if !self.finalized && self.handle.is_valid() {
            #[cfg(windows)]
            {
                let mut disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
                unsafe {
                    SetFileInformationByHandle(
                        self.handle.raw(),
                        FileDispositionInfo,
                        &mut disp as *mut _ as *const std::ffi::c_void,
                        std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                    );
                }
            }
        }
    }
}

/// An opaque, verified, locked payload capability.
///
/// Holds the non-cloneable final file handle C (`GENERIC_READ | DELETE`, `FILE_SHARE_READ`, no write),
/// stable volume/file ID, target executable path, and feed authentication metadata.
/// Handle C is held open through process creation to prevent concurrent file tampering while
/// permitting loader execution.
pub struct LockedPayload {
    handle: OwnedHandle,
    final_path: PathBuf,
    run_dir: PathBuf,
    file_identity: FileIdentity,
    version: semver::Version,
    feed_id: String,
    feed_key_id: String,
    expected_size: u64,
    expected_sha256: [u8; 32],
    updater_signature_envelope: String,
    handoff_completed: bool,
    _sealed: (),
}

impl std::fmt::Debug for LockedPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockedPayload")
            .field("final_path", &"[redacted]")
            .field("run_dir", &"[redacted]")
            .field("file_identity", &"[redacted]")
            .field("version", &"[redacted]")
            .field("feed_id", &"[redacted]")
            .field("feed_key_id", &"[redacted]")
            .field("expected_size", &self.expected_size)
            .field("expected_sha256", &"[redacted]")
            .field("updater_signature_envelope", &"[redacted]")
            .field("handoff_completed", &self.handoff_completed)
            .finish()
    }
}

impl LockedPayload {
    /// Returns the crate-private locked file handle.
    #[allow(dead_code)]
    pub(crate) fn handle(&self) -> &OwnedHandle {
        &self.handle
    }

    /// Marks the payload handoff as completed, disarming best-effort deletion on drop.
    #[allow(dead_code)]
    pub(crate) fn mark_handoff_complete(&mut self) {
        self.handoff_completed = true;
    }

    /// Returns the final executable path.
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Returns the owning run directory path.
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    /// Returns the stable volume and file identity.
    pub fn file_identity(&self) -> FileIdentity {
        self.file_identity
    }

    /// Returns the validated payload semantic version.
    pub fn version(&self) -> &semver::Version {
        &self.version
    }

    /// Returns the correlation feed ID.
    pub fn feed_id(&self) -> &str {
        &self.feed_id
    }

    /// Returns the feed public key ID.
    pub fn feed_key_id(&self) -> &str {
        &self.feed_key_id
    }

    /// Returns the expected payload size in bytes.
    pub fn expected_size(&self) -> u64 {
        self.expected_size
    }

    /// Returns the expected 32-byte SHA-256 hash.
    pub fn expected_sha256(&self) -> &[u8; 32] {
        &self.expected_sha256
    }

    /// Returns the 4-line Minisign updater signature envelope.
    pub fn updater_signature_envelope(&self) -> &str {
        &self.updater_signature_envelope
    }
}

impl Drop for LockedPayload {
    fn drop(&mut self) {
        if !self.handoff_completed {
            #[cfg(windows)]
            {
                if self.handle.is_valid() {
                    let mut disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
                    unsafe {
                        SetFileInformationByHandle(
                            self.handle.raw(),
                            FileDispositionInfo,
                            &mut disp as *mut _ as *const std::ffi::c_void,
                            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                        );
                    }
                }
            }
        }
    }
}

/// Summary of conservative deferred temporary storage cleanup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupSummary {
    /// Number of stale temporary run directories successfully removed.
    pub cleaned_dirs: usize,
    /// Number of temporary run directories retained (due to age, locks, or foreign files).
    pub retained_dirs: usize,
    /// Non-fatal warnings encountered during cleanup.
    pub warnings: Vec<WarningCode>,
}

fn is_expected_run_dir_name(name: &str) -> bool {
    name.len() == 32 && name.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// Conservatively cleans stale launcher run directories older than the given threshold.
///
/// Rules:
/// 1. Temp root is opened and retained no-follow with `READ_CONTROL | FILE_READ_ATTRIBUTES` and no `FILE_SHARE_DELETE`.
///    Directory security is verified by handle before enumeration. If root cannot be proven, returns a warning-only summary.
/// 2. For each candidate directory, opens no-follow with `DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES` and no `FILE_SHARE_DELETE`,
///    rejects reparse points, verifies exact directory security by handle, and enumerates children only while the retained handle
///    prevents replacement.
/// 3. Inventories all children before deletion. Only `.pti-owner` marker, part payload, and final payload files are allowed;
///    no subdirectories. Opens each child no-follow with `DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES` (and `GENERIC_READ` for marker),
///    verifying exact secure file descriptor by handle and detecting active write/delete locks. Marker bytes are read and verified
///    from offset zero.
/// 4. Sets disposition by handle on payloads first, marker last, and directory handle last. No `std::fs::remove_*`, `DeleteFileW`,
///    `RemoveDirectoryW`, or recursion is used on the Windows cleanup path. Marker is preserved until all payload deletions succeed.
/// 5. Retains candidate and emits `DeferredCleanupWarning` on any error or unexpected condition. Non-directory/foreign root entries are never deleted.
#[cfg(windows)]
pub fn clean_deferred_temp_directories(
    temp_root: &Path,
    age_threshold: Duration,
) -> Result<CleanupSummary, FatalErrorCode> {
    let root_wide = to_wide_path(temp_root);
    let root_handle_raw = unsafe {
        CreateFileW(
            root_wide.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };

    if root_handle_raw == INVALID_HANDLE_VALUE {
        let err = unsafe { GetLastError() };
        if err == ERROR_FILE_NOT_FOUND || err == ERROR_PATH_NOT_FOUND {
            return Ok(CleanupSummary {
                cleaned_dirs: 0,
                retained_dirs: 0,
                warnings: Vec::new(),
            });
        }
        return Ok(CleanupSummary {
            cleaned_dirs: 0,
            retained_dirs: 0,
            warnings: vec![WarningCode::DeferredCleanupWarning],
        });
    }

    let _root_handle = unsafe { OwnedHandle::from_raw(root_handle_raw) };

    let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            _root_handle.raw(),
            FileAttributeTagInfo,
            &mut tag_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Ok(CleanupSummary {
            cleaned_dirs: 0,
            retained_dirs: 0,
            warnings: vec![WarningCode::DeferredCleanupWarning],
        });
    }
    if (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(FatalErrorCode::StorageReparsePointDetected);
    }

    let user_sid = match get_current_user_sid_string() {
        Ok(s) => s,
        Err(_) => return Err(FatalErrorCode::StorageDaclInitFailed),
    };

    let root_secure = verify_handle_security(_root_handle.raw(), &user_sid)?;
    if !root_secure {
        // Root cannot be proven: retain any candidate directories with warning and never delete
        let mut summary = CleanupSummary {
            cleaned_dirs: 0,
            retained_dirs: 0,
            warnings: vec![WarningCode::DeferredCleanupWarning],
        };
        if let Ok(entries) = std::fs::read_dir(temp_root) {
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type() {
                    if ft.is_dir() {
                        summary.retained_dirs += 1;
                    }
                }
            }
        }
        return Ok(summary);
    }

    let mut summary = CleanupSummary {
        cleaned_dirs: 0,
        retained_dirs: 0,
        warnings: Vec::new(),
    };

    let entries = match std::fs::read_dir(temp_root) {
        Ok(e) => e,
        Err(_) => {
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            return Ok(summary);
        }
    };

    let now = SystemTime::now();

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        if !file_type.is_dir() {
            // Non-directory root entries are ignored and never deleted
            continue;
        }

        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !is_expected_run_dir_name(&name_str) {
            // Foreign directory in root: retain and warn, never delete
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        let timestamp = metadata
            .modified()
            .or_else(|_| metadata.created())
            .unwrap_or(now);
        let age = now.duration_since(timestamp).unwrap_or(Duration::ZERO);
        if age < age_threshold {
            // Recent candidate; retain without warning
            summary.retained_dirs += 1;
            continue;
        }

        // Open candidate directory no-follow with DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES and no FILE_SHARE_DELETE
        let path_wide = to_wide_path(&path);
        let dir_h = unsafe {
            CreateFileW(
                path_wide.as_ptr(),
                DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if dir_h == INVALID_HANDLE_VALUE {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }
        let dir_handle = unsafe { OwnedHandle::from_raw(dir_h) };

        // Reject reparse points on directory handle
        let mut dir_tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir_handle.raw(),
                FileAttributeTagInfo,
                &mut dir_tag_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 || (dir_tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        // Verify exact directory security by handle
        let dir_sec_ok = match verify_handle_security(dir_handle.raw(), &user_sid) {
            Ok(s) => s,
            Err(_) => false,
        };
        if !dir_sec_ok {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        // Inventory children while retained dir_handle prevents replacement
        let sub_entries = match std::fs::read_dir(&path) {
            Ok(e) => e,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        enum ChildType {
            Marker,
            Payload,
        }

        struct ChildItem {
            child_type: ChildType,
            handle: OwnedHandle,
        }

        let mut child_items: Vec<ChildItem> = Vec::new();
        let mut has_marker = false;
        let mut inventory_failed = false;

        for sub_res in sub_entries {
            let sub_entry = match sub_res {
                Ok(s) => s,
                Err(_) => {
                    inventory_failed = true;
                    break;
                }
            };

            let sub_file_type = match sub_entry.file_type() {
                Ok(ft) => ft,
                Err(_) => {
                    inventory_failed = true;
                    break;
                }
            };

            if sub_file_type.is_dir() {
                // Subdirectories strictly disallowed
                inventory_failed = true;
                break;
            }

            let sub_name = sub_entry.file_name();
            let sub_name_str = sub_name.to_string_lossy();

            let child_type = match sub_name_str.as_ref() {
                LAUNCHER_OWNER_MARKER => {
                    if has_marker {
                        // Duplicate marker
                        inventory_failed = true;
                        break;
                    }
                    has_marker = true;
                    ChildType::Marker
                }
                PAYLOAD_PART_FILENAME | PAYLOAD_FINAL_FILENAME => ChildType::Payload,
                _ => {
                    inventory_failed = true;
                    break;
                }
            };

            let sub_wide = to_wide_path(&sub_entry.path());
            let desired_access = match child_type {
                ChildType::Marker => DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | GENERIC_READ,
                ChildType::Payload => DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES,
            };

            let child_h = unsafe {
                CreateFileW(
                    sub_wide.as_ptr(),
                    desired_access,
                    FILE_SHARE_READ,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if child_h == INVALID_HANDLE_VALUE {
                inventory_failed = true;
                break;
            }
            let child_handle = unsafe { OwnedHandle::from_raw(child_h) };

            // Verify exact file security by handle
            let child_sec_ok = match verify_file_handle_security(child_handle.raw(), &user_sid) {
                Ok(s) => s,
                Err(_) => false,
            };
            if !child_sec_ok {
                inventory_failed = true;
                break;
            }

            // For marker, verify exact bytes through retained handle from offset 0
            if let ChildType::Marker = child_type {
                let mut file_size: i64 = 0;
                let size_ok = unsafe { GetFileSizeEx(child_handle.raw(), &mut file_size) };
                if size_ok == 0 || file_size != (LAUNCHER_OWNER_MARKER_CONTENT.len() as i64) {
                    inventory_failed = true;
                    break;
                }

                let seek_ok = unsafe {
                    SetFilePointerEx(child_handle.raw(), 0, std::ptr::null_mut(), FILE_BEGIN)
                };
                if seek_ok == 0 {
                    inventory_failed = true;
                    break;
                }

                let mut buf = vec![0u8; LAUNCHER_OWNER_MARKER_CONTENT.len() + 1];
                let mut bytes_read: u32 = 0;
                let read_ok = unsafe {
                    ReadFile(
                        child_handle.raw(),
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut bytes_read,
                        std::ptr::null_mut(),
                    )
                };
                if read_ok == 0
                    || (bytes_read as usize) != LAUNCHER_OWNER_MARKER_CONTENT.len()
                    || &buf[..bytes_read as usize] != LAUNCHER_OWNER_MARKER_CONTENT
                {
                    inventory_failed = true;
                    break;
                }
            }

            child_items.push(ChildItem {
                child_type,
                handle: child_handle,
            });
        }

        if inventory_failed || !has_marker {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        // Separate payload items and marker item
        let mut payload_items = Vec::new();
        let mut marker_item = None;
        for item in child_items {
            match item.child_type {
                ChildType::Payload => payload_items.push(item),
                ChildType::Marker => marker_item = Some(item),
            }
        }

        let marker_item = match marker_item {
            Some(m) => m,
            None => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        // 1. Set disposition by handle on payloads first
        let mut payload_disp_failed = false;
        for p in &payload_items {
            let mut disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
            let ok = unsafe {
                SetFileInformationByHandle(
                    p.handle.raw(),
                    FileDispositionInfo,
                    &mut disp as *mut _ as *const std::ffi::c_void,
                    std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                )
            };
            if ok == 0 {
                payload_disp_failed = true;
                break;
            }
        }

        if payload_disp_failed {
            // Preserve marker until all payload deletion calls succeed
            drop(payload_items);
            drop(marker_item);
            drop(dir_handle);
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        // Drop payload handles so deletion commits before marker/directory
        drop(payload_items);

        // 2. Set disposition by handle on marker last among child files
        let mut marker_disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        let marker_ok = unsafe {
            SetFileInformationByHandle(
                marker_item.handle.raw(),
                FileDispositionInfo,
                &mut marker_disp as *mut _ as *const std::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if marker_ok == 0 {
            drop(marker_item);
            drop(dir_handle);
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        // Drop marker handle so deletion commits before directory
        drop(marker_item);

        // 3. Set disposition by handle on directory
        let mut dir_disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        let dir_disp_ok = unsafe {
            SetFileInformationByHandle(
                dir_handle.raw(),
                FileDispositionInfo,
                &mut dir_disp as *mut _ as *const std::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if dir_disp_ok == 0 {
            drop(dir_handle);
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        // Drop directory handle so directory deletion completes
        drop(dir_handle);
        summary.cleaned_dirs += 1;
    }

    Ok(summary)
}

#[cfg(not(windows))]
pub fn clean_deferred_temp_directories(
    temp_root: &Path,
    age_threshold: Duration,
) -> Result<CleanupSummary, FatalErrorCode> {
    if !temp_root.exists() {
        return Ok(CleanupSummary {
            cleaned_dirs: 0,
            retained_dirs: 0,
            warnings: Vec::new(),
        });
    }

    if is_reparse_point(temp_root)? {
        return Err(FatalErrorCode::StorageReparsePointDetected);
    }

    let mut summary = CleanupSummary {
        cleaned_dirs: 0,
        retained_dirs: 0,
        warnings: Vec::new(),
    };

    let entries = match std::fs::read_dir(temp_root) {
        Ok(e) => e,
        Err(_) => {
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            return Ok(summary);
        }
    };

    let now = SystemTime::now();

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        if !file_type.is_dir() {
            continue;
        }

        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !is_expected_run_dir_name(&name_str) {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        let timestamp = metadata
            .modified()
            .or_else(|_| metadata.created())
            .unwrap_or(now);
        let age = now.duration_since(timestamp).unwrap_or(Duration::ZERO);
        if age < age_threshold {
            summary.retained_dirs += 1;
            continue;
        }

        let sub_entries = match std::fs::read_dir(&path) {
            Ok(e) => e,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        let mut payload_files = Vec::new();
        let mut has_marker = false;
        let mut foreign_or_error = false;

        for sub_res in sub_entries {
            let sub = match sub_res {
                Ok(s) => s,
                Err(_) => {
                    foreign_or_error = true;
                    break;
                }
            };

            let sub_path = sub.path();
            let sub_name = sub.file_name();
            let sub_name_str = sub_name.to_string_lossy();

            match sub_name_str.as_ref() {
                PAYLOAD_PART_FILENAME | PAYLOAD_FINAL_FILENAME => {
                    payload_files.push(sub_path);
                }
                LAUNCHER_OWNER_MARKER => {
                    if has_marker {
                        foreign_or_error = true;
                        break;
                    }
                    has_marker = true;
                }
                _ => {
                    foreign_or_error = true;
                    break;
                }
            }
        }

        if foreign_or_error || !has_marker {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        let marker_path = path.join(LAUNCHER_OWNER_MARKER);
        let marker_content = match std::fs::read(&marker_path) {
            Ok(c) => c,
            Err(_) => {
                summary.retained_dirs += 1;
                summary.warnings.push(WarningCode::DeferredCleanupWarning);
                continue;
            }
        };

        if marker_content != LAUNCHER_OWNER_MARKER_CONTENT {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        let mut deletion_failed = false;
        for f in &payload_files {
            if std::fs::remove_file(f).is_err() {
                deletion_failed = true;
                break;
            }
        }

        if deletion_failed {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        if std::fs::remove_file(&marker_path).is_err() {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
            continue;
        }

        if std::fs::remove_dir(&path).is_err() {
            summary.retained_dirs += 1;
            summary.warnings.push(WarningCode::DeferredCleanupWarning);
        } else {
            summary.cleaned_dirs += 1;
        }
    }

    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, GENERIC_EXECUTE,
    };

    #[test]
    fn test_random_hex_generation() {
        let h1 = generate_secure_random_hex().expect("OS RNG hex generation");
        let h2 = generate_secure_random_hex().expect("OS RNG hex generation");
        assert_eq!(h1.len(), 32);
        assert_eq!(h2.len(), 32);
        assert_ne!(h1, h2);
    }

    #[test]
    fn test_known_folder_resolution() {
        let appdata =
            get_known_folder_local_appdata().expect("Known folder LocalAppData resolution");
        assert!(appdata.exists());
        assert!(appdata.is_dir());
    }

    #[test]
    fn test_run_directory_creation_and_marker() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        assert!(run_dir.path().exists());
        assert!(run_dir.path().is_dir());

        let marker = run_dir.path().join(LAUNCHER_OWNER_MARKER);
        assert!(marker.exists());
        let marker_bytes = std::fs::read(&marker).unwrap();
        assert_eq!(marker_bytes, LAUNCHER_OWNER_MARKER_CONTENT);

        #[cfg(windows)]
        {
            let is_secure = verify_directory_security(run_dir.path(), run_dir.user_sid()).unwrap();
            assert!(is_secure, "Run directory must have verified protected DACL");
        }

        let path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn test_verify_directory_security_rejects_unprotected_or_extra_ace() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let test_dir = appdata.join(format!(
                "test_sec_reject_{}",
                generate_secure_random_hex().unwrap()
            ));

            // 1. Create with extra Everyone ACE (DACL not strictly restricted)
            let sddl_extra = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)(A;OICI;GA;;;WD)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide: Vec<u16> = sddl_extra
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd,
                std::ptr::null_mut(),
            );
            let _sd_guard = OwnedLocalMemory(p_sd);

            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa);
            let verified = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified,
                "verify_directory_security must reject extra Everyone ACE"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());

            // 2. Create with missing Administrator ACE (only User and SYSTEM)
            let sddl_missing_admin = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide3: Vec<u16> = sddl_missing_admin
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd3: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide3.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd3,
                std::ptr::null_mut(),
            );
            let _sd_guard3 = OwnedLocalMemory(p_sd3);

            let mut sa3 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd3,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa3);
            let verified3 = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified3,
                "verify_directory_security must reject missing Administrator ACE"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());

            // 3. Create with empty DACL
            let sddl_empty = "D:PS:(ML;OICI;NWNR;;;ME)".to_string();
            let mut sddl_wide4: Vec<u16> = sddl_empty
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd4: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide4.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd4,
                std::ptr::null_mut(),
            );
            let _sd_guard4 = OwnedLocalMemory(p_sd4);

            let mut sa4 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd4,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa4);
            let verified4 = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified4,
                "verify_directory_security must reject empty DACL"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());
        }
    }

    #[test]
    fn test_verify_directory_security_rejects_duplicate_ace() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let test_dir = appdata.join(format!(
                "test_dup_ace_{}",
                generate_secure_random_hex().unwrap()
            ));

            // Duplicate user ACE replacing admin ACE (3 ACEs total: User, User, SYSTEM)
            let sddl_dup = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;{})(A;OICI;GA;;;SY)S:(ML;OICI;NWNR;;;ME)",
                user_sid, user_sid
            );
            let mut sddl_wide: Vec<u16> =
                sddl_dup.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd,
                std::ptr::null_mut(),
            );
            let _sd_guard = OwnedLocalMemory(p_sd);

            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa);
            let verified = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified,
                "verify_directory_security must reject duplicate User ACE / missing Admin ACE"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());
        }
    }

    #[test]
    fn test_verify_directory_security_rejects_absent_or_invalid_oici() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            // 1. Missing CI (OI only)
            let test_dir1 = appdata.join(format!(
                "test_oi_only_{}",
                generate_secure_random_hex().unwrap()
            ));
            let sddl1 = format!(
                "D:P(A;OI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide1: Vec<u16> = sddl1.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd1: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide1.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd1,
                std::ptr::null_mut(),
            );
            let _sd_guard1 = OwnedLocalMemory(p_sd1);
            let mut sa1 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd1,
                bInheritHandle: 0,
            };
            CreateDirectoryW(to_wide_path(&test_dir1).as_ptr(), &mut sa1);
            let v1 = verify_directory_security(&test_dir1, &user_sid).unwrap();
            assert!(!v1, "Must reject OI-only ACE (missing CI)");
            let _ = RemoveDirectoryW(to_wide_path(&test_dir1).as_ptr());

            // 2. Missing OI and CI (no inheritance)
            let test_dir2 = appdata.join(format!(
                "test_no_inherit_{}",
                generate_secure_random_hex().unwrap()
            ));
            let sddl2 = format!(
                "D:P(A;;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide2: Vec<u16> = sddl2.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd2: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide2.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd2,
                std::ptr::null_mut(),
            );
            let _sd_guard2 = OwnedLocalMemory(p_sd2);
            let mut sa2 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd2,
                bInheritHandle: 0,
            };
            CreateDirectoryW(to_wide_path(&test_dir2).as_ptr(), &mut sa2);
            let v2 = verify_directory_security(&test_dir2, &user_sid).unwrap();
            assert!(!v2, "Must reject ACE with absent inheritance");
            let _ = RemoveDirectoryW(to_wide_path(&test_dir2).as_ptr());

            // 3. Inherit-only ACE (IO flag present)
            let test_dir3 = appdata.join(format!(
                "test_io_flag_{}",
                generate_secure_random_hex().unwrap()
            ));
            let sddl3 = format!(
                "D:P(A;OICIIO;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide3: Vec<u16> = sddl3.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd3: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide3.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd3,
                std::ptr::null_mut(),
            );
            let _sd_guard3 = OwnedLocalMemory(p_sd3);
            let mut sa3 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd3,
                bInheritHandle: 0,
            };
            CreateDirectoryW(to_wide_path(&test_dir3).as_ptr(), &mut sa3);
            let v3 = verify_directory_security(&test_dir3, &user_sid).unwrap();
            assert!(!v3, "Must reject Inherit-Only ACE");
            let _ = RemoveDirectoryW(to_wide_path(&test_dir3).as_ptr());
        }
    }

    #[test]
    fn test_verify_directory_security_rejects_missing_or_invalid_mic() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let test_dir = appdata.join(format!(
                "test_mic_reject_{}",
                generate_secure_random_hex().unwrap()
            ));

            // 1. Missing SACL (no MIC label)
            let sddl_no_mic = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)",
                user_sid
            );
            let mut sddl_wide: Vec<u16> = sddl_no_mic
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd,
                std::ptr::null_mut(),
            );
            let _sd_guard = OwnedLocalMemory(p_sd);

            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa);
            let verified = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified,
                "verify_directory_security must reject missing MIC SACL"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());

            // 2. Insufficient MIC mask: NW only (missing NR)
            let sddl_nw_only = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NW;;;ME)",
                user_sid
            );
            let mut sddl_wide2: Vec<u16> = sddl_nw_only
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd2: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide2.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd2,
                std::ptr::null_mut(),
            );
            let _sd_guard2 = OwnedLocalMemory(p_sd2);

            let mut sa2 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd2,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa2);
            let verified2 = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified2,
                "verify_directory_security must reject MIC with only NW mask (missing NR)"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());

            // 3. Low integrity instead of Medium integrity
            let sddl_low_mic = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;LW)",
                user_sid
            );
            let mut sddl_wide3: Vec<u16> = sddl_low_mic
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd3: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide3.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd3,
                std::ptr::null_mut(),
            );
            let _sd_guard3 = OwnedLocalMemory(p_sd3);

            let mut sa3 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd3,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&test_dir).as_ptr(), &mut sa3);
            let verified3 = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                !verified3,
                "verify_directory_security must reject Low integrity MIC"
            );
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());
        }
    }

    #[test]
    fn test_verify_directory_security_rejects_sacl_variations() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            // 1. Extra ACE in SACL (mandatory label + system audit ACE)
            let test_dir1 = appdata.join(format!(
                "test_extra_sacl_{}",
                generate_secure_random_hex().unwrap()
            ));
            let sddl1 = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NWNR;;;ME)(AU;SA;WD;;;WD)",
                user_sid
            );
            let mut sddl_wide1: Vec<u16> = sddl1.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd1: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide1.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd1,
                std::ptr::null_mut(),
            );
            let _sd_guard1 = OwnedLocalMemory(p_sd1);
            let mut sa1 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd1,
                bInheritHandle: 0,
            };
            CreateDirectoryW(to_wide_path(&test_dir1).as_ptr(), &mut sa1);
            let v1 = verify_directory_security(&test_dir1, &user_sid).unwrap();
            assert!(!v1, "Must reject SACL with extra ACEs");
            let _ = RemoveDirectoryW(to_wide_path(&test_dir1).as_ptr());

            // 2. SACL MIC missing NW (NR only)
            let test_dir2 = appdata.join(format!(
                "test_mic_nr_only_{}",
                generate_secure_random_hex().unwrap()
            ));
            let sddl2 = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;OICI;NR;;;ME)",
                user_sid
            );
            let mut sddl_wide2: Vec<u16> = sddl2.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd2: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide2.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd2,
                std::ptr::null_mut(),
            );
            let _sd_guard2 = OwnedLocalMemory(p_sd2);
            let mut sa2 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd2,
                bInheritHandle: 0,
            };
            CreateDirectoryW(to_wide_path(&test_dir2).as_ptr(), &mut sa2);
            let v2 = verify_directory_security(&test_dir2, &user_sid).unwrap();
            assert!(!v2, "Must reject MIC with only NR mask (missing NW)");
            let _ = RemoveDirectoryW(to_wide_path(&test_dir2).as_ptr());

            // 3. SACL MIC missing OI|CI flags
            let test_dir3 = appdata.join(format!(
                "test_mic_no_oici_{}",
                generate_secure_random_hex().unwrap()
            ));
            let sddl3 = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)S:(ML;;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide3: Vec<u16> = sddl3.encode_utf16().chain(std::iter::once(0)).collect();
            let mut p_sd3: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide3.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd3,
                std::ptr::null_mut(),
            );
            let _sd_guard3 = OwnedLocalMemory(p_sd3);
            let mut sa3 = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd3,
                bInheritHandle: 0,
            };
            CreateDirectoryW(to_wide_path(&test_dir3).as_ptr(), &mut sa3);
            let v3 = verify_directory_security(&test_dir3, &user_sid).unwrap();
            assert!(!v3, "Must reject MIC with absent OI|CI inheritance flags");
            let _ = RemoveDirectoryW(to_wide_path(&test_dir3).as_ptr());
        }
    }

    #[test]
    fn test_set_secure_directory_security() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let test_dir = appdata.join(format!(
                "test_set_sec_{}",
                generate_secure_random_hex().unwrap()
            ));

            std::fs::create_dir(&test_dir).unwrap();

            let set_res = set_secure_directory_security(&test_dir, &user_sid);
            assert!(
                set_res.is_ok(),
                "set_secure_directory_security failed: {:?}",
                set_res
            );

            let is_sec = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(is_sec, "verify_directory_security must accept directory after set_secure_directory_security");

            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());
        }
    }

    #[test]
    fn test_verify_directory_security_rejects_reparse_point() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let target_dir = appdata.join(format!(
                "test_target_{}",
                generate_secure_random_hex().unwrap()
            ));
            let junction_dir = appdata.join(format!(
                "test_junc_{}",
                generate_secure_random_hex().unwrap()
            ));

            create_secure_directory(&target_dir, &user_sid).expect("create target");

            let output = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    junction_dir.to_str().unwrap(),
                    target_dir.to_str().unwrap(),
                ])
                .output();

            if let Ok(out) = output {
                if out.status.success() {
                    assert!(
                        is_reparse_point(&junction_dir).unwrap(),
                        "Junction must be detected as reparse point"
                    );
                    assert!(
                        !verify_directory_security(&junction_dir, &user_sid).unwrap(),
                        "verify_directory_security must reject reparse points"
                    );

                    let _ = std::process::Command::new("cmd")
                        .args(["/C", "rmdir", junction_dir.to_str().unwrap()])
                        .output();
                }
            }

            let _ = std::fs::remove_dir(&target_dir);
        }
    }

    #[test]
    fn test_verify_handle_security_positive() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let test_dir = appdata.join(format!(
                "test_handle_sec_{}",
                generate_secure_random_hex().unwrap()
            ));

            create_secure_directory(&test_dir, &user_sid).expect("create_secure_directory");

            let wide = to_wide_path(&test_dir);
            let handle = CreateFileW(
                wide.as_ptr(),
                READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            );
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let owned = OwnedHandle::from_raw(handle);

            let verified_handle = verify_handle_security(owned.raw(), &user_sid).unwrap();
            assert!(
                verified_handle,
                "verify_handle_security must accept securely created directory handle"
            );

            let verified_dir = verify_directory_security(&test_dir, &user_sid).unwrap();
            assert!(
                verified_dir,
                "verify_directory_security must accept securely created directory"
            );

            drop(owned);
            let _ = RemoveDirectoryW(to_wide_path(&test_dir).as_ptr());
        }
    }

    #[test]
    fn test_run_directory_retained_handle_locks_directory() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_dir_path = run_dir.path().to_path_buf();

        #[cfg(windows)]
        unsafe {
            // Attempting to remove the directory while RunDirectory is alive must fail
            assert!(
                std::fs::remove_dir(&run_dir_path).is_err(),
                "Must prevent directory deletion while RunDirectory handle is retained"
            );

            // Attempting to rename the directory while RunDirectory is alive must fail
            let target_rename =
                temp_root.join(format!("renamed_{}", generate_secure_random_hex().unwrap()));
            assert!(
                std::fs::rename(&run_dir_path, &target_rename).is_err(),
                "Must prevent directory rename while RunDirectory handle is retained"
            );

            // Win32 CreateFile with DELETE and FILE_SHARE_READ must fail with sharing violation
            let wide = to_wide_path(&run_dir_path);
            let handle = CreateFileW(
                wide.as_ptr(),
                DELETE,
                FILE_SHARE_READ,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            );
            assert_eq!(handle, INVALID_HANDLE_VALUE);
            assert_eq!(GetLastError(), ERROR_SHARING_VIOLATION);
        }

        // Dropping RunDirectory releases the retained handle
        drop(run_dir);

        // Now removal succeeds
        let _ = std::fs::remove_dir_all(&run_dir_path);
        assert!(!run_dir_path.exists());
    }

    #[test]
    fn test_locked_payload_sink_write_reset_retry() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let expected_size = 100u64;
        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        assert_eq!(sink.bytes_written(), 0);

        // Write first attempt chunk
        sink.write_chunk(b"first attempt garbage data").unwrap();
        assert_eq!(sink.bytes_written(), 26);

        // Reset for retry
        sink.reset().unwrap();
        assert_eq!(sink.bytes_written(), 0);

        // Write second attempt
        let chunk2 = [0x5Au8; 50];
        sink.write_chunk(&chunk2).unwrap();
        assert_eq!(sink.bytes_written(), 50);

        let chunk3 = [0x5Au8; 50];
        sink.write_chunk(&chunk3).unwrap();
        assert_eq!(sink.bytes_written(), 100);

        // Verify size overflow rejection
        let overflow = sink.write_chunk(b"extra");
        assert_eq!(overflow.unwrap_err(), FatalErrorCode::PayloadSizeMismatch);

        drop(sink);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_sink_drop_deletes_partial_file() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let part_file = run_dir.path().join(PAYLOAD_PART_FILENAME);
        let sink = LockedPayloadSink::create(&run_dir, 1024).unwrap();
        assert!(part_file.exists());

        // Dropping unfinalized sink must delete the partial file
        drop(sink);
        assert!(!part_file.exists());

        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_sink_finalize_success_and_identity_match() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"sample valid payload bytes for testing";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        let part_path = sink.part_path().to_path_buf();
        let final_path = run_dir.path().join(PAYLOAD_FINAL_FILENAME);

        assert!(part_path.exists());
        assert!(!final_path.exists());

        sink.write_chunk(payload_bytes).unwrap();

        // Capture FILE_ID_INFO from the open part handle before rename
        let part_identity = {
            #[cfg(windows)]
            unsafe {
                let mut info: FILE_ID_INFO = std::mem::zeroed();
                let ok = GetFileInformationByHandleEx(
                    sink.handle.raw(),
                    FileIdInfo,
                    &mut info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                );
                assert_ne!(ok, 0);
                FileIdentity {
                    volume_serial_number: info.VolumeSerialNumber,
                    file_id: info.FileId.Identifier,
                }
            }
            #[cfg(not(windows))]
            FileIdentity {
                volume_serial_number: 0,
                file_id: [0u8; 16],
            }
        };

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.2.3").unwrap(),
            feed_id: "test-feed-id",
            feed_key_id: "test-feed-key-id",
            updater_signature_envelope: "line1\nline2\nline3\nline4",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize succeeds");

        // .part is absent and final exists
        assert!(!part_path.exists(), "part file must be absent after rename");
        assert!(final_path.exists(), "final payload file must exist");

        // FileIdentity matches
        assert_eq!(
            locked.file_identity(),
            part_identity,
            "FileIdentity before rename must match LockedPayload identity"
        );
        assert_eq!(locked.final_path(), final_path);
        assert_eq!(locked.run_dir(), run_dir.path());
        assert_eq!(locked.version(), &semver::Version::parse("1.2.3").unwrap());
        assert_eq!(locked.feed_id(), "test-feed-id");
        assert_eq!(locked.feed_key_id(), "test-feed-key-id");
        assert_eq!(locked.expected_size(), expected_size);
        assert_eq!(locked.expected_sha256(), &expected_sha256);
        assert_eq!(
            locked.updater_signature_envelope(),
            "line1\nline2\nline3\nline4"
        );

        // Disarm drop deletion and clean up
        locked.mark_handoff_complete();
        drop(locked);

        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_sink_finalize_wrong_hash_deletes_partial_no_final() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"valid data for wrong hash test";
        let expected_size = payload_bytes.len() as u64;
        let wrong_sha256 = [0xEEu8; 32];

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        let part_path = sink.part_path().to_path_buf();
        let final_path = run_dir.path().join(PAYLOAD_FINAL_FILENAME);

        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &wrong_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "test-feed",
            feed_key_id: "key-1",
            updater_signature_envelope: "env",
        };

        let result = sink.finalize_internal(metadata);
        assert_eq!(result.unwrap_err(), FatalErrorCode::PayloadHashMismatch);

        // .part must be deleted and final must not exist
        assert!(
            !part_path.exists(),
            "part file must be deleted on wrong hash"
        );
        assert!(
            !final_path.exists(),
            "final payload must never exist on wrong hash"
        );

        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_sink_finalize_existing_final_rejects_without_replacement() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let final_path = run_dir.path().join(PAYLOAD_FINAL_FILENAME);
        let original_final_content = b"pre-existing target file content that must not be replaced";
        std::fs::write(&final_path, original_final_content).expect("Write existing final");

        let payload_bytes = b"new payload candidate content";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        let part_path = sink.part_path().to_path_buf();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "test-feed",
            feed_key_id: "key-1",
            updater_signature_envelope: "env",
        };

        let result = sink.finalize_internal(metadata);
        assert_eq!(
            result.unwrap_err(),
            FatalErrorCode::PayloadStorageWriteFailed,
            "Finalize must reject rename over existing final file without replacement"
        );

        // Pre-existing final must be intact and not overwritten
        let existing_data = std::fs::read(&final_path).expect("Read existing final");
        assert_eq!(
            existing_data.as_slice(),
            original_final_content,
            "Existing final content must not be modified or replaced"
        );

        // .part must be deleted
        assert!(
            !part_path.exists(),
            "part file must be cleaned up on failure"
        );

        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_concurrent_opens_fail_with_sharing_violation() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"locked payload for concurrency test";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "feed-1",
            feed_key_id: "key-1",
            updater_signature_envelope: "env",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize succeeds");
        let final_path = locked.final_path().to_path_buf();

        #[cfg(windows)]
        unsafe {
            let final_wide = to_wide_path(&final_path);

            // 1. Attempting GENERIC_WRITE (even with full sharing) must fail with sharing violation
            let h_write = CreateFileW(
                final_wide.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_eq!(h_write, INVALID_HANDLE_VALUE);
            assert_eq!(GetLastError(), ERROR_SHARING_VIOLATION);

            // 2. Attempting DELETE access (even with full sharing) must fail with sharing violation
            let h_delete = CreateFileW(
                final_wide.as_ptr(),
                DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_eq!(h_delete, INVALID_HANDLE_VALUE);
            assert_eq!(GetLastError(), ERROR_SHARING_VIOLATION);

            // 3. Attempting write/delete via std::fs must fail (permission denied from sharing violation)
            assert!(
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(&final_path)
                    .is_err(),
                "std::fs write open must fail while locked handle is active"
            );
            assert!(
                std::fs::remove_file(&final_path).is_err(),
                "std::fs remove_file must fail while locked handle is active"
            );

            // 4. Attempting rename/replace from another file onto final_path must fail
            let other_file = temp_root.join(format!(
                "other_rename_{}.tmp",
                generate_secure_random_hex().unwrap()
            ));
            std::fs::write(&other_file, b"other file content").unwrap();
            let other_wide = to_wide_path(&other_file);
            let h_other = CreateFileW(
                other_wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(h_other, INVALID_HANDLE_VALUE);

            let replace_wide = to_wide_path(&final_path);
            let replace_chars_len = replace_wide.len() - 1;
            let replace_bytes_len = replace_chars_len * std::mem::size_of::<u16>();
            let info_size = std::mem::size_of::<FILE_RENAME_INFO>() + replace_bytes_len;
            let mut info_buf = vec![0u8; info_size];
            let rename_info = &mut *(info_buf.as_mut_ptr() as *mut FILE_RENAME_INFO);
            rename_info.Anonymous.ReplaceIfExists = 1;
            rename_info.RootDirectory = std::ptr::null_mut();
            rename_info.FileNameLength = replace_bytes_len as u32;
            std::ptr::copy_nonoverlapping(
                replace_wide.as_ptr(),
                rename_info.FileName.as_mut_ptr(),
                replace_chars_len,
            );

            let rename_ok = SetFileInformationByHandle(
                h_other,
                FileRenameInfo,
                info_buf.as_ptr() as *const std::ffi::c_void,
                info_size as u32,
            );
            assert_eq!(
                rename_ok, 0,
                "Rename/replace onto locked payload handle must fail"
            );
            CloseHandle(h_other);
            let _ = std::fs::remove_file(&other_file);

            // 5. Shared read-only access (matching FILE_SHARE_READ and allowing existing write/delete) must succeed
            let h_read = CreateFileW(
                final_wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(h_read, INVALID_HANDLE_VALUE);
            CloseHandle(h_read);
        }

        locked.mark_handoff_complete();
        drop(locked);

        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_drop_before_handoff_deletes_final() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"payload for drop deletion test";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "feed-1",
            feed_key_id: "key-1",
            updater_signature_envelope: "env",
        };

        let locked = sink.finalize_internal(metadata).expect("finalize succeeds");
        let final_path = locked.final_path().to_path_buf();
        assert!(final_path.exists());

        // Dropping LockedPayload without mark_handoff_complete must delete final file
        drop(locked);
        assert!(
            !final_path.exists(),
            "Final file must be deleted on drop before handoff"
        );

        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_mark_handoff_complete_retains_final_and_allows_cleanup() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"payload for handoff retention test";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "feed-1",
            feed_key_id: "key-1",
            updater_signature_envelope: "env",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize succeeds");
        let final_path = locked.final_path().to_path_buf();
        assert!(final_path.exists());

        // Mark handoff complete
        locked.mark_handoff_complete();
        drop(locked);

        // Final must be retained after drop
        assert!(
            final_path.exists(),
            "Final file must be retained after handoff completion"
        );

        // Explicit test cleanup succeeds now that handle is released
        std::fs::remove_file(&final_path).expect("Explicit cleanup of final file");
        assert!(!final_path.exists());

        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_and_sink_debug_redacted() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"debug payload";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        let sink_debug = format!("{:?}", sink);
        assert!(sink_debug.contains("LockedPayloadSink"));
        assert!(sink_debug.contains("[redacted]"));
        assert!(!sink_debug.contains(run_dir.path().to_str().unwrap()));

        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("9.8.7").unwrap(),
            feed_id: "sensitive-feed-identifier",
            feed_key_id: "sensitive-feed-key-identifier",
            updater_signature_envelope: "sensitive-signature-envelope",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize");
        let locked_debug = format!("{:?}", locked);

        assert!(locked_debug.contains("LockedPayload"));
        assert!(locked_debug.contains("[redacted]"));
        assert!(!locked_debug.contains("sensitive-feed-identifier"));
        assert!(!locked_debug.contains("sensitive-feed-key-identifier"));
        assert!(!locked_debug.contains("sensitive-signature-envelope"));
        assert!(!locked_debug.contains("9.8.7"));
        assert!(!locked_debug.contains(run_dir.path().to_str().unwrap()));

        locked.mark_handoff_complete();
        drop(locked);

        let final_path = run_dir.path().join(PAYLOAD_FINAL_FILENAME);
        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_verify_file_handle_security_positive() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            let file_path = temp_root.join(format!(
                "test_file_pos_{}.tmp",
                generate_secure_random_hex().unwrap()
            ));

            let (_sd, mut sa) = build_file_security_attributes(&user_sid).expect("build sa");
            let file_wide = to_wide_path(&file_path);
            let handle = CreateFileW(
                file_wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ,
                &mut sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let owned = OwnedHandle::from_raw(handle);

            let verified = verify_file_handle_security(owned.raw(), &user_sid).unwrap();
            assert!(
                verified,
                "verify_file_handle_security must accept securely created file handle"
            );

            drop(owned);
            let _ = std::fs::remove_file(file_path);
        }
    }

    #[test]
    fn test_verify_file_handle_security_rejects_wrong_dacl() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            let helper_test = |sddl: &str, name: &str| {
                let file_path = temp_root.join(format!(
                    "test_file_dacl_{}_{}.tmp",
                    name,
                    generate_secure_random_hex().unwrap()
                ));
                let mut sddl_wide: Vec<u16> =
                    sddl.encode_utf16().chain(std::iter::once(0)).collect();
                let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_wide.as_mut_ptr(),
                    SDDL_REVISION_1,
                    &mut p_sd,
                    std::ptr::null_mut(),
                );
                let _sd_guard = OwnedLocalMemory(p_sd);
                let mut sa = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: p_sd,
                    bInheritHandle: 0,
                };
                let file_wide = to_wide_path(&file_path);
                let handle = CreateFileW(
                    file_wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE | DELETE,
                    FILE_SHARE_READ,
                    &mut sa,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                assert_ne!(handle, INVALID_HANDLE_VALUE);
                let owned = OwnedHandle::from_raw(handle);
                let verified = verify_file_handle_security(owned.raw(), &user_sid).unwrap();
                drop(owned);
                let _ = std::fs::remove_file(file_path);
                verified
            };

            // 1. Extra Everyone ACE
            let sddl_extra = format!(
                "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;WD)S:(ML;;NWNR;;;ME)",
                user_sid
            );
            assert!(
                !helper_test(&sddl_extra, "extra_everyone"),
                "Must reject extra Everyone ACE"
            );

            // 2. Missing Administrator ACE
            let sddl_missing_admin =
                format!("D:P(A;;GA;;;{})(A;;GA;;;SY)S:(ML;;NWNR;;;ME)", user_sid);
            assert!(
                !helper_test(&sddl_missing_admin, "missing_admin"),
                "Must reject missing Administrator ACE"
            );

            // 3. Unprotected DACL (no D:P)
            let sddl_unprotected = format!(
                "D:(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NWNR;;;ME)",
                user_sid
            );
            assert!(
                !helper_test(&sddl_unprotected, "unprotected"),
                "Must reject unprotected DACL"
            );

            // 4. Duplicate User ACE replacing Admin ACE
            let sddl_dup = format!(
                "D:P(A;;GA;;;{})(A;;GA;;;{})(A;;GA;;;SY)S:(ML;;NWNR;;;ME)",
                user_sid, user_sid
            );
            assert!(
                !helper_test(&sddl_dup, "duplicate_ace"),
                "Must reject duplicate ACE / missing Admin ACE"
            );

            // 5. Non-zero AceFlags on file ACE (e.g. OI flag)
            let sddl_oi = format!(
                "D:P(A;OI;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NWNR;;;ME)",
                user_sid
            );
            assert!(
                !helper_test(&sddl_oi, "nonzero_aceflags"),
                "Must reject non-zero AceFlags on file DACL ACE"
            );
        }
    }

    #[test]
    fn test_verify_file_handle_security_rejects_wrong_mic() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            let helper_test = |sddl: &str, name: &str| {
                let file_path = temp_root.join(format!(
                    "test_file_mic_{}_{}.tmp",
                    name,
                    generate_secure_random_hex().unwrap()
                ));
                let mut sddl_wide: Vec<u16> =
                    sddl.encode_utf16().chain(std::iter::once(0)).collect();
                let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_wide.as_mut_ptr(),
                    SDDL_REVISION_1,
                    &mut p_sd,
                    std::ptr::null_mut(),
                );
                let _sd_guard = OwnedLocalMemory(p_sd);
                let mut sa = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: p_sd,
                    bInheritHandle: 0,
                };
                let file_wide = to_wide_path(&file_path);
                let handle = CreateFileW(
                    file_wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE | DELETE,
                    FILE_SHARE_READ,
                    &mut sa,
                    CREATE_NEW,
                    FILE_ATTRIBUTE_NORMAL,
                    std::ptr::null_mut(),
                );
                assert_ne!(handle, INVALID_HANDLE_VALUE);
                let owned = OwnedHandle::from_raw(handle);
                let verified = verify_file_handle_security(owned.raw(), &user_sid).unwrap();
                drop(owned);
                let _ = std::fs::remove_file(file_path);
                verified
            };

            // 1. Missing SACL / MIC label
            let sddl_no_mic = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)", user_sid);
            assert!(
                !helper_test(&sddl_no_mic, "no_mic"),
                "Must reject missing SACL / MIC"
            );

            // 2. Low integrity MIC
            let sddl_low = format!(
                "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NWNR;;;LW)",
                user_sid
            );
            assert!(
                !helper_test(&sddl_low, "low_integrity"),
                "Must reject Low integrity MIC"
            );

            // 3. NW mask only (missing NR)
            let sddl_nw_only = format!(
                "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NW;;;ME)",
                user_sid
            );
            assert!(
                !helper_test(&sddl_nw_only, "nw_only"),
                "Must reject MIC with only NW mask (missing NR)"
            );

            // 4. Non-zero AceFlags on MIC (e.g. OI flag)
            // When setting on handle directly with SetKernelObjectSecurity
            let sddl_mic_oi = format!(
                "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;OI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide_oi: Vec<u16> = sddl_mic_oi
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd_oi: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide_oi.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd_oi,
                std::ptr::null_mut(),
            );
            let _sd_guard_oi = OwnedLocalMemory(p_sd_oi);

            let file_path_oi = temp_root.join(format!(
                "test_file_mic_oi_{}.tmp",
                generate_secure_random_hex().unwrap()
            ));
            let file_wide_oi = to_wide_path(&file_path_oi);
            let handle_oi = CreateFileW(
                file_wide_oi.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | WRITE_OWNER | WRITE_DAC | DELETE,
                FILE_SHARE_READ,
                std::ptr::null_mut(),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(handle_oi, INVALID_HANDLE_VALUE);
            let owned_oi = OwnedHandle::from_raw(handle_oi);

            #[link(name = "advapi32")]
            extern "system" {
                fn SetKernelObjectSecurity(
                    handle: HANDLE,
                    security_information: u32,
                    security_descriptor: *mut std::ffi::c_void,
                ) -> i32;
            }

            let set_stat = SetKernelObjectSecurity(
                owned_oi.raw(),
                DACL_SECURITY_INFORMATION
                    | PROTECTED_DACL_SECURITY_INFORMATION
                    | LABEL_SECURITY_INFORMATION,
                p_sd_oi,
            );
            assert_ne!(set_stat, 0);

            let verified_oi = verify_file_handle_security(owned_oi.raw(), &user_sid).unwrap();
            assert!(!verified_oi, "Must reject non-zero AceFlags on MIC SACL");
            drop(owned_oi);
            let _ = std::fs::remove_file(file_path_oi);
        }
    }

    #[test]
    fn test_clean_deferred_temp_successful_old_cleanup() {
        let appdata = get_known_folder_local_appdata().unwrap();
        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(not(windows))]
        let user_sid = "S-1-5-21-mock-sid".to_string();

        let test_temp_root = appdata.join(format!(
            "test_cleanup_success_{}",
            generate_secure_random_hex().unwrap()
        ));
        #[cfg(windows)]
        create_secure_directory(&test_temp_root, &user_sid).expect("create test temp root");
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_temp_root).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&test_temp_root).unwrap();
        let run_path = run_dir.path().to_path_buf();

        // Create a secure payload part file inside run_dir
        let part_path = run_path.join(PAYLOAD_PART_FILENAME);
        #[cfg(windows)]
        unsafe {
            let (_part_sd, mut part_sa) = build_file_security_attributes(&user_sid).unwrap();
            let part_wide = to_wide_path(&part_path);
            let h = CreateFileW(
                part_wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ,
                &mut part_sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            let owned_h = OwnedHandle::from_raw(h);
            let mut written: u32 = 0;
            let dummy_data = b"dummy payload data";
            WriteFile(
                owned_h.raw(),
                dummy_data.as_ptr(),
                dummy_data.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            );
            FlushFileBuffers(owned_h.raw());
            drop(owned_h);
        }
        #[cfg(not(windows))]
        {
            std::fs::write(&part_path, b"dummy payload data").unwrap();
        }

        // Drop RunDirectory so its directory handle is closed
        drop(run_dir);

        assert!(run_path.exists());
        assert!(part_path.exists());

        let summary = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();
        assert_eq!(summary.cleaned_dirs, 1);
        assert_eq!(summary.retained_dirs, 0);
        assert!(summary.warnings.is_empty());
        assert!(!run_path.exists(), "Cleaned run directory must not exist");
        assert!(!part_path.exists(), "Cleaned part file must not exist");

        let _ = std::fs::remove_dir(&test_temp_root);
    }

    #[test]
    fn test_clean_deferred_temp_recent_retain() {
        let appdata = get_known_folder_local_appdata().unwrap();
        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(not(windows))]
        let user_sid = "S-1-5-21-mock-sid".to_string();

        let test_temp_root = appdata.join(format!(
            "test_cleanup_recent_{}",
            generate_secure_random_hex().unwrap()
        ));
        #[cfg(windows)]
        create_secure_directory(&test_temp_root, &user_sid).expect("create test temp root");
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_temp_root).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&test_temp_root).unwrap();
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);

        // Call with 1-hour age threshold; since freshly created, age < 3600s
        let summary =
            clean_deferred_temp_directories(&test_temp_root, Duration::from_secs(3600)).unwrap();
        assert_eq!(summary.cleaned_dirs, 0);
        assert_eq!(summary.retained_dirs, 1);
        assert!(
            summary.warnings.is_empty(),
            "Recent candidate retain must not emit warning"
        );
        assert!(run_path.exists(), "Recent run directory must be retained");

        // Clean up
        let _ = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO);
        let _ = std::fs::remove_dir(&test_temp_root);
    }

    #[test]
    fn test_clean_deferred_temp_unknown_entry_retain() {
        let appdata = get_known_folder_local_appdata().unwrap();
        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(not(windows))]
        let user_sid = "S-1-5-21-mock-sid".to_string();

        let test_temp_root = appdata.join(format!(
            "test_cleanup_unknown_{}",
            generate_secure_random_hex().unwrap()
        ));
        #[cfg(windows)]
        create_secure_directory(&test_temp_root, &user_sid).expect("create test temp root");
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_temp_root).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&test_temp_root).unwrap();
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);

        // Write an unrecognized file into the run directory
        let unknown_path = run_path.join("unknown_file.bin");
        std::fs::write(&unknown_path, b"unrecognized foreign contents").unwrap();

        let summary = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();
        assert_eq!(summary.cleaned_dirs, 0);
        assert_eq!(summary.retained_dirs, 1);
        assert!(summary
            .warnings
            .contains(&WarningCode::DeferredCleanupWarning));
        assert!(
            run_path.exists(),
            "Directory with unknown file must be retained"
        );
        assert!(unknown_path.exists());

        // Clean up
        let _ = std::fs::remove_file(unknown_path);
        let _ = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO);
        let _ = std::fs::remove_dir(&test_temp_root);
    }

    #[test]
    fn test_clean_deferred_temp_mismatched_dacl_mic_retain() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            let test_temp_root = appdata.join(format!(
                "test_cleanup_dacl_root_{}",
                generate_secure_random_hex().unwrap()
            ));
            create_secure_directory(&test_temp_root, &user_sid).expect("create test temp root");

            let run_name = generate_secure_random_hex().unwrap();
            let run_path = test_temp_root.join(&run_name);

            // Create directory with mismatched DACL (e.g. extra Everyone ACE)
            let sddl_extra = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)(A;OICI;GA;;;WD)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide: Vec<u16> = sddl_extra
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                SDDL_REVISION_1,
                &mut p_sd,
                std::ptr::null_mut(),
            );
            let _sd_guard = OwnedLocalMemory(p_sd);

            let mut sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };

            CreateDirectoryW(to_wide_path(&run_path).as_ptr(), &mut sa);

            // Write marker file inside
            let marker_path = run_path.join(LAUNCHER_OWNER_MARKER);
            std::fs::write(&marker_path, LAUNCHER_OWNER_MARKER_CONTENT).unwrap();

            let summary = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();
            assert_eq!(summary.cleaned_dirs, 0);
            assert_eq!(summary.retained_dirs, 1);
            assert!(summary
                .warnings
                .contains(&WarningCode::DeferredCleanupWarning));
            assert!(
                run_path.exists(),
                "Directory with mismatched DACL must be retained"
            );

            // Clean up
            let _ = std::fs::remove_file(&marker_path);
            let _ = RemoveDirectoryW(to_wide_path(&run_path).as_ptr());
            let _ = std::fs::remove_dir(&test_temp_root);
        }
    }

    #[test]
    fn test_clean_deferred_temp_active_locked_payload_retain() {
        let appdata = get_known_folder_local_appdata().unwrap();
        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(not(windows))]
        let user_sid = "S-1-5-21-mock-sid".to_string();

        let test_temp_root = appdata.join(format!(
            "test_cleanup_locked_{}",
            generate_secure_random_hex().unwrap()
        ));
        #[cfg(windows)]
        create_secure_directory(&test_temp_root, &user_sid).expect("create test temp root");
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_temp_root).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&test_temp_root).unwrap();
        let run_path = run_dir.path().to_path_buf();

        // Create an active LockedPayloadSink inside run_dir
        let sink = LockedPayloadSink::create(&run_dir, 100).unwrap();

        // Drop RunDirectory handle while sink holds open file handle
        drop(run_dir);

        let summary = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();
        assert_eq!(summary.cleaned_dirs, 0);
        assert_eq!(summary.retained_dirs, 1);
        assert!(summary
            .warnings
            .contains(&WarningCode::DeferredCleanupWarning));
        assert!(
            run_path.exists(),
            "Directory with active locked payload must be retained"
        );
        assert!(
            run_path.join(LAUNCHER_OWNER_MARKER).exists(),
            "Marker must be preserved"
        );

        // Drop sink and clean up
        drop(sink);
        let cleanup = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();
        assert_eq!(cleanup.cleaned_dirs, 1);
        let _ = std::fs::remove_dir(&test_temp_root);
    }

    #[test]
    fn test_clean_deferred_temp_nested_junction_reparse_external_sentinel_survive() {
        let appdata = get_known_folder_local_appdata().unwrap();
        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(not(windows))]
        let user_sid = "S-1-5-21-mock-sid".to_string();

        let test_temp_root = appdata.join(format!(
            "test_cleanup_junc_root_{}",
            generate_secure_random_hex().unwrap()
        ));
        #[cfg(windows)]
        create_secure_directory(&test_temp_root, &user_sid).expect("create test temp root");
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_temp_root).unwrap();

        let external_target = appdata.join(format!(
            "test_ext_target_{}",
            generate_secure_random_hex().unwrap()
        ));
        std::fs::create_dir_all(&external_target).unwrap();
        let sentinel_file = external_target.join("sentinel.txt");
        std::fs::write(&sentinel_file, b"CRITICAL_DATA_MUST_SURVIVE").unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&test_temp_root).unwrap();
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);

        let nested_junction = run_path.join("nested_junction");
        let mut junction_created = false;

        #[cfg(windows)]
        {
            let output = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    nested_junction.to_str().unwrap(),
                    external_target.to_str().unwrap(),
                ])
                .output();

            if let Ok(out) = output {
                if out.status.success() {
                    junction_created = true;
                }
            }
        }

        if !junction_created {
            eprintln!(
                "SKIPPED: Directory junction creation requires NTFS junction privileges on this system."
            );
        } else {
            assert!(
                is_reparse_point(&nested_junction).unwrap(),
                "Nested junction must be recognized as reparse point"
            );
        }

        let summary = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();
        assert_eq!(summary.cleaned_dirs, 0);
        assert_eq!(summary.retained_dirs, 1);
        assert!(
            sentinel_file.exists(),
            "External sentinel file must survive"
        );
        assert_eq!(
            std::fs::read(&sentinel_file).unwrap(),
            b"CRITICAL_DATA_MUST_SURVIVE"
        );

        if junction_created {
            #[cfg(windows)]
            let _ = std::process::Command::new("cmd")
                .args(["/C", "rmdir", nested_junction.to_str().unwrap()])
                .output();
        }
        let _ = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO);
        let _ = std::fs::remove_dir(&test_temp_root);
        let _ = std::fs::remove_dir_all(&external_target);
    }

    #[test]
    fn test_create_secure_file_no_follow_symlink_reparse() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().expect("LocalAppData");
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let user_sid = get_current_user_sid_string().expect("User SID");

            let test_dir = temp_root.join(format!(
                "test_nofollow_{}",
                generate_secure_random_hex().unwrap()
            ));
            create_secure_directory(&test_dir, &user_sid).expect("create test dir");

            let sentinel_nonexistent = test_dir.join("sentinel_nonexistent.txt");
            let symlink_to_nonexistent = test_dir.join("symlink_nonexistent.tmp");

            // Attempt to create symlink to non-existent target
            let symlink_created = match std::os::windows::fs::symlink_file(
                &sentinel_nonexistent,
                &symlink_to_nonexistent,
            ) {
                Ok(_) => true,
                Err(e) => {
                    let out = std::process::Command::new("cmd")
                        .args([
                            "/C",
                            "mklink",
                            symlink_to_nonexistent.to_str().unwrap(),
                            sentinel_nonexistent.to_str().unwrap(),
                        ])
                        .output();
                    match out {
                        Ok(o) if o.status.success() => true,
                        _ => {
                            eprintln!(
                                "SKIPPED: File symlink creation not permitted on this system ({:?}).",
                                e
                            );
                            false
                        }
                    }
                }
            };

            if symlink_created {
                assert!(
                    is_reparse_point(&symlink_to_nonexistent).unwrap(),
                    "Created symlink must be recognized as a reparse point"
                );

                // 1. Attempting create_secure_file on the symlink must fail
                let create_res = create_secure_file(
                    &symlink_to_nonexistent,
                    &user_sid,
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ,
                );
                assert!(
                    create_res.is_err(),
                    "create_secure_file on symlink reparse point must fail"
                );

                // 2. The non-existent sentinel target must NOT have been created by following the symlink
                assert!(
                    !sentinel_nonexistent.exists(),
                    "create_secure_file must not follow symlink to create target file"
                );

                // 3. Scenario with pre-existing target file and sentinel content
                let sentinel_existing = test_dir.join("sentinel_existing.txt");
                let sentinel_content = b"CRITICAL_FILE_CONTENT_MUST_NOT_BE_MODIFIED";
                std::fs::write(&sentinel_existing, sentinel_content)
                    .expect("Write existing sentinel");

                let symlink_to_existing = test_dir.join("symlink_existing.tmp");
                let symlink2_created = match std::os::windows::fs::symlink_file(
                    &sentinel_existing,
                    &symlink_to_existing,
                ) {
                    Ok(_) => true,
                    Err(_) => {
                        let out = std::process::Command::new("cmd")
                            .args([
                                "/C",
                                "mklink",
                                symlink_to_existing.to_str().unwrap(),
                                sentinel_existing.to_str().unwrap(),
                            ])
                            .output();
                        matches!(out, Ok(o) if o.status.success())
                    }
                };

                if symlink2_created {
                    let create_res2 = create_secure_file(
                        &symlink_to_existing,
                        &user_sid,
                        GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ,
                    );
                    assert!(
                        create_res2.is_err(),
                        "create_secure_file on symlink pointing to existing file must fail"
                    );

                    // Content of sentinel must remain untouched
                    assert_eq!(
                        std::fs::read(&sentinel_existing).unwrap(),
                        sentinel_content,
                        "Sentinel target content must remain unmodified"
                    );

                    let _ = std::fs::remove_file(&symlink_to_existing);
                }

                let _ = std::fs::remove_file(&symlink_to_nonexistent);
                let _ = std::fs::remove_file(&sentinel_existing);
            }

            let _ = std::fs::remove_dir_all(&test_dir);
        }
    }

    #[test]
    fn test_handle_transition_direct_a_to_c_sharing_conflict_and_chained_success() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let user_sid = get_current_user_sid_string().unwrap();

            let file_path = temp_root.join(format!(
                "test_trans_{}.tmp",
                generate_secure_random_hex().unwrap()
            ));

            // Create file handle A: GENERIC_READ | GENERIC_WRITE | DELETE, FILE_SHARE_READ
            let owned_a = create_secure_file(
                &file_path,
                &user_sid,
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ,
            )
            .expect("create handle A");

            // Write some sample bytes
            let dummy = b"handle transition test content";
            let mut written: u32 = 0;
            let write_ok = WriteFile(
                owned_a.raw(),
                dummy.as_ptr(),
                dummy.len() as u32,
                &mut written,
                std::ptr::null_mut(),
            );
            assert_ne!(write_ok, 0);
            FlushFileBuffers(owned_a.raw());

            // 1. Direct A -> C attempt:
            // ReOpenFile(A, GENERIC_READ | DELETE, FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT)
            // MUST fail with ERROR_SHARING_VIOLATION because A does not share DELETE, and A has WRITE/DELETE desired access.
            let direct_c = ReOpenFile(
                owned_a.raw(),
                GENERIC_READ | DELETE,
                FILE_SHARE_READ,
                FILE_FLAG_OPEN_REPARSE_POINT,
            );
            assert_eq!(direct_c, INVALID_HANDLE_VALUE);
            assert_eq!(
                GetLastError(),
                ERROR_SHARING_VIOLATION,
                "Direct A->C ReOpenFile must fail with ERROR_SHARING_VIOLATION"
            );

            // 2. Chained A -> B -> C transition:
            // Step 1: Open B via ReOpenFile(A, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, FILE_FLAG_OPEN_REPARSE_POINT)
            let b_raw = ReOpenFile(
                owned_a.raw(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_OPEN_REPARSE_POINT,
            );
            assert_ne!(b_raw, INVALID_HANDLE_VALUE, "ReOpenFile A->B must succeed");
            let owned_b = OwnedHandle::from_raw(b_raw);

            // Verify B security & reparse
            assert!(
                verify_file_handle_security(owned_b.raw(), &user_sid).unwrap(),
                "B must pass verify_file_handle_security"
            );

            // Capture FileId of A and B
            let mut a_info: FILE_ID_INFO = std::mem::zeroed();
            GetFileInformationByHandleEx(
                owned_a.raw(),
                FileIdInfo,
                &mut a_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            );
            let mut b_info: FILE_ID_INFO = std::mem::zeroed();
            GetFileInformationByHandleEx(
                owned_b.raw(),
                FileIdInfo,
                &mut b_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            );
            assert_eq!(
                a_info.VolumeSerialNumber, b_info.VolumeSerialNumber,
                "A and B VolumeSerialNumber must match"
            );
            assert_eq!(
                a_info.FileId.Identifier, b_info.FileId.Identifier,
                "A and B FileId must match"
            );

            // Step 2: Close A deterministically
            drop(owned_a);

            // Step 3: Open C via ReOpenFile(B, GENERIC_READ | DELETE, FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT)
            let c_raw = ReOpenFile(
                owned_b.raw(),
                GENERIC_READ | DELETE,
                FILE_SHARE_READ,
                FILE_FLAG_OPEN_REPARSE_POINT,
            );
            assert_ne!(c_raw, INVALID_HANDLE_VALUE, "ReOpenFile B->C must succeed");
            let owned_c = OwnedHandle::from_raw(c_raw);

            // Verify C security & reparse
            assert!(
                verify_file_handle_security(owned_c.raw(), &user_sid).unwrap(),
                "C must pass verify_file_handle_security"
            );

            // Capture FileId of C
            let mut c_info: FILE_ID_INFO = std::mem::zeroed();
            GetFileInformationByHandleEx(
                owned_c.raw(),
                FileIdInfo,
                &mut c_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            );
            assert_eq!(
                a_info.VolumeSerialNumber, c_info.VolumeSerialNumber,
                "A and C VolumeSerialNumber must match"
            );
            assert_eq!(
                a_info.FileId.Identifier, c_info.FileId.Identifier,
                "A and C FileId must match"
            );

            // Step 4: Close B
            drop(owned_b);

            // Cleanup via C deletion disposition
            let mut disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
            SetFileInformationByHandle(
                owned_c.raw(),
                FileDispositionInfo,
                &mut disp as *mut _ as *const std::ffi::c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            );
            drop(owned_c);

            assert!(
                !file_path.exists(),
                "File must be deleted after C drops with delete disposition"
            );
            let _ = std::fs::remove_file(&file_path);
        }
    }

    #[test]
    fn test_locked_payload_c_handle_external_lockdown_and_write_denial() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"testing handle C lockdown and denial of writes";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "feed-c-test",
            feed_key_id: "key-c-test",
            updater_signature_envelope: "envelope",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize succeeds");
        let final_path = locked.final_path().to_path_buf();

        #[cfg(windows)]
        unsafe {
            let final_wide = to_wide_path(&final_path);

            // 1. Direct write attempt on C must fail (handle C does not have GENERIC_WRITE)
            let mut written: u32 = 0;
            let write_c_ok = WriteFile(
                locked.handle().raw(),
                b"illegal write".as_ptr(),
                13,
                &mut written,
                std::ptr::null_mut(),
            );
            assert_eq!(write_c_ok, 0, "WriteFile on C must fail");
            assert_eq!(GetLastError(), ERROR_ACCESS_DENIED);

            // 2. Direct truncation attempt on C must fail
            let trunc_c_ok = SetEndOfFile(locked.handle().raw());
            assert_eq!(trunc_c_ok, 0, "SetEndOfFile on C must fail");
            assert_eq!(GetLastError(), ERROR_ACCESS_DENIED);

            // 3. External GENERIC_WRITE open must fail with ERROR_SHARING_VIOLATION
            let h_ext_write = CreateFileW(
                final_wide.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_eq!(h_ext_write, INVALID_HANDLE_VALUE);
            assert_eq!(GetLastError(), ERROR_SHARING_VIOLATION);

            // 4. External DELETE open must fail with ERROR_SHARING_VIOLATION
            let h_ext_delete = CreateFileW(
                final_wide.as_ptr(),
                DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_eq!(h_ext_delete, INVALID_HANDLE_VALUE);
            assert_eq!(GetLastError(), ERROR_SHARING_VIOLATION);

            // 5. External rename/replace onto final_path must fail
            let other_file = temp_root.join(format!(
                "other_file_{}.tmp",
                generate_secure_random_hex().unwrap()
            ));
            std::fs::write(&other_file, b"other data").unwrap();
            let other_wide = to_wide_path(&other_file);
            let h_other = CreateFileW(
                other_wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE | DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(h_other, INVALID_HANDLE_VALUE);

            let replace_wide = to_wide_path(&final_path);
            let replace_chars_len = replace_wide.len() - 1;
            let replace_bytes_len = replace_chars_len * std::mem::size_of::<u16>();
            let info_size = std::mem::size_of::<FILE_RENAME_INFO>() + replace_bytes_len;
            let mut info_buf = vec![0u8; info_size];
            let rename_info = &mut *(info_buf.as_mut_ptr() as *mut FILE_RENAME_INFO);
            rename_info.Anonymous.ReplaceIfExists = 1;
            rename_info.RootDirectory = std::ptr::null_mut();
            rename_info.FileNameLength = replace_bytes_len as u32;
            std::ptr::copy_nonoverlapping(
                replace_wide.as_ptr(),
                rename_info.FileName.as_mut_ptr(),
                replace_chars_len,
            );

            let rename_ok = SetFileInformationByHandle(
                h_other,
                FileRenameInfo,
                info_buf.as_ptr() as *const std::ffi::c_void,
                info_size as u32,
            );
            assert_eq!(rename_ok, 0, "Rename/replace over locked payload must fail");
            CloseHandle(h_other);
            let _ = std::fs::remove_file(&other_file);

            // 6. std::fs write / remove must fail
            assert!(std::fs::OpenOptions::new()
                .write(true)
                .open(&final_path)
                .is_err());
            assert!(std::fs::remove_file(&final_path).is_err());
        }

        locked.mark_handoff_complete();
        drop(locked);

        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_loader_equivalent_open() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"payload for loader-equivalent open test";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "feed-loader",
            feed_key_id: "key-loader",
            updater_signature_envelope: "envelope",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize succeeds");
        let final_path = locked.final_path().to_path_buf();

        #[cfg(windows)]
        unsafe {
            let final_wide = to_wide_path(&final_path);

            // 1. Loader-equivalent open: GENERIC_READ | GENERIC_EXECUTE with FILE_SHARE_READ | FILE_SHARE_DELETE
            // MUST succeed because C has GENERIC_READ|DELETE and shares read, and loader requests read|exec and shares delete.
            let h_loader = CreateFileW(
                final_wide.as_ptr(),
                GENERIC_READ | GENERIC_EXECUTE,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(
                h_loader, INVALID_HANDLE_VALUE,
                "Loader-equivalent open with share read|delete must succeed"
            );

            let mut read_buf = vec![0u8; expected_size as usize];
            let mut bytes_read: u32 = 0;
            let read_ok = ReadFile(
                h_loader,
                read_buf.as_mut_ptr(),
                read_buf.len() as u32,
                &mut bytes_read,
                std::ptr::null_mut(),
            );
            assert_ne!(read_ok, 0);
            assert_eq!(&read_buf[..bytes_read as usize], payload_bytes);
            CloseHandle(h_loader);

            // 2. Open with GENERIC_READ | GENERIC_EXECUTE but omitting FILE_SHARE_DELETE (only FILE_SHARE_READ)
            // MUST fail with ERROR_SHARING_VIOLATION because C has DELETE desired access!
            let h_no_share_del = CreateFileW(
                final_wide.as_ptr(),
                GENERIC_READ | GENERIC_EXECUTE,
                FILE_SHARE_READ,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_eq!(h_no_share_del, INVALID_HANDLE_VALUE);
            assert_eq!(
                GetLastError(),
                ERROR_SHARING_VIOLATION,
                "Omitting FILE_SHARE_DELETE must fail with sharing violation against C"
            );

            // 3. Path binding check handle: READ_CONTROL | FILE_READ_ATTRIBUTES with FILE_SHARE_READ | FILE_SHARE_DELETE
            let h_path_check = CreateFileW(
                final_wide.as_ptr(),
                READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            );
            assert_ne!(h_path_check, INVALID_HANDLE_VALUE);
            CloseHandle(h_path_check);
        }

        locked.mark_handoff_complete();
        drop(locked);

        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_locked_payload_sink_finalize_reread_verifies_integrity() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

        let payload_bytes = b"valid payload content for reread verification test";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.2.3").unwrap(),
            feed_id: "feed-reread",
            feed_key_id: "key-reread",
            updater_signature_envelope: "envelope",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize succeeds");
        assert_eq!(locked.expected_size(), expected_size);
        assert_eq!(locked.expected_sha256(), &expected_sha256);

        // Verify C can be read from offset 0
        #[cfg(windows)]
        unsafe {
            let mut read_buf = vec![0u8; expected_size as usize];
            let mut bytes_read: u32 = 0;
            let ok = ReadFile(
                locked.handle().raw(),
                read_buf.as_mut_ptr(),
                read_buf.len() as u32,
                &mut bytes_read,
                std::ptr::null_mut(),
            );
            assert_ne!(ok, 0);
            assert_eq!(bytes_read as u64, expected_size);
            assert_eq!(&read_buf[..bytes_read as usize], payload_bytes);
        }

        locked.mark_handoff_complete();
        drop(locked);

        let final_path = run_dir.path().join(PAYLOAD_FINAL_FILENAME);
        let _ = std::fs::remove_file(&final_path);
        let run_path = run_dir.path().to_path_buf();
        drop(run_dir);
        let _ = std::fs::remove_dir_all(run_path);
    }

    #[test]
    fn test_run_directory_armed_marker_only_removed_on_drop() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let mut run_dir =
            RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_path = run_dir.path().to_path_buf();
        let marker = run_path.join(LAUNCHER_OWNER_MARKER);

        assert!(run_path.exists());
        assert!(marker.exists());

        run_dir.arm_failure_cleanup();
        assert!(run_dir.is_armed());
        assert!(!run_dir.is_retained());

        drop(run_dir);

        assert!(
            !run_path.exists(),
            "Armed marker-only run directory must be deleted on drop"
        );
        assert!(
            !marker.exists(),
            "Marker file must be deleted with run directory"
        );
    }

    #[test]
    fn test_run_directory_armed_failed_sink_payload_attempt_cleans_on_drop() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();

        // 1. Partial sink failure cleaned on drop
        let mut run_dir1 =
            RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_path1 = run_dir1.path().to_path_buf();
        let part_file1 = run_path1.join(PAYLOAD_PART_FILENAME);
        let marker1 = run_path1.join(LAUNCHER_OWNER_MARKER);

        run_dir1.arm_failure_cleanup();
        let mut sink1 = LockedPayloadSink::create(&run_dir1, 1024).expect("Create sink");
        sink1.write_chunk(b"partial failure chunk").unwrap();
        assert!(part_file1.exists());

        // Drop sink first (quiesces part handle and triggers unfinalized sink disposition)
        drop(sink1);
        // Then drop armed run directory
        drop(run_dir1);

        assert!(
            !run_path1.exists(),
            "Armed failed sink run directory must be cleaned on drop"
        );
        assert!(!part_file1.exists());
        assert!(!marker1.exists());

        // 2. Finalized payload failure before handoff cleaned on drop
        let mut run_dir2 =
            RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_path2 = run_dir2.path().to_path_buf();
        let final_file2 = run_path2.join(PAYLOAD_FINAL_FILENAME);
        let marker2 = run_path2.join(LAUNCHER_OWNER_MARKER);

        run_dir2.arm_failure_cleanup();
        let payload_bytes = b"sample valid payload bytes for failed attempt cleanup";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink2 = LockedPayloadSink::create(&run_dir2, expected_size).unwrap();
        sink2.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "test-feed",
            feed_key_id: "test-key",
            updater_signature_envelope: "env",
        };

        let locked = sink2.finalize_internal(metadata).expect("finalize");
        assert!(final_file2.exists());

        // Drop locked payload without mark_handoff_complete (quiesces C handle)
        drop(locked);
        // Then drop armed run directory
        drop(run_dir2);

        assert!(
            !run_path2.exists(),
            "Armed failed payload run directory must be cleaned on drop"
        );
        assert!(!final_file2.exists());
        assert!(!marker2.exists());
    }

    #[test]
    fn test_run_directory_retained_after_success_directory_and_payload_remain() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let mut run_dir =
            RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_path = run_dir.path().to_path_buf();
        let final_file = run_path.join(PAYLOAD_FINAL_FILENAME);
        let marker = run_path.join(LAUNCHER_OWNER_MARKER);

        run_dir.arm_failure_cleanup();

        let payload_bytes = b"sample successful payload bytes";
        let expected_size = payload_bytes.len() as u64;
        let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

        let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
        sink.write_chunk(payload_bytes).unwrap();

        let metadata = ExpectedPayloadMetadata {
            size: expected_size,
            sha256_bytes: &expected_sha256,
            version: semver::Version::parse("1.0.0").unwrap(),
            feed_id: "test-feed",
            feed_key_id: "test-key",
            updater_signature_envelope: "env",
        };

        let mut locked = sink.finalize_internal(metadata).expect("finalize");
        locked.mark_handoff_complete();
        run_dir.retain_after_successful_handoff();

        assert!(run_dir.is_retained());

        drop(locked);
        drop(run_dir);

        assert!(
            run_path.exists(),
            "Retained run directory must remain on disk after drop"
        );
        assert!(
            final_file.exists(),
            "Final payload must remain on disk after successful handoff"
        );
        assert!(
            marker.exists(),
            "Marker file must remain in retained run directory"
        );

        // Explicit cleanup after test
        let _ = std::fs::remove_file(&final_file);
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_dir(&run_path);
    }

    #[test]
    fn test_run_directory_unarmed_existing_behavior_remains_unchanged() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let run_dir = RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_path = run_dir.path().to_path_buf();
        let marker = run_path.join(LAUNCHER_OWNER_MARKER);

        assert!(!run_dir.is_armed());
        assert!(!run_dir.is_retained());

        drop(run_dir);

        assert!(
            run_path.exists(),
            "Unarmed run directory must not be removed on drop"
        );
        assert!(
            marker.exists(),
            "Marker file must remain in unarmed run directory"
        );

        // Explicit test cleanup
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_dir(&run_path);
    }

    #[test]
    fn test_run_directory_armed_foreign_content_causes_conservative_retention() {
        let appdata = get_known_folder_local_appdata().expect("Known folder");
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let mut run_dir =
            RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let run_path = run_dir.path().to_path_buf();
        let marker = run_path.join(LAUNCHER_OWNER_MARKER);
        let foreign_file = run_path.join("unrecognized_foreign_artifact.tmp");

        run_dir.arm_failure_cleanup();

        // Write foreign/unexpected file into run directory
        std::fs::write(&foreign_file, b"foreign content").unwrap();

        drop(run_dir);

        assert!(
            run_path.exists(),
            "Run directory with foreign content must be conservatively retained on drop"
        );
        assert!(
            foreign_file.exists(),
            "Foreign file must not be touched or deleted"
        );
        assert!(
            marker.exists(),
            "Marker file must be preserved for later deferred cleanup"
        );

        // Explicit test cleanup
        let _ = std::fs::remove_file(&foreign_file);
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_dir(&run_path);
    }
}
