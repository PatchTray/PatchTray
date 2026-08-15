#![deny(unsafe_op_in_unsafe_fn)]

//! Structured, schema-versioned JSON Lines logging and log retention management.

use crate::storage::{
    create_secure_file, ensure_secure_storage_roots, generate_secure_random_hex,
    get_current_user_sid_string, get_known_folder_local_appdata, is_reparse_point, to_wide_path,
    verify_directory_security, verify_file_handle_security, verify_handle_security, OwnedHandle,
    PAYLOAD_FINAL_FILENAME,
};
use crate::{AttemptId, ExitOutcome, LauncherState, RedactedDiagnostic, WarningCode};
use serde::{Serialize, Serializer};
use std::fs::File;
use std::io::Write;
use std::os::windows::io::FromRawHandle;
use std::path::Path;
#[cfg(not(windows))]
use std::path::PathBuf;
use std::time::{Duration, SystemTime};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
#[cfg(windows)]
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileDispositionInfo, GetFileInformationByHandleEx,
    SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
};

/// Log retention maximum age: 30 days.
pub const LOG_RETENTION_MAX_AGE_DAYS: u64 = 30;
/// Log retention maximum count of recent log files retained.
pub const LOG_RETENTION_MAX_COUNT: usize = 10;

/// Closed CPU architecture enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Architecture {
    /// 64-bit x86 architecture.
    X86_64,
    /// 64-bit ARM architecture.
    Aarch64,
}

/// Closed HTTP request classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogRequestClass {
    /// Feed manifest request.
    FeedManifest,
    /// Feed digital signature request.
    FeedSignature,
    /// Payload installer download request.
    Payload,
}

/// Closed HTTP method enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum LogHttpMethod {
    /// HTTP GET method.
    GET,
    /// HTTP HEAD method.
    HEAD,
}

/// Closed native verification stage enumeration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LogVerificationStage {
    /// Minisign updater signature verification.
    UpdaterSignature,
    /// Authenticode digital signature trust verification.
    Authenticode,
    /// Durable identity EKU policy check.
    DurableEku,
    /// Bundle ProductVersion validation.
    ProductVersion,
}

/// Closed publisher identity verification match outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogPublisherResult {
    /// Publisher identity matched policy.
    Matched,
    /// Publisher identity did not match policy.
    Mismatched,
}

/// An opaque, validated 8-byte hexadecimal feed public key ID.
#[derive(Clone, PartialEq, Eq)]
pub struct FeedKeyId(String);

impl FeedKeyId {
    /// Validates and constructs a FeedKeyId from an exact 16-character uppercase hexadecimal string.
    pub fn new(s: &str) -> Option<Self> {
        if s.len() == 16
            && s.chars()
                .all(|c| c.is_ascii_digit() || matches!(c, 'A'..='F'))
        {
            Some(Self(s.to_string()))
        } else {
            None
        }
    }

    /// Returns the string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for FeedKeyId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FeedKeyId").field(&"[redacted]").finish()
    }
}

impl Serialize for FeedKeyId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// An opaque, validated 32-byte hexadecimal feed correlation ID.
#[derive(Clone, PartialEq, Eq)]
pub struct FeedId(String);

impl FeedId {
    /// Validates and constructs a FeedId from an exact 64-character lowercase hex string.
    pub fn new(s: &str) -> Option<Self> {
        if s.len() == 64
            && s.chars()
                .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
        {
            Some(Self(s.to_string()))
        } else {
            None
        }
    }

    /// Returns the string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for FeedId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("FeedId").field(&"[redacted]").finish()
    }
}

impl Serialize for FeedId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// An opaque canonical three-part semantic version (major.minor.patch) without prerelease or build metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct CanonicalSemver(String);

impl CanonicalSemver {
    /// Validates and wraps a semver version.
    pub fn from_version(ver: &semver::Version) -> Option<Self> {
        if ver.pre.is_empty() && ver.build.is_empty() {
            Some(Self(format!("{}.{}.{}", ver.major, ver.minor, ver.patch)))
        } else {
            None
        }
    }

    /// Validates and constructs from an exact canonical version string (no whitespace, leading zeros, or prerelease/build metadata).
    pub fn parse(s: &str) -> Option<Self> {
        if let Ok(ver) = semver::Version::parse(s) {
            if ver.pre.is_empty() && ver.build.is_empty() {
                let formatted = format!("{}.{}.{}", ver.major, ver.minor, ver.patch);
                if formatted == s {
                    return Some(Self(formatted));
                }
            }
        }
        None
    }

    /// Returns the canonical version string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for CanonicalSemver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CanonicalSemver").field(&self.0).finish()
    }
}

impl Serialize for CanonicalSemver {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// A sanitized redirect hostname strictly containing ASCII alphanumeric characters, dots, and hyphens.
///
/// Contains no URL scheme, ports, paths, query parameters, fragments, or credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct SanitizedRedirectHost(String);

impl SanitizedRedirectHost {
    /// Creates and validates a new SanitizedRedirectHost.
    ///
    /// Rejects leading/trailing whitespace, non-DNS characters, and validates DNS label structure and length.
    pub fn new(host: &str) -> Option<Self> {
        if host.trim() != host || host.is_empty() || host.len() > 253 {
            return None;
        }

        if host.starts_with('.') || host.ends_with('.') {
            return None;
        }

        let labels: Vec<&str> = host.split('.').collect();
        if labels.is_empty() {
            return None;
        }

        for label in labels {
            if label.is_empty() || label.len() > 63 {
                return None;
            }
            let first = label.chars().next()?;
            let last = label.chars().last()?;
            if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
                return None;
            }
            if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return None;
            }
        }

        Some(Self(host.to_ascii_lowercase()))
    }

    /// Returns the sanitized hostname as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SanitizedRedirectHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SanitizedRedirectHost")
            .field(&"[redacted]")
            .finish()
    }
}

