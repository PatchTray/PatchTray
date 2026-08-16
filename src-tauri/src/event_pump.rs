use crate::audio_config::{DeviceCapabilities, VmObservability};
use crate::bridge::ffi;
use crate::presets;
use crate::state::{
    DeviceCatalogCache, EngineEventPayload, EngineState, MainWindowActivityState,
    MidiInputCatalogCache, PendingGraphRequest, PendingSave,
};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

/// Engine event kinds consumed by the pump beyond the generic pass-through.
/// Values are pinned with `AudioEngine.cpp` (Lane C3): 6/7 remain
/// EVENT_DEVICES_LIST / EVENT_DEVICE_STATE.
const EVENT_TELEMETRY: u32 = 3;
const EVENT_DEVICE_CATALOG: u32 = 16;
const EVENT_DEVICE_CAPABILITIES: u32 = 17;
const EVENT_PLUGIN_METERS: u32 = 15;
const EVENT_IO_METERS: u32 = 18;
const EVENT_MIDI_INPUT_CATALOG: u32 = 19;
const EVENT_MIDI_ACTIVITY: u32 = 21;
const EVENT_PLUGIN_PARAMS: u32 = 13;
/// EVENT_PLUGIN_PARAM_DISCOVERY (kind 23, pinned with AudioEngine.cpp Lane
/// C3): per-plugin-node async discovery lifecycle and request settlement.
const EVENT_PLUGIN_PARAM_DISCOVERY: u32 = 23;
/// EVENT_PLUGIN_PARAM_METADATA (kind 24): generation-scoped metadata patches.
/// Kind 13 remains the single catalog snapshot; hydrate-only work arrives here.
const EVENT_PLUGIN_PARAM_METADATA: u32 = 24;
const EVENT_MIDI_CONTROL_STATE: u32 = 25;
const EVENT_MIDI_LEARN_SESSION: u32 = 26;
const EVENT_MIDI_LEARN_CANDIDATE: u32 = 27;
const EVENT_MIDI_RUNTIME_CONTROL: u32 = 28;
const EVENT_MIDI_CONTROL_ACTIVITY: u32 = 29;

fn plugin_param_event_channel(kind: u32) -> Option<&'static str> {
    match kind {
        EVENT_PLUGIN_PARAMS => Some("plugin-params"),
        EVENT_PLUGIN_PARAM_DISCOVERY => Some("plugin-param-discovery"),
        EVENT_PLUGIN_PARAM_METADATA => Some("plugin-param-metadata"),
        _ => None,
    }
}

fn midi_control_event_channel(kind: u32) -> Option<&'static str> {
    match kind {
        EVENT_MIDI_CONTROL_STATE => Some("midi-control-state"),
        EVENT_MIDI_LEARN_SESSION => Some("midi-learn-session"),
        EVENT_MIDI_LEARN_CANDIDATE => Some("midi-learn-candidate"),
        EVENT_MIDI_RUNTIME_CONTROL => Some("midi-runtime-control"),
        EVENT_MIDI_CONTROL_ACTIVITY => Some("midi-control-activity"),
        _ => None,
    }
}

/// Presentation-only frames (telemetry, plugin meters, IO meters) are
/// forwarded to the frontend at most once per interval. Intermediate frames
/// are dropped — the same "latest wins" semantics as the engine's own
/// replaceable-event coalescing — which bounds IPC churn from the ~100 Hz
/// meter cadence and prevents the in-process event queue from backing up.
const FRONTEND_FORWARD_INTERVAL: Duration = Duration::from_millis(30);

/// Events with a typed frontend channel (or a native-only consumer) must not
/// also cross the WebView2 bridge as `engine-event`. The old double delivery
/// was particularly expensive for meter frames, and the generic React listener
/// used to log every duplicate frame to Chromium's production console.
fn needs_generic_frontend_event(kind: u32) -> bool {
    plugin_param_event_channel(kind).is_none()
        && midi_control_event_channel(kind).is_none()
        && !matches!(kind, 9 | 11 | 12 | 14 | 15 | 16 | 17 | 18)
}

