use crate::audio_config::{
    AudioDeviceConfig, DeviceCapabilities, DeviceDescriptor, VmObservability,
    VoiceMeeterObservation,
};
use crate::bridge::ffi;
use crate::license_manager;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Must not exceed the native per-command payload limit. Native validation is
/// authoritative; this duplicate prevents oversized allocations crossing FFI.
pub const MAX_ENGINE_COMMAND_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

const NATIVE_COMMAND_REJECTED_MESSAGE: &str =
    "native engine rejected command: queue count or payload-byte limit reached";

pub(crate) const UNAUTHORIZED_SESSION_MESSAGE: &str =
    "audio session commands must be authorized; use apply_authorized_session";

/// Command-kind discriminants shared (by value) with the C++ control thread.
///
/// The full set is listed even where Rust has no caller today: this is the wire
/// protocol, and it must stay readable against `cmd_kind` in AudioEngine.cpp.
#[allow(dead_code)]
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
    pub const PROBE_DEVICE: u32 = 18;
    pub const APPLY_AUDIO_SESSION: u32 = 19;
    pub const RELOAD_PLUGIN: u32 = 20;
    pub const SET_VOICEMEETER_ENGINE_STATE: u32 = 21;
    pub const MIDI_PANIC: u32 = 22;
    pub const APPLY_MIDI_CONTROL_BINDINGS: u32 = 23;
    pub const START_MIDI_LEARN: u32 = 24;
    pub const CANCEL_MIDI_LEARN: u32 = 25;
    pub const RETRY_MIDI_LEARN: u32 = 26;
    pub const SET_NODE_RUNTIME_CONTROL: u32 = 27;
    pub const SET_HEADPHONE_MONITOR: u32 = 28;
}

/// Runtime mirror of the EVENT_DEVICE_CATALOG (kind 16) payload (spec §5.1).
///
/// The serde shape is the pinned wire contract — `{ "revision": number,
/// "descriptors": DeviceDescriptor[] }` — so the event pump can re-emit the
/// cached value to the frontend as `audio-device-catalog` without re-shaping.
/// `revision` is a process-local monotonic token; the pump replaces the cache
/// only for newer (or equal) revisions and drops older ones as stale.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCatalogCache {
    pub revision: u64,
    pub descriptors: Vec<DeviceDescriptor>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiInputCatalogCache {
    pub revision: u64,
    pub inputs: Vec<MidiInputDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MidiInputDescriptor {
    pub identifier: String,
    pub name: String,
    pub protocol: String,
    pub available: bool,
}

/// Complete Phase 2 device + graph transaction. No caller may independently
/// claim channel masks; they are derived from every I/O binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyAudioSessionRequest {
    pub device: AudioDeviceConfig,
    /// Capability revision captured at preflight (spec §3.2). When `Some`, the
    /// Rust gate matches it against the cached capabilities for the resolved
    /// catalog id (V27); `None` skips the Rust check and native open
    /// revalidation stays authoritative.
    pub capability_revision: Option<u64>,
    pub graph: serde_json::Value,
}

/// Terminal status of one native apply transaction (WIN-11). Mirrors the
/// pinned `0/1/2` wire values in `ffi::EngineApplyResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeApplyStatus {
    Applied,
    Failed,
    Superseded,
}

/// Parsed terminal result of one accepted `APPLY_AUDIO_SESSION` transaction
/// (WIN-11). Delivered through the dedicated non-droppable native queue and
/// correlated by `request_id` — the exact `EngineCommand.id` Rust supplied.
#[derive(Debug, Clone)]
pub struct NativeApplyResult {
    pub request_id: u64,
    /// Zero is legitimate: validation failures complete before the native
    /// side allocates a transaction generation.
    pub session_generation: u64,
    pub status: NativeApplyStatus,
    pub active_session_available: bool,
    pub rollback_attempted: bool,
    pub rollback_succeeded: bool,
    pub error_code: String,
    pub error_message: String,
}

impl NativeApplyResult {
    /// Convert the FFI wire struct. Unknown status discriminants are rejected
    /// and logged — never reinterpreted as success (WIN-11 §B1).
    pub fn from_ffi(raw: ffi::EngineApplyResult) -> Option<Self> {
        let status = match raw.status {
            0 => NativeApplyStatus::Applied,
            1 => NativeApplyStatus::Failed,
            2 => NativeApplyStatus::Superseded,
            other => {
                eprintln!(
                    "state: dropping apply result for request {} with unknown status discriminant {other}",
                    raw.request_id
                );
                return None;
            }
        };
        Some(Self {
            request_id: raw.request_id,
            session_generation: raw.session_generation,
            status,
            active_session_available: raw.active_session_available,
            rollback_attempted: raw.rollback_attempted,
            rollback_succeeded: raw.rollback_succeeded,
            error_code: raw.error_code,
            error_message: raw.error_message,
        })
    }
}

/// Structured IPC error for a failed/superseded native apply result: JSON
/// `{ "code", "message" }` carrying the native machine code and human detail
/// verbatim, matching the frontend's `parseIpcError` contract.
fn native_apply_error(result: &NativeApplyResult) -> String {
    serde_json::json!({
        "code": result.error_code,
        "message": result.error_message,
    })
    .to_string()
}

/// Map a terminal native result onto the IPC waiter outcome (WIN-11 §B2):
/// `Ok(())` only for `Applied`; failed and superseded results become
/// structured errors carrying the native code/message.
fn apply_result_outcome(result: NativeApplyResult) -> Result<(), String> {
    match result.status {
        NativeApplyStatus::Applied => Ok(()),
        NativeApplyStatus::Failed | NativeApplyStatus::Superseded => {
            Err(native_apply_error(&result))
        }
    }
}

/// One apply coordinator entry. A timed-out waiter becomes a lightweight
/// tombstone rather than disappearing: the eventual native terminal result
/// consumes it without being allowed to commit stale session state.
pub enum PendingApply {
    Waiting {
        request: Arc<ApplyAudioSessionRequest>,
        sender: std::sync::mpsc::SyncSender<Result<NativeApplyResult, String>>,
    },
    TimedOut {
        cancellation_requested: bool,
        timed_out_at: Instant,
    },
}

/// Reported to every still-registered waiter when the event pump exits before
/// the native transaction delivered a result (WIN-11 §B4 orphan guard).
pub const ENGINE_STOPPED_APPLY_MESSAGE: &str = "audio engine stopped before apply completed";

/// Fallback reported only when the Rust apply coordinator itself cannot
/// arbitrate the timeout. A native publication/terminal win is not an error:
/// that path keeps draining the authoritative result instead.
pub const ENGINE_APPLY_TIMEOUT_MESSAGE: &str = "audio engine apply timed out";

/// Reported when the timeout watchdog successfully requested cooperative
/// native cancellation. This is intentionally distinct from an ordinary
/// native apply failure.
pub const ENGINE_APPLY_CANCELLED_TIMEOUT_MESSAGE: &str =
    "audio engine apply timed out; cancellation was requested";

/// Generous deadline for one apply transaction. A WASAPI-exclusive cadence
/// re-probe plus device open can take several seconds, so this only fires for
/// genuinely stuck driver transactions. Timeout arbitration requests native
/// cancellation before replacing the live waiter with a no-commit tombstone.
const APPLY_RESULT_TIMEOUT: Duration = Duration::from_secs(30);

/// Native admission is bounded to 128 queued commands. Keep no more than the
/// same number of timeout tombstones; capacity eviction remains safe because
/// an unregistered late result is discarded by the same coordinator rule.
const MAX_APPLY_TIMEOUT_TOMBSTONES: usize = 128;

