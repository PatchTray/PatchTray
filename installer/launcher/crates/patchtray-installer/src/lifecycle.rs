#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Complete production acquisition lifecycle and policy construction.
//!
//! Orchestrates the offline-verified, memory-hardened Phase 1 acquisition pipeline:
//! single-instance logon session enforcement, deferred storage and log retention cleanup,
//! authenticated feed verification, streamed write/delete-locked payload acquisition,
//! native WinTrust/Authenticode trust validation, atomic starting installer commit,
//! and process execution handoff via `CreateProcessW`.

use std::io::Read;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use patchtray_installer_core::CancellationAvailability;
use patchtray_installer_core::{
    authenticate_feed, clean_deferred_logs, clean_deferred_temp_directories,
    ensure_secure_storage_roots, finalize_verified_payload, get_known_folder_local_appdata,
    parse_and_approve_feed, verify_locked_payload_detailed, AcquisitionError, AttemptId,
    CancellationToken, CanonicalSemver, CleanupSummary, DefaultSleepCollaborator, ExitOutcome,
    FatalErrorCode, FeedEndpoints, FeedId, FeedKeyId, FeedKeyring, JsonLogger, LauncherError,
    LauncherState, LockedPayloadSink, LogPublisherResult, LogVerificationStage, MinisignPublicKey,
    Progress, RedactedDiagnostic, ResponseSink, RollbackStore, RunDirectory, RuntimePolicy,
    StructuredLogEvent, UpdaterKeyring, WarningCode, WinHttpTransport,
};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use crate::generated;
use crate::process::LaunchAttemptBoundary;
use crate::runtime::{validate_runtime_platform, SessionAcquisition};

const STATE_ACTIVE: u8 = 0;
const STATE_CANCEL_WON: u8 = 1;
const STATE_STARTING_COMMITTED: u8 = 2;

/// Concrete lifecycle updates consumed by the native launcher window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LifecycleNotification {
    /// The acquisition lifecycle entered a new state.
    State(LauncherState),
    /// The current operation's progress changed.
    Progress(Progress),
    /// The authenticated payload version and signed byte total were approved.
    PayloadMetadata {
        /// Canonical approved payload version.
        version: String,
        /// Signed payload size in bytes.
        total: u64,
    },
}

/// Shared thread-safe cancellation controller orchestrating cooperative cancellation
/// and atomic commit arbitration for the installer lifecycle.
#[derive(Clone, Debug)]
pub struct LifecycleCancellation {
    token: CancellationToken,
    gate: Arc<AtomicU8>,
}

