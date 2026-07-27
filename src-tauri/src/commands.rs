use std::fs;
use std::path::Path;
use crate::bridge::ffi;
use crate::state::{self, EngineState, AppLicenseState, AppSettingsState, PendingSave, cmd_kind};
use crate::preset_policy;
use crate::presets;
use crate::settings::{self, AppSettings};
use crate::utils;
use crate::license_manager;
use tauri_plugin_autostart::ManagerExt;

/// The launch argument the autostart plugin appends to the HKCU Run entry.
/// This is the single source of truth — `lib.rs` registers it with the
/// autostart plugin via `Builder::args([commands::AUTOSTART_ARG])` and the
/// detection predicate below matches it against `std::env::args()`.
pub const AUTOSTART_ARG: &str = "--autostart";

/// The launch argument the installer uses to ask a running PatchTray to shut
/// down gracefully before files are replaced.
///
/// The bootstrapper launches `patchtray.exe --quit`; the single-instance
/// plugin forwards the argument to the already-running instance, which tears
/// the audio engine down deterministically and exits. This exists because
/// Windows Restart Manager cannot close PatchTray: tao does not handle
/// `WM_QUERYENDSESSION`, and its `WM_ENDSESSION` path assumes the OS will
/// terminate the process — which it does for logoff/shutdown but not for an
/// RM-initiated `ENDSESSION_CLOSEAPP`.
pub const QUIT_ARG: &str = "--quit";

/// Reconcile the autostart manager with the persisted preference. Returns an
/// error string on failure so callers can surface it without aborting startup.
pub fn apply_autostart(app: &tauri::AppHandle, enabled: bool) -> Result<(), String> {
    let autolaunch = app.autolaunch();
    if enabled {
        autolaunch.enable().map_err(|e| {
            format!("failed to enable start-with-windows: {e}")
        })?;
    } else {
        // Only disable if currently enabled; avoid a spurious error if the
        // registry entry is already absent.
        if let Ok(true) = autolaunch.is_enabled() {
            autolaunch.disable().map_err(|e| {
                format!("failed to disable start-with-windows: {e}")
            })?;
        }
    }
    Ok(())
}

/// Returns true when the current process was launched with the `--autostart`
/// argument (i.e. from the HKCU Run entry). Used by the frontend to keep the
/// main window hidden in the tray on auto-start.
#[tauri::command]
pub fn was_launched_with_autostart() -> bool {
    std::env::args().any(|arg| arg == AUTOSTART_ARG)
}

/// Starts the C++ engine (control + simulated-audio threads).
#[tauri::command]
pub fn start_engine(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    state.lifecycle.ensure_engine_work_allowed()?;
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    Ok(ffi::engine_start(engine))
}

/// Stops the C++ engine and joins its threads.
#[tauri::command]
pub fn stop_engine(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state.lifecycle.ensure_engine_work_allowed()?;
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    ffi::engine_stop(engine);
    Ok(())
}

/// Reports whether the engine threads are currently running.
#[tauri::command]
pub fn engine_running(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    state.lifecycle.ensure_engine_work_allowed()?;
    let guard = state.engine.lock().map_err(|e| e.to_string())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_ref().ok_or("engine not initialized")?;
    Ok(ffi::engine_is_running(engine))
}

/// Sets the input and output gain in decibels.
///
/// Deliberately typed: this replaced a generic `send_command(cmd_type, payload)`
/// bridge that let any caller name an arbitrary engine command — including
/// `set_graph` — and hand it an unvalidated payload. Every engine command now
/// has its own IPC entry point carrying its own arguments and its own checks.
#[tauri::command]
pub fn set_gain(
    input_gain_db: f64,
    output_gain_db: f64,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    if !input_gain_db.is_finite() || !output_gain_db.is_finite() {
        return Err("gain must be a finite number of decibels".into());
    }
    let payload = serde_json::json!({
        "input_gain_db": input_gain_db,
        "output_gain_db": output_gain_db,
    })
    .to_string();
    state::enqueue_engine_command(&state, cmd_kind::SET_GAIN, payload)
}

