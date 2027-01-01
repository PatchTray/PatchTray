//! Typed desktop commands shared by Rune and the compatibility Tauri shell.
//! The UI submits intent here. Only the engine can acknowledge a live session.

use crate::audio_config::{
    self, AudioDeviceConfig, DeviceBackend, DeviceCapabilities, DeviceDescriptor,
    VoiceMeeterObservation,
};
use crate::bridge::ffi;
use crate::state::{
    self, cmd_kind, AppLicenseState, ApplyAudioSessionRequest, DeviceCatalogCache, EngineState,
};
use crate::{
    license_manager, midi_control,
    plugin_probe::{self, PluginQuarantineRecord},
};

/// Native per-direction device channel ceiling (spec §6 V5; mirrors the C++
/// `SafetyLimits.h` ceiling Lane C3 owns).
const MAX_DEVICE_CHANNELS_PER_DIRECTION: usize = 64;

/// Exact §6 UI copy for the validation rules this module can raise. These
/// strings are part of the IPC contract — the frontend shows them verbatim.
/// Rules with runtime placeholders (V20, V28) are formatted at the raise
/// site instead of appearing here.
pub(crate) mod messages {
    pub const V2: &str =
        "This audio device type is not supported. Choose ASIO, Windows Audio, or DirectSound.";
    pub const V3: &str =
        "PatchTray requires both input and output. This endpoint is capture-only or render-only.";
    pub const V4: &str =
        "This input and output cannot be paired in this mode. Choose Windows Audio for separate devices.";
    pub const V5: &str =
        "The selected device does not expose a supported 1–64 channel full-duplex layout.";
    pub const V27: &str =
        "The device layout changed while configuring it. Review the refreshed channel list and try again.";
    pub const VIRTUAL_CABLE_LOOP: &str =
        "Input and output are both ends of one virtual cable, which would howl. Change one.";
}

/// The code under which the engine, and this module before it, refuse a route
/// from a virtual cable back into it.
pub(crate) const VIRTUAL_CABLE_LOOP: &str = "virtual_cable_loop";

fn voicemeeter_rate_mismatch_message(vm_rate_hz: u32, device_rate_hz: u32) -> String {
    format!(
        "VoiceMeeter A1 is running at {vm_rate_hz} Hz, but PatchTray Insert is at {device_rate_hz} Hz. Match the rates before opening Insert."
    )
}

/// A stable structured IPC failure (spec §4.2 item 8): the command's `Err`
/// string is JSON `{ "code": <Vxx>, "message": <exact §6 copy> }` so the
/// frontend maps codes to UI and never parses engine prose.
fn structured_error(code: &str, message: impl Into<String>) -> String {
    serde_json::json!({ "code": code, "message": message.into() }).to_string()
}

/// Map an `audio_config` validator failure onto the exact §6 copy for codes
/// this module raises; codes without pinned copy here keep the validator's
/// own message under their stable code.
pub(crate) fn ipc_validation_error(error: audio_config::ValidationError) -> String {
    let message = match error.code {
        audio_config::codes::V2 => messages::V2,
        audio_config::codes::V3 => messages::V3,
        audio_config::codes::V4 => messages::V4,
        _ => return structured_error(error.code, error.message),
    };
    structured_error(error.code, message)
}

/// Starts the C++ engine control thread.
pub fn start_engine(state: &EngineState) -> Result<bool, String> {
    state.lifecycle.ensure_engine_work_allowed()?;
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    Ok(ffi::engine_start(engine))
}

/// Signals the C++ engine control thread to stop.
pub fn stop_engine(state: &EngineState) -> Result<(), String> {
    state.lifecycle.ensure_engine_work_allowed()?;
    let mut guard = state.engine.lock().map_err(|e| e.to_string())?;
    state.lifecycle.ensure_engine_work_allowed()?;
    let engine = guard.as_mut().ok_or("engine not initialized")?;
    ffi::engine_stop(engine);
    Ok(())
}

