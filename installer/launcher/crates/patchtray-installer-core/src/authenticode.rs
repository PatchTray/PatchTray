//! Authenticode digital signature trust and publisher identity verification.
//!
//! Enforces Windows Authenticode trust validation using `WINTRUST_ACTION_GENERIC_VERIFY_V2`
//! and extracts the durable publisher identity EKU from the accepted WinTrust provider state.

use std::fmt;
use std::path::Path;

use crate::FatalErrorCode;

#[cfg(windows)]
pub use windows_sys::Win32::Foundation::HANDLE;

#[cfg(not(windows))]
/// Opaque placeholder handle for non-Windows platforms.
pub type HANDLE = *mut std::ffi::c_void;

#[cfg(windows)]
#[link(name = "wintrust")]
#[link(name = "crypt32")]
extern "system" {
    #[allow(dead_code)]
    fn WTHelperProvDataFromStateData(
        h_state_data: windows_sys::Win32::Foundation::HANDLE,
    ) -> *mut windows_sys::Win32::Security::WinTrust::CRYPT_PROVIDER_DATA;

    #[allow(dead_code)]
    fn WTHelperGetProvSignerFromChain(
        p_prov_data: *mut windows_sys::Win32::Security::WinTrust::CRYPT_PROVIDER_DATA,
        idx_signer: u32,
        f_counter_signer: windows_sys::Win32::Foundation::BOOL,
        idx_counter_signer: u32,
    ) -> *mut windows_sys::Win32::Security::WinTrust::CRYPT_PROVIDER_SGNR;
}

/// Verified publisher identity metadata extracted from accepted Authenticode state.
///
/// This type is intentionally non-Clone and immutable. Its `Debug` implementation
/// redacts internal fields and does not leak subject or cryptographic metadata into logs.
#[derive(PartialEq, Eq)]
#[allow(dead_code)]
pub struct VerifiedPublisherIdentity {
    durable_identity_eku: String,
    normalized_subject: Option<String>,
}

/// Internal error carrying authoritative fatal code and optional raw native OS/WinTrust status.
///
/// Redacted `Debug` and `Display` implementations do not leak certificate, path, or signature data.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) struct AuthenticodeError {
    code: FatalErrorCode,
    native_status: Option<u32>,
}

impl AuthenticodeError {
    /// Creates an Authenticode error with fatal code and optional native status.
    pub(crate) const fn new(code: FatalErrorCode, native_status: Option<u32>) -> Self {
        Self {
            code,
            native_status,
        }
    }

    /// Creates an Authenticode error with fatal code and no native status.
    pub(crate) const fn from_code(code: FatalErrorCode) -> Self {
        Self {
            code,
            native_status: None,
        }
    }

    /// Returns the authoritative fatal error code.
    pub(crate) const fn code(&self) -> FatalErrorCode {
        self.code
    }

    /// Returns the optional raw native OS/WinTrust status.
    pub(crate) const fn native_status(&self) -> Option<u32> {
        self.native_status
    }
}

impl fmt::Debug for AuthenticodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthenticodeError")
            .field("code", &self.code)
            .field("native_status", &self.native_status)
            .finish()
    }
}

impl fmt::Display for AuthenticodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.native_status {
            Some(status) => write!(
                f,
                "[{}] {}: native status 0x{:08X}",
                self.code.id(),
                self.code.name(),
                status
            ),
            None => write!(f, "[{}] {}", self.code.id(), self.code.name()),
        }
    }
}

impl std::error::Error for AuthenticodeError {}

#[allow(dead_code)]
impl VerifiedPublisherIdentity {
    /// Creates a verified publisher identity record.
    pub(crate) fn new(
        durable_identity_eku: impl Into<String>,
        normalized_subject: Option<String>,
    ) -> Self {
        Self {
            durable_identity_eku: durable_identity_eku.into(),
            normalized_subject,
        }
    }

    /// Returns the matched durable identity EKU OID string.
    pub fn durable_identity_eku(&self) -> &str {
        &self.durable_identity_eku
    }

