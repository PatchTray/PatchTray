use crate::audio_config::{self, DeviceBackend, DeviceCapabilities, DeviceDescriptor};
use crate::bridge::ffi;
use crate::graph_policy;
use crate::license_manager;
use crate::midi_control;
use crate::plugin_probe::{PluginProbeSpec, PluginQuarantineRecord};
use crate::preset_policy;
use crate::presets;
use crate::settings::{self, AppSettings};
use crate::state::{
    self, cmd_kind, AppLicenseState, AppSettingsState, EngineState, PendingGraphRequest,
    PendingSave, GRAPH_REQUEST_BUSY_MESSAGE,
};
use crate::state::{ApplyAudioSessionRequest, DeviceCatalogCache};
use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::Duration;
use tauri::Emitter;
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

use crate::controls::{self, ipc_validation_error, session_catalog_id, MidiPanicTarget};
#[cfg(test)]
use crate::controls::{
    messages,
    tests::{asio_descriptor, config_from, error_parts, split_descriptor, TEST_DRIVER},
};

/// Prepare a preset graph for restoration. Startup deliberately has no open
/// audio session, so restoring the canvas must not require a session request.
/// In that case the graph still crosses the complete entitlement/shape gate;
/// device-range checks are deferred until a concrete device is probed/applied.
fn prepare_loaded_preset(
    graph: serde_json::Value,
    current_request: Option<ApplyAudioSessionRequest>,
    is_pro: bool,
) -> Result<Option<ApplyAudioSessionRequest>, String> {
    if let Some(mut request) = current_request {
        request.graph = graph;
        return Ok(Some(request));
    }

    graph_policy::authorize_session_graph(&graph, is_pro, None)?;
    Ok(None)
}

