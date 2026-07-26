use crate::bridge::ffi;
use crate::license_manager;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// Must not exceed the native per-command payload limit. Native validation is
/// authoritative; this duplicate prevents oversized allocations crossing FFI.
pub const MAX_ENGINE_COMMAND_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

const NATIVE_COMMAND_REJECTED_MESSAGE: &str =
    "native engine rejected command: queue count or payload-byte limit reached";

pub(crate) const UNAUTHORIZED_GRAPH_MESSAGE: &str =
    "graph commands must be authorized; use apply_authorized_graph";

/// Command-kind discriminants shared (by value) with the C++ control thread.
///
/// The full set is listed even where Rust has no caller today: this is the wire
/// protocol, and it must stay readable against `cmd_kind` in AudioEngine.cpp.
#[allow(dead_code)]
pub mod cmd_kind {
    pub const NOOP: u32 = 0;
    pub const PING: u32 = 1;
    pub const SET_GAIN: u32 = 2;
    pub const ENUMERATE_DEVICES: u32 = 3;
    pub const OPEN_DEVICE: u32 = 4;
    pub const CLOSE_DEVICE: u32 = 5;
    pub const LOAD_PLUGIN: u32 = 8;
    pub const GET_PLUGIN_STATE: u32 = 9;
    pub const SET_PLUGIN_STATE: u32 = 10;
    pub const OPEN_PLUGIN_EDITOR: u32 = 11;
    pub const CLOSE_PLUGIN_EDITOR: u32 = 12;
    pub const SET_GRAPH: u32 = 13;
    pub const GET_GRAPH: u32 = 15;
    pub const GET_PLUGIN_PARAMS: u32 = 16;
    pub const SET_PARAM: u32 = 17;
}

/// Tauri state managing the C++ AudioEngine instance and background threads.
pub struct EngineState {
    pub engine: Mutex<cxx::UniquePtr<ffi::AudioEngine>>,
    pub presets_dir: PathBuf,
    pub pending_save: Mutex<Option<PendingSave>>,
    pub event_pump: Mutex<Option<crate::event_pump::EventPumpHandle>>,
    /// Confirmed open editor node IDs, guarding against open/close races.
    pub open_editors: Mutex<std::collections::HashSet<String>>,
    /// Shared authoritative gate for recovery and deterministic shutdown.
    pub lifecycle: Arc<ApplicationLifecycle>,
}

impl Drop for EngineState {
    fn drop(&mut self) {
        // The updater may already have taken both resources. The fallback must
        // remain idempotent and stop the pump before touching the engine.
        self.lifecycle.begin_shutdown();
        if let Ok(mut guard) = self.event_pump.lock() {
            if let Some(handle) = guard.take() {
                handle.shutdown();
            }
        }
        if let Ok(mut guard) = self.engine.lock() {
            if let Some(engine) = guard.as_mut() {
                ffi::engine_stop(engine);
            }
        }
    }
}

// SAFETY: AudioEngine is internally synchronized and all Rust access is serialized via Mutex.
unsafe impl Send for EngineState {}
unsafe impl Sync for EngineState {}

pub struct ApplicationLifecycle {
    shutting_down: AtomicBool,
    recovery_mode: AtomicBool,
}

impl ApplicationLifecycle {
    pub fn new(recovery_mode: bool) -> Self {
        Self {
            shutting_down: AtomicBool::new(false),
            recovery_mode: AtomicBool::new(recovery_mode),
        }
    }