impl Serialize for SanitizedRedirectHost {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

fn serialize_hash_bytes<S: Serializer>(bytes: &[u8; 32], serializer: S) -> Result<S::Ok, S::Error> {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    serializer.serialize_str(&s)
}

/// Structured, closed lifecycle log events with strictly typed payloads.
#[derive(Clone, PartialEq, Eq)]
pub enum StructuredLogEvent {
    /// Launcher process initialized.
    LauncherStarted {
        /// Windows build number.
        os_build: u32,
        /// CPU architecture.
        architecture: Architecture,
        /// SHA-256 hash of the running executable.
        exe_sha256: [u8; 32],
    },
    /// State machine lifecycle transition.
    StateTransition {
        /// Previous state.
        from: LauncherState,
        /// New target state.
        to: LauncherState,
        /// Elapsed time in milliseconds in the previous state.
        duration_ms: u64,
    },
    /// Installer feed manifest successfully verified and authenticated.
    FeedChecked {
        /// Public key ID of the signing key.
        feed_key_id: FeedKeyId,
        /// Correlation feed ID from header and checksum.
        feed_id: FeedId,
        /// Canonical semantic version declared in the manifest.
        manifest_version: CanonicalSemver,
    },
    /// Approved payload capability minted.
    PayloadApproved {
        /// Approved canonical semantic version.
        version: CanonicalSemver,
        /// Expected size in bytes.
        declared_size: u64,
        /// Expected SHA-256 hash bytes.
        sha256: [u8; 32],
    },
    /// HTTP request completed.
    HttpRequestCompleted {
        /// Request classification.
        request_class: LogRequestClass,
        /// HTTP method used.
        method: LogHttpMethod,
        /// Response HTTP status code.
        status_code: u16,
        /// Sanitized redirect host name (no query string, path, or credentials).
        redirect_host: Option<SanitizedRedirectHost>,
        /// Number of retry attempts made.
        retry_count: u32,
    },
    /// Native verification stage completed.
    VerificationStage {
        /// Verification stage.
        stage: LogVerificationStage,
        /// Whether the verification stage passed.
        success: bool,
        /// Native Windows error / HRESULT code if verification failed.
        os_error_code: Option<u32>,
    },
    /// Authenticode publisher identity result.
    PublisherVerified {
        /// Publisher verification match outcome.
        result: LogPublisherResult,
        /// Whether the durable identity EKU matched policy.
        durable_eku_matched: bool,
    },
    /// Final process execution handoff initiated.
    HandoffInitiated,
    /// Cleanup scan completed.
    CleanupCompleted {
        /// Number of temporary run directories cleaned.
        temp_cleaned_count: usize,
        /// Number of temporary run directories retained.
        temp_retained_count: usize,
        /// Number of log files cleaned.
        logs_cleaned_count: usize,
    },
    /// Non-fatal warning emitted.
    Warning {
        /// Authoritative warning code.
        code: WarningCode,
    },
    /// Terminal execution attempt outcome.
    AttemptTerminal {
        /// Canonical exit outcome.
        outcome: ExitOutcome,
        /// Optional sanitized diagnostic detail.
        diagnostic: Option<RedactedDiagnostic>,
    },
}

impl std::fmt::Debug for StructuredLogEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StructuredLogEvent::LauncherStarted {
                os_build,
                architecture,
                exe_sha256: _,
            } => f
                .debug_struct("LauncherStarted")
                .field("os_build", os_build)
                .field("architecture", architecture)
                .field("exe_sha256", &"[redacted]")
                .finish(),
            StructuredLogEvent::StateTransition {
                from,
                to,
                duration_ms,
            } => f
                .debug_struct("StateTransition")
                .field("from", from)
                .field("to", to)
                .field("duration_ms", duration_ms)
                .finish(),
            StructuredLogEvent::FeedChecked {
                feed_key_id: _,
                feed_id: _,
                manifest_version,
            } => f
                .debug_struct("FeedChecked")
                .field("feed_key_id", &"[redacted]")
                .field("feed_id", &"[redacted]")
                .field("manifest_version", manifest_version)
                .finish(),
            StructuredLogEvent::PayloadApproved {
                version,
                declared_size,
                sha256: _,
            } => f
                .debug_struct("PayloadApproved")
                .field("version", version)
                .field("declared_size", declared_size)
                .field("sha256", &"[redacted]")
                .finish(),
            StructuredLogEvent::HttpRequestCompleted {
                request_class,
                method,
                status_code,
                redirect_host: _,
                retry_count,
            } => f
                .debug_struct("HttpRequestCompleted")
                .field("request_class", request_class)
                .field("method", method)
                .field("status_code", status_code)
                .field("redirect_host", &"[redacted]")
                .field("retry_count", retry_count)
                .finish(),
            StructuredLogEvent::VerificationStage {
                stage,
                success,
                os_error_code,
            } => f
                .debug_struct("VerificationStage")
                .field("stage", stage)
                .field("success", success)
                .field("os_error_code", os_error_code)
                .finish(),
            StructuredLogEvent::PublisherVerified {
                result,
                durable_eku_matched,
            } => f
                .debug_struct("PublisherVerified")
                .field("result", result)
                .field("durable_eku_matched", durable_eku_matched)
                .finish(),
            StructuredLogEvent::HandoffInitiated => f.debug_struct("HandoffInitiated").finish(),
            StructuredLogEvent::CleanupCompleted {
                temp_cleaned_count,
                temp_retained_count,
                logs_cleaned_count,
            } => f
                .debug_struct("CleanupCompleted")
                .field("temp_cleaned_count", temp_cleaned_count)
                .field("temp_retained_count", temp_retained_count)
                .field("logs_cleaned_count", logs_cleaned_count)
                .finish(),
            StructuredLogEvent::Warning { code } => {
                f.debug_struct("Warning").field("code", code).finish()
            }
            StructuredLogEvent::AttemptTerminal {
                outcome,
                diagnostic,
            } => f
                .debug_struct("AttemptTerminal")
                .field("outcome", outcome)
                .field("diagnostic", &diagnostic.as_ref().map(|_| "[redacted]"))
                .finish(),
        }
    }
}

