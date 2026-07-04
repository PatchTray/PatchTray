use std::fs;
use crate::bridge::ffi;
use crate::state::{self, EngineState, AppLicenseState, PendingSave, cmd_kind};
use crate::presets;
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

/// Spike: opens the plugin's native editor inside a dedicated, frameless Tauri
/// window. The Tauri window hosts a React title-bar strip (a child webview) in
/// the top region; the C++ side reparents a borderless JUCE editor window as a
/// WS_CHILD into the bare native region below the strip (disjoint coordinates,
/// so WebView2 never occludes the plugin editor).
///
/// This must be an `async` command: it runs on the async runtime worker pool
/// (never the main thread), so it can call `WindowBuilder::build()` and
/// `Window::add_child()` -- both of which marshal work to the main thread and
/// block -- without deadlocking the main event loop.
#[tauri::command]
pub async fn open_plugin_editor(
    node_id: String,
    plugin_name: String,
    window: tauri::Window,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    use tauri::Manager;

    let label = format!("editor-{node_id}");
    // Logical (CSS) px. The window opens at a modest default; the C++ side
    // measures the editor after creation and emits EVENT_EDITOR_RESIZE, which
    // the event pump uses to shrink this window to fit (editor + strip).
    let strip_height = 32.0_f64;
    let win_width = 800.0_f64;
    let win_height = 570.0_f64;

    // Close any stale editor window carrying this label (raw window, so we use
    // get_window -- get_webview_window only finds true webview windows).
    if let Some(existing) = window.get_window(&label) {
        let _ = existing.destroy();
    }

    // Raw window (no default webview) -> the lower region stays bare native.
    // always_on_top keeps the editor above the main app window.
    // Non-resizable by the user: the plugin owns the window size entirely.
    // Programmatic set_size() works regardless of the resizable flag, so the
    // plugin can still grow the window via resized() -> EVENT_EDITOR_RESIZE
    // -> set_size(). The user just can't drag the edges, which would create
    // black gaps on fixed-size plugins or shrink the window by a few pixels.
    // visible(false): the window is created hidden. The event pump shows it
    // only after EVENT_EDITOR_RESIZE sets the correct size, so the user never
    // sees the big default-size white flash.
    let editor_win = tauri::WindowBuilder::new(&window, label.clone())
        .title("Plugin Editor")
        .decorations(false)
        .inner_size(win_width, win_height)
        .resizable(false)
        .always_on_top(true)
        .visible(false)
        .build()
        .map_err(|e| e.to_string())?;

    let scale = editor_win.scale_factor().unwrap_or(1.0);
    let parent_hwnd = utils::window_hwnd(&editor_win)?;

    // Position the window centered on the mouse cursor so the plugin opens
    // where the user is looking/interacting.
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        use windows::Win32::Foundation::POINT;
        let mut point = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut point) }.is_ok() {
            // Center the window on the cursor. The window size is in logical px;
            // cursor pos is in physical px. Convert cursor to logical.
            let cursor_x = point.x as f64 / scale;
            let cursor_y = point.y as f64 / scale;
            let pos_x = (cursor_x - win_width / 2.0).max(0.0);
            let pos_y = (cursor_y - win_height / 2.0).max(0.0);
            let _ = editor_win.set_position(tauri::LogicalPosition::new(pos_x, pos_y));
        }
    }

    // The plugin display name is shown in the strip title bar. Percent-encode it
    // so spaces / reserved chars survive the query string.
    let encoded_name = utils::url_encode_component(&plugin_name);

    // Title-bar strip: a child webview pinned to the top region only.
    // Set the background color to match the dark theme so the webview doesn't
    // flash white before React paints.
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
        "scale": scale,
    })
    .to_string();
    state::enqueue_engine_command(&state, cmd_kind::OPEN_PLUGIN_EDITOR, payload)
}

/// Closes the plugin editor: enqueues the C++ detach/destroy of the JUCE child.
/// The Tauri editor window is NOT closed here -- the event pump closes it only
/// after C++ confirms the child is detached (EVENT_WINDOW code=2 "closed:key"),
/// so tearing down the native child never races the Tauri window destruction.
/// Reachable from the node's Hide button and from the strip's X button.
///
/// Race guard: only enqueue the C++ close if the editor is confirmed open
/// (C++ emitted EVENT_WINDOW "opened:{id}"). If the open is still in flight
/// (the async open_plugin_editor hasn't finished, or the C++ open lambda hasn't
/// executed on the message thread yet), the close is a no-op. The user can
/// click again once the window is confirmed open.
#[tauri::command]
pub fn close_plugin_editor(
    node_id: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    // Only close if C++ has confirmed the editor is open. This prevents the
    // open/hide race where the close enqueues before the open executes.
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