fn ingest_midi_learn_session(state: &EngineState, message: &str) -> bool {
    ingest_midi_learn_session_tokens(
        &state.active_midi_learn_token,
        &state.latest_midi_learn_token,
        &state.completed_midi_learn_token,
        message,
    )
}

fn ingest_midi_learn_session_tokens(
    active: &AtomicU64,
    latest: &AtomicU64,
    completed: &AtomicU64,
    message: &str,
) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(message) else {
        return false;
    };
    let Some(token) = value
        .get("token")
        .and_then(Value::as_u64)
        .filter(|token| *token != 0)
    else {
        return false;
    };
    let Some(phase) = value.get("state").and_then(Value::as_str).filter(|phase| {
        matches!(
            *phase,
            "capturing_source" | "confirming" | "cancelled" | "expired" | "error"
        )
    }) else {
        return false;
    };

    // Native tokens are monotonic. `fetch_max` makes a delayed older event a
    // no-op even if it races a new session event at the pump boundary.
    if latest.fetch_max(token, Ordering::AcqRel) > token {
        return false;
    }
    let terminal = matches!(phase, "cancelled" | "expired" | "error");
    if terminal {
        completed.fetch_max(token, Ordering::AcqRel);
        loop {
            let current = active.load(Ordering::Acquire);
            if current > token {
                return false;
            }
            if current == 0 {
                break;
            }
            if active
                .compare_exchange(current, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
        return true;
    }

    // A nonterminal event for a generation already observed as terminal is a
    // delayed event and must not resurrect capture or admit candidates.
    if token <= completed.load(Ordering::Acquire) {
        return false;
    }
    loop {
        let current = active.load(Ordering::Acquire);
        if current > token {
            return false;
        }
        if current == token {
            return true;
        }
        if active
            .compare_exchange(current, token, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return true;
        }
    }
}

fn valid_midi_learn_candidate(active_token: u64, message: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(message) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.keys().any(|field| {
        !matches!(
            field.as_str(),
            "token"
                | "device_identifier"
                | "device_name"
                | "protocol"
                | "channel"
                | "message"
                | "settled"
        )
    }) {
        return false;
    }
    let Some(token) = object
        .get("token")
        .and_then(Value::as_u64)
        .filter(|token| *token != 0)
    else {
        return false;
    };
    if active_token != token {
        return false;
    }
    let Some(identifier) = object
        .get("device_identifier")
        .and_then(Value::as_str)
        .filter(|identifier| !identifier.is_empty() && identifier.len() <= 1024)
    else {
        return false;
    };
    if identifier.chars().any(char::is_control) {
        return false;
    }
    let Some(name) = object.get("device_name").and_then(Value::as_str) else {
        return false;
    };
    if name.len() > 256 || name.chars().any(char::is_control) {
        return false;
    }
    if object.get("protocol").and_then(Value::as_str) != Some("midi1")
        || object.get("settled").and_then(Value::as_bool).is_none()
    {
        return false;
    }
    let Some(channel) = object.get("channel").and_then(Value::as_u64) else {
        return false;
    };
    if !(1..=16).contains(&channel) {
        return false;
    }
    let Some(message_value) = object.get("message").and_then(Value::as_object) else {
        return false;
    };
    if message_value
        .keys()
        .any(|field| !matches!(field.as_str(), "kind" | "number"))
    {
        return false;
    }
    let Some(kind) = message_value.get("kind").and_then(Value::as_str) else {
        return false;
    };
    match kind {
        "cc" | "note" | "program_change" => message_value
            .get("number")
            .and_then(Value::as_u64)
            .is_some_and(|number| number <= 127),
        "pitch_bend" | "channel_pressure" => message_value.get("number").is_none(),
        _ => false,
    }
}

fn valid_midi_control_activity(message: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(message) else {
        return false;
    };
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.keys().any(|field| {
        !matches!(
            field.as_str(),
            "dispatch_count"
                | "total_dispatch_count"
                | "tap_overflow_count"
                | "edge_overflow_count"
                | "matched_count"
                | "pickup_wait_count"
                | "binding_id"
                | "controller_norm"
                | "target_norm"
        )
    }) {
        return false;
    }

    let required_count = |field| object.get(field).and_then(Value::as_u64);
    let (Some(dispatch_count), Some(total_dispatch_count), Some(_), Some(_)) = (
        required_count("dispatch_count"),
        required_count("total_dispatch_count"),
        required_count("tap_overflow_count"),
        required_count("edge_overflow_count"),
    ) else {
        return false;
    };
    if dispatch_count > total_dispatch_count {
        return false;
    }

    let matched_count = match object.get("matched_count") {
        Some(value) => match value.as_u64() {
            Some(value) => Some(value),
            None => return false,
        },
        None => None,
    };
    let pickup_wait_count = match object.get("pickup_wait_count") {
        Some(value) => match value.as_u64() {
            Some(value) => Some(value),
            None => return false,
        },
        None => None,
    };
    if matched_count.is_some() != pickup_wait_count.is_some() {
        return false;
    }
    if matched_count
        .zip(pickup_wait_count)
        .is_some_and(|(matched, waiting)| waiting > matched)
    {
        return false;
    }

    let binding_id = object.get("binding_id");
    let controller_norm = object.get("controller_norm");
    let target_norm = object.get("target_norm");
    let has_norms = controller_norm.is_some() || target_norm.is_some();
    let has_match = matched_count.is_some_and(|count| count > 0);
    let pickup_is_waiting = pickup_wait_count.is_some_and(|count| count > 0);
    if binding_id.is_some() && !has_match
        || pickup_is_waiting != has_norms
        || (has_norms && (controller_norm.is_none() || target_norm.is_none()))
        || (pickup_is_waiting && binding_id.is_none())
    {
        return false;
    }

    if let Some(binding_id) = binding_id {
        let Some(binding_id) = binding_id.as_str() else {
            return false;
        };
        if binding_id.is_empty()
            || binding_id.len() > 64
            || binding_id.chars().any(char::is_control)
        {
            return false;
        }
    }

    for value in [controller_norm, target_norm].into_iter().flatten() {
        let Some(value) = value.as_f64() else {
            return false;
        };
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return false;
        }
    }
    true
}

