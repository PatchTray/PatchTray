#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Shared core foundation types and lifecycle primitives for the PatchTray installer.
//!
//! This crate contains pure core logic: state machine transitions, attempt identifiers,
//! cancellation primitives, error identification, exit outcome mapping, safe diagnostics,
//! authenticated feed and schema policy verification, and semantic events.
//! It does not contain UI strings, toolkit types, or process execution handles.

extern crate alloc;

/// Authenticode digital signature trust and publisher identity verification.
pub(crate) mod authenticode;
/// Feed response verification and authentication.
pub mod feed;
/// Structured JSON Lines logging and log retention management.
pub mod logging;
/// Strict Minisign signature envelope pre-parsing and cryptographic verification.
pub mod minisign;
/// Network transport abstractions, WinHTTP client, redirect/retry policy, and streaming sinks.
pub mod network;
/// Manifest schema validation and approved payload capability minting.
pub mod payload;
/// Pure, safe, bounds-checked Windows PE ProductVersion parser.
pub(crate) mod pe_version;
/// Validated runtime policy, allowed delivery hosts, and key material ring types.
pub mod policy;
/// Rollback state storage in HKCU and user-scoped finalization synchronization.
pub mod rollback;
/// Secure Windows filesystem storage, run directory management, locked payload sink, and deferred cleanup.
pub mod storage;
/// Payload capability verification and atomic finalization before execution handoff.
pub mod verification;

pub use feed::{authenticate_feed, AuthenticatedFeed, RawFeedResponse, MAX_MANIFEST_BYTES};
pub use logging::{
    clean_deferred_logs, Architecture, CanonicalSemver, FeedId, FeedKeyId, JsonLogger,
    LogHttpMethod, LogPublisherResult, LogRequestClass, LogVerificationStage,
    SanitizedRedirectHost, StructuredLogEvent, LOG_RETENTION_MAX_AGE_DAYS, LOG_RETENTION_MAX_COUNT,
};
pub use minisign::{
    parse_minisign_envelope, verify_minisign_signature, MinisignEnvelope,
    MAX_SIGNATURE_ENVELOPE_BYTES,
};
#[cfg(windows)]
pub use network::WinHttpTransport;
pub use network::{
    execute_with_redirects_and_retries, fetch_feed_pair, fetch_payload, parse_retry_after_at,
    AcquisitionError, DefaultSleepCollaborator, HttpMethod, InMemorySink, RequestClass,
    ResponseHeaders, ResponseSink, SleepCollaborator, TransientReason, Transport, TransportError,
    MAX_REDIRECT_HOPS, MAX_RETRY_AFTER_CAP_SECONDS, MAX_RETRY_ATTEMPTS,
    METADATA_TOTAL_BUDGET_SECONDS, PAYLOAD_TOTAL_BUDGET_SECONDS,
};
pub use payload::{parse_and_approve_feed, ApprovedPayload, ApprovedUrl};
pub use policy::{FeedEndpoints, FeedKeyring, MinisignPublicKey, RuntimePolicy, UpdaterKeyring};
pub use rollback::{
    FinalizationGuard, GuardedRollbackSnapshot, RollbackReadError, RollbackStore,
    PRODUCTION_ROLLBACK_REGISTRY_ROOT, ROLLBACK_SCHEMA_VERSION,
};
pub use storage::{
    clean_deferred_temp_directories, ensure_secure_storage_roots, generate_secure_random_hex,
    get_known_folder_local_appdata, is_reparse_point, verify_directory_security, CleanupSummary,
    FileIdentity, LockedPayload, LockedPayloadSink, RunDirectory, LAUNCHER_OWNER_MARKER,
    LAUNCHER_OWNER_MARKER_CONTENT, PAYLOAD_FINAL_FILENAME, PAYLOAD_PART_FILENAME,
};
pub use verification::{
    finalize_verified_payload, verify_locked_payload, verify_locked_payload_detailed,
    FinalizationOutcome, PayloadVerificationError, VerifiedCandidate, VerifiedPayload,
};

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

include!(concat!(env!("OUT_DIR"), "/generated_errors.rs"));

/// An opaque process-unique random correlation identifier for an installer execution attempt.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AttemptId([u8; 16]);

impl AttemptId {
    /// Generates a new process-unique random attempt correlation ID using OS randomness.
    ///
    /// Returns `Err(FatalErrorCode::AttemptIdRandomnessFailed)` if cryptographic randomness cannot be acquired.
    pub fn generate() -> Result<Self, FatalErrorCode> {
        Self::generate_with_rng(&SystemOsRng)
    }

    /// Internal generator allowing RNG adapter injection for testing without exposing arbitrary construction.
    pub(crate) fn generate_with_rng<R: OsRngAdapter>(rng: &R) -> Result<Self, FatalErrorCode> {
        let mut bytes = [0u8; 16];
        rng.fill_random_bytes(&mut bytes)?;
        Ok(Self(bytes))
    }

    /// Formats the correlation ID as a lowercase hex string.
    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(32);
        for b in self.0 {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }
}

impl fmt::Debug for AttemptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AttemptId({})", self.to_hex())
    }
}

impl fmt::Display for AttemptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_hex())
    }
}

impl serde::Serialize for AttemptId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_hex())
    }
}

/// Abstract adapter for acquiring cryptographically secure OS randomness.
pub(crate) trait OsRngAdapter {
    fn fill_random_bytes(&self, dest: &mut [u8; 16]) -> Result<(), FatalErrorCode>;
}