/// Tauri state managing the C++ AudioEngine instance and background threads.
pub struct EngineState {
    pub engine: Mutex<cxx::UniquePtr<ffi::AudioEngine>>,
    pub plugin_probe: crate::plugin_probe::PluginProbeState,
    pub presets_dir: PathBuf,
    /// Single in-flight GET_GRAPH slot: a pending preset save OR a pending
    /// plugin-state capture, never both. Never overwritten — a new request
    /// while one is pending gets a busy error.
    pub pending_graph_request: Mutex<Option<PendingGraphRequest>>,
    pub event_pump: Mutex<Option<crate::event_pump::EventPumpHandle>>,
    /// Confirmed open editor node IDs, guarding against open/close races.
    pub open_editors: Mutex<std::collections::HashSet<String>>,
    /// Shared authoritative gate for recovery and deterministic shutdown.
    pub lifecycle: Arc<ApplicationLifecycle>,
    /// Runtime device catalog (spec §5.1), refreshed by the event pump from
    /// EVENT_DEVICE_CATALOG (kind 16) before the payload is re-emitted. The
    /// apply/probe gates validate against this cache (V27/V28).
    pub device_catalog: RwLock<DeviceCatalogCache>,
    /// Latest exact-identifier MIDI 1.0 input catalog (native event kind 19).
    pub midi_input_catalog: RwLock<MidiInputCatalogCache>,
    /// Latest native-owned MIDI-learn generation observed by the event pump.
    /// Zero means no token has been observed. Candidate events must match it.
    pub active_midi_learn_token: AtomicU64,
    /// Monotonic learn-token high-water marks prevent delayed lifecycle events
    /// from resurrecting a superseded or already-terminal native session.
    pub latest_midi_learn_token: AtomicU64,
    pub completed_midi_learn_token: AtomicU64,
    /// Serializes MIDI binding intent reservation with the final
    /// generation-check-plus-enqueue section. An older async audio/preset
    /// apply can therefore never publish after a newer immediate edit.
    pub midi_binding_publish_gate: Mutex<()>,
    pub latest_midi_binding_generation: AtomicU64,
    /// Last probed device capabilities from EVENT_DEVICE_CAPABILITIES
    /// (kind 17), correlated by `DeviceCapabilities::catalog_id`. Advisory:
    /// native open revalidates everything (spec §3.2).
    pub device_capabilities: RwLock<Option<DeviceCapabilities>>,
    /// Changed-only Remote observation. Runtime only; never persisted.
    pub voicemeeter_observation: RwLock<Option<VoiceMeeterObservation>>,
    /// The request for the currently committed native session (WIN-11 §B3).
    /// Committed/retained/cleared by the event-pump apply-result coordinator —
    /// never at enqueue time — so it always describes a session the native
    /// side actually committed. Consumed by preset loading as the base
    /// session request.
    pub session_request: RwLock<Option<Arc<ApplyAudioSessionRequest>>>,
    /// The stream of that request was stopped, as far as the engine has
    /// reported. The request outlives it, because preset loading starts from it.
    pub stream_stopped: AtomicBool,
    /// Monotonic source of nonzero correlation IDs for apply commands
    /// (WIN-11). Zero is reserved for legacy/non-correlated commands.
    pub next_command_id: AtomicU64,
    /// Latest authorized apply intent, reserved before asynchronous VST3
    /// preflight. An older probe may not enqueue after a newer request starts.
    pub latest_apply_intent: AtomicU64,
    /// Makes reserving an intent and the final epoch-check-plus-enqueue linear.
    /// It is held only for those short synchronous sections, never while a
    /// plug-in child or native apply is running.
    pub apply_intent_gate: Mutex<()>,
    /// Monotonic source of nonzero tokens for GET_GRAPH capture waiters.
    /// Zero is reserved (the slot is empty when a capture starts).
    pub next_capture_token: AtomicU64,
    /// In-flight apply waiters keyed by request ID (WIN-11). Registered
    /// before enqueue; the event pump removes and resolves the entry when the
    /// native `ApplyResult` arrives, and fails every remaining entry on
    /// shutdown.
    pub pending_applies: Mutex<HashMap<u64, PendingApply>>,
}

impl Drop for EngineState {
    fn drop(&mut self) {
        // The updater may already have taken both resources. The fallback must
        // remain idempotent and stop the pump before touching the engine.
        self.lifecycle.begin_shutdown();
        if let Ok(mut guard) = self.event_pump.lock() {
            if let Some(handle) = guard.take() {
                handle.shutdown();
            }
        }
        if let Ok(mut guard) = self.engine.lock() {
            if let Some(engine) = guard.as_mut() {
                ffi::engine_stop(engine);
            }
        }
    }
}

// SAFETY: AudioEngine is internally synchronized and all Rust access is serialized via Mutex.
unsafe impl Send for EngineState {}
unsafe impl Sync for EngineState {}

pub struct ApplicationLifecycle {
    shutting_down: AtomicBool,
    recovery_mode: AtomicBool,
}

impl ApplicationLifecycle {
    pub fn new(recovery_mode: bool) -> Self {
        Self {
            shutting_down: AtomicBool::new(false),
            recovery_mode: AtomicBool::new(recovery_mode),
        }
    }

    /// Returns true only for the caller that initiated shutdown.
    pub fn begin_shutdown(&self) -> bool {
        self.shutting_down
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub fn is_recovery_mode(&self) -> bool {
        self.recovery_mode.load(Ordering::Acquire)
    }

    pub fn set_recovery_mode(&self, enabled: bool) {
        self.recovery_mode.store(enabled, Ordering::Release);
    }

    pub fn ensure_engine_work_allowed(&self) -> Result<(), String> {
        if self.is_shutting_down() {
            return Err("PatchTray is shutting down; engine work is no longer accepted".into());
        }
        if self.is_recovery_mode() {
            return Err(
                "PatchTray is in post-update recovery mode; engine work is temporarily disabled"
                    .into(),
            );
        }
        Ok(())
    }
}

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
    /// Authorized UI plug-in ids whose most recent apply never published.
    /// Merge must retain their UI state rather than overlaying an older live
    /// instance captured under the same id and compatible identity.
    pub unavailable_node_ids: Vec<String>,
}

/// The single in-flight GET_GRAPH consumer. The engine captures the graph
/// asynchronously and its result (event kind 11) carries no correlation ID,
/// so arbitration happens by slot occupancy: exactly one request may be
/// pending, and the event pump takes exactly one for each kind-11 result and
/// dispatches by variant.
pub enum PendingGraphRequest {
    /// A preset save awaiting the engine graph to merge with the UI graph.
    Save(PendingSave),
    /// A live plugin-state capture awaiting the raw engine graph.
    Capture(PendingCapture),
}

/// A registered `capture_plugin_states` waiter. The one-shot channel carries
/// the raw engine graph JSON on `Ok` (parsing/filtering happens in the
/// waiting command); `Err` is reserved for the pump-shutdown orphan guard.
/// Capacity 1 keeps the pump's send non-blocking even if the IPC future was
/// already dropped.
pub struct PendingCapture {
    /// Unique token used to clear only the matching waiter on timeout. A
    /// newer request occupying the slot must never be removed by a stale
    /// waiter.
    pub token: u64,
    pub sender: std::sync::mpsc::SyncSender<Result<String, String>>,
}

/// Reported to a still-registered capture waiter when the event pump exits
/// before the engine delivered the graph (orphan guard).
pub const ENGINE_STOPPED_GRAPH_MESSAGE: &str =
    "audio engine stopped before graph capture completed";

/// Reported when a save/capture would overwrite the in-flight GET_GRAPH
/// request. Replacing the existing request used to be allowed for saves; it
/// is deliberately rejected now so no request can be lost.
pub const GRAPH_REQUEST_BUSY_MESSAGE: &str =
    "a preset save or plugin-state capture is already pending; retry after it completes";

/// Upper bound on `capture_plugin_states` node IDs (IPC contract).
pub const MAX_CAPTURE_NODE_IDS: usize = 256;

pub struct AppLicenseState {
    pub state: RwLock<Option<license_manager::LocalLicenseState>>,
    pub license_path: PathBuf,
}

pub struct MinimizeToTrayState {
    pub enabled: RwLock<bool>,
}

/// Authoritative lifecycle state for the main WebView. WebView2 does not
/// reliably update the Page Visibility API when a Tauri window is minimized
/// or hidden, so both the native event pump and React use this explicit flag.
pub struct MainWindowActivityState {
    backgrounded: AtomicBool,
}

impl MainWindowActivityState {
    pub fn new(backgrounded: bool) -> Self {
        Self {
            backgrounded: AtomicBool::new(backgrounded),
        }
    }

    pub fn is_backgrounded(&self) -> bool {
        self.backgrounded.load(Ordering::Acquire)
    }

    /// Stores the new state and returns true only when it changed.
    pub fn set_backgrounded(&self, backgrounded: bool) -> bool {
        self.backgrounded.swap(backgrounded, Ordering::AcqRel) != backgrounded
    }
}

/// Persisted app settings (`settings.json` under app data dir).
pub struct AppSettingsState {
    pub path: PathBuf,
    pub settings: RwLock<crate::settings::AppSettings>,
    /// Latest frontend preset-load intent. Serializes the final
    /// `active_preset` write so a slower superseded load cannot win after a
    /// newer dropdown choice has completed.
    pub preset_load_intent: Mutex<u64>,
}