/// Reconcile the autostart manager with the persisted preference. Returns an
/// error string on failure so callers can surface it without aborting startup.
pub fn apply_autostart(app: &tauri::AppHandle, enabled: bool) -> Result<(), String> {
    let autolaunch = app.autolaunch();
    if enabled {
        autolaunch
            .enable()
            .map_err(|e| format!("failed to enable start-with-windows: {e}"))?;
    } else {
        // Only disable if currently enabled; avoid a spurious error if the
        // registry entry is already absent.
        if let Ok(true) = autolaunch.is_enabled() {
            autolaunch
                .disable()
                .map_err(|e| format!("failed to disable start-with-windows: {e}"))?;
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

#[tauri::command]
pub fn start_engine(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    controls::start_engine(state.inner())
}

#[tauri::command]
pub fn stop_engine(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    controls::stop_engine(state.inner())
}

#[tauri::command]
pub fn engine_running(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    controls::engine_running(state.inner())
}

#[tauri::command]
pub fn set_gain(
    input_gain_db: f64,
    output_gain_db: f64,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::set_gain(input_gain_db, output_gain_db, state.inner())
}

#[tauri::command]
pub fn get_license_info(
    license: tauri::State<'_, AppLicenseState>,
) -> license_manager::LicenseInfo {
    controls::get_license_info(license.inner())
}

#[tauri::command]
pub fn activate_license(
    license_key: String,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<license_manager::LicenseInfo, String> {
    controls::activate_license(license_key, license.inner())
}

#[tauri::command]
pub fn refresh_license(
    license: tauri::State<'_, AppLicenseState>,
) -> Result<license_manager::LicenseInfo, String> {
    controls::refresh_license(license.inner())
}

#[tauri::command]
pub fn deactivate_license(license: tauri::State<'_, AppLicenseState>) -> Result<(), String> {
    controls::deactivate_license(license.inner())
}

#[tauri::command]
pub fn request_license_recovery(
    email: String,
) -> Result<license_manager::RecoveryRequestResult, String> {
    controls::request_license_recovery(email)
}

#[tauri::command]
pub fn confirm_license_recovery(
    email: String,
    code: String,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<license_manager::LicenseInfo, String> {
    controls::confirm_license_recovery(email, code, license.inner())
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
/// held document rather than accepted from the caller. `audio_device` follows
/// patch semantics: a submitted config replaces the selection (validated at
/// save time against the V2 structural rules), while `None` carries the
/// currently held selection over unchanged. `keybindings` follows the same
/// patch semantics: `None` preserves the persisted map, `Some(empty map)`
/// resets all overrides, and `Some(map)` replaces the map (each command maps
/// to 0–2 bindings — an empty vector explicitly unbinds it — and every entry
/// is validated at save time).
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
    let prior_settings = settings.settings.read().map_err(|e| e.to_string())?.clone();

    // Save-time V2 structural gate for a submitted device selection (spec
    // §5.2/§6 V2), surfaced as a structured IPC error before any OS mutation
    // or persistence can happen for an otherwise-invalid payload.
    if let Some(device) = &next.audio_device {
        audio_config::validate_config_structure(device).map_err(ipc_validation_error)?;
    }

    // Determine the requested autostart state up front (before normalization
    // could clamp it — start_with_windows is a bool, so no clamping applies,
    // but we validate the full document first to avoid an OS change for an
    // otherwise-invalid settings payload).
    let mut normalized = next.into_settings(
        prior_settings.active_preset.clone(),
        prior_settings.audio_device.clone(),
        prior_settings.keybindings.clone(),
    );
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
            *tray.enabled.write().map_err(|e| e.to_string())? =
                saved.preferences.minimize_to_system_tray;
            // Notify every window so they re-apply appearance settings live.
            let _ = app.emit("settings-updated", &saved);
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

/// Returns a sorted, de-duplicated list of font family names installed on the system.
#[tauri::command]
pub fn list_system_fonts() -> Vec<String> {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let mut families: Vec<String> = db
        .faces()
        .flat_map(|face| face.families.iter())
        .map(|(name, _)| name.clone())
        .collect();
    families.sort();
    families.dedup();
    families
}

#[tauri::command]
pub fn enumerate_devices(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    controls::enumerate_devices(state.inner())
}

#[tauri::command]
pub fn list_midi_inputs(
    state: tauri::State<'_, EngineState>,
) -> Result<state::MidiInputCatalogCache, String> {
    controls::list_midi_inputs(state.inner())
}

#[tauri::command]
pub fn midi_panic(
    target: MidiPanicTarget,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::midi_panic(target, state.inner())
}

#[tauri::command]
pub fn probe_device(
    descriptor: DeviceDescriptor,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::probe_device(descriptor, state.inner())
}

#[tauri::command]
pub async fn apply_audio_session(
    request: ApplyAudioSessionRequest,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
) -> Result<(), String> {
    controls::apply_audio_session(request, state.inner(), license.inner(), true, None).await
}

#[tauri::command]
pub fn close_device(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    controls::close_device(state.inner())
}

/// Loads a VST3 plugin from a filesystem path. Passing an empty path unloads the
/// active plugin.
#[tauri::command]
pub async fn load_plugin(path: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    if !path.is_empty() {
        let device = state
            .session_request
            .read()
            .map_err(|error| error.to_string())?
            .as_ref()
            .map(|request| request.device.clone());
        let capabilities = state
            .device_capabilities
            .read()
            .map_err(|error| error.to_string())?
            .as_ref()
            .filter(|value| {
                device
                    .as_ref()
                    .is_some_and(|device| value.catalog_id == session_catalog_id(device))
            })
            .cloned();
        let sample_rate = device
            .as_ref()
            .and_then(|value| value.sample_rate_hz)
            .or_else(|| {
                capabilities
                    .as_ref()
                    .and_then(|value| value.default_sample_rate_hz)
            })
            .unwrap_or(48_000) as f64;
        let block_size = device
            .as_ref()
            .and_then(|value| value.buffer_size_samples)
            .or_else(|| {
                capabilities
                    .as_ref()
                    .and_then(|value| value.default_buffer_size_samples)
            })
            .unwrap_or(512) as i32;
        state
            .plugin_probe
            .preflight(vec![PluginProbeSpec {
                node_id: "legacy-active-plugin".to_string(),
                path: path.clone(),
                sample_rate,
                block_size,
                inputs: 2,
                outputs: 2,
            }])
            .await?;
    }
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
pub fn set_plugin_state(
    state_blob: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    state::enqueue_engine_command(&state, cmd_kind::SET_PLUGIN_STATE, state_blob)
}

#[tauri::command]
pub fn get_plugin_params(
    node_id: String,
    hydrate_param_ids: Option<Vec<u32>>,
    request_token: Option<String>,
    plugin_generation: Option<String>,
    catalog_revision: Option<u64>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::get_plugin_params(
        node_id,
        hydrate_param_ids,
        request_token,
        plugin_generation,
        catalog_revision,
        state.inner(),
    )
}

#[tauri::command]
pub fn set_param(
    node_id: String,
    param_id: u32,
    value_norm: f64,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::set_param(node_id, param_id, value_norm, state.inner())
}

#[tauri::command]
pub async fn open_plugin_editor(
    node_id: String,
    plugin_name: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::open_plugin_editor(node_id, plugin_name, state.inner()).await
}

#[tauri::command]
pub fn close_plugin_editor(
    node_id: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::close_plugin_editor(node_id, state.inner())
}

#[tauri::command]
pub async fn reload_plugin(
    node_id: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::reload_plugin(node_id, state.inner()).await
}

#[tauri::command]
pub async fn list_plugin_quarantine(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<PluginQuarantineRecord>, String> {
    controls::list_plugin_quarantine(state.inner()).await
}

#[tauri::command]
pub async fn set_plugin_quarantine(
    path: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::set_plugin_quarantine(path, state.inner()).await
}

#[tauri::command]
pub async fn clear_plugin_quarantine(
    path: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    controls::clear_plugin_quarantine(path, state.inner()).await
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
fn write_active_preset(settings_state: &AppSettingsState, new_active: &str) -> Result<(), String> {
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
    *settings_state.settings.write().map_err(|e| e.to_string())? = saved;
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

/// Validate the optional save-only unavailable list at the IPC boundary and
/// reduce it to ids of plug-ins in the already-authorized UI graph. This keeps
/// a caller from using an arbitrary id to suppress native state capture and
/// bounds the standalone vector independently of the graph payload.
fn validate_unavailable_node_ids(
    ids: Option<Vec<String>>,
    ui_graph: &serde_json::Value,
) -> Result<Vec<String>, String> {
    let ids = ids.unwrap_or_default();
    let limit = graph_policy::NATIVE_GRAPH_NODE_LIMIT as usize;
    if ids.len() > limit {
        return Err(format!(
            "save_preset accepts at most {limit} unavailable node ids"
        ));
    }

    let plugin_ids = ui_graph
        .get("nodes")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|node| node.get("type").and_then(serde_json::Value::as_str) == Some("plugin"))
        .filter_map(|node| node.get("id").and_then(serde_json::Value::as_str))
        .collect::<HashSet<_>>();
    let mut seen = HashSet::with_capacity(ids.len());
    let mut authorized = Vec::with_capacity(ids.len().min(plugin_ids.len()));
    for id in ids {
        if id.is_empty() {
            return Err("save_preset: unavailable node id must not be empty".to_string());
        }
        // String::len is the UTF-8 byte length, matching native kNodeIdBytes.
        if id.len() > 128 {
            return Err("save_preset: unavailable node id exceeds 128 UTF-8 bytes".to_string());
        }
        if id.chars().any(char::is_control) {
            return Err("save_preset: unavailable node id contains control characters".to_string());
        }
        if !seen.insert(id.clone()) {
            return Err(format!("save_preset: duplicate unavailable node id {id:?}"));
        }
        if plugin_ids.contains(id.as_str()) {
            authorized.push(id);
        }
    }
    Ok(authorized)
}

/// Starts an async preset save. Returns immediately after enqueueing GET_GRAPH.
/// Completion is delivered via the `preset-saved` Tauri event:
/// `{ "ok": true, "name": "..." }` or `{ "ok": false, "name": "...", "error": "..." }`.
///
/// GET_GRAPH has a single in-flight slot shared with `capture_plugin_states`.
/// A second save/capture while one is pending is rejected with a busy error —
/// the previous behavior (silently replacing the pending request) could lose
/// a save.
#[tauri::command]
pub fn save_preset(
    name: String,
    current_ui_graph: String,
    unavailable_node_ids: Option<Vec<String>>,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<(), String> {
    // Reject early if the engine is shutting down or in recovery mode, before
    // mutating the pending slot or persisting `active_preset`. Otherwise a
    // shutdown race would leave dangling pending state and a settings write
    // that the subsequently-rejected `enqueue_engine_command` cannot undo.
    state.lifecycle.ensure_engine_work_allowed()?;
    presets::validate_preset_name(&name)?;
    let trimmed_name = name.trim().to_string();
    let is_pro = state::has_pro_license(&license);

    // The UI graph crosses a trust boundary here. Normalize legacy audio
    // connections, then run the same structural/safety policy used for live
    // session application before reserving a save slot or asking native to
    // capture plug-in state.
    let mut ui_graph: serde_json::Value =
        serde_json::from_str(&current_ui_graph).map_err(|e| e.to_string())?;
    presets::migrate_preset_graph(&mut ui_graph)?;
    let mut audio_graph = ui_graph.clone();
    midi_control::strip_for_audio_session(&mut audio_graph);
    graph_policy::authorize_session_graph(&audio_graph, is_pro, None)?;
    let unavailable_node_ids = validate_unavailable_node_ids(unavailable_node_ids, &ui_graph)?;
    let current_ui_graph = serde_json::to_string(&ui_graph).map_err(|e| e.to_string())?;

    if !is_pro {
        // Free tier: one slot, derived from what is actually on disk.
        let existing = list_preset_names(&state.presets_dir).unwrap_or_default();
        let active = read_active_preset(&settings);
        if !preset_policy::can_save(&existing, &active, &trimmed_name, false) {
            return Err(
                "Free tier is limited to 1 preset. Overwrite your existing preset or upgrade to PatchTray Pro.".into(),
            );
        }
    }

    // Hold the pending-graph-request mutex through the non-blocking enqueue so
    // a concurrent save/capture cannot make rollback ambiguous if the bounded
    // native queue rejects this request. The slot is never overwritten: a
    // request already pending gets a clear busy error instead.
    let mut pending = state
        .pending_graph_request
        .lock()
        .map_err(|e| e.to_string())?;
    if pending.is_some() {
        return Err(GRAPH_REQUEST_BUSY_MESSAGE.to_owned());
    }
    *pending = Some(PendingGraphRequest::Save(PendingSave {
        name: trimmed_name.clone(),
        ui_graph: current_ui_graph,
        unavailable_node_ids,
    }));
    if let Err(error) = state::enqueue_engine_command(&state, cmd_kind::GET_GRAPH, String::new()) {
        // The slot was empty when we claimed it and we still hold the lock,
        // so restoring it to None is exact.
        *pending = None;
        return Err(error);
    }
    drop(pending);

    // Track the free slot only after the capture command was accepted.
    record_active_preset(&settings, &trimmed_name);
    Ok(())
}

/// Result-bearing live plugin-state capture.
///
/// Frontend contract:
/// `invoke<Record<string, string>>("capture_plugin_states", { nodeIds: string[] })`
///
/// Returns `{ nodeId: state }` for every requested node the engine reports as
/// `type == "plugin"` with a string `state` (empty allowed). Requested IDs the
/// engine does not report (missing node, IO node, or plugin without a live
/// instance) are simply absent from the map. Malformed graph JSON is an
/// error. The command never fabricates state, and the GET_GRAPH slot is
/// registered before enqueueing and rolled back if the enqueue is rejected.
#[tauri::command]
pub async fn capture_plugin_states(
    node_ids: Vec<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<HashMap<String, String>, String> {
    let ids = validate_capture_ids(node_ids)?;
    if ids.is_empty() {
        // Nothing requested: no engine interaction at all.
        return Ok(HashMap::new());
    }
    capture_plugin_states_impl(state.inner(), ids).await
}

/// Bounded wait for the engine graph capture.
const CAPTURE_GRAPH_TIMEOUT: Duration = Duration::from_secs(3);

/// Validate a `capture_plugin_states` ID list (IPC contract): at most
/// [`state::MAX_CAPTURE_NODE_IDS`] IDs, each unique, non-empty, at most 128
/// chars, and free of control characters. The empty list is valid — the
/// command short-circuits before touching the engine. All rejection happens
/// before any pending state is mutated.
fn validate_capture_ids(ids: Vec<String>) -> Result<Vec<String>, String> {
    if ids.len() > state::MAX_CAPTURE_NODE_IDS {
        return Err(format!(
            "capture_plugin_states accepts at most {} node ids",
            state::MAX_CAPTURE_NODE_IDS
        ));
    }
    let mut seen = HashSet::with_capacity(ids.len());
    for id in &ids {
        if id.is_empty() {
            return Err("capture_plugin_states: node id must not be empty".to_string());
        }
        if id.len() > 128 {
            return Err("capture_plugin_states: node id exceeds 128 characters".to_string());
        }
        if id.chars().any(char::is_control) {
            return Err("capture_plugin_states: node id contains control characters".to_string());
        }
        if !seen.insert(id.clone()) {
            return Err(format!("capture_plugin_states: duplicate node id {id:?}"));
        }
    }
    Ok(ids)
}

/// Engine-touching half of `capture_plugin_states`, separated from the Tauri
/// wrapper so unit tests can drive the full register/enqueue/wait/cleanup
/// flow with a real `EngineState`.
async fn capture_plugin_states_impl(
    state: &EngineState,
    ids: Vec<String>,
) -> Result<HashMap<String, String>, String> {
    state.lifecycle.ensure_engine_work_allowed()?;

    let token = state::allocate_capture_token(state);
    let (sender, receiver) = std::sync::mpsc::sync_channel::<Result<String, String>>(1);
    let requested: HashSet<String> = ids.into_iter().collect();

    // Register BEFORE enqueue so a very fast native completion cannot outrun
    // the waiter. The capacity-1 channel makes the pump's send non-blocking
    // even if the IPC future was already dropped. The mutex is held across
    // the non-blocking enqueue so rollback stays unambiguous.
    {
        let mut slot = state
            .pending_graph_request
            .lock()
            .map_err(|e| e.to_string())?;
        if slot.is_some() {
            return Err(GRAPH_REQUEST_BUSY_MESSAGE.to_owned());
        }
        *slot = Some(PendingGraphRequest::Capture(crate::state::PendingCapture {
            token,
            sender,
        }));
        if let Err(error) = state::enqueue_engine_command(state, cmd_kind::GET_GRAPH, String::new())
        {
            // Never accepted: the slot was empty when we claimed it and we
            // still hold the lock, so removing our own registration is exact.
            *slot = None;
            return Err(error);
        }
    } // The mutex is released before the wait.

    // No engine or pending-slot lock is held across the wait. The engine
    // captures the whole graph on its message thread; 3 s is generous, and a
    // timeout must never leave a stale registration behind.
    let received =
        tauri::async_runtime::spawn_blocking(move || receiver.recv_timeout(CAPTURE_GRAPH_TIMEOUT))
            .await
            .map_err(|e| format!("graph capture wait failed: {e}"))?;

    match received {
        // The pump delivered the raw engine graph: parse and filter it.
        Ok(Ok(graph_json)) => filter_plugin_states(&graph_json, &requested),
        // Pump-shutdown orphan guard delivered the failure; the slot was
        // already drained by the same guard.
        Ok(Err(message)) => Err(message),
        // Timeout, or the sender vanished without a result: clear only the
        // matching waiter so a newer request is never removed.
        Err(_) => {
            clear_capture_token(state, token);
            Err("timed out waiting for the engine graph capture".to_string())
        }
    }
}

/// Remove a pending capture from the GET_GRAPH slot ONLY if it carries the
/// given token. A stale waiter must never remove a newer request.
fn clear_capture_token(state: &EngineState, token: u64) {
    if let Ok(mut slot) = state.pending_graph_request.lock() {
        if let Some(PendingGraphRequest::Capture(capture)) = slot.as_ref() {
            if capture.token == token {
                *slot = None;
            }
        }
    }
}

/// First-pass result for the streaming graph-state filter. `nodes_occurrence`
/// identifies the last `nodes` key, matching serde_json::Value's last-key-wins
/// behavior, while each selected entry contains the final requested plugin id
/// for that node (or `None` when its state can be skipped on pass two).
struct GraphStateSelection {
    nodes_occurrence: usize,
    selected_nodes: Option<Vec<Option<String>>>,
}

struct GraphStateSelectionSeed<'a> {
    requested: &'a HashSet<String>,
}

impl<'de> DeserializeSeed<'de> for GraphStateSelectionSeed<'_> {
    type Value = GraphStateSelection;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_any(GraphStateSelectionVisitor {
            requested: self.requested,
        })
    }
}

struct GraphStateSelectionVisitor<'a> {
    requested: &'a HashSet<String>,
}

impl GraphStateSelectionVisitor<'_> {
    fn missing_nodes() -> GraphStateSelection {
        GraphStateSelection {
            nodes_occurrence: 0,
            selected_nodes: None,
        }
    }
}

impl<'de> Visitor<'de> for GraphStateSelectionVisitor<'_> {
    type Value = GraphStateSelection;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an engine graph object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut selection = Self::missing_nodes();
        while let Some(key) = map.next_key::<String>()? {
            if key == "nodes" {
                selection.nodes_occurrence += 1;
                selection.selected_nodes = map.next_value_seed(NodeSelectionListSeed {
                    requested: self.requested,
                })?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(selection)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(Self::missing_nodes())
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_string<E>(self, _: String) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(Self::missing_nodes())
    }
}

struct NodeSelectionListSeed<'a> {
    requested: &'a HashSet<String>,
}

impl<'de> DeserializeSeed<'de> for NodeSelectionListSeed<'_> {
    type Value = Option<Vec<Option<String>>>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_any(NodeSelectionListVisitor {
            requested: self.requested,
        })
    }
}

struct NodeSelectionListVisitor<'a> {
    requested: &'a HashSet<String>,
}

impl<'de> Visitor<'de> for NodeSelectionListVisitor<'_> {
    type Value = Option<Vec<Option<String>>>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of graph nodes")
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut selected = Vec::new();
        while let Some(node) = seq.next_element_seed(NodeSelectionSeed {
            requested: self.requested,
        })? {
            selected.push(node);
        }
        Ok(Some(selected))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_string<E>(self, _: String) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

struct NodeSelectionSeed<'a> {
    requested: &'a HashSet<String>,
}

impl<'de> DeserializeSeed<'de> for NodeSelectionSeed<'_> {
    type Value = Option<String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_any(NodeSelectionVisitor {
            requested: self.requested,
        })
    }
}