    /// Returns true only for the caller that initiated shutdown.
    pub fn begin_shutdown(&self) -> bool {
        self.shutting_down
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub fn is_recovery_mode(&self) -> bool {
        self.recovery_mode.load(Ordering::Acquire)
    }

    pub fn set_recovery_mode(&self, enabled: bool) {
        self.recovery_mode.store(enabled, Ordering::Release);
    }

    pub fn ensure_engine_work_allowed(&self) -> Result<(), String> {
        if self.is_shutting_down() {
            return Err("PatchTray is shutting down; engine work is no longer accepted".into());
        }
        if self.is_recovery_mode() {
            return Err(
                "PatchTray is in post-update recovery mode; engine work is temporarily disabled"
                    .into(),
            );
        }
        Ok(())
    }
}

/// Serializable engine event forwarded to the frontend over the Tauri event
/// channel (`"engine-event"`).
#[derive(Clone, Serialize)]
pub struct EngineEventPayload {
    pub kind: u32,
    pub code: i32,
    pub message: String,
}

pub struct PendingSave {
    pub name: String,
    pub ui_graph: String,
}

pub struct AppLicenseState {
    pub state: RwLock<Option<license_manager::LocalLicenseState>>,
    pub license_path: PathBuf,
}

pub struct MinimizeToTrayState {
    pub enabled: RwLock<bool>,
}

/// Persisted app settings (`settings.json` under app data dir).
pub struct AppSettingsState {
    pub path: PathBuf,
    pub settings: RwLock<crate::settings::AppSettings>,
}

pub fn has_pro_license(license: &AppLicenseState) -> bool {
    license
        .state
        .read()
        .map(|guard| {
            guard
                .as_ref()
                .map(license_manager::is_entitled)
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

pub(crate) fn validate_engine_command_payload_size(payload_bytes: usize) -> Result<(), String> {
    if payload_bytes > MAX_ENGINE_COMMAND_PAYLOAD_BYTES {
        return Err(format!(
            "engine command payload is {payload_bytes} bytes; maximum is {MAX_ENGINE_COMMAND_PAYLOAD_BYTES} bytes"
        ));
    }
    Ok(())
}

fn native_command_result(accepted: bool) -> Result<(), String> {
    accepted
        .then_some(())
        .ok_or_else(|| NATIVE_COMMAND_REJECTED_MESSAGE.to_owned())
}

pub fn enqueue_engine_command(
    state: &EngineState,
    kind: u32,
    payload: String,
) -> Result<(), String> {
    // A graph carries an entitlement decision, so it may not be enqueued
    // through the generic path. `apply_authorized_graph` is the only way in.
    // This gate is what the removed generic `send_command` IPC bridge used to
    // walk straight past.
    if kind == cmd_kind::SET_GRAPH {
        return Err(UNAUTHORIZED_GRAPH_MESSAGE.to_owned());
    }
    enqueue(state, kind, payload, 0)
}

/// Authorizes a routing graph against the current entitlement and hands it to
/// the engine together with the effective plug-in node limit. This is the single
/// entry point for canvas updates, preset loads, startup restoration, and any
/// future graph source.
pub fn apply_authorized_graph(
    state: &EngineState,
    license: &AppLicenseState,
    graph_json: String,
) -> Result<(), String> {
    let max_plugin_nodes =
        crate::graph_policy::authorize_graph(&graph_json, has_pro_license(license))?;
    enqueue(state, cmd_kind::SET_GRAPH, graph_json, max_plugin_nodes)
}

fn enqueue(
    state: &EngineState,
    kind: u32,
    payload: String,
    max_plugin_nodes: u32,
) -> Result<(), String> {
    validate_engine_command_payload_size(payload.len())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let cmd = ffi::EngineCommand {
        kind,
        id: 0,
        payload,
        max_plugin_nodes,
    };
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    // Recheck under the engine mutex so a command that raced shutdown cannot
    // use the pointer after the teardown caller has established exclusivity.
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    native_command_result(ffi::engine_send_command(engine, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_recovery_gate_is_authoritative_and_retryable() {
        let lifecycle = ApplicationLifecycle::new(true);
        assert!(lifecycle.ensure_engine_work_allowed().is_err());
        lifecycle.set_recovery_mode(false);
        assert!(lifecycle.ensure_engine_work_allowed().is_ok());
    }

    #[test]
    fn shutdown_can_only_be_started_once_and_cannot_be_reopened() {
        let lifecycle = ApplicationLifecycle::new(false);
        assert!(lifecycle.begin_shutdown());
        assert!(!lifecycle.begin_shutdown());
        lifecycle.set_recovery_mode(false);
        assert!(lifecycle.ensure_engine_work_allowed().is_err());
    }

    #[test]
    fn command_payload_limit_uses_utf8_bytes_and_accepts_the_boundary() {
        assert_eq!(MAX_ENGINE_COMMAND_PAYLOAD_BYTES, 16 * 1024 * 1024);
        assert!(validate_engine_command_payload_size(MAX_ENGINE_COMMAND_PAYLOAD_BYTES).is_ok());

        let oversized = MAX_ENGINE_COMMAND_PAYLOAD_BYTES + 1;
        let error = validate_engine_command_payload_size(oversized).unwrap_err();
        assert!(error.contains(&oversized.to_string()));
        assert!(error.contains(&MAX_ENGINE_COMMAND_PAYLOAD_BYTES.to_string()));
    }

    /// An engine-less state: enough to exercise the authorization gates, which
    /// all reject before the engine pointer is ever touched.
    fn detached_state() -> EngineState {
        EngineState {
            engine: Mutex::new(cxx::UniquePtr::null()),
            presets_dir: PathBuf::new(),
            pending_save: Mutex::new(None),
            event_pump: Mutex::new(None),
            open_editors: Mutex::new(std::collections::HashSet::new()),
            lifecycle: Arc::new(ApplicationLifecycle::new(false)),
        }
    }

    /// Regression test for the removed generic `send_command` IPC bridge, which
    /// mapped the string `"set_graph"` onto `cmd_kind::SET_GRAPH` and forwarded
    /// the payload without ever consulting the license.
    #[test]
    fn the_generic_enqueue_path_refuses_to_carry_a_graph() {
        let state = detached_state();
        let graph = r#"{"nodes":[],"connections":[]}"#.to_string();
        let error = enqueue_engine_command(&state, cmd_kind::SET_GRAPH, graph).unwrap_err();
        assert_eq!(error, UNAUTHORIZED_GRAPH_MESSAGE);
    }

    /// The gate is specific to graphs; unrelated commands still flow through
    /// (this one fails later, at the uninitialized engine, not at the gate).
    #[test]
    fn other_command_kinds_are_not_blocked_by_the_graph_gate() {
        let state = detached_state();
        let error = enqueue_engine_command(&state, cmd_kind::PING, String::new()).unwrap_err();
        assert_ne!(error, UNAUTHORIZED_GRAPH_MESSAGE);
        assert!(error.contains("engine not initialized"));
    }

    /// A Free installation cannot reach the engine with an over-limit graph even
    /// through the authorized entry point.
    #[test]
    fn authorized_graph_path_still_enforces_the_free_tier_limit() {
        let state = detached_state();
        let license = AppLicenseState {
            state: RwLock::new(None),
            license_path: PathBuf::new(),
        };
        let nodes: Vec<String> = (0..5)
            .map(|i| format!(r#"{{"id":"p{i}","type":"plugin","path":"c:/p{i}.vst3"}}"#))
            .collect();
        let graph = format!(r#"{{"nodes":[{}],"connections":[]}}"#, nodes.join(","));
        let error = apply_authorized_graph(&state, &license, graph).unwrap_err();
        assert!(error.contains("Free tier is limited to 4 VST3 nodes"));
    }

    #[test]
    fn native_command_rejection_becomes_a_clear_rust_error() {
        assert!(native_command_result(true).is_ok());
        assert_eq!(
            native_command_result(false).unwrap_err(),
            NATIVE_COMMAND_REJECTED_MESSAGE
        );
    }
}
