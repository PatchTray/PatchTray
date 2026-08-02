use crate::audio_config::{DeviceCapabilities, VmObservability};
use crate::bridge::ffi;
use crate::presets;
use crate::state::{DeviceCatalogCache, EngineEventPayload, EngineState};
use std::fs;
use std::thread;
use std::time::Duration;
use tauri::{Emitter, Manager};

/// Engine event kinds consumed by the pump beyond the generic pass-through.
/// Values are pinned with `AudioEngine.cpp` (Lane C3): 6/7 remain
/// EVENT_DEVICES_LIST / EVENT_DEVICE_STATE.
const EVENT_DEVICE_CATALOG: u32 = 16;
const EVENT_DEVICE_CAPABILITIES: u32 = 17;
const EVENT_IO_METERS: u32 = 18;

/// Forwards a VoiceMeeter observability transition to the native session gate
/// (V17) and records what was actually accepted.
///
/// Only transitions are sent. A rejected command (the shutdown/recovery gate) is
/// deliberately not recorded, so the next loop iteration retries it rather than
/// leaving the native gate stale for the rest of the session.
fn sync_voicemeeter_engine_state(
    app: &tauri::AppHandle,
    last_pushed: &mut Option<VmObservability>,
    observability: VmObservability,
    option_sample_rate_hz: u32,
) {
    if *last_pushed == Some(observability) {
        return;
    }
    let Some(state) = app.try_state::<EngineState>() else {
        return;
    };
    if crate::state::push_voicemeeter_engine_state(&state, observability, option_sample_rate_hz)
        .is_ok()
    {
        *last_pushed = Some(observability);
    }
}

/// Outcome of merging one device event payload into the runtime caches.
/// Only `Updated` payloads are re-emitted to the frontend; stale and
/// malformed payloads are dropped silently (the generic `engine-event`
/// pass-through still carries them for diagnostics).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CacheIngest {
    /// Cache replaced/refreshed; re-emit the typed payload.
    Updated,
    /// Older revision than the cached one; payload dropped (no re-emit).
    Stale,
    /// Payload did not parse against the `audio_config` contract; dropped.
    Malformed,
}

/// Merge one EVENT_DEVICE_CATALOG payload (spec §5.1: `{ "revision",
/// "descriptors" }`) into the cache. Replace-on-revision: a newer revision
/// replaces the whole cache; an older one is dropped as stale; an equal one
/// replaces idempotently (same identity, so re-emitting is harmless).
/// Never panics on malformed payloads — log and drop.
fn ingest_device_catalog(cache: &mut DeviceCatalogCache, message: &str) -> CacheIngest {
    let incoming: DeviceCatalogCache = match serde_json::from_str(message) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("event_pump: dropping malformed device catalog event: {error}");
            return CacheIngest::Malformed;
        }
    };
    if incoming.revision < cache.revision {
        return CacheIngest::Stale;
    }
    *cache = incoming;
    CacheIngest::Updated
}

/// Merge one EVENT_DEVICE_CAPABILITIES payload (spec §5.1) into the
/// last-capabilities slot. Capabilities for a different `catalog_id` always
/// replace; for the same id an older `capability_revision` is dropped as
/// stale. Never panics on malformed payloads — log and drop.
fn ingest_device_capabilities(slot: &mut Option<DeviceCapabilities>, message: &str) -> CacheIngest {
    let incoming: DeviceCapabilities = match serde_json::from_str(message) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("event_pump: dropping malformed device capabilities event: {error}");
            return CacheIngest::Malformed;
        }
    };
    if let Some(cached) = slot.as_ref() {
        if cached.catalog_id == incoming.catalog_id
            && incoming.capability_revision < cached.capability_revision
        {
            return CacheIngest::Stale;
        }
    }
    *slot = Some(incoming);
    CacheIngest::Updated
}

pub struct EventPumpHandle {
    pub shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub join_handle: std::sync::Mutex<Option<thread::JoinHandle<()>>>,
}

impl EventPumpHandle {
    pub fn shutdown(&self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let handle = self
            .join_handle
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }

