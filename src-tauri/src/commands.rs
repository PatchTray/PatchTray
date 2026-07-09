use std::fs;
use crate::bridge::ffi;
use crate::state::{self, EngineState, AppLicenseState, AppSettingsState, PendingSave, cmd_kind};
use crate::presets;
use crate::settings::{self, AppSettings};
use crate::utils;
use crate::license_manager;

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
        "get_plugin_params" => cmd_kind::GET_PLUGIN_PARAMS,
        "set_param" => cmd_kind::SET_PARAM,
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

/// Dev-only: mirrors the frontend "mock pro" toggle so backend pro gates unlock.
#[tauri::command]
pub fn set_mock_pro(enabled: bool, license: tauri::State<'_, AppLicenseState>) -> Result<(), String> {
    license
        .mock_pro
        .store(enabled, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

/// Returns persisted app settings from `%APPDATA%/<identifier>/settings.json`.
#[tauri::command]
pub fn get_settings(settings: tauri::State<'_, AppSettingsState>) -> Result<AppSettings, String> {
    settings
        .settings
        .read()
        .map(|guard| guard.clone())
        .map_err(|e| e.to_string())
}

/// Validates, normalizes, and writes the full settings document.
/// Also syncs `preferences.minimize_to_system_tray` into runtime tray state.
#[tauri::command]
pub fn update_settings(
    next: AppSettings,
    settings: tauri::State<'_, AppSettingsState>,
    tray: tauri::State<'_, state::MinimizeToTrayState>,
) -> Result<AppSettings, String> {
    let saved = settings::save_settings(&settings.path, &next)?;
    *settings.settings.write().map_err(|e| e.to_string())? = saved.clone();
    *tray.enabled.write().map_err(|e| e.to_string())? = saved.preferences.minimize_to_system_tray;
    Ok(saved)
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

/// Requests the parameters for a specific plugin node. The payload is emitted
/// asynchronously as EVENT_PLUGIN_PARAMS (kind 13).
#[tauri::command]
pub fn get_plugin_params(node_id: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    let payload = serde_json::json!({
        "node_id": node_id
    })
    .to_string();
    state::enqueue_engine_command(&state, cmd_kind::GET_PLUGIN_PARAMS, payload)
}

/// Changes the normalized value of a specific parameter on a plugin node.
#[tauri::command]
pub fn set_param(node_id: String, param_id: u32, value_norm: f64, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    let payload = serde_json::json!({
        "node_id": node_id,
        "param_id": param_id,
        "value_norm": value_norm
    })
    .to_string();
    state::enqueue_engine_command(&state, cmd_kind::SET_PARAM, payload)
}

/// Opens the plugin's native editor in a dedicated frameless Tauri window with a React titlebar.
/// Must be async to run on the worker pool and avoid deadlocking the main thread during window creation.
#[tauri::command]
pub async fn open_plugin_editor(
    node_id: String,
    plugin_name: String,
    window: tauri::Window,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    use tauri::Manager;

    let label = format!("editor-{node_id}");
    // Logical dimensions. The engine later emits EVENT_EDITOR_RESIZE to resize the window to fit.
    let strip_height = 32.0_f64;
    let win_width = 800.0_f64;
    let win_height = 570.0_f64;

    // Focus the existing window if it is already open.
    if let Some(existing) = window.get_window(&label) {
        let _ = existing.show();
        let _ = existing.set_focus();
        return Ok(());
    }

    // Raw window, always-on-top, non-resizable: plugin owns the size. Hidden until
    // EVENT_EDITOR_RESIZE to avoid a white flash. Center position must be set in
    // the builder to initialize Tauri's position cache correctly.
    let scale = window.scale_factor().unwrap_or(1.0);
    let mut pos_x = 0.0_f64;
    let mut pos_y = 0.0_f64;
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        use windows::Win32::Foundation::POINT;
        let mut point = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut point) }.is_ok() {
            let cursor_x = point.x as f64 / scale;
            let cursor_y = point.y as f64 / scale;
            pos_x = (cursor_x - win_width / 2.0).max(0.0);
            pos_y = (cursor_y - win_height / 2.0).max(0.0);
        }
    }

    let editor_win = tauri::WindowBuilder::new(&window, label.clone())
        .title("Plugin Editor")
        .decorations(false)
        .inner_size(win_width, win_height)
        .resizable(false)
        .always_on_top(true)
        .position(pos_x, pos_y)
        .visible(false)
        .background_color(tauri::utils::config::Color(0x1e, 0x1e, 0x1e, 0xff))
        .build()
        .map_err(|e| e.to_string())?;

    let editor_scale = editor_win.scale_factor().unwrap_or(scale);
    let parent_hwnd = utils::window_hwnd(&editor_win)?;

    // Reinforce the cursor-centered position on the OS level as a safety net.
    #[cfg(windows)]
    {
        let _ = editor_win.set_position(tauri::LogicalPosition::new(pos_x, pos_y));
    }

    // Percent-encode the plugin name for the query string.
    let encoded_name = utils::url_encode_component(&plugin_name);

    // Add a top title-bar child webview. Match dark background color to prevent a white flash.
    editor_win
        .add_child(
            tauri::WebviewBuilder::new(
                format!("strip-{label}"),
                tauri::WebviewUrl::App(
                    format!("index.html?view=editor-titlebar&nodeId={node_id}&name={encoded_name}")
                        .into(),
                ),
            )
            .background_color(tauri::utils::config::Color(0x1e, 0x1e, 0x1e, 0xff)),
            tauri::LogicalPosition::new(0.0, 0.0),
            tauri::LogicalSize::new(win_width, strip_height),
        )
        .map_err(|e| e.to_string())?;

    let payload = serde_json::json!({
        "node_id": node_id,
        "parent_hwnd": parent_hwnd,
        "strip_height": 32,
        "scale": editor_scale,
    })
    .to_string();
    state::enqueue_engine_command(&state, cmd_kind::OPEN_PLUGIN_EDITOR, payload)
}