/// Reports whether the engine threads are currently running.
pub fn engine_running(state: &EngineState) -> Result<bool, String> {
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
pub fn set_gain(
    input_gain_db: f64,
    output_gain_db: f64,
    state: &EngineState,
) -> Result<(), String> {
    if !input_gain_db.is_finite() || !output_gain_db.is_finite() {
        return Err("gain must be a finite number of decibels".into());
    }
    let payload = serde_json::json!({
        "input_gain_db": input_gain_db,
        "output_gain_db": output_gain_db,
    })
    .to_string();
    state::enqueue_engine_command(state, cmd_kind::SET_GAIN, payload)
}

pub fn get_license_info(license: &AppLicenseState) -> license_manager::LicenseInfo {
    match license.state.read() {
        Ok(guard) => guard
            .as_ref()
            .map(license_manager::LicenseInfo::from_state)
            .unwrap_or_else(license_manager::LicenseInfo::free),
        Err(_) => license_manager::LicenseInfo::free(),
    }
}

pub fn activate_license(
    license_key: String,
    license: &AppLicenseState,
) -> Result<license_manager::LicenseInfo, String> {
    let state = license_manager::activate_license(&license_key).map_err(|e| e.to_string())?;
    license_manager::save_local_license(&license.license_path, &state)?;
    *license.state.write().map_err(|e| e.to_string())? = Some(state.clone());
    Ok(license_manager::LicenseInfo::from_state(&state))
}

pub fn refresh_license(license: &AppLicenseState) -> Result<license_manager::LicenseInfo, String> {
    let current = license
        .state
        .read()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or_else(|| "No stored license is available to refresh.".to_string())?;
    let updated = license_manager::validate_license(&current).map_err(|e| e.to_string())?;
    license_manager::save_local_license(&license.license_path, &updated)?;
    *license.state.write().map_err(|e| e.to_string())? = Some(updated.clone());
    Ok(license_manager::LicenseInfo::from_state(&updated))
}

pub fn deactivate_license(license: &AppLicenseState) -> Result<(), String> {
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

pub fn request_license_recovery(
    email: String,
) -> Result<license_manager::RecoveryRequestResult, String> {
    license_manager::request_license_recovery(&email).map_err(|e| e.to_string())
}

pub fn confirm_license_recovery(
    email: String,
    code: String,
    license: &AppLicenseState,
) -> Result<license_manager::LicenseInfo, String> {
    let state =
        license_manager::confirm_license_recovery(&email, &code).map_err(|e| e.to_string())?;
    // The replacement key exists only in this Rust command and the encrypted
    // DPAPI file. It is never returned to the webview or written to a log.
    license_manager::save_local_license(&license.license_path, &state)?;
    *license.state.write().map_err(|e| e.to_string())? = Some(state.clone());
    Ok(license_manager::LicenseInfo::from_state(&state))
}

/// Requests a device scan on the C++ control thread across all supported
/// backends (spec §3.1). The result is emitted asynchronously as
/// EVENT_DEVICE_CATALOG (kind 16), cached in `state.device_catalog`, and
/// re-emitted as `audio-device-catalog`.
pub fn enumerate_devices(state: &EngineState) -> Result<(), String> {
    state::enqueue_engine_command(state, cmd_kind::ENUMERATE_DEVICES, String::new())
}

pub fn list_midi_inputs(state: &EngineState) -> Result<state::MidiInputCatalogCache, String> {
    state
        .midi_input_catalog
        .read()
        .map(|catalog| catalog.clone())
        .map_err(|error| error.to_string())
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MidiPanicTarget {
    Plugin {
        node_id: String,
    },
    Source {
        identifier: Option<String>,
        node_id: Option<String>,
    },
    All,
}

pub fn midi_panic(target: MidiPanicTarget, state: &EngineState) -> Result<(), String> {
    match &target {
        MidiPanicTarget::Plugin { node_id } if node_id.trim().is_empty() => {
            return Err("midi panic plugin target needs a node id".to_string());
        }
        MidiPanicTarget::Source {
            identifier,
            node_id,
        } if identifier.as_deref().unwrap_or_default().trim().is_empty()
            && node_id.as_deref().unwrap_or_default().trim().is_empty() =>
        {
            return Err("midi panic source target needs an identifier or node id".to_string());
        }
        _ => {}
    }
    let payload = serde_json::to_string(&target).map_err(|error| error.to_string())?;
    state::enqueue_engine_command(state, cmd_kind::MIDI_PANIC, payload)
}

/// Lazily probes one catalog descriptor for its full capabilities (spec
/// §3.2). The result arrives asynchronously as EVENT_DEVICE_CAPABILITIES
/// (kind 17) → `audio-device-capabilities`.
///
/// The descriptor must be an exact row of the cached catalog: directional
/// rows (capture-only/render-only) are rejected (V3), as are both ends of one
/// virtual cable ([`VIRTUAL_CABLE_LOOP`]), malformed identities (V2/V4), and
/// rows from before a rescan (V27), so that the frontend re-reads the refreshed
/// `audio-device-catalog` and retries.
pub fn probe_device(descriptor: DeviceDescriptor, state: &EngineState) -> Result<(), String> {
    {
        let catalog = state.device_catalog.read().map_err(|e| e.to_string())?;
        validate_probe_request(&catalog, &descriptor)?;
    }
    let payload = serde_json::to_string(&descriptor).map_err(|e| e.to_string())?;
    state::enqueue_engine_command(state, cmd_kind::PROBE_DEVICE, payload)
}

/// What a request is for. The open device may have left the saved format by
/// itself: an ASIO driver has one for all of its clients, and a Windows route
/// can come back from a reconnect at another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // The Tauri shell does not say.
pub enum ApplyScope {
    /// An edit of the live patch. The stream keeps its format, and the engine
    /// refuses the edit if it was made for another device than the open one.
    Graph,
    /// The user applied the device, so it is asked for the saved format.
    Device,
}

/// The engine reads and removes this key, see `AudioEngine::Impl::ApplyScope`.
const APPLY_SCOPE: &str = "apply_scope";
const GRAPH_SCOPE: &str = "graph";

/// Tells the engine what a request is for and returns what it was told. A
/// marker that came with the graph is always dropped. A request with an
/// asserted revision has no use for one: it chooses a device, which is then
/// opened as requested. Windows routes are asked for the saved format unless
/// the request is an edit, so only an edit is marked there.
fn mark_scope(
    request: &mut ApplyAudioSessionRequest,
    scope: Option<ApplyScope>,
) -> Option<ApplyScope> {
    let graph = request.graph.as_object_mut()?;
    graph.remove(APPLY_SCOPE);
    let scope = scope.filter(|scope| {
        request.capability_revision.is_none()
            && (*scope == ApplyScope::Graph || request.device.backend == DeviceBackend::Asio)
    })?;
    let name = match scope {
        ApplyScope::Graph => GRAPH_SCOPE,
        ApplyScope::Device => "device",
    };
    graph.insert(APPLY_SCOPE.into(), name.into());
    Some(scope)
}

/// [`apply_scoped_session`] for a caller that does not say what it is for.
#[allow(dead_code)] // Only the Tauri shell calls this.
pub async fn apply_audio_session(
    request: ApplyAudioSessionRequest,
    state: &EngineState,
    license: &AppLicenseState,
    preserve_plugin_instances: bool,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    apply_scoped_session(
        request,
        None,
        state,
        license,
        preserve_plugin_instances,
        cancelled,
    )
    .await
}

/// Validates one complete audio session against the cached catalog,
/// capabilities, graph rules, and license, then runs the native
/// CMD_APPLY_AUDIO_SESSION transaction to completion.
///
/// WIN-11: the command is result-bearing. `Ok` means the correlated native
/// ApplyResult confirmed the complete device+graph transaction committed
/// (device open, graph published, session ready); `Err` means a complete
/// failure/supersession result arrived after failure handling and rollback
/// finished. Enqueue acceptance is no longer the caller-visible completion
/// contract, so a failed candidate can never be persisted on this Ok.
///
/// Gate order: V2/V4 structure → V27 preflight revision → V28 identity
/// resolution (endpoint IDs / ASIO driver name, never display names) → V3
/// direction → V5/V20 capability bounds. Graph validation and entitlement are
/// applied by `apply_authorized_session` before the native transaction starts.
pub async fn apply_scoped_session(
    mut request: ApplyAudioSessionRequest,
    scope: Option<ApplyScope>,
    state: &EngineState,
    license: &AppLicenseState,
    preserve_plugin_instances: bool,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    let bindings = midi_control::bindings_from_graph(&request.graph);
    let validated_bindings = midi_control::validate_and_compile(&bindings, &request.graph);
    midi_control::strip_for_audio_session(&mut request.graph);
    // Such an edit does not ask a playing device for a format, so the saved one
    // does not have to be on offer now. The engine compares an ASIO driver and
    // its channels itself. A Windows route still has to pass the other checks.
    let keeps_format = mark_scope(&mut request, scope) == Some(ApplyScope::Graph);
    let engine_checks = keeps_format && request.device.backend == DeviceBackend::Asio;
    // After a stop nothing is open that could go on, so the device is checked
    // like any other that is about to be opened.
    let stopped = state
        .stream_stopped
        .load(std::sync::atomic::Ordering::Acquire);
    let live = state
        .session_request
        .read()
        .map_err(|e| e.to_string())?
        .as_ref()
        .filter(|_| !stopped)
        .map(|request| request.device.clone());
    let (normalized, matching_capabilities) = {
        let catalog = state.device_catalog.read().map_err(|e| e.to_string())?;
        let capabilities = state
            .device_capabilities
            .read()
            .map_err(|e| e.to_string())?;
        let normalized = validate_session_request(
            &catalog,
            capabilities.as_ref().filter(|_| !engine_checks),
            &request,
            live.as_ref(),
        )?;
        let matching = capabilities
            .as_ref()
            .filter(|caps| capabilities_describe(&catalog.descriptors, caps, &normalized))
            .cloned();
        (normalized, matching)
    };
    let accepted = ApplyAudioSessionRequest {
        device: normalized,
        capability_revision: request.capability_revision,
        graph: request.graph,
    };
    // V19 uses the freshest changed-only Remote snapshot immediately before
    // the session reaches the authorization/native queue chokepoint. The UI
    // performs the same check for instant copy, but this gate is authoritative.
    let voicemeeter_observation = state
        .voicemeeter_observation
        .read()
        .map_err(|e| e.to_string())?
        .clone();
    if !keeps_format {
        validate_voicemeeter_rate_preflight(
            &accepted.device,
            matching_capabilities.as_ref(),
            voicemeeter_observation.as_ref(),
        )?;
    }
    let midi_binding_generation = state::apply_authorized_session(
        state,
        license,
        accepted,
        matching_capabilities.as_ref(),
        preserve_plugin_instances,
        true,
        cancelled,
    )
    .await?
    .ok_or_else(|| "MIDI binding publication generation was not reserved".to_owned())?;
    midi_control::publish_validated_if_current(
        state,
        midi_binding_generation,
        &validated_bindings,
    )?;
    Ok(())
}

/// V19: a recognized Insert session may only request the live VoiceMeeter A1
/// rate. Missing/unavailable Remote data retains the documented native-open
/// fallback; it must never create a hard VoiceMeeter dependency.
pub(crate) fn validate_voicemeeter_rate_preflight(
    device: &AudioDeviceConfig,
    capabilities: Option<&DeviceCapabilities>,
    observation: Option<&VoiceMeeterObservation>,
) -> Result<(), String> {
    let Some(capabilities) = capabilities.filter(|caps| caps.vm_profile.is_some()) else {
        return Ok(());
    };
    let Some(observation) = observation.filter(|observation| {
        observation.status == audio_config::VmObservability::Connected
            && observation.option_sample_rate_hz > 0
    }) else {
        return Ok(());
    };
    let Some(device_rate_hz) = device
        .sample_rate_hz
        .or(capabilities.default_sample_rate_hz)
    else {
        return Ok(());
    };
    let Some(vm_rate_hz) = observation.a1_sample_rate_hz else {
        return Ok(());
    };
    if vm_rate_hz != device_rate_hz {
        return Err(structured_error(
            audio_config::codes::V19,
            voicemeeter_rate_mismatch_message(vm_rate_hz, device_rate_hz),
        ));
    }
    Ok(())
}

/// Shared probe gate: descriptor structure (V2/V3/V4 via
/// `validate_descriptor_for_apply`) plus catalog freshness — the descriptor
/// must be an exact row of the cached catalog, else it predates a rescan and
/// the caller must retry against the refreshed catalog (V27).
pub(crate) fn validate_probe_request(
    catalog: &DeviceCatalogCache,
    descriptor: &DeviceDescriptor,
) -> Result<(), String> {
    // Such a row has both directions, so V3 would say the wrong thing about it.
    if descriptor.unavailable_reason == Some(audio_config::UnavailableReason::VirtualCableLoop) {
        return Err(structured_error(
            VIRTUAL_CABLE_LOOP,
            messages::VIRTUAL_CABLE_LOOP,
        ));
    }
    audio_config::validate_descriptor_for_apply(descriptor).map_err(ipc_validation_error)?;
    if !catalog.descriptors.iter().any(|d| d == descriptor) {
        return Err(structured_error(audio_config::codes::V27, messages::V27));
    }
    Ok(())
}

/// The catalog id a config would resolve to, recomputed from its identity
/// fields (spec §5.1): split backends hash endpoint/container IDs, ASIO
/// hashes the exact driver name carried in `display_name`.
pub(crate) fn session_catalog_id(device: &AudioDeviceConfig) -> String {
    match device.backend {
        DeviceBackend::Asio => audio_config::asio_catalog_id(&device.display_name),
        backend => audio_config::split_catalog_id(
            backend,
            &device.juce_type_name,
            device.input_endpoint_id.as_deref().unwrap_or(""),
            device.output_endpoint_id.as_deref().unwrap_or(""),
            device.container_id.as_deref().unwrap_or(""),
        ),
    }
}

/// V28 identity match: endpoint/container IDs for split backends, the exact
/// driver name for ASIO. Display names never establish split-backend
/// identity (spec §3.1). Shared Windows Audio endpoints still match after
/// Windows groups them differently.
pub(crate) fn descriptor_matches_config(
    descriptor: &DeviceDescriptor,
    device: &AudioDeviceConfig,
) -> bool {
    descriptor_is_exact(descriptor, device)
        || device
            .shared_route()
            .is_some_and(|route| descriptor.shared_route() == Some(route))
}

/// The current catalog row for a config. Its container can differ from the
/// config's, see [`audio_config::SharedRoute`]. An ambiguous match needs a
/// deliberate choice by the user.
pub(crate) fn resolve_descriptor<'a>(
    rows: &'a [DeviceDescriptor],
    device: &AudioDeviceConfig,
) -> Option<&'a DeviceDescriptor> {
    let exact = rows.iter().find(|row| descriptor_is_exact(row, device));
    if exact.is_some_and(|row| row.duplex) {
        return exact;
    }
    let mut regrouped = rows
        .iter()
        .filter(|row| row.duplex && descriptor_matches_config(row, device));
    match (regrouped.next(), regrouped.next()) {
        (Some(row), None) => Some(row),
        _ => exact,
    }
}

/// Whether a probe describes this config's endpoints as they open today.
pub(crate) fn capabilities_describe(
    rows: &[DeviceDescriptor],
    caps: &DeviceCapabilities,
    device: &AudioDeviceConfig,
) -> bool {
    caps.catalog_id == session_catalog_id(device)
        || resolve_descriptor(rows, device).is_some_and(|row| row.catalog_id == caps.catalog_id)
}

/// Only the recovery policy may change without re-negotiating the stream.
pub(crate) fn same_stream(current: &AudioDeviceConfig, next: &AudioDeviceConfig) -> bool {
    if current.auto_reconnect == next.auto_reconnect {
        return current == next;
    }
    let mut updated = current.clone();
    updated.auto_reconnect = next.auto_reconnect;
    &updated == next
}

fn descriptor_is_exact(descriptor: &DeviceDescriptor, device: &AudioDeviceConfig) -> bool {
    if descriptor.backend != device.backend || descriptor.juce_type_name != device.juce_type_name {
        return false;
    }
    match device.backend {
        DeviceBackend::Asio => descriptor.display_name == device.display_name,
        _ => {
            descriptor.input_endpoint_id == device.input_endpoint_id
                && descriptor.output_endpoint_id == device.output_endpoint_id
                && descriptor.container_id == device.container_id
        }
    }
}

/// The Phase 1 apply gate behind [`apply_scoped_session`], factored out of the
/// Tauri command so the validation matrix is testable without an app handle.
/// Returns the normalized config ready to enqueue.
///
/// `live` is the committed device of the open session. When Windows regroups
/// its endpoints, an edit keeps the stream open as it was started. Opening a
/// device always needs the container of the current row, so that a stale
/// config is reviewed against a fresh probe first.
///
/// An edit of that same stream, as marked by [`mark_scope`], does not need its
/// format to be on offer (V20). Recovery may have had to choose another one.
pub(crate) fn validate_session_request(
    catalog: &DeviceCatalogCache,
    capabilities: Option<&DeviceCapabilities>,
    request: &ApplyAudioSessionRequest,
    live: Option<&AudioDeviceConfig>,
) -> Result<AudioDeviceConfig, String> {
    let mut device = request.device.clone();
    audio_config::normalize_audio_device_config(&mut device);

    // V2 (structure) + V4 (split container identity).
    audio_config::validate_config_for_apply(&device).map_err(ipc_validation_error)?;

    let catalog_id = session_catalog_id(&device);
    // Capabilities only gate the device they were probed for.
    let caps =
        capabilities.filter(|caps| capabilities_describe(&catalog.descriptors, caps, &device));

    // V27: the preflight revision must still match the cached capabilities.
    if let (Some(revision), Some(caps)) = (request.capability_revision, caps) {
        if revision != caps.capability_revision {
            return Err(structured_error(audio_config::codes::V27, messages::V27));
        }
    }

    // Before V28 and V3, whatever group these endpoints were saved with: they are
    // there, and to look for them again would not help.
    if audio_config::is_virtual_cable_loop(
        &catalog.descriptors,
        device.input_endpoint_id.as_deref(),
        device.output_endpoint_id.as_deref(),
    ) {
        return Err(structured_error(
            VIRTUAL_CABLE_LOOP,
            messages::VIRTUAL_CABLE_LOOP,
        ));
    }

    // V28: the identity must still resolve in the cached catalog.
    let resolved = resolve_descriptor(&catalog.descriptors, &device).ok_or_else(|| {
        structured_error(
            audio_config::codes::V28,
            format!(
                "Saved device \"{}\" is not available. Reconnect it or choose a replacement; bindings were not changed.",
                device.display_name
            ),
        )
    })?;

    // V3: a resolved row that has degraded to directional cannot be applied.
    if !resolved.duplex {
        return Err(structured_error(audio_config::codes::V3, messages::V3));
    }

    // V27: Windows grouped these endpoints differently since they were chosen.
    // Only the stream that is already open may go on. It, and any edit of an
    // open stream, may do so only while a newer probe still reports the channels
    // it was opened with.
    let retained = live.is_some_and(|open| same_stream(open, &device));
    let edits_open_stream =
        retained && request.graph.get(APPLY_SCOPE).and_then(|v| v.as_str()) == Some(GRAPH_SCOPE);
    let regrouped = !descriptor_is_exact(resolved, &device);
    let moved = caps.is_some_and(|caps| {
        device
            .last_layout_fingerprint
            .as_ref()
            .is_some_and(|layout| *layout != caps.layout_fingerprint)
    });
    if (regrouped && !retained) || ((regrouped || edits_open_stream) && moved) {
        return Err(structured_error(audio_config::codes::V27, messages::V27));
    }

    // V5 (channel bounds) + V20 (rate/buffer acceptance), from the cached
    // capabilities when a probe has run. The probe is advisory (spec §3.2);
    // without capabilities these checks defer to native open revalidation.
    if let Some(caps) = caps {
        let inputs = caps.input_channel_names.len();
        let outputs = caps.output_channel_names.len();
        if inputs == 0
            || outputs == 0
            || inputs > MAX_DEVICE_CHANNELS_PER_DIRECTION
            || outputs > MAX_DEVICE_CHANNELS_PER_DIRECTION
        {
            return Err(structured_error(audio_config::codes::V5, messages::V5));
        }
        // A regrouped row lists the formats for its own kind of stream. The
        // open one has already negotiated its format, and an edit keeps it.
        let negotiated = edits_open_stream || caps.catalog_id != catalog_id;
        let rate_ok = negotiated
            || device
                .sample_rate_hz
                .iter()
                .all(|rate| caps.sample_rates_hz.contains(rate));
        let buffer_ok = negotiated
            || device
                .buffer_size_samples
                .iter()
                .all(|buffer| caps.buffer_sizes_samples.contains(buffer));
        if !rate_ok || !buffer_ok {
            return Err(structured_error(
                audio_config::codes::V20,
                format!(
                    "The device did not accept {} Hz / {} samples. Choose an advertised format or use Device Default.",
                    device
                        .sample_rate_hz
                        .map_or_else(|| "Device Default".to_string(), |rate| rate.to_string()),
                    device
                        .buffer_size_samples
                        .map_or_else(|| "Device Default".to_string(), |buffer| buffer.to_string()),
                ),
            ));
        }
    }

    Ok(device)
}

/// Stops and closes the active audio device.
pub fn close_device(state: &EngineState) -> Result<(), String> {
    state::enqueue_engine_command(state, cmd_kind::CLOSE_DEVICE, String::new())
}

/// Requests the parameters for a specific plugin node. The payload is emitted
/// asynchronously as EVENT_PLUGIN_PARAMS (kind 13).
///
/// `hydrate_param_ids` is optional: when provided, those parameter IDs receive
/// expensive detail work (discrete options, taper probes, plain text) in
/// addition to the curated top-N. Tauri JS callers pass `hydrateParamIds`
/// (camelCase is mapped to the snake_case argument automatically). Hydration
/// callers also pass the complete `pluginGeneration` / `catalogRevision`
/// identity learned from the catalog snapshot; base requests may omit both.
/// Frontend catalog requests pass a canonical decimal `requestToken`, forwarded
/// as `request_token`; it remains optional for native and older callers.
const MAX_PLUGIN_PARAM_NODE_ID_BYTES: usize = 128;
const MAX_PLUGIN_PARAM_HYDRATE_IDS: usize = 128;

fn validate_plugin_param_node_id(node_id: &str) -> Result<(), String> {
    if node_id.is_empty() {
        return Err("get_plugin_params: node_id must not be empty".to_string());
    }
    // String::len is the UTF-8 byte length, matching native kNodeIdBytes.
    if node_id.len() > MAX_PLUGIN_PARAM_NODE_ID_BYTES {
        return Err("get_plugin_params: node_id exceeds 128 UTF-8 bytes".to_string());
    }
    Ok(())
}

fn validate_plugin_param_hydrate_ids(ids: Option<&[u32]>) -> Result<(), String> {
    if ids.is_some_and(|values| values.len() > MAX_PLUGIN_PARAM_HYDRATE_IDS) {
        return Err("get_plugin_params: hydrate_param_ids exceeds 128 entries".to_string());
    }
    Ok(())
}

fn validate_plugin_param_request_token(request_token: Option<&str>) -> Result<(), String> {
    let Some(token) = request_token else {
        // Optional for native/older callers; the frontend catalog coordinator
        // supplies it for the pre-identity lifecycle guard.
        return Ok(());
    };
    let parsed = token
        .parse::<u64>()
        .map_err(|_| "get_plugin_params: request_token must be a decimal u64 string".to_string())?;
    if parsed == 0 || token != parsed.to_string() {
        return Err(
            "get_plugin_params: request_token must be a canonical non-zero decimal u64 string"
                .to_string(),
        );
    }
    Ok(())
}

fn validate_plugin_param_identity(
    plugin_generation: Option<&str>,
    catalog_revision: Option<u64>,
    has_hydration: bool,
) -> Result<(), String> {
    match (plugin_generation, catalog_revision) {
        (None, None) if has_hydration => Err(
            "get_plugin_params: hydration requires plugin_generation and catalog_revision"
                .to_string(),
        ),
        (None, None) => Ok(()),
        (Some(generation), Some(revision)) => {
            let parsed = generation.parse::<u64>().map_err(|_| {
                "get_plugin_params: plugin_generation must be a decimal u64 string".to_string()
            })?;
            if parsed == 0 || generation != parsed.to_string() {
                return Err(
                    "get_plugin_params: plugin_generation must be a canonical non-zero decimal u64 string"
                        .to_string(),
                );
            }
            if revision == 0 {
                return Err(
                    "get_plugin_params: catalog_revision must be greater than zero".to_string(),
                );
            }
            Ok(())
        }
        _ => Err(
            "get_plugin_params: plugin_generation and catalog_revision must be provided together"
                .to_string(),
        ),
    }
}

#[derive(serde::Serialize)]
struct PluginParamsRequestPayload<'a> {
    node_id: &'a str,
    hydrate_param_ids: &'a [u32],
    #[serde(skip_serializing_if = "Option::is_none")]
    request_token: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_generation: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    catalog_revision: Option<u64>,
}