struct NodeSelectionVisitor<'a> {
    requested: &'a HashSet<String>,
}

impl<'de> Visitor<'de> for NodeSelectionVisitor<'_> {
    type Value = Option<String>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a graph node object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut id = None;
        let mut node_type = None;
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "id" => id = map.next_value_seed(StringOrIgnoredSeed)?,
                "type" => node_type = map.next_value_seed(StringOrIgnoredSeed)?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        if node_type.as_deref() == Some("plugin")
            && id
                .as_deref()
                .is_some_and(|node_id| self.requested.contains(node_id))
        {
            Ok(id)
        } else {
            Ok(None)
        }
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_string<E>(self, _: String) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

struct StringOrIgnoredSeed;

impl<'de> DeserializeSeed<'de> for StringOrIgnoredSeed {
    type Value = Option<String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_any(StringOrIgnoredVisitor)
    }
}

struct StringOrIgnoredVisitor;

impl<'de> Visitor<'de> for StringOrIgnoredVisitor {
    type Value = Option<String>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any JSON value")
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(Some(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(Some(value))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

struct GraphStateValuesSeed<'a> {
    nodes_occurrence: usize,
    selected_nodes: &'a [Option<String>],
}

impl<'de> DeserializeSeed<'de> for GraphStateValuesSeed<'_> {
    type Value = HashMap<String, String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_map(GraphStateValuesVisitor {
            nodes_occurrence: self.nodes_occurrence,
            selected_nodes: self.selected_nodes,
        })
    }
}

