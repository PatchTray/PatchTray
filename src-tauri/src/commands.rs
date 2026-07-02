use std::fs;
use crate::bridge::ffi;
use crate::state::{self, EngineState, AppLicenseState, PendingSave, cmd_kind};
use crate::presets;
use crate::utils;
use crate::license_manager;

/// Simple round-trip command used to verify the frontend<->backend IPC bridge.
#[tauri::command]
pub fn greet(name: &str) -> String {
    format!("{name} engine bridge online.")
}

/// Starts the C++ engine (control + simulated-audio threads).
#[tauri::command]
pub fn start_engine(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    Ok(ffi::engine_start(engine))
}

/// Stops the C++ engine and joins its threads.
#[tauri::command]
pub fn stop_engine(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    ffi::engine_stop(engine);
    Ok(())
}

/// Reports whether the engine threads are currently running.
#[tauri::command]
pub fn engine_running(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    let guard = state.engine.lock().map_err(|e| e.to_string())?;
    let engine = guard.as_ref().ok_or("engine not initialized")?;
    Ok(ffi::engine_is_running(engine))
}

/// Enqueues a command for the engine control thread. `cmd_type` is mapped to a
/// numeric discriminant; `payload` is passed through verbatim.
#[tauri::command]
pub fn send_command(
    cmd_type: String,
    payload: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    let kind = match cmd_type.as_str() {
        "ping" => cmd_kind::PING,
        "set_gain" => cmd_kind::SET_GAIN,
        "enumerate_devices" => cmd_kind::ENUMERATE_DEVICES,
        "open_device" => cmd_kind::OPEN_DEVICE,
        "close_device" => cmd_kind::CLOSE_DEVICE,
        "load_plugin" => cmd_kind::LOAD_PLUGIN,
        "get_plugin_state" => cmd_kind::GET_PLUGIN_STATE,
        "set_plugin_state" => cmd_kind::SET_PLUGIN_STATE,
        "open_plugin_editor" => cmd_kind::OPEN_PLUGIN_EDITOR,
        "close_plugin_editor" => cmd_kind::CLOSE_PLUGIN_EDITOR,
        "set_graph" => cmd_kind::SET_GRAPH,
        "noop" => cmd_kind::NOOP,
        other => return Err(format!("unknown command type: {other}")),
    };

    state::enqueue_engine_command(&state, kind, payload)
}

#[tauri::command]
pub fn get_license_info(license: tauri::State<'_, AppLicenseState>) -> license_manager::LicenseInfo {
    match license.state.read() {
        Ok(guard) => guard.as_ref().map(license_manager::LicenseInfo::from).unwrap_or_else(license_manager::LicenseInfo::free),
        Err(_) => license_manager::LicenseInfo::free(),
    }
}

#[tauri::command]
pub fn activate_license(license_key: String, license: tauri::State<'_, AppLicenseState>) -> Result<license_manager::LicenseInfo, String> {
    let state = license_manager::activate_license(&license_key)?;
    license_manager::save_local_license(&license.license_path, &state)?;
    *license.state.write().map_err(|e| e.to_string())? = Some(state.clone());
    Ok(license_manager::LicenseInfo::from(&state))
}

#[tauri::command]
pub fn deactivate_license(license: tauri::State<'_, AppLicenseState>) -> Result<(), String> {
    if let Some(state) = license.state.write().map_err(|e| e.to_string())?.take() {
        let _ = license_manager::deactivate_license(&state);
    }
    license_manager::delete_local_license(&license.license_path)
}

/// Requests an ASIO device scan on the C++ control thread. The result is
/// emitted asynchronously as EVENT_DEVICES_LIST (kind 6).
#[tauri::command]
pub fn enumerate_devices(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::ENUMERATE_DEVICES, String::new())
}

/// Opens an ASIO device by name and starts the pass-through callback. Device
/// state is emitted asynchronously as EVENT_DEVICE_STATE (kind 7).
#[tauri::command]
pub fn open_device(device_name: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::OPEN_DEVICE, device_name)
}