fn plugin_params_request_payload(
    node_id: &str,
    hydrate_param_ids: Option<&[u32]>,
    request_token: Option<&str>,
    plugin_generation: Option<&str>,
    catalog_revision: Option<u64>,
) -> Result<String, String> {
    validate_plugin_param_node_id(node_id)?;
    validate_plugin_param_hydrate_ids(hydrate_param_ids)?;
    validate_plugin_param_request_token(request_token)?;
    let hydrate_param_ids = hydrate_param_ids.unwrap_or_default();
    validate_plugin_param_identity(
        plugin_generation,
        catalog_revision,
        !hydrate_param_ids.is_empty(),
    )?;
    serde_json::to_string(&PluginParamsRequestPayload {
        node_id,
        hydrate_param_ids,
        request_token,
        plugin_generation,
        catalog_revision,
    })
    .map_err(|error| error.to_string())
}

pub fn get_plugin_params(
    node_id: String,
    hydrate_param_ids: Option<Vec<u32>>,
    request_token: Option<String>,
    plugin_generation: Option<String>,
    catalog_revision: Option<u64>,
    state: &EngineState,
) -> Result<(), String> {
    let payload = plugin_params_request_payload(
        &node_id,
        hydrate_param_ids.as_deref(),
        request_token.as_deref(),
        plugin_generation.as_deref(),
        catalog_revision,
    )?;
    state::enqueue_engine_command(state, cmd_kind::GET_PLUGIN_PARAMS, payload)
}