struct SystemOsRng;

impl OsRngAdapter for SystemOsRng {
    fn fill_random_bytes(&self, dest: &mut [u8; 16]) -> Result<(), FatalErrorCode> {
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
                    dest.as_mut_ptr(),
                    dest.len() as u32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            };
            if status == 0 {
                return Ok(());
            }
            Err(FatalErrorCode::AttemptIdRandomnessFailed)
        }
        #[cfg(not(windows))]
        {
            Err(FatalErrorCode::AttemptIdRandomnessFailed)
        }
    }
}

/// Represents the acquisition and installation lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum LauncherState {
    /// Initial idle state before acquisition starts.
    Idle,
    /// Fetching and validating the remote installer feed manifest and signature.
    CheckingFeed,
    /// Downloading the versioned installer payload.
    DownloadingPayload,
    /// Verifying payload checksums, updater signature, and Authenticode trust.
    VerifyingPayload,
    /// Transitioning to verified payload execution and committing rollback state.
    StartingInstaller,
    /// Verified payload successfully launched.
    Succeeded,
    /// User or system requested cancellation; draining active workers.
    Cancelling,
    /// Operation was cancelled and workers have quiesced.
    Cancelled,
    /// Terminal failure state.
    Failed,
}

impl LauncherState {
    /// Returns whether the state is terminal (no further transitions allowed).
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            LauncherState::Succeeded | LauncherState::Cancelled | LauncherState::Failed
        )
    }

    /// Returns whether user cancellation is available in this state.
    pub fn cancellation_availability(&self) -> CancellationAvailability {
        match self {
            LauncherState::Idle
            | LauncherState::CheckingFeed
            | LauncherState::DownloadingPayload
            | LauncherState::VerifyingPayload => CancellationAvailability::Available,
            LauncherState::StartingInstaller
            | LauncherState::Succeeded
            | LauncherState::Cancelling
            | LauncherState::Cancelled
            | LauncherState::Failed => CancellationAvailability::Unavailable,
        }
    }

    /// Validates whether a state transition from `self` to `next` is legitimate.
    pub fn can_transition_to(&self, next: LauncherState) -> bool {
        if self.is_terminal() {
            return false;
        }

        match (self, next) {
            // Normal forward flow
            (LauncherState::Idle, LauncherState::CheckingFeed) => true,
            (LauncherState::CheckingFeed, LauncherState::DownloadingPayload) => true,
            (LauncherState::DownloadingPayload, LauncherState::VerifyingPayload) => true,
            (LauncherState::VerifyingPayload, LauncherState::StartingInstaller) => true,
            (LauncherState::StartingInstaller, LauncherState::Succeeded) => true,

            // Cancellation paths
            (LauncherState::Idle, LauncherState::Cancelled) => true,
            (LauncherState::CheckingFeed, LauncherState::Cancelling) => true,
            (LauncherState::DownloadingPayload, LauncherState::Cancelling) => true,
            (LauncherState::VerifyingPayload, LauncherState::Cancelling) => true,
            // Cancelling MUST only transition to Cancelled; cancellation always wins!
            (LauncherState::Cancelling, LauncherState::Cancelled) => true,
            (LauncherState::Cancelling, LauncherState::Failed) => false,

            // Any non-terminal state other than Cancelling can transition to Failed on error
            (state, LauncherState::Failed) if *state != LauncherState::Cancelling => true,

            _ => false,
        }
    }
}

/// Indicates whether cancellation can be requested at the current lifecycle point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CancellationAvailability {
    /// Cancellation is permitted.
    Available,
    /// Cancellation is not permitted (e.g. during final handoff or terminal state).
    Unavailable,
}

impl CancellationAvailability {
    /// Returns true if cancellation is available.
    pub fn is_available(&self) -> bool {
        matches!(self, CancellationAvailability::Available)
    }
}

/// A thread-safe, one-way, attempt-scoped cancellation token.
#[derive(Debug, Clone)]
pub struct CancellationToken {
    requested: Arc<AtomicBool>,
}

impl CancellationToken {
    /// Creates a new cancellation token in the uncancelled state.
    pub fn new() -> Self {
        Self {
            requested: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Requests cancellation. Returns `true` if this call triggered the cancellation,
    /// or `false` if cancellation was already requested.
    pub fn request_cancel(&self) -> bool {
        !self.requested.swap(true, Ordering::SeqCst)
    }

    /// Returns `true` if cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

/// Progress representation for operations with known or indeterminate bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Progress {
    /// Progress bound is unknown or indeterminate.
    Indeterminate,
    /// Progress with known current and total units (e.g. bytes).
    Bounded {
        /// Number of units completed.
        current: u64,
        /// Total number of units required.
        total: u64,
    },
}

impl Progress {
    /// Returns the bounded progress percentage between 0.0 and 100.0, or `None` if indeterminate.
    pub fn percentage(&self) -> Option<f64> {
        match *self {
            Progress::Indeterminate => None,
            Progress::Bounded { current, total } => {
                if total == 0 {
                    Some(100.0)
                } else {
                    let pct = (current as f64 / total as f64) * 100.0;
                    Some(pct.clamp(0.0, 100.0))
                }
            }
        }
    }

    /// Returns whether the progress has completed (current >= total for bounded).
    pub fn is_complete(&self) -> bool {
        match *self {
            Progress::Indeterminate => false,
            Progress::Bounded { current, total } => current >= total,
        }
    }
}

/// High-level execution outcome of the launcher process.
///
/// Every failure exit code is derived directly from the authoritative [`FatalErrorCode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ExitOutcome {
    /// Successful requested launcher operation (process created).
    Success,
    /// Help or version text was displayed.
    HelpOrVersionDisplayed,
    /// User cancelled operation before handoff.
    UserCancelled,
    /// Second instance activated existing window; no download started.
    SecondInstanceActivated,
    /// Execution failed with an authoritative fatal error code.
    Failure(FatalErrorCode),
}

impl ExitOutcome {
    /// Returns the canonical exit code for this outcome.
    pub const fn exit_code(&self) -> i32 {
        match self {
            ExitOutcome::Success | ExitOutcome::HelpOrVersionDisplayed => 0,
            ExitOutcome::UserCancelled => 10,
            ExitOutcome::SecondInstanceActivated => 11,
            ExitOutcome::Failure(code) => code.exit_code(),
        }
    }
}

/// A sanitized, bounded diagnostic string context for error reporting.
///
/// Replaces control characters with spaces, redacts authorization headers, bearer tokens,
/// passwords, secrets, and private keys, and truncates safely at UTF-8 character boundaries
/// within 500 bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RedactedDiagnostic(String);

impl RedactedDiagnostic {
    /// Maximum byte length for diagnostic strings.
    pub const MAX_BYTES: usize = 500;