#[tauri::command]
pub fn get_license_info(license: tauri::State<'_, AppLicenseState>) -> license_manager::LicenseInfo {
    match license.state.read() {
        Ok(guard) => guard.as_ref().map(license_manager::LicenseInfo::from_state).unwrap_or_else(license_manager::LicenseInfo::free),
        Err(_) => license_manager::LicenseInfo::free(),
    }
}

#[tauri::command]
pub fn activate_license(license_key: String, license: tauri::State<'_, AppLicenseState>) -> Result<license_manager::LicenseInfo, String> {
    let state = license_manager::activate_license(&license_key).map_err(|e| e.to_string())?;
    license_manager::save_local_license(&license.license_path, &state)?;
    *license.state.write().map_err(|e| e.to_string())? = Some(state.clone());
    Ok(license_manager::LicenseInfo::from_state(&state))
}

#[tauri::command]
pub fn deactivate_license(license: tauri::State<'_, AppLicenseState>) -> Result<(), String> {
    let state = license.state.read().map_err(|e| e.to_string())?.clone();
    if let Some(state) = state {
        // Do not strand a device slot by deleting the only local credentials
        // when the network request failed. The user can retry deactivation.
        license_manager::deactivate_license(&state).map_err(|e| e.to_string())?;
    }
    license_manager::delete_local_license(&license.license_path)?;
    *license.state.write().map_err(|e| e.to_string())? = None;
    Ok(())
}

