//! Payload capability verification and atomic StartingInstaller finalization.
//!
//! Enforces the canonical Phase C verification chain over the post-transition read/delete
//! `LockedPayload` handle C:
//! 1. Memory mapping over the retained handle C without path reopen.
//! 2. Detached Minisign updater signature verification over mapped payload bytes.
//! 3. Authenticode digital signature trust and durable publisher identity EKU matching.
//! 4. Embedded PE `ProductVersion` parsing and exact version matching.
//! 5. Atomic `StartingInstaller` commit point with cross-session finalization lock, rollback enforcement,
//!    handle C / path binding re-verification, size and SHA-256 recheck, best-effort HKCU rollback append,
//!    and minting of the single-use `VerifiedPayload` capability.

use std::fmt;
use std::path::Path;

use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::minisign::{parse_minisign_envelope, verify_minisign_signature};
use crate::policy::UpdaterKeyring;
use crate::rollback::{FinalizationGuard, RollbackStore};
use crate::storage::{FileIdentity, LockedPayload};
use crate::{FatalErrorCode, WarningCode};

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileIdInfo, GetFileInformationByHandleEx, GetFileSizeEx,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
};
#[cfg(windows)]
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, UnmapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_READONLY,
};

/// Detailed payload verification error carrying the authoritative fatal code
/// and optional raw native OS/WinTrust error status.
///
/// Intentionally non-`Clone`. Its `Debug` and `Display` implementations redact
/// sensitive context and do not leak paths, certificates, or secrets.
#[derive(PartialEq, Eq)]
pub struct PayloadVerificationError {
    code: FatalErrorCode,
    os_error_code: Option<u32>,
}

impl PayloadVerificationError {
    /// Creates a new payload verification error with fatal code and optional OS error code.
    pub(crate) const fn new(code: FatalErrorCode, os_error_code: Option<u32>) -> Self {
        Self {
            code,
            os_error_code,
        }
    }

    /// Creates a payload verification error with fatal code and no OS error code.
    pub(crate) const fn from_code(code: FatalErrorCode) -> Self {
        Self {
            code,
            os_error_code: None,
        }
    }

    /// Returns the authoritative fatal error code.
    pub const fn code(&self) -> FatalErrorCode {
        self.code
    }

    /// Returns the optional raw OS/native error code if available.
    pub const fn os_error_code(&self) -> Option<u32> {
        self.os_error_code
    }
}

impl fmt::Debug for PayloadVerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PayloadVerificationError")
            .field("code", &self.code)
            .field("os_error_code", &self.os_error_code)
            .finish()
    }
}

impl fmt::Display for PayloadVerificationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.os_error_code {
            Some(status) => write!(
                f,
                "[{}] {}: OS error code 0x{:08X}",
                self.code.id(),
                self.code.name(),
                status
            ),
            None => write!(f, "[{}] {}", self.code.id(), self.code.name()),
        }
    }
}

impl std::error::Error for PayloadVerificationError {}

impl From<FatalErrorCode> for PayloadVerificationError {
    fn from(code: FatalErrorCode) -> Self {
        Self::from_code(code)
    }
}

impl From<crate::authenticode::AuthenticodeError> for PayloadVerificationError {
    fn from(err: crate::authenticode::AuthenticodeError) -> Self {
        Self::new(err.code(), err.native_status())
    }
}

/// An unforgeable, intermediate capability produced after verifying the payload's
/// updater Minisign signature, Authenticode digital signature trust, durable publisher
/// identity EKU, and embedded PE ProductVersion over retained handle C.
///
/// Intentionally non-`Clone` and sealed. Its `Debug` implementation redacts sensitive fields.
pub struct VerifiedCandidate {
    locked: LockedPayload,
    updater_key_id: String,
    durable_identity_eku: String,
    normalized_subject: Option<String>,
    _sealed: (),
}

impl fmt::Debug for VerifiedCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedCandidate")
            .field("final_path", &"[redacted]")
            .field("version", &"[redacted]")
            .field("updater_key_id", &"[redacted]")
            .field("durable_identity_eku", &"[redacted]")
            .field("has_subject", &self.normalized_subject.is_some())
            .finish()
    }
}

/// An opaque, single-use, non-`Clone` capability minted strictly at the atomic `StartingInstaller`
/// commit point.
///
/// Encapsulates the write/delete-locked file handle C (preventing modification or replacement),
/// the verified executable path, and the verified cryptographic publisher and version identity.
pub struct VerifiedPayload {
    locked: LockedPayload,
    updater_key_id: String,
    durable_identity_eku: String,
    normalized_subject: Option<String>,
    _sealed: (),
}

impl fmt::Debug for VerifiedPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedPayload")
            .field("final_path", &"[redacted]")
            .field("run_dir", &"[redacted]")
            .field("version", &"[redacted]")
            .field("updater_key_id", &"[redacted]")
            .field("durable_identity_eku", &"[redacted]")
            .field("has_subject", &self.normalized_subject.is_some())
            .finish()
    }
}

impl VerifiedPayload {
    /// Returns the verified final executable path.
    pub fn final_path(&self) -> &Path {
        self.locked.final_path()
    }

    /// Returns the secure temporary run directory path containing the payload.
    pub fn run_dir(&self) -> &Path {
        self.locked.run_dir()
    }

    /// Returns the validated semantic version of the payload bundle.
    pub fn version(&self) -> &semver::Version {
        self.locked.version()
    }