#[cfg(debug_assertions)]
fn log_plugin_param_transport(kind: u32, payload_bytes: usize, polled_at: Instant) {
    eprintln!(
        "event_pump: kind={kind} payload_bytes={payload_bytes} poll_to_emit_us={}",
        polled_at.elapsed().as_micros()
    );
}

/// Meter and telemetry frames are presentation-only. The audio engine keeps
/// processing while the UI is backgrounded, but these frames must not allocate
/// IPC payloads or wake Chromium until the main window is visible again.
fn should_forward_to_frontend(kind: u32, backgrounded: bool) -> bool {
    !backgrounded
        || !matches!(
            kind,
            EVENT_TELEMETRY
                | EVENT_PLUGIN_METERS
                | EVENT_IO_METERS
                | EVENT_MIDI_ACTIVITY
                | EVENT_MIDI_LEARN_CANDIDATE
                | EVENT_MIDI_CONTROL_ACTIVITY
        )
}

/// Coalescing gate for presentation-only frames: allows a forward only when
/// `last` is at least `interval` old, and refreshes `last` when it passes.
fn throttle_forward(last: &mut Instant, interval: Duration) -> bool {
    let now = Instant::now();
    if now.duration_since(*last) < interval {
        return false;
    }
    *last = now;
    true
}

fn flush_latest_midi_event(
    app: &tauri::AppHandle,
    channel: &'static str,
    last: &mut Instant,
    pending: &mut Option<EngineEventPayload>,
    backgrounded: bool,
    active_learn_token: u64,
) -> bool {
    let Some(payload) = pending.as_ref() else {
        return false;
    };
    if !should_forward_to_frontend(payload.kind, backgrounded)
        || (payload.kind == EVENT_MIDI_LEARN_CANDIDATE
            && !valid_midi_learn_candidate(active_learn_token, &payload.message))
    {
        pending.take();
        return false;
    }
    if !throttle_forward(last, FRONTEND_FORWARD_INTERVAL) {
        return false;
    }
    let payload = pending.take().expect("pending payload checked above");
    let _ = app.emit_to("main", channel, payload);
    true
}