    /// Returns the normalized subject distinguished name if available (diagnostic only).
    pub fn normalized_subject(&self) -> Option<&str> {
        self.normalized_subject.as_deref()
    }
}

impl fmt::Debug for VerifiedPublisherIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedPublisherIdentity")
            .field("durable_identity_matched", &true)
            .field("has_subject", &self.normalized_subject.is_some())
            .finish()
    }
}

/// Verifies Windows Authenticode digital signature trust on a retained open file handle
/// and ensures the end-entity certificate carries the expected durable publisher identity EKU.
///
/// Returns `Ok(VerifiedPublisherIdentity)` on accepted trust and matching publisher identity.
/// Returns `Err(AuthenticodeError)` with `FatalErrorCode::AuthenticodeVerificationFailed` and captured raw
/// WinTrust return code if Authenticode trust verification fails.
/// Returns `Err(AuthenticodeError)` with `FatalErrorCode::PublisherIdentityMismatch` and no native status
/// if provider-state or publisher identity EKU matching fails.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn verify_authenticode_and_publisher(
    file_handle: HANDLE,
    display_path: &Path,
    expected_durable_identity_eku: &str,
) -> Result<VerifiedPublisherIdentity, AuthenticodeError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Security::Cryptography::CERT_CONTEXT;
    use windows_sys::Win32::Security::WinTrust::{
        WTHelperGetProvCertFromChain, WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2,
        WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_DISABLE_MD2_MD4,
        WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    };

    if file_handle.is_null() || file_handle == INVALID_HANDLE_VALUE {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::AuthenticodeVerificationFailed,
        ));
    }

    if expected_durable_identity_eku.is_empty() {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::PublisherIdentityMismatch,
        ));
    }

    let mut wide_display_path: Vec<u16> = display_path.as_os_str().encode_wide().collect();
    wide_display_path.push(0);

    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide_display_path.as_ptr(),
        hFile: file_handle,
        pgKnownSubject: std::ptr::null_mut(),
    };

    let mut action_guid = WINTRUST_ACTION_GENERIC_VERIFY_V2;

    struct WinTrustStateGuard<'a> {
        trust_data: WINTRUST_DATA,
        action_guid: &'a mut windows_sys::core::GUID,
    }

    impl<'a> Drop for WinTrustStateGuard<'a> {
        fn drop(&mut self) {
            if !self.trust_data.hWVTStateData.is_null() {
                self.trust_data.dwStateAction = WTD_STATEACTION_CLOSE;
                // Safety: WinVerifyTrust with WTD_STATEACTION_CLOSE releases provider state data
                // allocated during WTD_STATEACTION_VERIFY.
                unsafe {
                    WinVerifyTrust(
                        std::ptr::null_mut(),
                        self.action_guid,
                        &mut self.trust_data as *mut WINTRUST_DATA as *mut core::ffi::c_void,
                    );
                }
                self.trust_data.hWVTStateData = std::ptr::null_mut();
            }
        }
    }

    let mut guard = WinTrustStateGuard {
        trust_data: WINTRUST_DATA {
            cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
            pPolicyCallbackData: std::ptr::null_mut(),
            pSIPClientData: std::ptr::null_mut(),
            dwUIChoice: WTD_UI_NONE,
            fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
            dwUnionChoice: WTD_CHOICE_FILE,
            Anonymous: WINTRUST_DATA_0 {
                pFile: &mut file_info as *mut WINTRUST_FILE_INFO,
            },
            dwStateAction: WTD_STATEACTION_VERIFY,
            hWVTStateData: std::ptr::null_mut(),
            pwszURLReference: std::ptr::null_mut(),
            dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT | WTD_DISABLE_MD2_MD4,
            dwUIContext: 0,
            pSignatureSettings: std::ptr::null_mut(),
        },
        action_guid: &mut action_guid,
    };

    // Safety: WinVerifyTrust verifies the retained file handle against WINTRUST_ACTION_GENERIC_VERIFY_V2.
    // Provider state data is cleaned up by the WinTrustStateGuard drop handler.
    let status = unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            guard.action_guid,
            &mut guard.trust_data as *mut WINTRUST_DATA as *mut core::ffi::c_void,
        )
    };

    if status != 0 {
        return Err(AuthenticodeError::new(
            FatalErrorCode::AuthenticodeVerificationFailed,
            Some(status as u32),
        ));
    }

    if guard.trust_data.hWVTStateData.is_null() {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::PublisherIdentityMismatch,
        ));
    }

    // Safety: guard.trust_data.hWVTStateData is a valid non-null state handle populated by successful WinVerifyTrust.
    let prov_data = unsafe { WTHelperProvDataFromStateData(guard.trust_data.hWVTStateData) };
    if prov_data.is_null() {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::PublisherIdentityMismatch,
        ));
    }

    // Safety: prov_data is a valid CRYPT_PROVIDER_DATA pointer. idxSigner 0 is the primary signer.
    let prov_signer = unsafe { WTHelperGetProvSignerFromChain(prov_data, 0, 0, 0) };
    if prov_signer.is_null() {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::PublisherIdentityMismatch,
        ));
    }

    // Safety: prov_signer is a valid CRYPT_PROVIDER_SGNR pointer. idxCert 0 is the end-entity certificate.
    let prov_cert = unsafe { WTHelperGetProvCertFromChain(prov_signer, 0) };
    if prov_cert.is_null() {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::PublisherIdentityMismatch,
        ));
    }

    // Safety: prov_cert is a valid CRYPT_PROVIDER_CERT pointer owned by the WinTrust provider state.
    // We must NOT free this cert context independently; it is released when guard drops with WTD_STATEACTION_CLOSE.
    let cert_context: *const CERT_CONTEXT = unsafe { (*prov_cert).pCert };
    if cert_context.is_null() {
        return Err(AuthenticodeError::from_code(
            FatalErrorCode::PublisherIdentityMismatch,
        ));
    }

    // Safety: cert_context is verified non-null and valid for the duration of this call before guard drops.
    unsafe {
        verify_cert_durable_identity(cert_context, expected_durable_identity_eku)
            .map_err(AuthenticodeError::from_code)
    }
}