impl LifecycleCancellation {
    /// Creates a new uncancelled lifecycle cancellation controller in the `Active` state.
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
            gate: Arc::new(AtomicU8::new(STATE_ACTIVE)),
        }
    }

    /// Returns the underlying `CancellationToken` used for network and transport cancellation.
    fn token(&self) -> &CancellationToken {
        &self.token
    }

    /// Requests cancellation of the lifecycle.
    ///
    /// Returns `true` if cancellation was successfully initiated (ACTIVE -> CANCEL_WON),
    /// or `false` if cancellation was already requested or if the lifecycle has already committed
    /// to starting the installer (`STARTING_COMMITTED`), in which case the underlying token is not set.
    pub fn request_cancel(&self) -> bool {
        let prev = self.gate.compare_exchange(
            STATE_ACTIVE,
            STATE_CANCEL_WON,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        match prev {
            Ok(_) => {
                self.token.request_cancel();
                true
            }
            Err(_) => false,
        }
    }

    /// Returns whether cancellation has been requested and won the arbitration gate.
    pub fn is_cancellation_requested(&self) -> bool {
        self.gate.load(Ordering::SeqCst) == STATE_CANCEL_WON
    }

    /// Returns the current cancellation availability based on the arbitration gate state.
    pub fn availability(&self) -> CancellationAvailability {
        if self.gate.load(Ordering::SeqCst) == STATE_ACTIVE {
            CancellationAvailability::Available
        } else {
            CancellationAvailability::Unavailable
        }
    }

    /// Atomically attempts to commit the lifecycle to starting the installer.
    ///
    /// Returns `true` if commit succeeded (ACTIVE -> STARTING_COMMITTED), preventing subsequent cancellation.
    /// Returns `false` if cancellation already won (CANCEL_WON) or if already committed.
    pub(crate) fn try_commit_starting_installer(&self) -> bool {
        self.gate
            .compare_exchange(
                STATE_ACTIVE,
                STATE_STARTING_COMMITTED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }
}

impl Default for LifecycleCancellation {
    fn default() -> Self {
        Self::new()
    }
}

/// Constructs and validates the runtime trust policy and feed endpoints from compiled production constants.
///
/// Returns `Err(FatalErrorCode::CompiledPolicyInconsistency)` (PTI-904) if any compiled constant,
/// key ID, URL format, domain rule, or version schema is invalid or inconsistent.
pub fn build_runtime_policy() -> Result<(RuntimePolicy, FeedEndpoints), FatalErrorCode> {
    let launcher_version = semver::Version::parse(generated::LAUNCHER_VERSION)
        .map_err(|_| FatalErrorCode::CompiledPolicyInconsistency)?;
    let min_app_version = semver::Version::parse(generated::COMPILED_MINIMUM_APP_VERSION)
        .map_err(|_| FatalErrorCode::CompiledPolicyInconsistency)?;

    let feed_active = MinisignPublicKey::new(
        generated::FEED_ACTIVE_KEY.purpose,
        generated::FEED_ACTIVE_KEY.key_id,
        generated::FEED_ACTIVE_KEY.raw_public_key,
    )?;
    let feed_emergency = MinisignPublicKey::new(
        generated::FEED_EMERGENCY_KEY.purpose,
        generated::FEED_EMERGENCY_KEY.key_id,
        generated::FEED_EMERGENCY_KEY.raw_public_key,
    )?;
    let feed_keys = FeedKeyring::new(feed_active, feed_emergency)?;

    let updater_active = MinisignPublicKey::new(
        generated::UPDATER_ACTIVE_KEY.purpose,
        generated::UPDATER_ACTIVE_KEY.key_id,
        generated::UPDATER_ACTIVE_KEY.raw_public_key,
    )?;
    let updater_recovery = MinisignPublicKey::new(
        generated::UPDATER_RECOVERY_KEY.purpose,
        generated::UPDATER_RECOVERY_KEY.key_id,
        generated::UPDATER_RECOVERY_KEY.raw_public_key,
    )?;
    let updater_keys = UpdaterKeyring::new(updater_active, updater_recovery)?;

    let policy = RuntimePolicy::new(
        launcher_version,
        min_app_version,
        generated::PAYLOAD_CAP_BYTES,
        vec![generated::PRODUCTION_DOWNLOAD_HOST.to_string()],
        feed_keys,
        updater_keys,
        92,
        86_400,
    )?;

    let endpoints = FeedEndpoints::new(
        generated::PRODUCTION_MANIFEST_URL,
        generated::PRODUCTION_SIGNATURE_URL,
        &policy,
    )?;

    Ok((policy, endpoints))
}

/// Helper tracking lifecycle state transitions, durations, and structured event logging.
struct LifecycleStateTracker {
    current_state: LauncherState,
    state_start: Instant,
    logger: JsonLogger,
    notifications: Option<Sender<LifecycleNotification>>,
}

impl LifecycleStateTracker {
    fn new(logger: JsonLogger, notifications: Option<Sender<LifecycleNotification>>) -> Self {
        Self {
            current_state: LauncherState::Idle,
            state_start: Instant::now(),
            logger,
            notifications,
        }
    }

    fn transition_to(&mut self, next: LauncherState) {
        if self.current_state == next {
            return;
        }
        debug_assert!(
            self.current_state.can_transition_to(next),
            "Illegal state transition: {:?} -> {:?}",
            self.current_state,
            next
        );
        let duration_ms = self.state_start.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.state_start = Instant::now();
        let from = self.current_state;
        self.current_state = next;
        let _ = self.logger.log_event(&StructuredLogEvent::StateTransition {
            from,
            to: next,
            duration_ms,
        });
        if let Some(notifications) = &self.notifications {
            let _ = notifications.send(LifecycleNotification::State(next));
        }
    }

    fn log_event(&mut self, event: &StructuredLogEvent) {
        let _ = self.logger.log_event(event);
    }

    fn log_warning(&mut self, code: WarningCode) {
        let _ = self.logger.log_event(&StructuredLogEvent::Warning { code });
    }

    fn fail(
        &mut self,
        code: FatalErrorCode,
        diagnostic: Option<RedactedDiagnostic>,
    ) -> LauncherError {
        self.transition_to(LauncherState::Failed);
        let _ = self.logger.log_event(&StructuredLogEvent::AttemptTerminal {
            outcome: ExitOutcome::Failure(code),
            diagnostic: diagnostic.clone(),
        });
        LauncherError::new(code, diagnostic)
    }

    fn cancel(&mut self) -> ExitOutcome {
        if self.current_state == LauncherState::Idle {
            self.transition_to(LauncherState::Cancelled);
        } else if self.current_state != LauncherState::Cancelled {
            if self.current_state != LauncherState::Cancelling {
                self.transition_to(LauncherState::Cancelling);
            }
            self.transition_to(LauncherState::Cancelled);
        }
        let _ = self.logger.log_event(&StructuredLogEvent::AttemptTerminal {
            outcome: ExitOutcome::UserCancelled,
            diagnostic: None,
        });
        ExitOutcome::UserCancelled
    }

    fn succeed(&mut self) -> ExitOutcome {
        self.transition_to(LauncherState::Succeeded);
        let _ = self.logger.log_event(&StructuredLogEvent::AttemptTerminal {
            outcome: ExitOutcome::Success,
            diagnostic: None,
        });
        ExitOutcome::Success
    }
}

struct ProgressReportingSink<'a> {
    inner: &'a mut dyn ResponseSink,
    total: u64,
    notifications: Option<&'a Sender<LifecycleNotification>>,
}