    pub fn is_alive(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::Acquire)
            && !self.shutdown.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Spawns a background thread to drain the C++ engine events and emit them to the frontend.
pub fn spawn_event_pump(app: tauri::AppHandle) -> EventPumpHandle {
    struct PolledEvent {
        kind: u32,
        code: i32,
        message: String,
    }

    let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shutdown_clone = shutdown.clone();
    let running = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let running_clone = running.clone();

    let join_handle = thread::spawn(move || {
        struct RunningGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for RunningGuard {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _running_guard = RunningGuard(running_clone);
        let mut remote_observer: Option<crate::voicemeeter_remote::SystemRemoteObserver> = None;
        let mut remote_discovery_attempted = false;
        // The native gate starts unblocked, which is exactly what `Unavailable`
        // means. Seeding it avoids a redundant startup command on the common
        // path where no VoiceMeeter session is ever opened.
        let mut pushed_vm_observability = Some(VmObservability::Unavailable);
        loop {
            if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }

            let mut forwarded_any = false;
            let mut batch = Vec::new();
            // WIN-11: terminal apply-transaction results drained alongside
            // normal events, correlated by request ID outside the engine lock.
            let mut apply_results = Vec::new();

            // Remote is strictly capability-gated. Bare ASIO/WASAPI sessions
            // never discover, load, login, or poll the VoiceMeeter DLL.
            let voicemeeter_active = app.try_state::<EngineState>()
                .and_then(|state| state.device_capabilities.read().ok()
                    .map(|caps| caps.as_ref().is_some_and(|caps| caps.vm_profile.is_some())))
                .unwrap_or(false);
            if voicemeeter_active {
                if !remote_discovery_attempted {
                    remote_observer = crate::voicemeeter_remote::discover();
                    remote_discovery_attempted = true;
                }
                if let Some(observer) = remote_observer.as_mut() {
                    if let Some(observation) = observer.poll() {
                        if let Some(state) = app.try_state::<EngineState>() {
                            if let Ok(mut slot) = state.voicemeeter_observation.write() {
                                *slot = Some(observation.clone());
                            }
                        }
                        // V17: mute/hold the native session before the frontend
                        // is told. `poll()` is already edge-triggered, and the
                        // helper filters the remaining non-status changes such
                        // as a PATCH INSERT toggle.
                        sync_voicemeeter_engine_state(
                            &app,
                            &mut pushed_vm_observability,
                            observation.status,
                            observation.option_sample_rate_hz,
                        );
                        let _ = app.emit("voicemeeter-observation", observation);
                        forwarded_any = true;
                    }
                } else {
                    // Discovery failed for a VoiceMeeter session: Remote cannot
                    // observe anything, so clear any gate a previous session left
                    // set and fall back to the native callback watchdog.
                    sync_voicemeeter_engine_state(
                        &app,
                        &mut pushed_vm_observability,
                        VmObservability::Unavailable,
                        0,
                    );
                }
            } else {
                remote_observer = None;
                remote_discovery_attempted = false;
                if let Some(state) = app.try_state::<EngineState>() {
                    if let Ok(mut slot) = state.voicemeeter_observation.write() {
                        *slot = None;
                    }
                }
                // The session is no longer a VoiceMeeter Insert. A gate left set
                // by the previous session would mute this one forever.
                sync_voicemeeter_engine_state(
                    &app,
                    &mut pushed_vm_observability,
                    VmObservability::Unavailable,
                    0,
                );
            }

            if let Some(state) = app.try_state::<EngineState>() {
                if let Ok(mut guard) = state.engine.lock() {
                    if let Some(mut engine) = guard.as_mut() {
                        // Drain everything currently queued before sleeping.
                        let mut ev = ffi::EngineEvent {
                            kind: 0,
                            code: 0,
                            message: String::new(),
                        };
                        while ffi::engine_poll_event(engine.as_mut(), &mut ev) {
                            if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
                                break;
                            }
                            batch.push(PolledEvent {
                                kind: ev.kind,
                                code: ev.code,
                                message: std::mem::take(&mut ev.message),
                            });
                        }
                        // WIN-11: drain the dedicated non-droppable apply-result
                        // queue every cycle. Results arrive in COMPLETION order,
                        // not request order, so take everything available and
                        // correlate each one by request ID below.
                        let mut ar = ffi::EngineApplyResult {
                            request_id: 0,
                            session_generation: 0,
                            status: 0,
                            active_session_available: false,
                            rollback_attempted: false,
                            rollback_succeeded: false,
                            error_code: String::new(),
                            error_message: String::new(),
                        };
                        while ffi::engine_poll_apply_result(engine.as_mut(), &mut ar) {
                            apply_results.push(ar.clone());
                        }
                    }
                }
            }

            let state_opt = app.try_state::<EngineState>();

            // WIN-11: resolve apply-transaction results outside the engine
            // lock. The coordinator commits/retains/clears `session_request`
            // BEFORE waking each IPC waiter, so a successful apply invoke
            // implies Rust's committed session state is already current.
            if let Some(ref state) = state_opt {
                for raw in apply_results {
                    crate::state::resolve_pending_apply(state, raw);
                }
            }

            for ev in batch {
                forwarded_any = true;
                let payload = EngineEventPayload {
                    kind: ev.kind,
                    code: ev.code,
                    message: ev.message,
                };
                if payload.kind == 9 {
                    let _ = app.emit("latency-changed", payload.clone());
                }
                if payload.kind == 13 {
                    let _ = app.emit("plugin-params", payload.clone());
                }
                if payload.kind == 14 {
                    let _ = app.emit("parameter-changed", payload.clone());
                }
                if payload.kind == 15 {
                    let _ = app.emit("meter-update", payload.clone());
                }
                if payload.kind == 11 {
                    if let Some(ref state) = state_opt {
                        if let Ok(mut pending) = state.pending_save.lock() {
                            if let Some(save) = pending.take() {
                                let write_ui_fallback =
                                    |presets_dir: &std::path::Path,
                                     preset_name: &str,
                                     ui_graph: &str|
                                     -> Result<(), String> {
                                        let path = presets::preset_path(presets_dir, preset_name);
                                        let body = match serde_json::from_str::<serde_json::Value>(
                                            ui_graph,
                                        ) {
                                            Ok(v) => presets::format_preset_json(v)?,
                                            Err(_) => ui_graph.to_string(),
                                        };
                                        fs::write(path, body).map_err(|e| e.to_string())
                                    };

                                let result = if payload.message.trim().is_empty()
                                    || payload.message.trim() == "{}"
                                {
                                    // Engine capture failed/empty — still persist UI layout/routing.
                                    write_ui_fallback(
                                        &state.presets_dir,
                                        &save.name,
                                        &save.ui_graph,
                                    )
                                    .map(|_| {
                                        // Mark as partial so UI can still treat as success.
                                        "ui-fallback".to_string()
                                    })
                                } else {
                                    match presets::merge_ui_graph(&payload.message, &save.ui_graph)
                                    {
                                        Ok(final_json) => {
                                            let path = presets::preset_path(
                                                &state.presets_dir,
                                                &save.name,
                                            );
                                            fs::write(&path, final_json)
                                                .map(|_| "merged".to_string())
                                                .map_err(|e| e.to_string())
                                        }
                                        Err(err) => {
                                            // Merge failed — fall back to UI graph write.
                                            write_ui_fallback(
                                                &state.presets_dir,
                                                &save.name,
                                                &save.ui_graph,
                                            )
                                            .map(
                                                |_| format!("ui-fallback-after-merge-error: {err}"),
                                            )
                                        }
                                    }
                                };

                                match result {
                                    Ok(_) => {
                                        let _ = app.emit(
                                            "preset-saved",
                                            serde_json::json!({
                                                "ok": true,
                                                "name": save.name,
                                            }),
                                        );
                                    }
                                    Err(err) => {
                                        let _ = app.emit(
                                            "preset-saved",
                                            serde_json::json!({
                                                "ok": false,
                                                "name": save.name,
                                                "error": err,
                                            }),
                                        );
                                        let _ = app.emit(
                                            "engine-event",
                                            EngineEventPayload {
                                                kind: 5,
                                                code: 1,
                                                message: format!("preset save failed: {err}"),
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                if payload.kind == 12 {
                    // EVENT_EDITOR_RESIZE: resize and lock the Tauri editor window to fit the plugin editor and title-bar strip.
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload.message)
                    {
                        if let (Some(node_id), Some(width), Some(height)) = (
                            parsed.get("node_id").and_then(|v| v.as_str()),
                            parsed.get("width").and_then(|v| v.as_f64()),
                            parsed.get("height").and_then(|v| v.as_f64()),
                        ) {
                            let label = format!("editor-{node_id}");
                            if let Some(editor_win) = app.get_window(&label) {
                                // Only handle initial resize if hidden. Subsequent resizes happen synchronously on the Win32 level.
                                if !editor_win.is_visible().unwrap_or(false) {
                                    // Set initial size and re-apply position centered on cursor before showing to avoid (0,0) reset.
                                    let _ =
                                        editor_win.set_size(tauri::LogicalSize::new(width, height));

                                    // Center using actual plugin size instead of builder default.
                                    let scale = editor_win.scale_factor().unwrap_or(1.0);
                                    #[cfg(windows)]
                                    {
                                        use windows::Win32::Foundation::POINT;
                                        use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
                                        let mut point = POINT { x: 0, y: 0 };
                                        if unsafe { GetCursorPos(&mut point) }.is_ok() {
                                            let cursor_x = point.x as f64 / scale;
                                            let cursor_y = point.y as f64 / scale;
                                            let pos_x = (cursor_x - width / 2.0).max(0.0);
                                            let pos_y = (cursor_y - height / 2.0).max(0.0);
                                            let _ = editor_win.set_position(
                                                tauri::LogicalPosition::new(pos_x, pos_y),
                                            );
                                        }
                                    }

                                    // Show immediately — no 50ms delay, no separate thread.
                                    let _ = editor_win.show();

                                    // Resize the strip webview to match the new window width.
                                    let strip_label = format!("strip-editor-{node_id}");
                                    if let Some(strip) = app.get_webview(&strip_label) {
                                        let _ =
                                            strip.set_size(tauri::LogicalSize::new(width, 32.0));
                                    }
                                } else {
                                    // Subsequent resizes must use set_size to bypass tao's non-resizable constraints.
                                    let _ =
                                        editor_win.set_size(tauri::LogicalSize::new(width, height));
                                }
                            }
                        }
                    }
                }
                if payload.kind == 4 {
                    // EVENT_WINDOW lifecycle: track open editors and destroy the window upon closure.
                    if let Some(ref state) = state_opt {
                        if payload.message.starts_with("plugin editor opened:") {
                            let id = payload
                                .message
                                .strip_prefix("plugin editor opened:")
                                .unwrap_or("")
                                .to_string();
                            if !id.is_empty() {
                                if let Ok(mut guard) = state.open_editors.lock() {
                                    guard.insert(id);
                                }
                            }
                        } else if payload.message.starts_with("plugin editor closed:") {
                            let node_id = payload
                                .message
                                .strip_prefix("plugin editor closed:")
                                .unwrap_or("")
                                .to_string();
                            if !node_id.is_empty() {
                                if let Ok(mut guard) = state.open_editors.lock() {
                                    guard.remove(&node_id);
                                }
                                // Destroy the Tauri window now that the C++ child is detached (bypassing CloseRequested).
                                let label = format!("editor-{node_id}");
                                if let Some(editor_win) = app.get_window(&label) {
                                    let _ = editor_win.hide();
                                    let _ = editor_win.destroy();
                                }
                            }
                        }
                    }
                }
                if payload.kind == EVENT_DEVICE_CATALOG {
                    // Cache before forwarding (spec §4.2 item 2): the typed
                    // re-emit carries the cached value, never the raw string.
                    if let Some(ref state) = state_opt {
                        if let Ok(mut cache) = state.device_catalog.write() {
                            if ingest_device_catalog(&mut cache, &payload.message)
                                == CacheIngest::Updated
                            {
                                let _ = app.emit("audio-device-catalog", cache.clone());
                            }
                        }
                    }
                }
                if payload.kind == EVENT_DEVICE_CAPABILITIES {
                    if let Some(ref state) = state_opt {
                        if let Ok(mut slot) = state.device_capabilities.write() {
                            if ingest_device_capabilities(&mut slot, &payload.message)
                                == CacheIngest::Updated
                            {
                                if let Some(ref caps) = *slot {
                                    let _ = app.emit("audio-device-capabilities", caps.clone());
                                }
                            }
                        }
                    }
                }
                if payload.kind == EVENT_IO_METERS {
                    let _ = app.emit("io-meter-update", payload.clone());
                }
                let _ = app.emit("engine-event", payload);
            }

            if shutdown_clone.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }

            // Poll faster when active, back off when idle.
            thread::sleep(if voicemeeter_active {
                Duration::from_millis(15)
            } else if forwarded_any {
                Duration::from_millis(10)
            } else {
                Duration::from_millis(50)
            });
        }

        // WIN-11 orphan guard: however the pump exits (shutdown flag or an
        // unrecoverable polling path), fail every still-registered apply
        // waiter without committing any candidate request. The native
        // shutdown path normally produces `apply_cancelled` results before
        // this runs; this drain is the final guarantee that no IPC waiter
        // blocks forever.
        if let Some(state) = app.try_state::<EngineState>() {
            crate::state::fail_all_pending_applies(&state);
        }
    });

    EventPumpHandle {
        shutdown,
        running,
        join_handle: std::sync::Mutex::new(Some(join_handle)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asio_descriptor_json() -> serde_json::Value {
        serde_json::json!({
            "catalog_id": "sha256:abc",
            "backend": "asio",
            "juce_type_name": "ASIO",
            "display_name": "Driver X",
            "input_endpoint_id": null,
            "output_endpoint_id": null,
            "container_id": null,
            "input_endpoint_name": "Driver X",
            "output_endpoint_name": "Driver X",
            "input_direct_sound_guid": null,
            "output_direct_sound_guid": null,
            "duplex": true,
            "unavailable_reason": null
        })
    }

    fn catalog_message(revision: u64) -> String {
        serde_json::json!({
            "revision": revision,
            "descriptors": [asio_descriptor_json()],
        })
        .to_string()
    }

    fn capabilities_message(catalog_id: &str, revision: u64) -> String {
        serde_json::json!({
            "catalog_id": catalog_id,
            "capability_revision": revision,
            "input_channel_names": ["In 1", "In 2"],
            "output_channel_names": ["Out 1", "Out 2"],
            "sample_rates_hz": [44100, 48000],
            "buffer_sizes_samples": [128, 256],
            "default_sample_rate_hz": 48000,
            "default_buffer_size_samples": 256,
            "has_control_panel": true,
            "vm_profile": null,
            "vm_observability": "unavailable",
            "layout_fingerprint": "sha256:fp"
        })
        .to_string()
    }

    #[test]
    fn catalog_event_populates_an_empty_cache() {
        let mut cache = DeviceCatalogCache::default();
        let outcome = ingest_device_catalog(&mut cache, &catalog_message(1));
        assert_eq!(outcome, CacheIngest::Updated);
        assert_eq!(cache.revision, 1);
        assert_eq!(cache.descriptors.len(), 1);
        assert_eq!(cache.descriptors[0].catalog_id, "sha256:abc");
    }

    #[test]
    fn catalog_newer_revision_replaces_the_cache() {
        let mut cache = DeviceCatalogCache::default();
        assert_eq!(
            ingest_device_catalog(&mut cache, &catalog_message(2)),
            CacheIngest::Updated
        );
        // A newer revision carrying fewer descriptors replaces wholesale.
        let empty_catalog = serde_json::json!({ "revision": 3, "descriptors": [] }).to_string();
        assert_eq!(
            ingest_device_catalog(&mut cache, &empty_catalog),
            CacheIngest::Updated
        );
        assert_eq!(cache.revision, 3);
        assert!(cache.descriptors.is_empty());
    }

    #[test]
    fn catalog_stale_revision_is_rejected_without_touching_the_cache() {
        let mut cache = DeviceCatalogCache::default();
        assert_eq!(
            ingest_device_catalog(&mut cache, &catalog_message(2)),
            CacheIngest::Updated
        );
        let before = cache.clone();
        assert_eq!(
            ingest_device_catalog(&mut cache, &catalog_message(1)),
            CacheIngest::Stale
        );
        assert_eq!(cache, before, "stale payload must not mutate the cache");
    }

    #[test]
    fn catalog_equal_revision_replaces_idempotently() {
        // A rescan can legitimately re-report the current revision; treating
        // it as an update keeps cache and frontend in lock-step.
        let mut cache = DeviceCatalogCache::default();
        assert_eq!(
            ingest_device_catalog(&mut cache, &catalog_message(2)),
            CacheIngest::Updated
        );
        assert_eq!(
            ingest_device_catalog(&mut cache, &catalog_message(2)),
            CacheIngest::Updated
        );
        assert_eq!(cache.revision, 2);
    }

    #[test]
    fn catalog_malformed_payloads_are_dropped_without_panic() {
        let mut cache = DeviceCatalogCache::default();
        assert_eq!(
            ingest_device_catalog(&mut cache, &catalog_message(5)),
            CacheIngest::Updated
        );
        let before = cache.clone();
        for garbage in [
            "not json",
            "",
            "[]",
            r#"{"revision":"NaN","descriptors":[]}"#,
            r#"{"revision":9}"#, // missing descriptors
            r#"{"revision":9,"descriptors":[{"catalog_id":1}]}"#, // bad row
        ] {
            assert_eq!(
                ingest_device_catalog(&mut cache, garbage),
                CacheIngest::Malformed,
                "payload: {garbage}"
            );
        }
        assert_eq!(
            cache, before,
            "malformed payloads must not mutate the cache"
        );
    }

    #[test]
    fn capabilities_event_populates_the_slot() {
        let mut slot = None;
        let outcome = ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 4));
        assert_eq!(outcome, CacheIngest::Updated);
        let caps = slot.expect("capabilities cached");
        assert_eq!(caps.catalog_id, "sha256:abc");
        assert_eq!(caps.capability_revision, 4);
    }

    #[test]
    fn capabilities_stale_revision_for_same_device_is_rejected() {
        let mut slot = None;
        assert_eq!(
            ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 4)),
            CacheIngest::Updated
        );
        assert_eq!(
            ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 3)),
            CacheIngest::Stale
        );
        assert_eq!(
            slot.as_ref().expect("cached").capability_revision,
            4,
            "stale payload must not mutate the slot"
        );
        // Equal or newer revisions refresh.
        assert_eq!(
            ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 5)),
            CacheIngest::Updated
        );
    }

    #[test]
    fn capabilities_for_a_different_device_always_replace() {
        let mut slot = None;
        assert_eq!(
            ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 9)),
            CacheIngest::Updated
        );
        // A lower revision is NOT stale when it belongs to another device.
        assert_eq!(
            ingest_device_capabilities(&mut slot, &capabilities_message("sha256:other", 1)),
            CacheIngest::Updated
        );
        assert_eq!(slot.expect("cached").catalog_id, "sha256:other");
    }

    #[test]
    fn capabilities_malformed_payloads_are_dropped_without_panic() {
        let mut slot = None;
        assert_eq!(
            ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 2)),
            CacheIngest::Updated
        );
        for garbage in [
            "not json",
            "",
            r#"{"catalog_id":"sha256:abc"}"#, // missing fields
            r#"{"catalog_id":7,"capability_revision":3}"#,
        ] {
            assert_eq!(
                ingest_device_capabilities(&mut slot, garbage),
                CacheIngest::Malformed,
                "payload: {garbage}"
            );
        }
        assert_eq!(
            slot.as_ref().expect("cached").capability_revision,
            2,
            "malformed payloads must not mutate the slot"
        );
    }
}