    /// Creates a new RedactedDiagnostic from raw input, sanitizing and truncating to 500 bytes.
    pub fn new(input: &str) -> Self {
        let sanitized = sanitize_diagnostic_text(input);
        let bounded = truncate_utf8_to_byte_limit(&sanitized, Self::MAX_BYTES);
        Self(bounded.to_string())
    }

    /// Returns the diagnostic string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for RedactedDiagnostic {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RedactedDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for RedactedDiagnostic {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for RedactedDiagnostic {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(RedactedDiagnostic::new(&raw))
    }
}

fn truncate_utf8_to_byte_limit(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut boundary = max_bytes;
    while boundary > 0 && !s.is_char_boundary(boundary) {
        boundary -= 1;
    }
    &s[..boundary]
}

fn sanitize_diagnostic_text(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }

    // 1. Replace all control characters with space
    let cleaned: String = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();

    // 2. Redact known sensitive patterns case-insensitively
    let lower = cleaned.to_ascii_lowercase();
    if (lower.contains("begin ") && lower.contains("private key"))
        || lower.contains("minisign encrypted secret key")
        || lower.contains("minisign secret key")
    {
        return "[REDACTED PRIVATE KEY]".to_string();
    }

    let header_prefixes = [
        "proxy-authorization:",
        "proxy-authorization ",
        "authorization:",
        "authorization ",
    ];

    let param_prefixes = [
        "bearer ",
        "password=",
        "password:",
        "password ",
        "secret=",
        "secret:",
        "secret ",
        "token=",
        "token:",
        "token ",
        "apikey=",
        "apikey:",
        "api_key=",
        "api_key:",
    ];

    let mut result = String::with_capacity(cleaned.len());
    let mut i = 0;
    let bytes = cleaned.as_bytes();
    let lower_bytes = lower.as_bytes();

    while i < bytes.len() {
        // Check for full header redaction first
        let mut matched_header = None;
        for &h_prefix in &header_prefixes {
            let p_bytes = h_prefix.as_bytes();
            if i + p_bytes.len() <= lower_bytes.len()
                && &lower_bytes[i..i + p_bytes.len()] == p_bytes
            {
                matched_header = Some(h_prefix);
                break;
            }
        }

        if let Some(h_prefix) = matched_header {
            result.push_str(&cleaned[i..i + h_prefix.len()]);
            result.push_str("[REDACTED]");
            i += h_prefix.len();

            // Skip any whitespace after header name
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }

            // Check if there is an auth scheme (Basic, Bearer, Digest, Negotiate, NTLM, etc.)
            let remaining_lower = &lower_bytes[i..];
            let known_schemes = ["basic ", "bearer ", "digest ", "negotiate ", "ntlm "];
            for &scheme in &known_schemes {
                if remaining_lower.starts_with(scheme.as_bytes()) {
                    i += scheme.len();
                    while i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                    break;
                }
            }

            // Skip the entire credential value token until delimiter
            while i < bytes.len()
                && bytes[i] != b' '
                && bytes[i] != b','
                && bytes[i] != b';'
                && bytes[i] != b'&'
                && bytes[i] != b'\r'
                && bytes[i] != b'\n'
            {
                i += 1;
            }
            continue;
        }

        // Check for param prefix redaction
        let mut matched_param = None;
        for &p_prefix in &param_prefixes {
            let p_bytes = p_prefix.as_bytes();
            if i + p_bytes.len() <= lower_bytes.len()
                && &lower_bytes[i..i + p_bytes.len()] == p_bytes
            {
                matched_param = Some(p_prefix);
                break;
            }
        }

        if let Some(p_prefix) = matched_param {
            result.push_str(&cleaned[i..i + p_prefix.len()]);
            result.push_str("[REDACTED]");
            i += p_prefix.len();
            while i < bytes.len()
                && bytes[i] != b' '
                && bytes[i] != b','
                && bytes[i] != b';'
                && bytes[i] != b'&'
                && bytes[i] != b'\r'
                && bytes[i] != b'\n'
            {
                i += 1;
            }
            continue;
        }

        let ch = cleaned[i..].chars().next().unwrap();
        result.push(ch);
        i += ch.len_utf8();
    }

    result
}