/// Stops and closes the active ASIO device.
#[tauri::command]
pub fn close_device(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::CLOSE_DEVICE, String::new())
}

/// Loads a VST3 plugin from a filesystem path. Passing an empty path unloads the
/// active plugin.
#[tauri::command]
pub fn load_plugin(path: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::LOAD_PLUGIN, path)
}

/// Requests the active plugin state as base64. The payload is emitted
/// asynchronously as EVENT_PLUGIN_STATE (kind 8).
#[tauri::command]
pub fn get_plugin_state(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::GET_PLUGIN_STATE, String::new())
}

/// Restores the active plugin state from a base64 string.
#[tauri::command]
pub fn set_plugin_state(state_blob: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::SET_PLUGIN_STATE, state_blob)
}

/// Opens the active plugin's native editor in a JUCE window owned by the Tauri
/// main window HWND.
#[tauri::command]
pub fn open_plugin_editor(
    node_id: String,
    window: tauri::Window,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    let parent_hwnd = utils::main_window_hwnd(&window)?;
    let payload = serde_json::json!({
        "node_id": node_id,
        "parent_hwnd": parent_hwnd,
    })
    .to_string();
    state::enqueue_engine_command(&state, cmd_kind::OPEN_PLUGIN_EDITOR, payload)
}

/// Closes the active plugin editor window.
#[tauri::command]
pub fn close_plugin_editor(node_id: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::CLOSE_PLUGIN_EDITOR, node_id)
}

/// Applies a routing graph snapshot. The graph is JSON so the UI can evolve
/// independently while the C++ control thread owns validation and plugin reuse.
#[tauri::command]
pub fn set_graph(
    graph_json: String,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<(), String> {
    if !state::has_pro_license(&license) && presets::vst3_node_count(&graph_json)? > 2 {
        return Err("Free tier is limited to 2 VST3 nodes. Please purchase PatchTray Pro.".into());
    }
    state::enqueue_engine_command(&state, cmd_kind::SET_GRAPH, graph_json)
}

#[tauri::command]
pub fn save_preset(
    name: String,
    current_ui_graph: String,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<(), String> {
    if !state::has_pro_license(&license) {
        return Err("Saving presets requires PatchTray Pro.".into());
    }
    presets::validate_preset_name(&name)?;
    *state.pending_save.lock().map_err(|e| e.to_string())? = Some(PendingSave {
        name,
        ui_graph: current_ui_graph,
    });
    state::enqueue_engine_command(&state, cmd_kind::GET_GRAPH, String::new())
}

#[tauri::command]
pub fn load_preset(name: String, state: tauri::State<'_, EngineState>) -> Result<String, String> {
    presets::validate_preset_name(&name)?;
    let path = presets::preset_path(&state.presets_dir, &name);
    let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    state::enqueue_engine_command(&state, cmd_kind::SET_GRAPH, content.clone())?;
    Ok(content)
}

#[tauri::command]
pub fn list_presets(state: tauri::State<'_, EngineState>) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(&state.presets_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.path().extension().and_then(|e| e.to_str()) == Some("json") {
            if let Some(stem) = entry.path().file_stem().and_then(|s| s.to_str()) {
                names.push(stem.to_string());
            }
        }
    }
    names.sort();
    Ok(names)
}

#[tauri::command]
pub fn delete_preset(name: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    presets::validate_preset_name(&name)?;
    let path = presets::preset_path(&state.presets_dir, &name);
    if path.exists() {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Spawns a native, top-level Win32 window owned by the Tauri main window.
#[tauri::command]
pub fn open_test_window(
    window: tauri::Window,
    state: tauri::State<'_, EngineState>,
) -> Result<bool, String> {
    let parent_hwnd = utils::main_window_hwnd(&window)?;

    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    Ok(ffi::engine_show_test_window(engine, parent_hwnd))
}
