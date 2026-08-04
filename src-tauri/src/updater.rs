use crate::shutdown;
use crate::state::{ApplicationLifecycle, EngineState};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

const SENTINEL_FILE_NAME: &str = "update-state.json";
const SENTINEL_LOCK_FILE_NAME: &str = "update-state.lock";
const SENTINEL_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const HEALTH_CHECK_DELAY: Duration = Duration::from_secs(5);
const MAX_FAILED_TARGET_BOOTS: u32 = 3;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSentinelPhase {
    AwaitingUpdatedBoot,
    BootingTarget,
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateSentinel {
    pub source_version: String,
    pub target_version: String,
    pub phase: UpdateSentinelPhase,
    pub attempt_count: u32,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_boot_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct StartupStatus {
    pub running_version: String,
    pub recovery_mode: bool,
    pub recovery_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<UpdateSentinelPhase>,
    pub attempt_count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl StartupStatus {
    pub(crate) fn normal(running_version: impl Into<String>) -> Self {
        Self {
            running_version: running_version.into(),
            recovery_mode: false,
            recovery_required: false,
            source_version: None,
            target_version: None,
            phase: None,
            attempt_count: 0,
            message: None,
        }
    }

    fn from_sentinel(
        running_version: &str,
        sentinel: &UpdateSentinel,
        recovery_mode: bool,
        message: String,
    ) -> Self {
        Self {
            running_version: running_version.to_string(),
            recovery_mode,
            // Attempts 1–3 are health-check-in-progress and may clear normally.
            // Recovery becomes required only on the next startup after three
            // prior failed target boots (attempt_count > MAX_FAILED_TARGET_BOOTS).
            recovery_required: recovery_mode && sentinel.attempt_count > MAX_FAILED_TARGET_BOOTS,
            source_version: Some(sentinel.source_version.clone()),
            target_version: Some(sentinel.target_version.clone()),
            phase: Some(sentinel.phase.clone()),
            attempt_count: sentinel.attempt_count,
            message: Some(message),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateCheckResult {
    pub available: bool,
    pub current_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStatusPhase {
    Checking,
    Available,
    UpToDate,
    Downloading,
    Verifying,
    Preparing,
    Installing,
    Error,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateStatusPayload {
    pub phase: UpdateStatusPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl UpdateStatusPayload {
    fn phase(phase: UpdateStatusPhase, version: Option<String>) -> Self {
        Self {
            phase,
            version,
            downloaded_bytes: None,
            total_bytes: None,
            error: None,
        }
    }

    fn error(version: Option<String>, error: impl Into<String>) -> Self {
        Self {
            phase: UpdateStatusPhase::Error,
            version,
            downloaded_bytes: None,
            total_bytes: None,
            error: Some(error.into()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SentinelStore {
    path: PathBuf,
    lock_path: PathBuf,
}

impl SentinelStore {
    pub fn new(app_local_data_dir: &Path) -> Self {
        Self {
            path: app_local_data_dir.join(SENTINEL_FILE_NAME),
            lock_path: app_local_data_dir.join(SENTINEL_LOCK_FILE_NAME),
        }
    }

    fn with_exclusive_lock<T>(
        &self,
        operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let lock_file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&self.lock_path)
            .map_err(|error| error.to_string())?;
        lock_file
            .lock_exclusive()
            .map_err(|error| error.to_string())?;
        let result = operation();
        let unlock_result = FileExt::unlock(&lock_file).map_err(|error| error.to_string());
        match (result, unlock_result) {
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
            (Ok(value), Ok(())) => Ok(value),
        }
    }

    fn read_unlocked(&self) -> Result<Option<UpdateSentinel>, String> {
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        serde_json::from_str(&raw)
            .map(Some)
            .map_err(|error| format!("invalid update sentinel: {error}"))
    }

    fn write_unlocked(&self, sentinel: &UpdateSentinel) -> Result<(), String> {
        let parent = self
            .path
            .parent()
            .ok_or("update sentinel path has no parent directory")?;
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        serde_json::to_writer_pretty(&mut temporary, sentinel)
            .map_err(|error| error.to_string())?;
        temporary
            .write_all(b"\n")
            .map_err(|error| error.to_string())?;
        temporary.flush().map_err(|error| error.to_string())?;
        temporary
            .as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        temporary
            .persist(&self.path)
            .map_err(|error| error.error.to_string())?;
        Ok(())
    }

    fn remove_unlocked(&self) -> Result<(), String> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn record_verified_download(
        &self,
        source_version: &str,
        target_version: &str,
        now: u64,
    ) -> Result<(), String> {
        self.with_exclusive_lock(|| {
            self.write_unlocked(&UpdateSentinel {
                source_version: source_version.to_string(),
                target_version: target_version.to_string(),
                phase: UpdateSentinelPhase::AwaitingUpdatedBoot,
                attempt_count: 0,
                created_at: now,
                updated_at: now,
                last_boot_at: None,
                last_error: None,
            })
        })
    }

    pub fn mark_interrupted(&self, message: &str, now: u64) -> Result<(), String> {
        self.with_exclusive_lock(|| {
            let Some(mut sentinel) = self.read_unlocked()? else {
                return Err("cannot mark a missing update sentinel as interrupted".into());
            };
            sentinel.phase = UpdateSentinelPhase::Interrupted;
            sentinel.updated_at = now;
            sentinel.last_error = Some(message.to_string());
            self.write_unlocked(&sentinel)
        })
    }

    pub fn evaluate_startup(
        &self,
        running_version: &str,
        now: u64,
    ) -> Result<StartupStatus, String> {
        self.with_exclusive_lock(|| {
            let Some(mut sentinel) = self.read_unlocked()? else {
                return Ok(StartupStatus::normal(running_version));
            };

            if now.saturating_sub(sentinel.updated_at) > SENTINEL_MAX_AGE_SECS {
                self.remove_unlocked()?;
                return Ok(StartupStatus::normal(running_version));
            }

            if running_version == sentinel.target_version {
                sentinel.attempt_count = sentinel.attempt_count.saturating_add(1);
                sentinel.phase = UpdateSentinelPhase::BootingTarget;
                sentinel.updated_at = now;
                sentinel.last_boot_at = Some(now);
                sentinel.last_error = None;
                self.write_unlocked(&sentinel)?;
                let message = if sentinel.attempt_count > MAX_FAILED_TARGET_BOOTS {
                    format!(
                        "PatchTray {} failed to complete startup {} times. Recovery mode remains active until you retry normal mode.",
                        sentinel.target_version, sentinel.attempt_count
                    )
                } else {
                    format!(
                        "PatchTray {} is completing a five-second post-update health check.",
                        sentinel.target_version
                    )
                };
                return Ok(StartupStatus::from_sentinel(
                    running_version,
                    &sentinel,
                    true,
                    message,
                ));
            }

            if running_version == sentinel.source_version {
                if sentinel.phase != UpdateSentinelPhase::Interrupted {
                    sentinel.phase = UpdateSentinelPhase::Interrupted;
                    sentinel.updated_at = now;
                    sentinel.last_error = Some(format!(
                        "The installer did not replace PatchTray {} with {}.",
                        sentinel.source_version, sentinel.target_version
                    ));
                    self.write_unlocked(&sentinel)?;
                }
                let message = sentinel.last_error.clone().unwrap_or_else(|| {
                    format!(
                        "The update from {} to {} was interrupted.",
                        sentinel.source_version, sentinel.target_version
                    )
                });
                return Ok(StartupStatus::from_sentinel(
                    running_version,
                    &sentinel,
                    false,
                    message,
                ));
            }

            // A sentinel for an unrelated version must never gate this binary.
            self.remove_unlocked()?;
            Ok(StartupStatus::normal(running_version))
        })
    }

    pub fn confirm_healthy_target(&self, target_version: &str) -> Result<bool, String> {
        self.with_exclusive_lock(|| {
            let Some(sentinel) = self.read_unlocked()? else {
                return Ok(false);
            };
            if sentinel.target_version != target_version
                || sentinel.phase != UpdateSentinelPhase::BootingTarget
            {
                return Ok(false);
            }
            // A target boot is eligible to become healthy on attempts one through
            // three. Once recovery becomes required (attempt_count >
            // MAX_FAILED_TARGET_BOOTS), the user must explicitly retry normal
            // mode via `retry_after_update_recovery`; the health check must not
            // auto-clear the sentinel.
            if sentinel.attempt_count > MAX_FAILED_TARGET_BOOTS {
                return Ok(false);
            }
            self.remove_unlocked()?;
            Ok(true)
        })
    }

    pub fn clear(&self) -> Result<(), String> {
        self.with_exclusive_lock(|| self.remove_unlocked())
    }
}

pub struct UpdateRuntimeState {
    pub store: SentinelStore,
    pub startup_status: RwLock<StartupStatus>,
    operation_in_progress: AtomicBool,
}

impl UpdateRuntimeState {
    pub fn new(store: SentinelStore, startup_status: StartupStatus) -> Self {
        Self {
            store,
            startup_status: RwLock::new(startup_status),
            operation_in_progress: AtomicBool::new(false),
        }
    }

    fn begin_install(&self) -> Result<(), String> {
        self.operation_in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| "an update operation is already in progress".to_string())
    }

    fn finish_install(&self) {
        self.operation_in_progress.store(false, Ordering::Release);
    }
}

pub fn unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

fn emit_status(app: &tauri::AppHandle, status: UpdateStatusPayload) {
    let _ = app.emit_to("main", "update-status", status);
}

pub fn spawn_health_check(app: tauri::AppHandle) {
    let should_check = app
        .try_state::<UpdateRuntimeState>()
        .and_then(|state| {
            state
                .startup_status
                .read()
                .ok()
                .map(|status| status.clone())
        })
        .map(|status| status.recovery_mode && !status.recovery_required)
        .unwrap_or(false);
    if !should_check {
        return;
    }

    std::thread::spawn(move || {
        std::thread::sleep(HEALTH_CHECK_DELAY);
        let Some(engine_state) = app.try_state::<EngineState>() else {
            return;
        };
        let pump_is_alive = engine_state
            .event_pump
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|pump| pump.is_alive()))
            .unwrap_or(false);
        if !pump_is_alive || engine_state.lifecycle.is_shutting_down() {
            return;
        }

        let Some(update_state) = app.try_state::<UpdateRuntimeState>() else {
            return;
        };
        let target_version = update_state
            .startup_status
            .read()
            .ok()
            .and_then(|status| status.target_version.clone());
        let Some(target_version) = target_version else {
            return;
        };
        if update_state
            .store
            .confirm_healthy_target(&target_version)
            .unwrap_or(false)
        {
            engine_state.lifecycle.set_recovery_mode(false);
            if let Ok(mut status) = update_state.startup_status.write() {
                *status = StartupStatus::normal(status.running_version.clone());
            }
            // Notify the frontend so it can resume normal initialization
            // automatically after the five-second health check clears.
            let _ = app.emit_to("main", "update-recovery-complete", ());
        }
    });
}

#[tauri::command]
pub async fn check_for_update(app: tauri::AppHandle) -> Result<UpdateCheckResult, String> {
    emit_status(
        &app,
        UpdateStatusPayload::phase(UpdateStatusPhase::Checking, None),
    );
    let updater = app.updater().map_err(|error| {
        let message = error.to_string();
        emit_status(&app, UpdateStatusPayload::error(None, message.clone()));
        message
    })?;
    let current_version = app.package_info().version.to_string();
    match updater.check().await {
        Ok(Some(update)) => {
            emit_status(
                &app,
                UpdateStatusPayload::phase(
                    UpdateStatusPhase::Available,
                    Some(update.version.clone()),
                ),
            );
            Ok(UpdateCheckResult {
                available: true,
                current_version,
                version: Some(update.version),
                notes: update.body,
                published_at: update.date.map(|date| date.to_string()),
            })
        }
        Ok(None) => {
            emit_status(
                &app,
                UpdateStatusPayload::phase(UpdateStatusPhase::UpToDate, None),
            );
            Ok(UpdateCheckResult {
                available: false,
                current_version,
                version: None,
                notes: None,
                published_at: None,
            })
        }
        Err(error) => {
            let message = error.to_string();
            emit_status(&app, UpdateStatusPayload::error(None, message.clone()));
            Err(message)
        }
    }
}

#[tauri::command]
pub async fn install_update(
    app: tauri::AppHandle,
    update_state: tauri::State<'_, UpdateRuntimeState>,
    engine_state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    engine_state.lifecycle.ensure_engine_work_allowed()?;
    update_state.begin_install()?;
    // `install_update_inner` owns all `update-status` error emissions for the
    // install lifecycle so the frontend never observes a duplicate error event
    // for the same failure. We only surface the returned error as the command
    // result for the invoking caller.
    let result = install_update_inner(&app, update_state.inner()).await;
    update_state.finish_install();
    result
}

async fn install_update_inner(
    app: &tauri::AppHandle,
    update_state: &UpdateRuntimeState,
) -> Result<(), String> {
    let updater = app.updater().map_err(|error| error.to_string())?;
    let Some(update) = updater.check().await.map_err(|error| error.to_string())? else {
        return Err("no update is currently available".into());
    };
    let source_version = update.current_version.clone();
    let target_version = update.version.clone();
    emit_status(
        app,
        UpdateStatusPayload {
            phase: UpdateStatusPhase::Downloading,
            version: Some(target_version.clone()),
            downloaded_bytes: Some(0),
            total_bytes: None,
            error: None,
        },
    );

    let progress_app = app.clone();
    let progress_version = target_version.clone();
    let finish_app = app.clone();
    let finish_version = target_version.clone();
    let mut downloaded_bytes = 0_u64;
    let bytes = update
        .download(
            move |chunk_length, total_bytes| {
                downloaded_bytes = downloaded_bytes.saturating_add(chunk_length as u64);
                emit_status(
                    &progress_app,
                    UpdateStatusPayload {
                        phase: UpdateStatusPhase::Downloading,
                        version: Some(progress_version.clone()),
                        downloaded_bytes: Some(downloaded_bytes),
                        total_bytes,
                        error: None,
                    },
                );
            },
            move || {
                emit_status(
                    &finish_app,
                    UpdateStatusPayload::phase(UpdateStatusPhase::Verifying, Some(finish_version)),
                );
            },
        )
        .await
        .map_err(|error| {
            let message = error.to_string();
            emit_status(
                app,
                UpdateStatusPayload::error(Some(target_version.clone()), message.clone()),
            );
            message
        })?;

    // `download` returns only after the updater signature has been verified.
    update_state.store.record_verified_download(
        &source_version,
        &target_version,
        unix_timestamp(),
    )?;
    emit_status(
        app,
        UpdateStatusPayload::phase(UpdateStatusPhase::Preparing, Some(target_version.clone())),
    );

    let shutdown_app = app.clone();
    let teardown = match tauri::async_runtime::spawn_blocking(move || {
        shutdown::shutdown_for_update(&shutdown_app)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(format!("update teardown task failed: {error}")),
    };
    if let Err(error) = teardown {
        let message = format!("safe update teardown failed: {error}");
        let _ = update_state
            .store
            .mark_interrupted(&message, unix_timestamp());
        emit_status(
            app,
            UpdateStatusPayload::error(Some(target_version), message.clone()),
        );
        app.exit(1);
        return Err(message);
    }

    emit_status(
        app,
        UpdateStatusPayload::phase(UpdateStatusPhase::Installing, Some(target_version.clone())),
    );

    // On Windows, `Update::install` launches the MSI via ShellExecute and the
    // updater exits the process synchronously; it does not return on a
    // successful install. See `.github/RELEASE_SETUP.md` ("Windows updater
    // install behavior") for the upstream limitation and manual validation
    // guidance. If `install` returns at all, the installer launch failed and
    // the runtime has already been dismantled by teardown above.
    let install_result = update.install(&bytes);
    let message = match install_result {
        Err(error) => format!("the update installer could not be launched: {error}"),
        Ok(()) => {
            // Reached only on platforms where `install` returns without exiting.
            // On Windows this is not expected; treat it as an interruption so the
            // source-version restart path classifies the boot correctly.
            "the update installer returned without terminating PatchTray".to_string()
        }
    };
    let _ = update_state
        .store
        .mark_interrupted(&message, unix_timestamp());
    emit_status(
        app,
        UpdateStatusPayload::error(Some(target_version), message.clone()),
    );
    // The runtime has been deliberately dismantled and must not be reused.
    app.exit(1);
    Err(message)
}

#[tauri::command]
pub fn get_startup_status(
    state: tauri::State<'_, UpdateRuntimeState>,
) -> Result<StartupStatus, String> {
    state
        .startup_status
        .read()
        .map(|status| status.clone())
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn retry_after_update_recovery(
    update_state: tauri::State<'_, UpdateRuntimeState>,
    engine_state: tauri::State<'_, EngineState>,
) -> Result<StartupStatus, String> {
    let current = update_state
        .startup_status
        .read()
        .map_err(|error| error.to_string())?
        .clone();
    // `retry_after_update_recovery` is only meaningful once recovery becomes
    // required (i.e. after three prior failed target boots). While the
    // five-second health check is still in progress (attempts 1–3), the health
    // check itself clears recovery and emits `update-recovery-complete`; a
    // manual retry must not race or preempt that automatic path.
    if !current.recovery_required {
        return Ok(current);
    }
    update_state.store.clear()?;
    engine_state.lifecycle.set_recovery_mode(false);
    let next = StartupStatus::normal(current.running_version);
    *update_state
        .startup_status
        .write()
        .map_err(|error| error.to_string())? = next.clone();
    Ok(next)
}

pub fn lifecycle_for_status(status: &StartupStatus) -> Arc<ApplicationLifecycle> {
    Arc::new(ApplicationLifecycle::new(status.recovery_mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, SentinelStore) {
        let directory = tempfile::tempdir().expect("temp directory");
        let store = SentinelStore::new(directory.path());
        (directory, store)
    }

    #[test]
    fn source_restart_is_interrupted_without_counting_a_target_boot() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");
        let status = store
            .evaluate_startup("1.0.0", 110)
            .expect("evaluate source");
        assert!(!status.recovery_mode);
        assert_eq!(status.attempt_count, 0);
        assert_eq!(status.phase, Some(UpdateSentinelPhase::Interrupted));
    }

    #[test]
    fn target_boots_one_through_three_are_health_check_in_progress() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");

        // Attempts 1–3 are health-check-in-progress: recovery_mode is active
        // but recovery_required is false, and the health check may clear.
        for attempt in 1..=3 {
            let status = store
                .evaluate_startup("1.1.0", 100 + attempt as u64)
                .expect("evaluate target");
            assert!(
                status.recovery_mode,
                "attempt {attempt} should be in recovery mode"
            );
            assert!(
                !status.recovery_required,
                "attempt {attempt} should not yet require explicit recovery"
            );
            assert_eq!(status.attempt_count, attempt);
        }
    }

    #[test]
    fn fourth_target_boot_requires_explicit_recovery_and_blocks_health_check() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");

        // Burn through attempts 1–3 (health-check-in-progress).
        for attempt in 1..=3 {
            let _ = store
                .evaluate_startup("1.1.0", 100 + attempt as u64)
                .expect("evaluate target");
        }
        // The fourth boot is the first where recovery becomes required.
        let status = store
            .evaluate_startup("1.1.0", 200)
            .expect("evaluate fourth boot");
        assert!(status.recovery_mode);
        assert!(status.recovery_required);
        assert_eq!(status.attempt_count, 4);
        // The health check must not auto-clear once recovery is required.
        assert!(!store
            .confirm_healthy_target("1.1.0")
            .expect("health confirmation"));
    }

    #[test]
    fn health_check_clears_on_each_of_the_first_three_attempts() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");

        for attempt in 1..=3 {
            let status = store
                .evaluate_startup("1.1.0", 100 + attempt as u64)
                .expect("evaluate target");
            assert!(status.recovery_mode);
            assert!(!status.recovery_required);
            assert!(
                store
                    .confirm_healthy_target("1.1.0")
                    .expect("health confirmation"),
                "health check should clear on attempt {attempt}"
            );
            // After clearing, the sentinel is gone; a fresh record is needed
            // for the next iteration to simulate repeated failed boots.
            if attempt < 3 {
                store
                    .record_verified_download("1.0.0", "1.1.0", 100 + attempt as u64 + 1)
                    .expect("record download");
                // Re-evaluate to re-enter BootingTarget for the next attempt.
                let _ = store
                    .evaluate_startup("1.1.0", 100 + attempt as u64 + 2)
                    .expect("re-evaluate target");
            }
        }
    }

    #[test]
    fn healthy_early_target_boot_clears_the_sentinel() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");
        let status = store
            .evaluate_startup("1.1.0", 101)
            .expect("evaluate target");
        assert!(status.recovery_mode);
        assert!(store
            .confirm_healthy_target("1.1.0")
            .expect("health confirmation"));
        assert_eq!(
            store.evaluate_startup("1.1.0", 110).expect("normal boot"),
            StartupStatus::normal("1.1.0")
        );
    }

    #[test]
    fn stale_and_unrelated_sentinels_never_gate_startup() {
        let (_directory, stale_store) = store();
        stale_store
            .record_verified_download("1.0.0", "1.1.0", 1)
            .expect("record stale download");
        let stale = stale_store
            .evaluate_startup("1.1.0", SENTINEL_MAX_AGE_SECS + 2)
            .expect("evaluate stale");
        assert!(!stale.recovery_mode);

        let (_directory, unrelated_store) = store();
        unrelated_store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record unrelated download");
        let unrelated = unrelated_store
            .evaluate_startup("2.0.0", 101)
            .expect("evaluate unrelated");
        assert!(!unrelated.recovery_mode);
        assert_eq!(unrelated.phase, None);
    }

    #[test]
    fn interrupted_transition_is_persisted_atomically() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");
        store
            .mark_interrupted("installer failed", 101)
            .expect("mark interrupted");
        let persisted: UpdateSentinel =
            serde_json::from_reader(std::fs::File::open(&store.path).expect("open sentinel"))
                .expect("parse sentinel");
        assert_eq!(persisted.phase, UpdateSentinelPhase::Interrupted);
        assert_eq!(persisted.last_error.as_deref(), Some("installer failed"));
    }

    #[test]
    fn source_restart_after_interruption_is_idempotent_and_does_not_recount() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");
        // First source restart marks interrupted.
        let first = store
            .evaluate_startup("1.0.0", 110)
            .expect("evaluate first source restart");
        assert_eq!(first.phase, Some(UpdateSentinelPhase::Interrupted));
        // A second source restart must not overwrite the interrupted error or
        // increment any counter; it remains a stable interrupted state.
        let second = store
            .evaluate_startup("1.0.0", 120)
            .expect("evaluate second source restart");
        assert_eq!(second.phase, Some(UpdateSentinelPhase::Interrupted));
        assert!(!second.recovery_mode);
        assert_eq!(second.attempt_count, 0);
        assert_eq!(second.message, first.message);
    }

    #[test]
    fn confirm_healthy_target_rejects_wrong_version_and_wrong_phase() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");
        // AwaitingUpdatedBoot is not BootingTarget, so health check is a no-op.
        assert!(!store
            .confirm_healthy_target("1.1.0")
            .expect("health confirmation"));
        // Wrong target version.
        store
            .evaluate_startup("1.1.0", 101)
            .expect("enter booting target");
        assert!(!store
            .confirm_healthy_target("9.9.9")
            .expect("wrong version"));
        // Correct version + phase clears.
        assert!(store
            .confirm_healthy_target("1.1.0")
            .expect("correct version"));
    }

    #[test]
    fn clear_removes_the_sentinel_and_is_idempotent() {
        let (_directory, store) = store();
        store
            .record_verified_download("1.0.0", "1.1.0", 100)
            .expect("record download");
        store.clear().expect("clear once");
        // Clearing again must not error on a missing sentinel.
        store.clear().expect("clear again");
        assert_eq!(
            store.evaluate_startup("1.1.0", 110).expect("normal boot"),
            StartupStatus::normal("1.1.0")
        );
    }

    #[test]
    fn mark_interrupted_on_missing_sentinel_errors() {
        let (_directory, store) = store();
        let result = store.mark_interrupted("nothing to interrupt", 100);
        assert!(result.is_err());
    }

    #[test]
    fn update_status_payload_error_carries_version_and_message() {
        let payload = UpdateStatusPayload::error(Some("1.2.3".to_string()), "network down");
        assert_eq!(payload.phase, UpdateStatusPhase::Error);
        assert_eq!(payload.version.as_deref(), Some("1.2.3"));
        assert_eq!(payload.error.as_deref(), Some("network down"));
        assert!(payload.downloaded_bytes.is_none());
        assert!(payload.total_bytes.is_none());
    }

    #[test]
    fn update_status_payload_phase_omits_optional_fields() {
        let payload =
            UpdateStatusPayload::phase(UpdateStatusPhase::Available, Some("1.2.3".into()));
        assert_eq!(payload.phase, UpdateStatusPhase::Available);
        assert_eq!(payload.version.as_deref(), Some("1.2.3"));
        assert!(payload.downloaded_bytes.is_none());
        assert!(payload.total_bytes.is_none());
        assert!(payload.error.is_none());
    }

    #[test]
    fn startup_status_normal_has_no_recovery_fields() {
        let status = StartupStatus::normal("0.1.0");
        assert!(!status.recovery_mode);
        assert!(!status.recovery_required);
        assert_eq!(status.attempt_count, 0);
        assert!(status.source_version.is_none());
        assert!(status.target_version.is_none());
        assert!(status.phase.is_none());
        assert!(status.message.is_none());
    }
}
