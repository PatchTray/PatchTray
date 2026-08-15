#![deny(unsafe_op_in_unsafe_fn)]

//! Process test harness for execution boundary, DACL, MIC, locked payload, rollback, and logging verification.

#[cfg(windows)]
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0x0;
#[cfg(windows)]
const SYSTEM_MANDATORY_LABEL_ACE_TYPE: u8 = 0x11;
#[cfg(windows)]
const SYSTEM_MANDATORY_LABEL_NO_WRITE_UP: u32 = 0x1;
#[cfg(windows)]
const SYSTEM_MANDATORY_LABEL_NO_READ_UP: u32 = 0x2;
#[cfg(windows)]
const SE_GROUP_INTEGRITY: u32 = 0x0000_0020;
#[cfg(windows)]
const GENERIC_ALL: u32 = 0x1000_0000;
#[cfg(windows)]
const FILE_ALL_ACCESS: u32 = 0x001F_01FF;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
}

#[derive(Debug, PartialEq, Eq)]
pub enum ProbeOutcome {
    Executed {
        confirmed_integrity: String,
        marker_read_error: u32,
        marker_write_error: u32,
        part_read_error: u32,
        part_write_error: u32,
    },
    Skipped {
        reason: String,
    },
}

impl ProbeOutcome {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Executed { .. } => 0,
            Self::Skipped { .. } => 2,
        }
    }

    pub fn to_json(&self) -> String {
        match self {
            Self::Executed {
                confirmed_integrity,
                marker_read_error,
                marker_write_error,
                part_read_error,
                part_write_error,
            } => format!(
                r#"{{"status":"executed","confirmedIntegrity":{:?},"markerReadError":{},"markerWriteError":{},"partReadError":{},"partWriteError":{}}}"#,
                confirmed_integrity,
                marker_read_error,
                marker_write_error,
                part_read_error,
                part_write_error,
            ),
            Self::Skipped { reason } => format!(r#"{{"status":"skipped","reason":{:?}}}"#, reason),
        }
    }
}