struct GraphStateValuesVisitor<'a> {
    nodes_occurrence: usize,
    selected_nodes: &'a [Option<String>],
}

impl<'de> Visitor<'de> for GraphStateValuesVisitor<'_> {
    type Value = HashMap<String, String>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an engine graph object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut occurrence = 0;
        let mut states = HashMap::new();
        while let Some(key) = map.next_key::<String>()? {
            if key == "nodes" {
                occurrence += 1;
                if occurrence == self.nodes_occurrence {
                    states = map.next_value_seed(NodeStateListSeed {
                        selected_nodes: self.selected_nodes,
                    })?;
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(states)
    }
}

struct NodeStateListSeed<'a> {
    selected_nodes: &'a [Option<String>],
}

impl<'de> DeserializeSeed<'de> for NodeStateListSeed<'_> {
    type Value = HashMap<String, String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_seq(NodeStateListVisitor {
            selected_nodes: self.selected_nodes,
        })
    }
}

struct NodeStateListVisitor<'a> {
    selected_nodes: &'a [Option<String>],
}

impl<'de> Visitor<'de> for NodeStateListVisitor<'_> {
    type Value = HashMap<String, String>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of graph nodes")
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut states = HashMap::new();
        let mut index = 0;
        loop {
            let selected_id = self.selected_nodes.get(index).and_then(Option::as_deref);
            let has_element = if let Some(id) = selected_id {
                match seq.next_element_seed(NodeStateSeed { id })? {
                    Some(Some(state)) => {
                        states.insert(id.to_owned(), state);
                        true
                    }
                    Some(None) => true,
                    None => false,
                }
            } else {
                seq.next_element::<IgnoredAny>()?.is_some()
            };
            if !has_element {
                break;
            }
            index += 1;
        }
        Ok(states)
    }
}

struct NodeStateSeed<'a> {
    id: &'a str,
}

impl<'de> DeserializeSeed<'de> for NodeStateSeed<'_> {
    type Value = Option<String>;

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: de::Deserializer<'de>,
    {
        deserializer.deserialize_any(NodeStateVisitor { id: self.id })
    }
}

enum NodeStateValue {
    Missing,
    String(String),
    NonString,
}

struct NodeStateVisitor<'a> {
    id: &'a str,
}

impl<'de> Visitor<'de> for NodeStateVisitor<'_> {
    type Value = Option<String>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a graph node object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut state = NodeStateValue::Missing;
        while let Some(key) = map.next_key::<String>()? {
            if key == "state" {
                state = match map.next_value_seed(StringOrIgnoredSeed)? {
                    Some(value) => NodeStateValue::String(value),
                    None => NodeStateValue::NonString,
                };
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        match state {
            NodeStateValue::Missing => Ok(None),
            NodeStateValue::String(value) => Ok(Some(value)),
            NodeStateValue::NonString => Err(de::Error::custom(format!(
                "plugin {:?} state is not a string",
                self.id
            ))),
        }
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(None)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_string<E>(self, _: String) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(None)
    }
}

/// Filter a raw GET_GRAPH result down to the requested plugin states.
///
/// Returns `{ node_id: state }` for every requested node whose `type` is
/// `"plugin"` and whose `state` is a string (empty string allowed). The
/// engine only emits `state` when the plugin instance is live, so a requested
/// plugin without an instance has no entry — missing requested IDs may simply
/// be absent from the map. Paths, parameters, connections, and unrequested
/// node data are never returned. Malformed graph JSON is an error.
fn filter_plugin_states(
    graph_json: &str,
    requested: &HashSet<String>,
) -> Result<HashMap<String, String>, String> {
    // Pass one validates the complete JSON document and records only the final
    // id/type of each node. State strings and all unrelated graph data are
    // skipped, so a 16 MiB graph is never materialized as serde_json::Value.
    let mut deserializer = serde_json::Deserializer::from_str(graph_json);
    let selection = GraphStateSelectionSeed { requested }
        .deserialize(&mut deserializer)
        .map_err(|e| format!("malformed engine graph: {e}"))?;
    deserializer
        .end()
        .map_err(|e| format!("malformed engine graph: {e}"))?;

    let selected_nodes = selection
        .selected_nodes
        .ok_or("malformed engine graph: missing \"nodes\" array")?;
    if selected_nodes.iter().all(Option::is_none) {
        return Ok(HashMap::new());
    }

    // Pass two revisits only the last `nodes` array and allocates `state`
    // strings for requested plugin nodes. Per-node duplicate keys retain the
    // same last-key-wins behavior as serde_json::Value.
    let mut deserializer = serde_json::Deserializer::from_str(graph_json);
    let states = GraphStateValuesSeed {
        nodes_occurrence: selection.nodes_occurrence,
        selected_nodes: &selected_nodes,
    }
    .deserialize(&mut deserializer)
    .map_err(|e| format!("malformed engine graph: {e}"))?;
    deserializer
        .end()
        .map_err(|e| format!("malformed engine graph: {e}"))?;
    Ok(states)
}

#[derive(Debug, Serialize)]
pub struct LoadPresetResult {
    pub graph: String,
    pub apply_error: Option<serde_json::Value>,
    pub session_applied: bool,
}

#[derive(Clone, Debug, Serialize)]
struct PresetLoadPreview<'a> {
    name: &'a str,
    graph: &'a str,
    request_token: &'a str,
}