/// A structured error carrying authoritative registered fatal error code and optional redacted diagnostic context.
///
/// `Display` and `Debug` formats output only the registered code metadata and omit diagnostic text.
/// Diagnostic detail is accessible exclusively via [`LauncherError::diagnostic`].
pub struct LauncherError {
    code: FatalErrorCode,
    redacted_diagnostic: Option<RedactedDiagnostic>,
}

impl LauncherError {
    /// Constructs a new LauncherError with registered fatal code and optional redacted diagnostic detail.
    pub fn new(code: FatalErrorCode, diagnostic: Option<RedactedDiagnostic>) -> Self {
        Self {
            code,
            redacted_diagnostic: diagnostic,
        }
    }

    /// Constructs a LauncherError with no diagnostic detail.
    pub fn from_code(code: FatalErrorCode) -> Self {
        Self {
            code,
            redacted_diagnostic: None,
        }
    }

    /// Returns the authoritative fatal error code.
    pub const fn code(&self) -> FatalErrorCode {
        self.code
    }

    /// Returns the optional redacted diagnostic detail.
    pub fn diagnostic(&self) -> Option<&RedactedDiagnostic> {
        self.redacted_diagnostic.as_ref()
    }
}

impl fmt::Display for LauncherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {}: {}",
            self.code.id(),
            self.code.name(),
            self.code.description()
        )
    }
}

impl fmt::Debug for LauncherError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LauncherError")
            .field("code", &self.code)
            .field("has_diagnostic", &self.redacted_diagnostic.is_some())
            .finish()
    }
}

impl Clone for LauncherError {
    fn clone(&self) -> Self {
        Self {
            code: self.code,
            redacted_diagnostic: self.redacted_diagnostic.clone(),
        }
    }
}

impl PartialEq for LauncherError {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code && self.redacted_diagnostic == other.redacted_diagnostic
    }
}

impl Eq for LauncherError {}

impl std::error::Error for LauncherError {}