    /// Returns the stable volume and file identity captured for the payload.
    pub fn file_identity(&self) -> FileIdentity {
        self.locked.file_identity()
    }

    /// Returns the accepted updater public key identifier (16 uppercase hex chars).
    pub fn updater_key_id(&self) -> &str {
        &self.updater_key_id
    }

    /// Returns the verified Microsoft Artifact Signing durable publisher identity EKU string.
    pub fn durable_identity_eku(&self) -> &str {
        &self.durable_identity_eku
    }

    /// Returns the normalized subject distinguished name of the signing certificate if available (diagnostic only).
    pub fn normalized_subject(&self) -> Option<&str> {
        self.normalized_subject.as_deref()
    }

    /// Public one-way method that only disarms `LockedPayload` deletion on drop.
    ///
    /// Must be called by the process module strictly after `CreateProcessW` succeeds.
    pub fn complete_handoff_after_process_creation(&mut self) {
        self.locked.mark_handoff_complete();
    }
}

/// Outcome of atomic payload finalization containing the minted `VerifiedPayload` capability
/// and any ordered deduplicated non-fatal warning codes encountered during finalization.
#[derive(Debug)]
pub struct FinalizationOutcome {
    payload: VerifiedPayload,
    warnings: Vec<WarningCode>,
}

impl FinalizationOutcome {
    /// Returns the slice of ordered deduplicated warning codes recorded during finalization.
    pub fn warnings(&self) -> &[WarningCode] {
        &self.warnings
    }

    /// Consumes the outcome, returning the verified payload capability and warning codes.
    pub fn into_parts(self) -> (VerifiedPayload, Vec<WarningCode>) {
        (self.payload, self.warnings)
    }
}

#[cfg(windows)]
struct ReadOnlyMappedView {
    ptr: *const u8,
    len: usize,
    map_handle: HANDLE,
}

#[cfg(windows)]
impl ReadOnlyMappedView {
    fn map(handle: HANDLE, expected_len: usize) -> Result<Self, FatalErrorCode> {
        if expected_len == 0 || expected_len > 500_000_000 {
            return Err(FatalErrorCode::PayloadSizeMismatch);
        }

        let map_handle = unsafe {
            CreateFileMappingW(
                handle,
                std::ptr::null_mut(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };

        if map_handle.is_null() || map_handle == INVALID_HANDLE_VALUE {
            return Err(FatalErrorCode::PayloadUpdaterSignatureInvalid);
        }

        let view_address = unsafe { MapViewOfFile(map_handle, FILE_MAP_READ, 0, 0, expected_len) };

        if view_address.Value.is_null() {
            unsafe {
                CloseHandle(map_handle);
            }
            return Err(FatalErrorCode::PayloadUpdaterSignatureInvalid);
        }

        Ok(Self {
            ptr: view_address.Value as *const u8,
            len: expected_len,
            map_handle,
        })
    }

    fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

#[cfg(windows)]
impl Drop for ReadOnlyMappedView {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.ptr as *mut std::ffi::c_void,
                });
            }
        }
        if !self.map_handle.is_null() && self.map_handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.map_handle);
            }
        }
    }
}