fn parse_runtime_control_update(message: &str) -> Option<(String, Value)> {
    let value = serde_json::from_str::<Value>(message).ok()?;
    let object = value.as_object()?;
    let node_id = object.get("node_id")?.as_str()?;
    let action = object.get("action")?.as_str()?;
    object.get("value")?.as_bool()?;
    if node_id.is_empty()
        || node_id.len() > 128
        || node_id.chars().any(char::is_control)
        || !matches!(action, "bypass" | "mute")
    {
        return None;
    }
    Some((format!("{node_id}\0{action}"), value))
}

fn retain_runtime_control_update(pending: &mut HashMap<String, Value>, message: &str) -> bool {
    let Some((key, value)) = parse_runtime_control_update(message) else {
        return false;
    };
    // One node/action pair has one authoritative final state. The native edge
    // FIFO is 64, but allow the full graph's two actions while a batch waits.
    if pending.len() >= 512 && !pending.contains_key(&key) {
        return false;
    }
    pending.insert(key, value);
    true
}

fn flush_runtime_control_batch(
    app: &tauri::AppHandle,
    last: &mut Instant,
    pending: &mut HashMap<String, Value>,
) -> bool {
    if pending.is_empty() || !throttle_forward(last, FRONTEND_FORWARD_INTERVAL) {
        return false;
    }
    let updates = pending.drain().map(|(_, value)| value).collect::<Vec<_>>();
    let payload = EngineEventPayload {
        kind: EVENT_MIDI_RUNTIME_CONTROL,
        code: 0,
        message: serde_json::json!({"updates":updates}).to_string(),
    };
    let _ = app.emit_to("main", "midi-runtime-control", payload);
    true
}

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
/// malformed payloads are dropped after the native diagnostic is written.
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