/// Non-Windows fallback fails closed.
#[cfg(not(windows))]
#[allow(dead_code)]
pub(crate) fn verify_authenticode_and_publisher(
    _file_handle: HANDLE,
    _display_path: &Path,
    _expected_durable_identity_eku: &str,
) -> Result<VerifiedPublisherIdentity, AuthenticodeError> {
    Err(AuthenticodeError::from_code(
        FatalErrorCode::AuthenticodeVerificationFailed,
    ))
}

const MAX_EKU_BUFFER_BYTES: u32 = 64 * 1024; // 64 KiB defensive ceiling

/// Verifies that a certificate context carries the exact expected durable identity EKU
/// and returns the extracted verified publisher identity.
///
/// # Safety
/// `cert_context` must be a valid, non-null pointer to a Windows `CERT_CONTEXT`.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) unsafe fn verify_cert_durable_identity(
    cert_context: *const windows_sys::Win32::Security::Cryptography::CERT_CONTEXT,
    expected_durable_identity_eku: &str,
) -> Result<VerifiedPublisherIdentity, FatalErrorCode> {
    if expected_durable_identity_eku.is_empty() {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    let ekus = unsafe { extract_enhanced_key_usages(cert_context)? };

    if !ekus.iter().any(|eku| eku == expected_durable_identity_eku) {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    let normalized_subject = unsafe { extract_subject_string(cert_context) };

    Ok(VerifiedPublisherIdentity::new(
        expected_durable_identity_eku,
        normalized_subject,
    ))
}

/// Extracts Enhanced Key Usage OID strings from certificate extension data only.
///
/// Uses `CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG` so mutable certificate-store properties
/// cannot satisfy or alter durable identity verification.
///
/// # Safety
/// `cert_context` must be a valid, non-null pointer to a Windows `CERT_CONTEXT`.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) unsafe fn extract_enhanced_key_usages(
    cert_context: *const windows_sys::Win32::Security::Cryptography::CERT_CONTEXT,
) -> Result<Vec<String>, FatalErrorCode> {
    use windows_sys::Win32::Security::Cryptography::{
        CertGetEnhancedKeyUsage, CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG, CTL_USAGE,
    };

    if cert_context.is_null() {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    let mut usage_bytes_len: u32 = 0;

    // Safety: Querying required buffer size by passing null buffer pointer with CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG.
    let success = unsafe {
        CertGetEnhancedKeyUsage(
            cert_context,
            CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG,
            std::ptr::null_mut(),
            &mut usage_bytes_len,
        )
    };

    let min_struct_size = std::mem::size_of::<CTL_USAGE>() as u32;
    if success == 0 || usage_bytes_len < min_struct_size || usage_bytes_len > MAX_EKU_BUFFER_BYTES {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    let mut usage_buffer = vec![0u8; usage_bytes_len as usize];
    let usage_ptr = usage_buffer.as_mut_ptr() as *mut CTL_USAGE;

    // Safety: usage_buffer is allocated to usage_bytes_len bytes.
    let success = unsafe {
        CertGetEnhancedKeyUsage(
            cert_context,
            CERT_FIND_EXT_ONLY_ENHKEY_USAGE_FLAG,
            usage_ptr,
            &mut usage_bytes_len,
        )
    };

    if success == 0
        || usage_bytes_len < min_struct_size
        || usage_bytes_len as usize > usage_buffer.len()
    {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    // Safety: usage_ptr points to the populated CTL_USAGE (CERT_ENHKEY_USAGE) structure within usage_buffer.
    let usage = unsafe { &*usage_ptr };
    let count = usage.cUsageIdentifier as usize;
    if count == 0 || usage.rgpszUsageIdentifier.is_null() {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    let buffer_start = usage_buffer.as_ptr() as usize;
    let buffer_end = buffer_start + (usage_bytes_len as usize);

    // Validate the pointer array rgpszUsageIdentifier is fully contained within the buffer
    let ptr_array_start = usage.rgpszUsageIdentifier as usize;
    let ptr_array_bytes = count
        .checked_mul(std::mem::size_of::<*mut u8>())
        .ok_or(FatalErrorCode::PublisherIdentityMismatch)?;
    let ptr_array_end = ptr_array_start
        .checked_add(ptr_array_bytes)
        .ok_or(FatalErrorCode::PublisherIdentityMismatch)?;

    if ptr_array_start < buffer_start || ptr_array_end > buffer_end {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    let mut oids = Vec::with_capacity(count);
    for i in 0..count {
        // Safety: rgpszUsageIdentifier pointer array is validated within buffer bounds.
        let oid_ptr = unsafe { *usage.rgpszUsageIdentifier.add(i) };
        if oid_ptr.is_null() {
            return Err(FatalErrorCode::PublisherIdentityMismatch);
        }

        let oid_start = oid_ptr as usize;
        if oid_start < buffer_start || oid_start >= buffer_end {
            return Err(FatalErrorCode::PublisherIdentityMismatch);
        }

        let slice_from_oid = &usage_buffer[(oid_start - buffer_start)..(usage_bytes_len as usize)];
        let nul_pos = slice_from_oid
            .iter()
            .position(|&b| b == 0)
            .ok_or(FatalErrorCode::PublisherIdentityMismatch)?;

        if nul_pos == 0 {
            return Err(FatalErrorCode::PublisherIdentityMismatch);
        }

        let oid_str = std::str::from_utf8(&slice_from_oid[..nul_pos])
            .map_err(|_| FatalErrorCode::PublisherIdentityMismatch)?;

        oids.push(oid_str.to_string());
    }

    if oids.is_empty() {
        return Err(FatalErrorCode::PublisherIdentityMismatch);
    }

    Ok(oids)
}

/// Extracts the normalized subject distinguished name or simple display name as diagnostic string.
///
/// # Safety
/// `cert_context` must be a valid, non-null pointer to a Windows `CERT_CONTEXT`.
#[cfg(windows)]
#[allow(dead_code)]
pub(crate) unsafe fn extract_subject_string(
    cert_context: *const windows_sys::Win32::Security::Cryptography::CERT_CONTEXT,
) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{
        CertGetNameStringW, CertNameToStrW, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_X500_NAME_STR,
        PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
    };

    if cert_context.is_null() {
        return None;
    }

    // Safety: cert_context is verified non-null.
    let cert_info = unsafe { (*cert_context).pCertInfo };
    if cert_info.is_null() {
        return None;
    }

    // Safety: cert_info is verified non-null.
    let subject_blob = unsafe { &(*cert_info).Subject };
    if subject_blob.cbData == 0 || subject_blob.pbData.is_null() {
        return None;
    }

    // Try CertNameToStrW first for standard X.500 DN
    // Safety: Querying required character count.
    let char_count = unsafe {
        CertNameToStrW(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            subject_blob,
            CERT_X500_NAME_STR,
            std::ptr::null_mut(),
            0,
        )
    };

    if char_count > 1 {
        let mut wide_buf = vec![0u16; char_count as usize];
        // Safety: wide_buf has capacity for char_count UTF-16 code units.
        let written = unsafe {
            CertNameToStrW(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                subject_blob,
                CERT_X500_NAME_STR,
                wide_buf.as_mut_ptr(),
                char_count,
            )
        };

        if written > 1 {
            let end = if wide_buf.last() == Some(&0) {
                wide_buf.len() - 1
            } else {
                wide_buf.len()
            };
            if let Ok(s) = String::from_utf16(&wide_buf[..end]) {
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }

    // Fallback to CertGetNameStringW simple display type
    // Safety: Querying required character count.
    let char_count = unsafe {
        CertGetNameStringW(
            cert_context,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };

    if char_count <= 1 {
        return None;
    }

    let mut wide_buf = vec![0u16; char_count as usize];
    // Safety: wide_buf has capacity for char_count UTF-16 code units.
    let written = unsafe {
        CertGetNameStringW(
            cert_context,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            std::ptr::null_mut(),
            wide_buf.as_mut_ptr(),
            char_count,
        )
    };

    if written <= 1 {
        return None;
    }

    let end = if wide_buf.last() == Some(&0) {
        wide_buf.len() - 1
    } else {
        wide_buf.len()
    };
    String::from_utf16(&wide_buf[..end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_verified_publisher_identity_debug_redacted() {
        let identity = VerifiedPublisherIdentity::new(
            "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704",
            Some("CN=Example Publisher, O=Example Publisher, L=Example Town, S=Example State, C=US".to_string()),
        );

        let debug_str = format!("{identity:?}");
        assert!(!debug_str.contains("Example Publisher"));
        assert!(!debug_str.contains("Example Town"));
        assert!(debug_str.contains("durable_identity_matched: true"));
        assert!(debug_str.contains("has_subject: true"));

        assert_eq!(
            identity.durable_identity_eku(),
            "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704"
        );
        assert_eq!(
            identity.normalized_subject(),
            Some("CN=Example Publisher, O=Example Publisher, L=Example Town, S=Example State, C=US")
        );
    }

    #[cfg(windows)]
    struct TestCertGuard {
        context: *const windows_sys::Win32::Security::Cryptography::CERT_CONTEXT,
    }

    #[cfg(windows)]
    impl Drop for TestCertGuard {
        fn drop(&mut self) {
            if !self.context.is_null() {
                // Safety: Test cert contexts created via CertCreateCertificateContext must be freed.
                unsafe {
                    windows_sys::Win32::Security::Cryptography::CertFreeCertificateContext(
                        self.context,
                    );
                }
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn test_daily_cer_fixtures_durable_identity_and_rotation() {
        use windows_sys::Win32::Security::Cryptography::{
            CertCreateCertificateContext, PKCS_7_ASN_ENCODING, X509_ASN_ENCODING,
        };

        let cer_v54 = include_bytes!("../../../../trust-fixtures/artifact-signing-v0.5.4.cer");
        let cer_v55 = include_bytes!("../../../../trust-fixtures/artifact-signing-v0.5.5.cer");

        let expected_durable_oid = "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704";
        let ms_artifact_signing_oid = "1.3.6.1.4.1.311.97.1.0";
        let code_signing_oid = "1.3.6.1.5.5.7.3.3";

        // Test Certificate 1: v0.5.4
        let ctx1 = unsafe {
            CertCreateCertificateContext(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                cer_v54.as_ptr(),
                cer_v54.len() as u32,
            )
        };
        assert!(
            !ctx1.is_null(),
            "v0.5.4 certificate context creation must succeed"
        );
        let _guard1 = TestCertGuard { context: ctx1 };

        // Prove exact durable OID succeeds via internal exact-match helper
        let identity1 = unsafe { verify_cert_durable_identity(ctx1, expected_durable_oid) }
            .expect("v0.5.4 certificate durable identity EKU must match");
        assert_eq!(identity1.durable_identity_eku(), expected_durable_oid);
        assert!(identity1.normalized_subject().is_some());
        assert!(identity1
            .normalized_subject()
            .unwrap()
            .contains("Ethan Bacurio"));

        let ekus1 = unsafe { extract_enhanced_key_usages(ctx1) }
            .expect("v0.5.4 certificate EKUs must extract");
        assert!(ekus1.contains(&expected_durable_oid.to_string()));
        assert!(ekus1.contains(&ms_artifact_signing_oid.to_string()));
        assert!(ekus1.contains(&code_signing_oid.to_string()));

        let subject1 = unsafe { extract_subject_string(ctx1) };
        assert!(subject1.is_some());
        assert!(subject1.unwrap().contains("Ethan Bacurio"));

        // Test Certificate 2: v0.5.5 (rotated daily cert)
        let ctx2 = unsafe {
            CertCreateCertificateContext(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                cer_v55.as_ptr(),
                cer_v55.len() as u32,
            )
        };
        assert!(
            !ctx2.is_null(),
            "v0.5.5 certificate context creation must succeed"
        );
        let _guard2 = TestCertGuard { context: ctx2 };

        // Prove exact durable OID succeeds across rotated daily cert via internal exact-match helper
        let identity2 = unsafe { verify_cert_durable_identity(ctx2, expected_durable_oid) }
            .expect("v0.5.5 certificate durable identity EKU must match across daily rotation");
        assert_eq!(identity2.durable_identity_eku(), expected_durable_oid);
        assert!(identity2.normalized_subject().is_some());
        assert!(identity2
            .normalized_subject()
            .unwrap()
            .contains("Ethan Bacurio"));

        let ekus2 = unsafe { extract_enhanced_key_usages(ctx2) }
            .expect("v0.5.5 certificate EKUs must extract");
        assert!(
            ekus2.contains(&expected_durable_oid.to_string()),
            "Durable identity EKU must match across daily rotated certificate"
        );
        assert!(ekus2.contains(&ms_artifact_signing_oid.to_string()));
        assert!(ekus2.contains(&code_signing_oid.to_string()));

        let subject2 = unsafe { extract_subject_string(ctx2) };
        assert!(subject2.is_some());
        assert!(subject2.unwrap().contains("Ethan Bacurio"));

        // Negative test: Mismatched durable OID fails through internal exact-match helper
        let wrong_oid = "1.3.6.1.4.1.311.97.9999999.999999999";
        assert_eq!(
            unsafe { verify_cert_durable_identity(ctx1, wrong_oid) },
            Err(FatalErrorCode::PublisherIdentityMismatch)
        );
        assert_eq!(
            unsafe { verify_cert_durable_identity(ctx2, wrong_oid) },
            Err(FatalErrorCode::PublisherIdentityMismatch)
        );
        assert_eq!(
            unsafe { verify_cert_durable_identity(ctx1, "") },
            Err(FatalErrorCode::PublisherIdentityMismatch)
        );
        assert_eq!(
            unsafe { verify_cert_durable_identity(ctx2, "") },
            Err(FatalErrorCode::PublisherIdentityMismatch)
        );

        // Note: As per architecture requirements, durable identity is anchored on the
        // Microsoft Artifact Signing durable identity EKU OID, not brittle SPKI/thumbprint pinning.
    }

    #[test]
    fn test_authenticode_error_debug_and_display() {
        let err_with_status = AuthenticodeError::new(
            FatalErrorCode::AuthenticodeVerificationFailed,
            Some(0x800B0100),
        );
        assert_eq!(
            err_with_status.code(),
            FatalErrorCode::AuthenticodeVerificationFailed
        );
        assert_eq!(err_with_status.native_status(), Some(0x800B0100));

        let dbg = format!("{err_with_status:?}");
        assert!(dbg.contains("AuthenticodeVerificationFailed"));
        assert!(dbg.contains("2148204800") || dbg.contains("800B0100") || dbg.contains("Some("));

        let disp = format!("{err_with_status}");
        assert!(disp.contains("native status 0x800B0100"));

        let err_no_status = AuthenticodeError::from_code(FatalErrorCode::PublisherIdentityMismatch);
        assert_eq!(
            err_no_status.code(),
            FatalErrorCode::PublisherIdentityMismatch
        );
        assert_eq!(err_no_status.native_status(), None);

        let disp_no_status = format!("{err_no_status}");
        assert!(!disp_no_status.contains("native status"));
    }

    #[test]
    #[cfg(windows)]
    fn test_verify_authenticode_invalid_handle_and_empty_eku() {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;

        let dummy_path = Path::new("dummy.exe");
        let valid_oid = "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704";

        let null_err =
            verify_authenticode_and_publisher(std::ptr::null_mut(), dummy_path, valid_oid)
                .unwrap_err();
        assert_eq!(
            null_err,
            AuthenticodeError::from_code(FatalErrorCode::AuthenticodeVerificationFailed)
        );
        assert_eq!(null_err.native_status(), None);

        let invalid_err =
            verify_authenticode_and_publisher(INVALID_HANDLE_VALUE, dummy_path, valid_oid)
                .unwrap_err();
        assert_eq!(
            invalid_err,
            AuthenticodeError::from_code(FatalErrorCode::AuthenticodeVerificationFailed)
        );
        assert_eq!(invalid_err.native_status(), None);

        let empty_eku_err =
            verify_authenticode_and_publisher(INVALID_HANDLE_VALUE, dummy_path, "").unwrap_err();
        // Handle check happens before EKU check if handle is invalid, or empty EKU check if checked
        // Either way no fabricated status
        assert_eq!(empty_eku_err.native_status(), None);
    }

    #[test]
    #[cfg(windows)]
    fn test_wintrust_negative_unsigned_test_file() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };

        let current_exe = std::env::current_exe().expect("current executable path");
        let mut wide_path: Vec<u16> = current_exe.as_os_str().encode_wide().collect();
        wide_path.push(0);

        let handle = unsafe {
            CreateFileW(
                wide_path.as_ptr(),
                FILE_GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };

        assert!(!handle.is_null());
        assert_ne!(handle, windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE);

        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                if !self.0.is_null()
                    && self.0 != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
                {
                    unsafe {
                        CloseHandle(self.0);
                    }
                }
            }
        }
        let _h_guard = HandleGuard(handle);

        let result = verify_authenticode_and_publisher(
            handle,
            &current_exe,
            "1.3.6.1.4.1.311.97.1848567.365787176.772005326.780433704",
        );

        let err = result.unwrap_err();
        assert_eq!(
            err.code(),
            FatalErrorCode::AuthenticodeVerificationFailed,
            "Unsigned test executable must fail Authenticode verification"
        );
        assert!(
            err.native_status().is_some(),
            "Unsigned file must capture nonzero WinVerifyTrust status"
        );
        assert_ne!(
            err.native_status().unwrap(),
            0,
            "WinVerifyTrust return status must be nonzero"
        );

        // Prove empty durable identity EKU check returns PublisherIdentityMismatch with no status
        let empty_eku_result = verify_authenticode_and_publisher(handle, &current_exe, "");
        let empty_err = empty_eku_result.unwrap_err();
        assert_eq!(empty_err.code(), FatalErrorCode::PublisherIdentityMismatch);
        assert_eq!(empty_err.native_status(), None);
    }
}