impl ResponseSink for ProgressReportingSink<'_> {
    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), FatalErrorCode> {
        self.inner.write_chunk(chunk)?;
        self.report();
        Ok(())
    }

    fn reset(&mut self) -> Result<(), FatalErrorCode> {
        self.inner.reset()?;
        self.report();
        Ok(())
    }

    fn bytes_written(&self) -> u64 {
        self.inner.bytes_written()
    }
}

impl ProgressReportingSink<'_> {
    fn report(&self) {
        if let Some(notifications) = self.notifications {
            let _ = notifications.send(LifecycleNotification::Progress(Progress::Bounded {
                current: self.inner.bytes_written(),
                total: self.total,
            }));
        }
    }
}

/// Computes the SHA-256 digest of a file in bounded streaming form.
fn compute_file_sha256(path: &std::path::Path) -> Result<[u8; 32], FatalErrorCode> {
    let mut file =
        std::fs::File::open(path).map_err(|_| FatalErrorCode::LauncherExecutableHashFailed)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(_) => return Err(FatalErrorCode::LauncherExecutableHashFailed),
        }
    }
    Ok(hasher.finalize().into())
}

/// Computes the SHA-256 digest of the running launcher executable.
fn compute_current_exe_sha256() -> Result<[u8; 32], FatalErrorCode> {
    let current_exe =
        std::env::current_exe().map_err(|_| FatalErrorCode::LauncherExecutableHashFailed)?;
    compute_file_sha256(&current_exe)
}

/// Executes the full synchronous production acquisition and launch lifecycle with a default cancellation controller.
///
/// Enforces single-instance acquisition, platform prerequisites, storage initialization and cleanup,
/// feed authentication, payload download and verification, atomic rollback commit, and verified handoff.
pub fn run_production_lifecycle() -> Result<ExitOutcome, LauncherError> {
    let cancellation = LifecycleCancellation::new();
    run_production_lifecycle_with_cancellation(cancellation)
}

/// Executes the full synchronous production acquisition and launch lifecycle with the provided cancellation controller.
pub fn run_production_lifecycle_with_cancellation(
    cancellation: LifecycleCancellation,
) -> Result<ExitOutcome, LauncherError> {
    let (logger, boundary) = initialize_attempt()?;

    let session_guard = match SessionAcquisition::acquire() {
        Ok(SessionAcquisition::Acquired(guard)) => guard,
        Ok(SessionAcquisition::AlreadyRunning) => {
            let mut logger = logger;
            let _ = logger.log_event(&StructuredLogEvent::AttemptTerminal {
                outcome: ExitOutcome::SecondInstanceActivated,
                diagnostic: None,
            });
            return Ok(ExitOutcome::SecondInstanceActivated);
        }
        Err(e) => {
            let mut logger = logger;
            let _ = logger.log_event(&StructuredLogEvent::AttemptTerminal {
                outcome: ExitOutcome::Failure(e),
                diagnostic: None,
            });
            return Err(LauncherError::from_code(e));
        }
    };

    let cancellation_worker = cancellation.clone();
    let builder = std::thread::Builder::new().name("patchtray-acquisition-worker".to_string());
    let handle = builder
        .spawn(move || run_acquisition_worker(logger, cancellation_worker, boundary, None))
        .map_err(|_| LauncherError::from_code(FatalErrorCode::AcquisitionWorkerFailed))?;

    let result = handle
        .join()
        .map_err(|_| LauncherError::from_code(FatalErrorCode::AcquisitionWorkerFailed))?;

    drop(session_guard);

    result
}

/// Runs one fully fresh production attempt on the calling worker thread after the UI thread has
/// acquired and retained the session mutex.
pub(crate) fn run_production_attempt_with_notifications(
    cancellation: LifecycleCancellation,
    notifications: Sender<LifecycleNotification>,
) -> Result<ExitOutcome, LauncherError> {
    let (logger, boundary) = initialize_attempt()?;
    run_acquisition_worker(logger, cancellation, boundary, Some(notifications))
}