/// Semantic lifecycle events emitted during launcher execution.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SemanticEvent {
    /// Lifecycle state changed.
    StateChanged {
        /// Previous state.
        from: LauncherState,
        /// New state.
        to: LauncherState,
    },
    /// Progress was updated for the active stage.
    ProgressUpdated {
        /// Active state stage.
        stage: LauncherState,
        /// Current progress.
        progress: Progress,
    },
    /// Cancellation was requested.
    CancellationRequested,
    /// Verified payload handoff has begun.
    HandoffInitiated,
    /// Non-fatal warning emitted.
    WarningEmitted {
        /// Authoritative warning code.
        code: WarningCode,
    },
    /// Execution attempt failed.
    AttemptFailed {
        /// Authoritative fatal error code.
        code: FatalErrorCode,
    },
    /// Execution attempt was cancelled.
    AttemptCancelled,
    /// Execution attempt completed successfully.
    AttemptCompleted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    struct MockSuccessRng;
    impl OsRngAdapter for MockSuccessRng {
        fn fill_random_bytes(&self, dest: &mut [u8; 16]) -> Result<(), FatalErrorCode> {
            dest.copy_from_slice(&[0x42; 16]);
            Ok(())
        }
    }

    struct MockFailingRng;
    impl OsRngAdapter for MockFailingRng {
        fn fill_random_bytes(&self, _dest: &mut [u8; 16]) -> Result<(), FatalErrorCode> {
            Err(FatalErrorCode::AttemptIdRandomnessFailed)
        }
    }

    #[test]
    fn test_attempt_id_generation_and_formatting() {
        let attempt =
            AttemptId::generate_with_rng(&MockSuccessRng).expect("Mock RNG should succeed");
        assert_eq!(attempt.to_hex(), "42424242424242424242424242424242");
        assert_eq!(format!("{attempt}"), "42424242424242424242424242424242");

        let err = AttemptId::generate_with_rng(&MockFailingRng).unwrap_err();
        assert_eq!(err, FatalErrorCode::AttemptIdRandomnessFailed);
    }

    #[test]
    fn test_attempt_id_os_randomness() {
        let id1 = AttemptId::generate().expect("OS RNG should succeed");
        let id2 = AttemptId::generate().expect("OS RNG should succeed");
        assert_ne!(id1, id2);
        assert_eq!(id1.to_hex().len(), 32);
    }

    #[test]
    fn test_redacted_diagnostic_sanitization() {
        // Controls
        let diag = RedactedDiagnostic::new("Line 1\r\nLine 2\x00\tEnd");
        assert_eq!(diag.as_str(), "Line 1  Line 2  End");

        // Basic and Bearer Authorization headers
        let auth_basic = RedactedDiagnostic::new(
            "Failed request with Authorization: Basic dXNlcjpwYXNzd29yZDEyMw==",
        );
        assert_eq!(
            auth_basic.as_str(),
            "Failed request with Authorization:[REDACTED]"
        );
        assert!(!auth_basic.as_str().contains("dXNlcjpwYXNzd29yZDEyMw=="));
        assert!(!auth_basic.as_str().contains("Basic"));

        let proxy_auth =
            RedactedDiagnostic::new("Proxy-Authorization: Basic dXNlcjI6cGFzczQ1Ng== status 407");
        assert_eq!(
            proxy_auth.as_str(),
            "Proxy-Authorization:[REDACTED] status 407"
        );
        assert!(!proxy_auth.as_str().contains("dXNlcjI6cGFzczQ1Ng=="));

        let auth_diag =
            RedactedDiagnostic::new("Header Authorization: Bearer secret_token_xyz for request");
        assert_eq!(
            auth_diag.as_str(),
            "Header Authorization:[REDACTED] for request"
        );
        assert!(!auth_diag.as_str().contains("secret_token_xyz"));

        let pwd_diag =
            RedactedDiagnostic::new("Connection failed with password=superSecretPassword123!");
        assert_eq!(
            pwd_diag.as_str(),
            "Connection failed with password=[REDACTED]"
        );

        let key_diag = RedactedDiagnostic::new("Key: -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA0\n-----END RSA PRIVATE KEY-----");
        assert_eq!(key_diag.as_str(), "[REDACTED PRIVATE KEY]");

        // Empty
        let empty_diag = RedactedDiagnostic::new("");
        assert_eq!(empty_diag.as_str(), "");
    }

    #[test]
    fn test_redacted_diagnostic_serde_deserialization_passes_through_sanitizer() {
        let raw_json = r#""Authorization: Basic dXNlcjpwYXNzd29yZDEyMw==""#;
        let deserialized: RedactedDiagnostic =
            serde_json::from_str(raw_json).expect("Deserialization should succeed");
        assert_eq!(deserialized.as_str(), "Authorization:[REDACTED]");
        assert!(!deserialized.as_str().contains("dXNlcjpwYXNzd29yZDEyMw=="));
    }

    #[test]
    fn test_redacted_diagnostic_multibyte_boundary_truncation() {
        // 499 single-byte 'a' + 1 4-byte emoji 🦀 (total 503 bytes)
        // Must truncate to 499 bytes rather than panicking in the middle of 🦀
        let mut text = "a".repeat(499);
        text.push('🦀');
        assert_eq!(text.len(), 503);

        let diag = RedactedDiagnostic::new(&text);
        assert_eq!(diag.as_str().len(), 499);
        assert!(diag.as_str().chars().all(|c| c == 'a'));

        // Exact 500 bytes
        let text_500 = "b".repeat(500);
        let diag_500 = RedactedDiagnostic::new(&text_500);
        assert_eq!(diag_500.as_str().len(), 500);
    }

    #[test]
    fn test_launcher_error_display_and_debug_exclude_diagnostic_marker() {
        let marker = "DISTINCTIVE_SECRET_MARKER_998877";
        let diag = RedactedDiagnostic::new(marker);
        let err = LauncherError::new(FatalErrorCode::InvalidCommandArguments, Some(diag));

        // Display check: must not contain marker
        let display_str = format!("{err}");
        assert!(!display_str.contains(marker));
        assert_eq!(
            display_str,
            "[PTI-001] INVALID_COMMAND_ARGUMENTS: Invalid or unrecognized command-line arguments provided."
        );

        // Debug check: must not contain marker
        let debug_str = format!("{err:?}");
        assert!(!debug_str.contains(marker));
        assert!(debug_str.contains("has_diagnostic: true"));

        // Diagnostic is only accessible through explicit method
        assert_eq!(err.diagnostic().unwrap().as_str(), marker);
    }

    #[test]
    fn test_state_machine_valid_transitions() {
        assert!(LauncherState::Idle.can_transition_to(LauncherState::CheckingFeed));
        assert!(LauncherState::CheckingFeed.can_transition_to(LauncherState::DownloadingPayload));
        assert!(
            LauncherState::DownloadingPayload.can_transition_to(LauncherState::VerifyingPayload)
        );
        assert!(LauncherState::VerifyingPayload.can_transition_to(LauncherState::StartingInstaller));
        assert!(LauncherState::StartingInstaller.can_transition_to(LauncherState::Succeeded));

        // Cancellation transitions
        assert!(LauncherState::CheckingFeed.can_transition_to(LauncherState::Cancelling));
        assert!(LauncherState::DownloadingPayload.can_transition_to(LauncherState::Cancelling));
        assert!(LauncherState::VerifyingPayload.can_transition_to(LauncherState::Cancelling));
        assert!(LauncherState::Cancelling.can_transition_to(LauncherState::Cancelled));

        // Failure transitions
        assert!(LauncherState::CheckingFeed.can_transition_to(LauncherState::Failed));
        assert!(LauncherState::DownloadingPayload.can_transition_to(LauncherState::Failed));
        assert!(LauncherState::VerifyingPayload.can_transition_to(LauncherState::Failed));
        assert!(LauncherState::StartingInstaller.can_transition_to(LauncherState::Failed));
    }

    #[test]
    fn test_state_machine_cancelling_cannot_fail() {
        // Cancelling must ONLY transition to Cancelled; cancellation always wins!
        assert!(LauncherState::Cancelling.can_transition_to(LauncherState::Cancelled));
        assert!(!LauncherState::Cancelling.can_transition_to(LauncherState::Failed));
    }

    #[test]
    fn test_cancellation_availability() {
        assert!(LauncherState::Idle
            .cancellation_availability()
            .is_available());
        assert!(LauncherState::CheckingFeed
            .cancellation_availability()
            .is_available());
        assert!(LauncherState::DownloadingPayload
            .cancellation_availability()
            .is_available());
        assert!(LauncherState::VerifyingPayload
            .cancellation_availability()
            .is_available());

        assert!(!LauncherState::StartingInstaller
            .cancellation_availability()
            .is_available());
        assert!(!LauncherState::Cancelling
            .cancellation_availability()
            .is_available());
        assert!(!LauncherState::Cancelled
            .cancellation_availability()
            .is_available());
        assert!(!LauncherState::Succeeded
            .cancellation_availability()
            .is_available());
        assert!(!LauncherState::Failed
            .cancellation_availability()
            .is_available());
    }

    #[test]
    fn test_cancellation_token_one_way() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());

        let first = token.request_cancel();
        assert!(first);
        assert!(token.is_cancelled());

        let second = token.request_cancel();
        assert!(!second);
        assert!(token.is_cancelled());
    }

    #[test]
    fn test_progress_bounded_and_indeterminate() {
        let ind = Progress::Indeterminate;
        assert_eq!(ind.percentage(), None);
        assert!(!ind.is_complete());

        let bounded_half = Progress::Bounded {
            current: 50,
            total: 100,
        };
        assert_eq!(bounded_half.percentage(), Some(50.0));
        assert!(!bounded_half.is_complete());

        let bounded_full = Progress::Bounded {
            current: 100,
            total: 100,
        };
        assert_eq!(bounded_full.percentage(), Some(100.0));
        assert!(bounded_full.is_complete());
    }

    #[test]
    fn test_exit_outcome_codes() {
        assert_eq!(ExitOutcome::Success.exit_code(), 0);
        assert_eq!(ExitOutcome::HelpOrVersionDisplayed.exit_code(), 0);
        assert_eq!(ExitOutcome::UserCancelled.exit_code(), 10);
        assert_eq!(ExitOutcome::SecondInstanceActivated.exit_code(), 11);
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::InvalidCommandArguments).exit_code(),
            2
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedNetworkConnectFailed).exit_code(),
            20
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedManifestSchemaInvalid).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedIdHeaderInvalid).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedSignatureEnvelopeInvalid).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedRollbackDetected).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedIdHashMismatch).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedRedirectPolicyViolation).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedContentEncodingUnsupported).exit_code(),
            21
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::FeedTransportConfigFailed).exit_code(),
            20
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::PayloadNetworkDownloadFailed).exit_code(),
            22
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::PayloadTransportConfigFailed).exit_code(),
            22
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::PayloadSizeMismatch).exit_code(),
            23
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::AuthenticodeVerificationFailed).exit_code(),
            24
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::UnsupportedOsVersion).exit_code(),
            25
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::ProcessCreationFailed).exit_code(),
            26
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::CompiledPolicyInconsistency).exit_code(),
            30
        );
        assert_eq!(
            ExitOutcome::Failure(FatalErrorCode::AttemptIdRandomnessFailed).exit_code(),
            30
        );
    }

    #[test]
    fn test_minisign_envelope_parsing_rejections() {
        // 1. BOM envelope
        let mut bom_env = vec![0xEF, 0xBB, 0xBF];
        bom_env
            .extend_from_slice(b"untrusted comment: test\nline2\ntrusted comment: test\nline4\n");
        assert_eq!(
            parse_minisign_envelope(&bom_env),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 2. CRLF envelope
        let crlf_env = b"untrusted comment: test\r\nline2\r\ntrusted comment: test\r\nline4\r\n";
        assert_eq!(
            parse_minisign_envelope(crlf_env),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 3. Double trailing LF
        let double_lf_env = b"untrusted comment: test\nline2\ntrusted comment: test\nline4\n\n";
        assert_eq!(
            parse_minisign_envelope(double_lf_env),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 4. Missing trailing LF
        let missing_lf_env = b"untrusted comment: test\nline2\ntrusted comment: test\nline4";
        assert_eq!(
            parse_minisign_envelope(missing_lf_env),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 5. Oversized envelope (> 8 KiB)
        let oversized = vec![b'a'; 8193];
        assert_eq!(
            parse_minisign_envelope(&oversized),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );
    }

    #[test]
    fn test_runtime_policy_validation() {
        let active =
            MinisignPublicKey::new("launcher-feed-active", "E8789DFBA32A981A", [1u8; 32]).unwrap();
        let emergency =
            MinisignPublicKey::new("launcher-feed-emergency", "6101711CCD385885", [2u8; 32])
                .unwrap();
        let feed_keys = FeedKeyring::new(active, emergency).unwrap();

        let up_act =
            MinisignPublicKey::new("updater-active", "ED033C690E578AE8", [3u8; 32]).unwrap();
        let up_rec =
            MinisignPublicKey::new("updater-recovery", "C697C4189A26B73A", [4u8; 32]).unwrap();
        let updater_keys = UpdaterKeyring::new(up_act, up_rec).unwrap();

        // Empty delivery hosts rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec![],
                feed_keys.clone(),
                updater_keys.clone(),
                92,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // Zero payload cap rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                0,
                vec!["download.patchtray.io".to_string()],
                feed_keys,
                updater_keys,
                92,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );
    }

    #[test]
    fn test_feed_id_header_format_validation() {
        let active =
            MinisignPublicKey::new("launcher-feed-active", "E8789DFBA32A981A", [1u8; 32]).unwrap();
        let emergency =
            MinisignPublicKey::new("launcher-feed-emergency", "6101711CCD385885", [2u8; 32])
                .unwrap();
        let feed_keys = FeedKeyring::new(active, emergency).unwrap();
        let up_act =
            MinisignPublicKey::new("updater-active", "ED033C690E578AE8", [3u8; 32]).unwrap();
        let up_rec =
            MinisignPublicKey::new("updater-recovery", "C697C4189A26B73A", [4u8; 32]).unwrap();
        let updater_keys = UpdaterKeyring::new(up_act, up_rec).unwrap();

        let policy = RuntimePolicy::new(
            semver::Version::new(1, 0, 0),
            semver::Version::new(0, 5, 6),
            500_000_000,
            vec!["download.patchtray.io".to_string()],
            feed_keys,
            updater_keys,
            92,
            86_400,
        )
        .unwrap();

        let now = time::OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        // Uppercase hex in feed ID rejected
        let raw_upper = RawFeedResponse {
            manifest_bytes: b"{\"schema_version\": 1}\n".to_vec(),
            signature_bytes: b"sig\n".to_vec(),
            feed_id_header: "A".repeat(64),
        };
        assert_eq!(
            authenticate_feed(raw_upper, &policy, now),
            Err(FatalErrorCode::FeedIdHeaderInvalid)
        );

        // Short hex in feed ID rejected
        let raw_short = RawFeedResponse {
            manifest_bytes: b"{\"schema_version\": 1}\n".to_vec(),
            signature_bytes: b"sig\n".to_vec(),
            feed_id_header: "a".repeat(63),
        };
        assert_eq!(
            authenticate_feed(raw_short, &policy, now),
            Err(FatalErrorCode::FeedIdHeaderInvalid)
        );
    }

    #[test]
    fn test_minisign_comment_and_algorithm_rejections() {
        let valid_b64_line2 = base64::engine::general_purpose::STANDARD.encode(&{
            let mut v = vec![0x45, 0x44]; // Modern ED
            v.extend_from_slice(&[0u8; 72]);
            v
        });
        let valid_b64_line4 = base64::engine::general_purpose::STANDARD.encode(&[0u8; 64]);

        // 1. Untrusted comment without trailing space
        let env_no_space1 = format!(
            "untrusted comment:test\n{valid_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_no_space1.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 2. Empty untrusted comment
        let env_empty1 = format!(
            "untrusted comment: \n{valid_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_empty1.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 3. Trusted comment without trailing space
        let env_no_space3 = format!(
            "untrusted comment: test\n{valid_b64_line2}\ntrusted comment:test\n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_no_space3.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 4. Empty trusted comment
        let env_empty3 = format!(
            "untrusted comment: test\n{valid_b64_line2}\ntrusted comment: \n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_empty3.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 5. Forbidden control char in comment (NUL byte)
        let env_ctrl = format!("untrusted comment: test\0comment\n{valid_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\n");
        assert_eq!(
            parse_minisign_envelope(env_ctrl.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 6. Tab in trusted comment is valid and accepted (standard Minisign / Tauri signer output)
        let env_tab = format!("untrusted comment: test comment\n{valid_b64_line2}\ntrusted comment: timestamp:12345\tfile:manifest.json\n{valid_b64_line4}\n");
        assert!(parse_minisign_envelope(env_tab.as_bytes()).is_ok());

        // 7. Legacy algorithm [0x45, 0x64] rejected
        let legacy_b64_line2 = base64::engine::general_purpose::STANDARD.encode(&{
            let mut v = vec![0x45, 0x64]; // Legacy Ed
            v.extend_from_slice(&[0u8; 72]);
            v
        });
        let env_legacy = format!("untrusted comment: test\n{legacy_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\n");
        assert_eq!(
            parse_minisign_envelope(env_legacy.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 8. Literal RU decoded algorithm [0x52, 0x55] rejected (only decoded ED [0x45, 0x44] accepted)
        let ru_b64_line2 = base64::engine::general_purpose::STANDARD.encode(&{
            let mut v = vec![0x52, 0x55]; // Decoded 'R', 'U' bytes
            v.extend_from_slice(&[0u8; 72]);
            v
        });
        let env_ru = format!(
            "untrusted comment: test\n{ru_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_ru.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 9. Tab in untrusted comment (line 1) rejected (tabs permitted strictly in line 3 trusted comment)
        let env_tab_untrusted = format!(
            "untrusted comment: test\tcomment\n{valid_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_tab_untrusted.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 10. Tab in line 2 rejected
        let env_tab_line2 = format!(
            "untrusted comment: test\n{valid_b64_line2}\t\ntrusted comment: test\n{valid_b64_line4}\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_tab_line2.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );

        // 11. Tab in line 4 rejected
        let env_tab_line4 = format!(
            "untrusted comment: test\n{valid_b64_line2}\ntrusted comment: test\n{valid_b64_line4}\t\n"
        );
        assert_eq!(
            parse_minisign_envelope(env_tab_line4.as_bytes()),
            Err(FatalErrorCode::FeedSignatureEnvelopeInvalid)
        );
    }

    #[test]
    fn test_tauri_cli_fixture_trusted_comment_tab_verifies() {
        let encoded_pubkey =
            include_str!("../../patchtray-installer-protocol-harness/fixtures/feed-accepted.pub");
        let public_key_text = String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(encoded_pubkey.trim())
                .expect("valid Tauri public-key envelope Base64"),
        )
        .expect("UTF-8 Tauri public-key envelope");
        let pubkey_b64 = public_key_text
            .lines()
            .nth(1)
            .expect("Tauri public-key envelope line 2");
        let pubkey_bytes = base64::engine::general_purpose::STANDARD
            .decode(pubkey_b64)
            .expect("valid public-key line Base64");
        let mut raw_pubkey = [0u8; 32];
        raw_pubkey.copy_from_slice(&pubkey_bytes[10..42]);
        let public_key =
            MinisignPublicKey::new("launcher-feed-active", "CDE0EF49BFC8698C", raw_pubkey).unwrap();

        // Exact fixture envelope generated by `tauri-cli signer sign`
        // Line 3 contains canonical single tab between timestamp and filename
        let fixture_sig = b"untrusted comment: signature from tauri secret key\nRUSMaci/Se/gzaHS8TJw+Kj8MMogAtTSkTK0TlkVHRh1Zy4CScK1guS7b1/tNBst8OxUyJKfbJsyd68D9z/NFyUrzg0VTqpl4Ac=\ntrusted comment: timestamp:1786761865\tfile:manifest.json\n8s2XdTHK/VIXtDOuNQRFANVkVNk6/ozHPoNdf/GSDl4HnRqAIuAL85Mjoz/VbCSBwkaL7LAr1iI/drjgLXsRDg==\n";
        let manifest_bytes =
            include_bytes!("../../patchtray-installer-protocol-harness/fixtures/manifest.json");

        let envelope = parse_minisign_envelope(fixture_sig).expect("fixture envelope must parse");
        assert!(envelope.trusted_comment().contains('\t'));
        assert_eq!(envelope.key_id(), "CDE0EF49BFC8698C");

        verify_minisign_signature(manifest_bytes, &envelope, &public_key).expect(
            "Tauri CLI fixture signature with trusted comment tab must cryptographically verify",
        );
    }

    #[test]
    fn test_runtime_policy_domain_and_limits_validation() {
        let active =
            MinisignPublicKey::new("launcher-feed-active", "E8789DFBA32A981A", [1u8; 32]).unwrap();
        let emergency =
            MinisignPublicKey::new("launcher-feed-emergency", "6101711CCD385885", [2u8; 32])
                .unwrap();
        let feed_keys = FeedKeyring::new(active, emergency).unwrap();
        let up_act =
            MinisignPublicKey::new("updater-active", "ED033C690E578AE8", [3u8; 32]).unwrap();
        let up_rec =
            MinisignPublicKey::new("updater-recovery", "C697C4189A26B73A", [4u8; 32]).unwrap();
        let updater_keys = UpdaterKeyring::new(up_act, up_rec).unwrap();

        // 1. Uppercase in domain rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["Download.PatchTray.io".to_string()],
                feed_keys.clone(),
                updater_keys.clone(),
                92,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // 2. Delimiter in domain rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io:443".to_string()],
                feed_keys.clone(),
                updater_keys.clone(),
                92,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // 3. Duplicate domains rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec![
                    "download.patchtray.io".to_string(),
                    "download.patchtray.io".to_string()
                ],
                feed_keys.clone(),
                updater_keys.clone(),
                92,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // 4. Payload cap > 500,000,000 rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_001,
                vec!["download.patchtray.io".to_string()],
                feed_keys.clone(),
                updater_keys.clone(),
                92,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // 5. Feed lifetime > 92 days rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                feed_keys.clone(),
                updater_keys.clone(),
                93,
                86_400
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // 6. Clock skew > 86,400s rejected
        assert_eq!(
            RuntimePolicy::new(
                semver::Version::new(1, 0, 0),
                semver::Version::new(0, 5, 6),
                500_000_000,
                vec!["download.patchtray.io".to_string()],
                feed_keys.clone(),
                updater_keys.clone(),
                92,
                86_401
            ),
            Err(FatalErrorCode::CompiledPolicyInconsistency)
        );

        // 7. Localhost domain accepted in test-constructed policy
        let localhost_policy = RuntimePolicy::new(
            semver::Version::new(1, 0, 0),
            semver::Version::new(0, 5, 6),
            500_000_000,
            vec!["localhost".to_string()],
            feed_keys,
            updater_keys,
            92,
            86_400,
        );
        assert!(localhost_policy.is_ok());
    }

    #[test]
    #[cfg(windows)]
    fn test_winhttp_options_constants_verification() {
        use windows_sys::Win32::Networking::WinHttp::*;
        assert_eq!(WINHTTP_DISABLE_COOKIES, 1);
        assert_eq!(WINHTTP_OPTION_DISABLE_FEATURE, 63);
        assert_eq!(WINHTTP_OPTION_REDIRECT_POLICY, 88);
        assert_eq!(WINHTTP_OPTION_REDIRECT_POLICY_NEVER, 0);
        assert_eq!(WINHTTP_OPTION_AUTOLOGON_POLICY, 77);
        assert_eq!(WINHTTP_AUTOLOGON_SECURITY_LEVEL_MEDIUM, 0);
    }

    #[test]
    fn test_retry_after_parsing_delta_and_http_date() {
        let now = time::OffsetDateTime::parse(
            "2026-08-14T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap();

        // 1. Delta-seconds
        assert_eq!(parse_retry_after_at("15", now), Some(15));
        assert_eq!(parse_retry_after_at("0", now), Some(0));
        assert_eq!(parse_retry_after_at("120", now), Some(30)); // Capped at 30

        // 2. HTTP-date (future)
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:00:10 GMT", now),
            Some(10)
        );
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 12:01:00 GMT", now),
            Some(30) // 60s capped to 30
        );

        // 3. HTTP-date (past)
        assert_eq!(
            parse_retry_after_at("Fri, 14 Aug 2026 11:59:00 GMT", now),
            Some(0)
        );

        // 4. Malformed
        assert_eq!(parse_retry_after_at("not-a-number", now), None);
        assert_eq!(parse_retry_after_at("-10", now), None);
        assert_eq!(parse_retry_after_at("12.34", now), None);
        assert_eq!(parse_retry_after_at("", now), None);
    }
}