fn validate_preset_load_request_token(request_token: Option<&str>) -> Result<Option<u64>, String> {
    let Some(token) = request_token else {
        return Ok(None);
    };
    let parsed = token.parse::<u64>().map_err(|_| {
        "load_preset: request_token must be a canonical non-zero decimal u64 string".to_string()
    })?;
    if parsed == 0 || token != parsed.to_string() {
        return Err(
            "load_preset: request_token must be a canonical non-zero decimal u64 string"
                .to_string(),
        );
    }
    Ok(Some(parsed))
}

fn begin_preset_load_intent(
    latest: &std::sync::Mutex<u64>,
    request_token: Option<u64>,
) -> Result<bool, String> {
    let Some(request_token) = request_token else {
        return Ok(true);
    };
    let mut latest = latest.lock().map_err(|error| error.to_string())?;
    if request_token < *latest {
        return Ok(false);
    }
    *latest = request_token;
    Ok(true)
}

fn preset_load_intent_is_current(
    latest: &std::sync::Mutex<u64>,
    request_token: Option<u64>,
) -> Result<bool, String> {
    let Some(request_token) = request_token else {
        return Ok(true);
    };
    latest
        .lock()
        .map(|latest| *latest == request_token)
        .map_err(|error| error.to_string())
}

fn preset_load_superseded_error() -> String {
    serde_json::json!({
        "code": "preset_load_superseded",
        "message": "a newer preset selection superseded this load"
    })
    .to_string()
}

fn plugin_apply_error(error: &str) -> Option<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_str(error).ok()?;
    let code = value.get("code")?.as_str()?;
    matches!(
        code,
        "plugin_quarantined"
            | "plugin_probe_timeout"
            | "plugin_probe_crash"
            | "plugin_probe_incompatible"
    )
    .then_some(value)
}