#[cfg(windows)]
fn run_child_low_integrity_probe(marker_path_str: &str, part_path_str: &str) -> ProbeOutcome {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
        },
        Security::{
            Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW},
            GetTokenInformation, SetTokenInformation, TokenIntegrityLevel, SID_AND_ATTRIBUTES,
            TOKEN_ADJUST_DEFAULT, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    // 1. Open own process token before touching target paths
    let mut token: windows_sys::Win32::Foundation::HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_DEFAULT | TOKEN_QUERY,
            &mut token,
        )
    };
    if ok == 0 || token.is_null() {
        return ProbeOutcome::Skipped {
            reason: format!("OpenProcessToken failed: {}", unsafe { GetLastError() }),
        };
    }

    struct TokenGuard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    let _token_guard = TokenGuard(token);

    // 2. Convert string SID "S-1-16-4096" (Low Mandatory Level) to binary SID
    let low_sid_str: Vec<u16> = "S-1-16-4096\0".encode_utf16().collect();
    let mut p_sid: *mut std::ffi::c_void = std::ptr::null_mut();
    let conv_ok = unsafe { ConvertStringSidToSidW(low_sid_str.as_ptr(), &mut p_sid) };
    if conv_ok == 0 || p_sid.is_null() {
        return ProbeOutcome::Skipped {
            reason: format!("ConvertStringSidToSidW failed: {}", unsafe {
                GetLastError()
            }),
        };
    }

    // 3. Lower process token integrity level to Low
    let tml = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: p_sid,
            Attributes: SE_GROUP_INTEGRITY,
        },
    };
    let set_ok = unsafe {
        SetTokenInformation(
            token,
            TokenIntegrityLevel,
            &tml as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        )
    };
    let set_err = unsafe { GetLastError() };
    unsafe { LocalFree(p_sid) };

    if set_ok == 0 {
        return ProbeOutcome::Skipped {
            reason: format!(
                "SetTokenInformation(TokenIntegrityLevel) failed: {}",
                set_err
            ),
        };
    }

    // 4. Query token to confirm it is actually Low before probing paths
    let mut req_len: u32 = 0;
    let _ = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut req_len,
        )
    };
    if req_len == 0 {
        return ProbeOutcome::Skipped {
            reason: format!("GetTokenInformation size query failed: {}", unsafe {
                GetLastError()
            }),
        };
    }

    let mut buf = vec![0u8; req_len as usize];
    let get_ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            req_len,
            &mut req_len,
        )
    };
    if get_ok == 0 {
        return ProbeOutcome::Skipped {
            reason: format!("GetTokenInformation query failed: {}", unsafe {
                GetLastError()
            }),
        };
    }

    let queried_tml = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    let mut str_ptr: *mut u16 = std::ptr::null_mut();
    if unsafe { ConvertSidToStringSidW(queried_tml.Label.Sid, &mut str_ptr) } == 0
        || str_ptr.is_null()
    {
        return ProbeOutcome::Skipped {
            reason: format!(
                "ConvertSidToStringSidW on queried token failed: {}",
                unsafe { GetLastError() }
            ),
        };
    }

    let mut len = 0;
    while unsafe { *str_ptr.add(len) } != 0 {
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(str_ptr, len) };
    let confirmed_sid = std::ffi::OsString::from_wide(slice)
        .to_string_lossy()
        .into_owned();
    unsafe { LocalFree(str_ptr as *mut std::ffi::c_void) };

    if confirmed_sid != "S-1-16-4096" {
        return ProbeOutcome::Skipped {
            reason: format!("Token integrity not Low: {}", confirmed_sid),
        };
    }

    // 5. Attempt direct GENERIC_READ and GENERIC_WRITE opens without inherited handles
    let probe_file = |path_str: &str, access: u32| -> u32 {
        let wide: Vec<u16> = std::path::Path::new(path_str)
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();

        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            unsafe { GetLastError() }
        } else {
            unsafe { CloseHandle(h) };
            0
        }
    };

    let marker_read_error = probe_file(marker_path_str, GENERIC_READ);
    let marker_write_error = probe_file(marker_path_str, GENERIC_WRITE);
    let part_read_error = probe_file(part_path_str, GENERIC_READ);
    let part_write_error = probe_file(part_path_str, GENERIC_WRITE);

    ProbeOutcome::Executed {
        confirmed_integrity: confirmed_sid,
        marker_read_error,
        marker_write_error,
        part_read_error,
        part_write_error,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args
        .iter()
        .position(|a| a == "--harness-probe-low-integrity")
    {
        if args.len() >= pos + 3 {
            #[cfg(windows)]
            {
                let outcome = run_child_low_integrity_probe(&args[pos + 1], &args[pos + 2]);
                println!("{}", outcome.to_json());
                std::process::exit(outcome.exit_code());
            }
            #[cfg(not(windows))]
            {
                println!(r#"{{"status":"skipped","reason":"non-windows"}}"#);
                std::process::exit(2);
            }
        }
    }

    println!("PatchTray Installer Process Test Harness initialized.");
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct InspectedAce {
    pub ace_type: u8,
    pub ace_flags: u8,
    pub mask: u32,
    pub sid: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct InspectedSecurityDescriptor {
    pub is_protected: bool,
    pub is_present: bool,
    pub is_reparse_point: bool,
    pub dacl_aces: Vec<InspectedAce>,
    pub sacl_aces: Vec<InspectedAce>,
}

#[cfg(windows)]
impl InspectedSecurityDescriptor {
    pub fn assert_run_directory_security(&self, expected_user_sid: &str) {
        assert!(
            !self.is_reparse_point,
            "Run directory must not be a reparse point"
        );
        assert!(
            self.is_protected,
            "Run directory DACL must be protected (SE_DACL_PROTECTED)"
        );
        assert!(
            self.is_present,
            "Run directory DACL must be present (SE_DACL_PRESENT)"
        );
        assert_eq!(
            self.dacl_aces.len(),
            3,
            "Run directory DACL must contain exactly 3 ACEs"
        );

        const OI_CI: u8 = (windows_sys::Win32::Security::OBJECT_INHERIT_ACE
            | windows_sys::Win32::Security::CONTAINER_INHERIT_ACE) as u8;

        let mut found_user = false;
        let mut found_system = false;
        let mut found_admins = false;

        for ace in &self.dacl_aces {
            assert_eq!(
                ace.ace_type, ACCESS_ALLOWED_ACE_TYPE,
                "Run directory DACL ACE type must be ACCESS_ALLOWED_ACE_TYPE"
            );
            assert_eq!(
                ace.ace_flags, OI_CI,
                "Run directory DACL ACE flags must be exact OI|CI"
            );
            assert!(
                ace.mask == FILE_ALL_ACCESS || ace.mask == GENERIC_ALL,
                "Run directory DACL ACE mask must grant full control"
            );

            if ace.sid == expected_user_sid {
                assert!(!found_user, "Duplicate User ACE in run directory DACL");
                found_user = true;
            } else if ace.sid == "S-1-5-18" {
                assert!(!found_system, "Duplicate SYSTEM ACE in run directory DACL");
                found_system = true;
            } else if ace.sid == "S-1-5-32-544" {
                assert!(
                    !found_admins,
                    "Duplicate Administrators ACE in run directory DACL"
                );
                found_admins = true;
            } else {
                panic!("Unexpected SID in run directory DACL: {}", ace.sid);
            }
        }

        assert!(found_user, "User ACE missing in run directory DACL");
        assert!(found_system, "SYSTEM ACE missing in run directory DACL");
        assert!(
            found_admins,
            "Administrators ACE missing in run directory DACL"
        );

        assert_eq!(
            self.sacl_aces.len(),
            1,
            "Run directory SACL must have exactly 1 mandatory label ACE"
        );
        let sacl = &self.sacl_aces[0];
        assert_eq!(
            sacl.ace_type, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            "SACL ACE type must be SYSTEM_MANDATORY_LABEL_ACE_TYPE"
        );
        assert_eq!(
            sacl.ace_flags, OI_CI,
            "Run directory SACL ACE flags must be exact OI|CI"
        );
        const NW_NR: u32 = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_READ_UP;
        assert_eq!(
            sacl.mask, NW_NR,
            "Run directory SACL mask must be exact NW|NR (0x3)"
        );
        assert_eq!(
            sacl.sid, "S-1-16-8192",
            "Run directory SACL SID must be Medium Mandatory Level (S-1-16-8192)"
        );
    }

    pub fn assert_file_security(&self, expected_user_sid: &str, file_kind: &str) {
        assert!(
            !self.is_reparse_point,
            "{file_kind} must not be a reparse point"
        );
        assert!(
            self.is_protected,
            "{file_kind} DACL must be protected (SE_DACL_PROTECTED)"
        );
        assert!(
            self.is_present,
            "{file_kind} DACL must be present (SE_DACL_PRESENT)"
        );
        assert_eq!(
            self.dacl_aces.len(),
            3,
            "{file_kind} DACL must contain exactly 3 ACEs"
        );

        let mut found_user = false;
        let mut found_system = false;
        let mut found_admins = false;

        for ace in &self.dacl_aces {
            assert_eq!(
                ace.ace_type, ACCESS_ALLOWED_ACE_TYPE,
                "ACE type must be ACCESS_ALLOWED_ACE_TYPE"
            );
            assert_eq!(
                ace.ace_flags, 0,
                "{file_kind} DACL ACE flags must be exact 0 (no inheritance)"
            );
            assert!(
                ace.mask == FILE_ALL_ACCESS || ace.mask == GENERIC_ALL,
                "{file_kind} DACL ACE mask must grant full control"
            );

            if ace.sid == expected_user_sid {
                assert!(!found_user, "Duplicate User ACE in {file_kind}");
                found_user = true;
            } else if ace.sid == "S-1-5-18" {
                assert!(!found_system, "Duplicate SYSTEM ACE in {file_kind}");
                found_system = true;
            } else if ace.sid == "S-1-5-32-544" {
                assert!(!found_admins, "Duplicate Administrators ACE in {file_kind}");
                found_admins = true;
            } else {
                panic!("Unexpected SID in {file_kind} DACL: {}", ace.sid);
            }
        }

        assert!(found_user, "User ACE missing in {file_kind}");
        assert!(found_system, "SYSTEM ACE missing in {file_kind}");
        assert!(found_admins, "Administrators ACE missing in {file_kind}");

        assert_eq!(
            self.sacl_aces.len(),
            1,
            "{file_kind} SACL must have exactly 1 mandatory label ACE"
        );
        let sacl = &self.sacl_aces[0];
        assert_eq!(
            sacl.ace_type, SYSTEM_MANDATORY_LABEL_ACE_TYPE,
            "SACL ACE type must be SYSTEM_MANDATORY_LABEL_ACE_TYPE"
        );
        assert_eq!(
            sacl.ace_flags, 0,
            "{file_kind} SACL ACE flags must be exact 0 (no inheritance)"
        );
        const NW_NR: u32 = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_READ_UP;
        assert_eq!(
            sacl.mask, NW_NR,
            "{file_kind} SACL mask must be exact NW|NR (0x3)"
        );
        assert_eq!(
            sacl.sid, "S-1-16-8192",
            "{file_kind} SACL SID must be Medium Mandatory Level (S-1-16-8192)"
        );
    }
}

/// Harness-local security descriptor inspector using direct Win32 GetSecurityInfo APIs.
#[cfg(windows)]
pub fn inspect_path_security(
    path: &std::path::Path,
    is_directory: bool,
) -> Result<InspectedSecurityDescriptor, String> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE},
        Security::{
            AclSizeInformation,
            Authorization::{ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT},
            GetAce, GetAclInformation, GetSecurityDescriptorControl, IsValidSid,
            ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_SIZE_INFORMATION, DACL_SECURITY_INFORMATION,
            LABEL_SECURITY_INFORMATION, SE_DACL_PRESENT, SE_DACL_PROTECTED,
            SYSTEM_MANDATORY_LABEL_ACE,
        },
        Storage::FileSystem::{
            CreateFileW, FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_NORMAL,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING, READ_CONTROL,
        },
    };

    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let flags = if is_directory {
        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    } else {
        FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT
    };

    let handle = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            flags,
            std::ptr::null_mut(),
        )
    };

    if handle == INVALID_HANDLE_VALUE {
        let err = unsafe { GetLastError() };
        return Err(format!("CreateFileW failed with error {}", err));
    }

    struct HandleGuard(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    let _guard = HandleGuard(handle);

    let mut tag_info: windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TAG_INFO =
        unsafe { std::mem::zeroed() };
    let info_ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            &mut tag_info as *mut _ as *mut std::ffi::c_void,
            std::mem::size_of::<windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TAG_INFO>()
                as u32,
        )
    };
    if info_ok == 0 {
        return Err(format!("GetFileInformationByHandleEx failed: {}", unsafe {
            GetLastError()
        }));
    }
    let is_reparse_point = (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

    let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut p_dacl: *mut ACL = std::ptr::null_mut();
    let mut p_sacl: *mut ACL = std::ptr::null_mut();
    let mut p_owner: *mut std::ffi::c_void = std::ptr::null_mut();
    let mut p_group: *mut std::ffi::c_void = std::ptr::null_mut();

    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            &mut p_owner,
            &mut p_group,
            &mut p_dacl as *mut _ as *mut *mut _,
            &mut p_sacl as *mut _ as *mut *mut _,
            &mut p_sd,
        )
    };

    if status != 0 || p_sd.is_null() {
        if !p_sd.is_null() {
            unsafe { LocalFree(p_sd) };
        }
        return Err(format!("GetSecurityInfo failed with code {}", status));
    }

    struct SdGuard(*mut std::ffi::c_void);
    impl Drop for SdGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { LocalFree(self.0) };
            }
        }
    }
    let _sd_guard = SdGuard(p_sd);

    let mut control: u16 = 0;
    let mut revision: u32 = 0;
    let ctrl_ok = unsafe { GetSecurityDescriptorControl(p_sd, &mut control, &mut revision) };
    if ctrl_ok == 0 {
        return Err(format!("GetSecurityDescriptorControl failed: {}", unsafe {
            GetLastError()
        }));
    }

    let is_protected = (control & SE_DACL_PROTECTED) != 0;
    let is_present = (control & SE_DACL_PRESENT) != 0;

    let mut dacl_aces = Vec::new();
    if !p_dacl.is_null() {
        let mut acl_size: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        let acl_info_ok = unsafe {
            GetAclInformation(
                p_dacl as *const ACL,
                &mut acl_size as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if acl_info_ok != 0 {
            for i in 0..acl_size.AceCount {
                let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if unsafe { GetAce(p_dacl as *const ACL, i, &mut p_ace) } != 0 && !p_ace.is_null() {
                    let header = unsafe { &*(p_ace as *const ACE_HEADER) };
                    let (mask, sid_ptr) = if header.AceType == ACCESS_ALLOWED_ACE_TYPE {
                        let ace = unsafe { &*(p_ace as *const ACCESS_ALLOWED_ACE) };
                        (
                            ace.Mask,
                            &ace.SidStart as *const u32 as *mut std::ffi::c_void,
                        )
                    } else {
                        (0, std::ptr::null_mut())
                    };

                    let sid_str = if !sid_ptr.is_null() && unsafe { IsValidSid(sid_ptr) } != 0 {
                        let mut str_ptr: *mut u16 = std::ptr::null_mut();
                        if unsafe { ConvertSidToStringSidW(sid_ptr, &mut str_ptr) } != 0
                            && !str_ptr.is_null()
                        {
                            let mut len = 0;
                            while unsafe { *str_ptr.add(len) } != 0 {
                                len += 1;
                            }
                            let slice = unsafe { std::slice::from_raw_parts(str_ptr, len) };
                            let s = std::ffi::OsString::from_wide(slice)
                                .to_string_lossy()
                                .into_owned();
                            unsafe { LocalFree(str_ptr as *mut std::ffi::c_void) };
                            s
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };

                    dacl_aces.push(InspectedAce {
                        ace_type: header.AceType,
                        ace_flags: header.AceFlags,
                        mask,
                        sid: sid_str,
                    });
                }
            }
        }
    }

    let mut sacl_aces = Vec::new();
    if !p_sacl.is_null() {
        let mut sacl_size: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        let sacl_info_ok = unsafe {
            GetAclInformation(
                p_sacl as *const ACL,
                &mut sacl_size as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if sacl_info_ok != 0 {
            for i in 0..sacl_size.AceCount {
                let mut p_ace: *mut std::ffi::c_void = std::ptr::null_mut();
                if unsafe { GetAce(p_sacl as *const ACL, i, &mut p_ace) } != 0 && !p_ace.is_null() {
                    let header = unsafe { &*(p_ace as *const ACE_HEADER) };
                    let (mask, sid_ptr) = if header.AceType == SYSTEM_MANDATORY_LABEL_ACE_TYPE {
                        let ace = unsafe { &*(p_ace as *const SYSTEM_MANDATORY_LABEL_ACE) };
                        (
                            ace.Mask,
                            &ace.SidStart as *const u32 as *mut std::ffi::c_void,
                        )
                    } else {
                        (0, std::ptr::null_mut())
                    };

                    let sid_str = if !sid_ptr.is_null() && unsafe { IsValidSid(sid_ptr) } != 0 {
                        let mut str_ptr: *mut u16 = std::ptr::null_mut();
                        if unsafe { ConvertSidToStringSidW(sid_ptr, &mut str_ptr) } != 0
                            && !str_ptr.is_null()
                        {
                            let mut len = 0;
                            while unsafe { *str_ptr.add(len) } != 0 {
                                len += 1;
                            }
                            let slice = unsafe { std::slice::from_raw_parts(str_ptr, len) };
                            let s = std::ffi::OsString::from_wide(slice)
                                .to_string_lossy()
                                .into_owned();
                            unsafe { LocalFree(str_ptr as *mut std::ffi::c_void) };
                            s
                        } else {
                            String::new()
                        }
                    } else {
                        String::new()
                    };

                    sacl_aces.push(InspectedAce {
                        ace_type: header.AceType,
                        ace_flags: header.AceFlags,
                        mask,
                        sid: sid_str,
                    });
                }
            }
        }
    }

    Ok(InspectedSecurityDescriptor {
        is_protected,
        is_present,
        is_reparse_point,
        dacl_aces,
        sacl_aces,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use patchtray_installer_core::*;
    use std::path::Path;
    use std::time::Duration;

    #[cfg(windows)]
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_SHARING_VIOLATION, GENERIC_READ, GENERIC_WRITE,
            INVALID_HANDLE_VALUE,
        },
        Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        },
    };

    fn find_harness_executable() -> std::path::PathBuf {
        if let Some(bin) = option_env!("CARGO_BIN_EXE_patchtray-installer-process-harness") {
            let p = std::path::PathBuf::from(bin);
            if p.exists() {
                return p;
            }
        }
        let current = std::env::current_exe().expect("current_exe resolution");
        if let Some(parent) = current.parent() {
            if parent.file_name().and_then(|n| n.to_str()) == Some("deps") {
                if let Some(target_dir) = parent.parent() {
                    let candidate = target_dir.join("patchtray-installer-process-harness.exe");
                    if candidate.exists() {
                        return candidate;
                    }
                }
            }
        }

        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let _ = std::process::Command::new(cargo)
            .args([
                "build",
                "--manifest-path",
                &format!("{}/Cargo.toml", manifest_dir),
                "--bin",
                "patchtray-installer-process-harness",
            ])
            .output();

        if let Some(parent) = current.parent() {
            if let Some(target_dir) = parent.parent() {
                let candidate = target_dir.join("patchtray-installer-process-harness.exe");
                if candidate.exists() {
                    return candidate;
                }
            }
        }
        current
    }

    #[test]
    fn test_known_folder_local_appdata_resolution() {
        let appdata = get_known_folder_local_appdata().expect("SHGetKnownFolderPath resolution");
        assert!(appdata.exists(), "LocalAppData must exist");
        assert!(appdata.is_dir(), "LocalAppData must be a directory");
        assert!(
            appdata.is_absolute(),
            "LocalAppData must be an absolute path"
        );
    }

    #[test]
    fn test_storage_roots_and_reparse_point_checks() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (temp_root, logs_root) =
            ensure_secure_storage_roots(&appdata).expect("Storage roots creation");

        assert!(temp_root.exists());
        assert!(logs_root.exists());
        assert!(!is_reparse_point(&temp_root).unwrap());
        assert!(!is_reparse_point(&logs_root).unwrap());
    }

    #[test]
    fn test_independent_security_descriptor_inspection_on_run_dir_and_files() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let sink = LockedPayloadSink::create(&run_dir, 1024).expect("Create sink");

        let marker_path = run_dir.path().join(LAUNCHER_OWNER_MARKER);
        let part_path = sink.part_path();

        // 1. Independent Win32 GetSecurityInfo inspection of Run Directory
        #[cfg(windows)]
        {
            let dir_sec = inspect_path_security(run_dir.path(), true)
                .expect("Inspect run directory security descriptor");
            dir_sec.assert_run_directory_security(run_dir.user_sid());

            // 2. Independent Win32 GetSecurityInfo inspection of Marker file (.pti-owner)
            let marker_sec = inspect_path_security(&marker_path, false)
                .expect("Inspect marker file security descriptor");
            marker_sec.assert_file_security(run_dir.user_sid(), "marker file");

            // 3. Independent Win32 GetSecurityInfo inspection of locked .part file
            let part_sec = inspect_path_security(part_path, false)
                .expect("Inspect part file security descriptor");
            part_sec.assert_file_security(run_dir.user_sid(), ".part payload file");
        }

        // Marker content verification
        assert!(marker_path.exists());
        let marker_content = std::fs::read(&marker_path).unwrap();
        assert_eq!(marker_content, LAUNCHER_OWNER_MARKER_CONTENT);

        drop(sink);
        let _ = std::fs::remove_dir_all(run_dir.path());
    }

    #[test]
    fn test_low_integrity_denial_on_storage_objects() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&temp_root).expect("Create run directory");
        let sink = LockedPayloadSink::create(&run_dir, 1024).expect("Create sink");

        let marker_path = run_dir.path().join(LAUNCHER_OWNER_MARKER);
        let part_path = sink.part_path().to_path_buf();

        assert!(marker_path.exists());
        assert!(part_path.exists());

        let harness_exe = find_harness_executable();

        let output = std::process::Command::new(&harness_exe)
            .arg("--harness-probe-low-integrity")
            .arg(&marker_path)
            .arg(&part_path)
            .output()
            .expect("Spawn harness probe child");

        let stdout_str = String::from_utf8_lossy(&output.stdout);
        let stderr_str = String::from_utf8_lossy(&output.stderr);

        let parsed: serde_json::Value =
            serde_json::from_str(stdout_str.trim()).unwrap_or_else(|_| {
                panic!(
                    "Failed to parse child output as JSON: stdout='{}', stderr='{}'",
                    stdout_str, stderr_str
                )
            });

        if parsed["status"] == "skipped" {
            let reason = parsed["reason"].as_str().unwrap_or("unknown");
            eprintln!(
                "SKIPPED: Low-integrity probe skipped by environment: {}",
                reason
            );
            eprintln!(
                "Runner instruction: Ensure Windows token integrity manipulation policy allows lowering TokenIntegrityLevel to Low."
            );
            drop(sink);
            let _ = std::fs::remove_dir_all(run_dir.path());
            return;
        }

        assert_eq!(output.status.code(), Some(0));
        assert_eq!(parsed["status"], "executed");
        assert_eq!(parsed["confirmedIntegrity"], "S-1-16-4096");

        // ERROR_ACCESS_DENIED is 5 in Win32
        assert_eq!(
            parsed["markerReadError"], 5,
            "Low-integrity process must be denied GENERIC_READ on marker by MIC (ERROR_ACCESS_DENIED)"
        );
        assert_eq!(
            parsed["markerWriteError"], 5,
            "Low-integrity process must be denied GENERIC_WRITE on marker by MIC (ERROR_ACCESS_DENIED)"
        );
        assert_eq!(
            parsed["partReadError"], 5,
            "Low-integrity process must be denied GENERIC_READ on part file by MIC (ERROR_ACCESS_DENIED)"
        );
        assert_eq!(
            parsed["partWriteError"], 5,
            "Low-integrity process must be denied GENERIC_WRITE on part file by MIC (ERROR_ACCESS_DENIED)"
        );

        drop(sink);
        let _ = std::fs::remove_dir_all(run_dir.path());
    }

    #[test]
    fn test_locked_payload_sink_sharing_violation_on_concurrent_write() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();
        let sink = LockedPayloadSink::create(&run_dir, 1024).expect("Create sink");

        // Attempting to open the .part file for WRITE from another handle must fail with SHARING_VIOLATION
        #[cfg(windows)]
        unsafe {
            use std::os::windows::ffi::OsStrExt;
            let wide_part: Vec<u16> = sink
                .part_path()
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();

            let bad_handle = CreateFileW(
                wide_part.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );

            assert_eq!(bad_handle, INVALID_HANDLE_VALUE);
            let err = GetLastError();
            assert_eq!(err, ERROR_SHARING_VIOLATION);

            // But opening for READ with FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE must succeed
            let read_handle = CreateFileW(
                wide_part.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(read_handle, INVALID_HANDLE_VALUE);
            CloseHandle(read_handle);
        }

        drop(sink);
        let _ = std::fs::remove_dir_all(run_dir.path());
    }

    #[test]
    fn test_locked_payload_sink_truncate_and_retry() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();

        let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();
        let mut sink = LockedPayloadSink::create(&run_dir, 200).unwrap();

        // Attempt 1: write 80 bytes
        sink.write_chunk(&[0x11u8; 80]).unwrap();
        assert_eq!(sink.bytes_written(), 80);

        // Retry: reset sink
        sink.reset().unwrap();
        assert_eq!(sink.bytes_written(), 0);

        // Attempt 2: write 200 bytes
        sink.write_chunk(&[0x22u8; 200]).unwrap();
        assert_eq!(sink.bytes_written(), 200);

        // Size overflow check
        let overflow = sink.write_chunk(&[0x33u8; 1]);
        assert_eq!(overflow.unwrap_err(), FatalErrorCode::PayloadSizeMismatch);

        drop(sink);
        let _ = std::fs::remove_dir_all(run_dir.path());
    }

    #[test]
    fn test_deferred_cleanup_preserves_sentinel_behind_real_junction() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let test_temp_root = appdata
            .join("PatchTray")
            .join("Installer")
            .join("Temp")
            .join(format!(
                "harness_clean_junc_{}",
                generate_secure_random_hex().unwrap()
            ));
        std::fs::create_dir_all(&test_temp_root).unwrap();

        // Create an external directory outside temp containing a critical sentinel file
        let external_target = appdata.join("PatchTray").join(format!(
            "harness_external_sentinel_{}",
            generate_secure_random_hex().unwrap()
        ));
        std::fs::create_dir_all(&external_target).unwrap();
        let sentinel_file = external_target.join("important_user_data.txt");
        std::fs::write(&sentinel_file, b"CRITICAL_DATA_MUST_SURVIVE").unwrap();

        // Try creating an actual NTFS junction pointing to external_target
        let junction_dir = test_temp_root.join("junction_test_dir");
        let mut junction_created = false;

        #[cfg(windows)]
        {
            // Attempt to create a junction using Windows cmd mklink /J
            let status = std::process::Command::new("cmd")
                .args([
                    "/c",
                    "mklink",
                    "/J",
                    &junction_dir.to_string_lossy(),
                    &external_target.to_string_lossy(),
                ])
                .output();

            if let Ok(out) = status {
                if out.status.success() {
                    junction_created = true;
                }
            }
        }

        if !junction_created {
            eprintln!("SKIPPED: Directory junction creation requires NTFS junction privileges on this system.");
        } else {
            // Verify is_reparse_point returns true for junction
            assert!(
                is_reparse_point(&junction_dir).unwrap(),
                "Created junction must be recognized as a reparse point"
            );
        }

        // Create a simulated old directory in temp
        let old_run_dir = test_temp_root.join("old_run_dir_with_foreign");
        std::fs::create_dir_all(&old_run_dir).unwrap();
        std::fs::write(
            old_run_dir.join(LAUNCHER_OWNER_MARKER),
            LAUNCHER_OWNER_MARKER_CONTENT,
        )
        .unwrap();

        // Place an unrecognized file in old_run_dir
        std::fs::write(old_run_dir.join("unknown_file.bin"), b"foreign").unwrap();

        let summary = clean_deferred_temp_directories(&test_temp_root, Duration::ZERO).unwrap();

        assert_eq!(summary.cleaned_dirs, 0);
        assert!(summary.retained_dirs >= 1);
        assert!(sentinel_file.exists());
        assert_eq!(
            std::fs::read(&sentinel_file).unwrap(),
            b"CRITICAL_DATA_MUST_SURVIVE"
        );

        if junction_created {
            let _ = std::fs::remove_dir(&junction_dir);
        }
        let _ = std::fs::remove_dir_all(&test_temp_root);
        let _ = std::fs::remove_dir_all(&external_target);
    }

    #[test]
    fn test_release_pe_does_not_contain_test_or_harness_strings() {
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
        let manifest_path = Path::new(&manifest_dir);
        let repo_root = manifest_path
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .and_then(|p| p.parent());

        if let Some(root) = repo_root {
            let release_pe_candidates = [
                root.join("installer")
                    .join("launcher")
                    .join("target")
                    .join("x86_64-pc-windows-msvc")
                    .join("release")
                    .join("PatchTrayInstaller.exe"),
                root.join("installer")
                    .join("launcher")
                    .join("target")
                    .join("release")
                    .join("PatchTrayInstaller.exe"),
            ];

            for cand in release_pe_candidates {
                if cand.exists() {
                    let pe_bytes = std::fs::read(&cand).expect("Read release PE binary");
                    let pe_text = String::from_utf8_lossy(&pe_bytes);

                    let forbidden_test_markers = [
                        "PatchTrayTest_",
                        "harness_dacl_",
                        "harness_sink_lock_",
                        "harness_clean_junc_",
                        "harness_external_sentinel_",
                        "CRITICAL_DATA_MUST_SURVIVE",
                        ".pti-test-owner",
                    ];

                    for marker in forbidden_test_markers {
                        assert!(
                            !pe_text.contains(marker),
                            "Release PE binary at {} must not contain test marker '{}'",
                            cand.display(),
                            marker
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn test_static_source_audit_process_boundary() {
        fn strip_comments(source: &str) -> String {
            let bytes = source.as_bytes();
            let mut output = Vec::with_capacity(bytes.len());
            let mut index = 0;
            let mut block_depth = 0usize;
            let mut in_string = false;
            let mut raw_hashes = None;

            while index < bytes.len() {
                if block_depth > 0 {
                    if bytes[index..].starts_with(b"/*") {
                        block_depth += 1;
                        output.extend_from_slice(b"  ");
                        index += 2;
                    } else if bytes[index..].starts_with(b"*/") {
                        block_depth -= 1;
                        output.extend_from_slice(b"  ");
                        index += 2;
                    } else {
                        output.push(if bytes[index] == b'\n' { b'\n' } else { b' ' });
                        index += 1;
                    }
                    continue;
                }

                if let Some(hash_count) = raw_hashes {
                    output.push(bytes[index]);
                    if bytes[index] == b'"'
                        && bytes
                            .get(index + 1..index + 1 + hash_count)
                            .is_some_and(|hashes| hashes.iter().all(|byte| *byte == b'#'))
                    {
                        output.extend_from_slice(&bytes[index + 1..index + 1 + hash_count]);
                        index += hash_count;
                        raw_hashes = None;
                    }
                    index += 1;
                    continue;
                }

                if in_string {
                    output.push(bytes[index]);
                    if bytes[index] == b'\\' && index + 1 < bytes.len() {
                        output.push(bytes[index + 1]);
                        index += 2;
                    } else {
                        if bytes[index] == b'"' {
                            in_string = false;
                        }
                        index += 1;
                    }
                    continue;
                }

                if bytes[index..].starts_with(b"//") {
                    while index < bytes.len() && bytes[index] != b'\n' {
                        output.push(b' ');
                        index += 1;
                    }
                } else if bytes[index..].starts_with(b"/*") {
                    block_depth = 1;
                    output.extend_from_slice(b"  ");
                    index += 2;
                } else {
                    let raw_start = if bytes[index] == b'r' {
                        Some(index + 1)
                    } else if bytes[index..].starts_with(b"br") {
                        Some(index + 2)
                    } else {
                        None
                    };
                    if let Some(mut cursor) = raw_start {
                        while bytes.get(cursor) == Some(&b'#') {
                            cursor += 1;
                        }
                        if bytes.get(cursor) == Some(&b'"') {
                            raw_hashes = Some(cursor - raw_start.unwrap());
                            output.extend_from_slice(&bytes[index..=cursor]);
                            index = cursor + 1;
                            continue;
                        }
                    }

                    output.push(bytes[index]);
                    if bytes[index] == b'"' {
                        in_string = true;
                    }
                    index += 1;
                }
            }

            String::from_utf8(output).expect("comment stripping preserves UTF-8")
        }

        fn identifiers(source: &str) -> impl Iterator<Item = &str> {
            source
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|identifier| !identifier.is_empty())
        }

        fn identifier_sites_followed_by(
            source: &str,
            expected: &str,
            following: u8,
        ) -> Vec<(usize, String)> {
            let bytes = source.as_bytes();
            let mut sites = Vec::new();
            let mut index = 0;
            while index < bytes.len() {
                if bytes[index].is_ascii_alphabetic() || bytes[index] == b'_' {
                    let start = index;
                    index += 1;
                    while index < bytes.len()
                        && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                    {
                        index += 1;
                    }
                    if &source[start..index] == expected {
                        let mut next = index;
                        while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                            next += 1;
                        }
                        if bytes.get(next) == Some(&following) {
                            let line_number =
                                source[..start].bytes().filter(|b| *b == b'\n').count() + 1;
                            let line = source.lines().nth(line_number - 1).unwrap_or_default();
                            sites.push((line_number, line.trim().to_string()));
                        }
                    }
                } else {
                    index += 1;
                }
            }
            sites
        }

        fn forbidden_process_references(source: &str) -> Vec<(usize, String, String)> {
            let mut references = Vec::new();
            for (line_index, line) in source.lines().enumerate() {
                for identifier in identifiers(line) {
                    let forbidden = identifier == "Command"
                        || (identifier.starts_with("CreateProcess")
                            && identifier != "CreateProcessW")
                        || identifier.starts_with("ShellExecute")
                        || identifier == "WinExec"
                        || identifier.starts_with("GetProcAddress")
                        || identifier.starts_with("LoadLibrary")
                        || identifier == "LdrGetProcedureAddress"
                        || identifier == "LdrLoadDll"
                        || identifier == "NtCreateUserProcess"
                        || identifier == "RtlCreateUserProcess";
                    if forbidden {
                        references.push((
                            line_index + 1,
                            identifier.to_string(),
                            line.trim().to_string(),
                        ));
                    }
                }
            }
            references
        }

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let crates_dir = manifest_dir
            .parent()
            .expect("crates directory resolution from CARGO_MANIFEST_DIR");

        let production_crate_dirs = [
            crates_dir.join("patchtray-installer"),
            crates_dir.join("patchtray-installer-core"),
            crates_dir.join("patchtray-installer-strict-json"),
        ];

        fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
            if dir.is_dir() {
                for entry in std::fs::read_dir(dir).expect("read_dir") {
                    let entry = entry.expect("dir entry");
                    let path = entry.path();
                    if path.is_dir() {
                        collect_rs_files(&path, out);
                    } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                        out.push(path);
                    }
                }
            }
        }

        let mut production_rs_files = Vec::new();
        for crate_dir in &production_crate_dirs {
            let src_dir = crate_dir.join("src");
            collect_rs_files(&src_dir, &mut production_rs_files);
        }

        assert!(
            !production_rs_files.is_empty(),
            "Production source files must be discovered"
        );

        let mut create_process_call_sites = Vec::new();

        for file_path in &production_rs_files {
            let content = std::fs::read_to_string(file_path)
                .unwrap_or_else(|e| panic!("Failed to read {}: {}", file_path.display(), e));

            // Isolate production code by extracting prefix before #[cfg(test)]
            let prod_content = if let Some(test_idx) = content.find("#[cfg(test)]") {
                &content[..test_idx]
            } else {
                &content[..]
            };
            let prod_content = strip_comments(prod_content);

            let norm_path = file_path.to_string_lossy().replace('\\', "/");

            for (line_number, line) in
                identifier_sites_followed_by(&prod_content, "CreateProcessW", b'(')
            {
                create_process_call_sites.push((norm_path.clone(), line_number, line));
            }

            let forbidden_references = forbidden_process_references(&prod_content);
            assert!(
                forbidden_references.is_empty(),
                "Forbidden process execution reference in production code at {}: {:?}",
                norm_path,
                forbidden_references
            );

            // Disallow script-host and installer execution strings (except COMSPEC).
            for (line_index, line) in prod_content.lines().enumerate() {
                let lower = line.to_ascii_lowercase();
                assert!(
                    !lower.contains("powershell")
                        && !lower.contains("pwsh")
                        && !lower.contains("msiexec"),
                    "Forbidden interpreter/installer execution reference in production code at {}:{}: {}",
                    norm_path,
                    line_index + 1,
                    line.trim()
                );
            }
        }

        for bypass in [
            "use std::process::Command as Runner;",
            "use std::process::{ExitCode, Command as Runner};",
            "use std::process as task; let _ = task::Command::new(\"payload.exe\");",
            "unsafe { CreateProcessA(std::ptr::null(), std::ptr::null_mut()); }",
            "use windows_sys::Win32::UI::Shell::ShellExecuteExW as launch;",
            "extern \"system\" { fn WinExec(command: *const u8, show: u32); }",
            "use windows_sys::Win32::System::LibraryLoader::GetProcAddress as resolve;",
            "let library = LoadLibraryW(name);",
            "let url = \"https://example.invalid\"; GetProcAddress(module, name);",
        ] {
            let stripped = strip_comments(bypass);
            assert!(
                !forbidden_process_references(&stripped).is_empty(),
                "Source audit must reject bypass: {bypass}"
            );
        }

        let comment_only = r#"
            // Command::new("payload.exe"); CreateProcessA(...); GetProcAddress(...);
            /// ShellExecuteExW and LoadLibraryW are forbidden in production code.
            //! WinExec must remain absent.
            let allowed = "https://example.invalid"; // CreateProcessW(...)
            /* Command::new("payload.exe"); CreateProcessW(...); */
        "#;
        let stripped_comments = strip_comments(comment_only);
        assert!(forbidden_process_references(&stripped_comments).is_empty());
        assert!(
            identifier_sites_followed_by(&stripped_comments, "CreateProcessW", b'(').is_empty()
        );
        assert_eq!(
            identifier_sites_followed_by(
                "unsafe { CreateProcessW (app, cmd); }",
                "CreateProcessW",
                b'('
            )
            .len(),
            1,
            "CreateProcessW calls with whitespace before '(' must be counted"
        );

        // Require exactly one literal CreateProcessW( call expression across all production packages
        assert_eq!(
            create_process_call_sites.len(),
            1,
            "Expected exactly one production CreateProcessW call expression, found: {:?}",
            create_process_call_sites
        );

        let (target_file, _, _) = &create_process_call_sites[0];
        assert!(
            target_file.ends_with("patchtray-installer/src/process.rs"),
            "Sole CreateProcessW call must reside in patchtray-installer/src/process.rs, found in: {}",
            target_file
        );

        // 3. Verify public launch signature and lack of low-level spawn helpers
        let process_rs_path = crates_dir
            .join("patchtray-installer")
            .join("src")
            .join("process.rs");
        let process_rs_content =
            std::fs::read_to_string(&process_rs_path).expect("read process.rs");
        let process_prod_content = if let Some(idx) = process_rs_content.find("#[cfg(test)]") {
            &process_rs_content[..idx]
        } else {
            &process_rs_content[..]
        };
        let process_prod_content = strip_comments(process_prod_content);

        // Assert launch_verified_payload consumes VerifiedPayload by value
        assert!(
            process_prod_content.contains("pub fn launch_verified_payload("),
            "process.rs must declare pub fn launch_verified_payload"
        );
        assert!(
            process_prod_content.contains("payload: VerifiedPayload")
                || process_prod_content.contains("mut payload: VerifiedPayload"),
            "launch_verified_payload must consume VerifiedPayload by value"
        );
        assert!(
            !process_prod_content.contains("payload: &VerifiedPayload")
                && !process_prod_content.contains("payload: &mut VerifiedPayload"),
            "launch_verified_payload must NOT take VerifiedPayload by reference"
        );

        let verification_rs_path = crates_dir
            .join("patchtray-installer-core")
            .join("src")
            .join("verification.rs");
        let verification_rs_content =
            std::fs::read_to_string(&verification_rs_path).expect("read verification.rs");
        let verification_prod_content = verification_rs_content
            .split("#[cfg(test)]")
            .next()
            .expect("production verification.rs prefix");
        let verification_prod_content = strip_comments(verification_prod_content);
        let verified_payload_start = verification_prod_content
            .find("pub struct VerifiedPayload")
            .expect("VerifiedPayload declaration");
        let verified_payload_open = verification_prod_content[verified_payload_start..]
            .find('{')
            .map(|offset| verified_payload_start + offset)
            .expect("VerifiedPayload opening brace");
        let verified_payload_close = verification_prod_content[verified_payload_open..]
            .find('}')
            .map(|offset| verified_payload_open + offset)
            .expect("VerifiedPayload closing brace");
        let verified_payload_fields =
            &verification_prod_content[verified_payload_open + 1..verified_payload_close];
        assert!(
            verified_payload_fields.contains("_sealed: ()"),
            "VerifiedPayload must retain its private seal"
        );
        assert!(
            !verified_payload_fields
                .lines()
                .any(|line| line.trim_start().starts_with("pub")),
            "VerifiedPayload fields must remain private"
        );

        let preceding_item_end = verification_prod_content[..verified_payload_start]
            .rfind('}')
            .map_or(0, |index| index + 1);
        assert!(
            !identifiers(&verification_prod_content[preceding_item_end..verified_payload_start])
                .any(|identifier| identifier == "Clone"),
            "VerifiedPayload must remain non-Clone"
        );
        let verification_identifiers: Vec<_> = identifiers(&verification_prod_content).collect();
        assert!(
            !verification_identifiers
                .windows(4)
                .any(|tokens| tokens == ["impl", "Clone", "for", "VerifiedPayload"]),
            "VerifiedPayload must not implement Clone"
        );
        let verified_payload_declarations_and_mints =
            identifier_sites_followed_by(&verification_prod_content, "VerifiedPayload", b'{')
                .into_iter()
                .filter(|(_, line)| !line.starts_with("impl "))
                .collect::<Vec<_>>();
        assert_eq!(
            verified_payload_declarations_and_mints.len(),
            2,
            "VerifiedPayload must have one declaration and one internal mint site: {:?}",
            verified_payload_declarations_and_mints
        );

        // Assert create_process_internal is strictly private (not pub)
        assert!(
            !process_prod_content.contains("pub fn create_process_internal"),
            "create_process_internal must NOT be public"
        );
        assert!(
            !process_prod_content.contains("pub(crate) fn create_process_internal"),
            "create_process_internal must NOT be pub(crate)"
        );

        // Ensure no other public spawn helper exists in process.rs
        for line in process_prod_content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("pub fn ")
                || trimmed.starts_with("pub(crate) fn ")
                || trimmed.starts_with("pub const fn ")
            {
                let is_allowed_public = trimmed.starts_with("pub fn launch_verified_payload")
                    || trimmed.starts_with("pub fn is_valid_absolute_path_str")
                    || trimmed.starts_with("pub fn validate_string_characters")
                    || trimmed.starts_with("pub fn build_quoted_argv0")
                    || trimmed.starts_with("pub fn validate_and_sort_environment")
                    || trimmed.starts_with("pub fn serialize_environment_block")
                    || trimmed.starts_with("pub fn build_canonical_environment")
                    || trimmed.starts_with("pub fn new")
                    || trimmed.starts_with("pub const fn attempt_id")
                    || trimmed.starts_with("pub fn capability_handoffs")
                    || trimmed.starts_with("pub const fn capability_handoffs")
                    || trimmed.starts_with("pub fn create_process_calls")
                    || trimmed.starts_with("pub const fn create_process_calls")
                    || trimmed.starts_with("pub fn create_process_successes")
                    || trimmed.starts_with("pub const fn create_process_successes")
                    || trimmed.starts_with("pub fn snapshot")
                    || trimmed.starts_with("pub const fn process_id");
                assert!(
                    is_allowed_public,
                    "Unexpected public function in process.rs: {}",
                    trimmed
                );
            }
        }
    }
}