fn initialize_attempt() -> Result<(JsonLogger, LaunchAttemptBoundary), LauncherError> {
    let attempt_id = AttemptId::generate().map_err(LauncherError::from_code)?;

    let launcher_version = CanonicalSemver::parse(generated::LAUNCHER_VERSION)
        .ok_or_else(|| LauncherError::from_code(FatalErrorCode::CompiledPolicyInconsistency))?;

    let (mut logger, maybe_init_warning) = JsonLogger::init(attempt_id, launcher_version);

    if let Some(warn) = maybe_init_warning {
        let _ = logger.log_event(&StructuredLogEvent::Warning { code: warn });
    }

    let platform = match validate_runtime_platform(generated::MINIMUM_WINDOWS_BUILD) {
        Ok(p) => p,
        Err(e) => {
            let _ = logger.log_event(&StructuredLogEvent::AttemptTerminal {
                outcome: ExitOutcome::Failure(e),
                diagnostic: None,
            });
            return Err(LauncherError::from_code(e));
        }
    };

    let exe_sha256 = match compute_current_exe_sha256() {
        Ok(hash) => hash,
        Err(e) => {
            let _ = logger.log_event(&StructuredLogEvent::AttemptTerminal {
                outcome: ExitOutcome::Failure(e),
                diagnostic: None,
            });
            return Err(LauncherError::from_code(e));
        }
    };

    let _ = logger.log_event(&StructuredLogEvent::LauncherStarted {
        os_build: platform.os_build(),
        architecture: patchtray_installer_core::logging::Architecture::X86_64,
        exe_sha256,
    });

    let boundary = LaunchAttemptBoundary::new(attempt_id);
    Ok((logger, boundary))
}