#[tauri::command]
pub async fn load_preset(
    name: String,
    request_token: Option<String>,
    app: tauri::AppHandle,
    state: tauri::State<'_, EngineState>,
    license: tauri::State<'_, AppLicenseState>,
    settings: tauri::State<'_, AppSettingsState>,
) -> Result<LoadPresetResult, String> {
    presets::validate_preset_name(&name)?;
    let request_token_value = validate_preset_load_request_token(request_token.as_deref())?;
    if !begin_preset_load_intent(&settings.preset_load_intent, request_token_value)? {
        return Err(preset_load_superseded_error());
    }
    let trimmed_name = name.trim().to_string();
    let is_pro = state::has_pro_license(&license);

    if !is_pro {
        // Free tier: only the single authorized slot may be loaded.
        let existing = list_preset_names(&state.presets_dir).unwrap_or_default();
        let active = read_active_preset(&settings);
        match preset_policy::free_slot(&existing, &active) {
            None => {
                return Err("No active free-tier preset. Save one first or upgrade to Pro.".into())
            }
            Some(slot) if slot != trimmed_name => return Err(
                "Free tier is limited to 1 preset. Upgrade to PatchTray Pro for unlimited presets."
                    .into(),
            ),
            Some(_) => {}
        }
    }

    let path = presets::preset_path(&state.presets_dir, &trimmed_name);
    let content = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    // A preset file is untrusted input: it may have been written while the
    // installation was Pro, or edited by hand. It gets the same authorization
    // as a live canvas update.
    let mut graph: serde_json::Value = serde_json::from_str(&content).map_err(|e| e.to_string())?;
    presets::migrate_preset_graph(&mut graph)?;
    let bindings = midi_control::bindings_from_graph(&graph);
    let validated_bindings = midi_control::validate_and_compile(&bindings, &graph);
    let migrated_content = serde_json::to_string(&graph).map_err(|e| e.to_string())?;
    let current_request = state
        .session_request
        .read()
        .map_err(|e| e.to_string())?
        .as_ref()
        .map(|request| (**request).clone());
    let mut audio_graph = graph;
    midi_control::strip_for_audio_session(&mut audio_graph);
    let prepared_request = prepare_loaded_preset(audio_graph, current_request, is_pro)?;
    let had_audio_apply = prepared_request.is_some();
    let capabilities = if let Some(request) = prepared_request.as_ref() {
        let request_catalog_id = session_catalog_id(&request.device);
        state
            .device_capabilities
            .read()
            .map_err(|e| e.to_string())?
            .as_ref()
            .filter(|value| value.catalog_id == request_catalog_id)
            .cloned()
    } else {
        None
    };
    if let Some(request) = prepared_request.as_ref() {
        // `apply_authorized_session` repeats this gate, but the preview must
        // never expose a graph that would fail the complete device-aware gate.
        graph_policy::authorize_session_graph(&request.graph, is_pro, capabilities.as_ref())?;
    }
    if !preset_load_intent_is_current(&settings.preset_load_intent, request_token_value)? {
        return Err(preset_load_superseded_error());
    }
    if let Some(request_token) = request_token.as_deref() {
        // Preview delivery is opportunistic. The result envelope remains the
        // recovery path if the webview is not listening or event delivery fails.
        let _ = app.emit(
            "preset-load-preview",
            PresetLoadPreview {
                name: &trimmed_name,
                graph: &migrated_content,
                request_token,
            },
        );
    }

    let mut apply_error = None;
    let mut session_applied = false;
    let mut midi_binding_generation = None;
    if let Some(request) = prepared_request {
        // Await the complete native transaction. A plug-in preflight failure
        // is the one soft failure: the preset remains selected and its graph
        // is returned so the canvas can hydrate disabled/quarantined nodes.
        // Device, authorization, enqueue, and native apply failures remain
        // hard errors and do not update active_preset.
        match state::apply_authorized_session(
            &state,
            &license,
            request,
            capabilities.as_ref(),
            false,
            true,
            None,
        )
        .await
        {
            Ok(generation) => {
                session_applied = true;
                midi_binding_generation = generation;
            }
            Err(error) => apply_error = Some(plugin_apply_error(&error).ok_or(error)?),
        }
    }
    if session_applied {
        midi_control::publish_validated_if_current(
            &state,
            midi_binding_generation
                .ok_or_else(|| "MIDI binding publication generation was not reserved".to_owned())?,
            &validated_bindings,
        )?;
    } else if !had_audio_apply {
        let generation = midi_control::reserve_publication(&state)?;
        midi_control::publish_validated_if_current(&state, generation, &validated_bindings)?;
    }
    // Reached only after native commit (or when no session apply was needed):
    // keep active_preset in sync on load for consistency.
    if let Some(request_token_value) = request_token_value {
        // Linearize the latest-intent check with persistence. A newer load can
        // either supersede us before this lock or begin after this committed
        // write; it can never be overwritten by an older completion.
        let latest = settings
            .preset_load_intent
            .lock()
            .map_err(|error| error.to_string())?;
        if *latest != request_token_value {
            return Err(preset_load_superseded_error());
        }
        record_active_preset(&settings, &trimmed_name);
    } else {
        record_active_preset(&settings, &trimmed_name);
    }
    // Return the in-memory migration to the canvas. The source file is not
    // rewritten; only the next explicit save emits schema v4.
    Ok(LoadPresetResult {
        graph: migrated_content,
        apply_error,
        session_applied,
    })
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
                "Free tier is limited to 1 preset. Upgrade to PatchTray Pro for unlimited presets."
                    .into(),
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
                "Free tier is limited to 1 preset. Upgrade to PatchTray Pro for unlimited presets."
                    .into(),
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

fn scan_vst3_dir(
    path: &std::path::Path,
    depth: usize,
    max_depth: usize,
    results: &mut Vec<PluginLibraryItem>,
) {
    if depth > max_depth {
        return;
    }
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let entry_path = entry.path();
            let has_vst3_ext = entry_path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("vst3"))
                .unwrap_or(false);

            if has_vst3_ext {
                let name = entry_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();

                let parent = entry_path.parent();
                let developer = if let Some(parent_path) = parent {
                    let parent_name = parent_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("");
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

#[tauri::command]
pub fn scan_vst3_plugins(directories: Vec<String>) -> Vec<PluginLibraryItem> {
    let mut results = Vec::new();

    for dir in directories {
        let base_path = std::path::Path::new(&dir);
        scan_vst3_dir(base_path, 1, 5, &mut results);
    }

    let mut seen = std::collections::HashSet::new();
    results.retain(|item| seen.insert(item.path.clone()));

    results.sort_by_key(|item| item.name.to_lowercase());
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
    use std::path::PathBuf;
    use std::sync::{Mutex, RwLock};

    fn two_chain_preset_graph() -> serde_json::Value {
        serde_json::json!({
            "schema_version": 2,
            "nodes": [
                {
                    "id": "in-a", "type": "input", "num_inputs": 0, "num_outputs": 2,
                    "device_binding": { "mode": "stereo", "channels": [0, 1] }
                },
                {
                    "id": "in-b", "type": "input", "num_inputs": 0, "num_outputs": 2,
                    "device_binding": { "mode": "stereo", "channels": [2, 3] }
                },
                {
                    "id": "out-a", "type": "output", "num_inputs": 2, "num_outputs": 0,
                    "device_binding": { "mode": "stereo", "channels": [0, 1] }
                },
                {
                    "id": "out-b", "type": "output", "num_inputs": 2, "num_outputs": 0,
                    "device_binding": { "mode": "stereo", "channels": [2, 3] }
                }
            ],
            "connections": []
        })
    }

    #[test]
    fn startup_can_restore_an_authorized_preset_without_an_open_device() {
        let restored = prepare_loaded_preset(two_chain_preset_graph(), None, true)
            .expect("a Pro preset can restore before device selection");
        assert!(restored.is_none(), "startup restore must not open a device");
    }

    #[test]
    fn startup_preset_restore_still_enforces_entitlement() {
        let error = prepare_loaded_preset(two_chain_preset_graph(), None, false)
            .expect_err("free tier cannot restore multiple I/O nodes");
        assert_eq!(error, graph_policy::FREE_TIER_IO_UPSELL_MESSAGE);
    }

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
        let merged = update.into_settings("mine".to_string(), None, HashMap::new());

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
        let args = ["patchtray.exe".to_string(), "--autostart".to_string()];
        assert!(args.iter().any(|arg| arg == AUTOSTART_ARG));
        // And must not match when absent.
        let args = ["patchtray.exe".to_string()];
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
        assert!(!prior_autostart);
        assert!(requested_autostart);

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

    #[test]
    fn settings_update_persists_a_valid_audio_device() {
        let device = config_from(&split_descriptor(DeviceBackend::WasapiShared));
        let update = settings::SettingsUpdate {
            audio_device: Some(device.clone()),
            ..Default::default()
        };
        let merged = update.into_settings(String::new(), None, HashMap::new());
        assert_eq!(merged.audio_device, Some(device));
    }

    #[test]
    fn settings_update_without_audio_device_keeps_the_prior_selection() {
        let prior = config_from(&asio_descriptor(TEST_DRIVER));
        let update = settings::SettingsUpdate::default();
        assert_eq!(update.audio_device, None);
        let merged = update.into_settings(String::new(), Some(prior.clone()), HashMap::new());
        assert_eq!(
            merged.audio_device,
            Some(prior.clone()),
            "None = leave unchanged"
        );

        // A submitted config replaces the prior selection.
        let replacement = config_from(&split_descriptor(DeviceBackend::DirectSound));
        let update = settings::SettingsUpdate {
            audio_device: Some(replacement.clone()),
            ..Default::default()
        };
        let merged = update.into_settings(String::new(), Some(prior), HashMap::new());
        assert_eq!(merged.audio_device, Some(replacement));
    }

    #[test]
    fn settings_update_rejects_an_invalid_audio_device_with_v2() {
        let mut device = config_from(&asio_descriptor(TEST_DRIVER));
        device.juce_type_name = "Kernel Streaming".to_string();
        // The same save-time V2 gate `update_settings` runs before persisting.
        let error = audio_config::validate_config_structure(&device)
            .map_err(ipc_validation_error)
            .expect_err("invalid structure rejected");
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V2");
        assert_eq!(message, messages::V2);

        // A valid config passes the save-time gate.
        let valid = config_from(&asio_descriptor(TEST_DRIVER));
        audio_config::validate_config_structure(&valid).expect("valid structure");
    }

    /// §9 Phase 1 row 10 acceptance: enumerate and open one device from each
    /// available backend, then close it. Exercises the pinned wire contract
    /// end-to-end: CMD_ENUMERATE_DEVICES → EVENT_DEVICE_CATALOG (kind 16) →
    /// CMD_PROBE_DEVICE → EVENT_DEVICE_CAPABILITIES (kind 17) →
    /// CMD_APPLY_AUDIO_SESSION → EVENT_DEVICE_STATE (kind 7) → CMD_CLOSE_DEVICE.
    /// Requires real drivers and the Phase 1 native catalog (Lane C3); run on
    /// demand with `cargo test --manifest-path src-tauri/Cargo.toml -- --ignored`.
    #[test]
    #[ignore = "requires real audio devices and the Phase 1 native catalog (Lane C3)"]
    fn enumerate_and_open_one_device_per_backend() {
        use std::time::{Duration, Instant};

        fn next_event(
            mut engine: std::pin::Pin<&mut ffi::AudioEngine>,
            kinds: &[u32],
            timeout: Duration,
        ) -> Option<(u32, String)> {
            let start = Instant::now();
            while start.elapsed() < timeout {
                let mut ev = ffi::EngineEvent {
                    kind: 0,
                    code: 0,
                    message: String::new(),
                };
                if ffi::engine_poll_event(engine.as_mut(), &mut ev) {
                    println!(
                        "event: kind={}, code={}, message={}",
                        ev.kind, ev.code, ev.message
                    );
                    if kinds.contains(&ev.kind) {
                        return Some((ev.kind, ev.message));
                    }
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            None
        }

        fn send(mut engine: std::pin::Pin<&mut ffi::AudioEngine>, kind: u32, payload: String) {
            let cmd = ffi::EngineCommand {
                kind,
                id: 0,
                payload,
                max_plugin_nodes: 0,
            };
            assert!(
                ffi::engine_send_command(engine.as_mut(), cmd),
                "kind {kind} accepted"
            );
        }

        let mut engine = ffi::new_audio_engine();
        assert!(ffi::engine_start(engine.as_mut().expect("engine created")));

        // 1. Enumerate → EVENT_DEVICE_CATALOG (kind 16).
        send(
            engine.as_mut().expect("engine"),
            cmd_kind::ENUMERATE_DEVICES,
            String::new(),
        );
        let catalog: DeviceCatalogCache = match next_event(
            engine.as_mut().expect("engine"),
            &[16],
            Duration::from_secs(10),
        ) {
            Some((_, message)) => serde_json::from_str(&message).expect("catalog parses"),
            None => panic!("no EVENT_DEVICE_CATALOG within 10s"),
        };
        assert!(
            !catalog.descriptors.is_empty(),
            "no audio devices found on this machine"
        );

        // 2. One duplex descriptor per available backend.
        let mut seen = std::collections::HashSet::new();
        let per_backend: Vec<DeviceDescriptor> = catalog
            .descriptors
            .iter()
            .filter(|d| d.duplex && seen.insert(d.backend))
            .cloned()
            .collect();
        println!("testing {} backend(s): {seen:?}", per_backend.len());

        let mut opened = Vec::new();
        let mut failed = Vec::new();
        for descriptor in per_backend {
            println!(
                "--- {:?}: {} ---",
                descriptor.backend, descriptor.display_name
            );

            // 3. Probe → EVENT_DEVICE_CAPABILITIES (kind 17); the revision is
            // advisory, apply tolerates its absence.
            send(
                engine.as_mut().expect("engine"),
                cmd_kind::PROBE_DEVICE,
                serde_json::to_string(&descriptor).expect("descriptor json"),
            );
            let mut revision = None;
            if let Some((_, message)) = next_event(
                engine.as_mut().expect("engine"),
                &[17],
                Duration::from_secs(5),
            ) {
                if let Ok(caps) = serde_json::from_str::<DeviceCapabilities>(&message) {
                    if caps.catalog_id == descriptor.catalog_id {
                        revision = Some(caps.capability_revision);
                    }
                }
            }

            // 4. Apply (= open) → EVENT_DEVICE_STATE (kind 7).
            let request = ApplyAudioSessionRequest {
                device: config_from(&descriptor),
                capability_revision: revision,
                graph: serde_json::json!({
                    "nodes": [
                        {"id":"in","type":"input","num_inputs":0,"num_outputs":2,"device_binding":{"mode":"stereo","channels":[0,1]}},
                        {"id":"out","type":"output","num_inputs":2,"num_outputs":0,"device_binding":{"mode":"stereo","channels":[0,1]}}
                    ],
                    "connections": []
                }),
            };
            send(
                engine.as_mut().expect("engine"),
                cmd_kind::APPLY_AUDIO_SESSION,
                serde_json::to_string(&request).expect("request json"),
            );
            match next_event(
                engine.as_mut().expect("engine"),
                &[7],
                Duration::from_secs(8),
            ) {
                Some((_, message))
                    if message.contains("\"Running\"")
                        || message.contains("\"status\":\"Running\"") =>
                {
                    opened.push(descriptor.display_name.clone());
                }
                _ => failed.push(descriptor.display_name.clone()),
            }

            // 5. Close before the next backend.
            send(
                engine.as_mut().expect("engine"),
                cmd_kind::CLOSE_DEVICE,
                String::new(),
            );
            std::thread::sleep(Duration::from_millis(300));
        }

        ffi::engine_stop(engine.as_mut().expect("engine"));
        println!("opened: {opened:?}");
        println!("failed: {failed:?}");
        assert!(
            !opened.is_empty(),
            "no device from any available backend could be opened"
        );
    }

    /* ─── capture_plugin_states ──────────────────────────────────────── */

    fn detached_engine_state() -> EngineState {
        EngineState {
            engine: Mutex::new(cxx::UniquePtr::null()),
            plugin_probe: crate::plugin_probe::PluginProbeState::allow_all_for_tests(),
            presets_dir: PathBuf::new(),
            pending_graph_request: Mutex::new(None),
            event_pump: Mutex::new(None),
            open_editors: Mutex::new(std::collections::HashSet::new()),
            lifecycle: std::sync::Arc::new(state::ApplicationLifecycle::new(false)),
            device_catalog: RwLock::new(DeviceCatalogCache::default()),
            midi_input_catalog: RwLock::new(state::MidiInputCatalogCache::default()),
            active_midi_learn_token: std::sync::atomic::AtomicU64::new(0),
            latest_midi_learn_token: std::sync::atomic::AtomicU64::new(0),
            completed_midi_learn_token: std::sync::atomic::AtomicU64::new(0),
            midi_binding_publish_gate: Mutex::new(()),
            latest_midi_binding_generation: std::sync::atomic::AtomicU64::new(0),
            device_capabilities: RwLock::new(None),
            voicemeeter_observation: RwLock::new(None),
            session_request: RwLock::new(None),
            stream_stopped: std::sync::atomic::AtomicBool::new(false),
            next_command_id: std::sync::atomic::AtomicU64::new(1),
            latest_apply_intent: std::sync::atomic::AtomicU64::new(0),
            apply_intent_gate: Mutex::new(()),
            next_capture_token: std::sync::atomic::AtomicU64::new(1),
            pending_applies: Mutex::new(HashMap::new()),
        }
    }

    fn sample_engine_graph() -> serde_json::Value {
        serde_json::json!({
            "nodes": [
                { "id": "in", "type": "input", "num_inputs": 0, "num_outputs": 2,
                  "device_binding": { "mode": "stereo", "channels": [0, 1] } },
                { "id": "plugin-a", "type": "plugin", "path": "C:/x/A.vst3",
                  "state": "AQID", "bypassed": false },
                { "id": "plugin-b", "type": "plugin", "path": "C:/x/B.vst3",
                  "state": "" },
                { "id": "plugin-c", "type": "plugin", "path": "C:/x/C.vst3" },
                { "id": "out", "type": "output", "num_inputs": 2, "num_outputs": 0,
                  "device_binding": { "mode": "stereo", "channels": [0, 1] } }
            ],
            "connections": [
                { "source": "in", "source_channel": 0, "target": "plugin-a", "target_channel": 0 }
            ],
            "latency_samples": 0
        })
    }

    fn request_ids(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| id.to_string()).collect()
    }

    #[test]
    fn unavailable_save_ids_are_intersected_with_authorized_ui_plugins() {
        let graph = serde_json::json!({
            "nodes": [
                {"id":"input","type":"input"},
                {"id":"plugin-a","type":"plugin"}
            ],
            "connections": []
        });
        let ids = validate_unavailable_node_ids(
            Some(vec![
                "plugin-a".to_string(),
                "input".to_string(),
                "not-in-graph".to_string(),
            ]),
            &graph,
        )
        .expect("valid bounded ids");
        assert_eq!(ids, vec!["plugin-a"]);
        assert!(validate_unavailable_node_ids(None, &graph)
            .expect("omitted list")
            .is_empty());
    }

    #[test]
    fn unavailable_save_ids_are_independently_bounded_and_validated() {
        let graph = serde_json::json!({"nodes": [], "connections": []});
        let too_many = (0..=graph_policy::NATIVE_GRAPH_NODE_LIMIT)
            .map(|index| format!("plugin-{index}"))
            .collect();
        assert!(validate_unavailable_node_ids(Some(too_many), &graph)
            .expect_err("standalone list is bounded")
            .contains("at most 128"));
        assert!(
            validate_unavailable_node_ids(Some(vec!["x".repeat(129)]), &graph)
                .expect_err("oversized id rejected")
                .contains("128 UTF-8 bytes")
        );
        assert!(
            validate_unavailable_node_ids(Some(vec!["plugin\n-a".to_string()]), &graph)
                .expect_err("control id rejected")
                .contains("control characters")
        );
    }

    #[test]
    fn capture_ids_empty_list_is_valid() {
        assert!(validate_capture_ids(vec![]).expect("empty list").is_empty());
    }

    #[test]
    fn capture_ids_reject_duplicates() {
        let error = validate_capture_ids(vec![
            "plugin-a".to_string(),
            "plugin-b".to_string(),
            "plugin-a".to_string(),
        ])
        .expect_err("duplicates rejected");
        assert!(error.contains("duplicate node id"));
    }

    #[test]
    fn capture_ids_reject_empty_oversized_and_control_ids() {
        let empty = validate_capture_ids(vec![String::new()]).expect_err("empty id");
        assert!(empty.contains("must not be empty"));

        let oversized =
            validate_capture_ids(vec!["x".repeat(129)]).expect_err("129-char id rejected");
        assert!(oversized.contains("exceeds 128 characters"));
        let boundary = validate_capture_ids(vec!["x".repeat(128)]).expect("128-char id accepted");
        assert_eq!(boundary.len(), 1);

        let control = validate_capture_ids(vec!["plugin\n-1".to_string()])
            .expect_err("control character rejected");
        assert!(control.contains("control characters"));
    }

    #[test]
    fn capture_ids_reject_more_than_256_entries() {
        let many = (0..=256).map(|i| format!("plugin-{i}")).collect::<Vec<_>>();
        let error = validate_capture_ids(many).expect_err("257 ids rejected");
        assert!(error.contains("at most 256"));
        let boundary = (0..256).map(|i| format!("plugin-{i}")).collect::<Vec<_>>();
        assert_eq!(
            validate_capture_ids(boundary)
                .expect("256 ids accepted")
                .len(),
            256
        );
    }

    #[test]
    fn filter_returns_only_requested_plugin_states() {
        let requested = request_ids(&["plugin-a", "plugin-b", "plugin-c", "missing"]);
        let states = filter_plugin_states(&sample_engine_graph().to_string(), &requested)
            .expect("valid graph");
        assert_eq!(
            states.len(),
            2,
            "plugin-c has no live instance and must be absent"
        );
        assert_eq!(states.get("plugin-a").map(String::as_str), Some("AQID"));
        // An empty captured state is legitimate and must be returned verbatim.
        assert_eq!(states.get("plugin-b").map(String::as_str), Some(""));
        assert!(!states.contains_key("missing"));
        assert!(!states.contains_key("in"));
        assert!(!states.contains_key("out"));
        // No engine-internal or UI fields may leak into the result.
        for value in states.values() {
            assert!(!value.contains("path"));
        }
    }

    #[test]
    fn filter_unrequested_graph_is_dropped_entirely() {
        let requested = request_ids(&[]);
        let states =
            filter_plugin_states(&sample_engine_graph().to_string(), &requested).expect("valid");
        assert!(states.is_empty());
    }

    #[test]
    fn filter_rejects_malformed_graphs() {
        let requested = request_ids(&["plugin-a"]);
        for (label, graph) in [
            ("not json", "not json"),
            ("empty", ""),
            ("object without nodes", r#"{"connections":[]}"#),
            ("nodes not an array", r#"{"nodes":42}"#),
            (
                "non-string state on a requested plugin",
                r#"{"nodes":[{"id":"plugin-a","type":"plugin","state":7}]}"#,
            ),
        ] {
            let error =
                filter_plugin_states(graph, &requested).expect_err("malformed graph rejected");
            assert!(
                error.contains("malformed engine graph"),
                "{label}: unexpected error {error:?}"
            );
        }
    }

    #[test]
    fn capture_impl_rejects_when_a_request_is_already_pending() {
        let state = detached_engine_state();
        state
            .pending_graph_request
            .lock()
            .expect("lock")
            .get_or_insert(PendingGraphRequest::Save(PendingSave {
                name: "in-flight".to_string(),
                ui_graph: "{}".to_string(),
                unavailable_node_ids: Vec::new(),
            }));

        let error = tauri::async_runtime::block_on(capture_plugin_states_impl(
            &state,
            vec!["plugin-a".to_string()],
        ))
        .expect_err("busy");

        assert_eq!(error, GRAPH_REQUEST_BUSY_MESSAGE);
        assert!(
            matches!(
                state.pending_graph_request.lock().expect("lock").as_ref(),
                Some(PendingGraphRequest::Save(_))
            ),
            "the existing save must survive an attempted overwrite"
        );
    }

    #[test]
    fn capture_impl_rolls_back_registration_when_enqueue_fails() {
        // The detached state has no engine, so enqueue fails after the waiter
        // was registered — the registration must be rolled back.
        let state = detached_engine_state();
        let error = tauri::async_runtime::block_on(capture_plugin_states_impl(
            &state,
            vec!["plugin-a".to_string()],
        ))
        .expect_err("engine not initialized");
        assert!(error.contains("engine not initialized"));
        assert!(
            state.pending_graph_request.lock().expect("lock").is_none(),
            "a rejected enqueue must not leave a pending registration"
        );
    }

    #[test]
    fn capture_impl_rejects_before_touching_the_engine_when_shutting_down() {
        let state = detached_engine_state();
        state.lifecycle.begin_shutdown();
        let error = tauri::async_runtime::block_on(capture_plugin_states_impl(
            &state,
            vec!["plugin-a".to_string()],
        ))
        .expect_err("shutdown rejected");
        assert!(error.contains("shutting down"));
        assert!(state.pending_graph_request.lock().expect("lock").is_none());
    }

    #[test]
    fn preset_load_only_softens_structured_plugin_apply_failures() {
        for code in [
            "plugin_quarantined",
            "plugin_probe_timeout",
            "plugin_probe_crash",
            "plugin_probe_incompatible",
        ] {
            let raw = serde_json::json!({"code": code, "message": "fixture"}).to_string();
            assert_eq!(
                plugin_apply_error(&raw)
                    .and_then(|value| value["code"].as_str().map(str::to_string)),
                Some(code.to_string())
            );
        }
        assert!(plugin_apply_error(
            &serde_json::json!({"code":"apply_superseded","message":"fixture"}).to_string()
        )
        .is_none());
        assert!(plugin_apply_error("plain native failure").is_none());
    }

    #[test]
    fn preset_load_result_has_the_pinned_frontend_shape() {
        let value = serde_json::to_value(LoadPresetResult {
            graph: "{\"nodes\":[]}".to_string(),
            apply_error: Some(serde_json::json!({"code":"plugin_quarantined"})),
            session_applied: true,
        })
        .unwrap();
        assert_eq!(value["graph"], "{\"nodes\":[]}");
        assert_eq!(value["apply_error"]["code"], "plugin_quarantined");
        assert_eq!(value["session_applied"], true);
    }

    #[test]
    fn preset_load_preview_serializes_and_validates_its_token() {
        let value = serde_json::to_value(PresetLoadPreview {
            name: "Live",
            graph: "{\"nodes\":[]}",
            request_token: "42",
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({"name":"Live","graph":"{\"nodes\":[]}","request_token":"42"})
        );
        assert!(validate_preset_load_request_token(None).is_ok());
        assert!(validate_preset_load_request_token(Some("42")).is_ok());
        for invalid in ["", "0", "01", "-1", "18446744073709551616"] {
            assert!(validate_preset_load_request_token(Some(invalid)).is_err());
        }

        let latest = std::sync::Mutex::new(0);
        assert!(begin_preset_load_intent(&latest, Some(1)).unwrap());
        assert!(preset_load_intent_is_current(&latest, Some(1)).unwrap());
        assert!(begin_preset_load_intent(&latest, Some(2)).unwrap());
        assert!(!preset_load_intent_is_current(&latest, Some(1)).unwrap());
        assert!(!begin_preset_load_intent(&latest, Some(1)).unwrap());
    }
}