/// Changes the normalized value of a specific parameter on a plugin node.
pub fn set_param(
    node_id: String,
    param_id: u32,
    value_norm: f64,
    state: &EngineState,
) -> Result<(), String> {
    let payload = serde_json::json!({
        "node_id": node_id,
        "param_id": param_id,
        "value_norm": value_norm
    })
    .to_string();
    state::enqueue_engine_command(state, cmd_kind::SET_PARAM, payload)
}

/// Enqueues editor creation/focus on the independent JUCE message thread.
pub async fn open_plugin_editor(
    node_id: String,
    plugin_name: String,
    state: &EngineState,
) -> Result<(), String> {
    if node_id.is_empty() || node_id.len() > 128 || node_id.chars().any(char::is_control) {
        return Err("invalid plugin node id".to_string());
    }
    if plugin_name.len() > 1024 || plugin_name.chars().any(char::is_control) {
        return Err("invalid plugin name".to_string());
    }
    let payload = serde_json::json!({ "node_id": node_id, "plugin_name": plugin_name }).to_string();
    state::enqueue_engine_command(state, cmd_kind::OPEN_PLUGIN_EDITOR, payload)
}

/// Open and close are ordered by the engine queue, including a pending open.
pub fn close_plugin_editor(node_id: String, state: &EngineState) -> Result<(), String> {
    state::enqueue_engine_command(state, cmd_kind::CLOSE_PLUGIN_EDITOR, node_id)
}

/// Explicit same-format per-slot recovery. This is the only path allowed to
/// capture state, close an editor, and replace a hosted graph instance.
pub async fn reload_plugin(node_id: String, state: &EngineState) -> Result<(), String> {
    let node_id = node_id.trim();
    if node_id.is_empty() || node_id.len() > 128 || node_id.chars().any(char::is_control) {
        return Err("invalid plugin node id".to_string());
    }
    let committed = state
        .session_request
        .read()
        .map_err(|error| error.to_string())?
        .clone()
        .ok_or_else(|| "no committed audio session is available for plug-in reload".to_string())?;
    let capabilities = {
        let catalog = state
            .device_catalog
            .read()
            .map_err(|error| error.to_string())?;
        state
            .device_capabilities
            .read()
            .map_err(|error| error.to_string())?
            .as_ref()
            .filter(|caps| capabilities_describe(&catalog.descriptors, caps, &committed.device))
            .cloned()
    };
    let spec = plugin_probe::probe_spec_for_node(&committed, node_id, capabilities.as_ref())?;
    state.plugin_probe.preflight(vec![spec]).await?;
    state::enqueue_engine_command(state, cmd_kind::RELOAD_PLUGIN, node_id.to_string())
}

pub async fn list_plugin_quarantine(
    state: &EngineState,
) -> Result<Vec<PluginQuarantineRecord>, String> {
    let probe = state.plugin_probe.clone();
    crate::runtime::spawn_blocking(move || probe.list_quarantine())
        .await
        .map_err(|error| format!("plug-in quarantine task failed: {error}"))?
}

pub async fn set_plugin_quarantine(path: String, state: &EngineState) -> Result<(), String> {
    let probe = state.plugin_probe.clone();
    crate::runtime::spawn_blocking(move || probe.set_manual_quarantine(path))
        .await
        .map_err(|error| format!("plug-in quarantine task failed: {error}"))?
}