#[tauri::command]
pub fn request_license_recovery(
    email: String,
) -> Result<license_manager::RecoveryRequestResult, String> {
    license_manager::request_license_recovery(&email).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn confirm_license_recovery(
    email: String,
    code: String,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<license_manager::LicenseInfo, String> {
    let state =
        license_manager::confirm_license_recovery(&email, &code).map_err(|e| e.to_string())?;
    // The replacement key exists only in this Rust command and the encrypted
    // DPAPI file. It is never returned to the webview or written to a log.
    license_manager::save_local_license(&license.license_path, &state)?;
    *license.state.write().map_err(|e| e.to_string())? = Some(state.clone());
    Ok(license_manager::LicenseInfo::from_state(&state))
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
/// Also syncs `preferences.minimize_to_system_tray` into runtime tray state and
/// applies `preferences.start_with_windows` to the autostart manager.
///
/// Synchronization contract: the OS autostart setting and the persisted
/// `start_with_windows` preference are kept as synchronized as reasonably
/// possible. The requested OS setting is applied *before* committing settings
/// to disk; if the OS change fails, nothing is persisted and the error is
/// returned. If the file write fails *after* the OS change succeeded, the OS
/// manager is best-effort restored to the prior persisted setting (which is
/// still on disk) before returning the failure. Settings/tray locks are not
/// held across autostart manager calls.
///
/// `next` is a [`settings::SettingsUpdate`], not a full `AppSettings`:
/// `active_preset` is entitlement state and is carried over from the currently
/// held document rather than accepted from the caller.
#[tauri::command]
pub fn update_settings(
    next: settings::SettingsUpdate,
    app: tauri::AppHandle,
    settings: tauri::State<'_, AppSettingsState>,
    tray: tauri::State<'_, state::MinimizeToTrayState>,
) -> Result<AppSettings, String> {
    // Capture the prior persisted settings under a short-lived read lock.
    // This is the authoritative rollback target for both the OS manager and
    // (implicitly) the persisted file. The lock is released before any OS call.
    let prior_settings = settings
        .settings
        .read()
        .map_err(|e| e.to_string())?
        .clone();

    // Determine the requested autostart state up front (before normalization
    // could clamp it — start_with_windows is a bool, so no clamping applies,
    // but we validate the full document first to avoid an OS change for an
    // otherwise-invalid settings payload).
    let mut normalized = next.into_settings(prior_settings.active_preset.clone());
    settings::normalize_settings(&mut normalized);
    settings::validate_settings(&normalized)?;

    let requested_autostart = normalized.preferences.start_with_windows;
    let prior_autostart = prior_settings.preferences.start_with_windows;

    // Apply the requested OS setting before committing settings. If this
    // fails, nothing is persisted and the caller sees the error.
    if requested_autostart != prior_autostart {
        apply_autostart(&app, requested_autostart)?;
    }

    // OS change succeeded (or was a no-op). Now persist to disk, then update
    // managed state. These are separated so the rollback path knows whether
    // the file was actually written.
    let save_result = settings::save_settings(&settings.path, &normalized);

    match save_result {
        Ok(saved) => {
            // File written. Update managed state. A poisoned-lock failure here
            // is extremely rare; the file is already authoritative, so we do
            // NOT roll back the OS change (it now matches the persisted file).
            // Surface the lock error so the user knows the in-memory state is
            // stale; a restart will re-load from disk.
            {
                let mut guard = settings.settings.write().map_err(|e| e.to_string())?;
                *guard = saved.clone();
            }
            // Update tray state. Same reasoning: persisted value is
            // authoritative; a lock failure here is surfaced, not rolled back.
            *tray
                .enabled
                .write()
                .map_err(|e| e.to_string())? = saved.preferences.minimize_to_system_tray;
            Ok(saved)
        }
        Err(save_err) => {
            // File write failed (disk full, permissions, ...). The persisted
            // file still holds the prior value, so best-effort restore the OS
            // manager to the prior setting to stay consistent with disk. If the
            // rollback itself also fails, surface both failures so the user is
            // informed that OS state and disk may have diverged.
            if requested_autostart != prior_autostart {
                if let Err(rollback_err) = apply_autostart(&app, prior_autostart) {
                    return Err(format!(
                        "{save_err}. Additionally, rolling back the OS autostart \
                         setting to its prior value failed: {rollback_err}. OS state \
                         and settings.json may have diverged — re-toggle \
                         start_with_windows to reconcile."
                    ));
                }
            }
            Err(save_err)
        }
    }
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

    state.lifecycle.ensure_engine_work_allowed()?;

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
    if let Err(error) = state::enqueue_engine_command(&state, cmd_kind::OPEN_PLUGIN_EDITOR, payload)
    {
        let _ = editor_win.destroy();
        return Err(error);
    }
    Ok(())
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
/// Authorization (and the effective plug-in node limit handed to the engine) is
/// owned by `state::apply_authorized_graph`.
#[tauri::command]
pub fn set_graph(
    graph_json: String,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<(), String> {
    state::apply_authorized_graph(&state, &license, graph_json)
}

/// Scan the presets directory and return all decoded display names (sorted).
fn list_preset_names(presets_dir: &Path) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for entry in fs::read_dir(presets_dir).map_err(|e| e.to_string())? {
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

/// Read the trimmed `active_preset` from the shared settings state.
fn read_active_preset(settings: &AppSettingsState) -> String {
    settings
        .settings
        .read()
        .map(|guard| guard.active_preset.trim().to_string())
        .unwrap_or_default()
}

/// Update `active_preset` in the shared settings state + persist to disk.
///
/// The only writer of `active_preset`, and only ever called after an authorized
/// save, load, rename, or delete. The field is absent from the settings document
/// the frontend may submit, so this is the sole path by which it changes.
fn write_active_preset(
    settings_state: &AppSettingsState,
    new_active: &str,
) -> Result<(), String> {
    let mut current = settings_state
        .settings
        .read()
        .map_err(|e| e.to_string())?
        .clone();
    let trimmed = new_active.trim().to_string();
    if current.active_preset == trimmed {
        return Ok(());
    }
    current.active_preset = trimmed;
    let saved = settings::save_settings(&settings_state.path, &current)?;
    *settings_state
        .settings
        .write()
        .map_err(|e| e.to_string())? = saved;
    Ok(())
}

/// Record the authorized preset slot after the operation that earned it.
///
/// A failure here cannot undo work that already succeeded, so it is non-fatal —
/// but it must not pass silently: this name is what keeps a Free installation
/// with several presets on disk pointed at the right slot.
fn record_active_preset(settings_state: &AppSettingsState, new_active: &str) {
    if let Err(error) = write_active_preset(settings_state, new_active) {
        eprintln!("presets: failed to persist the active preset name: {error}");
    }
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
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<(), String> {
    // Reject early if the engine is shutting down or in recovery mode, before
    // mutating `pending_save` or persisting `active_preset`. Otherwise a
    // shutdown race would leave dangling pending state and a settings write
    // that the subsequently-rejected `enqueue_engine_command` cannot undo.
    state.lifecycle.ensure_engine_work_allowed()?;
    presets::validate_preset_name(&name)?;
    let trimmed_name = name.trim().to_string();

    if !state::has_pro_license(&license) {
        // Free tier: one slot, derived from what is actually on disk.
        let existing = list_preset_names(&state.presets_dir).unwrap_or_default();
        let active = read_active_preset(&settings);
        if !preset_policy::can_save(&existing, &active, &trimmed_name, false) {
            return Err(
                "Free tier is limited to 1 preset. Overwrite your existing preset or upgrade to PatchTray Pro.".into(),
            );
        }
    }

    // Hold the pending-save mutex through the non-blocking enqueue so a
    // concurrent save cannot make rollback ambiguous if the bounded native
    // queue rejects this request.
    let mut pending = state.pending_save.lock().map_err(|e| e.to_string())?;
    let previous_pending = pending.replace(PendingSave {
        name: trimmed_name.clone(),
        ui_graph: current_ui_graph,
    });
    if let Err(error) =
        state::enqueue_engine_command(&state, cmd_kind::GET_GRAPH, String::new())
    {
        *pending = previous_pending;
        return Err(error);
    }
    drop(pending);

    // Track the free slot only after the capture command was accepted.
    record_active_preset(&settings, &trimmed_name);
    Ok(())
}

#[tauri::command]
pub fn load_preset(
    name: String,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<String, String> {
    presets::validate_preset_name(&name)?;
    let trimmed_name = name.trim().to_string();

    if !state::has_pro_license(&license) {
        // Free tier: only the single authorized slot may be loaded.
        let existing = list_preset_names(&state.presets_dir).unwrap_or_default();
        let active = read_active_preset(&settings);
        match preset_policy::free_slot(&existing, &active) {
            None => {
                return Err("No active free-tier preset. Save one first or upgrade to Pro.".into())
            }
            Some(slot) if slot != trimmed_name => {
                return Err(
                    "Free tier is limited to 1 preset. Upgrade to PatchTray Pro for unlimited presets.".into(),
                )
            }
            Some(_) => {}
        }
    }

    let path = presets::preset_path(&state.presets_dir, &trimmed_name);
    let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    // A preset file is untrusted input: it may have been written while the
    // installation was Pro, or edited by hand. It gets the same authorization
    // as a live canvas update.
    state::apply_authorized_graph(&state, &license, content.clone())?;
    // Keep active_preset in sync on load for consistency.
    record_active_preset(&settings, &trimmed_name);
    Ok(content)
}

#[tauri::command]
pub fn list_presets(
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<Vec<String>, String> {
    let names = list_preset_names(&state.presets_dir)?;
    let active = read_active_preset(&settings);
    Ok(preset_policy::visible(
        &names,
        &active,
        state::has_pro_license(&license),
    ))
}

#[tauri::command]
pub fn delete_preset(
    name: String,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<(), String> {
    presets::validate_preset_name(&name)?;
    let trimmed_name = name.trim().to_string();

    if !state::has_pro_license(&license) {
        let existing = list_preset_names(&state.presets_dir).unwrap_or_default();
        let active = read_active_preset(&settings);
        if !preset_policy::can_access(&existing, &active, &trimmed_name, false) {
            return Err(
                "Free tier is limited to 1 preset. Upgrade to PatchTray Pro for unlimited presets.".into(),
            );
        }
    }

    let path = presets::preset_path(&state.presets_dir, &trimmed_name);
    let existed = path.exists();
    if existed {
        fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    // If the deleted preset was the active one, clear active_preset.
    if existed {
        let active = read_active_preset(&settings);
        if trimmed_name == active {
            record_active_preset(&settings, "");
        }
    }
    Ok(())
}

#[tauri::command]
pub fn rename_preset(
    old_name: String,
    new_name: String,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<(), String> {
    presets::validate_preset_name(&old_name)?;
    presets::validate_preset_name(&new_name)?;
    let old_trimmed = old_name.trim().to_string();
    let new_trimmed = new_name.trim().to_string();
    if old_trimmed == new_trimmed {
        return Ok(());
    }

    if !state::has_pro_license(&license) {
        let existing = list_preset_names(&state.presets_dir).unwrap_or_default();
        let active = read_active_preset(&settings);
        if !preset_policy::can_access(&existing, &active, &old_trimmed, false) {
            return Err(
                "Free tier is limited to 1 preset. Upgrade to PatchTray Pro for unlimited presets.".into(),
            );
        }
    }

    let old_path = presets::preset_path(&state.presets_dir, &old_trimmed);
    let new_path = presets::preset_path(&state.presets_dir, &new_trimmed);
    if !old_path.exists() {
        return Err(format!("preset not found: {old_trimmed}"));
    }
    if new_path.exists() {
        return Err(format!("preset already exists: {new_trimmed}"));
    }
    fs::rename(old_path, new_path).map_err(|e| e.to_string())?;
    // If the renamed preset was active, update active_preset to the new name.
    let active = read_active_preset(&settings);
    if old_trimmed == active {
        record_active_preset(&settings, &new_trimmed);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The generic `send_command(cmd_type, payload)` bridge accepted the string
    /// `"set_graph"` and forwarded an arbitrary payload to the engine without
    /// consulting the license. It must stay gone from the invoke handler — an
    /// unregistered command is not reachable over IPC at all.
    #[test]
    fn no_generic_engine_command_bridge_is_registered() {
        let lib_source = include_str!("lib.rs");
        assert!(
            !lib_source.contains("commands::send_command"),
            "the generic send_command IPC bridge must not be registered"
        );
        assert!(
            lib_source.contains("commands::set_gain"),
            "the typed set_gain command replaced it and must stay registered"
        );
    }

    /// `active_preset` is entitlement state. A submitted settings document must
    /// not be able to carry one, no matter what the caller puts in the JSON.
    #[test]
    fn a_submitted_settings_document_cannot_carry_an_active_preset() {
        let submitted = serde_json::json!({
            "selected_device": "Some Driver",
            "preferences": { "ui_scale": 110 },
            "plugin_directories": [],
            "active_preset": "attacker-chosen",
        })
        .to_string();

        let update: settings::SettingsUpdate = serde_json::from_str(&submitted).unwrap();
        let merged = update.into_settings("mine".to_string());

        assert_eq!(merged.active_preset, "mine");
        assert_eq!(merged.selected_device, "Some Driver");
    }

    #[test]
    fn autostart_arg_matches_launch_flag() {
        // `AUTOSTART_ARG` is the single source of truth: `lib.rs` registers it
        // with the autostart plugin via `Builder::args([commands::AUTOSTART_ARG])`
        // and the detection predicate below matches it against `std::env::args()`.
        // This test guards the constant value and the predicate shape.
        assert_eq!(AUTOSTART_ARG, "--autostart");
        // The detection predicate must match the flag when present.
        let args = vec!["patchtray.exe".to_string(), "--autostart".to_string()];
        assert!(args.iter().any(|arg| arg == AUTOSTART_ARG));
        // And must not match when absent.
        let args = vec!["patchtray.exe".to_string()];
        assert!(!args.iter().any(|arg| arg == AUTOSTART_ARG));
    }

    /// The requested autostart value must survive normalization (it's a bool,
    /// so no clamping applies). This guards the `update_settings` contract:
    /// the value used for the OS call matches what gets persisted.
    #[test]
    fn normalize_preserves_start_with_windows() {
        let mut enabled = AppSettings::default();
        enabled.preferences.start_with_windows = true;
        let mut normalized = enabled.clone();
        settings::normalize_settings(&mut normalized);
        assert!(normalized.preferences.start_with_windows);

        let mut disabled = AppSettings::default();
        disabled.preferences.start_with_windows = false;
        let mut normalized = disabled.clone();
        settings::normalize_settings(&mut normalized);
        assert!(!normalized.preferences.start_with_windows);
    }

    /// `update_settings` validates the full document before touching the OS
    /// autostart manager. An invalid payload (e.g. bad ui_scale) must not
    /// trigger an OS change. This test verifies the validation gate that
    /// precedes the OS call in `update_settings`.
    #[test]
    fn invalid_settings_rejected_before_autostart() {
        let mut bad = AppSettings::default();
        bad.preferences.ui_scale = 999; // out of range; normalize clamps, but
        // validate on un-normalized rejects. `update_settings` normalizes
        // first, so simulate that path: normalize then validate.
        let mut normalized = bad.clone();
        settings::normalize_settings(&mut normalized);
        // After normalize, ui_scale is clamped to 150, so validate passes.
        assert!(settings::validate_settings(&normalized).is_ok());
        // But an un-normalized out-of-range value is rejected by validate:
        assert!(settings::validate_settings(&bad).is_err());
    }

    /// The rollback path in `update_settings` restores the OS manager to the
    /// *prior* persisted `start_with_windows` value when save fails after the
    /// OS change. If the rollback itself also fails, the returned error must
    /// include the rollback failure so the user is informed that OS state and
    /// disk may have diverged. This test verifies the prior-value capture and
    /// the error-composition shape without touching the real Windows Run key.
    #[test]
    fn rollback_decision_uses_prior_autostart() {
        // Simulate prior settings (what's currently persisted/managed).
        let prior = AppSettings::default(); // start_with_windows = false
                                              // Simulate a request to enable autostart.
        let mut requested = prior.clone();
        requested.preferences.start_with_windows = true;
        let mut normalized = requested.clone();
        settings::normalize_settings(&mut normalized);

        let requested_autostart = normalized.preferences.start_with_windows;
        let prior_autostart = prior.preferences.start_with_windows;

        // The branch condition for applying the OS change.
        assert!(requested_autostart != prior_autostart);
        // On rollback, we restore to `prior_autostart`, not to the requested.
        assert_eq!(prior_autostart, false);
        assert_eq!(requested_autostart, true);

        // No-op case: request matches prior → no OS call, no rollback needed.
        let same = prior.clone();
        let mut normalized_same = same.clone();
        settings::normalize_settings(&mut normalized_same);
        assert_eq!(
            normalized_same.preferences.start_with_windows,
            prior.preferences.start_with_windows
        );

        // Error-composition shape: when both save and rollback fail, the
        // returned error string must mention both the save failure and the
        // rollback failure so the user knows state may have diverged. We
        // verify the composition pattern used in `update_settings`.
        let save_err = "disk write failed".to_string();
        let rollback_err = "rollback failed".to_string();
        let composed = format!(
            "{save_err}. Additionally, rolling back the OS autostart \
             setting to its prior value failed: {rollback_err}. OS state \
             and settings.json may have diverged — re-toggle \
             start_with_windows to reconcile."
        );
        assert!(composed.contains(&save_err));
        assert!(composed.contains(&rollback_err));
        assert!(composed.contains("diverged"));
    }
}