#[derive(Serialize)]
#[serde(
    tag = "eventType",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum InternalLogEvent<'a> {
    LauncherStarted {
        os_build: u32,
        architecture: Architecture,
        #[serde(serialize_with = "serialize_hash_bytes")]
        exe_sha256: [u8; 32],
    },
    StateTransition {
        from: LauncherState,
        to: LauncherState,
        duration_ms: u64,
    },
    FeedChecked {
        feed_key_id: &'a FeedKeyId,
        feed_id: &'a FeedId,
        manifest_version: &'a CanonicalSemver,
    },
    PayloadApproved {
        version: &'a CanonicalSemver,
        declared_size: u64,
        #[serde(serialize_with = "serialize_hash_bytes")]
        sha256: [u8; 32],
    },
    HttpRequestCompleted {
        request_class: LogRequestClass,
        method: LogHttpMethod,
        status_code: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        redirect_host: Option<&'a SanitizedRedirectHost>,
        retry_count: u32,
    },
    VerificationStage {
        stage: LogVerificationStage,
        success: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        os_error_code: Option<u32>,
    },
    PublisherVerified {
        result: LogPublisherResult,
        durable_eku_matched: bool,
    },
    HandoffInitiated {
        payload_filename: &'static str,
    },
    CleanupCompleted {
        temp_cleaned_count: usize,
        temp_retained_count: usize,
        logs_cleaned_count: usize,
    },
    Warning {
        code: WarningCode,
        description: &'static str,
    },
    AttemptTerminal {
        outcome: &'a ExitOutcome,
        exit_code: i32,
        #[serde(skip_serializing_if = "Option::is_none")]
        diagnostic: Option<&'a RedactedDiagnostic>,
    },
}

impl Serialize for StructuredLogEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let internal = match self {
            StructuredLogEvent::LauncherStarted {
                os_build,
                architecture,
                exe_sha256,
            } => InternalLogEvent::LauncherStarted {
                os_build: *os_build,
                architecture: *architecture,
                exe_sha256: *exe_sha256,
            },
            StructuredLogEvent::StateTransition {
                from,
                to,
                duration_ms,
            } => InternalLogEvent::StateTransition {
                from: *from,
                to: *to,
                duration_ms: *duration_ms,
            },
            StructuredLogEvent::FeedChecked {
                feed_key_id,
                feed_id,
                manifest_version,
            } => InternalLogEvent::FeedChecked {
                feed_key_id,
                feed_id,
                manifest_version,
            },
            StructuredLogEvent::PayloadApproved {
                version,
                declared_size,
                sha256,
            } => InternalLogEvent::PayloadApproved {
                version,
                declared_size: *declared_size,
                sha256: *sha256,
            },
            StructuredLogEvent::HttpRequestCompleted {
                request_class,
                method,
                status_code,
                redirect_host,
                retry_count,
            } => InternalLogEvent::HttpRequestCompleted {
                request_class: *request_class,
                method: *method,
                status_code: *status_code,
                redirect_host: redirect_host.as_ref(),
                retry_count: *retry_count,
            },
            StructuredLogEvent::VerificationStage {
                stage,
                success,
                os_error_code,
            } => InternalLogEvent::VerificationStage {
                stage: *stage,
                success: *success,
                os_error_code: *os_error_code,
            },
            StructuredLogEvent::PublisherVerified {
                result,
                durable_eku_matched,
            } => InternalLogEvent::PublisherVerified {
                result: *result,
                durable_eku_matched: *durable_eku_matched,
            },
            StructuredLogEvent::HandoffInitiated => InternalLogEvent::HandoffInitiated {
                payload_filename: PAYLOAD_FINAL_FILENAME,
            },
            StructuredLogEvent::CleanupCompleted {
                temp_cleaned_count,
                temp_retained_count,
                logs_cleaned_count,
            } => InternalLogEvent::CleanupCompleted {
                temp_cleaned_count: *temp_cleaned_count,
                temp_retained_count: *temp_retained_count,
                logs_cleaned_count: *logs_cleaned_count,
            },
            StructuredLogEvent::Warning { code } => InternalLogEvent::Warning {
                code: *code,
                description: code.description(),
            },
            StructuredLogEvent::AttemptTerminal {
                outcome,
                diagnostic,
            } => InternalLogEvent::AttemptTerminal {
                outcome,
                exit_code: outcome.exit_code(),
                diagnostic: diagnostic.as_ref(),
            },
        };

        internal.serialize(serializer)
    }
}

/// JSON Lines structured record wrapper.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonLogRecord<'a> {
    schema_version: u32,
    timestamp: String,
    attempt_id: &'a AttemptId,
    launcher_version: &'a CanonicalSemver,
    #[serde(flatten)]
    event: &'a StructuredLogEvent,
}

/// Structured JSONL logger instance writing to an attempt-scoped log file.
pub struct JsonLogger {
    file: Option<File>,
    attempt_id: AttemptId,
    launcher_version: CanonicalSemver,
}

impl std::fmt::Debug for JsonLogger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonLogger")
            .field("file", &self.file.is_some())
            .field("attempt_id", &self.attempt_id)
            .field("launcher_version", &self.launcher_version)
            .finish()
    }
}

impl JsonLogger {
    /// Creates a disabled (noop) logger.
    pub fn disabled(attempt_id: AttemptId, launcher_version: CanonicalSemver) -> Self {
        Self {
            file: None,
            attempt_id,
            launcher_version,
        }
    }

    /// Initializes a new structured JSONL logger using the fixed Known Folder `Logs` path.
    ///
    /// Returns `(JsonLogger, None)` on success, or `(JsonLogger::disabled(...), Some(WarningCode::LogInitializationFailed))`
    /// if log initialization fails.
    pub fn init(
        attempt_id: AttemptId,
        launcher_version: CanonicalSemver,
    ) -> (Self, Option<WarningCode>) {
        let appdata = match get_known_folder_local_appdata() {
            Ok(p) => p,
            Err(_) => {
                return (
                    Self::disabled(attempt_id, launcher_version),
                    Some(WarningCode::LogInitializationFailed),
                );
            }
        };

        let (_temp_root, logs_root) = match ensure_secure_storage_roots(&appdata) {
            Ok(roots) => roots,
            Err(_) => {
                return (
                    Self::disabled(attempt_id, launcher_version),
                    Some(WarningCode::LogInitializationFailed),
                );
            }
        };

        Self::init_with_dir_internal(attempt_id, launcher_version, &logs_root)
    }