fn run_acquisition_worker(
    logger: JsonLogger,
    cancellation: LifecycleCancellation,
    boundary: LaunchAttemptBoundary,
    notifications: Option<Sender<LifecycleNotification>>,
) -> Result<ExitOutcome, LauncherError> {
    let mut tracker = LifecycleStateTracker::new(logger, notifications);

    // Initial check: if cancelled before worker execution, abort immediately in Idle state
    if cancellation.is_cancellation_requested() {
        return Ok(tracker.cancel());
    }

    // 1. Worker storage cleanup
    let appdata_opt = get_known_folder_local_appdata().ok();
    if let Some(appdata) = appdata_opt.as_ref() {
        if let Ok((temp_root, logs_root)) = ensure_secure_storage_roots(appdata) {
            let summary =
                clean_deferred_temp_directories(&temp_root, Duration::from_secs(7 * 86_400))
                    .unwrap_or_else(|_| {
                        tracker.log_warning(WarningCode::DeferredCleanupWarning);
                        CleanupSummary {
                            cleaned_dirs: 0,
                            retained_dirs: 0,
                            warnings: vec![],
                        }
                    });
            for w in &summary.warnings {
                tracker.log_warning(*w);
            }

            let logs_cleaned = match clean_deferred_logs(&logs_root) {
                Ok(cnt) => cnt,
                Err(w) => {
                    tracker.log_warning(w);
                    0
                }
            };

            tracker.log_event(&StructuredLogEvent::CleanupCompleted {
                temp_cleaned_count: summary.cleaned_dirs,
                temp_retained_count: summary.retained_dirs,
                logs_cleaned_count: logs_cleaned,
            });
        } else {
            tracker.log_warning(WarningCode::DeferredCleanupWarning);
        }
    } else {
        tracker.log_warning(WarningCode::DeferredCleanupWarning);
    }

    if cancellation.is_cancellation_requested() {
        return Ok(tracker.cancel());
    }

    // 2. Construct runtime policy and feed endpoints
    let (policy, endpoints) = match build_runtime_policy() {
        Ok(pair) => pair,
        Err(e) => return Err(tracker.fail(e, None)),
    };

    // 3. Rollback store snapshot under cross-session mutex
    let rollback_store = RollbackStore::production();
    let rollback_snapshot = match rollback_store.read_guarded_snapshot() {
        Ok(s) => s,
        Err(e) => return Err(tracker.fail(e, None)),
    };

    if let Some(warn) = rollback_snapshot.warning() {
        tracker.log_warning(warn);
    }

    let initial_rollback_max = rollback_snapshot.max_version();

    if cancellation.is_cancellation_requested() {
        return Ok(tracker.cancel());
    }

    // 4. Transport and cancellation primitives
    let sleep_collaborator = DefaultSleepCollaborator;
    let transport = WinHttpTransport::new(policy.launcher_version());

    // 5. Feed checking stage
    tracker.transition_to(LauncherState::CheckingFeed);

    let raw_feed = match patchtray_installer_core::fetch_feed_pair(
        &transport,
        &endpoints,
        &policy,
        cancellation.token(),
        &sleep_collaborator,
    ) {
        Ok(feed) => feed,
        Err(AcquisitionError::Cancelled) => return Ok(tracker.cancel()),
        Err(AcquisitionError::Fatal(e)) => return Err(tracker.fail(e, None)),
    };

    if cancellation.is_cancellation_requested() {
        return Ok(tracker.cancel());
    }

    let authenticated_feed = match authenticate_feed(raw_feed, &policy, OffsetDateTime::now_utc()) {
        Ok(auth) => auth,
        Err(e) => return Err(tracker.fail(e, None)),
    };

    let approved_payload =
        match parse_and_approve_feed(authenticated_feed, &policy, initial_rollback_max) {
            Ok(app) => app,
            Err(e) => return Err(tracker.fail(e, None)),
        };

    let feed_key_id = match FeedKeyId::new(approved_payload.feed_key_id()) {
        Some(k) => k,
        None => return Err(tracker.fail(FatalErrorCode::FeedSignatureEnvelopeInvalid, None)),
    };
    let feed_id = match FeedId::new(approved_payload.feed_id()) {
        Some(f) => f,
        None => return Err(tracker.fail(FatalErrorCode::FeedIdHeaderInvalid, None)),
    };
    let manifest_version = match CanonicalSemver::from_version(approved_payload.version()) {
        Some(v) => v,
        None => return Err(tracker.fail(FatalErrorCode::FeedManifestSchemaInvalid, None)),
    };

    tracker.log_event(&StructuredLogEvent::FeedChecked {
        feed_key_id,
        feed_id,
        manifest_version: manifest_version.clone(),
    });

    tracker.log_event(&StructuredLogEvent::PayloadApproved {
        version: manifest_version,
        declared_size: approved_payload.size(),
        sha256: *approved_payload.sha256_bytes(),
    });
    if let Some(notifications) = &tracker.notifications {
        let _ = notifications.send(LifecycleNotification::PayloadMetadata {
            version: approved_payload.version().to_string(),
            total: approved_payload.size(),
        });
    }

    if cancellation.is_cancellation_requested() {
        return Ok(tracker.cancel());
    }

    // 6. Payload downloading stage
    tracker.transition_to(LauncherState::DownloadingPayload);
    if let Some(notifications) = &tracker.notifications {
        let _ = notifications.send(LifecycleNotification::Progress(Progress::Bounded {
            current: 0,
            total: approved_payload.size(),
        }));
    }

    let appdata = match get_known_folder_local_appdata() {
        Ok(a) => a,
        Err(e) => return Err(tracker.fail(e, None)),
    };
    let (temp_root, _logs_root) = match ensure_secure_storage_roots(&appdata) {
        Ok(roots) => roots,
        Err(e) => return Err(tracker.fail(e, None)),
    };
    let mut run_dir = match RunDirectory::create_in_temp_root(&temp_root) {
        Ok(rd) => rd,
        Err(e) => return Err(tracker.fail(e, None)),
    };
    run_dir.arm_failure_cleanup();

    let mut payload_sink = match LockedPayloadSink::create(&run_dir, approved_payload.size()) {
        Ok(sink) => sink,
        Err(e) => return Err(tracker.fail(e, None)),
    };

    let mut progress_sink = ProgressReportingSink {
        inner: &mut payload_sink,
        total: approved_payload.size(),
        notifications: tracker.notifications.as_ref(),
    };
    if let Err(err) = patchtray_installer_core::fetch_payload(
        &transport,
        &approved_payload,
        &policy,
        &mut progress_sink,
        cancellation.token(),
        &sleep_collaborator,
    ) {
        match err {
            AcquisitionError::Cancelled => return Ok(tracker.cancel()),
            AcquisitionError::Fatal(e) => return Err(tracker.fail(e, None)),
        }
    }

    if cancellation.is_cancellation_requested() {
        return Ok(tracker.cancel());
    }

    let locked_payload = match payload_sink.finalize(&approved_payload) {
        Ok(lp) => lp,
        Err(e) => return Err(tracker.fail(e, None)),
    };

    if cancellation.is_cancellation_requested() {
        drop(locked_payload);
        return Ok(tracker.cancel());
    }

    // 7. Payload verification stage
    tracker.transition_to(LauncherState::VerifyingPayload);

    let verification_result = verify_locked_payload_detailed(
        locked_payload,
        policy.updater_keys(),
        generated::DURABLE_IDENTITY_EKU,
    );

    // Cancellation must win over an eventual trust error/result if it won gate while trust was blocking;
    // drop any candidate before returning cancellation.
    if cancellation.is_cancellation_requested() {
        if let Ok(candidate) = verification_result {
            drop(candidate);
        }
        return Ok(tracker.cancel());
    }

    let verified_candidate = match verification_result {
        Ok(cand) => {
            tracker.log_event(&StructuredLogEvent::VerificationStage {
                stage: LogVerificationStage::UpdaterSignature,
                success: true,
                os_error_code: None,
            });
            tracker.log_event(&StructuredLogEvent::VerificationStage {
                stage: LogVerificationStage::Authenticode,
                success: true,
                os_error_code: None,
            });
            tracker.log_event(&StructuredLogEvent::VerificationStage {
                stage: LogVerificationStage::DurableEku,
                success: true,
                os_error_code: None,
            });
            tracker.log_event(&StructuredLogEvent::VerificationStage {
                stage: LogVerificationStage::ProductVersion,
                success: true,
                os_error_code: None,
            });
            tracker.log_event(&StructuredLogEvent::PublisherVerified {
                result: LogPublisherResult::Matched,
                durable_eku_matched: true,
            });
            cand
        }
        Err(err) => {
            let code = err.code();
            let os_err = err.os_error_code();
            match code {
                FatalErrorCode::PayloadUpdaterSignatureInvalid => {
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::UpdaterSignature,
                        success: false,
                        os_error_code: None,
                    });
                }
                FatalErrorCode::AuthenticodeVerificationFailed => {
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::UpdaterSignature,
                        success: true,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::Authenticode,
                        success: false,
                        os_error_code: os_err,
                    });
                }
                FatalErrorCode::PublisherIdentityMismatch => {
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::UpdaterSignature,
                        success: true,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::Authenticode,
                        success: true,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::DurableEku,
                        success: false,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::PublisherVerified {
                        result: LogPublisherResult::Mismatched,
                        durable_eku_matched: false,
                    });
                }
                FatalErrorCode::PayloadAppVersionUnsupported => {
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::UpdaterSignature,
                        success: true,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::Authenticode,
                        success: true,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::DurableEku,
                        success: true,
                        os_error_code: None,
                    });
                    tracker.log_event(&StructuredLogEvent::PublisherVerified {
                        result: LogPublisherResult::Matched,
                        durable_eku_matched: true,
                    });
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::ProductVersion,
                        success: false,
                        os_error_code: None,
                    });
                }
                _ => {
                    tracker.log_event(&StructuredLogEvent::VerificationStage {
                        stage: LogVerificationStage::UpdaterSignature,
                        success: false,
                        os_error_code: None,
                    });
                }
            }
            return Err(tracker.fail(code, None));
        }
    };

    // 8. Starting installer commit stage: arbitration gate
    if !cancellation.try_commit_starting_installer() {
        drop(verified_candidate);
        return Ok(tracker.cancel());
    }

    tracker.transition_to(LauncherState::StartingInstaller);

    let (verified_payload, warnings) =
        match finalize_verified_payload(verified_candidate, &rollback_store) {
            Ok(outcome) => outcome.into_parts(),
            Err(e) => return Err(tracker.fail(e, None)),
        };

    for warn in warnings {
        tracker.log_warning(warn);
    }

    // 9. Verified execution launch handoff
    tracker.log_event(&StructuredLogEvent::HandoffInitiated);

    match boundary.launch_verified_payload(verified_payload) {
        Ok(_proc) => {
            run_dir.retain_after_successful_handoff();
            Ok(tracker.succeed())
        }
        Err(err) => {
            let code = err.code();
            let diag = err.diagnostic().cloned();
            Err(tracker.fail(code, diag))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn test_build_runtime_policy_exact() {
        let (policy, endpoints) =
            build_runtime_policy().expect("Production runtime policy construction must succeed");

        assert_eq!(policy.launcher_version().to_string(), "1.0.0");
        assert_eq!(policy.compiled_minimum_app_version().to_string(), "0.5.6");
        assert_eq!(policy.payload_cap_bytes(), 500_000_000);
        assert_eq!(
            policy.allowed_delivery_hosts(),
            &["download.patchtray.io".to_string()]
        );
        assert_eq!(policy.max_feed_lifetime_days(), 92);
        assert_eq!(policy.clock_skew_tolerance_seconds(), 86_400);

        assert_eq!(
            endpoints.manifest_url().as_str(),
            "https://download.patchtray.io/installer/v1/manifest.json"
        );
        assert_eq!(
            endpoints.signature_url().as_str(),
            "https://download.patchtray.io/installer/v1/manifest.json.sig"
        );

        let feed_active = policy
            .feed_keys()
            .get_by_id(generated::FEED_ACTIVE_KEY.key_id)
            .expect("Active feed key must be registered");
        assert_eq!(feed_active.purpose(), "launcher-feed-active");

        let updater_active = policy
            .updater_keys()
            .get_by_id(generated::UPDATER_ACTIVE_KEY.key_id)
            .expect("Active updater key must be registered");
        assert_eq!(updater_active.purpose(), "updater-active");
    }

    #[test]
    fn test_no_staging_substrings_in_production_policy() {
        let (policy, endpoints) = build_runtime_policy().unwrap();
        for host in policy.allowed_delivery_hosts() {
            assert!(!host.contains("staging"));
            assert!(!host.contains("r2S3"));
            assert!(!host.contains("cloudflarestorage"));
        }
        assert!(!endpoints.manifest_url().as_str().contains("staging"));
        assert!(!endpoints.signature_url().as_str().contains("staging"));
    }

    #[test]
    fn test_lifecycle_state_tracker_transitions_and_completion() {
        let attempt_id = AttemptId::generate().unwrap();
        let ver = CanonicalSemver::parse("1.0.0").unwrap();
        let logger = JsonLogger::disabled(attempt_id, ver);
        let mut tracker = LifecycleStateTracker::new(logger, None);

        assert_eq!(tracker.current_state, LauncherState::Idle);

        tracker.transition_to(LauncherState::CheckingFeed);
        assert_eq!(tracker.current_state, LauncherState::CheckingFeed);

        tracker.transition_to(LauncherState::DownloadingPayload);
        assert_eq!(tracker.current_state, LauncherState::DownloadingPayload);

        tracker.transition_to(LauncherState::VerifyingPayload);
        assert_eq!(tracker.current_state, LauncherState::VerifyingPayload);

        tracker.transition_to(LauncherState::StartingInstaller);
        assert_eq!(tracker.current_state, LauncherState::StartingInstaller);

        let outcome = tracker.succeed();
        assert_eq!(outcome, ExitOutcome::Success);
        assert_eq!(tracker.current_state, LauncherState::Succeeded);
    }

    #[test]
    fn test_lifecycle_notifications_and_bounded_progress() {
        let attempt_id = AttemptId::generate().unwrap();
        let ver = CanonicalSemver::parse("1.0.0").unwrap();
        let logger = JsonLogger::disabled(attempt_id, ver);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut tracker = LifecycleStateTracker::new(logger, Some(tx.clone()));

        tracker.transition_to(LauncherState::CheckingFeed);
        assert_eq!(
            rx.recv().unwrap(),
            LifecycleNotification::State(LauncherState::CheckingFeed)
        );

        let mut inner = patchtray_installer_core::InMemorySink::new(
            8,
            FatalErrorCode::PayloadStorageWriteFailed,
        );
        let mut sink = ProgressReportingSink {
            inner: &mut inner,
            total: 4,
            notifications: Some(&tx),
        };
        sink.write_chunk(b"ab").unwrap();
        sink.write_chunk(b"cd").unwrap();
        sink.reset().unwrap();

        assert_eq!(
            rx.recv().unwrap(),
            LifecycleNotification::Progress(Progress::Bounded {
                current: 2,
                total: 4
            })
        );
        assert_eq!(
            rx.recv().unwrap(),
            LifecycleNotification::Progress(Progress::Bounded {
                current: 4,
                total: 4
            })
        );
        assert_eq!(
            rx.recv().unwrap(),
            LifecycleNotification::Progress(Progress::Bounded {
                current: 0,
                total: 4
            })
        );
    }

    #[test]
    fn test_lifecycle_state_tracker_cancellation() {
        let attempt_id = AttemptId::generate().unwrap();
        let ver = CanonicalSemver::parse("1.0.0").unwrap();
        let logger = JsonLogger::disabled(attempt_id, ver);
        let mut tracker = LifecycleStateTracker::new(logger, None);

        tracker.transition_to(LauncherState::CheckingFeed);
        let outcome = tracker.cancel();
        assert_eq!(outcome, ExitOutcome::UserCancelled);
        assert_eq!(tracker.current_state, LauncherState::Cancelled);
    }

    #[test]
    fn test_lifecycle_state_tracker_cancel_from_idle() {
        let attempt_id = AttemptId::generate().unwrap();
        let ver = CanonicalSemver::parse("1.0.0").unwrap();
        let logger = JsonLogger::disabled(attempt_id, ver);
        let mut tracker = LifecycleStateTracker::new(logger, None);

        assert_eq!(tracker.current_state, LauncherState::Idle);
        let outcome = tracker.cancel();
        assert_eq!(outcome, ExitOutcome::UserCancelled);
        assert_eq!(tracker.current_state, LauncherState::Cancelled);
    }

    #[test]
    fn test_lifecycle_state_tracker_cancel_from_active_stages() {
        let stages = [
            LauncherState::CheckingFeed,
            LauncherState::DownloadingPayload,
            LauncherState::VerifyingPayload,
        ];

        for stage in stages {
            let attempt_id = AttemptId::generate().unwrap();
            let ver = CanonicalSemver::parse("1.0.0").unwrap();
            let logger = JsonLogger::disabled(attempt_id, ver);
            let mut tracker = LifecycleStateTracker::new(logger, None);

            match stage {
                LauncherState::CheckingFeed => {
                    tracker.transition_to(LauncherState::CheckingFeed);
                }
                LauncherState::DownloadingPayload => {
                    tracker.transition_to(LauncherState::CheckingFeed);
                    tracker.transition_to(LauncherState::DownloadingPayload);
                }
                LauncherState::VerifyingPayload => {
                    tracker.transition_to(LauncherState::CheckingFeed);
                    tracker.transition_to(LauncherState::DownloadingPayload);
                    tracker.transition_to(LauncherState::VerifyingPayload);
                }
                _ => {}
            }

            let outcome = tracker.cancel();
            assert_eq!(outcome, ExitOutcome::UserCancelled);
            assert_eq!(tracker.current_state, LauncherState::Cancelled);
        }
    }

    #[test]
    fn test_lifecycle_state_tracker_failure() {
        let attempt_id = AttemptId::generate().unwrap();
        let ver = CanonicalSemver::parse("1.0.0").unwrap();
        let logger = JsonLogger::disabled(attempt_id, ver);
        let mut tracker = LifecycleStateTracker::new(logger, None);

        tracker.transition_to(LauncherState::CheckingFeed);
        tracker.transition_to(LauncherState::DownloadingPayload);
        let err = tracker.fail(FatalErrorCode::PayloadSizeMismatch, None);
        assert_eq!(err.code(), FatalErrorCode::PayloadSizeMismatch);
        assert_eq!(tracker.current_state, LauncherState::Failed);
    }

    #[test]
    fn test_cancel_before_worker_returns_user_cancelled_immediately() {
        let attempt_id = AttemptId::generate().unwrap();
        let ver = CanonicalSemver::parse("1.0.0").unwrap();
        let logger = JsonLogger::disabled(attempt_id, ver);

        let cancellation = LifecycleCancellation::new();
        assert_eq!(
            cancellation.availability(),
            CancellationAvailability::Available
        );

        let won = cancellation.request_cancel();
        assert!(won);
        assert!(cancellation.is_cancellation_requested());
        assert_eq!(
            cancellation.availability(),
            CancellationAvailability::Unavailable
        );

        let boundary = LaunchAttemptBoundary::new(attempt_id);
        let outcome =
            run_acquisition_worker(logger, cancellation, boundary, None).expect("Worker execution");
        assert_eq!(outcome, ExitOutcome::UserCancelled);
    }

    #[test]
    fn test_repeated_two_thread_barrier_race_proves_mutual_exclusion() {
        for _ in 0..100 {
            let cancellation = LifecycleCancellation::new();
            let barrier = Arc::new(Barrier::new(2));

            let cancel_clone = cancellation.clone();
            let barrier_t1 = Arc::clone(&barrier);
            let t1 = std::thread::spawn(move || {
                barrier_t1.wait();
                cancel_clone.request_cancel()
            });

            let commit_clone = cancellation.clone();
            let barrier_t2 = Arc::clone(&barrier);
            let t2 = std::thread::spawn(move || {
                barrier_t2.wait();
                commit_clone.try_commit_starting_installer()
            });

            let cancel_won = t1.join().expect("t1 join");
            let commit_won = t2.join().expect("t2 join");

            // Exactly one must win!
            assert!(
                cancel_won ^ commit_won,
                "Exactly one of cancel or commit must win the CAS gate"
            );

            assert_eq!(
                cancellation.availability(),
                CancellationAvailability::Unavailable
            );

            if cancel_won {
                assert!(cancellation.is_cancellation_requested());
                assert!(cancellation.token().is_cancelled());
            } else {
                assert!(!cancellation.is_cancellation_requested());
                assert!(!cancellation.token().is_cancelled());
            }
        }
    }

    #[test]
    fn test_cancel_after_commit_returns_false_and_token_remains_unset() {
        let cancellation = LifecycleCancellation::new();
        assert_eq!(
            cancellation.availability(),
            CancellationAvailability::Available
        );

        let committed = cancellation.try_commit_starting_installer();
        assert!(committed);
        assert_eq!(
            cancellation.availability(),
            CancellationAvailability::Unavailable
        );

        let cancel_attempt = cancellation.request_cancel();
        assert!(!cancel_attempt);
        assert!(!cancellation.is_cancellation_requested());
        assert!(!cancellation.token().is_cancelled());
    }

    #[test]
    fn test_cancellation_after_simulated_blocking_completion_wins_before_commit() {
        let cancellation = LifecycleCancellation::new();

        // Simulate verification stage completing while cancellation is requested concurrently
        assert_eq!(
            cancellation.availability(),
            CancellationAvailability::Available
        );
        let cancel_won = cancellation.request_cancel();
        assert!(cancel_won);
        assert!(cancellation.is_cancellation_requested());

        // Attempting commit must fail because cancellation already won
        let commit_result = cancellation.try_commit_starting_installer();
        assert!(!commit_result);
    }

    #[test]
    fn test_compute_current_exe_sha256_populates_valid_digest() {
        let digest = compute_current_exe_sha256().expect("current executable hash");
        assert_ne!(digest, [0u8; 32]);
    }

    #[test]
    fn test_compute_file_sha256_fails_closed_for_missing_file() {
        let missing = std::env::temp_dir().join(format!(
            "patchtray-missing-executable-{}.exe",
            patchtray_installer_core::generate_secure_random_hex().unwrap()
        ));
        assert_eq!(
            compute_file_sha256(&missing),
            Err(FatalErrorCode::LauncherExecutableHashFailed)
        );
    }
}
