use std::path::PathBuf;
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
}

/// Tauri-managed engine handle. The `UniquePtr<AudioEngine>` owns the C++
/// instance; the `Mutex` serializes access from the IPC command workers and the
/// background event poller. The engine's own threads live on the C++ side.
pub struct EngineState {
    pub engine: Mutex<cxx::UniquePtr<ffi::AudioEngine>>,
    pub presets_dir: PathBuf,
    pub pending_save: Mutex<Option<PendingSave>>,
}

// SAFETY: the C++ AudioEngine is internally synchronized (its queues are mutex
// guarded and lifecycle flags are atomic). We additionally serialize all
// Rust-side access through `Mutex`, so sharing the handle across threads is
// sound.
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
}

pub fn has_pro_license(license: &AppLicenseState) -> bool {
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