/// Enqueues the C++ detach/destroy of the JUCE child. The Tauri window is only
/// destroyed in the event pump after C++ confirms the child is detached.
/// Bypasses execution if the editor is not yet confirmed open to guard against open/close races.
#[tauri::command]
pub fn close_plugin_editor(
    node_id: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    // Prevent the open/hide race by checking if C++ has confirmed the editor is open.
    let is_open = state
        .open_editors
        .lock()
        .map(|guard| guard.contains(&node_id))
        .unwrap_or(false);
    if !is_open {
        return Ok(());
    }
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

/// Starts an async preset save. Returns immediately after enqueueing GET_GRAPH.
/// Completion is delivered via the `preset-saved` Tauri event:
/// `{ "ok": true, "name": "..." }` or `{ "ok": false, "name": "...", "error": "..." }`.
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
                // Decode filesystem stem → display name (e.g. g%7Cnc%7Cc → g|nc|c).
                names.push(presets::decode_preset_filename(stem));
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

#[tauri::command]
pub fn rename_preset(
    old_name: String,
    new_name: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    presets::validate_preset_name(&old_name)?;
    presets::validate_preset_name(&new_name)?;
    if old_name == new_name {
        return Ok(());
    }
    let old_path = presets::preset_path(&state.presets_dir, &old_name);
    let new_path = presets::preset_path(&state.presets_dir, &new_name);
    if !old_path.exists() {
        return Err(format!("preset not found: {old_name}"));
    }
    if new_path.exists() {
        return Err(format!("preset already exists: {new_name}"));
    }
    fs::rename(old_path, new_path).map_err(|e| e.to_string())
}

/// Updates the minimize-to-tray preference. When enabled, closing the window
/// hides it to the tray; when disabled, the app exits.
#[tauri::command]
pub fn set_minimize_to_tray(
    enabled: bool,
    state: tauri::State<'_, state::MinimizeToTrayState>,
) -> Result<(), String> {
    *state.enabled.write().map_err(|e| e.to_string())? = enabled;
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct PluginLibraryItem {
    pub name: String,
    pub developer: String,
    pub category: String,
    pub path: String,
}

fn scan_vst3_dir(path: &std::path::Path, depth: usize, max_depth: usize, results: &mut Vec<PluginLibraryItem>) {
    if depth > max_depth {
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries {
            if let Ok(entry) = entry {
                let entry_path = entry.path();
                let has_vst3_ext = entry_path.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("vst3"))
                    .unwrap_or(false);
                
                if has_vst3_ext {
                    let name = entry_path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_string();
                    
                    let parent = entry_path.parent();
                    let developer = if let Some(parent_path) = parent {
                        let parent_name = parent_path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                        if parent_name.eq_ignore_ascii_case("vst3") {
                            "Unknown".to_string()
                        } else {
                            parent_name.to_string()
                        }
                    } else {
                        "Unknown".to_string()
                    };
                    
                    let category = "Effect".to_string();
                    let path_str = entry_path.to_string_lossy().to_string();
                    
                    results.push(PluginLibraryItem {
                        name,
                        developer,
                        category,
                        path: path_str,
                    });
                } else if entry_path.is_dir() {
                    scan_vst3_dir(&entry_path, depth + 1, max_depth, results);
                }
            }
        }
    }
}

#[tauri::command]
pub fn scan_vst3_plugins(directories: Vec<String>) -> Vec<PluginLibraryItem> {
    let mut results = Vec::new();

    for dir in directories {
        let base_path = std::path::Path::new(&dir);
        scan_vst3_dir(base_path, 1, 5, &mut results);
    }

    let mut seen = std::collections::HashSet::new();
    results.retain(|item| seen.insert(item.path.clone()));

    results.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    results
}

#[tauri::command]
pub fn pick_folder() -> Result<Option<String>, String> {
    let folder = rfd::FileDialog::new()
        .set_title("Select VST3 Plugin Directory")
        .pick_folder();
    Ok(folder.map(|p| p.to_string_lossy().into_owned()))
}
