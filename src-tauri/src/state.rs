use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, RwLock};
use serde::Serialize;
use crate::bridge::ffi;
use crate::license_manager;

pub const UPDATER_CONFIG_PATH: &str = "updater.json";

/// Command-kind discriminants shared (by value) with the C++ control thread.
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
}

impl Drop for EngineState {
    fn drop(&mut self) {
        // Stop the engine before shutting down the event pump to prevent trailing event issues.
        if let Ok(mut guard) = self.engine.lock() {
            if let Some(mut engine) = guard.as_mut() {
                ffi::engine_stop(engine.as_mut());
            }
        }
        if let Ok(mut guard) = self.event_pump.lock() {
            if let Some(handle) = guard.take() {
                handle.shutdown();
            }
        }
    }
}

// SAFETY: AudioEngine is internally synchronized and all Rust access is serialized via Mutex.
unsafe impl Send for EngineState {}
unsafe impl Sync for EngineState {}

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
    /// Dev-only UI toggle: when true, pro gates behave as licensed.
    pub mock_pro: AtomicBool,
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
    if license.mock_pro.load(Ordering::Relaxed) {
        return true;
    }
    license.state.read().map(|guard| guard.is_some()).unwrap_or(false)
}

pub fn enqueue_engine_command(
    state: &EngineState,
    kind: u32,
    payload: String,
) -> Result<(), String> {
    let cmd = ffi::EngineCommand {
        kind,
        id: 0,
        payload,
    };
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    ffi::engine_send_command(engine, cmd);
    Ok(())
}
