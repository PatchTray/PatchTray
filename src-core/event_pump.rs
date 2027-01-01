//! Framework-neutral event pump shared by the Tauri and Rune applications.
//!
//! One background thread drains the C++ engine queues, keeps the caches in
//! `EngineState` current, resolves apply and GET_GRAPH waiters, and forwards
//! frontend events. Everything that depends on the UI framework goes through
//! [`PumpHost`]; `src-tauri/src/event_pump.rs` and `src-rune/event_pump.rs`
//! include this file with `#[path]` and implement that trait.

use crate::audio_config::{
    AudioDeviceConfig, DeviceBackend, DeviceCapabilities, VmObservability, VoiceMeeterObservation,
};
use crate::bridge::ffi;
use crate::presets;
use crate::state::{
    DeviceCatalogCache, EngineEventPayload, EngineState, MidiInputCatalogCache,
    PendingGraphRequest, PendingSave,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What the pump needs from the application that runs it.
pub trait PumpHost: Send + 'static {
    /// Runs `f` against the engine state, or returns `None` once that state no
    /// longer exists, which ends the pump. The pump calls this once per cycle,
    /// so a host that owns the state through an `Arc` holds a strong reference
    /// only while a cycle runs and never while the pump sleeps.
    fn with_state<R>(&self, f: impl FnOnce(&EngineState) -> R) -> Option<R>;

    /// Whether the main window is hidden or minimized.
    fn is_backgrounded(&self) -> bool;

    /// Delivers one event to the main window. Called without any
    /// `EngineState` lock held, so a synchronous listener may read the state.
    fn emit(&self, channel: &'static str, payload: PumpPayload);
}

/// Payload of one frontend event. It serializes as the wrapped value alone.
#[derive(Clone, Serialize)]
#[serde(untagged)]
pub enum PumpPayload {
    Engine(EngineEventPayload),
    DeviceCatalog(DeviceCatalogCache),
    DeviceCapabilities(DeviceCapabilities),
    VoiceMeeter(VoiceMeeterObservation),
    Json(Value),
}

/// Engine event kinds consumed by the pump beyond the generic pass-through.
/// Values are pinned with `AudioEngine.cpp` (Lane C3): 6/7 remain
/// EVENT_DEVICES_LIST / EVENT_DEVICE_STATE.
const EVENT_TELEMETRY: u32 = 3;
const EVENT_WINDOW: u32 = 4;
const EVENT_ERROR: u32 = 5;
const EVENT_DEVICE_STATE: u32 = 7;
const EVENT_LATENCY_CHANGED: u32 = 9;
const EVENT_GRAPH_STATE: u32 = 11;
const EVENT_PARAMETER_CHANGED: u32 = 14;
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
/// forwarded to the frontend at most once per interval, which bounds IPC churn
/// and keeps the in-process event queue from backing up. Telemetry repeats, so
/// its intermediate frames are dropped. The engine reports a meter only when
/// it changes, so those are coalesced instead: see [`PluginMeters`] and
/// [`IoMeters`].
const FRONTEND_FORWARD_INTERVAL: Duration = Duration::from_millis(30);

/// `safety_limits::kNodeIdBytes`, `kGraphNodes` and `kPluginParameters`. The
/// engine enforces all three, so they bound the pending meters without ever
/// losing a real one.
const MAX_NODE_ID_BYTES: usize = 128;
const MAX_METER_NODES: usize = 128;
const MAX_METERS_PER_NODE: usize = 4096;

/// How long `EventPumpHandle::shutdown` waits for the thread. A normal exit
/// takes at most one poll interval; only a blocked host callback, disk write,
/// or VoiceMeeter Remote call can reach this limit.
const SHUTDOWN_JOIN_TIMEOUT: Duration = Duration::from_secs(3);

/// The VoiceMeeter Insert ASIO drivers, pinned with
/// `vm_profile_for_asio_driver` in JsonUtils.cpp (case-insensitive).
const VOICEMEETER_INSERT_DRIVERS: [&str; 2] = [
    "Voicemeeter Insert Virtual ASIO",
    "Voicemeeter Potato Insert Virtual ASIO",
];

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
    host: &impl PumpHost,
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
    host.emit(channel, PumpPayload::Engine(payload));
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

/// `now` sends the batch even if its forward gate is still closed.
fn flush_runtime_control_batch(
    host: &impl PumpHost,
    last: &mut Instant,
    pending: &mut HashMap<String, Value>,
    now: bool,
) -> bool {
    if pending.is_empty() {
        return false;
    }
    if now {
        *last = Instant::now();
    } else if !throttle_forward(last, FRONTEND_FORWARD_INTERVAL) {
        return false;
    }
    let updates = pending.drain().map(|(_, value)| value).collect::<Vec<_>>();
    let payload = EngineEventPayload {
        kind: EVENT_MIDI_RUNTIME_CONTROL,
        code: 0,
        message: serde_json::json!({"updates":updates}).to_string(),
    };
    host.emit("midi-runtime-control", PumpPayload::Engine(payload));
    true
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

#[derive(serde::Deserialize, serde::Serialize)]
struct ProbeError {
    catalog_id: String,
    capability_revision: u64,
    error: String,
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
    pub shutdown: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    pub join_handle: Mutex<Option<thread::JoinHandle<()>>>,
}

impl EventPumpHandle {
    /// Stops the pump and waits for its thread, within a fixed limit. Once
    /// this returns the pump no longer polls the engine, even if the thread
    /// had to be left behind (see `drain_engine`).
    pub fn shutdown(&self) {
        self.shutdown_within(SHUTDOWN_JOIN_TIMEOUT);
    }

    fn shutdown_within(&self, timeout: Duration) {
        self.shutdown.store(true, Ordering::SeqCst);
        let handle = self
            .join_handle
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        let Some(handle) = handle else {
            return;
        };
        // The pump borrows the state for a cycle at a time. If every other
        // owner lets go during a cycle, `EngineState::drop` runs on the pump
        // thread and lands here; joining would then wait on itself forever.
        if handle.thread().id() == thread::current().id() {
            return;
        }
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                eprintln!("event_pump: thread did not stop within {timeout:?}; leaving it behind");
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        let _ = handle.join();
    }

    pub fn is_alive(&self) -> bool {
        self.running.load(Ordering::Acquire) && !self.shutdown.load(Ordering::Acquire)
    }
}

/// Process one kind-11 GET_GRAPH result for a pending preset save. This is
/// the preset-save completion path, preserved verbatim from the pre-slot
/// implementation: engine graph merged with the UI graph, UI fallback when
/// the engine capture is empty/failed, `preset-saved` event on success and
/// failure, plus an `engine-event` diagnostic on failure.
fn resolve_preset_save(
    host: &impl PumpHost,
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
        Ok(_) => host.emit(
            "preset-saved",
            PumpPayload::Json(serde_json::json!({
                "ok": true,
                "name": save.name,
            })),
        ),
        Err(err) => {
            host.emit(
                "preset-saved",
                PumpPayload::Json(serde_json::json!({
                    "ok": false,
                    "name": save.name,
                    "error": err,
                })),
            );
            host.emit(
                "engine-event",
                PumpPayload::Engine(EngineEventPayload {
                    kind: EVENT_ERROR,
                    code: 1,
                    message: format!("preset save failed: {err}"),
                }),
            );
        }
    }
}

/// VoiceMeeter Remote is needed while the last probed device has an Insert
/// profile (the picker shows its live state and V19 checks its rate), and
/// while the committed session runs on an Insert driver (V17 gates it).
/// Probing another device replaces the capabilities but not the session, so
/// neither condition covers the other.
fn voicemeeter_remote_needed(state: &EngineState) -> bool {
    let profile_probed = state
        .device_capabilities
        .read()
        .is_ok_and(|caps| caps.as_ref().is_some_and(|caps| caps.vm_profile.is_some()));
    profile_probed
        || state.session_request.read().is_ok_and(|request| {
            request
                .as_ref()
                .is_some_and(|request| is_voicemeeter_insert(&request.device))
        })
}

fn is_voicemeeter_insert(device: &AudioDeviceConfig) -> bool {
    device.backend == DeviceBackend::Asio
        && VOICEMEETER_INSERT_DRIVERS
            .iter()
            .any(|driver| device.display_name.eq_ignore_ascii_case(driver))
}

struct VoiceMeeterCycle {
    active: bool,
    forwarded: bool,
}

/// Owns the VoiceMeeter Remote client. Bare ASIO/WASAPI sessions never
/// discover, load, log in to, or poll the VoiceMeeter DLL; dropping the
/// observer logs out and unloads it.
struct VoiceMeeterMonitor {
    observer: Option<crate::voicemeeter_remote::SystemRemoteObserver>,
    discovery_attempted: bool,
    /// Last observability the native session gate accepted.
    pushed: Option<VmObservability>,
    /// Whether `EngineState::voicemeeter_observation` may hold a snapshot.
    snapshot_stored: bool,
}

impl VoiceMeeterMonitor {
    fn new() -> Self {
        Self {
            observer: None,
            discovery_attempted: false,
            // The native gate starts unblocked, which is exactly what
            // `Unavailable` means. Seeding it avoids a redundant startup
            // command on the common path where no VoiceMeeter session is ever
            // opened.
            pushed: Some(VmObservability::Unavailable),
            snapshot_stored: false,
        }
    }

    fn run_cycle(
        &mut self,
        host: &impl PumpHost,
        state: &EngineState,
        shutdown: &AtomicBool,
    ) -> VoiceMeeterCycle {
        if !voicemeeter_remote_needed(state) {
            self.observer = None;
            self.discovery_attempted = false;
            if self.snapshot_stored {
                if let Ok(mut slot) = state.voicemeeter_observation.write() {
                    *slot = None;
                }
                self.snapshot_stored = false;
            }
            // The session is no longer a VoiceMeeter Insert. A gate left set
            // by the previous session would mute this one forever.
            self.sync_engine_gate(state, VmObservability::Unavailable, 0);
            return VoiceMeeterCycle {
                active: false,
                forwarded: false,
            };
        }

        if !self.discovery_attempted {
            self.observer = crate::voicemeeter_remote::discover();
            self.discovery_attempted = true;
        }
        let mut forwarded = false;
        if let Some(observer) = self.observer.as_mut() {
            let observation = observer.poll();
            // A Remote call can block. If shutdown gave up waiting meanwhile,
            // this observation belongs to a session that no longer exists.
            if let Some(observation) = observation.filter(|_| !shutdown.load(Ordering::SeqCst)) {
                if let Ok(mut slot) = state.voicemeeter_observation.write() {
                    *slot = Some(observation.clone());
                    self.snapshot_stored = true;
                }
                // V17: mute/hold the native session before the frontend is
                // told. `poll()` is already edge-triggered, and the gate
                // filters the remaining non-status changes such as a PATCH
                // INSERT toggle.
                self.sync_engine_gate(state, observation.status, observation.option_sample_rate_hz);
                host.emit(
                    "voicemeeter-observation",
                    PumpPayload::VoiceMeeter(observation),
                );
                forwarded = true;
            }
        } else {
            // Discovery failed for a VoiceMeeter session: Remote cannot
            // observe anything, so clear any gate a previous session left set
            // and fall back to the native callback watchdog.
            self.sync_engine_gate(state, VmObservability::Unavailable, 0);
        }
        VoiceMeeterCycle {
            active: true,
            forwarded,
        }
    }

    /// Forwards an observability transition to the native session gate (V17)
    /// and records what was actually accepted.
    ///
    /// Only transitions are sent. A rejected command (the shutdown/recovery
    /// gate) is deliberately not recorded, so a later cycle retries it rather
    /// than leaving the native gate stale for the rest of the session.
    fn sync_engine_gate(
        &mut self,
        state: &EngineState,
        observability: VmObservability,
        option_sample_rate_hz: u32,
    ) {
        if self.pushed == Some(observability) {
            return;
        }
        if crate::state::push_voicemeeter_engine_state(state, observability, option_sample_rate_hz)
            .is_ok()
        {
            self.pushed = Some(observability);
        }
    }
}

struct PolledEvent {
    payload: EngineEventPayload,
    #[cfg(debug_assertions)]
    polled_at: Instant,
}

/// Takes everything the engine has queued. Events are handled later, outside
/// the engine lock.
///
/// Teardown stops the pump and then uses the engine without holding its mutex.
/// Rechecking `shutdown` under that mutex means that even a thread shutdown
/// gave up on can never poll the engine again.
fn drain_engine(
    state: &EngineState,
    shutdown: &AtomicBool,
) -> (Vec<PolledEvent>, Vec<ffi::EngineApplyResult>) {
    let mut events = Vec::new();
    let mut apply_results = Vec::new();
    let Ok(mut guard) = state.engine.lock() else {
        return (events, apply_results);
    };
    if shutdown.load(Ordering::SeqCst) {
        return (events, apply_results);
    }
    let Some(mut engine) = guard.as_mut() else {
        return (events, apply_results);
    };

    // WIN-11: drain the dedicated non-droppable apply-result queue every
    // cycle. Results arrive in COMPLETION order, not request order, so take
    // everything available; each one is correlated by request ID.
    //
    // Results come before events. Whatever the engine reported before it
    // finished an apply is then always part of the same batch as its result.
    let mut result = ffi::EngineApplyResult {
        request_id: 0,
        session_generation: 0,
        status: 0,
        active_session_available: false,
        rollback_attempted: false,
        rollback_succeeded: false,
        error_code: String::new(),
        error_message: String::new(),
    };
    while ffi::engine_poll_apply_result(engine.as_mut(), &mut result) {
        apply_results.push(result.clone());
    }

    let mut event = ffi::EngineEvent {
        kind: 0,
        code: 0,
        message: String::new(),
    };
    while ffi::engine_poll_event(engine.as_mut(), &mut event) {
        events.push(PolledEvent {
            payload: EngineEventPayload {
                kind: event.kind,
                code: event.code,
                message: std::mem::take(&mut event.message),
            },
            #[cfg(debug_assertions)]
            polled_at: Instant::now(),
        });
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
    }
    (events, apply_results)
}

/// EVENT_METER_UPDATE (kind 15): the read-only parameters of one plug-in that
/// changed since the engine last reported them.
#[derive(Serialize, Deserialize)]
struct PluginMeterUpdate {
    node_id: String,
    meters: Vec<PluginMeter>,
}

#[derive(Serialize, Deserialize)]
struct PluginMeter {
    param_id: u32,
    value_norm: f64,
    #[serde(default)]
    plain: String,
}

/// Merges EVENT_METER_UPDATE messages, keeping the newest value of every
/// plug-in meter. An update lists only what changed and is never repeated, so
/// dropping one instead would leave the frontend on an old value until the
/// meter happens to move again.
#[derive(Default)]
pub struct PluginMeterBatch {
    nodes: BTreeMap<String, BTreeMap<u32, PluginMeter>>,
}

impl PluginMeterBatch {
    /// Returns false, leaving the batch as it was, for a message that breaks
    /// the wire contract.
    pub fn push(&mut self, message: &str) -> bool {
        let Ok(update) = serde_json::from_str::<PluginMeterUpdate>(message) else {
            return false;
        };
        if update.node_id.is_empty() || update.node_id.len() > MAX_NODE_ID_BYTES {
            return false;
        }
        if update.meters.is_empty() {
            return true;
        }
        if self.nodes.len() >= MAX_METER_NODES && !self.nodes.contains_key(&update.node_id) {
            return false;
        }
        let meters = self.nodes.entry(update.node_id).or_default();
        for meter in update.meters {
            if meters.len() < MAX_METERS_PER_NODE || meters.contains_key(&meter.param_id) {
                meters.insert(meter.param_id, meter);
            }
        }
        true
    }

    /// Empties the batch into one message per node, in the engine's own format.
    pub fn drain(&mut self) -> impl Iterator<Item = String> {
        std::mem::take(&mut self.nodes)
            .into_iter()
            .map(|(node_id, meters)| {
                let update = PluginMeterUpdate {
                    node_id,
                    meters: meters.into_values().collect(),
                };
                serde_json::to_string(&update).expect("plain data always serializes")
            })
    }
}

/// Plug-in meters that have not been sent to the frontend yet.
struct PluginMeters {
    pending: PluginMeterBatch,
    last_forward: Instant,
}

impl PluginMeters {
    /// Drops what an unloaded or replaced plug-in left behind. The engine
    /// announces each one with an `invalidated` discovery event, in order with
    /// the meters. Plug-ins that survive a graph change are not announced and
    /// must keep their values, because the engine will not repeat them.
    fn discard_invalidated(&mut self, discovery: &str) {
        #[derive(Deserialize)]
        struct Discovery {
            node_id: String,
            status: String,
        }
        if self.pending.nodes.is_empty() {
            return;
        }
        if let Ok(event) = serde_json::from_str::<Discovery>(discovery) {
            if event.status == "invalidated" {
                self.pending.nodes.remove(&event.node_id);
            }
        }
    }

    /// Sends one event per node.
    fn flush(&mut self, host: &impl PumpHost) -> bool {
        if self.pending.nodes.is_empty()
            || !throttle_forward(&mut self.last_forward, FRONTEND_FORWARD_INTERVAL)
        {
            return false;
        }
        for message in self.pending.drain() {
            host.emit(
                "meter-update",
                PumpPayload::Engine(EngineEventPayload {
                    kind: EVENT_PLUGIN_METERS,
                    code: 0,
                    message,
                }),
            );
        }
        true
    }
}

/// Newest unsent device meter frame. Each frame is a complete snapshot, but
/// the engine skips frames identical to the last one, so the final frame
/// before a quiet spell must get through.
///
/// Frames are held while audio is stopped, or a stopped device would appear to
/// have signal: the engine announces the stop before it has drained what the
/// last callbacks measured. They are not discarded, because the first frame of
/// a new session can also arrive before its `Running` state.
struct IoMeters {
    pending: Option<EngineEventPayload>,
    last_forward: Instant,
    /// Layout generation of the newest frame seen, sent or not.
    generation: Option<u64>,
    /// `generation` when the device was closed, until audio runs again.
    closed_generation: Option<u64>,
    audio_running: bool,
    /// Callback count of the first telemetry seen while audio was stopped.
    stopped_callbacks: Option<u64>,
}

impl IoMeters {
    /// Returns false for a payload that breaks the wire contract.
    fn push(&mut self, frame: EngineEventPayload) -> bool {
        #[derive(Deserialize)]
        struct Frame {
            generation: u64,
        }
        let Ok(Frame { generation }) = serde_json::from_str(&frame.message) else {
            return false;
        };
        self.generation = Some(generation);
        self.pending = Some(frame);
        true
    }

    fn device_state(&mut self, message: &str) {
        #[derive(Deserialize)]
        struct DeviceState {
            status: String,
        }
        let Ok(state) = serde_json::from_str::<DeviceState>(message) else {
            return;
        };
        // `Running` is also repeated to carry warnings about a live session.
        if state.status == "Running" {
            self.resume();
            return;
        }
        self.audio_running = false;
        self.stopped_callbacks = None;
        if state.status == "Stopped" {
            self.pending = None;
            self.closed_generation = self.generation;
        }
    }

    /// Audio can carry on without a new `Running` state, for example after an
    /// error that left the previous session alive. One report after a stop
    /// proves nothing, as it may be a late one; an advancing count does.
    fn telemetry(&mut self, message: &str) {
        #[derive(Deserialize)]
        struct Telemetry {
            callback_count: u64,
        }
        if self.audio_running {
            return;
        }
        if let Ok(telemetry) = serde_json::from_str::<Telemetry>(message) {
            let first = *self
                .stopped_callbacks
                .get_or_insert(telemetry.callback_count);
            if first != telemetry.callback_count {
                self.resume();
            }
        }
    }

    fn resume(&mut self) {
        self.audio_running = true;
        // A held frame of the closed device's generation is one of its late
        // ones. This is checked only once: a rollback can restore an earlier
        // generation, so an old number alone does not make a frame stale.
        if self.closed_generation.take() == self.generation {
            self.pending = None;
        }
    }

    /// Whether a frame is waiting for nothing but its forward gate.
    fn is_due(&self) -> bool {
        self.audio_running && self.pending.is_some()
    }

    fn flush(&mut self, host: &impl PumpHost) -> bool {
        if !self.is_due() || !throttle_forward(&mut self.last_forward, FRONTEND_FORWARD_INTERVAL) {
            return false;
        }
        if let Some(frame) = self.pending.take() {
            host.emit("io-meter-update", PumpPayload::Engine(frame));
        }
        true
    }
}

/// State the pump thread carries from one cycle to the next.
struct EventPump {
    voicemeeter: VoiceMeeterMonitor,
    // Presentation-only forward gates (see FRONTEND_FORWARD_INTERVAL).
    last_telemetry_forward: Instant,
    last_midi_activity_forward: Instant,
    last_midi_control_state_forward: Instant,
    last_midi_candidate_forward: Instant,
    last_midi_runtime_forward: Instant,
    last_midi_control_activity_forward: Instant,
    // Latest-wins slots waiting for their forward gate.
    pending_midi_control_state: Option<EngineEventPayload>,
    pending_midi_candidate: Option<EngineEventPayload>,
    pending_midi_runtime: HashMap<String, Value>,
    pending_midi_control_activity: Option<EngineEventPayload>,
    plugin_meters: PluginMeters,
    io_meters: IoMeters,
    /// Whether the window was hidden when meters were last due.
    meters_hidden: bool,
}

impl EventPump {
    fn new() -> Self {
        let now = Instant::now();
        // The first MIDI control event is forwarded without delay.
        let midi_control_ready = now.checked_sub(FRONTEND_FORWARD_INTERVAL).unwrap_or(now);
        Self {
            voicemeeter: VoiceMeeterMonitor::new(),
            last_telemetry_forward: now,
            last_midi_activity_forward: now,
            last_midi_control_state_forward: midi_control_ready,
            last_midi_candidate_forward: midi_control_ready,
            last_midi_runtime_forward: midi_control_ready,
            last_midi_control_activity_forward: midi_control_ready,
            pending_midi_control_state: None,
            pending_midi_candidate: None,
            pending_midi_runtime: HashMap::with_capacity(64),
            pending_midi_control_activity: None,
            plugin_meters: PluginMeters {
                pending: PluginMeterBatch::default(),
                last_forward: now,
            },
            io_meters: IoMeters {
                pending: None,
                last_forward: now,
                generation: None,
                closed_generation: None,
                audio_running: true,
                stopped_callbacks: None,
            },
            meters_hidden: false,
        }
    }

    /// Runs one poll and returns how long to sleep before the next.
    fn run_cycle(
        &mut self,
        host: &impl PumpHost,
        state: &EngineState,
        shutdown: &AtomicBool,
    ) -> Duration {
        let voicemeeter = self.voicemeeter.run_cycle(host, state, shutdown);
        let (events, apply_results) = drain_engine(state, shutdown);
        let backgrounded = host.is_backgrounded();

        let mut forwarded_any = voicemeeter.forwarded || !events.is_empty();
        for event in events {
            self.dispatch(host, state, event, backgrounded);
        }
        self.resolve_applies(host, state, apply_results);
        forwarded_any |= self.flush_midi_control(host, state, backgrounded);
        forwarded_any |= self.flush_meters(host);

        // Poll faster when active, back off when idle.
        if voicemeeter.active {
            Duration::from_millis(15)
        } else if forwarded_any {
            Duration::from_millis(10)
        } else {
            Duration::from_millis(50)
        }
    }

    /// Wakes apply waiters once everything reported before their result is on
    /// its way: device transitions, since a failed open may emit Disconnected
    /// and a rollback Running, and bypass and mute switches still waiting for
    /// their forward gate. `resolve_pending_apply` commits `session_request`
    /// before it wakes the waiter.
    fn resolve_applies(
        &mut self,
        host: &impl PumpHost,
        state: &EngineState,
        results: Vec<ffi::EngineApplyResult>,
    ) {
        if results.is_empty() {
            return;
        }
        flush_runtime_control_batch(
            host,
            &mut self.last_midi_runtime_forward,
            &mut self.pending_midi_runtime,
            true,
        );
        for result in results {
            crate::state::resolve_pending_apply(state, result);
        }
    }

    fn dispatch(
        &mut self,
        host: &impl PumpHost,
        state: &EngineState,
        event: PolledEvent,
        backgrounded: bool,
    ) {
        let payload = event.payload;
        if payload.kind == EVENT_PLUGIN_PARAM_DISCOVERY {
            self.plugin_meters.discard_invalidated(&payload.message);
        }
        if let Some(channel) = plugin_param_event_channel(payload.kind) {
            // Authoritative catalog, lifecycle, and metadata state is
            // forwarded verbatim even while the main window is in the
            // background. The classifier excludes every typed route from
            // duplicate generic engine-event delivery.
            #[cfg(debug_assertions)]
            log_plugin_param_transport(payload.kind, payload.message.len(), event.polled_at);
            host.emit(channel, PumpPayload::Engine(payload));
            return;
        }
        if let Some(channel) = midi_control_event_channel(payload.kind) {
            self.dispatch_midi_control(host, state, channel, payload, backgrounded);
            return;
        }
        match payload.kind {
            EVENT_LATENCY_CHANGED => {
                host.emit("latency-changed", PumpPayload::Engine(payload));
                return;
            }
            EVENT_PARAMETER_CHANGED => {
                host.emit("parameter-changed", PumpPayload::Engine(payload));
                return;
            }
            // Meters are kept even while the window is hidden and sent by
            // `flush_meters`.
            EVENT_PLUGIN_METERS => {
                if !self.plugin_meters.pending.push(&payload.message) {
                    eprintln!("event_pump: dropping malformed plugin meter event");
                }
                return;
            }
            EVENT_IO_METERS => {
                if !self.io_meters.push(payload) {
                    eprintln!("event_pump: dropping malformed IO meter event");
                }
                return;
            }
            EVENT_DEVICE_STATE => {
                track_stream(state, &payload.message);
                self.io_meters.device_state(&payload.message);
            }
            EVENT_TELEMETRY => self.io_meters.telemetry(&payload.message),
            EVENT_GRAPH_STATE => {
                resolve_graph_request(host, state, payload.message);
                return;
            }
            EVENT_WINDOW => track_open_editor(state, &payload.message),
            EVENT_DEVICE_CATALOG => {
                // Cache before forwarding (spec §4.2 item 2): the typed
                // re-emit carries the cached value, never the raw string. The
                // lock is released first so a listener can read the cache.
                let updated = state.device_catalog.write().ok().and_then(|mut cache| {
                    (ingest_device_catalog(&mut cache, &payload.message) == CacheIngest::Updated)
                        .then(|| cache.clone())
                });
                if let Some(catalog) = updated {
                    host.emit("audio-device-catalog", PumpPayload::DeviceCatalog(catalog));
                }
            }
            EVENT_DEVICE_CAPABILITIES => {
                // Errors omit the channel lists. Never replace the last
                // successful probe or turn an immediate failure into a timeout.
                if let Ok(failure) = serde_json::from_str::<ProbeError>(&payload.message) {
                    if !failure.catalog_id.is_empty() && !failure.error.is_empty() {
                        host.emit(
                            "audio-device-probe-error",
                            PumpPayload::Json(serde_json::json!(failure)),
                        );
                        return;
                    }
                }
                let updated = state.device_capabilities.write().ok().and_then(|mut slot| {
                    match ingest_device_capabilities(&mut slot, &payload.message) {
                        CacheIngest::Updated => slot.clone(),
                        CacheIngest::Stale | CacheIngest::Malformed => None,
                    }
                });
                if let Some(capabilities) = updated {
                    host.emit(
                        "audio-device-capabilities",
                        PumpPayload::DeviceCapabilities(capabilities),
                    );
                }
            }
            EVENT_MIDI_INPUT_CATALOG => {
                if let Ok(mut cache) = state.midi_input_catalog.write() {
                    let _ = ingest_midi_catalog(&mut cache, &payload.message);
                }
            }
            _ => {}
        }
        if needs_generic_frontend_event(payload.kind)
            && should_forward_to_frontend(payload.kind, backgrounded)
            && (payload.kind != EVENT_TELEMETRY
                || throttle_forward(&mut self.last_telemetry_forward, FRONTEND_FORWARD_INTERVAL))
            && (payload.kind != EVENT_MIDI_ACTIVITY
                || throttle_forward(
                    &mut self.last_midi_activity_forward,
                    FRONTEND_FORWARD_INTERVAL,
                ))
        {
            host.emit("engine-event", PumpPayload::Engine(payload));
        }
    }

    fn dispatch_midi_control(
        &mut self,
        host: &impl PumpHost,
        state: &EngineState,
        channel: &'static str,
        payload: EngineEventPayload,
        backgrounded: bool,
    ) {
        let valid = match payload.kind {
            EVENT_MIDI_LEARN_SESSION => ingest_midi_learn_session(state, &payload.message),
            EVENT_MIDI_LEARN_CANDIDATE => valid_midi_learn_candidate(
                state.active_midi_learn_token.load(Ordering::Acquire),
                &payload.message,
            ),
            EVENT_MIDI_RUNTIME_CONTROL => {
                retain_runtime_control_update(&mut self.pending_midi_runtime, &payload.message)
            }
            EVENT_MIDI_CONTROL_ACTIVITY => valid_midi_control_activity(&payload.message),
            _ => serde_json::from_str::<Value>(&payload.message).is_ok(),
        };
        if !valid {
            eprintln!(
                "event_pump: dropping malformed or stale MIDI control event kind {}",
                payload.kind
            );
            return;
        }
        if payload.kind == EVENT_MIDI_LEARN_SESSION {
            host.emit(channel, PumpPayload::Engine(payload));
            return;
        }
        if !should_forward_to_frontend(payload.kind, backgrounded) {
            return;
        }
        match payload.kind {
            EVENT_MIDI_CONTROL_STATE => self.pending_midi_control_state = Some(payload),
            EVENT_MIDI_LEARN_CANDIDATE => self.pending_midi_candidate = Some(payload),
            EVENT_MIDI_CONTROL_ACTIVITY => self.pending_midi_control_activity = Some(payload),
            // Runtime control was already merged into its batch above.
            _ => {}
        }
    }

    /// Fixed latest-wins slots retain the final semantic update rather than
    /// dropping it when multiple native events arrive inside one 30 ms
    /// cadence. Runtime state batches the latest value per node/action so
    /// distinct targets are never collapsed together.
    ///
    /// Returns true while anything was sent or is still waiting, which keeps
    /// the pump on its fast cadence until the slots are empty.
    fn flush_midi_control(
        &mut self,
        host: &impl PumpHost,
        state: &EngineState,
        backgrounded: bool,
    ) -> bool {
        let active_learn_token = state.active_midi_learn_token.load(Ordering::Acquire);
        let mut active = flush_latest_midi_event(
            host,
            "midi-control-state",
            &mut self.last_midi_control_state_forward,
            &mut self.pending_midi_control_state,
            backgrounded,
            active_learn_token,
        );
        active |= flush_latest_midi_event(
            host,
            "midi-learn-candidate",
            &mut self.last_midi_candidate_forward,
            &mut self.pending_midi_candidate,
            backgrounded,
            active_learn_token,
        );
        active |= flush_runtime_control_batch(
            host,
            &mut self.last_midi_runtime_forward,
            &mut self.pending_midi_runtime,
            false,
        );
        active |= flush_latest_midi_event(
            host,
            "midi-control-activity",
            &mut self.last_midi_control_activity_forward,
            &mut self.pending_midi_control_activity,
            backgrounded,
            active_learn_token,
        );
        active
            || self.pending_midi_control_state.is_some()
            || self.pending_midi_candidate.is_some()
            || !self.pending_midi_runtime.is_empty()
            || self.pending_midi_control_activity.is_some()
    }

    /// Sends coalesced meters once their gate allows, whether or not anything
    /// new arrived. A hidden window is not woken: its meters stay pending and
    /// go out after it is shown.
    ///
    /// Returns true while anything was sent or is about to be, which keeps the
    /// pump on its fast cadence until the last values are out.
    fn flush_meters(&mut self, host: &impl PumpHost) -> bool {
        // Read again rather than once per cycle. The frontend ignores meters
        // from the moment it is hidden, and these are not repeated.
        if host.is_backgrounded() {
            self.meters_hidden = true;
            return false;
        }
        if std::mem::take(&mut self.meters_hidden) {
            // The host clears its flag just before it tells the frontend.
            // Waiting one interval lets that notice arrive first.
            let shown = Instant::now();
            self.plugin_meters.last_forward = shown;
            self.io_meters.last_forward = shown;
        }
        let mut active = self.plugin_meters.flush(host);
        active |= self.io_meters.flush(host);
        active || !self.plugin_meters.pending.nodes.is_empty() || self.io_meters.is_due()
    }
}

/// Hands one GET_GRAPH result to its waiter. The event carries no correlation
/// ID: arbitration happens by slot occupancy. The engine supports one
/// outstanding GET_GRAPH, so the pump takes exactly one pending request and
/// dispatches by variant.
fn resolve_graph_request(host: &impl PumpHost, state: &EngineState, engine_graph: String) {
    let request = state
        .pending_graph_request
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    match request {
        Some(PendingGraphRequest::Save(save)) => {
            resolve_preset_save(host, state, save, &engine_graph);
        }
        Some(PendingGraphRequest::Capture(capture)) => {
            // The raw graph travels as Ok; parsing and filtering happen in the
            // capture command's waiter. A send error only means the IPC future
            // was dropped (window closed) — the slot is already taken, nothing
            // to clean up.
            let _ = capture.sender.send(Ok(engine_graph));
        }
        None => {
            eprintln!("event_pump: dropping kind-11 graph result with no pending request");
        }
    }
}

/// Notes whether the stream of the committed session was stopped. A device that
/// was lost can come back to the same session, so that does not count.
fn track_stream(state: &EngineState, message: &str) {
    let report = serde_json::from_str::<Value>(message).unwrap_or_default();
    let stopped = match report["status"].as_str() {
        Some("Stopped") => true,
        Some("Running") => false,
        _ => return,
    };
    state.stream_stopped.store(stopped, Ordering::Release);
}

/// EVENT_WINDOW lifecycle: JUCE owns the independent editor windows.
fn track_open_editor(state: &EngineState, message: &str) {
    let Ok(mut open_editors) = state.open_editors.lock() else {
        return;
    };
    if let Some(node_id) = message.strip_prefix("plugin editor opened:") {
        if !node_id.is_empty() {
            open_editors.insert(node_id.to_string());
        }
    } else if let Some(node_id) = message.strip_prefix("plugin editor closed:") {
        open_editors.remove(node_id);
    }
}

struct RunningGuard(Arc<AtomicBool>);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// WIN-11 orphan guard: however the pump exits (shutdown flag or a panic),
/// fail every still-registered apply waiter without committing any candidate
/// request. The native shutdown path normally produces `apply_cancelled`
/// results before this runs; this drain is the final guarantee that no IPC
/// waiter blocks forever.
///
/// The single GET_GRAPH slot gets the same guarantee: a capture waiter gets an
/// error, a pending save is dropped (it can never be written without the
/// pump). If the state is already gone, dropping it disconnected the waiters.
struct OrphanGuard<'a, H: PumpHost>(&'a H);