pub async fn clear_plugin_quarantine(path: String, state: &EngineState) -> Result<(), String> {
    let probe = state.plugin_probe.clone();
    crate::runtime::spawn_blocking(move || probe.clear_quarantine(path))
        .await
        .map_err(|error| format!("plug-in quarantine task failed: {error}"))?
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    // ---- General Device I/O (Phase 1) ----

    pub(crate) const TEST_DRIVER: &str = "Voicemeeter Potato Insert Virtual ASIO";

    pub(crate) fn asio_descriptor(name: &str) -> DeviceDescriptor {
        DeviceDescriptor {
            catalog_id: audio_config::asio_catalog_id(name),
            backend: DeviceBackend::Asio,
            juce_type_name: "ASIO".to_string(),
            display_name: name.to_string(),
            input_endpoint_id: None,
            output_endpoint_id: None,
            container_id: None,
            input_endpoint_name: Some(name.to_string()),
            output_endpoint_name: Some(name.to_string()),
            input_direct_sound_guid: None,
            output_direct_sound_guid: None,
            input_virtual_cable: false,
            output_virtual_cable: false,
            duplex: true,
            unavailable_reason: None,
        }
    }

    pub(crate) fn split_descriptor(backend: DeviceBackend) -> DeviceDescriptor {
        let input_id = "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}";
        let output_id = "{0.0.1.00000000}.{22222222-2222-2222-2222-222222222222}";
        let container = "{33333333-3333-3333-3333-333333333333}";
        DeviceDescriptor {
            catalog_id: audio_config::split_catalog_id(
                backend,
                backend.juce_type_name(),
                input_id,
                output_id,
                container,
            ),
            backend,
            juce_type_name: backend.juce_type_name().to_string(),
            display_name: "Speakers (USB Audio Device)".to_string(),
            input_endpoint_id: Some(input_id.to_string()),
            output_endpoint_id: Some(output_id.to_string()),
            container_id: Some(container.to_string()),
            input_endpoint_name: Some("Microphone (USB Audio Device)".to_string()),
            output_endpoint_name: Some("Speakers (USB Audio Device)".to_string()),
            input_direct_sound_guid: None,
            output_direct_sound_guid: None,
            input_virtual_cable: false,
            output_virtual_cable: false,
            duplex: true,
            unavailable_reason: None,
        }
    }

    pub(crate) fn config_from(descriptor: &DeviceDescriptor) -> AudioDeviceConfig {
        AudioDeviceConfig {
            backend: descriptor.backend,
            juce_type_name: descriptor.juce_type_name.clone(),
            display_name: descriptor.display_name.clone(),
            input_endpoint_id: descriptor.input_endpoint_id.clone(),
            output_endpoint_id: descriptor.output_endpoint_id.clone(),
            container_id: descriptor.container_id.clone(),
            input_endpoint_name: descriptor.input_endpoint_name.clone(),
            output_endpoint_name: descriptor.output_endpoint_name.clone(),
            sample_rate_hz: Some(48_000),
            buffer_size_samples: Some(256),
            auto_reconnect: true,
            last_layout_fingerprint: None,
            latency_profile: None,
        }
    }

    fn catalog_with(descriptors: Vec<DeviceDescriptor>) -> DeviceCatalogCache {
        DeviceCatalogCache {
            revision: 1,
            descriptors,
        }
    }

    fn capabilities_for(descriptor: &DeviceDescriptor, revision: u64) -> DeviceCapabilities {
        DeviceCapabilities {
            catalog_id: descriptor.catalog_id.clone(),
            capability_revision: revision,
            input_channel_names: vec!["In 1".to_string(), "In 2".to_string()],
            output_channel_names: vec!["Out 1".to_string(), "Out 2".to_string()],
            sample_rates_hz: vec![44_100, 48_000],
            buffer_sizes_samples: vec![128, 256],
            default_sample_rate_hz: Some(48_000),
            default_buffer_size_samples: Some(256),
            has_control_panel: true,
            vm_profile: None,
            vm_observability: audio_config::VmObservability::Unavailable,
            layout_fingerprint: "sha256:fp".to_string(),
        }
    }

    /// Parse a structured IPC error back into its pinned `{code, message}`
    /// shape (spec §4.2 item 8).
    pub(crate) fn error_parts(error: &str) -> (String, String) {
        let value: serde_json::Value =
            serde_json::from_str(error).expect("structured errors are JSON");
        (
            value["code"].as_str().expect("code").to_string(),
            value["message"].as_str().expect("message").to_string(),
        )
    }

    #[test]
    fn structured_errors_carry_stable_codes_and_exact_section6_copy() {
        let error = structured_error(audio_config::codes::V27, messages::V27);
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V27");
        assert_eq!(
            message,
            "The device layout changed while configuring it. Review the refreshed channel list and try again."
        );
        // Validator detail maps onto the exact §6 copy for pinned codes.
        let v2 = ipc_validation_error(audio_config::ValidationError::new(
            audio_config::codes::V2,
            "internal detail",
        ));
        let (code, message) = error_parts(&v2);
        assert_eq!(code, "V2");
        assert_eq!(
            message,
            "This audio device type is not supported. Choose ASIO, Windows Audio, or DirectSound."
        );
    }

    #[test]
    fn apply_rejects_an_unknown_backend_type_name_v2() {
        let descriptor = asio_descriptor(TEST_DRIVER);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let mut device = config_from(&descriptor);
        device.juce_type_name = "Kernel Streaming".to_string();
        let request = ApplyAudioSessionRequest {
            device,
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        let error = validate_session_request(&catalog, None, &request, None).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V2");
    }

    #[test]
    fn apply_rejects_a_split_container_mismatch_v4() {
        let descriptor = split_descriptor(DeviceBackend::WasapiShared);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let mut device = config_from(&descriptor);
        device.container_id = Some("{different-container}".to_string());
        let request = ApplyAudioSessionRequest {
            device,
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        // The config itself carries endpoint/container IDs, so a mismatched
        // pair fails the V4 structural gate before catalog resolution.
        let mut bad = request.clone();
        bad.device.container_id = None;
        let error = validate_session_request(&catalog, None, &bad, None).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V4");

        // The same shared endpoints in another group need a fresh review.
        let error = validate_session_request(&catalog, None, &request, None).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V27");

        // Everywhere else a non-matching container resolves to nothing → V28.
        for backend in [
            DeviceBackend::WasapiLowLatency,
            DeviceBackend::WasapiExclusive,
            DeviceBackend::DirectSound,
        ] {
            let descriptor = split_descriptor(backend);
            let catalog = catalog_with(vec![descriptor.clone()]);
            let mut request = request.clone();
            request.device = config_from(&descriptor);
            request.device.container_id = Some("{different-container}".to_string());
            let open = request.device.clone();
            for live in [None, Some(&open)] {
                let error = validate_session_request(&catalog, None, &request, live).unwrap_err();
                let (code, _) = error_parts(&error);
                assert_eq!(code, "V28");
            }
        }
    }

    /// The same endpoints as a matched pair, then as an independent route.
    fn both_groupings() -> [DeviceDescriptor; 2] {
        let paired = split_descriptor(DeviceBackend::WasapiShared);
        let mut independent = paired.clone();
        independent.container_id = Some(audio_config::independent_route_container_id(
            paired.input_endpoint_id.as_deref().unwrap(),
            paired.output_endpoint_id.as_deref().unwrap(),
        ));
        independent.display_name = "Microphone + Speakers".to_string();
        independent.catalog_id = audio_config::descriptor_catalog_id(&independent);
        [paired, independent]
    }

    #[test]
    fn a_regrouped_live_stream_accepts_edits_as_it_was_opened() {
        let [paired, independent] = both_groupings();
        for (before, now) in [(&paired, &independent), (&independent, &paired)] {
            let catalog = catalog_with(vec![now.clone()]);
            let mut caps = capabilities_for(now, 9);
            let mut open = config_from(before);
            open.last_layout_fingerprint = Some(caps.layout_fingerprint.clone());
            // Advertised for the old kind of stream only.
            open.buffer_size_samples = Some(480);
            let mut request = ApplyAudioSessionRequest {
                device: open.clone(),
                capability_revision: None,
                graph: serde_json::json!({}),
            };
            request.device.auto_reconnect = false;
            for caps in [None, Some(&caps)] {
                let device = validate_session_request(&catalog, caps, &request, Some(&open))
                    .expect("the open stream is unchanged");
                // Native keeps the stream only if its identity is untouched.
                assert_eq!(device, request.device);
            }

            // Opening the device, or any other change to it, needs the current row.
            for change in 0..4 {
                let mut request = request.clone();
                let live = (change > 0).then_some(&open);
                match change {
                    1 => request.device.sample_rate_hz = Some(44_100),
                    2 => request.device.buffer_size_samples = Some(256),
                    3 => request.device.display_name = "Renamed".to_string(),
                    _ => {}
                }
                let error =
                    validate_session_request(&catalog, Some(&caps), &request, live).unwrap_err();
                assert_eq!(error_parts(&error).0, "V27");
            }

            // A really different layout is never edited blind.
            caps.layout_fingerprint = "sha256:moved".to_string();
            let error =
                validate_session_request(&catalog, Some(&caps), &request, Some(&open)).unwrap_err();
            assert_eq!(error_parts(&error).0, "V27");
            caps.layout_fingerprint = open.last_layout_fingerprint.clone().unwrap();
            caps.output_channel_names.clear();
            let error =
                validate_session_request(&catalog, Some(&caps), &request, Some(&open)).unwrap_err();
            assert_eq!(error_parts(&error).0, "V5");
        }
    }

    #[test]
    fn a_regrouped_config_opens_only_as_the_probed_current_row() {
        let [paired, independent] = both_groupings();
        for (before, now) in [(&paired, &independent), (&independent, &paired)] {
            let rows = [now.clone()];
            let saved = config_from(before);
            let row = resolve_descriptor(&rows, &saved).expect("the endpoints are present");
            assert_eq!(row, now);
            assert!(capabilities_describe(
                &rows,
                &capabilities_for(now, 1),
                &saved
            ));

            let mut request = ApplyAudioSessionRequest {
                device: config_from(row),
                capability_revision: Some(4),
                graph: serde_json::json!({}),
            };
            let catalog = catalog_with(rows.to_vec());
            let caps = capabilities_for(now, 4);
            validate_session_request(&catalog, Some(&caps), &request, Some(&saved))
                .expect("an explicit switch to the current row");
            request.device.buffer_size_samples = Some(480);
            let error = validate_session_request(&catalog, Some(&caps), &request, Some(&saved))
                .unwrap_err();
            assert_eq!(error_parts(&error).0, "V20");
        }
    }

    #[test]
    fn regrouping_never_matches_other_endpoints_or_an_ambiguous_row() {
        let [paired, independent] = both_groupings();
        let saved = config_from(&paired);
        for change in 0..5 {
            let mut row = independent.clone();
            match change {
                0 => row.input_endpoint_id = Some("other microphone".to_string()),
                1 => row.output_endpoint_id = Some("other speakers".to_string()),
                2 => row.backend = DeviceBackend::WasapiLowLatency,
                3 => row.juce_type_name = "Windows Audio (Low Latency Mode)".to_string(),
                _ => row.duplex = false,
            }
            // The label is the same in every case.
            row.display_name.clone_from(&saved.display_name);
            assert!(!descriptor_matches_config(&row, &saved));
            assert!(resolve_descriptor(&[row], &saved).is_none());
        }
        let mut third = independent.clone();
        third.container_id = Some("{44444444-4444-4444-4444-444444444444}".to_string());
        assert!(resolve_descriptor(&[independent.clone(), third.clone()], &saved).is_none());
        let rows = [independent, third, paired.clone()];
        assert_eq!(resolve_descriptor(&rows, &saved), Some(&paired));
    }

    #[test]
    fn apply_rejects_a_stale_capability_revision_v27() {
        let descriptor = asio_descriptor(TEST_DRIVER);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let capabilities = capabilities_for(&descriptor, 2);
        let request = ApplyAudioSessionRequest {
            device: config_from(&descriptor),
            capability_revision: Some(1),
            graph: serde_json::json!({}),
        };
        let error =
            validate_session_request(&catalog, Some(&capabilities), &request, None).unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V27");
        assert_eq!(message, messages::V27);

        // The matching revision passes the V27 gate.
        let request = ApplyAudioSessionRequest {
            capability_revision: Some(2),
            ..request
        };
        validate_session_request(&catalog, Some(&capabilities), &request, None)
            .expect("matching revision applies");
    }

    #[test]
    fn apply_rejects_an_unresolved_identity_v28() {
        let catalog = catalog_with(vec![asio_descriptor(TEST_DRIVER)]);
        // A driver that is not in the catalog at all.
        let request = ApplyAudioSessionRequest {
            device: config_from(&asio_descriptor("Some Other Driver")),
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        let error = validate_session_request(&catalog, None, &request, None).unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V28");
        assert_eq!(
            message,
            "Saved device \"Some Other Driver\" is not available. Reconnect it or choose a replacement; bindings were not changed."
        );
    }

    #[test]
    fn apply_never_uses_display_names_for_split_identity_v28() {
        let descriptor = split_descriptor(DeviceBackend::WasapiShared);
        let catalog = catalog_with(vec![descriptor.clone()]);
        // Same display name, different endpoint IDs: identity does not resolve.
        let mut device = config_from(&descriptor);
        device.input_endpoint_id =
            Some("{0.0.0.00000000}.{99999999-9999-9999-9999-999999999999}".to_string());
        let request = ApplyAudioSessionRequest {
            device,
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        let error = validate_session_request(&catalog, None, &request, None).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V28");

        // Same endpoint identity under a renamed display name DOES resolve
        // (a friendly-name change is not identity loss, spec §6 V28).
        let mut device = config_from(&descriptor);
        device.display_name = "Renamed By Windows".to_string();
        let request = ApplyAudioSessionRequest {
            device,
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        validate_session_request(&catalog, None, &request, None)
            .expect("endpoint identity resolves");
    }

    #[test]
    fn apply_rejects_a_directional_catalog_row_v3() {
        let mut descriptor = asio_descriptor(TEST_DRIVER);
        descriptor.duplex = false;
        descriptor.unavailable_reason = Some(audio_config::UnavailableReason::CaptureOnly);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let request = ApplyAudioSessionRequest {
            device: config_from(&descriptor),
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        let error = validate_session_request(&catalog, None, &request, None).unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V3");
        assert_eq!(message, messages::V3);
    }

    /// Settings from before the two ends were known to be one device hold them as
    /// a matched pair, and later ones as two devices, in any Windows system.
    #[test]
    fn apply_rejects_a_loop_through_a_virtual_cable_however_it_was_saved() {
        let paired = split_descriptor(DeviceBackend::WasapiShared);
        let [input, output] = [&paired.input_endpoint_id, &paired.output_endpoint_id]
            .map(|id| id.as_deref().unwrap());
        let mut row = paired.clone();
        row.container_id = Some(audio_config::independent_route_container_id(input, output));
        row.catalog_id = audio_config::descriptor_catalog_id(&row);
        row.duplex = false;
        row.unavailable_reason = Some(audio_config::UnavailableReason::VirtualCableLoop);
        row.input_virtual_cable = true;
        row.output_virtual_cable = true;
        let request = |device: AudioDeviceConfig| ApplyAudioSessionRequest {
            device,
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        let refusal = |rows: &[&DeviceDescriptor], device: AudioDeviceConfig| {
            let catalog = catalog_with(rows.iter().map(|row| (*row).clone()).collect());
            let error = validate_session_request(&catalog, None, &request(device), None);
            error.map(|_| ()).map_err(|e| error_parts(&e))
        };
        let exclusive = split_descriptor(DeviceBackend::WasapiExclusive);
        let expected = (
            VIRTUAL_CABLE_LOOP.to_string(),
            messages::VIRTUAL_CABLE_LOOP.to_string(),
        );
        for saved in [&paired, &row, &exclusive] {
            let refused = refusal(&[&row], config_from(saved));
            assert_eq!(refused, Err(expected.clone()));
        }
        // The same endpoints without that row are a pair like any other.
        assert_eq!(refusal(&[&paired], config_from(&paired)), Ok(()));
        // The row itself can be neither checked nor opened, for the same reason.
        let error = validate_probe_request(&catalog_with(vec![row.clone()]), &row).unwrap_err();
        assert_eq!(error_parts(&error), expected);
    }

    #[test]
    fn apply_rejects_unsupported_channel_layouts_v5() {
        let descriptor = asio_descriptor(TEST_DRIVER);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let request = ApplyAudioSessionRequest {
            device: config_from(&descriptor),
            capability_revision: None,
            graph: serde_json::json!({}),
        };

        // Zero channels in a direction.
        let mut caps = capabilities_for(&descriptor, 1);
        caps.output_channel_names.clear();
        let error = validate_session_request(&catalog, Some(&caps), &request, None).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V5");

        // Beyond the 64-channel ceiling.
        let mut caps = capabilities_for(&descriptor, 1);
        caps.input_channel_names = (0..65).map(|i| format!("In {i}")).collect();
        let error = validate_session_request(&catalog, Some(&caps), &request, None).unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V5");
        assert_eq!(
            message,
            "The selected device does not expose a supported 1–64 channel full-duplex layout."
        );
    }

    #[test]
    fn only_this_host_says_what_a_request_is_for() {
        let request = |descriptor: &DeviceDescriptor, revision| ApplyAudioSessionRequest {
            device: config_from(descriptor),
            capability_revision: revision,
            // As if it came from a preset that was edited by hand.
            graph: serde_json::json!({ "nodes": [], "apply_scope": "device" }),
        };
        let asio = asio_descriptor(TEST_DRIVER);
        let windows = WINDOWS_BACKENDS.map(split_descriptor);
        let mut marks = vec![
            (&asio, ApplyScope::Graph, "graph"),
            (&asio, ApplyScope::Device, "device"),
        ];
        marks.extend(windows.iter().map(|row| (row, ApplyScope::Graph, "graph")));
        for (descriptor, scope, name) in marks {
            let mut marked = request(descriptor, None);
            assert_eq!(mark_scope(&mut marked, Some(scope)), Some(scope));
            assert_eq!(
                marked.graph,
                serde_json::json!({ "nodes": [], "apply_scope": name })
            );
        }
        let mut plain = vec![(&asio, None, None)];
        for descriptor in windows.iter().chain([&asio]) {
            plain.push((descriptor, Some(1), Some(ApplyScope::Graph)));
            plain.push((descriptor, Some(1), Some(ApplyScope::Device)));
        }
        for descriptor in &windows {
            plain.push((descriptor, None, None));
            // Such a route is asked for the saved format as it always was.
            plain.push((descriptor, None, Some(ApplyScope::Device)));
        }
        for (descriptor, revision, scope) in plain {
            let mut plain = request(descriptor, revision);
            assert_eq!(mark_scope(&mut plain, scope), None);
            assert_eq!(plain.graph, serde_json::json!({ "nodes": [] }));
        }
    }

    const WINDOWS_BACKENDS: [DeviceBackend; 4] = [
        DeviceBackend::WasapiShared,
        DeviceBackend::WasapiLowLatency,
        DeviceBackend::WasapiExclusive,
        DeviceBackend::DirectSound,
    ];

    /// The route is open and was saved at 48 kHz / 256. It came back from a
    /// reconnect at the only format that it offers now.
    fn recovered(row: &DeviceDescriptor) -> (AudioDeviceConfig, DeviceCapabilities) {
        let mut caps = capabilities_for(row, 7);
        caps.sample_rates_hz = vec![96_000];
        caps.buffer_sizes_samples = vec![480];
        let mut open = config_from(row);
        open.last_layout_fingerprint = Some(caps.layout_fingerprint.clone());
        (open, caps)
    }

    /// Validates the request as [`apply_scoped_session`] does for a Windows route.
    fn validate_as(
        scope: Option<ApplyScope>,
        rows: &[DeviceDescriptor],
        caps: &DeviceCapabilities,
        device: &AudioDeviceConfig,
        revision: Option<u64>,
        live: Option<&AudioDeviceConfig>,
    ) -> Result<AudioDeviceConfig, String> {
        let mut request = ApplyAudioSessionRequest {
            device: device.clone(),
            capability_revision: revision,
            graph: serde_json::json!({ "nodes": [] }),
        };
        mark_scope(&mut request, scope);
        validate_session_request(&catalog_with(rows.to_vec()), Some(caps), &request, live)
            .map_err(|error| error_parts(&error).0)
    }

    #[test]
    fn an_edit_of_a_recovered_windows_route_does_not_need_the_saved_format() {
        let [_, independent] = both_groupings();
        let mut rows = WINDOWS_BACKENDS.map(split_descriptor).to_vec();
        rows.push(independent);
        for row in &rows {
            let rows = std::slice::from_ref(row);
            let (open, caps) = recovered(row);
            let edit = Some(ApplyScope::Graph);
            // The saved format goes on to the engine, which compares it with
            // the selection of the open session.
            assert_eq!(
                validate_as(edit, rows, &caps, &open, None, Some(&open)).as_ref(),
                Ok(&open)
            );
            let mut one_time = open.clone();
            one_time.auto_reconnect = false;
            assert!(validate_as(edit, rows, &caps, &one_time, None, Some(&open)).is_ok());

            // Everything that may open the device is still checked.
            for (scope, revision) in [
                (None, None),
                (Some(ApplyScope::Device), None),
                (edit, Some(7)),
                (Some(ApplyScope::Device), Some(7)),
            ] {
                let result = validate_as(scope, rows, &caps, &open, revision, Some(&open));
                assert_eq!(result.unwrap_err(), "V20", "{scope:?} {revision:?}");
            }
        }
    }

    #[test]
    fn a_windows_edit_is_still_refused_for_another_route_or_layout() {
        let [paired, _] = both_groupings();
        let rows = [paired.clone()];
        let (open, caps) = recovered(&paired);
        let refused = |rows: &[DeviceDescriptor],
                       caps: &DeviceCapabilities,
                       device: &AudioDeviceConfig,
                       live: Option<&AudioDeviceConfig>| {
            validate_as(Some(ApplyScope::Graph), rows, caps, device, None, live).unwrap_err()
        };

        // Without the open stream to keep, this is an ordinary request.
        assert_eq!(refused(&rows, &caps, &open, None), "V20");
        for change in 0..4 {
            let mut other = open.clone();
            match change {
                0 => other.sample_rate_hz = Some(44_100),
                1 => other.buffer_size_samples = Some(128),
                2 => other.display_name = "Renamed".to_string(),
                _ => other.latency_profile = Some(audio_config::LatencyProfile::Safe),
            }
            assert_eq!(refused(&rows, &caps, &open, Some(&other)), "V20");
        }

        // The channel numbers in the patch may mean something else now.
        let mut moved = caps.clone();
        moved.layout_fingerprint = "sha256:moved".to_string();
        assert_eq!(refused(&rows, &moved, &open, Some(&open)), "V27");
        let mut silent = caps.clone();
        silent.output_channel_names.clear();
        assert_eq!(refused(&rows, &silent, &open, Some(&open)), "V5");

        // The endpoints are gone, or no longer work in both directions.
        assert_eq!(refused(&[], &caps, &open, Some(&open)), "V28");
        let mut directional = paired;
        directional.duplex = false;
        assert_eq!(refused(&[directional], &caps, &open, Some(&open)), "V3");
    }

    #[test]
    fn a_recovered_windows_route_takes_edits_up_to_the_engine() {
        let row = split_descriptor(DeviceBackend::WasapiShared);
        let (open, caps) = recovered(&row);
        let request = ApplyAudioSessionRequest {
            device: open,
            capability_revision: None,
            graph: serde_json::json!({
                "nodes": [
                    { "id": "in", "type": "input", "num_inputs": 0, "num_outputs": 2,
                      "device_binding": { "mode": "stereo", "channels": [0, 1] } },
                    { "id": "out", "type": "output", "num_inputs": 2, "num_outputs": 0,
                      "device_binding": { "mode": "stereo", "channels": [0, 1] } },
                ],
                "connections": [],
            }),
        };
        let state = detached_state();
        *state.device_catalog.write().unwrap() = catalog_with(vec![row]);
        *state.device_capabilities.write().unwrap() = Some(caps);
        *state.session_request.write().unwrap() = Some(std::sync::Arc::new(request.clone()));
        let license = AppLicenseState {
            state: Default::default(),
            license_path: Default::default(),
        };
        let apply = |scope| {
            crate::runtime::block_on(apply_scoped_session(
                request.clone(),
                Some(scope),
                &state,
                &license,
                true,
                None,
            ))
            .unwrap_err()
        };
        // This state has no engine, so its queue is as far as a request can get.
        assert!(apply(ApplyScope::Graph).contains("engine not initialized"));
        assert_eq!(error_parts(&apply(ApplyScope::Device)).0, "V20");
    }

    /// The request of a stopped session is kept, but there is no stream left that a
    /// route could go on with after Windows has grouped its endpoints differently.
    #[test]
    fn a_route_that_was_regrouped_after_a_stop_is_reviewed_before_it_starts() {
        let [paired, independent] = both_groupings();
        for (before, now) in [(&paired, &independent), (&independent, &paired)] {
            let caps = capabilities_for(now, 9);
            let mut open = config_from(before);
            open.last_layout_fingerprint = Some(caps.layout_fingerprint.clone());
            let request = ApplyAudioSessionRequest {
                device: open,
                capability_revision: None,
                graph: serde_json::json!({ "nodes": [], "connections": [] }),
            };
            let state = detached_state();
            *state.device_catalog.write().unwrap() = catalog_with(vec![now.clone()]);
            *state.device_capabilities.write().unwrap() = Some(caps);
            *state.session_request.write().unwrap() = Some(std::sync::Arc::new(request.clone()));
            let license = AppLicenseState {
                state: Default::default(),
                license_path: Default::default(),
            };
            let apply = || {
                // As the earlier app does it, which does not say what for.
                let request = apply_audio_session(request.clone(), &state, &license, true, None);
                crate::runtime::block_on(request).unwrap_err()
            };
            let reviewed = |error: &str| error.contains(messages::V27);
            assert!(!reviewed(&apply()), "{}", apply());
            state
                .stream_stopped
                .store(true, std::sync::atomic::Ordering::Release);
            assert!(reviewed(&apply()), "{}", apply());
        }
    }

    fn detached_state() -> EngineState {
        EngineState {
            engine: std::sync::Mutex::new(cxx::UniquePtr::null()),
            plugin_probe: plugin_probe::PluginProbeState::allow_all_for_tests(),
            presets_dir: Default::default(),
            pending_graph_request: Default::default(),
            event_pump: Default::default(),
            open_editors: Default::default(),
            lifecycle: std::sync::Arc::new(state::ApplicationLifecycle::new(false)),
            device_catalog: Default::default(),
            midi_input_catalog: Default::default(),
            active_midi_learn_token: Default::default(),
            latest_midi_learn_token: Default::default(),
            completed_midi_learn_token: Default::default(),
            midi_binding_publish_gate: Default::default(),
            latest_midi_binding_generation: Default::default(),
            device_capabilities: Default::default(),
            voicemeeter_observation: Default::default(),
            session_request: Default::default(),
            stream_stopped: Default::default(),
            next_command_id: std::sync::atomic::AtomicU64::new(1),
            latest_apply_intent: Default::default(),
            apply_intent_gate: Default::default(),
            next_capture_token: std::sync::atomic::AtomicU64::new(1),
            pending_applies: Default::default(),
        }
    }

    #[test]
    fn apply_rejects_unadvertised_rate_or_buffer_v20() {
        let descriptor = asio_descriptor(TEST_DRIVER);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let caps = capabilities_for(&descriptor, 1); // rates 44100/48000, buffers 128/256

        let mut request = ApplyAudioSessionRequest {
            device: config_from(&descriptor),
            capability_revision: Some(1),
            graph: serde_json::json!({}),
        };
        request.device.sample_rate_hz = Some(96_000);
        let error = validate_session_request(&catalog, Some(&caps), &request, None).unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V20");
        assert_eq!(
            message,
            "The device did not accept 96000 Hz / 256 samples. Choose an advertised format or use Device Default."
        );

        request.device.sample_rate_hz = Some(48_000);
        request.device.buffer_size_samples = Some(1024);
        let error = validate_session_request(&catalog, Some(&caps), &request, None).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V20");
    }

    #[test]
    fn insert_apply_rejects_a_live_a1_rate_mismatch_v19() {
        let descriptor = asio_descriptor(TEST_DRIVER);
        let mut caps = capabilities_for(&descriptor, 1);
        caps.vm_profile = Some(audio_config::VmProfile::PotatoInsert);
        caps.vm_observability = audio_config::VmObservability::Connected;

        let mut device = config_from(&descriptor);
        device.sample_rate_hz = Some(44_100);
        let observation = VoiceMeeterObservation {
            status: audio_config::VmObservability::Connected,
            voicemeeter_type: Some(3),
            option_sample_rate_hz: 48_000,
            a1_device_name: Some("Focusrite USB ASIO".to_string()),
            a1_sample_rate_hz: Some(48_000),
            patch_insert: vec![false; 34],
            observation_generation: 7,
        };

        let error = validate_voicemeeter_rate_preflight(&device, Some(&caps), Some(&observation))
            .unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V19");
        assert_eq!(
            message,
            "VoiceMeeter A1 is running at 48000 Hz, but PatchTray Insert is at 44100 Hz. Match the rates before opening Insert."
        );

        device.sample_rate_hz = Some(48_000);
        validate_voicemeeter_rate_preflight(&device, Some(&caps), Some(&observation))
            .expect("matching explicit rate passes");

        device.sample_rate_hz = None;
        validate_voicemeeter_rate_preflight(&device, Some(&caps), Some(&observation))
            .expect("matching device-default rate passes");
    }

    #[test]
    fn v19_retains_fallback_without_connected_remote_or_insert_profile() {
        let descriptor = asio_descriptor(TEST_DRIVER);
        let mut caps = capabilities_for(&descriptor, 1);
        let mut device = config_from(&descriptor);
        device.sample_rate_hz = Some(44_100);
        let observation = VoiceMeeterObservation {
            status: audio_config::VmObservability::Connected,
            voicemeeter_type: Some(3),
            option_sample_rate_hz: 48_000,
            a1_device_name: Some("Focusrite USB ASIO".to_string()),
            a1_sample_rate_hz: Some(48_000),
            patch_insert: vec![false; 34],
            observation_generation: 8,
        };

        validate_voicemeeter_rate_preflight(&device, Some(&caps), Some(&observation))
            .expect("generic ASIO is not gated by VoiceMeeter");

        caps.vm_profile = Some(audio_config::VmProfile::PotatoInsert);
        let mut disconnected = observation.clone();
        disconnected.status = audio_config::VmObservability::Disconnected;
        disconnected.option_sample_rate_hz = 0;
        validate_voicemeeter_rate_preflight(&device, Some(&caps), Some(&disconnected))
            .expect("unavailable Remote retains native-open fallback");
        validate_voicemeeter_rate_preflight(&device, Some(&caps), None)
            .expect("missing Remote retains native-open fallback");
    }

    #[test]
    fn apply_accepts_a_valid_request_and_normalizes_it() {
        let descriptor = split_descriptor(DeviceBackend::WasapiLowLatency);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let caps = capabilities_for(&descriptor, 3);
        let mut device = config_from(&descriptor);
        device.display_name = format!("  {}  ", descriptor.display_name);
        let request = ApplyAudioSessionRequest {
            device,
            capability_revision: Some(3),
            graph: serde_json::json!({}),
        };
        let normalized =
            validate_session_request(&catalog, Some(&caps), &request, None).expect("valid request");
        assert_eq!(normalized.display_name, descriptor.display_name);
        assert_eq!(normalized.sample_rate_hz, Some(48_000));
    }

    #[test]
    fn apply_defers_capability_checks_when_nothing_was_probed() {
        // The probe is advisory (spec §3.2): without cached capabilities the
        // V5/V20 checks defer to native open revalidation.
        let descriptor = asio_descriptor(TEST_DRIVER);
        let catalog = catalog_with(vec![descriptor.clone()]);
        let mut request = ApplyAudioSessionRequest {
            device: config_from(&descriptor),
            capability_revision: None,
            graph: serde_json::json!({}),
        };
        request.device.sample_rate_hz = Some(192_000);
        validate_session_request(&catalog, None, &request, None).expect("no probe → defer to open");

        // Capabilities for ANOTHER device must not gate this one either.
        let other = split_descriptor(DeviceBackend::DirectSound);
        let caps = capabilities_for(&other, 9);
        validate_session_request(&catalog, Some(&caps), &request, None)
            .expect("foreign capabilities are ignored");
    }

    #[test]
    fn probe_accepts_an_exact_catalog_row() {
        for descriptor in [
            asio_descriptor(TEST_DRIVER),
            split_descriptor(DeviceBackend::WasapiShared),
            split_descriptor(DeviceBackend::DirectSound),
        ] {
            let catalog = catalog_with(vec![descriptor.clone()]);
            validate_probe_request(&catalog, &descriptor).expect("exact row probes");
        }
    }

    #[test]
    fn probe_rejects_a_directional_row_v3() {
        let mut descriptor = split_descriptor(DeviceBackend::WasapiShared);
        descriptor.duplex = false;
        descriptor.unavailable_reason = Some(audio_config::UnavailableReason::RenderOnly);
        descriptor.output_endpoint_id = None;
        let catalog = catalog_with(vec![descriptor.clone()]);
        let error = validate_probe_request(&catalog, &descriptor).unwrap_err();
        let (code, message) = error_parts(&error);
        assert_eq!(code, "V3");
        assert_eq!(message, messages::V3);
    }

    #[test]
    fn probe_rejects_a_row_absent_from_the_catalog_v27() {
        let catalog = catalog_with(vec![asio_descriptor(TEST_DRIVER)]);
        // Well-formed but from before a rescan (or hand-constructed).
        let stale = asio_descriptor("Driver From An Older Catalog");
        let error = validate_probe_request(&catalog, &stale).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V27");

        // Same identity, tampered presentation: not an exact row either.
        let mut tampered = asio_descriptor(TEST_DRIVER);
        tampered.input_endpoint_name = Some("Forged".to_string());
        let error = validate_probe_request(&catalog, &tampered).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V27");
    }

    #[test]
    fn probe_rejects_a_backend_type_name_mismatch_v2() {
        let mut descriptor = asio_descriptor(TEST_DRIVER);
        descriptor.juce_type_name = "Kernel Streaming".to_string();
        let catalog = catalog_with(vec![descriptor.clone()]);
        let error = validate_probe_request(&catalog, &descriptor).unwrap_err();
        let (code, _) = error_parts(&error);
        assert_eq!(code, "V2");
    }

    #[test]
    fn plugin_param_node_id_limit_is_utf8_bytes() {
        validate_plugin_param_node_id(&"x".repeat(128)).expect("128 ASCII bytes accepted");
        validate_plugin_param_node_id(&"é".repeat(64)).expect("128 multibyte UTF-8 bytes accepted");
        let error =
            validate_plugin_param_node_id(&"é".repeat(65)).expect_err("130 UTF-8 bytes rejected");
        assert!(error.contains("128 UTF-8 bytes"));
        assert!(validate_plugin_param_node_id("").is_err());
    }

    #[test]
    fn plugin_param_hydrate_id_limit_is_bounded_before_serialization() {
        let accepted = vec![0; MAX_PLUGIN_PARAM_HYDRATE_IDS];
        validate_plugin_param_hydrate_ids(Some(&accepted)).expect("128 IDs accepted");
        let rejected = vec![0; MAX_PLUGIN_PARAM_HYDRATE_IDS + 1];
        let error =
            validate_plugin_param_hydrate_ids(Some(&rejected)).expect_err("129 IDs rejected");
        assert!(error.contains("128 entries"));
        validate_plugin_param_hydrate_ids(None).expect("omitted IDs accepted");
    }

    #[test]
    fn plugin_param_base_request_omits_unknown_identity() {
        let payload = plugin_params_request_payload("plugin-a", None, Some("7"), None, None)
            .expect("base request accepted");
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["node_id"], "plugin-a");
        assert_eq!(value["hydrate_param_ids"], serde_json::json!([]));
        assert_eq!(value["request_token"], "7");
        assert!(value.get("plugin_generation").is_none());
        assert!(value.get("catalog_revision").is_none());
    }

    #[test]
    fn plugin_param_request_token_is_optional_but_must_be_canonical_nonzero_u64() {
        plugin_params_request_payload("plugin-a", None, None, None, None)
            .expect("legacy native caller may omit the token");
        for token in ["", "0", "01", "-1", "18446744073709551616"] {
            assert!(
                plugin_params_request_payload("plugin-a", None, Some(token), None, None,).is_err()
            );
        }
        let maximum = plugin_params_request_payload(
            "plugin-a",
            None,
            Some("18446744073709551615"),
            None,
            None,
        )
        .expect("u64 maximum accepted");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&maximum).unwrap()["request_token"],
            "18446744073709551615"
        );
    }

    #[test]
    fn plugin_param_hydration_forwards_a_complete_snake_case_identity() {
        let payload = plugin_params_request_payload(
            "plugin-a",
            Some(&[7, 9]),
            Some("8"),
            Some("18446744073709551615"),
            Some(3),
        )
        .expect("identified hydration accepted");
        let value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["hydrate_param_ids"], serde_json::json!([7, 9]));
        assert_eq!(value["request_token"], "8");
        assert_eq!(value["plugin_generation"], "18446744073709551615");
        assert_eq!(value["catalog_revision"], 3);
    }

    #[test]
    fn plugin_param_hydration_rejects_missing_or_malformed_identity() {
        for result in [
            plugin_params_request_payload("plugin-a", Some(&[7]), Some("9"), None, None),
            plugin_params_request_payload("plugin-a", Some(&[7]), Some("9"), Some("42"), None),
            plugin_params_request_payload("plugin-a", Some(&[7]), Some("9"), Some("042"), Some(3)),
            plugin_params_request_payload("plugin-a", Some(&[7]), Some("9"), Some("42"), Some(0)),
        ] {
            assert!(result.is_err());
        }
    }
}