fn ingest_midi_catalog(cache: &mut MidiInputCatalogCache, message: &str) -> CacheIngest {
    let incoming: MidiInputCatalogCache = match serde_json::from_str(message) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("event_pump: dropping malformed MIDI input catalog: {error}");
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

/// Process one kind-11 GET_GRAPH result for a pending preset save. This is
/// the preset-save completion path, preserved verbatim from the pre-slot
/// implementation: engine graph merged with the UI graph, UI fallback when
/// the engine capture is empty/failed, `preset-saved` event on success and
/// failure, plus an `engine-event` diagnostic on failure.
fn resolve_preset_save(
    app: &tauri::AppHandle,
    state: &EngineState,
    save: PendingSave,
    engine_graph: &str,
) {
    let write_ui_fallback =
        |presets_dir: &std::path::Path, preset_name: &str, ui_graph: &str| -> Result<(), String> {
            let path = presets::preset_path(presets_dir, preset_name);
            let body = match serde_json::from_str::<serde_json::Value>(ui_graph) {
                Ok(v) => presets::format_preset_json(v)?,
                Err(_) => ui_graph.to_string(),
            };
            fs::write(path, body).map_err(|e| e.to_string())
        };

    let result = if engine_graph.trim().is_empty() || engine_graph.trim() == "{}" {
        // Engine capture failed/empty — still persist UI layout/routing.
        write_ui_fallback(&state.presets_dir, &save.name, &save.ui_graph).map(|_| {
            // Mark as partial so UI can still treat as success.
            "ui-fallback".to_string()
        })
    } else {
        match presets::merge_ui_graph(engine_graph, &save.ui_graph, &save.unavailable_node_ids) {
            Ok(final_json) => {
                let path = presets::preset_path(&state.presets_dir, &save.name);
                fs::write(&path, final_json)
                    .map(|_| "merged".to_string())
                    .map_err(|e| e.to_string())
            }
            Err(err) => {
                // Merge failed — fall back to UI graph write.
                write_ui_fallback(&state.presets_dir, &save.name, &save.ui_graph)
                    .map(|_| format!("ui-fallback-after-merge-error: {err}"))
            }
        }
    };

    match result {
        Ok(_) => {
            let _ = app.emit_to(
                "main",
                "preset-saved",
                serde_json::json!({
                    "ok": true,
                    "name": save.name,
                }),
            );
        }
        Err(err) => {
            let _ = app.emit_to(
                "main",
                "preset-saved",
                serde_json::json!({
                    "ok": false,
                    "name": save.name,
                    "error": err,
                }),
            );
            let _ = app.emit_to(
                "main",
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

/// Spawns a background thread to drain the C++ engine events and emit them to the frontend.
pub fn spawn_event_pump(app: tauri::AppHandle) -> EventPumpHandle {
    struct PolledEvent {
        kind: u32,
        code: i32,
        message: String,
        #[cfg(debug_assertions)]
        polled_at: Instant,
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
        // Presentation-only forward gates (see FRONTEND_FORWARD_INTERVAL).
        let mut last_telemetry_forward = Instant::now();
        let mut last_meter_forward = Instant::now();
        let mut last_io_meter_forward = Instant::now();
        let mut last_midi_activity_forward = Instant::now();
        let initial_midi_control_forward = Instant::now()
            .checked_sub(FRONTEND_FORWARD_INTERVAL)
            .unwrap_or_else(Instant::now);
        let mut last_midi_control_state_forward = initial_midi_control_forward;
        let mut last_midi_candidate_forward = initial_midi_control_forward;
        let mut last_midi_runtime_forward = initial_midi_control_forward;
        let mut last_midi_control_activity_forward = initial_midi_control_forward;
        let mut pending_midi_control_state = None;
        let mut pending_midi_candidate = None;
        let mut pending_midi_runtime = HashMap::<String, Value>::with_capacity(64);
        let mut pending_midi_control_activity = None;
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
            let voicemeeter_active = app
                .try_state::<EngineState>()
                .and_then(|state| {
                    state
                        .device_capabilities
                        .read()
                        .ok()
                        .map(|caps| caps.as_ref().is_some_and(|caps| caps.vm_profile.is_some()))
                })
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
                        let _ = app.emit_to("main", "voicemeeter-observation", observation);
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
                                #[cfg(debug_assertions)]
                                polled_at: Instant::now(),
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
            let main_window_backgrounded = app
                .try_state::<MainWindowActivityState>()
                .map(|state| state.is_backgrounded())
                .unwrap_or(false);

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
                #[cfg(debug_assertions)]
                let polled_at = ev.polled_at;
                let payload = EngineEventPayload {
                    kind: ev.kind,
                    code: ev.code,
                    message: ev.message,
                };
                if payload.kind == 9 {
                    let _ = app.emit_to("main", "latency-changed", payload);
                    continue;
                }
                if payload.kind == 14 {
                    let _ = app.emit_to("main", "parameter-changed", payload);
                    continue;
                }
                if let Some(channel) = plugin_param_event_channel(payload.kind) {
                    // Authoritative catalog, lifecycle, and metadata state is
                    // forwarded verbatim even while the main window is in the
                    // background. The classifier excludes every typed route
                    // from duplicate generic engine-event delivery.
                    #[cfg(debug_assertions)]
                    log_plugin_param_transport(payload.kind, payload.message.len(), polled_at);
                    let _ = app.emit_to("main", channel, payload);
                    continue;
                }
                if let Some(channel) = midi_control_event_channel(payload.kind) {
                    let Some(ref state) = state_opt else {
                        continue;
                    };
                    let valid = match payload.kind {
                        EVENT_MIDI_LEARN_SESSION => {
                            ingest_midi_learn_session(state, &payload.message)
                        }
                        EVENT_MIDI_LEARN_CANDIDATE => valid_midi_learn_candidate(
                            state.active_midi_learn_token.load(Ordering::Acquire),
                            &payload.message,
                        ),
                        EVENT_MIDI_RUNTIME_CONTROL => retain_runtime_control_update(
                            &mut pending_midi_runtime,
                            &payload.message,
                        ),
                        EVENT_MIDI_CONTROL_ACTIVITY => {
                            valid_midi_control_activity(&payload.message)
                        }
                        _ => serde_json::from_str::<Value>(&payload.message).is_ok(),
                    };
                    if !valid {
                        eprintln!(
                            "event_pump: dropping malformed or stale MIDI control event kind {}",
                            payload.kind
                        );
                        continue;
                    }
                    if payload.kind == EVENT_MIDI_LEARN_SESSION {
                        let _ = app.emit_to("main", channel, payload);
                        continue;
                    }
                    if !should_forward_to_frontend(payload.kind, main_window_backgrounded) {
                        continue;
                    }
                    match payload.kind {
                        EVENT_MIDI_CONTROL_STATE => pending_midi_control_state = Some(payload),
                        EVENT_MIDI_LEARN_CANDIDATE => pending_midi_candidate = Some(payload),
                        EVENT_MIDI_CONTROL_ACTIVITY => {
                            pending_midi_control_activity = Some(payload)
                        }
                        EVENT_MIDI_RUNTIME_CONTROL => {}
                        _ => {}
                    }
                    continue;
                }
                if payload.kind == EVENT_PLUGIN_METERS {
                    if should_forward_to_frontend(payload.kind, main_window_backgrounded)
                        && throttle_forward(&mut last_meter_forward, FRONTEND_FORWARD_INTERVAL)
                    {
                        let _ = app.emit_to("main", "meter-update", payload);
                    }
                    continue;
                }
                if payload.kind == 11 {
                    // EVENT_GET_GRAPH result. The event carries no correlation
                    // ID: arbitration happens by slot occupancy. The engine
                    // supports one outstanding GET_GRAPH, so the pump takes
                    // exactly one pending request and dispatches by variant.
                    if let Some(ref state) = state_opt {
                        let request = state
                            .pending_graph_request
                            .lock()
                            .ok()
                            .and_then(|mut slot| slot.take());
                        match request {
                            Some(PendingGraphRequest::Save(save)) => {
                                resolve_preset_save(&app, state, save, &payload.message);
                            }
                            Some(PendingGraphRequest::Capture(capture)) => {
                                // The raw graph travels as Ok; parsing and
                                // filtering happen in the capture command's
                                // waiter. A send error only means the IPC
                                // future was dropped (window closed) — the
                                // slot is already taken, nothing to clean up.
                                let _ = capture.sender.send(Ok(payload.message));
                            }
                            None => {
                                eprintln!(
                                    "event_pump: dropping kind-11 graph result with no pending request"
                                );
                            }
                        }
                    }
                    continue;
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
                                let _ = app.emit_to("main", "audio-device-catalog", cache.clone());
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
                                    let _ = app.emit_to(
                                        "main",
                                        "audio-device-capabilities",
                                        caps.clone(),
                                    );
                                }
                            }
                        }
                    }
                }
                if payload.kind == EVENT_MIDI_INPUT_CATALOG {
                    if let Some(ref state) = state_opt {
                        if let Ok(mut cache) = state.midi_input_catalog.write() {
                            let _ = ingest_midi_catalog(&mut cache, &payload.message);
                        }
                    }
                }
                if payload.kind == EVENT_IO_METERS {
                    if should_forward_to_frontend(payload.kind, main_window_backgrounded)
                        && throttle_forward(&mut last_io_meter_forward, FRONTEND_FORWARD_INTERVAL)
                    {
                        let _ = app.emit_to("main", "io-meter-update", payload);
                    }
                    continue;
                }
                if needs_generic_frontend_event(payload.kind)
                    && should_forward_to_frontend(payload.kind, main_window_backgrounded)
                    && (payload.kind != EVENT_TELEMETRY
                        || throttle_forward(&mut last_telemetry_forward, FRONTEND_FORWARD_INTERVAL))
                    && (payload.kind != EVENT_MIDI_ACTIVITY
                        || throttle_forward(
                            &mut last_midi_activity_forward,
                            FRONTEND_FORWARD_INTERVAL,
                        ))
                {
                    let _ = app.emit_to("main", "engine-event", payload);
                }
            }

            // Fixed latest-wins slots retain the final semantic update rather
            // than dropping it when multiple native events arrive inside one
            // 30 ms cadence. Runtime state batches the latest value per
            // node/action so distinct targets are never collapsed together.
            let active_learn_token = state_opt
                .as_ref()
                .map(|state| state.active_midi_learn_token.load(Ordering::Acquire))
                .unwrap_or(0);
            forwarded_any |= flush_latest_midi_event(
                &app,
                "midi-control-state",
                &mut last_midi_control_state_forward,
                &mut pending_midi_control_state,
                main_window_backgrounded,
                active_learn_token,
            );
            forwarded_any |= flush_latest_midi_event(
                &app,
                "midi-learn-candidate",
                &mut last_midi_candidate_forward,
                &mut pending_midi_candidate,
                main_window_backgrounded,
                active_learn_token,
            );
            forwarded_any |= flush_runtime_control_batch(
                &app,
                &mut last_midi_runtime_forward,
                &mut pending_midi_runtime,
            );
            forwarded_any |= flush_latest_midi_event(
                &app,
                "midi-control-activity",
                &mut last_midi_control_activity_forward,
                &mut pending_midi_control_activity,
                main_window_backgrounded,
                active_learn_token,
            );
            forwarded_any |= pending_midi_control_state.is_some()
                || pending_midi_candidate.is_some()
                || !pending_midi_runtime.is_empty()
                || pending_midi_control_activity.is_some();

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
            // Same guarantee for the single GET_GRAPH slot: a capture waiter
            // gets an error, a pending save is dropped (it can never be
            // written without the pump).
            crate::state::fail_pending_graph_request(&state);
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

    #[test]
    fn typed_and_native_only_events_are_not_delivered_twice() {
        assert_eq!(plugin_param_event_channel(13), Some("plugin-params"));
        assert_eq!(
            plugin_param_event_channel(23),
            Some("plugin-param-discovery")
        );
        assert_eq!(
            plugin_param_event_channel(24),
            Some("plugin-param-metadata")
        );
        for kind in [
            9, 11, 12, 13, 14, 15, 16, 17, 18, 23, 24, 25, 26, 27, 28, 29,
        ] {
            assert!(!needs_generic_frontend_event(kind), "event kind {kind}");
        }
        for kind in [1, 2, 3, 4, 5, 6, 7, 8, 19, 20, 21, 22] {
            assert!(needs_generic_frontend_event(kind), "event kind {kind}");
        }
    }

    #[test]
    fn learn_candidate_validation_drops_stale_tokens() {
        let candidate = serde_json::json!({
            "token": 9,
            "device_identifier": "device-1",
            "device_name": "Controller",
            "protocol": "midi1",
            "channel": 1,
            "message": {"kind":"cc","number":74},
            "settled": false
        })
        .to_string();
        assert!(valid_midi_learn_candidate(9, &candidate));
        assert!(!valid_midi_learn_candidate(8, &candidate));
        assert!(!valid_midi_learn_candidate(0, &candidate));
        let mut invalid: Value = serde_json::from_str(&candidate).unwrap();
        invalid["protocol"] = Value::String("midi2".into());
        assert!(!valid_midi_learn_candidate(9, &invalid.to_string()));
        invalid["protocol"] = Value::String("midi1".into());
        invalid["settled"] = Value::String("false".into());
        assert!(!valid_midi_learn_candidate(9, &invalid.to_string()));
    }

    #[test]
    fn learn_session_lifecycle_rejects_stale_and_post_terminal_events() {
        let active = AtomicU64::new(0);
        let latest = AtomicU64::new(0);
        let completed = AtomicU64::new(0);
        let ingest = |token, state| {
            ingest_midi_learn_session_tokens(
                &active,
                &latest,
                &completed,
                &serde_json::json!({"token":token,"state":state}).to_string(),
            )
        };
        assert!(ingest(8, "capturing_source"));
        assert!(ingest(9, "capturing_source"));
        assert!(!ingest(8, "confirming"));
        assert!(ingest(9, "expired"));
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert!(!ingest(9, "confirming"));
        assert!(!ingest(10, "unknown"));
    }

    #[test]
    fn runtime_control_coalescing_keeps_latest_per_distinct_target() {
        let mut pending = HashMap::new();
        assert!(retain_runtime_control_update(
            &mut pending,
            r#"{"node_id":"a","action":"bypass","value":false}"#,
        ));
        assert!(retain_runtime_control_update(
            &mut pending,
            r#"{"node_id":"b","action":"mute","value":true}"#,
        ));
        assert!(retain_runtime_control_update(
            &mut pending,
            r#"{"node_id":"a","action":"bypass","value":true}"#,
        ));
        assert_eq!(pending.len(), 2);
        assert_eq!(pending["a\0bypass"]["value"], true);
        assert_eq!(pending["b\0mute"]["value"], true);
    }

    #[test]
    fn midi_control_activity_accepts_bounded_optional_diagnostics() {
        let legacy = serde_json::json!({
            "dispatch_count": 1,
            "total_dispatch_count": 9,
            "tap_overflow_count": 0,
            "edge_overflow_count": 0
        });
        assert!(valid_midi_control_activity(&legacy.to_string()));

        let diagnostic = serde_json::json!({
            "dispatch_count": 0,
            "total_dispatch_count": 9,
            "tap_overflow_count": 0,
            "edge_overflow_count": 0,
            "matched_count": 1,
            "pickup_wait_count": 1,
            "binding_id": "grace",
            "controller_norm": 0.75,
            "target_norm": 0.04
        });
        assert!(valid_midi_control_activity(&diagnostic.to_string()));

        let dispatched = serde_json::json!({
            "dispatch_count": 1,
            "total_dispatch_count": 10,
            "tap_overflow_count": 0,
            "edge_overflow_count": 0,
            "matched_count": 1,
            "pickup_wait_count": 0,
            "binding_id": "grace"
        });
        assert!(valid_midi_control_activity(&dispatched.to_string()));

        let mut invalid = diagnostic.clone();
        invalid["pickup_wait_count"] = Value::from(0);
        assert!(!valid_midi_control_activity(&invalid.to_string()));
        invalid = diagnostic.clone();
        invalid.as_object_mut().unwrap().remove("target_norm");
        assert!(!valid_midi_control_activity(&invalid.to_string()));
        invalid = diagnostic.clone();
        invalid["binding_id"] = Value::String("x".repeat(65));
        assert!(!valid_midi_control_activity(&invalid.to_string()));
        invalid = diagnostic.clone();
        invalid["target_norm"] = Value::from(1.01);
        assert!(!valid_midi_control_activity(&invalid.to_string()));
        invalid = diagnostic;
        invalid["unexpected"] = Value::Bool(true);
        assert!(!valid_midi_control_activity(&invalid.to_string()));
    }

    #[test]
    fn background_mode_suppresses_only_ephemeral_presentation_events() {
        for kind in [
            EVENT_TELEMETRY,
            EVENT_PLUGIN_METERS,
            EVENT_IO_METERS,
            EVENT_MIDI_ACTIVITY,
            EVENT_MIDI_LEARN_CANDIDATE,
            EVENT_MIDI_CONTROL_ACTIVITY,
        ] {
            assert!(!should_forward_to_frontend(kind, true), "event kind {kind}");
            assert!(should_forward_to_frontend(kind, false), "event kind {kind}");
        }
        for kind in [1, 2, 4, 5, 7, 9, 11, 13, 14, 16, 17, 19, 20, 22, 23, 24] {
            assert!(should_forward_to_frontend(kind, true), "event kind {kind}");
        }
    }
}