pub fn has_pro_license(license: &AppLicenseState) -> bool {
    license
        .state
        .read()
        .map(|guard| {
            guard
                .as_ref()
                .map(license_manager::is_entitled)
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

pub(crate) fn validate_engine_command_payload_size(payload_bytes: usize) -> Result<(), String> {
    if payload_bytes > MAX_ENGINE_COMMAND_PAYLOAD_BYTES {
        return Err(format!(
            "engine command payload is {payload_bytes} bytes; maximum is {MAX_ENGINE_COMMAND_PAYLOAD_BYTES} bytes"
        ));
    }
    Ok(())
}

fn native_command_result(accepted: bool) -> Result<(), String> {
    accepted
        .then_some(())
        .ok_or_else(|| NATIVE_COMMAND_REJECTED_MESSAGE.to_owned())
}

pub fn enqueue_engine_command(
    state: &EngineState,
    kind: u32,
    payload: String,
) -> Result<(), String> {
    // A complete session carries the device, masks, graph, capability revision,
    // and entitlement decision together. It may not use the generic path.
    if kind == cmd_kind::APPLY_AUDIO_SESSION {
        return Err(UNAUTHORIZED_SESSION_MESSAGE.to_owned());
    }
    enqueue(state, kind, payload, 0)
}

/// Wire payload for `SET_VOICEMEETER_ENGINE_STATE` (V17). The native side keys
/// off `observability` alone; the rate is carried for engine-log diagnostics.
///
/// `Disconnected` is the only value that gates the session: it means the Remote
/// module is usable but reports `Option.sr == 0`, a failed login, or a failed
/// parameter read. `Unavailable` means Remote itself could not be used, which is
/// not evidence about the engine and must leave the generic callback watchdog as
/// the only authority.
pub fn voicemeeter_engine_state_payload(
    observability: VmObservability,
    option_sample_rate_hz: u32,
) -> String {
    serde_json::json!({
        "observability": observability,
        "option_sample_rate_hz": option_sample_rate_hz,
    })
    .to_string()
}

/// Pushes the latest VoiceMeeter Remote observability to the native session gate
/// (V17). The Insert ASIO driver keeps calling back while the VoiceMeeter engine
/// is stopped, so this observation is the only signal that can mute the session.
/// Callers must send transitions only, never every poll.
pub fn push_voicemeeter_engine_state(
    state: &EngineState,
    observability: VmObservability,
    option_sample_rate_hz: u32,
) -> Result<(), String> {
    enqueue(
        state,
        cmd_kind::SET_VOICEMEETER_ENGINE_STATE,
        voicemeeter_engine_state_payload(observability, option_sample_rate_hz),
        0,
    )
}

/// Allocate the next nonzero apply correlation ID (WIN-11 §B1). Zero is
/// reserved for legacy/non-correlated commands; if the counter wraps to zero
/// it is advanced again.
fn allocate_command_id(state: &EngineState) -> u64 {
    loop {
        let id = state.next_command_id.fetch_add(1, Ordering::AcqRel);
        if id != 0 {
            return id;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApplyTimeoutDisposition {
    CancellationRequested,
    AwaitTerminal,
    CompletionWon,
    CoordinatorFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeApplyCancellationOutcome {
    CancellationRequested,
    TerminalWon,
    NotFound,
}

impl NativeApplyCancellationOutcome {
    fn from_ffi(raw: u8, request_id: u64) -> Self {
        match raw {
            0 => Self::CancellationRequested,
            1 => Self::TerminalWon,
            2 => Self::NotFound,
            other => {
                eprintln!(
                    "state: native cancellation for apply {request_id} returned unknown outcome {other}; preserving the live waiter"
                );
                Self::NotFound
            }
        }
    }
}

fn request_native_apply_cancellation(
    state: &EngineState,
    request_id: u64,
) -> NativeApplyCancellationOutcome {
    let mut engine = match state.engine.lock() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!(
                "state: could not lock native engine to cancel timed-out apply {request_id}: {error}"
            );
            return NativeApplyCancellationOutcome::NotFound;
        }
    };
    let Some(engine) = engine.as_mut() else {
        return NativeApplyCancellationOutcome::NotFound;
    };
    NativeApplyCancellationOutcome::from_ffi(
        ffi::engine_cancel_apply(engine, request_id),
        request_id,
    )
}

/// Linearize timeout against terminal-result coordination. The pending-map
/// mutex remains held while `request_cancellation` runs, so a result cannot
/// claim and commit the candidate between the cancellation signal and the
/// tombstone replacement.
fn arbitrate_apply_timeout(
    state: &EngineState,
    request_id: u64,
    request_cancellation: impl FnOnce() -> NativeApplyCancellationOutcome,
) -> ApplyTimeoutDisposition {
    let mut pending = match state.pending_applies.lock() {
        Ok(pending) => pending,
        Err(error) => {
            eprintln!(
                "state: could not lock apply coordinator after request {request_id} timed out: {error}"
            );
            return ApplyTimeoutDisposition::CoordinatorFailed;
        }
    };

    match pending.get(&request_id) {
        None => return ApplyTimeoutDisposition::CompletionWon,
        Some(PendingApply::TimedOut {
            cancellation_requested,
            ..
        }) => {
            return if *cancellation_requested {
                ApplyTimeoutDisposition::CancellationRequested
            } else {
                ApplyTimeoutDisposition::CoordinatorFailed
            };
        }
        Some(PendingApply::Waiting { .. }) => {}
    }

    // Signal native first. Only a claimed, pre-publication cancellation is
    // allowed to replace the live waiter. If publication/completion won (or
    // the transaction is temporarily absent from the registry), the
    // authoritative terminal result still owns session commit and must retain
    // this waiter until the pump resolves it.
    let cancellation_outcome = request_cancellation();
    match cancellation_outcome {
        NativeApplyCancellationOutcome::TerminalWon => {
            return ApplyTimeoutDisposition::AwaitTerminal;
        }
        NativeApplyCancellationOutcome::NotFound => {
            // A nonzero accepted request is guaranteed either a native
            // pre-registration cancellation claim or a terminal-history hit.
            // Treat NotFound as a bounded protocol/engine failure. Leave the
            // waiter registered so an unexpected late result can still apply
            // authoritative session state rather than being discarded.
            return ApplyTimeoutDisposition::CoordinatorFailed;
        }
        NativeApplyCancellationOutcome::CancellationRequested => {}
    }

    let tombstone_count = pending
        .values()
        .filter(|entry| matches!(entry, PendingApply::TimedOut { .. }))
        .count();
    if tombstone_count >= MAX_APPLY_TIMEOUT_TOMBSTONES {
        let oldest = pending
            .iter()
            .filter_map(|(id, entry)| match entry {
                PendingApply::TimedOut { timed_out_at, .. } => Some((*id, *timed_out_at)),
                PendingApply::Waiting { .. } => None,
            })
            .min_by_key(|(_, timed_out_at)| *timed_out_at)
            .map(|(id, _)| id);
        if let Some(oldest) = oldest {
            pending.remove(&oldest);
        }
    }

    pending.insert(
        request_id,
        PendingApply::TimedOut {
            cancellation_requested: true,
            timed_out_at: Instant::now(),
        },
    );

    ApplyTimeoutDisposition::CancellationRequested
}

fn apply_timeout_error(disposition: ApplyTimeoutDisposition) -> String {
    let (code, message) = match disposition {
        ApplyTimeoutDisposition::CancellationRequested => {
            ("apply_cancelled", ENGINE_APPLY_CANCELLED_TIMEOUT_MESSAGE)
        }
        ApplyTimeoutDisposition::AwaitTerminal
        | ApplyTimeoutDisposition::CompletionWon
        | ApplyTimeoutDisposition::CoordinatorFailed => {
            ("apply_timeout", ENGINE_APPLY_TIMEOUT_MESSAGE)
        }
    };
    serde_json::json!({ "code": code, "message": message }).to_string()
}

/// Single authorization chokepoint for every runnable audio session source.
/// The graph is parsed/validated once in Rust, the entitlement-derived plug-in
/// limit travels across FFI, and native repeats the safety checks before any
/// plug-in construction or device publication.
///
/// WIN-11: result-bearing. Registers a waiter keyed by a fresh nonzero
/// request ID, enqueues the command, and returns only after the event pump
/// delivers the terminal native `ApplyResult` for that ID. Success returns
/// the optional MIDI publication generation reserved at native enqueue.
/// `session_request` is
/// deliberately NOT written here: the pump's result coordinator
/// commits/retains/clears it before waking this waiter (§B3), which stays
/// correct even if the frontend drops its IPC future after native accepted
/// the command.
pub async fn apply_authorized_session(
    state: &EngineState,
    license: &AppLicenseState,
    mut request: ApplyAudioSessionRequest,
    capabilities: Option<&DeviceCapabilities>,
    preserve_plugin_instances: bool,
    reserve_midi_publication: bool,
    cancelled: Option<&AtomicBool>,
) -> Result<Option<u64>, String> {
    // Preset-only host-control state is never authorized or serialized as an
    // audio graph. The separately validated table is published only after
    // this transaction reports Applied.
    crate::midi_control::strip_for_audio_session(&mut request.graph);
    let max_plugin_nodes = crate::graph_policy::authorize_session_graph(
        &request.graph,
        has_pro_license(license),
        capabilities,
    )?;
    let previous_graph = state
        .session_request
        .read()
        .map_err(|e| e.to_string())?
        .as_ref()
        .map(|request| request.graph.clone());
    let probes = crate::plugin_probe::required_graph_probes(
        &request,
        previous_graph.as_ref(),
        preserve_plugin_instances,
        capabilities,
    )?;

    // Reserve the native request/correlation ID before awaiting the child.
    // A newer authorized request replaces this intent immediately; the older
    // child may finish, but it is forbidden from enqueueing stale work.
    let request_id = allocate_command_id(state);
    {
        let _intent = state
            .apply_intent_gate
            .lock()
            .map_err(|error| error.to_string())?;
        // Stop can arrive before this worker ever starts. Check under the
        // same lock as intent replacement and native cancellation so the
        // stopped session can never reserve a newer ticket afterwards.
        if cancelled.is_some_and(|c| c.load(Ordering::Acquire)) {
            return Err("Audio start cancelled.".into());
        }
        state
            .latest_apply_intent
            .store(request_id, Ordering::Release);
    }
    // Probe one package at a time so a superseded multi-plug-in preset stops
    // between children instead of holding the serialized probe gate for the
    // remainder of a stale N × timeout batch.
    for probe in probes {
        let probe_result = state.plugin_probe.preflight(vec![probe]).await;
        if state.latest_apply_intent.load(Ordering::Acquire) != request_id {
            return Err(serde_json::json!({
                "code": "apply_superseded",
                "message": "a newer apply request superseded this plug-in preflight"
            })
            .to_string());
        }
        probe_result?;
    }
    if state.latest_apply_intent.load(Ordering::Acquire) != request_id {
        return Err(serde_json::json!({
            "code": "apply_superseded",
            "message": "a newer apply request superseded this plug-in preflight"
        })
        .to_string());
    }

    let mut payload_value = serde_json::to_value(&request).map_err(|e| e.to_string())?;
    payload_value["preserve_plugin_instances"] = serde_json::Value::Bool(preserve_plugin_instances);
    let payload = serde_json::to_string(&payload_value).map_err(|e| e.to_string())?;

    // Register BEFORE enqueue so a very fast native completion cannot outrun
    // the waiter (§B1). The capacity-1 channel makes the pump's send
    // non-blocking even if the IPC future was already dropped.
    let (sender, receiver) = std::sync::mpsc::sync_channel::<Result<NativeApplyResult, String>>(1);
    let midi_generation = {
        // Pair the final epoch check with registration/enqueue. A newer apply
        // either reserves its intent before this section (and supersedes us),
        // or waits until this request has already been enqueued in order.
        let _intent = state
            .apply_intent_gate
            .lock()
            .map_err(|error| error.to_string())?;
        if state.latest_apply_intent.load(Ordering::Acquire) != request_id {
            return Err(serde_json::json!({
                "code": "apply_superseded",
                "message": "a newer apply request superseded this plug-in preflight"
            })
            .to_string());
        }
        state
            .pending_applies
            .lock()
            .map_err(|e| e.to_string())?
            .insert(
                request_id,
                PendingApply::Waiting {
                    request: Arc::new(request),
                    sender,
                },
            );

        let enqueue_result = if reserve_midi_publication {
            crate::midi_control::reserve_publication_after(state, || {
                enqueue_with_id(
                    state,
                    cmd_kind::APPLY_AUDIO_SESSION,
                    request_id,
                    payload,
                    max_plugin_nodes,
                )
            })
            .map(Some)
        } else {
            enqueue_with_id(
                state,
                cmd_kind::APPLY_AUDIO_SESSION,
                request_id,
                payload,
                max_plugin_nodes,
            )
            .map(|()| None)
        };
        match enqueue_result {
            Ok(generation) => generation,
            Err(error) => {
                // Never accepted: remove the waiter so a stray result carrying
                // this ID cannot resolve it later, and report the failure now.
                if let Ok(mut pending) = state.pending_applies.lock() {
                    pending.remove(&request_id);
                }
                return Err(error);
            }
        }
    };

    // The generation is reserved only after every Rust preflight has passed
    // and the native apply command was accepted. This prevents a rejected
    // newer request from suppressing an older successful table.
    wait_for_apply_result(state, request_id, receiver, midi_generation).await
}

async fn wait_for_apply_result(
    state: &EngineState,
    request_id: u64,
    receiver: std::sync::mpsc::Receiver<Result<NativeApplyResult, String>>,
    midi_generation: Option<u64>,
) -> Result<Option<u64>, String> {
    // No engine, pending-map, settings, or session_request lock is held across
    // this wait. A generous watchdog bounds genuinely stuck transactions.
    let (received, receiver) = crate::runtime::spawn_blocking(move || {
        let received = receiver.recv_timeout(APPLY_RESULT_TIMEOUT);
        (received, receiver)
    })
    .await
    .map_err(|e| format!("{ENGINE_STOPPED_APPLY_MESSAGE}: {e}"))?;

    let outcome = match received {
        Ok(Ok(result)) => apply_result_outcome(result),
        // Pump-shutdown orphan guard delivered the failure.
        Ok(Err(message)) => Err(message),
        // Watchdog: cancellation and tombstone replacement are one
        // coordinator-critical section. If completion already won that race,
        // its result was sent before the pending entry became unobservable.
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            let disposition = arbitrate_apply_timeout(state, request_id, || {
                request_native_apply_cancellation(state, request_id)
            });
            if matches!(
                disposition,
                ApplyTimeoutDisposition::AwaitTerminal | ApplyTimeoutDisposition::CompletionWon
            ) {
                // Publication/terminal completion won the native boundary, or
                // the event-pump coordinator already removed the entry. Keep
                // draining the original live waiter: replacing it with a
                // tombstone here could discard an Applied result after the
                // graph is already public. Engine-pump shutdown is the bound
                // for this terminal-owned phase and wakes every live waiter.
                match receiver.recv() {
                    Ok(Ok(result)) => apply_result_outcome(result),
                    Ok(Err(message)) => Err(message),
                    Err(_) => Err(ENGINE_STOPPED_APPLY_MESSAGE.to_owned()),
                }
            } else {
                Err(apply_timeout_error(disposition))
            }
        }
        // Sender dropped without a result: still an orphan, never success.
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            Err(ENGINE_STOPPED_APPLY_MESSAGE.to_owned())
        }
    };
    outcome.map(|()| midi_generation)
}

/// Event-pump apply-result coordinator (WIN-11 §B4). Converts one drained
/// native result and claims the matching coordinator entry. Live entries apply
/// the `session_request` commit/retain/clear rule (§B3) BEFORE waking the
/// waiter; timeout tombstones are consumed without state mutation. Unknown
/// request IDs and status discriminants are discarded without waking anyone.
pub fn resolve_pending_apply(state: &EngineState, raw: ffi::EngineApplyResult) {
    let Some(result) = NativeApplyResult::from_ffi(raw) else {
        return;
    };
    let mut pending_applies = match state.pending_applies.lock() {
        Ok(pending) => pending,
        Err(error) => {
            eprintln!(
                "state: dropping apply result for request {} after coordinator lock failure: {error}",
                result.request_id
            );
            return;
        }
    };
    let Some(pending) = pending_applies.remove(&result.request_id) else {
        eprintln!(
            "state: discarding apply result for unregistered request id {}",
            result.request_id
        );
        return;
    };
    let PendingApply::Waiting { request, sender } = pending else {
        eprintln!(
            "state: consumed terminal result for timed-out apply request {} without committing it: status={:?} code={}",
            result.request_id, result.status, result.error_code
        );
        return;
    };

    // Commit state before waking the waiter: a successful IPC return implies
    // Rust's committed session state is already current.
    if let Ok(mut slot) = state.session_request.write() {
        match result.status {
            // Applied: the candidate is now the committed session.
            NativeApplyStatus::Applied => *slot = Some(request),
            // Failed: retain the previous request while native still owns a
            // live session (rollback case); clear it when no session remains
            // (first-ever failure or failed rollback).
            NativeApplyStatus::Failed => {
                if !result.active_session_available {
                    *slot = None;
                }
            }
            // Superseded: a newer request owns eventual state — never mutate.
            NativeApplyStatus::Superseded => {}
        }
    }

    if result.status != NativeApplyStatus::Applied {
        // Diagnostics: the IPC error carries code/message; the log adds the
        // transaction generation and rollback outcome for postmortems.
        eprintln!(
            "state: apply request {} (generation {}) completed {:?}: active_session_available={} rollback_attempted={} rollback_succeeded={} code={}",
            result.request_id,
            result.session_generation,
            result.status,
            result.active_session_available,
            result.rollback_attempted,
            result.rollback_succeeded,
            result.error_code,
        );
    }

    // Every native terminal result travels as Ok; the waiter maps failed/
    // superseded onto structured IPC errors. A send error only means the IPC
    // future was dropped (window closed) — the commit above stays
    // authoritative.
    let _ = sender.send(Ok(result));
}

/// Pump-shutdown orphan guard (WIN-11 §B4): fail every still-registered
/// waiter without committing any candidate request. Native shutdown normally
/// produces `apply_cancelled` results before this runs; this drain is the
/// final guarantee that no IPC waiter blocks forever.
pub fn fail_all_pending_applies(state: &EngineState) {
    let Ok(mut pending_applies) = state.pending_applies.lock() else {
        return;
    };
    for (request_id, pending) in pending_applies.drain() {
        if let PendingApply::Waiting { sender, .. } = pending {
            eprintln!(
                "state: failing orphaned apply waiter for request id {request_id}: engine pump exited"
            );
            // Send while coordinator ownership is still held so a timeout
            // that observes a missing entry can always observe this result.
            let _ = sender.send(Err(ENGINE_STOPPED_APPLY_MESSAGE.to_owned()));
        }
    }
}

/// Allocate the next nonzero capture token for a pending graph-capture
/// waiter. Zero is reserved; if the counter wraps to zero it is advanced
/// again.
pub(crate) fn allocate_capture_token(state: &EngineState) -> u64 {
    loop {
        let token = state.next_capture_token.fetch_add(1, Ordering::AcqRel);
        if token != 0 {
            return token;
        }
    }
}

/// Pump-shutdown orphan guard for the single GET_GRAPH slot: a pending preset
/// save can never be written without the pump, and a pending capture waiter
/// must not block forever. The slot is drained wholesale — once the pump is
/// gone no newer request can ever be served, so there is nothing to preserve.
pub fn fail_pending_graph_request(state: &EngineState) {
    let request = state
        .pending_graph_request
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    match request {
        Some(PendingGraphRequest::Save(save)) => {
            eprintln!(
                "state: dropping pending preset save for '{}': engine pump exited",
                save.name
            );
        }
        Some(PendingGraphRequest::Capture(capture)) => {
            eprintln!(
                "state: failing orphaned graph-capture waiter for token {}: engine pump exited",
                capture.token
            );
            let _ = capture
                .sender
                .send(Err(ENGINE_STOPPED_GRAPH_MESSAGE.to_owned()));
        }
        None => {}
    }
}

fn enqueue(
    state: &EngineState,
    kind: u32,
    payload: String,
    max_plugin_nodes: u32,
) -> Result<(), String> {
    enqueue_with_id(state, kind, 0, payload, max_plugin_nodes)
}

/// Like `enqueue` with an explicit command ID. Only the apply transaction
/// path supplies a nonzero ID (WIN-11); every other command is
/// non-correlated and uses zero.
fn enqueue_with_id(
    state: &EngineState,
    kind: u32,
    id: u64,
    payload: String,
    max_plugin_nodes: u32,
) -> Result<(), String> {
    validate_engine_command_payload_size(payload.len())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let cmd = ffi::EngineCommand {
        kind,
        id,
        payload,
        max_plugin_nodes,
    };
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    // Recheck under the engine mutex so a command that raced shutdown cannot
    // use the pointer after the teardown caller has established exclusivity.
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    native_command_result(ffi::engine_send_command(engine, cmd))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_window_activity_reports_only_real_transitions() {
        let activity = MainWindowActivityState::new(false);
        assert!(!activity.is_backgrounded());
        assert!(!activity.set_backgrounded(false));
        assert!(activity.set_backgrounded(true));
        assert!(activity.is_backgrounded());
        assert!(!activity.set_backgrounded(true));
        assert!(activity.set_backgrounded(false));
        assert!(!activity.is_backgrounded());
    }

    #[test]
    fn lifecycle_recovery_gate_is_authoritative_and_retryable() {
        let lifecycle = ApplicationLifecycle::new(true);
        assert!(lifecycle.ensure_engine_work_allowed().is_err());
        lifecycle.set_recovery_mode(false);
        assert!(lifecycle.ensure_engine_work_allowed().is_ok());
    }

    #[test]
    fn shutdown_can_only_be_started_once_and_cannot_be_reopened() {
        let lifecycle = ApplicationLifecycle::new(false);
        assert!(lifecycle.begin_shutdown());
        assert!(!lifecycle.begin_shutdown());
        lifecycle.set_recovery_mode(false);
        assert!(lifecycle.ensure_engine_work_allowed().is_err());
    }

    #[test]
    fn voicemeeter_engine_state_payload_matches_the_native_gate_contract() {
        // The native side compares `observability` against the exact wire string
        // "disconnected"; serde snake_case is what produces it.
        let stopped = voicemeeter_engine_state_payload(VmObservability::Disconnected, 0);
        assert_eq!(
            stopped,
            r#"{"observability":"disconnected","option_sample_rate_hz":0}"#
        );

        // Neither of the other two states may read as "disconnected", or a
        // running session would be muted with no way to recover.
        let live = voicemeeter_engine_state_payload(VmObservability::Connected, 48_000);
        assert_eq!(
            live,
            r#"{"observability":"connected","option_sample_rate_hz":48000}"#
        );
        let unavailable = voicemeeter_engine_state_payload(VmObservability::Unavailable, 0);
        assert_eq!(
            unavailable,
            r#"{"observability":"unavailable","option_sample_rate_hz":0}"#
        );
    }

    #[test]
    fn command_payload_limit_uses_utf8_bytes_and_accepts_the_boundary() {
        assert_eq!(MAX_ENGINE_COMMAND_PAYLOAD_BYTES, 16 * 1024 * 1024);
        assert!(validate_engine_command_payload_size(MAX_ENGINE_COMMAND_PAYLOAD_BYTES).is_ok());

        let oversized = MAX_ENGINE_COMMAND_PAYLOAD_BYTES + 1;
        let error = validate_engine_command_payload_size(oversized).unwrap_err();
        assert!(error.contains(&oversized.to_string()));
        assert!(error.contains(&MAX_ENGINE_COMMAND_PAYLOAD_BYTES.to_string()));
    }

    /// An engine-less state: enough to exercise the authorization gates, which
    /// all reject before the engine pointer is ever touched.
    fn detached_state() -> EngineState {
        EngineState {
            engine: Mutex::new(cxx::UniquePtr::null()),
            plugin_probe: crate::plugin_probe::PluginProbeState::allow_all_for_tests(),
            presets_dir: PathBuf::new(),
            pending_graph_request: Mutex::new(None),
            event_pump: Mutex::new(None),
            open_editors: Mutex::new(std::collections::HashSet::new()),
            lifecycle: Arc::new(ApplicationLifecycle::new(false)),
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

    #[test]
    fn the_generic_enqueue_path_refuses_to_carry_a_session() {
        let state = detached_state();
        let error = enqueue_engine_command(&state, cmd_kind::APPLY_AUDIO_SESSION, "{}".to_string())
            .unwrap_err();
        assert_eq!(error, UNAUTHORIZED_SESSION_MESSAGE);
    }

    /// The gate is specific to complete sessions; unrelated commands still flow through
    /// (this one fails later, at the uninitialized engine, not at the gate).
    #[test]
    fn other_command_kinds_are_not_blocked_by_the_session_gate() {
        let state = detached_state();
        let error = enqueue_engine_command(&state, cmd_kind::PING, String::new()).unwrap_err();
        assert_ne!(error, UNAUTHORIZED_SESSION_MESSAGE);
        assert!(error.contains("engine not initialized"));
    }

    #[test]
    fn native_command_rejection_becomes_a_clear_rust_error() {
        assert!(native_command_result(true).is_ok());
        assert_eq!(
            native_command_result(false).unwrap_err(),
            NATIVE_COMMAND_REJECTED_MESSAGE
        );
    }

    #[test]
    fn new_command_discriminants_do_not_move_existing_values() {
        // Pinned with AudioEngine.cpp (spec §4.2 item 3, §9 Phase 1).
        assert_eq!(cmd_kind::ENUMERATE_DEVICES, 3);
        assert_eq!(cmd_kind::OPEN_DEVICE, 4);
        assert_eq!(cmd_kind::CLOSE_DEVICE, 5);
        assert_eq!(cmd_kind::SET_PARAM, 17);
        assert_eq!(cmd_kind::PROBE_DEVICE, 18);
        assert_eq!(cmd_kind::APPLY_AUDIO_SESSION, 19);
        assert_eq!(cmd_kind::SET_VOICEMEETER_ENGINE_STATE, 21);
        assert_eq!(cmd_kind::MIDI_PANIC, 22);
        assert_eq!(cmd_kind::APPLY_MIDI_CONTROL_BINDINGS, 23);
        assert_eq!(cmd_kind::START_MIDI_LEARN, 24);
        assert_eq!(cmd_kind::CANCEL_MIDI_LEARN, 25);
        assert_eq!(cmd_kind::RETRY_MIDI_LEARN, 26);
        assert_eq!(cmd_kind::SET_NODE_RUNTIME_CONTROL, 27);
    }

    #[test]
    fn device_catalog_cache_defaults_to_empty_revision_zero() {
        let cache = DeviceCatalogCache::default();
        assert_eq!(cache.revision, 0);
        assert!(cache.descriptors.is_empty());
    }

    #[test]
    fn midi_input_catalog_defaults_to_empty_revision_zero() {
        let cache = MidiInputCatalogCache::default();
        assert_eq!(cache.revision, 0);
        assert!(cache.inputs.is_empty());
    }

    /// The cache serde shape IS the EVENT_DEVICE_CATALOG payload and the
    /// `audio-device-catalog` re-emit (spec §5.1); field names are pinned.
    #[test]
    fn device_catalog_cache_serializes_with_pinned_field_names() {
        let cache = DeviceCatalogCache {
            revision: 3,
            descriptors: vec![DeviceDescriptor {
                catalog_id: "sha256:abc".to_string(),
                backend: crate::audio_config::DeviceBackend::Asio,
                juce_type_name: "ASIO".to_string(),
                display_name: "Driver X".to_string(),
                input_endpoint_id: None,
                output_endpoint_id: None,
                container_id: None,
                input_endpoint_name: Some("Driver X".to_string()),
                output_endpoint_name: Some("Driver X".to_string()),
                input_direct_sound_guid: None,
                output_direct_sound_guid: None,
                input_virtual_cable: false,
                output_virtual_cable: false,
                duplex: true,
                unavailable_reason: None,
            }],
        };
        let value = serde_json::to_value(&cache).expect("serialize");
        assert_eq!(value["revision"], 3);
        assert!(value["descriptors"].is_array());
        assert_eq!(value["descriptors"][0]["catalog_id"], "sha256:abc");
        let parsed: DeviceCatalogCache =
            serde_json::from_value(value).expect("deserialize round-trip");
        assert_eq!(parsed, cache);
    }

    /// The apply DTO is pinned as `{ "device": ..., "capability_revision":
    /// ..., "graph": ... }` on both the Tauri command argument and native payload.
    #[test]
    fn apply_audio_session_request_uses_pinned_payload_shape() {
        let request = ApplyAudioSessionRequest {
            device: AudioDeviceConfig {
                backend: crate::audio_config::DeviceBackend::Asio,
                juce_type_name: "ASIO".to_string(),
                display_name: "Driver X".to_string(),
                input_endpoint_id: None,
                output_endpoint_id: None,
                container_id: None,
                input_endpoint_name: Some("Driver X".to_string()),
                output_endpoint_name: Some("Driver X".to_string()),
                sample_rate_hz: Some(48_000),
                buffer_size_samples: Some(256),
                auto_reconnect: true,
                last_layout_fingerprint: None,
                latency_profile: None,
            },
            capability_revision: Some(7),
            graph: serde_json::json!({"nodes": [], "connections": []}),
        };
        let value = serde_json::to_value(&request).expect("serialize");
        assert!(value.get("device").is_some());
        assert!(value.get("graph").is_some());
        assert_eq!(value["capability_revision"], 7);
        let parsed: ApplyAudioSessionRequest =
            serde_json::from_value(value).expect("deserialize round-trip");
        assert_eq!(parsed, request);

        // A null revision round-trips as an explicit JSON null.
        let without_revision = ApplyAudioSessionRequest {
            capability_revision: None,
            ..request
        };
        let value = serde_json::to_value(&without_revision).expect("serialize");
        assert!(value["capability_revision"].is_null());
    }

    /// The session-request slot holds exactly what was last accepted for
    /// apply; it starts empty until the first successful apply.
    #[test]
    fn session_request_state_starts_empty() {
        let state = detached_state();
        assert!(state.session_request.read().expect("read").is_none());
        assert_eq!(
            state.device_catalog.read().expect("read").revision,
            0,
            "catalog cache starts at revision 0"
        );
        assert!(state.device_capabilities.read().expect("read").is_none());
    }

    /* ─── WIN-11 apply-result coordinator ─────────────────────────────── */

    /// A minimal runnable session request: one stereo input + one stereo
    /// output, exactly the graph the picker submits. Named by display name so
    /// tests can tell committed requests apart.
    fn sample_request(name: &str) -> ApplyAudioSessionRequest {
        ApplyAudioSessionRequest {
            device: AudioDeviceConfig {
                backend: crate::audio_config::DeviceBackend::Asio,
                juce_type_name: "ASIO".to_string(),
                display_name: name.to_string(),
                input_endpoint_id: None,
                output_endpoint_id: None,
                container_id: None,
                input_endpoint_name: Some(name.to_string()),
                output_endpoint_name: Some(name.to_string()),
                sample_rate_hz: Some(48_000),
                buffer_size_samples: Some(256),
                auto_reconnect: true,
                last_layout_fingerprint: None,
                latency_profile: None,
            },
            capability_revision: None,
            graph: serde_json::json!({
                "nodes": [
                    { "id": "device-input-1", "type": "input", "num_inputs": 0, "num_outputs": 2,
                      "device_binding": { "mode": "stereo", "channels": [0, 1] } },
                    { "id": "device-output-1", "type": "output", "num_inputs": 2, "num_outputs": 0,
                      "device_binding": { "mode": "stereo", "channels": [0, 1] } },
                ],
                "connections": [],
            }),
        }
    }

    fn ffi_result(
        request_id: u64,
        status: u8,
        active_session_available: bool,
    ) -> ffi::EngineApplyResult {
        ffi::EngineApplyResult {
            request_id,
            session_generation: 0,
            status,
            active_session_available,
            rollback_attempted: false,
            rollback_succeeded: false,
            error_code: String::new(),
            error_message: String::new(),
        }
    }

    fn register_pending(
        state: &EngineState,
        id: u64,
        request: ApplyAudioSessionRequest,
    ) -> std::sync::mpsc::Receiver<Result<NativeApplyResult, String>> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        state.pending_applies.lock().expect("lock").insert(
            id,
            PendingApply::Waiting {
                request: Arc::new(request),
                sender,
            },
        );
        receiver
    }

    fn committed_name(state: &EngineState) -> Option<String> {
        state
            .session_request
            .read()
            .expect("read")
            .as_ref()
            .map(|request| request.device.display_name.clone())
    }

    #[test]
    fn applied_commits_request_before_waiter_wakes() {
        let state = detached_state();
        let receiver = register_pending(&state, 1, sample_request("B"));

        resolve_pending_apply(&state, ffi_result(1, 0, true));

        // The waiter can only observe the channel after the coordinator sent,
        // and the coordinator commits before sending: a successful receive
        // therefore implies session_request is already B.
        let result = receiver.recv().expect("delivered").expect("native result");
        assert_eq!(result.status, NativeApplyStatus::Applied);
        assert!(apply_result_outcome(result).is_ok());
        assert_eq!(committed_name(&state).as_deref(), Some("B"));
        assert!(state.pending_applies.lock().expect("lock").is_empty());
    }

    #[test]
    fn timeout_signals_cancellation_before_replacing_the_waiter() {
        let state = detached_state();
        let receiver = register_pending(&state, 20, sample_request("B"));
        let cancellation_called = AtomicBool::new(false);

        let disposition = arbitrate_apply_timeout(&state, 20, || {
            // The live sender must still be registered when the native
            // cancellation handshake runs.
            assert!(matches!(
                receiver.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ));
            cancellation_called.store(true, Ordering::SeqCst);
            NativeApplyCancellationOutcome::CancellationRequested
        });

        assert!(cancellation_called.load(Ordering::SeqCst));
        assert_eq!(disposition, ApplyTimeoutDisposition::CancellationRequested);
        assert!(matches!(
            state.pending_applies.lock().expect("lock").get(&20),
            Some(PendingApply::TimedOut {
                cancellation_requested: true,
                ..
            })
        ));
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));

        let error: serde_json::Value =
            serde_json::from_str(&apply_timeout_error(disposition)).expect("structured timeout");
        assert_eq!(error["code"], "apply_cancelled");
        assert_eq!(error["message"], ENGINE_APPLY_CANCELLED_TIMEOUT_MESSAGE);
    }

    #[test]
    fn late_applied_result_consumes_timeout_tombstone_without_committing() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let receiver = register_pending(&state, 21, sample_request("B"));
        assert_eq!(
            arbitrate_apply_timeout(&state, 21, || {
                NativeApplyCancellationOutcome::CancellationRequested
            }),
            ApplyTimeoutDisposition::CancellationRequested
        );

        // Even a success that crossed the native cancellation boundary is
        // terminal bookkeeping only after Rust's timeout won arbitration.
        resolve_pending_apply(&state, ffi_result(21, 0, true));

        assert_eq!(committed_name(&state).as_deref(), Some("A"));
        assert!(!state
            .pending_applies
            .lock()
            .expect("lock")
            .contains_key(&21));
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn terminal_result_wins_timeout_boundary_exactly_once() {
        let state = detached_state();
        let receiver = register_pending(&state, 22, sample_request("B"));
        resolve_pending_apply(&state, ffi_result(22, 0, true));

        let disposition = arbitrate_apply_timeout(&state, 22, || {
            panic!("completion already won, so cancellation must not be requested")
        });
        assert_eq!(disposition, ApplyTimeoutDisposition::CompletionWon);

        let result = receiver
            .try_recv()
            .expect("one terminal result")
            .expect("applied");
        assert_eq!(result.status, NativeApplyStatus::Applied);
        assert_eq!(committed_name(&state).as_deref(), Some("B"));
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn timeout_after_publication_preserves_waiter_and_commits_terminal_result() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let receiver = register_pending(&state, 23, sample_request("B"));

        // Deterministic timeout-between-publication-and-result-poll seam: the
        // native graph is already public, but the pump has not drained its
        // terminal Applied result yet. Cancellation must leave the live waiter
        // registered instead of replacing it with a no-commit tombstone.
        let disposition =
            arbitrate_apply_timeout(&state, 23, || NativeApplyCancellationOutcome::TerminalWon);
        assert_eq!(disposition, ApplyTimeoutDisposition::AwaitTerminal);
        assert!(matches!(
            state.pending_applies.lock().expect("lock").get(&23),
            Some(PendingApply::Waiting { .. })
        ));

        resolve_pending_apply(&state, ffi_result(23, 0, true));
        let result = receiver.recv().expect("delivered").expect("applied result");
        assert!(apply_result_outcome(result).is_ok());
        assert_eq!(committed_name(&state).as_deref(), Some("B"));
    }

    #[test]
    fn timeout_after_native_result_poll_preserves_waiter_until_rust_resolution() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let receiver = register_pending(&state, 24, sample_request("B"));
        // The event pump has already removed this result from native's queue,
        // but is blocked on the pending coordinator. Native's bounded terminal
        // ledger must still classify cancellation as TerminalWon.
        let already_polled = ffi_result(24, 0, true);
        let disposition =
            arbitrate_apply_timeout(&state, 24, || NativeApplyCancellationOutcome::TerminalWon);
        assert_eq!(disposition, ApplyTimeoutDisposition::AwaitTerminal);

        resolve_pending_apply(&state, already_polled);
        let result = receiver.recv().expect("delivered").expect("applied result");
        assert!(apply_result_outcome(result).is_ok());
        assert_eq!(committed_name(&state).as_deref(), Some("B"));
    }

    #[test]
    fn unexpected_native_not_found_is_bounded_without_discarding_late_result() {
        let state = detached_state();
        let receiver = register_pending(&state, 25, sample_request("B"));
        let disposition =
            arbitrate_apply_timeout(&state, 25, || NativeApplyCancellationOutcome::NotFound);
        assert_eq!(disposition, ApplyTimeoutDisposition::CoordinatorFailed);
        assert!(matches!(
            receiver.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        assert!(matches!(
            state.pending_applies.lock().expect("lock").get(&25),
            Some(PendingApply::Waiting { .. })
        ));

        // The bounded caller would return a timeout, but retaining the live
        // coordinator entry means an unexpected late terminal result still
        // applies authoritative state instead of being tombstoned/discarded.
        resolve_pending_apply(&state, ffi_result(25, 1, true));
        assert_eq!(
            receiver
                .recv()
                .expect("delivered")
                .expect("native result")
                .status,
            NativeApplyStatus::Failed
        );
    }

    #[test]
    fn timeout_tombstones_stay_bounded() {
        let state = detached_state();
        for offset in 0..(MAX_APPLY_TIMEOUT_TOMBSTONES + 2) {
            let request_id = 1_000 + offset as u64;
            let _receiver = register_pending(&state, request_id, sample_request("B"));
            assert_eq!(
                arbitrate_apply_timeout(&state, request_id, || {
                    NativeApplyCancellationOutcome::CancellationRequested
                }),
                ApplyTimeoutDisposition::CancellationRequested
            );
        }

        let pending = state.pending_applies.lock().expect("lock");
        assert_eq!(
            pending
                .values()
                .filter(|entry| matches!(entry, PendingApply::TimedOut { .. }))
                .count(),
            MAX_APPLY_TIMEOUT_TOMBSTONES
        );
        assert!(pending
            .values()
            .all(|entry| matches!(entry, PendingApply::TimedOut { .. })));
    }

    #[test]
    fn failed_with_rollback_retains_previous_request() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let receiver = register_pending(&state, 2, sample_request("B"));

        let mut raw = ffi_result(2, 1, true);
        raw.rollback_attempted = true;
        raw.rollback_succeeded = true;
        raw.error_code = "device_open_failed".to_string();
        raw.error_message = "endpoint is held by another driver".to_string();
        resolve_pending_apply(&state, raw);

        let result = receiver.recv().expect("delivered").expect("native result");
        let outcome = apply_result_outcome(result);
        let error = outcome.expect_err("failed result wakes the waiter with Err");
        // The structured IPC error preserves the native code and message.
        assert!(error.contains("device_open_failed"));
        assert!(error.contains("endpoint is held by another driver"));
        // Line 1 rollback case: the previous committed request is retained.
        assert_eq!(committed_name(&state).as_deref(), Some("A"));
    }

    #[test]
    fn first_failure_clears_session_request() {
        let state = detached_state();
        assert!(committed_name(&state).is_none());
        let receiver = register_pending(&state, 3, sample_request("B"));

        resolve_pending_apply(&state, ffi_result(3, 1, false));

        let result = receiver.recv().expect("delivered").expect("native result");
        assert!(apply_result_outcome(result).is_err());
        assert!(committed_name(&state).is_none());
    }

    #[test]
    fn rollback_failure_clears_stale_request() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let receiver = register_pending(&state, 4, sample_request("B"));

        let mut raw = ffi_result(4, 1, false);
        raw.rollback_attempted = true;
        raw.rollback_succeeded = false;
        raw.error_message =
            "candidate failed | rollback of the previous session failed: reopen error".to_string();
        resolve_pending_apply(&state, raw);

        let result = receiver.recv().expect("delivered").expect("native result");
        assert!(apply_result_outcome(result).is_err());
        // No active session remains: the stale request must be cleared.
        assert!(committed_name(&state).is_none());
    }

    #[test]
    fn superseded_result_does_not_mutate_committed_request() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let receiver = register_pending(&state, 5, sample_request("B"));

        let mut raw = ffi_result(5, 2, false);
        raw.error_code = "apply_superseded".to_string();
        raw.error_message = "superseded by a newer apply generation".to_string();
        resolve_pending_apply(&state, raw);

        let result = receiver.recv().expect("delivered").expect("native result");
        assert_eq!(result.status, NativeApplyStatus::Superseded);
        let error = apply_result_outcome(result).expect_err("superseded is an IPC error");
        assert!(error.contains("apply_superseded"));
        // A newer request owns eventual state: A stays committed.
        assert_eq!(committed_name(&state).as_deref(), Some("A"));
    }

    #[test]
    fn unknown_result_id_cannot_commit_another_request() {
        let state = detached_state();
        let receiver = register_pending(&state, 1, sample_request("B"));

        // An applied result for an ID nobody registered must be discarded.
        resolve_pending_apply(&state, ffi_result(999, 0, true));

        assert!(
            state.pending_applies.lock().expect("lock").contains_key(&1),
            "the registered waiter must survive an unrelated result"
        );
        assert!(committed_name(&state).is_none());
        assert!(receiver.try_recv().is_err(), "waiter must not be woken");
    }

    #[test]
    fn unknown_status_discriminant_is_rejected_not_reinterpreted() {
        assert!(NativeApplyResult::from_ffi(ffi_result(1, 3, true)).is_none());
        assert!(NativeApplyResult::from_ffi(ffi_result(1, 255, false)).is_none());

        let state = detached_state();
        let receiver = register_pending(&state, 5, sample_request("B"));
        resolve_pending_apply(&state, ffi_result(5, 3, true));
        // The waiter stays registered and unwoken; nothing was committed.
        assert!(state.pending_applies.lock().expect("lock").contains_key(&5));
        assert!(committed_name(&state).is_none());
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn native_error_strings_survive_result_conversion() {
        let mut raw = ffi_result(9, 1, false);
        raw.session_generation = 42;
        raw.rollback_attempted = true;
        raw.error_code = "exclusive_cadence_unsafe".to_string();
        raw.error_message = "cadence probe failed at 22050 Hz".to_string();

        let parsed = NativeApplyResult::from_ffi(raw).expect("valid discriminant");
        assert_eq!(parsed.request_id, 9);
        assert_eq!(parsed.session_generation, 42);
        assert_eq!(parsed.status, NativeApplyStatus::Failed);
        assert!(parsed.rollback_attempted);
        assert!(!parsed.rollback_succeeded);
        assert_eq!(parsed.error_code, "exclusive_cadence_unsafe");
        assert_eq!(parsed.error_message, "cadence probe failed at 22050 Hz");

        // Generation zero is legitimate (validation failures before
        // generation allocation) and must round-trip.
        let zero_gen = NativeApplyResult::from_ffi(ffi_result(10, 1, false)).expect("valid");
        assert_eq!(zero_gen.session_generation, 0);
    }

    #[test]
    fn event_pump_shutdown_fails_all_pending_waiters() {
        let state = detached_state();
        *state.session_request.write().expect("write") = Some(Arc::new(sample_request("A")));
        let r1 = register_pending(&state, 1, sample_request("B"));
        let r2 = register_pending(&state, 2, sample_request("C"));
        let r3 = register_pending(&state, 3, sample_request("D"));

        fail_all_pending_applies(&state);

        for receiver in [r1, r2, r3] {
            let error = receiver
                .recv()
                .expect("delivered")
                .expect_err("orphaned waiters fail");
            assert_eq!(error, ENGINE_STOPPED_APPLY_MESSAGE);
        }
        assert!(state.pending_applies.lock().expect("lock").is_empty());
        // No candidate request may be committed by the shutdown drain.
        assert_eq!(committed_name(&state).as_deref(), Some("A"));
    }

    #[test]
    fn command_ids_are_nonzero_and_monotonic() {
        let state = detached_state();
        let first = allocate_command_id(&state);
        let second = allocate_command_id(&state);
        let third = allocate_command_id(&state);
        assert_ne!(first, 0, "zero is reserved for non-correlated commands");
        assert_eq!(second, first + 1);
        assert_eq!(third, second + 1);
    }

    #[test]
    fn command_id_allocation_skips_zero_on_wrap() {
        let state = detached_state();
        state.next_command_id.store(u64::MAX, Ordering::SeqCst);
        assert_eq!(allocate_command_id(&state), u64::MAX);
        // The counter wrapped to the reserved zero; allocation must skip it.
        assert_eq!(allocate_command_id(&state), 1);
    }

    #[test]
    fn stop_before_the_apply_worker_starts_cannot_rearm_audio() {
        let state = detached_state();
        let license = AppLicenseState {
            state: RwLock::new(None),
            license_path: PathBuf::new(),
        };
        let stopped = AtomicBool::new(true);
        let result = crate::runtime::block_on(apply_authorized_session(
            &state,
            &license,
            sample_request("B"),
            None,
            true,
            false,
            Some(&stopped),
        ));
        assert_eq!(result.unwrap_err(), "Audio start cancelled.");
        assert_eq!(state.latest_apply_intent.load(Ordering::Acquire), 0);
        assert!(state.pending_applies.lock().unwrap().is_empty());
    }

    #[test]
    fn enqueue_rejection_removes_the_pending_entry() {
        let state = detached_state();
        let license = AppLicenseState {
            state: RwLock::new(None),
            license_path: PathBuf::new(),
        };
        // The detached state has no engine, so enqueue fails after the waiter
        // was registered — the registration must be rolled back.
        let error = crate::runtime::block_on(apply_authorized_session(
            &state,
            &license,
            sample_request("B"),
            None,
            true,
            false,
            None,
        ))
        .expect_err("engine not initialized");
        assert!(error.contains("engine not initialized"));
        assert!(state.pending_applies.lock().expect("lock").is_empty());
        assert!(committed_name(&state).is_none());
    }

    #[test]
    fn waiter_blocks_without_holding_any_coordinator_lock() {
        // The apply path waits via spawn_blocking(recv) with no locks held.
        // This reproduces that exact wait shape and proves the main thread
        // can take every coordinator lock while the waiter is blocked; if the
        // production wait held any of them, this would deadlock.
        let state = Arc::new(detached_state());
        let receiver = register_pending(&state, 4, sample_request("B"));
        let waiter = std::thread::spawn(move || {
            crate::runtime::block_on(async move {
                crate::runtime::spawn_blocking(move || receiver.recv()).await
            })
        });
        // Let the waiter reach the blocking recv, then take every lock the
        // apply path touches and hold them briefly.
        std::thread::sleep(std::time::Duration::from_millis(50));
        {
            let _engine = state.engine.lock().expect("engine lock");
            let _session = state.session_request.write().expect("session lock");
            let _pending = state.pending_applies.lock().expect("pending lock");
        }
        resolve_pending_apply(&state, ffi_result(4, 0, true));
        let received = waiter
            .join()
            .expect("waiter joined")
            .expect("spawn_blocking completed")
            .expect("delivered")
            .expect("native result");
        assert_eq!(received.status, NativeApplyStatus::Applied);
    }

    /* ─── GET_GRAPH slot arbitration ─────────────────────────────────── */

    fn register_capture(
        state: &EngineState,
        token: u64,
    ) -> std::sync::mpsc::Receiver<Result<String, String>> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        state
            .pending_graph_request
            .lock()
            .expect("lock")
            .get_or_insert(PendingGraphRequest::Capture(PendingCapture {
                token,
                sender,
            }));
        receiver
    }

    #[test]
    fn capture_tokens_are_nonzero_and_monotonic() {
        let state = detached_state();
        let first = allocate_capture_token(&state);
        let second = allocate_capture_token(&state);
        assert_ne!(first, 0, "zero is reserved for the empty slot");
        assert_eq!(second, first + 1);
    }

    #[test]
    fn capture_token_allocation_skips_zero_on_wrap() {
        let state = detached_state();
        state.next_capture_token.store(u64::MAX, Ordering::SeqCst);
        assert_eq!(allocate_capture_token(&state), u64::MAX);
        assert_eq!(allocate_capture_token(&state), 1);
    }

    #[test]
    fn pump_shutdown_fails_the_pending_capture_waiter() {
        let state = detached_state();
        let receiver = register_capture(&state, 7);

        fail_pending_graph_request(&state);

        let error = receiver
            .recv()
            .expect("delivered")
            .expect_err("orphaned capture waiter fails");
        assert_eq!(error, ENGINE_STOPPED_GRAPH_MESSAGE);
        assert!(
            state.pending_graph_request.lock().expect("lock").is_none(),
            "the slot must be drained by the orphan guard"
        );
    }

    #[test]
    fn pump_shutdown_drops_a_pending_save_without_emitting() {
        let state = detached_state();
        state
            .pending_graph_request
            .lock()
            .expect("lock")
            .get_or_insert(PendingGraphRequest::Save(PendingSave {
                name: "orphaned".to_string(),
                ui_graph: "{}".to_string(),
                unavailable_node_ids: Vec::new(),
            }));

        fail_pending_graph_request(&state);

        assert!(
            state.pending_graph_request.lock().expect("lock").is_none(),
            "an unprocessable save must not stay registered after pump exit"
        );
    }

    #[test]
    fn fail_pending_graph_request_is_idempotent_on_an_empty_slot() {
        let state = detached_state();
        fail_pending_graph_request(&state);
        fail_pending_graph_request(&state);
        assert!(state.pending_graph_request.lock().expect("lock").is_none());
    }
}