/// Verifies the payload updater signature, Authenticode digital signature trust, durable publisher identity EKU,
/// and embedded PE ProductVersion over the retained locked payload handle C, returning detailed verification errors.
///
/// Order of verification:
/// 1. Create a bounded read-only view of the same retained handle C (`CreateFileMappingW(PAGE_READONLY)` + `MapViewOfFile(FILE_MAP_READ)`).
///    Exact size must equal `LockedPayload` expected size and <= 500 MB.
/// 2. Parse stored 4-line updater Minisign envelope, select exact key ID from `UpdaterKeyring`, verify signature over complete mapped payload bytes.
///    Remaps all parser/key/crypto failures to `FatalErrorCode::PayloadUpdaterSignatureInvalid` (PTI-205).
/// 3. Call `authenticode::verify_authenticode_and_publisher` on handle C and final path with expected durable identity EKU.
/// 4. Call `pe_version::parse_product_version` on mapped bytes and require exact match with `LockedPayload` version (PTI-206 on mismatch/error).
/// 5. Return `Ok(VerifiedCandidate)` owning `LockedPayload` + verified identity metadata.
pub fn verify_locked_payload_detailed(
    locked: LockedPayload,
    updater_keys: &UpdaterKeyring,
    expected_durable_identity_eku: &str,
) -> Result<VerifiedCandidate, PayloadVerificationError> {
    #[cfg(windows)]
    {
        // 1. Verify exact file size and create bounded read-only memory map over retained handle C
        let mut file_size: i64 = 0;
        let size_ok = unsafe { GetFileSizeEx(locked.handle().raw(), &mut file_size) };
        if size_ok == 0
            || file_size < 0
            || (file_size as u64) != locked.expected_size()
            || (file_size as u64) > 500_000_000
        {
            return Err(PayloadVerificationError::from_code(
                FatalErrorCode::PayloadSizeMismatch,
            ));
        }

        let view = ReadOnlyMappedView::map(locked.handle().raw(), locked.expected_size() as usize)
            .map_err(PayloadVerificationError::from_code)?;
        let mapped_bytes = view.as_slice();

        // 2. Parse stored Minisign envelope, find matching key in UpdaterKeyring, verify signature
        let envelope = parse_minisign_envelope(locked.updater_signature_envelope().as_bytes())
            .map_err(|_| {
                PayloadVerificationError::from_code(FatalErrorCode::PayloadUpdaterSignatureInvalid)
            })?;

        let public_key = updater_keys.get_by_id(envelope.key_id()).ok_or_else(|| {
            PayloadVerificationError::from_code(FatalErrorCode::PayloadUpdaterSignatureInvalid)
        })?;

        verify_minisign_signature(mapped_bytes, &envelope, public_key).map_err(|_| {
            PayloadVerificationError::from_code(FatalErrorCode::PayloadUpdaterSignatureInvalid)
        })?;

        let accepted_updater_key_id = envelope.key_id().to_string();

        // 3. Verify Authenticode digital signature trust and durable publisher identity EKU
        let publisher_identity = crate::authenticode::verify_authenticode_and_publisher(
            locked.handle().raw(),
            locked.final_path(),
            expected_durable_identity_eku,
        )?;

        // 4. Parse PE ProductVersion from mapped bytes and require exact match with locked payload version
        let pe_ver = crate::pe_version::parse_product_version(mapped_bytes).map_err(|_| {
            PayloadVerificationError::from_code(FatalErrorCode::PayloadAppVersionUnsupported)
        })?;

        if &pe_ver != locked.version() {
            return Err(PayloadVerificationError::from_code(
                FatalErrorCode::PayloadAppVersionUnsupported,
            ));
        }

        drop(view);

        // 5. Mint VerifiedCandidate owning LockedPayload
        Ok(VerifiedCandidate {
            locked,
            updater_key_id: accepted_updater_key_id,
            durable_identity_eku: publisher_identity.durable_identity_eku().to_string(),
            normalized_subject: publisher_identity.normalized_subject().map(String::from),
            _sealed: (),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = (locked, updater_keys, expected_durable_identity_eku);
        Err(PayloadVerificationError::from_code(
            FatalErrorCode::PayloadUpdaterSignatureInvalid,
        ))
    }
}

/// Verifies the payload updater signature, Authenticode digital signature trust, durable publisher identity EKU,
/// and embedded PE ProductVersion over the retained locked payload handle C.
///
/// Compatibility wrapper over [`verify_locked_payload_detailed`], mapping detailed errors
/// to the authoritative [`FatalErrorCode`].
pub fn verify_locked_payload(
    locked: LockedPayload,
    updater_keys: &UpdaterKeyring,
    expected_durable_identity_eku: &str,
) -> Result<VerifiedCandidate, FatalErrorCode> {
    verify_locked_payload_detailed(locked, updater_keys, expected_durable_identity_eku)
        .map_err(|err| err.code())
}

/// Atomically finalizes verification at the `StartingInstaller` commit point:
/// 1. Acquires user-wide `FinalizationGuard` from `RollbackStore` and holds it across all checks, append, and mint.
/// 2. Collects guard read warning. If observed max version > candidate version, fails with `PayloadAppVersionUnsupported` (PTI-206).
/// 3. Rechecks handle C identity equals captured `FileIdentity` and exact secure DACL/MIC/non-reparse.
/// 4. Rebinds `final_path` no-follow with metadata-only access/share compatible with C and proves same `FileIdentity` and security.
/// 5. Re-maps/rereads handle C and verifies exact size and constant-time SHA-256 digest against expected metadata.
/// 6. Appends verified version to `RollbackStore` under the held guard (write failure yields warning-only `RollbackWriteWarning`).
/// 7. Mints and returns `FinalizationOutcome` with `VerifiedPayload` and deduplicated warnings ordered read then write.
pub fn finalize_verified_payload(
    candidate: VerifiedCandidate,
    rollback_store: &RollbackStore,
) -> Result<FinalizationOutcome, FatalErrorCode> {
    #[cfg(windows)]
    {
        // 1. Acquire finalization guard and collect read warning
        let guard = FinalizationGuard::acquire(rollback_store)?;
        let mut warnings: Vec<WarningCode> = Vec::new();
        if let Some(read_warn) = guard.read_warning() {
            warnings.push(read_warn);
        }

        // 2. Rollback check: fail PTI-206 if rollback store contains a higher version
        if let Some(max_ver) = guard.observed_max() {
            if max_ver > candidate.locked.version() {
                return Err(FatalErrorCode::PayloadAppVersionUnsupported);
            }
        }

        // 3. Recheck handle C identity equals captured FileIdentity
        let mut c_id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
        let c_id_ok = unsafe {
            GetFileInformationByHandleEx(
                candidate.locked.handle().raw(),
                FileIdInfo,
                &mut c_id_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        };
        if c_id_ok == 0 {
            return Err(FatalErrorCode::PayloadStorageWriteFailed);
        }
        let expected_file_id = candidate.locked.file_identity();
        if c_id_info.VolumeSerialNumber != expected_file_id.volume_serial_number
            || c_id_info.FileId.Identifier != expected_file_id.file_id
        {
            return Err(FatalErrorCode::PayloadStorageWriteFailed);
        }

        // 4. Recheck handle C security (DACL/MIC/non-reparse)
        let user_sid = crate::storage::get_current_user_sid_string()?;
        if !crate::storage::verify_file_handle_security(candidate.locked.handle().raw(), &user_sid)?
        {
            return Err(FatalErrorCode::PayloadStorageWriteFailed);
        }

        // 5. Rebind final_path no-follow with metadata-only access/share compatible with C and prove same FileId/security
        let final_path_wide = crate::storage::to_wide_path(candidate.locked.final_path());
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
        if path_check_raw.is_null() || path_check_raw == INVALID_HANDLE_VALUE {
            return Err(FatalErrorCode::PayloadStorageWriteFailed);
        }
        let path_check_handle = unsafe { crate::storage::OwnedHandle::from_raw(path_check_raw) };

        if !crate::storage::verify_file_handle_security(path_check_handle.raw(), &user_sid)? {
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
        if path_check_id_info.VolumeSerialNumber != expected_file_id.volume_serial_number
            || path_check_id_info.FileId.Identifier != expected_file_id.file_id
        {
            return Err(FatalErrorCode::PayloadStorageWriteFailed);
        }
        drop(path_check_handle);

        // 6. Recheck exact size and constant-time SHA-256 over handle C
        let mut file_size: i64 = 0;
        let size_ok = unsafe { GetFileSizeEx(candidate.locked.handle().raw(), &mut file_size) };
        if size_ok == 0
            || file_size < 0
            || (file_size as u64) != candidate.locked.expected_size()
            || (file_size as u64) > 500_000_000
        {
            return Err(FatalErrorCode::PayloadSizeMismatch);
        }

        let view = ReadOnlyMappedView::map(
            candidate.locked.handle().raw(),
            candidate.locked.expected_size() as usize,
        )
        .map_err(|_| FatalErrorCode::PayloadStorageWriteFailed)?;
        let mut hasher = Sha256::new();
        hasher.update(view.as_slice());
        let digest: [u8; 32] = hasher.finalize().into();
        drop(view);

        if !bool::from(digest.ct_eq(candidate.locked.expected_sha256())) {
            return Err(FatalErrorCode::PayloadHashMismatch);
        }

        // 7. Append version to rollback store under the held guard
        if let Err(write_warn) = rollback_store.append_version(candidate.locked.version()) {
            if !warnings.contains(&write_warn) {
                warnings.push(write_warn);
            }
        }

        // 8. Mint VerifiedPayload
        let payload = VerifiedPayload {
            locked: candidate.locked,
            updater_key_id: candidate.updater_key_id,
            durable_identity_eku: candidate.durable_identity_eku,
            normalized_subject: candidate.normalized_subject,
            _sealed: (),
        };

        drop(guard);

        Ok(FinalizationOutcome { payload, warnings })
    }
    #[cfg(not(windows))]
    {
        let _ = (candidate, rollback_store);
        Err(FatalErrorCode::PayloadStorageWriteFailed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network::ResponseSink;
    use crate::policy::MinisignPublicKey;
    use crate::storage::{
        ensure_secure_storage_roots, get_known_folder_local_appdata, LockedPayloadSink,
        RunDirectory,
    };
    use crate::AuthenticatedFeed;
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use base64::Engine as _;
    use time::OffsetDateTime;

    #[cfg(windows)]
    fn cleanup_isolated_registry_key(root_key_path: &str) {
        use windows_sys::Win32::System::Registry::{RegDeleteKeyW, HKEY_CURRENT_USER};
        let versions_path = format!(r"{}\Versions", root_key_path);
        let versions_wide: Vec<u16> = versions_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let root_wide: Vec<u16> = root_key_path
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            RegDeleteKeyW(HKEY_CURRENT_USER, versions_wide.as_ptr());
            RegDeleteKeyW(HKEY_CURRENT_USER, root_wide.as_ptr());
        }
    }

    #[test]
    fn test_updater_signature_verification_fixtures() {
        let updater_pubkey_b64 = include_str!(
            "../../patchtray-installer-protocol-harness/fixtures/updater-accepted.pub"
        );
        let pubkey_text = String::from_utf8(
            BASE64_STANDARD
                .decode(updater_pubkey_b64.trim())
                .expect("valid updater pubkey Base64"),
        )
        .expect("UTF-8 updater pubkey text");
        let pubkey_line2 = pubkey_text.lines().nth(1).expect("line 2 pubkey");
        let pubkey_bytes = BASE64_STANDARD
            .decode(pubkey_line2)
            .expect("valid line 2 Base64");
        let mut raw_pubkey = [0u8; 32];
        raw_pubkey.copy_from_slice(&pubkey_bytes[10..42]);

        let accepted_updater_key =
            MinisignPublicKey::new("updater-active", "00D14AFBDDAADE11", raw_pubkey).unwrap();

        let wrong_updater_key =
            MinisignPublicKey::new("updater-recovery", "1111222233334444", [0x99u8; 32]).unwrap();

        let updater_keyring =
            UpdaterKeyring::new(accepted_updater_key.clone(), wrong_updater_key.clone()).unwrap();

        let payload_bytes =
            include_bytes!("../../patchtray-installer-protocol-harness/fixtures/payload.bin");
        let sig_envelope_b64 =
            include_str!("../../patchtray-installer-protocol-harness/fixtures/payload.bin.sig");
        let sig_envelope_bytes = BASE64_STANDARD
            .decode(sig_envelope_b64.trim())
            .expect("valid payload.bin.sig Base64");
        let sig_envelope_text =
            String::from_utf8(sig_envelope_bytes).expect("valid UTF-8 signature envelope");

        // 1. Positive verification with correct key
        let envelope = parse_minisign_envelope(sig_envelope_text.as_bytes())
            .expect("canonical fixture envelope must parse");
        assert_eq!(envelope.key_id(), "00D14AFBDDAADE11");

        let key = updater_keyring.get_by_id(envelope.key_id()).unwrap();
        verify_minisign_signature(payload_bytes, &envelope, key)
            .expect("signature must verify against accepted updater key");

        // 2. Wrong key rejection -> maps to PTI-205
        let wrong_keyring = UpdaterKeyring::new(
            MinisignPublicKey::new("other-active", "AAAAAAAAAAAA1111", [0x11u8; 32]).unwrap(),
            wrong_updater_key,
        )
        .unwrap();
        let key_lookup = wrong_keyring.get_by_id(envelope.key_id());
        assert!(key_lookup.is_none());

        // 3. One-byte payload mutation rejection -> maps to PTI-205
        let mut mutated_payload = payload_bytes.to_vec();
        mutated_payload[0] ^= 0xFF;
        let mut_err = verify_minisign_signature(&mutated_payload, &envelope, key);
        assert!(mut_err.is_err());

        // 4. One-byte signature mutation rejection -> maps to PTI-205
        let mut mutated_env_text = sig_envelope_text.clone();
        // Mutate trusted comment timestamp
        mutated_env_text = mutated_env_text.replace("timestamp:1786761865", "timestamp:1786761866");
        let env_mut = parse_minisign_envelope(mutated_env_text.as_bytes()).unwrap();
        assert!(verify_minisign_signature(payload_bytes, &env_mut, key).is_err());

        // 5. CRLF line endings rejection -> maps to PTI-205
        let crlf_env = sig_envelope_text.replace('\n', "\r\n");
        assert_eq!(
            parse_minisign_envelope(crlf_env.as_bytes()).unwrap_err(),
            FatalErrorCode::FeedSignatureEnvelopeInvalid
        );

        // 6. Truncated envelope rejection -> maps to PTI-205
        let truncated = &sig_envelope_text.as_bytes()[..50];
        assert_eq!(
            parse_minisign_envelope(truncated).unwrap_err(),
            FatalErrorCode::FeedSignatureEnvelopeInvalid
        );

        // 7. Non-canonical Base64 in line 2 / line 4
        let lines: Vec<&str> = sig_envelope_text.split('\n').collect();
        let bad_line2 = format!("{}==", lines[1]);
        let bad_b64_env2 = format!("{}\n{}\n{}\n{}\n", lines[0], bad_line2, lines[2], lines[3]);
        assert_eq!(
            parse_minisign_envelope(bad_b64_env2.as_bytes()).unwrap_err(),
            FatalErrorCode::FeedSignatureEnvelopeInvalid
        );

        let bad_line4 = format!("{}==", lines[3]);
        let bad_b64_env4 = format!("{}\n{}\n{}\n{}\n", lines[0], lines[1], lines[2], bad_line4);
        assert_eq!(
            parse_minisign_envelope(bad_b64_env4.as_bytes()).unwrap_err(),
            FatalErrorCode::FeedSignatureEnvelopeInvalid
        );
    }

    #[test]
    fn test_verified_candidate_and_payload_debug_redacted() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().expect("Known folder");
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

            let payload_bytes = b"test payload content for debug formatting";
            let expected_size = payload_bytes.len() as u64;
            let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

            let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
            sink.write_chunk(payload_bytes).unwrap();

            let sig_envelope_b64 =
                include_str!("../../patchtray-installer-protocol-harness/fixtures/payload.bin.sig");

            let feed = AuthenticatedFeed {
                feed_id: "a".repeat(64),
                accepted_key_id: "00D14AFBDDAADE11".to_string(),
                published_at: OffsetDateTime::now_utc(),
                expires_at: OffsetDateTime::now_utc() + time::Duration::days(1),
                minimum_launcher_version: semver::Version::new(0, 1, 0),
                payload_architecture: "x86_64".to_string(),
                payload_version: "1.0.0".to_string(),
                payload_url: "https://download.patchtray.io/test.exe".to_string(),
                payload_size: expected_size,
                payload_sha256: hex::encode(expected_sha256),
                payload_updater_signature: sig_envelope_b64.trim().to_string(),
                _sealed: (),
            };

            let policy = crate::policy::RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                crate::FeedKeyring::new(
                    MinisignPublicKey::new("f-act", "AAAAAAAAAAAAAAAA", [1u8; 32]).unwrap(),
                    MinisignPublicKey::new("f-rec", "BBBBBBBBBBBBBBBB", [2u8; 32]).unwrap(),
                )
                .unwrap(),
                crate::UpdaterKeyring::new(
                    MinisignPublicKey::new("u-act", "00D14AFBDDAADE11", [3u8; 32]).unwrap(),
                    MinisignPublicKey::new("u-rec", "DDDDDDDDDDDDDDDD", [4u8; 32]).unwrap(),
                )
                .unwrap(),
                92,
                86_400,
            )
            .unwrap();

            let approved = crate::payload::parse_and_approve_feed(feed, &policy, None).unwrap();
            let locked = sink.finalize(&approved).unwrap();

            let candidate = VerifiedCandidate {
                locked,
                updater_key_id: "00D14AFBDDAADE11".to_string(),
                durable_identity_eku: "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704"
                    .to_string(),
                normalized_subject: Some("CN=Ethan Bacurio".to_string()),
                _sealed: (),
            };

            let cand_dbg = format!("{candidate:?}");
            assert!(cand_dbg.contains("final_path: \"[redacted]\""));
            assert!(cand_dbg.contains("has_subject: true"));
            assert!(!cand_dbg.contains("Ethan Bacurio"));

            let mut payload = VerifiedPayload {
                locked: candidate.locked,
                updater_key_id: candidate.updater_key_id,
                durable_identity_eku: candidate.durable_identity_eku,
                normalized_subject: candidate.normalized_subject,
                _sealed: (),
            };

            let pay_dbg = format!("{payload:?}");
            assert!(pay_dbg.contains("final_path: \"[redacted]\""));
            assert!(pay_dbg.contains("has_subject: true"));
            assert!(!pay_dbg.contains("Ethan Bacurio"));

            assert_eq!(payload.updater_key_id(), "00D14AFBDDAADE11");
            assert_eq!(
                payload.durable_identity_eku(),
                "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704"
            );
            assert_eq!(payload.normalized_subject(), Some("CN=Ethan Bacurio"));
            assert_eq!(payload.version(), &semver::Version::new(1, 0, 0));

            // Complete handoff disarms deletion
            payload.complete_handoff_after_process_creation();

            let run_path = payload.run_dir().to_path_buf();
            let final_path = payload.final_path().to_path_buf();
            drop(payload);

            // Because handoff completed, file is retained until manual test cleanup
            assert!(final_path.exists());
            let _ = std::fs::remove_file(&final_path);
            let _ = std::fs::remove_dir_all(&run_path);
        }
    }

    #[test]
    fn test_finalization_rejects_rollback_downgrade() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().expect("Known folder");
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

            let payload_bytes = b"test payload for rollback downgrade rejection";
            let expected_size = payload_bytes.len() as u64;
            let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

            let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
            sink.write_chunk(payload_bytes).unwrap();

            let sig_envelope_b64 =
                include_str!("../../patchtray-installer-protocol-harness/fixtures/payload.bin.sig");

            let feed = AuthenticatedFeed {
                feed_id: "b".repeat(64),
                accepted_key_id: "00D14AFBDDAADE11".to_string(),
                published_at: OffsetDateTime::now_utc(),
                expires_at: OffsetDateTime::now_utc() + time::Duration::days(1),
                minimum_launcher_version: semver::Version::new(0, 1, 0),
                payload_architecture: "x86_64".to_string(),
                payload_version: "1.0.0".to_string(),
                payload_url: "https://download.patchtray.io/test.exe".to_string(),
                payload_size: expected_size,
                payload_sha256: hex::encode(expected_sha256),
                payload_updater_signature: sig_envelope_b64.trim().to_string(),
                _sealed: (),
            };

            let policy = crate::policy::RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                crate::FeedKeyring::new(
                    MinisignPublicKey::new("f-act", "AAAAAAAAAAAAAAAA", [1u8; 32]).unwrap(),
                    MinisignPublicKey::new("f-rec", "BBBBBBBBBBBBBBBB", [2u8; 32]).unwrap(),
                )
                .unwrap(),
                crate::UpdaterKeyring::new(
                    MinisignPublicKey::new("u-act", "00D14AFBDDAADE11", [3u8; 32]).unwrap(),
                    MinisignPublicKey::new("u-rec", "DDDDDDDDDDDDDDDD", [4u8; 32]).unwrap(),
                )
                .unwrap(),
                92,
                86_400,
            )
            .unwrap();

            let approved = crate::payload::parse_and_approve_feed(feed, &policy, None).unwrap();
            let locked = sink.finalize(&approved).unwrap();

            // Set up isolated rollback store with existing higher version (2.0.0)
            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                crate::storage::generate_secure_random_hex().unwrap()
            );
            let isolated_store = RollbackStore::new_isolated(&test_subkey);
            isolated_store
                .append_version(&semver::Version::new(2, 0, 0))
                .expect("isolated append");

            let candidate = VerifiedCandidate {
                locked,
                updater_key_id: "00D14AFBDDAADE11".to_string(),
                durable_identity_eku: "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704"
                    .to_string(),
                normalized_subject: None,
                _sealed: (),
            };

            // Finalize must reject candidate (1.0.0 < 2.0.0) with PTI-206
            let err = finalize_verified_payload(candidate, &isolated_store).unwrap_err();
            assert_eq!(err, FatalErrorCode::PayloadAppVersionUnsupported);

            // Clean up isolated test registry key
            cleanup_isolated_registry_key(&test_subkey);
            let run_path = run_dir.path().to_path_buf();
            drop(run_dir);
            let _ = std::fs::remove_dir_all(run_path);
        }
    }

    #[test]
    fn test_finalization_successful_commit_and_warnings_ordering() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().expect("Known folder");
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

            let payload_bytes = b"test payload for successful finalization commit";
            let expected_size = payload_bytes.len() as u64;
            let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

            let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
            sink.write_chunk(payload_bytes).unwrap();

            let sig_envelope_b64 =
                include_str!("../../patchtray-installer-protocol-harness/fixtures/payload.bin.sig");

            let feed = AuthenticatedFeed {
                feed_id: "c".repeat(64),
                accepted_key_id: "00D14AFBDDAADE11".to_string(),
                published_at: OffsetDateTime::now_utc(),
                expires_at: OffsetDateTime::now_utc() + time::Duration::days(1),
                minimum_launcher_version: semver::Version::new(0, 1, 0),
                payload_architecture: "x86_64".to_string(),
                payload_version: "1.2.3".to_string(),
                payload_url: "https://download.patchtray.io/test.exe".to_string(),
                payload_size: expected_size,
                payload_sha256: hex::encode(expected_sha256),
                payload_updater_signature: sig_envelope_b64.trim().to_string(),
                _sealed: (),
            };

            let policy = crate::policy::RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                crate::FeedKeyring::new(
                    MinisignPublicKey::new("f-act", "AAAAAAAAAAAAAAAA", [1u8; 32]).unwrap(),
                    MinisignPublicKey::new("f-rec", "BBBBBBBBBBBBBBBB", [2u8; 32]).unwrap(),
                )
                .unwrap(),
                crate::UpdaterKeyring::new(
                    MinisignPublicKey::new("u-act", "00D14AFBDDAADE11", [3u8; 32]).unwrap(),
                    MinisignPublicKey::new("u-rec", "DDDDDDDDDDDDDDDD", [4u8; 32]).unwrap(),
                )
                .unwrap(),
                92,
                86_400,
            )
            .unwrap();

            let approved = crate::payload::parse_and_approve_feed(feed, &policy, None).unwrap();
            let locked = sink.finalize(&approved).unwrap();

            let test_subkey = format!(
                r"Software\PatchTrayTest_{}\v1",
                crate::storage::generate_secure_random_hex().unwrap()
            );
            let isolated_store = RollbackStore::new_isolated(&test_subkey);

            let candidate = VerifiedCandidate {
                locked,
                updater_key_id: "00D14AFBDDAADE11".to_string(),
                durable_identity_eku: "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704"
                    .to_string(),
                normalized_subject: Some("CN=Ethan Bacurio".to_string()),
                _sealed: (),
            };

            let outcome =
                finalize_verified_payload(candidate, &isolated_store).expect("finalize succeeds");
            assert!(outcome.warnings().is_empty());

            let (mut verified_payload, warnings) = outcome.into_parts();
            assert!(warnings.is_empty());
            assert_eq!(verified_payload.version(), &semver::Version::new(1, 2, 3));
            assert_eq!(verified_payload.updater_key_id(), "00D14AFBDDAADE11");

            // Verify version was committed to isolated rollback store
            let max_ver = isolated_store.read_max_version().unwrap();
            assert_eq!(max_ver, Some(semver::Version::new(1, 2, 3)));

            // Complete handoff and clean up
            verified_payload.complete_handoff_after_process_creation();
            let run_path = verified_payload.run_dir().to_path_buf();
            let final_path = verified_payload.final_path().to_path_buf();
            drop(verified_payload);

            let _ = std::fs::remove_file(&final_path);
            let _ = std::fs::remove_dir_all(&run_path);
            cleanup_isolated_registry_key(&test_subkey);
        }
    }

    #[test]
    fn test_verify_locked_payload_rejects_updater_signature_invalid() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().expect("Known folder");
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

            let payload_bytes = b"non-pe test payload for updater rejection verification";
            let expected_size = payload_bytes.len() as u64;
            let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

            let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
            sink.write_chunk(payload_bytes).unwrap();

            let sig_envelope_b64 =
                include_str!("../../patchtray-installer-protocol-harness/fixtures/payload.bin.sig");

            let feed = AuthenticatedFeed {
                feed_id: "d".repeat(64),
                accepted_key_id: "00D14AFBDDAADE11".to_string(),
                published_at: OffsetDateTime::now_utc(),
                expires_at: OffsetDateTime::now_utc() + time::Duration::days(1),
                minimum_launcher_version: semver::Version::new(0, 1, 0),
                payload_architecture: "x86_64".to_string(),
                payload_version: "1.0.0".to_string(),
                payload_url: "https://download.patchtray.io/test.exe".to_string(),
                payload_size: expected_size,
                payload_sha256: hex::encode(expected_sha256),
                payload_updater_signature: sig_envelope_b64.trim().to_string(),
                _sealed: (),
            };

            let policy = crate::policy::RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                crate::FeedKeyring::new(
                    MinisignPublicKey::new("f-act", "AAAAAAAAAAAAAAAA", [1u8; 32]).unwrap(),
                    MinisignPublicKey::new("f-rec", "BBBBBBBBBBBBBBBB", [2u8; 32]).unwrap(),
                )
                .unwrap(),
                crate::UpdaterKeyring::new(
                    MinisignPublicKey::new("u-act", "00D14AFBDDAADE11", [3u8; 32]).unwrap(),
                    MinisignPublicKey::new("u-rec", "DDDDDDDDDDDDDDDD", [4u8; 32]).unwrap(),
                )
                .unwrap(),
                92,
                86_400,
            )
            .unwrap();

            let approved = crate::payload::parse_and_approve_feed(feed, &policy, None).unwrap();
            let locked = sink.finalize(&approved).unwrap();

            // Wrong updater keyring containing unrelated keys
            let wrong_updater_keyring = UpdaterKeyring::new(
                MinisignPublicKey::new("wrong-act", "1234567890ABCDEF", [0x55u8; 32]).unwrap(),
                MinisignPublicKey::new("wrong-rec", "FEDCBA0987654321", [0x66u8; 32]).unwrap(),
            )
            .unwrap();

            let final_path = locked.final_path().to_path_buf();
            let run_path = locked.run_dir().to_path_buf();

            // Verification must fail with PTI-205 (PayloadUpdaterSignatureInvalid)
            let err = verify_locked_payload(
                locked,
                &wrong_updater_keyring,
                "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704",
            )
            .unwrap_err();

            assert_eq!(err, FatalErrorCode::PayloadUpdaterSignatureInvalid);

            // LockedPayload dropped on error -> automatic deletion of payload file
            assert!(!final_path.exists());
            let _ = std::fs::remove_dir_all(&run_path);
        }
    }

    #[test]
    fn test_payload_verification_error_formatting_and_redaction() {
        let err_with_os = PayloadVerificationError::new(
            FatalErrorCode::AuthenticodeVerificationFailed,
            Some(0x800B0100),
        );
        assert_eq!(
            err_with_os.code(),
            FatalErrorCode::AuthenticodeVerificationFailed
        );
        assert_eq!(err_with_os.os_error_code(), Some(0x800B0100));

        let dbg = format!("{err_with_os:?}");
        assert!(dbg.contains("AuthenticodeVerificationFailed"));
        assert!(dbg.contains("PayloadVerificationError"));
        // Ensure no cert/path secrets
        assert!(!dbg.contains("Ethan Bacurio"));
        assert!(!dbg.contains("AppData"));

        let disp = format!("{err_with_os}");
        assert!(disp.contains("OS error code 0x800B0100"));

        let err_no_os =
            PayloadVerificationError::from_code(FatalErrorCode::PayloadUpdaterSignatureInvalid);
        assert_eq!(
            err_no_os.code(),
            FatalErrorCode::PayloadUpdaterSignatureInvalid
        );
        assert_eq!(err_no_os.os_error_code(), None);

        let disp_no_os = format!("{err_no_os}");
        assert!(!disp_no_os.contains("OS error code"));
    }

    #[test]
    fn test_verify_locked_payload_detailed_and_compatibility_wrapper() {
        #[cfg(windows)]
        {
            let appdata = get_known_folder_local_appdata().expect("Known folder");
            let (temp_root, _logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let run_dir = RunDirectory::create_in_temp_root(&temp_root).unwrap();

            let payload_bytes = b"non-pe test payload for detailed verification test";
            let expected_size = payload_bytes.len() as u64;
            let expected_sha256: [u8; 32] = Sha256::digest(payload_bytes).into();

            let mut sink = LockedPayloadSink::create(&run_dir, expected_size).unwrap();
            sink.write_chunk(payload_bytes).unwrap();

            let sig_envelope_b64 =
                include_str!("../../patchtray-installer-protocol-harness/fixtures/payload.bin.sig");

            let feed = AuthenticatedFeed {
                feed_id: "e".repeat(64),
                accepted_key_id: "00D14AFBDDAADE11".to_string(),
                published_at: OffsetDateTime::now_utc(),
                expires_at: OffsetDateTime::now_utc() + time::Duration::days(1),
                minimum_launcher_version: semver::Version::new(0, 1, 0),
                payload_architecture: "x86_64".to_string(),
                payload_version: "1.0.0".to_string(),
                payload_url: "https://download.patchtray.io/test.exe".to_string(),
                payload_size: expected_size,
                payload_sha256: hex::encode(expected_sha256),
                payload_updater_signature: sig_envelope_b64.trim().to_string(),
                _sealed: (),
            };

            let policy = crate::policy::RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                crate::FeedKeyring::new(
                    MinisignPublicKey::new("f-act", "AAAAAAAAAAAAAAAA", [1u8; 32]).unwrap(),
                    MinisignPublicKey::new("f-rec", "BBBBBBBBBBBBBBBB", [2u8; 32]).unwrap(),
                )
                .unwrap(),
                crate::UpdaterKeyring::new(
                    MinisignPublicKey::new("u-act", "00D14AFBDDAADE11", [3u8; 32]).unwrap(),
                    MinisignPublicKey::new("u-rec", "DDDDDDDDDDDDDDDD", [4u8; 32]).unwrap(),
                )
                .unwrap(),
                92,
                86_400,
            )
            .unwrap();

            let approved = crate::payload::parse_and_approve_feed(feed, &policy, None).unwrap();
            let locked = sink.finalize(&approved).unwrap();

            let wrong_updater_keyring = UpdaterKeyring::new(
                MinisignPublicKey::new("wrong-act", "1234567890ABCDEF", [0x55u8; 32]).unwrap(),
                MinisignPublicKey::new("wrong-rec", "FEDCBA0987654321", [0x66u8; 32]).unwrap(),
            )
            .unwrap();

            let final_path = locked.final_path().to_path_buf();
            let run_path = locked.run_dir().to_path_buf();

            // verify_locked_payload_detailed returns detailed PayloadVerificationError
            let detailed_err = verify_locked_payload_detailed(
                locked,
                &wrong_updater_keyring,
                "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704",
            )
            .unwrap_err();

            assert_eq!(
                detailed_err.code(),
                FatalErrorCode::PayloadUpdaterSignatureInvalid
            );
            assert_eq!(detailed_err.os_error_code(), None);

            // LockedPayload dropped on error -> automatic deletion of payload file
            assert!(!final_path.exists());
            let _ = std::fs::remove_dir_all(&run_path);
        }
    }
}