    #[cfg(test)]
    pub(crate) fn init_with_dir_for_test(
        attempt_id: AttemptId,
        launcher_version: CanonicalSemver,
        logs_dir: &Path,
    ) -> (Self, Option<WarningCode>) {
        Self::init_with_dir_internal(attempt_id, launcher_version, logs_dir)
    }

    fn init_with_dir_internal(
        attempt_id: AttemptId,
        launcher_version: CanonicalSemver,
        logs_dir: &Path,
    ) -> (Self, Option<WarningCode>) {
        match is_reparse_point(logs_dir) {
            Ok(false) => {}
            _ => {
                return (
                    Self::disabled(attempt_id, launcher_version),
                    Some(WarningCode::LogInitializationFailed),
                );
            }
        }

        #[cfg(windows)]
        let user_sid = match get_current_user_sid_string() {
            Ok(sid) => sid,
            Err(_) => {
                return (
                    Self::disabled(attempt_id, launcher_version),
                    Some(WarningCode::LogInitializationFailed),
                );
            }
        };

        #[cfg(windows)]
        {
            match verify_directory_security(logs_dir, &user_sid) {
                Ok(true) => {}
                _ => {
                    return (
                        Self::disabled(attempt_id, launcher_version),
                        Some(WarningCode::LogInitializationFailed),
                    );
                }
            }
        }

        let now = OffsetDateTime::now_utc();
        let timestamp_compact = format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            now.year(),
            now.month() as u8,
            now.day(),
            now.hour(),
            now.minute(),
            now.second()
        );

        let random_suffix = match generate_secure_random_hex() {
            Ok(hex) => hex[..8].to_string(),
            Err(_) => {
                return (
                    Self::disabled(attempt_id, launcher_version),
                    Some(WarningCode::LogInitializationFailed),
                );
            }
        };

        let filename = format!("installer-{}-{}.jsonl", timestamp_compact, random_suffix);
        let log_file_path = logs_dir.join(filename);

        #[cfg(windows)]
        {
            let owned_handle =
                match create_secure_file(&log_file_path, &user_sid, GENERIC_WRITE, FILE_SHARE_READ)
                {
                    Ok(h) => h,
                    Err(_) => {
                        return (
                            Self::disabled(attempt_id, launcher_version),
                            Some(WarningCode::LogInitializationFailed),
                        );
                    }
                };

            let raw_h = owned_handle.into_raw();
            let file = unsafe { File::from_raw_handle(raw_h as _) };

            (
                Self {
                    file: Some(file),
                    attempt_id,
                    launcher_version,
                },
                None,
            )
        }
        #[cfg(not(windows))]
        {
            let _ = log_file_path;
            (Self::disabled(attempt_id, launcher_version), None)
        }
    }

    /// Logs a structured event. Flushes file buffers on critical events.
    ///
    /// Emits `WarningCode::LogWriteWarning` if writing fails.
    pub fn log_event(&mut self, event: &StructuredLogEvent) -> Result<(), WarningCode> {
        let file = match self.file.as_mut() {
            Some(f) => f,
            None => return Ok(()),
        };

        let now = OffsetDateTime::now_utc();
        let timestamp = match now.format(&Rfc3339) {
            Ok(ts) => ts,
            Err(_) => "1970-01-01T00:00:00Z".to_string(),
        };

        let record = JsonLogRecord {
            schema_version: 1,
            timestamp,
            attempt_id: &self.attempt_id,
            launcher_version: &self.launcher_version,
            event,
        };

        let mut line = match serde_json::to_string(&record) {
            Ok(s) => s,
            Err(_) => return Err(WarningCode::LogWriteWarning),
        };
        line.push('\n');

        if file.write_all(line.as_bytes()).is_err() {
            return Err(WarningCode::LogWriteWarning);
        }

        let should_flush = matches!(
            event,
            StructuredLogEvent::LauncherStarted { .. }
                | StructuredLogEvent::StateTransition { .. }
                | StructuredLogEvent::PayloadApproved { .. }
                | StructuredLogEvent::VerificationStage { .. }
                | StructuredLogEvent::AttemptTerminal { .. }
        );

        if should_flush && file.flush().is_err() {
            return Err(WarningCode::LogWriteWarning);
        }

        Ok(())
    }
}

fn is_eligible_log_filename(name: &str) -> bool {
    // Exact pattern: installer-YYYYMMDD-HHMMSS-XXXXXXXX.jsonl (40 chars)
    if name.len() != 40 || !name.starts_with("installer-") || !name.ends_with(".jsonl") {
        return false;
    }
    let date_part = &name[10..18];
    let sep1 = &name[18..19];
    let time_part = &name[19..25];
    let sep2 = &name[25..26];
    let hex_part = &name[26..34];

    sep1 == "-"
        && sep2 == "-"
        && date_part.chars().all(|c| c.is_ascii_digit())
        && time_part.chars().all(|c| c.is_ascii_digit())
        && hex_part.chars().all(|c| c.is_ascii_hexdigit())
}