impl<H: PumpHost> Drop for OrphanGuard<'_, H> {
    fn drop(&mut self) {
        self.0.with_state(|state| {
            crate::state::fail_all_pending_applies(state);
            crate::state::fail_pending_graph_request(state);
        });
    }
}

/// Starts the thread that drains the C++ engine and forwards its events to
/// `host`. The host must be able to reach the engine state already.
pub fn spawn(host: impl PumpHost) -> EventPumpHandle {
    let shutdown = Arc::new(AtomicBool::new(false));
    let running = Arc::new(AtomicBool::new(true));

    let stop = shutdown.clone();
    let running_guard = RunningGuard(running.clone());
    let join_handle = thread::spawn(move || {
        // Locals drop in reverse order: waiters are released first, then
        // VoiceMeeter Remote logs out, then the host goes, and only then does
        // the pump stop reporting itself as running.
        let _running = running_guard;
        let host = host;
        let mut pump = EventPump::new();
        let _orphans = OrphanGuard(&host);

        while !stop.load(Ordering::SeqCst) {
            let Some(delay) = host.with_state(|state| pump.run_cycle(&host, state, &stop)) else {
                break;
            };
            if stop.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(delay);
        }
    });

    EventPumpHandle {
        shutdown,
        running,
        join_handle: Mutex::new(Some(join_handle)),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::audio_config::VmProfile;
    use crate::state::ApplyAudioSessionRequest;
    use std::sync::RwLock;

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

    fn runtime_control(node: &str, value: bool, origin: &str, after_request: u64) -> Value {
        serde_json::json!({
            "node_id": node,
            "action": "mute",
            "value": value,
            "origin": origin,
            "after_request": after_request,
            "during_apply": true,
        })
    }

    fn apply_result(request_id: u64) -> ffi::EngineApplyResult {
        ffi::EngineApplyResult {
            request_id,
            session_generation: 1,
            status: 0,
            active_session_available: true,
            rollback_attempted: false,
            rollback_succeeded: false,
            error_code: String::new(),
            error_message: String::new(),
        }
    }

    /// Notes which applies were still unresolved at each delivery.
    struct ApplyOrderHost {
        state: Arc<EngineState>,
        seen: Mutex<Vec<(&'static str, Value, usize)>>,
    }

    impl PumpHost for ApplyOrderHost {
        fn with_state<R>(&self, f: impl FnOnce(&EngineState) -> R) -> Option<R> {
            Some(f(&self.state))
        }

        fn is_backgrounded(&self) -> bool {
            false
        }

        fn emit(&self, channel: &'static str, payload: PumpPayload) {
            // Taking the lock also proves that delivery does not hold it.
            let unresolved = self.state.pending_applies.lock().expect("applies").len();
            let payload = serde_json::to_value(payload).expect("payload serializes");
            let message = payload["message"].as_str().expect("message");
            let message = serde_json::from_str(message).expect("message is JSON");
            self.seen
                .lock()
                .expect("seen")
                .push((channel, message, unresolved));
        }
    }

    #[test]
    fn waiting_switches_are_delivered_before_the_apply_they_belong_to_resolves() {
        let state = Arc::new(detached_state());
        let host = ApplyOrderHost {
            state: state.clone(),
            seen: Mutex::default(),
        };
        let mut pump = EventPump::new();
        for id in [7, 8] {
            state.pending_applies.lock().unwrap().insert(
                id,
                crate::state::PendingApply::TimedOut {
                    cancellation_requested: false,
                    timed_out_at: Instant::now(),
                },
            );
        }

        for (value, origin, after) in [(false, "ui", 3), (true, "midi", 3)] {
            let message = runtime_control("a", value, origin, after).to_string();
            let event = polled(EVENT_MIDI_RUNTIME_CONTROL, &message);
            pump.dispatch(&host, &state, event, false);
        }
        pump.resolve_applies(&host, &state, vec![]);
        assert!(host.seen.lock().unwrap().is_empty());
        assert_eq!(pump.pending_midi_runtime.len(), 1);

        // Close the gate, which holds an ordinary flush back.
        let closed = Instant::now();
        pump.last_midi_runtime_forward = closed + FRONTEND_FORWARD_INTERVAL;
        assert!(pump.flush_midi_control(&host, &state, false));
        assert!(host.seen.lock().unwrap().is_empty());
        pump.resolve_applies(&host, &state, vec![apply_result(7), apply_result(8)]);
        assert!(state.pending_applies.lock().unwrap().is_empty());
        assert!(pump.pending_midi_runtime.is_empty());
        // One delivery, ahead of both results, with the origin fields intact.
        let update = runtime_control("a", true, "midi", 3);
        assert_eq!(
            *host.seen.lock().unwrap(),
            [(
                "midi-runtime-control",
                serde_json::json!({ "updates": [update] }),
                2
            )]
        );
        // It starts a new interval, so the next switch is throttled as usual.
        let restarted = pump.last_midi_runtime_forward;
        assert!(restarted >= closed && restarted <= Instant::now());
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

    /// An engine-less state, enough for everything past the native queues.
    pub fn detached_state() -> EngineState {
        EngineState {
            engine: Mutex::new(cxx::UniquePtr::null()),
            plugin_probe: crate::plugin_probe::PluginProbeState::allow_all_for_tests(),
            presets_dir: std::path::PathBuf::new(),
            pending_graph_request: Mutex::new(None),
            event_pump: Mutex::new(None),
            open_editors: Mutex::new(std::collections::HashSet::new()),
            lifecycle: Arc::new(crate::state::ApplicationLifecycle::new(false)),
            device_catalog: RwLock::new(DeviceCatalogCache::default()),
            midi_input_catalog: RwLock::new(MidiInputCatalogCache::default()),
            active_midi_learn_token: AtomicU64::new(0),
            latest_midi_learn_token: AtomicU64::new(0),
            completed_midi_learn_token: AtomicU64::new(0),
            midi_binding_publish_gate: Mutex::new(()),
            latest_midi_binding_generation: AtomicU64::new(0),
            device_capabilities: RwLock::new(None),
            voicemeeter_observation: RwLock::new(None),
            session_request: RwLock::new(None),
            stream_stopped: AtomicBool::new(false),
            next_command_id: AtomicU64::new(1),
            latest_apply_intent: AtomicU64::new(0),
            apply_intent_gate: Mutex::new(()),
            next_capture_token: AtomicU64::new(1),
            pending_applies: Mutex::new(HashMap::new()),
        }
    }

    fn session_request(driver: &str) -> Arc<ApplyAudioSessionRequest> {
        Arc::new(ApplyAudioSessionRequest {
            device: AudioDeviceConfig {
                backend: DeviceBackend::Asio,
                juce_type_name: "ASIO".into(),
                display_name: driver.into(),
                input_endpoint_id: None,
                output_endpoint_id: None,
                container_id: None,
                input_endpoint_name: None,
                output_endpoint_name: None,
                sample_rate_hz: Some(48_000),
                buffer_size_samples: Some(256),
                auto_reconnect: true,
                last_layout_fingerprint: None,
                latency_profile: None,
            },
            capability_revision: None,
            graph: serde_json::json!({ "nodes": [], "connections": [] }),
        })
    }

    fn capabilities(vm_profile: Option<VmProfile>) -> DeviceCapabilities {
        let mut slot = None;
        ingest_device_capabilities(&mut slot, &capabilities_message("sha256:abc", 1));
        let mut capabilities = slot.expect("capabilities parsed");
        capabilities.vm_profile = vm_profile;
        capabilities
    }

    /// Records emissions and checks that none happens under a cache lock.
    #[derive(Clone)]
    struct FakeHost {
        state: Arc<Mutex<Option<Arc<EngineState>>>>,
        emitted: Arc<Mutex<Vec<(&'static str, Value)>>>,
        hidden: Arc<AtomicBool>,
    }

    impl FakeHost {
        fn new(state: Option<Arc<EngineState>>) -> Self {
            Self {
                state: Arc::new(Mutex::new(state)),
                emitted: Arc::default(),
                hidden: Arc::default(),
            }
        }

        fn take_emitted(&self) -> Vec<(&'static str, Value)> {
            std::mem::take(&mut *self.emitted.lock().expect("emitted"))
        }
    }

    impl PumpHost for FakeHost {
        fn with_state<R>(&self, f: impl FnOnce(&EngineState) -> R) -> Option<R> {
            let state = self.state.lock().expect("state").clone()?;
            Some(f(&state))
        }

        fn is_backgrounded(&self) -> bool {
            self.hidden.load(Ordering::SeqCst)
        }

        fn emit(&self, channel: &'static str, payload: PumpPayload) {
            if let Some(state) = self.state.lock().expect("state").as_ref() {
                assert!(state.device_catalog.try_write().is_ok());
                assert!(state.device_capabilities.try_write().is_ok());
                assert!(state.pending_graph_request.try_lock().is_ok());
            }
            let payload = serde_json::to_value(payload).expect("payload serializes");
            self.emitted
                .lock()
                .expect("emitted")
                .push((channel, payload));
        }
    }

    fn polled(kind: u32, message: &str) -> PolledEvent {
        PolledEvent {
            payload: EngineEventPayload {
                kind,
                code: 0,
                message: message.into(),
            },
            #[cfg(debug_assertions)]
            polled_at: Instant::now(),
        }
    }

    fn dispatch(host: &FakeHost, state: &EngineState, kind: u32, message: &str) {
        EventPump::new().dispatch(host, state, polled(kind, message), false);
    }

    /// One pump kept across events, with its meter gates under test control.
    struct MeterRig {
        pump: EventPump,
        host: FakeHost,
        state: Arc<EngineState>,
    }

    impl MeterRig {
        fn new() -> Self {
            let state = Arc::new(detached_state());
            Self {
                pump: EventPump::new(),
                host: FakeHost::new(Some(state.clone())),
                state,
            }
        }

        fn event(&mut self, kind: u32, message: impl Into<String>) {
            let hidden = self.host.is_backgrounded();
            let event = polled(kind, &message.into());
            self.pump.dispatch(&self.host, &self.state, event, hidden);
        }

        fn status(&mut self, status: &str) {
            self.event(
                EVENT_DEVICE_STATE,
                serde_json::json!({ "status": status }).to_string(),
            );
        }

        fn telemetry(&mut self, callback_count: u64) {
            self.event(
                EVENT_TELEMETRY,
                serde_json::json!({ "callback_count": callback_count }).to_string(),
            );
        }

        fn hide(&mut self, hidden: bool) {
            self.host.hidden.store(hidden, Ordering::SeqCst);
        }

        fn elapse_interval(&mut self) {
            for gate in [
                &mut self.pump.plugin_meters.last_forward,
                &mut self.pump.io_meters.last_forward,
            ] {
                *gate = gate
                    .checked_sub(FRONTEND_FORWARD_INTERVAL)
                    .expect("clock is past one interval");
            }
        }

        fn flush(&mut self) -> bool {
            self.pump.flush_meters(&self.host)
        }

        /// Meter messages sent so far, parsed, without other traffic.
        fn sent(&self) -> Vec<Value> {
            self.host
                .take_emitted()
                .into_iter()
                .filter_map(|(channel, payload)| {
                    let kind = match channel {
                        "meter-update" => EVENT_PLUGIN_METERS,
                        "io-meter-update" => EVENT_IO_METERS,
                        _ => return None,
                    };
                    assert_eq!(payload["kind"], kind);
                    assert_eq!(payload["code"], 0);
                    let message = payload["message"].as_str().expect("message");
                    Some(serde_json::from_str(message).expect("message is JSON"))
                })
                .collect()
        }

        fn sent_after_interval(&mut self) -> Vec<Value> {
            self.elapse_interval();
            self.flush();
            self.sent()
        }
    }

    /// `(param_id, value_norm)` pairs in the engine's kind 15 format.
    fn plugin_meters(node_id: &str, meters: &[(u32, f64)]) -> Value {
        let meters: Vec<_> = meters
            .iter()
            .map(|(id, value)| {
                serde_json::json!({
                    "param_id": id,
                    "value_norm": value,
                    "plain": format!("{value} dB"),
                })
            })
            .collect();
        serde_json::json!({ "node_id": node_id, "meters": meters })
    }

    fn io_meters(generation: u64, peak: f64) -> Value {
        serde_json::json!({
            "generation": generation,
            "inputs": [{ "channel": 0, "peak": peak, "rms": 0.25, "clipped": false }],
            "outputs": [],
        })
    }

    #[test]
    fn plugin_meters_merge_per_node_and_parameter() {
        let mut rig = MeterRig::new();
        for update in [
            plugin_meters("a", &[(1, 0.1), (2, 0.2)]),
            plugin_meters("b", &[(1, 0.3)]),
            plugin_meters("a", &[(2, 0.4)]),
            plugin_meters("a", &[(4_000_000_000, 0.5)]),
        ] {
            rig.event(EVENT_PLUGIN_METERS, update.to_string());
        }

        // Inside the interval nothing goes out, but the pump stays awake.
        rig.pump.plugin_meters.last_forward = Instant::now();
        assert!(rig.flush());
        assert_eq!(rig.sent(), Vec::<Value>::new());

        // No further event is needed for the last values to arrive.
        assert_eq!(
            rig.sent_after_interval(),
            [
                plugin_meters("a", &[(1, 0.1), (2, 0.4), (4_000_000_000, 0.5)]),
                plugin_meters("b", &[(1, 0.3)]),
            ]
        );
        rig.elapse_interval();
        assert!(!rig.flush(), "nothing left to send");
        assert_eq!(rig.sent(), Vec::<Value>::new());
    }

    #[test]
    fn io_meters_keep_the_newest_frame() {
        let mut rig = MeterRig::new();
        rig.event(EVENT_IO_METERS, io_meters(1, 0.9).to_string());
        rig.event(EVENT_IO_METERS, io_meters(1, 0.0).to_string());

        rig.pump.io_meters.last_forward = Instant::now();
        assert!(rig.flush());
        assert_eq!(rig.sent(), Vec::<Value>::new());

        assert_eq!(rig.sent_after_interval(), [io_meters(1, 0.0)]);
        rig.elapse_interval();
        assert!(!rig.flush(), "nothing left to send");
    }

    #[test]
    fn the_pump_loop_sends_waiting_meters_without_new_events() {
        let mut rig = MeterRig::new();
        let running = AtomicBool::new(false);
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("a", &[(1, 0.1)]).to_string(),
        );
        rig.event(EVENT_IO_METERS, io_meters(1, 0.5).to_string());

        rig.pump.plugin_meters.last_forward = Instant::now();
        rig.pump.io_meters.last_forward = Instant::now();
        let fast = rig.pump.run_cycle(&rig.host, &rig.state, &running);
        assert_eq!(fast, Duration::from_millis(10));

        rig.elapse_interval();
        rig.pump.run_cycle(&rig.host, &rig.state, &running);
        assert_eq!(
            rig.sent(),
            [plugin_meters("a", &[(1, 0.1)]), io_meters(1, 0.5)]
        );
        let idle = rig.pump.run_cycle(&rig.host, &rig.state, &running);
        assert_eq!(idle, Duration::from_millis(50));
    }

    #[test]
    fn a_hidden_window_is_not_woken_and_gets_final_values_when_shown() {
        let mut rig = MeterRig::new();
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("a", &[(1, 0.9)]).to_string(),
        );
        rig.hide(true);
        for step in 0..1000 {
            let value = f64::from(step) / 1000.0;
            rig.event(
                EVENT_PLUGIN_METERS,
                plugin_meters("b", &[(7, value)]).to_string(),
            );
            rig.event(EVENT_IO_METERS, io_meters(1, value).to_string());
            rig.elapse_interval();
            assert!(!rig.flush(), "hidden meters must not keep the pump awake");
        }
        // The engine repeats `Running` to carry warnings.
        rig.status("Running");
        rig.elapse_interval();
        rig.flush();
        assert_eq!(rig.sent(), Vec::<Value>::new());
        assert_eq!(rig.pump.plugin_meters.pending.nodes.len(), 2);
        assert_eq!(rig.pump.plugin_meters.pending.nodes["b"].len(), 1);

        rig.hide(false);
        // Not before the frontend has learned that it is visible again.
        assert!(rig.flush());
        assert_eq!(rig.sent(), Vec::<Value>::new());
        assert_eq!(
            rig.sent_after_interval(),
            [
                plugin_meters("a", &[(1, 0.9)]),
                plugin_meters("b", &[(7, 0.999)]),
                io_meters(1, 0.999),
            ]
        );
    }

    #[test]
    fn a_graph_change_drops_only_the_meters_of_replaced_plugins() {
        let mut rig = MeterRig::new();
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("gone", &[(1, 0.1)]).to_string(),
        );
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("kept", &[(1, 0.2)]).to_string(),
        );

        // A catalog replay or a finished discovery replaces nothing.
        rig.event(
            13,
            serde_json::json!({ "node_id": "gone", "params": [] }).to_string(),
        );
        rig.event(
            EVENT_PLUGIN_PARAM_DISCOVERY,
            serde_json::json!({ "node_id": "gone", "status": "ready" }).to_string(),
        );
        assert_eq!(rig.pump.plugin_meters.pending.nodes.len(), 2);

        rig.event(
            EVENT_PLUGIN_PARAM_DISCOVERY,
            serde_json::json!({ "node_id": "gone", "status": "invalidated" }).to_string(),
        );
        // What the replacement reports afterwards belongs to it.
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("gone", &[(9, 0.3)]).to_string(),
        );
        assert_eq!(
            rig.sent_after_interval(),
            [
                plugin_meters("gone", &[(9, 0.3)]),
                plugin_meters("kept", &[(1, 0.2)]),
            ]
        );
    }

    #[test]
    fn closing_the_device_drops_its_levels_but_keeps_plugin_meters() {
        let mut rig = MeterRig::new();
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("a", &[(1, 0.1)]).to_string(),
        );
        rig.event(EVENT_IO_METERS, io_meters(3, 0.9).to_string());
        rig.status("Stopped");
        assert!(rig.pump.io_meters.pending.is_none());

        // The engine still drains what the last callbacks measured.
        rig.event(EVENT_IO_METERS, io_meters(3, 0.8).to_string());
        assert_eq!(rig.sent_after_interval(), [plugin_meters("a", &[(1, 0.1)])]);
        rig.elapse_interval();
        assert!(!rig.flush(), "a held frame must not keep the pump awake");

        // The leftover must not show up in the next session either.
        rig.status("Running");
        assert_eq!(rig.sent_after_interval(), Vec::<Value>::new());

        // A rollback can restore the closed session's generation.
        rig.event(EVENT_IO_METERS, io_meters(3, 0.4).to_string());
        assert_eq!(rig.sent_after_interval(), [io_meters(3, 0.4)]);
    }

    #[test]
    fn only_a_stop_ends_the_stream_of_a_session() {
        let mut rig = MeterRig::new();
        let stopped = |rig: &MeterRig| rig.state.stream_stopped.load(Ordering::Acquire);
        for (status, expected) in [
            ("Running", false),
            ("Disconnected", false),
            ("Error", false),
            ("Stopped", true),
            // A late report of the stream that was stopped starts nothing.
            ("Error", true),
            ("Running", false),
        ] {
            rig.status(status);
            assert_eq!(stopped(&rig), expected, "{status}");
        }
        rig.event(EVENT_DEVICE_STATE, "no report");
        assert!(!stopped(&rig));
    }

    #[test]
    fn the_first_frame_of_a_session_may_precede_its_running_state() {
        let mut rig = MeterRig::new();
        rig.event(EVENT_IO_METERS, io_meters(3, 0.9).to_string());
        rig.status("Stopped");
        rig.event(EVENT_IO_METERS, io_meters(4, 0.2).to_string());
        assert_eq!(rig.sent_after_interval(), Vec::<Value>::new());

        rig.status("Running");
        assert_eq!(rig.sent_after_interval(), [io_meters(4, 0.2)]);
    }

    #[test]
    fn an_interruption_holds_levels_until_audio_resumes() {
        let mut rig = MeterRig::new();
        rig.status("Disconnected");
        rig.event(EVENT_IO_METERS, io_meters(1, 0.6).to_string());
        assert_eq!(rig.sent_after_interval(), Vec::<Value>::new());
        rig.status("Running");
        assert_eq!(rig.sent_after_interval(), [io_meters(1, 0.6)]);

        // A failed switch can leave the old session running unannounced. Its
        // callbacks advance; a late report of a dead one's would not.
        rig.event(EVENT_IO_METERS, io_meters(1, 0.7).to_string());
        rig.status("Error");
        rig.telemetry(500);
        rig.telemetry(500);
        assert_eq!(rig.sent_after_interval(), Vec::<Value>::new());
        rig.telemetry(510);
        assert_eq!(rig.sent_after_interval(), [io_meters(1, 0.7)]);
    }

    #[test]
    fn malformed_meters_are_dropped_and_pending_ones_stay_bounded() {
        let mut rig = MeterRig::new();
        for message in [
            "not json".to_owned(),
            "{}".to_owned(),
            r#"{"node_id":"a","meters":[{"param_id":-1,"value_norm":0.5}]}"#.to_owned(),
            plugin_meters("", &[(1, 0.1)]).to_string(),
            plugin_meters(&"x".repeat(MAX_NODE_ID_BYTES + 1), &[(1, 0.1)]).to_string(),
            plugin_meters("empty", &[]).to_string(),
        ] {
            rig.event(EVENT_PLUGIN_METERS, message);
        }
        rig.event(EVENT_IO_METERS, "not json");
        rig.event(EVENT_IO_METERS, r#"{"inputs":[],"outputs":[]}"#);
        assert_eq!(rig.sent_after_interval(), Vec::<Value>::new());

        for node in 0..=MAX_METER_NODES {
            let update = plugin_meters(&format!("node-{node:03}"), &[(1, 0.1)]);
            rig.event(EVENT_PLUGIN_METERS, update.to_string());
        }
        let too_many: Vec<_> = (0..=MAX_METERS_PER_NODE as u32)
            .map(|id| (id, 0.1))
            .collect();
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("node-000", &too_many).to_string(),
        );
        // At the limit, what is already pending still follows its meter.
        rig.event(
            EVENT_PLUGIN_METERS,
            plugin_meters("node-000", &[(0, 0.7)]).to_string(),
        );
        let pending = &rig.pump.plugin_meters.pending.nodes;
        assert_eq!(pending.len(), MAX_METER_NODES);
        assert_eq!(pending["node-000"].len(), MAX_METERS_PER_NODE);
        assert_eq!(pending["node-000"][&0].value_norm, 0.7);
    }

    fn wait_until(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn device_events_update_the_cache_and_emit_the_bare_value_unlocked() {
        let state = Arc::new(detached_state());
        let host = FakeHost::new(Some(state.clone()));

        dispatch(&host, &state, EVENT_DEVICE_CATALOG, &catalog_message(3));
        dispatch(&host, &state, EVENT_DEVICE_CATALOG, &catalog_message(2));
        dispatch(
            &host,
            &state,
            EVENT_DEVICE_CAPABILITIES,
            &capabilities_message("sha256:abc", 4),
        );

        assert_eq!(state.device_catalog.read().expect("read").revision, 3);
        let emitted = host.take_emitted();
        assert_eq!(emitted.len(), 2, "the stale catalog must not be re-emitted");
        assert_eq!(emitted[0].0, "audio-device-catalog");
        assert_eq!(emitted[0].1["revision"], 3);
        assert_eq!(emitted[1].0, "audio-device-capabilities");
        assert_eq!(emitted[1].1["capability_revision"], 4);
    }

    #[test]
    fn a_probe_error_has_its_own_channel_and_does_not_replace_valid_capabilities() {
        let state = Arc::new(detached_state());
        let host = FakeHost::new(Some(state.clone()));
        dispatch(
            &host,
            &state,
            EVENT_DEVICE_CAPABILITIES,
            &capabilities_message("sha256:abc", 4),
        );
        dispatch(
            &host,
            &state,
            EVENT_DEVICE_CAPABILITIES,
            r#"{"catalog_id":"sha256:bad","capability_revision":4,"error":"device_not_found"}"#,
        );
        let events = host.take_emitted();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].0, "audio-device-probe-error");
        assert_eq!(events[1].1["error"], "device_not_found");
        assert_eq!(
            state
                .device_capabilities
                .read()
                .unwrap()
                .as_ref()
                .unwrap()
                .catalog_id,
            "sha256:abc"
        );
    }
    #[test]
    fn graph_result_resolves_exactly_one_pending_capture() {
        let state = Arc::new(detached_state());
        let host = FakeHost::new(Some(state.clone()));
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        *state.pending_graph_request.lock().expect("lock") =
            Some(PendingGraphRequest::Capture(crate::state::PendingCapture {
                token: 1,
                sender,
            }));

        dispatch(&host, &state, EVENT_GRAPH_STATE, r#"{"nodes":[]}"#);
        // A second result has no waiter and must be dropped quietly.
        dispatch(&host, &state, EVENT_GRAPH_STATE, r#"{"nodes":[1]}"#);

        assert_eq!(receiver.recv().expect("sent"), Ok(r#"{"nodes":[]}"#.into()));
        assert!(receiver.recv().is_err());
        assert!(host.take_emitted().is_empty());
    }

    #[test]
    fn editor_lifecycle_is_tracked_and_still_forwarded() {
        let state = Arc::new(detached_state());
        let host = FakeHost::new(Some(state.clone()));

        dispatch(&host, &state, EVENT_WINDOW, "plugin editor opened:node-1");
        dispatch(&host, &state, EVENT_WINDOW, "plugin editor opened:");
        assert_eq!(
            *state.open_editors.lock().expect("lock"),
            std::collections::HashSet::from(["node-1".to_string()])
        );
        dispatch(&host, &state, EVENT_WINDOW, "plugin editor closed:node-1");
        assert!(state.open_editors.lock().expect("lock").is_empty());

        let emitted = host.take_emitted();
        assert_eq!(emitted.len(), 3);
        assert_eq!(
            emitted[0],
            (
                "engine-event",
                serde_json::json!({
                    "kind": 4, "code": 0, "message": "plugin editor opened:node-1"
                })
            )
        );
    }

    #[test]
    fn voicemeeter_remote_follows_the_probed_profile_and_the_session() {
        let state = detached_state();
        assert!(!voicemeeter_remote_needed(&state));

        *state.device_capabilities.write().expect("write") =
            Some(capabilities(Some(VmProfile::BananaInsert)));
        assert!(voicemeeter_remote_needed(&state));

        // Probing another device must not drop a running Insert session.
        *state.device_capabilities.write().expect("write") = Some(capabilities(None));
        assert!(!voicemeeter_remote_needed(&state));
        *state.session_request.write().expect("write") =
            Some(session_request("VOICEMEETER Potato Insert Virtual ASIO"));
        assert!(voicemeeter_remote_needed(&state));

        // The ordinary VoiceMeeter device is not an Insert.
        *state.session_request.write().expect("write") =
            Some(session_request("Voicemeeter Virtual ASIO"));
        assert!(!voicemeeter_remote_needed(&state));
    }

    #[test]
    fn leaving_voicemeeter_clears_the_cached_observation() {
        let state = Arc::new(detached_state());
        let host = FakeHost::new(Some(state.clone()));
        *state.voicemeeter_observation.write().expect("write") = Some(VoiceMeeterObservation {
            status: VmObservability::Connected,
            voicemeeter_type: Some(3),
            option_sample_rate_hz: 48_000,
            a1_device_name: None,
            a1_sample_rate_hz: None,
            patch_insert: Vec::new(),
            observation_generation: 1,
        });
        let mut monitor = VoiceMeeterMonitor::new();
        monitor.snapshot_stored = true;

        let cycle = monitor.run_cycle(&host, &state, &AtomicBool::new(false));

        assert!(!cycle.active);
        assert!(!cycle.forwarded);
        assert!(state
            .voicemeeter_observation
            .read()
            .expect("read")
            .is_none());
        assert!(host.take_emitted().is_empty());
    }

    #[test]
    fn shutdown_stops_the_thread_and_fails_the_pending_capture() {
        let state = Arc::new(detached_state());
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        *state.pending_graph_request.lock().expect("lock") =
            Some(PendingGraphRequest::Capture(crate::state::PendingCapture {
                token: 1,
                sender,
            }));

        let pump = spawn(FakeHost::new(Some(state)));
        assert!(pump.is_alive());
        pump.shutdown();

        assert!(!pump.is_alive());
        assert!(pump.join_handle.lock().expect("lock").is_none());
        assert_eq!(
            receiver.recv().expect("orphan guard ran"),
            Err(crate::state::ENGINE_STOPPED_GRAPH_MESSAGE.to_string())
        );
        // Repeating it is harmless.
        pump.shutdown();
    }

    #[test]
    fn pump_exits_on_its_own_once_the_state_is_gone() {
        let pump = spawn(FakeHost::new(None));
        wait_until("the pump to exit", || !pump.is_alive());
    }

    #[test]
    fn shutdown_on_the_pump_thread_does_not_join_itself() {
        let (send_handle, receive_handle) = std::sync::mpsc::channel::<EventPumpHandle>();
        let (send_done, receive_done) = std::sync::mpsc::channel();
        let join_handle = thread::spawn(move || {
            let handle = receive_handle.recv().expect("own handle");
            handle.shutdown();
            send_done.send(handle.is_alive()).expect("report");
        });
        send_handle
            .send(EventPumpHandle {
                shutdown: Arc::new(AtomicBool::new(false)),
                running: Arc::new(AtomicBool::new(true)),
                join_handle: Mutex::new(Some(join_handle)),
            })
            .expect("send handle");

        assert_eq!(
            receive_done.recv_timeout(Duration::from_secs(10)),
            Ok(false)
        );
    }

    #[test]
    fn shutdown_gives_up_on_a_blocked_thread() {
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let handle = EventPumpHandle {
            shutdown: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(true)),
            join_handle: Mutex::new(Some(thread::spawn(move || {
                let _ = blocked.recv();
            }))),
        };

        handle.shutdown_within(Duration::from_millis(20));

        assert!(!handle.is_alive());
        drop(release);
    }
}