/// Conservatively cleans stale log files older than 30 days and retains the newest 10.
///
/// Returns the number of log files cleaned, or a non-fatal warning code.
pub fn clean_deferred_logs(logs_root: &Path) -> Result<usize, WarningCode> {
    if !logs_root.exists() {
        return Ok(0);
    }

    match is_reparse_point(logs_root) {
        Ok(false) => {}
        _ => return Err(WarningCode::LogInitializationFailed),
    }

    #[cfg(windows)]
    let user_sid = match get_current_user_sid_string() {
        Ok(sid) => sid,
        Err(_) => return Err(WarningCode::LogInitializationFailed),
    };

    #[cfg(windows)]
    let _root_handle = {
        let root_wide = to_wide_path(logs_root);
        let root_h = unsafe {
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
        if root_h == INVALID_HANDLE_VALUE {
            return Err(WarningCode::LogInitializationFailed);
        }
        let handle = unsafe { OwnedHandle::from_raw(root_h) };

        let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.raw(),
                FileAttributeTagInfo,
                &mut tag_info as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 || (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(WarningCode::LogInitializationFailed);
        }

        let verified = match verify_handle_security(handle.raw(), &user_sid) {
            Ok(true) => true,
            _ => false,
        };
        if !verified {
            return Err(WarningCode::LogInitializationFailed);
        }

        handle
    };

    let entries = match std::fs::read_dir(logs_root) {
        Ok(e) => e,
        Err(_) => return Err(WarningCode::LogInitializationFailed),
    };

    struct EligibleLog {
        #[cfg(windows)]
        handle: OwnedHandle,
        #[cfg(not(windows))]
        path: PathBuf,
        timestamp: SystemTime,
    }

    let mut eligible_logs: Vec<EligibleLog> = Vec::new();
    let now = SystemTime::now();

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(_) => return Err(WarningCode::LogInitializationFailed),
        };

        let path = entry.path();
        let name = entry.file_name();
        let name_str = match name.to_str() {
            Some(s) => s,
            None => continue,
        };

        if !is_eligible_log_filename(name_str) {
            // Unknown or foreign file in logs directory: untouched
            continue;
        }

        #[cfg(windows)]
        {
            let wide = to_wide_path(&path);
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT,
                    std::ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                return Err(WarningCode::LogInitializationFailed);
            }
            let owned_handle = unsafe { OwnedHandle::from_raw(h) };

            let mut tag_info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    owned_handle.raw(),
                    FileAttributeTagInfo,
                    &mut tag_info as *mut _ as *mut std::ffi::c_void,
                    std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                )
            };
            if ok == 0 || (tag_info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                return Err(WarningCode::LogInitializationFailed);
            }

            let verified = match verify_file_handle_security(owned_handle.raw(), &user_sid) {
                Ok(true) => true,
                _ => false,
            };
            if !verified {
                return Err(WarningCode::LogInitializationFailed);
            }

            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(_) => return Err(WarningCode::LogInitializationFailed),
            };
            if !metadata.is_file() {
                return Err(WarningCode::LogInitializationFailed);
            }

            let timestamp = metadata
                .modified()
                .or_else(|_| metadata.created())
                .unwrap_or(now);

            eligible_logs.push(EligibleLog {
                handle: owned_handle,
                timestamp,
            });
        }
        #[cfg(not(windows))]
        {
            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(_) => return Err(WarningCode::LogInitializationFailed),
            };
            if !metadata.is_file() {
                return Err(WarningCode::LogInitializationFailed);
            }
            let timestamp = metadata
                .modified()
                .or_else(|_| metadata.created())
                .unwrap_or(now);

            eligible_logs.push(EligibleLog { path, timestamp });
        }
    }

    // Sort newest first
    eligible_logs.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));

    let max_age = Duration::from_secs(LOG_RETENTION_MAX_AGE_DAYS * 86400);
    let mut cleaned_count = 0;

    for (idx, item) in eligible_logs.into_iter().enumerate() {
        let age = now.duration_since(item.timestamp).unwrap_or(Duration::ZERO);
        let should_delete = age > max_age || idx >= LOG_RETENTION_MAX_COUNT;

        if should_delete {
            #[cfg(windows)]
            {
                let mut disp = FILE_DISPOSITION_INFO { DeleteFile: 1 };
                let ok = unsafe {
                    SetFileInformationByHandle(
                        item.handle.raw(),
                        FileDispositionInfo,
                        &mut disp as *mut _ as *const std::ffi::c_void,
                        std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                    )
                };
                if ok == 0 {
                    return Err(WarningCode::LogInitializationFailed);
                }
                drop(item.handle);
            }
            #[cfg(not(windows))]
            {
                if std::fs::remove_file(&item.path).is_err() {
                    return Err(WarningCode::LogInitializationFailed);
                }
            }
            cleaned_count += 1;
        }
    }

    Ok(cleaned_count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::generate_secure_random_hex;

    #[cfg(windows)]
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(hmem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    }

    #[test]
    fn test_feed_key_id_validation_and_debug_redaction() {
        // Valid exact uppercase 16-hex
        let key = FeedKeyId::new("0123456789ABCDEF");
        assert!(key.is_some());
        let key = key.unwrap();
        assert_eq!(key.as_str(), "0123456789ABCDEF");

        // Rejections: lowercase, whitespace, wrong length, non-hex
        assert!(FeedKeyId::new("0123456789abcdef").is_none());
        assert!(FeedKeyId::new(" 0123456789ABCDEF").is_none());
        assert!(FeedKeyId::new("0123456789ABCDEF ").is_none());
        assert!(FeedKeyId::new("0123456789ABCDE").is_none());
        assert!(FeedKeyId::new("0123456789ABCDEFG").is_none());
        assert!(FeedKeyId::new("0123456789ABCD-F").is_none());
        assert!(FeedKeyId::new("").is_none());

        // Custom Debug must redact the key
        let dbg = format!("{key:?}");
        assert!(dbg.contains("[redacted]"));
        assert!(!dbg.contains("0123456789ABCDEF"));
    }

    #[test]
    fn test_feed_id_validation_and_debug_redaction() {
        let valid_64_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let feed = FeedId::new(valid_64_hex);
        assert!(feed.is_some());
        let feed = feed.unwrap();
        assert_eq!(feed.as_str(), valid_64_hex);

        // Rejections: uppercase, whitespace, wrong length, non-hex
        let upper_64_hex = "0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";
        assert!(FeedId::new(upper_64_hex).is_none());
        assert!(FeedId::new(&format!(" {valid_64_hex}")).is_none());
        assert!(FeedId::new(&format!("{valid_64_hex} ")).is_none());
        assert!(FeedId::new("0123456789abcdef").is_none());
        assert!(FeedId::new("").is_none());

        // Custom Debug must redact the feed ID
        let dbg = format!("{feed:?}");
        assert!(dbg.contains("[redacted]"));
        assert!(!dbg.contains(valid_64_hex));
    }

    #[test]
    fn test_sanitized_redirect_host_validation_and_debug_redaction() {
        assert!(SanitizedRedirectHost::new("download.patchtray.com").is_some());
        assert!(SanitizedRedirectHost::new("cdn-node-1.us-east.patchtray.net").is_some());
        assert!(SanitizedRedirectHost::new("patchtray.io").is_some());
        assert!(SanitizedRedirectHost::new("singlelabel").is_some());

        // Uppercase canonicalized to lowercase
        let upper = SanitizedRedirectHost::new("Download.PatchTray.Com").unwrap();
        assert_eq!(upper.as_str(), "download.patchtray.com");

        // Rejections: whitespace, URI parts, invalid boundaries, length
        assert!(SanitizedRedirectHost::new(" download.patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("download.patchtray.com ").is_none());
        assert!(SanitizedRedirectHost::new("https://download.patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("download.patchtray.com/path").is_none());
        assert!(SanitizedRedirectHost::new("download.patchtray.com?query=1").is_none());
        assert!(SanitizedRedirectHost::new("user:pass@download.patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("download.patchtray.com:8080").is_none());
        assert!(SanitizedRedirectHost::new("").is_none());
        assert!(SanitizedRedirectHost::new(".download.patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("download.patchtray.com.").is_none());
        assert!(SanitizedRedirectHost::new("download..patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("-download.patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("download-.patchtray.com").is_none());
        assert!(SanitizedRedirectHost::new("download_patchtray.com").is_none());

        // Label length > 63
        let long_label = format!("{}.com", "a".repeat(64));
        assert!(SanitizedRedirectHost::new(&long_label).is_none());

        // Total length > 253
        let long_host = format!("{}.com", "a".repeat(251));
        assert!(SanitizedRedirectHost::new(&long_host).is_none());

        // Custom Debug must redact host
        let host = SanitizedRedirectHost::new("download.patchtray.com").unwrap();
        let dbg = format!("{host:?}");
        assert!(dbg.contains("[redacted]"));
        assert!(!dbg.contains("download.patchtray.com"));
    }

    #[test]
    fn test_canonical_semver_validation() {
        assert!(CanonicalSemver::parse("1.2.3").is_some());
        assert!(CanonicalSemver::parse("0.0.1").is_some());
        assert!(CanonicalSemver::parse("10.200.3000").is_some());

        // Rejections: prerelease, build, leading zero, whitespace, v-prefix, incomplete
        assert!(CanonicalSemver::parse("1.2.3-beta.1").is_none());
        assert!(CanonicalSemver::parse("1.2.3+build").is_none());
        assert!(CanonicalSemver::parse("01.2.3").is_none());
        assert!(CanonicalSemver::parse("1.02.3").is_none());
        assert!(CanonicalSemver::parse("1.2.03").is_none());
        assert!(CanonicalSemver::parse(" 1.2.3").is_none());
        assert!(CanonicalSemver::parse("1.2.3 ").is_none());
        assert!(CanonicalSemver::parse("v1.2.3").is_none());
        assert!(CanonicalSemver::parse("1.2").is_none());
        assert!(CanonicalSemver::parse("1").is_none());
        assert!(CanonicalSemver::parse("").is_none());
    }

    #[test]
    fn test_structured_log_event_debug_redaction() {
        let event = StructuredLogEvent::LauncherStarted {
            os_build: 19045,
            architecture: Architecture::X86_64,
            exe_sha256: [0xAA; 32],
        };
        let dbg = format!("{event:?}");
        assert!(dbg.contains("[redacted]"));
        assert!(!dbg.contains("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));

        let event = StructuredLogEvent::PayloadApproved {
            version: CanonicalSemver::parse("1.0.0").unwrap(),
            declared_size: 1024,
            sha256: [0xBB; 32],
        };
        let dbg = format!("{event:?}");
        assert!(dbg.contains("[redacted]"));
        assert!(!dbg.contains("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));

        let event = StructuredLogEvent::FeedChecked {
            feed_key_id: FeedKeyId::new("0123456789ABCDEF").unwrap(),
            feed_id: FeedId::new(
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            )
            .unwrap(),
            manifest_version: CanonicalSemver::parse("1.0.0").unwrap(),
        };
        let dbg = format!("{event:?}");
        assert!(dbg.contains("[redacted]"));
        assert!(!dbg.contains("0123456789ABCDEF"));
        assert!(!dbg.contains("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn test_json_logger_lifecycle_and_exact_security() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (_temp_root, logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let test_logs_dir = logs_root.join(format!(
            "test_logs_init_{}",
            generate_secure_random_hex().unwrap()
        ));

        #[cfg(windows)]
        {
            let user_sid = get_current_user_sid_string().unwrap();
            crate::storage::create_secure_directory(&test_logs_dir, &user_sid).unwrap();
        }
        #[cfg(not(windows))]
        {
            std::fs::create_dir_all(&test_logs_dir).unwrap();
        }

        let attempt_id = AttemptId::generate().unwrap();
        let launcher_ver = CanonicalSemver::parse("1.0.0").unwrap();
        let (mut logger, warn) =
            JsonLogger::init_with_dir_for_test(attempt_id, launcher_ver, &test_logs_dir);
        assert!(warn.is_none());

        logger
            .log_event(&StructuredLogEvent::LauncherStarted {
                os_build: 19045,
                architecture: Architecture::X86_64,
                exe_sha256: [0xAA; 32],
            })
            .expect("Log start");

        logger
            .log_event(&StructuredLogEvent::StateTransition {
                from: LauncherState::Idle,
                to: LauncherState::CheckingFeed,
                duration_ms: 42,
            })
            .expect("Log transition");

        logger
            .log_event(&StructuredLogEvent::HandoffInitiated)
            .expect("Log handoff");

        logger
            .log_event(&StructuredLogEvent::Warning {
                code: WarningCode::LogWriteWarning,
            })
            .expect("Log warning");

        logger
            .log_event(&StructuredLogEvent::AttemptTerminal {
                outcome: ExitOutcome::Success,
                diagnostic: None,
            })
            .expect("Log terminal");

        // Verify log file security and sharing while handle is open
        #[cfg(windows)]
        unsafe {
            let entries: Vec<_> = std::fs::read_dir(&test_logs_dir)
                .unwrap()
                .flatten()
                .collect();
            assert_eq!(entries.len(), 1);
            let log_path = entries[0].path();
            let user_sid = get_current_user_sid_string().unwrap();

            // Open log file with FILE_SHARE_READ succeeds
            let log_wide = to_wide_path(&log_path);
            let h_read = CreateFileW(
                log_wide.as_ptr(),
                READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            );
            assert_ne!(h_read, INVALID_HANDLE_VALUE);
            let owned = OwnedHandle::from_raw(h_read);
            let verified = verify_file_handle_security(owned.raw(), &user_sid).unwrap();
            assert!(
                verified,
                "Log file must have verified protected file security"
            );
        }

        drop(logger);

        // Read back written log file
        let entries: Vec<_> = std::fs::read_dir(&test_logs_dir)
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1);

        let content = std::fs::read_to_string(entries[0].path()).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 5);

        assert!(lines[0].contains(r#""schemaVersion":1"#));
        assert!(lines[0].contains(r#""launcherVersion":"1.0.0""#));
        assert!(lines[0].contains(r#""eventType":"launcherStarted""#));
        assert!(lines[0].contains(r#""osBuild":19045"#));
        assert!(lines[0].contains(r#""architecture":"x86_64""#));
        assert!(lines[0].contains(
            r#""exeSha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#
        ));

        assert!(lines[1].contains(r#""eventType":"stateTransition""#));
        assert!(lines[1].contains(r#""durationMs":42"#));

        // Fixed handoff filename verification
        assert!(lines[2].contains(r#""eventType":"handoffInitiated""#));
        assert!(lines[2].contains(r#""payloadFilename":"PatchTraySetup.exe""#));

        // Derived warning code and description verification
        assert!(lines[3].contains(r#""eventType":"warning""#));
        assert!(lines[3].contains(r#""code":"LogWriteWarning""#));
        assert!(lines[3].contains(
            r#""description":"Failed to append structured event line to installer log file.""#
        ));

        // Terminal exit code and outcome verification
        assert!(lines[4].contains(r#""eventType":"attemptTerminal""#));
        assert!(lines[4].contains(r#""outcome":"Success""#));
        assert!(lines[4].contains(r#""exitCode":0"#));

        let _ = std::fs::remove_dir_all(&test_logs_dir);
    }

    #[test]
    fn test_log_retention_successful_count_and_age() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (_temp_root, logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let test_logs_dir = logs_root.join(format!(
            "test_logs_ret_succ_{}",
            generate_secure_random_hex().unwrap()
        ));

        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(windows)]
        crate::storage::create_secure_directory(&test_logs_dir, &user_sid).unwrap();
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_logs_dir).unwrap();

        // Create 15 simulated secure log files with exact launcher log filename pattern
        for i in 0..15 {
            let file_path =
                test_logs_dir.join(format!("installer-20260814-120000-{:08x}.jsonl", i));
            #[cfg(windows)]
            {
                let h = create_secure_file(&file_path, &user_sid, GENERIC_WRITE, FILE_SHARE_READ)
                    .expect("create log file");
                drop(h);
            }
            #[cfg(not(windows))]
            {
                std::fs::write(&file_path, b"test log line\n").unwrap();
            }
        }

        let cleaned = clean_deferred_logs(&test_logs_dir).expect("Clean logs");
        assert_eq!(cleaned, 5); // 15 - 10 = 5 excess files cleaned

        let remaining: Vec<_> = std::fs::read_dir(&test_logs_dir)
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(remaining.len(), 10);

        let _ = std::fs::remove_dir_all(&test_logs_dir);
    }

    #[test]
    fn test_log_retention_insecure_root_fails_zero_deletion() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let test_logs_dir = appdata.join(format!(
                "test_logs_insec_root_{}",
                generate_secure_random_hex().unwrap()
            ));

            // Create directory with insecure DACL (extra Everyone ACE)
            let sddl_extra = format!(
                "D:P(A;OICI;GA;;;{})(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)(A;OICI;GA;;;WD)S:(ML;OICI;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide: Vec<u16> = sddl_extra
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                1,
                &mut p_sd,
                std::ptr::null_mut(),
            );
            let mut sa = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                    as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };
            windows_sys::Win32::Storage::FileSystem::CreateDirectoryW(
                to_wide_path(&test_logs_dir).as_ptr(),
                &mut sa,
            );
            LocalFree(p_sd as _);

            // Create 12 files
            for i in 0..12 {
                let file_path =
                    test_logs_dir.join(format!("installer-20260814-120000-{:08x}.jsonl", i));
                let h = create_secure_file(&file_path, &user_sid, GENERIC_WRITE, FILE_SHARE_READ)
                    .expect("create file");
                drop(h);
            }

            let result = clean_deferred_logs(&test_logs_dir);
            assert_eq!(result.unwrap_err(), WarningCode::LogInitializationFailed);

            // Zero deletion: all 12 files remain
            let remaining: Vec<_> = std::fs::read_dir(&test_logs_dir)
                .unwrap()
                .flatten()
                .collect();
            assert_eq!(remaining.len(), 12);

            let _ = std::fs::remove_dir_all(&test_logs_dir);
        }
    }

    #[test]
    fn test_log_retention_insecure_file_fails_zero_deletion() {
        #[cfg(windows)]
        unsafe {
            let appdata = get_known_folder_local_appdata().unwrap();
            let user_sid = get_current_user_sid_string().unwrap();
            let (_temp_root, logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
            let test_logs_dir = logs_root.join(format!(
                "test_logs_insec_file_{}",
                generate_secure_random_hex().unwrap()
            ));
            crate::storage::create_secure_directory(&test_logs_dir, &user_sid).unwrap();

            // Create 11 secure log files
            for i in 0..11 {
                let file_path =
                    test_logs_dir.join(format!("installer-20260814-120000-{:08x}.jsonl", i));
                let h = create_secure_file(&file_path, &user_sid, GENERIC_WRITE, FILE_SHARE_READ)
                    .expect("create file");
                drop(h);
            }

            // Create 1 insecure log file with extra Everyone ACE
            let insec_path = test_logs_dir.join("installer-20260814-120000-deadbeef.jsonl");
            let sddl_insec = format!(
                "D:P(A;;GA;;;{})(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;WD)S:(ML;;NWNR;;;ME)",
                user_sid
            );
            let mut sddl_wide: Vec<u16> = sddl_insec
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
            windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_wide.as_mut_ptr(),
                1,
                &mut p_sd,
                std::ptr::null_mut(),
            );
            let mut sa = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                    as u32,
                lpSecurityDescriptor: p_sd,
                bInheritHandle: 0,
            };
            let h = windows_sys::Win32::Storage::FileSystem::CreateFileW(
                to_wide_path(&insec_path).as_ptr(),
                GENERIC_WRITE,
                windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ,
                &mut sa,
                windows_sys::Win32::Storage::FileSystem::CREATE_NEW,
                windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(h, INVALID_HANDLE_VALUE);
            windows_sys::Win32::Foundation::CloseHandle(h);
            LocalFree(p_sd as _);

            let result = clean_deferred_logs(&test_logs_dir);
            assert_eq!(result.unwrap_err(), WarningCode::LogInitializationFailed);

            // Zero deletion: all 12 files remain intact
            let remaining: Vec<_> = std::fs::read_dir(&test_logs_dir)
                .unwrap()
                .flatten()
                .collect();
            assert_eq!(remaining.len(), 12);

            let _ = std::fs::remove_dir_all(&test_logs_dir);
        }
    }

    #[test]
    fn test_log_retention_locked_eligible_file_fails_zero_deletion() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (_temp_root, logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let test_logs_dir = logs_root.join(format!(
            "test_logs_locked_{}",
            generate_secure_random_hex().unwrap()
        ));

        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(windows)]
        crate::storage::create_secure_directory(&test_logs_dir, &user_sid).unwrap();
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_logs_dir).unwrap();

        // Create 15 files
        for i in 0..15 {
            let file_path =
                test_logs_dir.join(format!("installer-20260814-120000-{:08x}.jsonl", i));
            #[cfg(windows)]
            {
                let h = create_secure_file(&file_path, &user_sid, GENERIC_WRITE, FILE_SHARE_READ)
                    .expect("create file");
                drop(h);
            }
            #[cfg(not(windows))]
            {
                std::fs::write(&file_path, b"test\n").unwrap();
            }
        }

        // Lock one eligible file exclusively (deny read/write/delete sharing)
        let locked_path = test_logs_dir.join("installer-20260814-120000-00000005.jsonl");
        #[cfg(windows)]
        let lock_handle = {
            let wide = to_wide_path(&locked_path);
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_WRITE,
                    0, // FILE_SHARE_NONE
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(h, INVALID_HANDLE_VALUE);
            unsafe { OwnedHandle::from_raw(h) }
        };

        let result = clean_deferred_logs(&test_logs_dir);
        assert_eq!(result.unwrap_err(), WarningCode::LogInitializationFailed);

        #[cfg(windows)]
        drop(lock_handle);

        // Zero deletion: all 15 files survive
        let remaining: Vec<_> = std::fs::read_dir(&test_logs_dir)
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(remaining.len(), 15);

        let _ = std::fs::remove_dir_all(&test_logs_dir);
    }

    #[test]
    fn test_log_retention_unknown_files_preserved() {
        let appdata = get_known_folder_local_appdata().unwrap();
        let (_temp_root, logs_root) = ensure_secure_storage_roots(&appdata).unwrap();
        let test_logs_dir = logs_root.join(format!(
            "test_logs_unknown_{}",
            generate_secure_random_hex().unwrap()
        ));

        #[cfg(windows)]
        let user_sid = get_current_user_sid_string().unwrap();
        #[cfg(windows)]
        crate::storage::create_secure_directory(&test_logs_dir, &user_sid).unwrap();
        #[cfg(not(windows))]
        std::fs::create_dir_all(&test_logs_dir).unwrap();

        // Create 12 valid log files
        for i in 0..12 {
            let file_path =
                test_logs_dir.join(format!("installer-20260814-120000-{:08x}.jsonl", i));
            #[cfg(windows)]
            {
                let h = create_secure_file(&file_path, &user_sid, GENERIC_WRITE, FILE_SHARE_READ)
                    .expect("create file");
                drop(h);
            }
            #[cfg(not(windows))]
            {
                std::fs::write(&file_path, b"test\n").unwrap();
            }
        }

        // Place unknown foreign files
        let unknown1 = test_logs_dir.join("foreign_notes.txt");
        let unknown2 = test_logs_dir.join("installer-bad-name.jsonl");
        std::fs::write(&unknown1, b"preserve me").unwrap();
        std::fs::write(&unknown2, b"preserve me too").unwrap();

        let cleaned = clean_deferred_logs(&test_logs_dir).expect("Clean logs");
        assert_eq!(cleaned, 2); // 12 - 10 = 2 excess cleaned

        assert!(unknown1.exists(), "foreign_notes.txt must be preserved");
        assert!(
            unknown2.exists(),
            "installer-bad-name.jsonl must be preserved"
        );

        let remaining: Vec<_> = std::fs::read_dir(&test_logs_dir)
            .unwrap()
            .flatten()
            .collect();
        // 10 valid logs + 2 unknown files = 12 files
        assert_eq!(remaining.len(), 12);

        let _ = std::fs::remove_dir_all(&test_logs_dir);
    }
}
