//! Audio device configuration contracts for the General Device I/O plan.
//!
//! Phase 0 pins the serde DTOs, the backend ↔ exact JUCE type-name mapping,
//! catalog identity hashing, stable validation rule codes, and the v1 → v2
//! migration helpers consumed by `settings.rs`. Runtime catalog population and
//! rule enforcement land in later lanes; see `docs/general-device-io-plan.md`
//! §3.1 (backends), §5 (data model), and §6 (validation rules).

// Phase 0 pins these contracts ahead of their consumers (device catalog, IPC,
// graph compile). Only the migration/normalization helpers have non-test
// callers so far; later lanes remove this allow as they wire in.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Current on-disk settings schema version (spec §5.2).
pub const SETTINGS_SCHEMA_VERSION: u32 = 2;

/// Stable validation rule identifiers from `docs/general-device-io-plan.md` §6.
///
/// These strings are part of the IPC contract — the frontend maps them to
/// exact UI copy — so the values must never change. Full enforcement lands in
/// later lanes; Phase 0 pins the identifiers only.
pub mod codes {
    /// Start/apply with no configured device.
    pub const V1: &str = "V1";
    /// Unknown backend/JUCE type name (including Kernel Streaming).
    pub const V2: &str = "V2";
    /// Descriptor is capture-only or render-only.
    pub const V3: &str = "V3";
    /// WASAPI/DirectSound endpoints are not same-container or uncorrelatable.
    pub const V4: &str = "V4";
    /// Zero channels in a direction, or beyond the 64-channel ceiling.
    pub const V5: &str = "V5";
    /// Binding shape empty/oversized, or stereo not `[2n, 2n+1]`.
    pub const V6: &str = "V6";
    /// Negative/duplicate/non-integer/out-of-range absolute channel.
    pub const V7: &str = "V7";
    /// Bound channel absent from the active device bitmask.
    pub const V8: &str = "V8";
    /// Physical output channel owned by more than one output node.
    pub const V9: &str = "V9";
    /// Duplicate input bindings (allowed; fan-out is harmless).
    pub const V10: &str = "V10";
    /// Binding outside the layout after a device switch/count reduction.
    pub const V11: &str = "V11";
    /// Indices fit but affinity/layout fingerprint differs (warn + confirm).
    pub const V12: &str = "V12";
    /// Input node/downstream has no path to any output (warn).
    pub const V13: &str = "V13";
    /// Output node has no incoming route (warn; may be intentional).
    pub const V14: &str = "V14";
    /// Deleting the last input or output node (block edit).
    pub const V15: &str = "V15";
    /// ASIO open reports allocated/in-use/init failure.
    pub const V16: &str = "V16";
    /// VoiceMeeter engine stopped/restarting (observability or fallback).
    pub const V17: &str = "V17";
    /// PATCH INSERT enabled without return, or routed chain with insert off.
    pub const V18: &str = "V18";
    /// VoiceMeeter A1 rate disagrees with the PatchTray Insert rate.
    pub const V19: &str = "V19";
    /// Requested rate/buffer not accepted / split pair rate mismatch.
    pub const V20: &str = "V20";
    /// VoiceMeeter edition vs Insert channel count disagreement.
    pub const V21: &str = "V21";
    /// Active device disappeared/errored/stopped (retry exact identity).
    pub const V22: &str = "V22";
    /// Mono↔stereo connection routes only the common first channel (warn).
    pub const V23: &str = "V23";
    /// Exact duplicate graph connection tuple.
    pub const V24: &str = "V24";
    /// Graph invalid: cycle, unknown endpoint, wrong direction, etc.
    pub const V25: &str = "V25";
    /// Device format/block size changed while running (temporary mute).
    pub const V26: &str = "V26";
    /// Capability revision changed between preflight and apply.
    pub const V27: &str = "V27";
    /// Persisted endpoint IDs / ASIO identity no longer resolve.
    pub const V28: &str = "V28";
    /// Device switch away from a running Insert session (warn + confirm).
    pub const V29: &str = "V29";
    /// Output clipping observed at runtime (latch warning).
    pub const V30: &str = "V30";
    /// Empty/invalid channel selection submitted (stale UI / hand-edit).
    pub const V31: &str = "V31";
    /// Settings JSON corrupt or future unsupported schema (fail closed).
    pub const V32: &str = "V32";
    /// Split endpoints drift (FIFO underflow/overflow grows).
    pub const V33: &str = "V33";
    /// Plugin failed legal in-place `prepareToPlay` (bypass slot).
    pub const V34: &str = "V34";

    /// Every validation code, in ascending numeric order.
    pub const ALL: [&str; 34] = [
        V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11, V12, V13, V14, V15, V16, V17, V18, V19, V20,
        V21, V22, V23, V24, V25, V26, V27, V28, V29, V30, V31, V32, V33, V34,
    ];
}

/// A validation failure carrying a stable rule code from [`codes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub code: &'static str,
    pub message: String,
}

impl ValidationError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ValidationError {}

/// The five supported audio backends (spec §3.1). Serialized snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceBackend {
    Asio,
    WasapiShared,
    WasapiExclusive,
    WasapiLowLatency,
    DirectSound,
}

impl DeviceBackend {
    /// All backends, in spec table order.
    pub const ALL: [DeviceBackend; 5] = [
        DeviceBackend::Asio,
        DeviceBackend::WasapiShared,
        DeviceBackend::WasapiExclusive,
        DeviceBackend::WasapiLowLatency,
        DeviceBackend::DirectSound,
    ];

    /// Persisted/IPC string form (spec §3.1 backend column).
    pub fn as_str(self) -> &'static str {
        match self {
            DeviceBackend::Asio => "asio",
            DeviceBackend::WasapiShared => "wasapi_shared",
            DeviceBackend::WasapiExclusive => "wasapi_exclusive",
            DeviceBackend::WasapiLowLatency => "wasapi_low_latency",
            DeviceBackend::DirectSound => "direct_sound",
        }
    }

    /// Exact JUCE 8.0.14 `AudioIODeviceType` name (spec §3.1 type column).
    pub fn juce_type_name(self) -> &'static str {
        match self {
            DeviceBackend::Asio => "ASIO",
            DeviceBackend::WasapiShared => "Windows Audio",
            DeviceBackend::WasapiExclusive => "Windows Audio (Exclusive Mode)",
            DeviceBackend::WasapiLowLatency => "Windows Audio (Low Latency Mode)",
            DeviceBackend::DirectSound => "DirectSound",
        }
    }

    /// Map an exact JUCE 8.0.14 type name back to a backend. Unknown names —
    /// including Kernel Streaming — are rejected with V2.
    pub fn from_juce_type_name(name: &str) -> Result<Self, ValidationError> {
        Ok(match name {
            "ASIO" => DeviceBackend::Asio,
            "Windows Audio" => DeviceBackend::WasapiShared,
            "Windows Audio (Exclusive Mode)" => DeviceBackend::WasapiExclusive,
            "Windows Audio (Low Latency Mode)" => DeviceBackend::WasapiLowLatency,
            "DirectSound" => DeviceBackend::DirectSound,
            other => {
                return Err(ValidationError::new(
                    codes::V2,
                    format!("unsupported audio device type: {other:?}"),
                ))
            }
        })
    }

    /// Split backends (all WASAPI flavors + DirectSound) open separate
    /// capture/render endpoints bridged by a FIFO; ASIO is a single driver.
    pub fn is_split(self) -> bool {
        !matches!(self, DeviceBackend::Asio)
    }
}

/// Why a catalog descriptor is not full-duplex (spec §5.1). Serialized
/// snake_case; `None` means the descriptor is duplex-capable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    CaptureOnly,
    RenderOnly,
    /// Both ends of one virtual cable: the input records what the output plays.
    /// Such a row has both endpoints, and it can never be opened.
    VirtualCableLoop,
}

/// VoiceMeeter Insert profile resolved from capabilities (spec §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmProfile {
    BananaInsert,
    PotatoInsert,
}

/// VoiceMeeter Remote observability state (spec §5.1). Serialized snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmObservability {
    Unavailable,
    Disconnected,
    Connected,
}

/// Runtime catalog entry for one selectable device (spec §5.1).
///
/// Directional rows (`duplex: false` with a `capture_only`/`render_only`
/// reason) must remain representable: they parse and round-trip freely and are
/// only rejected at apply time (V3). For split backends, identity is the
/// endpoint ID pair plus the shared container ID — never the display names.
/// For ASIO, `display_name` carries the exact driver name, which is the
/// backend-native identity, and endpoint/container IDs are always `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceDescriptor {
    /// Hash of the backend-native identity (see [`descriptor_catalog_id`]).
    pub catalog_id: String,
    pub backend: DeviceBackend,
    /// Exact JUCE 8.0.14 type name; must agree with `backend` (V2).
    pub juce_type_name: String,
    pub display_name: String,
    /// IMMDevice ID; identity, not display. Split backends only.
    pub input_endpoint_id: Option<String>,
    pub output_endpoint_id: Option<String>,
    /// `PKEY_Device_ContainerId` GUID shared by the endpoint pair.
    pub container_id: Option<String>,
    /// Presentation/current JUCE create token. Convenience copy only.
    pub input_endpoint_name: Option<String>,
    pub output_endpoint_name: Option<String>,
    /// `PKEY_AudioEndpoint_GUID` correlation for DirectSound, else `None`.
    pub input_direct_sound_guid: Option<String>,
    pub output_direct_sound_guid: Option<String>,
    /// The input is the recording end of a virtual cable, such as VB-CABLE. The
    /// engine knows it by the hardware ID of its driver. A name never says so.
    #[serde(default)]
    pub input_virtual_cable: bool,
    /// The output is a playback end of such a cable.
    #[serde(default)]
    pub output_virtual_cable: bool,
    pub duplex: bool,
    pub unavailable_reason: Option<UnavailableReason>,
}

/// Lazily probed capabilities for one catalog entry (spec §5.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCapabilities {
    pub catalog_id: String,
    /// Bumped whenever the layout is re-probed; preflight/apply must agree (V27).
    pub capability_revision: u64,
    pub input_channel_names: Vec<String>,
    pub output_channel_names: Vec<String>,
    pub sample_rates_hz: Vec<u32>,
    pub buffer_sizes_samples: Vec<u32>,
    pub default_sample_rate_hz: Option<u32>,
    pub default_buffer_size_samples: Option<u32>,
    pub has_control_panel: bool,
    pub vm_profile: Option<VmProfile>,
    pub vm_observability: VmObservability,
    /// Affinity metadata covering directional counts and normalized channel
    /// names; never a replacement for endpoint/container identity.
    pub layout_fingerprint: String,
}

/// Runtime-only VoiceMeeter Remote observation snapshot (spec §5.1). Never
/// written to settings or presets; older `observation_generation` values are
/// discarded by the event pump/frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceMeeterObservation {
    pub status: VmObservability,
    /// `VBVMR_GetVoicemeeterType`: 1 = Standard, 2 = Banana, 3 = Potato.
    pub voicemeeter_type: Option<u8>,
    /// `Option.sr`; 0 means the VM engine is stopped/restarting.
    pub option_sample_rate_hz: u32,
    /// `Bus[0].device.name` (A1).
    pub a1_device_name: Option<String>,
    /// `Bus[0].device.sr` (A1).
    pub a1_sample_rate_hz: Option<u32>,
    /// `Patch.Insert[k]`, exact VM map width.
    pub patch_insert: Vec<bool>,
    pub observation_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatencyProfile {
    Balanced,
    Safe,
}

pub fn is_independent(backend: DeviceBackend, container: Option<&str>) -> bool {
    backend == DeviceBackend::WasapiShared
        && container.is_some_and(|v| v.starts_with("independent-route-v1:sha256:"))
}

/// Whether this input records what this output plays, because both are ends of
/// one virtual cable. Only the engine can tell. It lists each such
/// combination as a row of its own, and this looks for it.
pub fn is_virtual_cable_loop(
    rows: &[DeviceDescriptor],
    input_endpoint_id: Option<&str>,
    output_endpoint_id: Option<&str>,
) -> bool {
    let (Some(input), Some(output)) = (input_endpoint_id, output_endpoint_id) else {
        return false;
    };
    let same = |id: &Option<String>, other: &str| {
        id.as_deref()
            .is_some_and(|id| !id.is_empty() && id.eq_ignore_ascii_case(other))
    };
    rows.iter().any(|row| {
        row.unavailable_reason == Some(UnavailableReason::VirtualCableLoop)
            && same(&row.input_endpoint_id, input)
            && same(&row.output_endpoint_id, output)
    })
}

/// The tagged group of a separately selected input and output. This must stay
/// byte for byte the same as the native `independent_route_container_id`.
pub fn independent_route_container_id(input_endpoint_id: &str, output_endpoint_id: &str) -> String {
    let mut preimage = String::new();
    push_preimage_field(&mut preimage, "patchtray-independent-route-v1");
    push_preimage_field(&mut preimage, input_endpoint_id);
    push_preimage_field(&mut preimage, output_endpoint_id);
    format!("independent-route-v1:{}", sha256_prefixed(&preimage))
}

/// Two exact IMMDevice IDs opened through shared Windows Audio.
///
/// Enabling or disabling a sibling endpoint can turn a matched pair into an
/// independent route, or back, so `container_id` says how the two endpoints
/// open today and not which hardware they are. Every other backend can only
/// open a matched pair, so there the container stays part of the identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SharedRoute<'a> {
    input: &'a str,
    output: &'a str,
}

impl<'a> SharedRoute<'a> {
    /// `None` unless this is a complete shared Windows Audio identity.
    fn new(
        backend: DeviceBackend,
        juce_type_name: &str,
        input: &'a Option<String>,
        output: &'a Option<String>,
        container: &Option<String>,
    ) -> Option<Self> {
        if backend != DeviceBackend::WasapiShared
            || juce_type_name != backend.juce_type_name()
            || !non_empty(input)
            || !non_empty(output)
            || !non_empty(container)
        {
            return None;
        }
        Some(Self {
            input: input.as_deref()?,
            output: output.as_deref()?,
        })
    }

    /// The same for both groupings. An independent row already has this ID.
    pub fn id(self) -> String {
        let backend = DeviceBackend::WasapiShared;
        split_catalog_id(
            backend,
            backend.juce_type_name(),
            self.input,
            self.output,
            &independent_route_container_id(self.input, self.output),
        )
    }

    /// The one selectable row for these endpoints, however they are grouped.
    /// Ambiguous rows need a deliberate choice by the user.
    pub fn find(self, rows: &[DeviceDescriptor]) -> Option<&DeviceDescriptor> {
        let mut found = rows.iter().filter(|row| row.shared_route() == Some(self));
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }
}

impl DeviceDescriptor {
    /// Only for a row that can be opened, never for half of a pair.
    pub fn shared_route(&self) -> Option<SharedRoute<'_>> {
        SharedRoute::new(
            self.backend,
            &self.juce_type_name,
            &self.input_endpoint_id,
            &self.output_endpoint_id,
            &self.container_id,
        )
        .filter(|_| self.duplex)
    }
}

impl AudioDeviceConfig {
    pub fn shared_route(&self) -> Option<SharedRoute<'_>> {
        SharedRoute::new(
            self.backend,
            &self.juce_type_name,
            &self.input_endpoint_id,
            &self.output_endpoint_id,
            &self.container_id,
        )
    }
}

impl DeviceAffinity {
    pub fn shared_route(&self) -> Option<SharedRoute<'_>> {
        SharedRoute::new(
            self.backend,
            &self.juce_type_name,
            &self.input_endpoint_id,
            &self.output_endpoint_id,
            &self.container_id,
        )
    }
}

/// The persisted `audio_device` object of settings v2 (spec §5.2). `None` at
/// the settings level means no device is configured. Rate/buffer `None` means
/// the device-default policy (spec §3.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceConfig {
    pub backend: DeviceBackend,
    /// Exact JUCE 8.0.14 type name; must agree with `backend` (V2).
    pub juce_type_name: String,
    /// Convenience copy; for ASIO it is also the exact driver identity.
    pub display_name: String,
    pub input_endpoint_id: Option<String>,
    pub output_endpoint_id: Option<String>,
    pub container_id: Option<String>,
    pub input_endpoint_name: Option<String>,
    pub output_endpoint_name: Option<String>,
    pub sample_rate_hz: Option<u32>,
    pub buffer_size_samples: Option<u32>,
    pub auto_reconnect: bool,
    pub last_layout_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_profile: Option<LatencyProfile>,
}

/// The persisted `device_affinity` object of graph v2 (spec §5.3). Affinity
/// metadata only: it warns about semantic reuse and never overrides the global
/// selected device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceAffinity {
    pub backend: DeviceBackend,
    pub juce_type_name: String,
    pub input_endpoint_id: Option<String>,
    pub output_endpoint_id: Option<String>,
    pub container_id: Option<String>,
    pub input_endpoint_name: Option<String>,
    pub output_endpoint_name: Option<String>,
    pub layout_fingerprint: Option<String>,
}

/// Binding width of an I/O node (spec §5.3). Serialized snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingMode {
    Mono,
    Stereo,
}

/// Persisted `device_binding` of an input/output graph node (spec §5.3).
/// `channels` are unique, ordered, absolute, zero-based device indices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceBinding {
    pub mode: BindingMode,
    pub channels: Vec<u32>,
}

impl DeviceBinding {
    pub fn mono(channel: u32) -> Self {
        Self {
            mode: BindingMode::Mono,
            channels: vec![channel],
        }
    }

    /// Note: constructors do not validate; use [`validate_binding_shape`].
    pub fn stereo(channels: [u32; 2]) -> Self {
        Self {
            mode: BindingMode::Stereo,
            channels: channels.to_vec(),
        }
    }
}

fn non_empty(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|s| !s.is_empty())
}

fn trim_to_none(value: &mut Option<String>) {
    if let Some(inner) = value {
        let trimmed = inner.trim().to_string();
        *value = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        };
    }
}

/// Trim presentation/identity strings in place; empty optional strings become
/// `None`. Does not alter backend/type-name agreement or channel data — those
/// are validation concerns (V2/V4), not normalization.
pub fn normalize_audio_device_config(config: &mut AudioDeviceConfig) {
    config.juce_type_name = config.juce_type_name.trim().to_string();
    config.display_name = config.display_name.trim().to_string();
    trim_to_none(&mut config.input_endpoint_id);
    trim_to_none(&mut config.output_endpoint_id);
    trim_to_none(&mut config.container_id);
    trim_to_none(&mut config.input_endpoint_name);
    trim_to_none(&mut config.output_endpoint_name);
    trim_to_none(&mut config.last_layout_fingerprint);
}

/// V4: a split capture/render pair must share one non-empty container ID.
/// Names are never accepted as evidence.
pub fn validate_split_container_pair(
    input_container_id: &str,
    output_container_id: &str,
) -> Result<(), ValidationError> {
    if input_container_id.is_empty() || output_container_id.is_empty() {
        return Err(ValidationError::new(
            codes::V4,
            "split endpoints require non-empty container IDs",
        ));
    }
    if input_container_id != output_container_id {
        return Err(ValidationError::new(
            codes::V4,
            "input and output endpoints belong to different containers",
        ));
    }
    Ok(())
}

/// Identity shape of a catalog descriptor (V2 + V4). Does not check duplex —
/// see [`validate_descriptor_for_apply`].
pub fn validate_descriptor_identity(descriptor: &DeviceDescriptor) -> Result<(), ValidationError> {
    let expected = descriptor.backend.juce_type_name();
    if descriptor.juce_type_name != expected {
        return Err(ValidationError::new(
            codes::V2,
            format!(
                "backend {:?} requires exact JUCE type name {expected:?}, got {:?}",
                descriptor.backend.as_str(),
                descriptor.juce_type_name
            ),
        ));
    }
    match descriptor.backend {
        DeviceBackend::Asio => {
            if descriptor.display_name.trim().is_empty() {
                return Err(ValidationError::new(
                    codes::V2,
                    "ASIO identity is its exact driver name; display_name must be non-empty",
                ));
            }
            if descriptor.input_endpoint_id.is_some()
                || descriptor.output_endpoint_id.is_some()
                || descriptor.container_id.is_some()
            {
                return Err(ValidationError::new(
                    codes::V2,
                    "ASIO descriptors must not carry endpoint IDs or a container ID",
                ));
            }
            Ok(())
        }
        _ => {
            if !non_empty(&descriptor.input_endpoint_id)
                || !non_empty(&descriptor.output_endpoint_id)
            {
                return Err(ValidationError::new(
                    codes::V4,
                    "split backends require non-empty input/output endpoint IDs",
                ));
            }
            if !non_empty(&descriptor.container_id) {
                return Err(ValidationError::new(
                    codes::V4,
                    "split backends require a non-empty shared container ID",
                ));
            }
            Ok(())
        }
    }
}

/// Apply-time gate for a catalog descriptor. Directional rows
/// (`duplex: false`) are representable but cannot be applied (V3); identity is
/// checked afterwards so directional rows report V3 rather than V4.
pub fn validate_descriptor_for_apply(descriptor: &DeviceDescriptor) -> Result<(), ValidationError> {
    if !descriptor.duplex {
        let reason = match descriptor.unavailable_reason {
            Some(UnavailableReason::CaptureOnly) => "capture-only",
            Some(UnavailableReason::RenderOnly) => "render-only",
            Some(UnavailableReason::VirtualCableLoop) => "a loop through a virtual cable",
            None => "not full-duplex",
        };
        return Err(ValidationError::new(
            codes::V3,
            format!("descriptor is {reason} and cannot be applied"),
        ));
    }
    validate_descriptor_identity(descriptor)
}

/// Structural contract for a persisted `audio_device` config (V2 only).
/// Endpoint/container identity is enforced at apply time; see
/// [`validate_config_for_apply`].
pub fn validate_config_structure(config: &AudioDeviceConfig) -> Result<(), ValidationError> {
    let expected = config.backend.juce_type_name();
    if config.juce_type_name != expected {
        return Err(ValidationError::new(
            codes::V2,
            format!(
                "backend {:?} requires exact JUCE type name {expected:?}, got {:?}",
                config.backend.as_str(),
                config.juce_type_name
            ),
        ));
    }
    if config.backend == DeviceBackend::Asio {
        if config.display_name.trim().is_empty() {
            return Err(ValidationError::new(
                codes::V2,
                "ASIO identity is its exact driver name; display_name must be non-empty",
            ));
        }
        if config.input_endpoint_id.is_some()
            || config.output_endpoint_id.is_some()
            || config.container_id.is_some()
        {
            return Err(ValidationError::new(
                codes::V2,
                "ASIO configs must not carry endpoint IDs or a container ID",
            ));
        }
    }
    Ok(())
}

/// Apply-time gate for a persisted config (V2 + V4).
pub fn validate_config_for_apply(config: &AudioDeviceConfig) -> Result<(), ValidationError> {
    validate_config_structure(config)?;
    if config.latency_profile == Some(LatencyProfile::Safe)
        && !is_independent(config.backend, config.container_id.as_deref())
    {
        return Err(ValidationError::new(
            codes::V4,
            "Extra buffering requires separate Windows Audio endpoints.",
        ));
    }
    if config.backend.is_split() {
        if !non_empty(&config.input_endpoint_id) || !non_empty(&config.output_endpoint_id) {
            return Err(ValidationError::new(
                codes::V4,
                "WASAPI/DirectSound configs require non-empty input/output endpoint IDs",
            ));
        }
        if !non_empty(&config.container_id) {
            return Err(ValidationError::new(
                codes::V4,
                "WASAPI/DirectSound configs require a non-empty shared container ID",
            ));
        }
    }
    Ok(())
}

/// Binding shape contract (spec §5.3): mono is exactly one channel, stereo is
/// exactly one adjacent `[2n, 2n+1]` pair (V6); duplicates are V7. Negative
/// channels are rejected at deserialization (`channels` is `Vec<u32>`), and
/// directional range checks (also V7) need a device channel count and land
/// with capability validation in a later lane.
pub fn validate_binding_shape(binding: &DeviceBinding) -> Result<(), ValidationError> {
    if binding.channels.is_empty() {
        return Err(ValidationError::new(
            codes::V6,
            "device binding has no channels",
        ));
    }
    for (i, channel) in binding.channels.iter().enumerate() {
        if binding.channels[..i].contains(channel) {
            return Err(ValidationError::new(
                codes::V7,
                format!("device binding contains duplicate channel {channel}"),
            ));
        }
    }
    match binding.mode {
        BindingMode::Mono => {
            if binding.channels.len() != 1 {
                return Err(ValidationError::new(
                    codes::V6,
                    "mono bindings hold exactly one channel",
                ));
            }
            Ok(())
        }
        BindingMode::Stereo => {
            let adjacent_pair = binding.channels.len() == 2
                && binding.channels[0] & 1 == 0
                && binding.channels[1] == binding.channels[0] + 1;
            if !adjacent_pair {
                return Err(ValidationError::new(
                    codes::V6,
                    "stereo bindings require one adjacent [2n, 2n+1] pair",
                ));
            }
            Ok(())
        }
    }
}

/// Map a legacy graph node's `portType`/`selectedChannels` to a v2
/// `device_binding` without rebasing (spec §5.3): channels are preserved
/// exactly, and missing legacy channels default to `[0, 1]`, matching current
/// behavior. Stereo validity is a validation concern
/// ([`validate_binding_shape`]), not a migration failure.
pub fn device_binding_from_legacy(
    port_type: Option<&str>,
    selected_channels: Option<&[u32]>,
) -> DeviceBinding {
    let channels = selected_channels
        .map(<[u32]>::to_vec)
        .unwrap_or_else(|| vec![0, 1]);
    let mode = match port_type {
        Some("mono") => BindingMode::Mono,
        Some("stereo") => BindingMode::Stereo,
        _ => {
            if channels.len() == 1 {
                BindingMode::Mono
            } else {
                BindingMode::Stereo
            }
        }
    };
    DeviceBinding { mode, channels }
}

/// Migrate a v1 `selected_device` string to the v2 `audio_device` object
/// (spec §5.2 rule 2): non-empty strings become an ASIO config with identical
/// input/output endpoint names, null endpoint/container identity, null
/// rate/buffer, and reconnect on. Empty strings become `None`
/// (`audio_device: null`). The migration does not assert the driver still
/// exists (rule 3).
pub fn audio_config_from_legacy_selected_device(
    selected_device: &str,
) -> Option<AudioDeviceConfig> {
    let name = selected_device.trim();
    if name.is_empty() {
        return None;
    }
    Some(AudioDeviceConfig {
        backend: DeviceBackend::Asio,
        juce_type_name: DeviceBackend::Asio.juce_type_name().to_string(),
        display_name: name.to_string(),
        input_endpoint_id: None,
        output_endpoint_id: None,
        container_id: None,
        input_endpoint_name: Some(name.to_string()),
        output_endpoint_name: Some(name.to_string()),
        sample_rate_hz: None,
        buffer_size_samples: None,
        auto_reconnect: true,
        last_layout_fingerprint: None,
        latency_profile: None,
    })
}

/// Append a length-prefixed field to a canonical hash preimage. Length
/// prefixing makes concatenation unambiguous regardless of field content.
fn push_preimage_field(preimage: &mut String, field: &str) {
    preimage.push_str(&field.len().to_string());
    preimage.push(':');
    preimage.push_str(field);
    preimage.push('\n');
}

fn sha256_prefixed(preimage: &str) -> String {
    let digest = Sha256::digest(preimage.as_bytes());
    format!("sha256:{digest:x}")
}

/// Catalog ID for an ASIO driver: the exact driver name is the backend-native
/// identity (spec §5.1).
pub fn asio_catalog_id(driver_name: &str) -> String {
    let mut preimage = String::new();
    push_preimage_field(&mut preimage, DeviceBackend::Asio.as_str());
    push_preimage_field(&mut preimage, DeviceBackend::Asio.juce_type_name());
    push_preimage_field(&mut preimage, driver_name);
    sha256_prefixed(&preimage)
}

/// Catalog ID for a split (WASAPI/DirectSound) endpoint pair: backend + exact
/// type + input/output endpoint IDs + shared container ID (spec §5.1). Names
/// never participate. Empty strings are accepted so partially populated
/// descriptors still hash deterministically; apply-time validation (V4)
/// rejects them separately.
pub fn split_catalog_id(
    backend: DeviceBackend,
    juce_type_name: &str,
    input_endpoint_id: &str,
    output_endpoint_id: &str,
    container_id: &str,
) -> String {
    let mut preimage = String::new();
    push_preimage_field(&mut preimage, backend.as_str());
    push_preimage_field(&mut preimage, juce_type_name);
    push_preimage_field(&mut preimage, input_endpoint_id);
    push_preimage_field(&mut preimage, output_endpoint_id);
    push_preimage_field(&mut preimage, container_id);
    sha256_prefixed(&preimage)
}

/// Recompute a descriptor's catalog ID from its backend-native identity
/// fields. For ASIO this hashes the driver name (`display_name`); for split
/// backends it hashes the endpoint/container identity.
pub fn descriptor_catalog_id(descriptor: &DeviceDescriptor) -> String {
    match descriptor.backend {
        DeviceBackend::Asio => asio_catalog_id(&descriptor.display_name),
        _ => split_catalog_id(
            descriptor.backend,
            &descriptor.juce_type_name,
            descriptor.input_endpoint_id.as_deref().unwrap_or(""),
            descriptor.output_endpoint_id.as_deref().unwrap_or(""),
            descriptor.container_id.as_deref().unwrap_or(""),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asio_driver_name() -> &'static str {
        "Voicemeeter Potato Insert Virtual ASIO"
    }

    fn asio_descriptor() -> DeviceDescriptor {
        DeviceDescriptor {
            catalog_id: asio_catalog_id(asio_driver_name()),
            backend: DeviceBackend::Asio,
            juce_type_name: "ASIO".to_string(),
            display_name: asio_driver_name().to_string(),
            input_endpoint_id: None,
            output_endpoint_id: None,
            container_id: None,
            input_endpoint_name: Some(asio_driver_name().to_string()),
            output_endpoint_name: Some(asio_driver_name().to_string()),
            input_direct_sound_guid: None,
            output_direct_sound_guid: None,
            input_virtual_cable: false,
            output_virtual_cable: false,
            duplex: true,
            unavailable_reason: None,
        }
    }

    fn split_descriptor(backend: DeviceBackend) -> DeviceDescriptor {
        let input_id = "{0.0.0.00000000}.{11111111-1111-1111-1111-111111111111}";
        let output_id = "{0.0.1.00000000}.{22222222-2222-2222-2222-222222222222}";
        let container = "{33333333-3333-3333-3333-333333333333}";
        DeviceDescriptor {
            catalog_id: split_catalog_id(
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
            input_direct_sound_guid: Some("{44444444-4444-4444-4444-444444444444}".to_string()),
            output_direct_sound_guid: Some("{55555555-5555-5555-5555-555555555555}".to_string()),
            input_virtual_cable: false,
            output_virtual_cable: false,
            duplex: true,
            unavailable_reason: None,
        }
    }

    fn descriptor_for(backend: DeviceBackend) -> DeviceDescriptor {
        match backend {
            DeviceBackend::Asio => asio_descriptor(),
            _ => split_descriptor(backend),
        }
    }

    fn config_for(backend: DeviceBackend) -> AudioDeviceConfig {
        let d = descriptor_for(backend);
        AudioDeviceConfig {
            backend: d.backend,
            juce_type_name: d.juce_type_name,
            display_name: d.display_name,
            input_endpoint_id: d.input_endpoint_id,
            output_endpoint_id: d.output_endpoint_id,
            container_id: d.container_id,
            input_endpoint_name: d.input_endpoint_name,
            output_endpoint_name: d.output_endpoint_name,
            sample_rate_hz: Some(48_000),
            buffer_size_samples: Some(256),
            auto_reconnect: true,
            last_layout_fingerprint: None,
            latency_profile: None,
        }
    }

    #[test]
    fn backend_serializes_snake_case() {
        let expected = [
            (DeviceBackend::Asio, "asio"),
            (DeviceBackend::WasapiShared, "wasapi_shared"),
            (DeviceBackend::WasapiExclusive, "wasapi_exclusive"),
            (DeviceBackend::WasapiLowLatency, "wasapi_low_latency"),
            (DeviceBackend::DirectSound, "direct_sound"),
        ];
        for (backend, wire) in expected {
            assert_eq!(backend.as_str(), wire);
            assert_eq!(
                serde_json::to_string(&backend).unwrap(),
                format!("\"{wire}\"")
            );
            let parsed: DeviceBackend = serde_json::from_str(&format!("\"{wire}\"")).unwrap();
            assert_eq!(parsed, backend);
        }
    }

    #[test]
    fn backend_juce_type_names_match_spec() {
        assert_eq!(DeviceBackend::Asio.juce_type_name(), "ASIO");
        assert_eq!(
            DeviceBackend::WasapiShared.juce_type_name(),
            "Windows Audio"
        );
        assert_eq!(
            DeviceBackend::WasapiExclusive.juce_type_name(),
            "Windows Audio (Exclusive Mode)"
        );
        assert_eq!(
            DeviceBackend::WasapiLowLatency.juce_type_name(),
            "Windows Audio (Low Latency Mode)"
        );
        assert_eq!(DeviceBackend::DirectSound.juce_type_name(), "DirectSound");
    }

    #[test]
    fn juce_type_name_round_trips_to_backend() {
        for backend in DeviceBackend::ALL {
            let parsed = DeviceBackend::from_juce_type_name(backend.juce_type_name())
                .expect("known type name maps back");
            assert_eq!(parsed, backend);
        }
    }

    #[test]
    fn unknown_juce_type_name_is_v2() {
        for unknown in ["Kernel Streaming", "WASAPI", "CoreAudio", ""] {
            let err = DeviceBackend::from_juce_type_name(unknown).expect_err("unknown type name");
            assert_eq!(err.code, codes::V2);
        }
    }

    #[test]
    fn descriptor_round_trips_all_five_backends() {
        for backend in DeviceBackend::ALL {
            let descriptor = descriptor_for(backend);
            let json = serde_json::to_string_pretty(&descriptor).expect("serialize");
            assert!(json.contains(&format!("\"backend\": \"{}\"", backend.as_str())));
            assert!(json.contains(backend.juce_type_name()));
            let parsed: DeviceDescriptor = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(parsed, descriptor);
            assert_eq!(descriptor_catalog_id(&parsed), descriptor.catalog_id);
        }
    }

    #[test]
    fn audio_device_config_round_trips_all_five_backends() {
        for backend in DeviceBackend::ALL {
            let config = config_for(backend);
            let json = serde_json::to_string_pretty(&config).expect("serialize");
            let parsed: AudioDeviceConfig = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(parsed, config);
            validate_config_structure(&parsed).expect("structure valid");
            validate_config_for_apply(&parsed).expect("apply gate passes");
        }
    }

    #[test]
    fn device_affinity_round_trips() {
        let affinity = DeviceAffinity {
            backend: DeviceBackend::Asio,
            juce_type_name: "ASIO".to_string(),
            input_endpoint_id: None,
            output_endpoint_id: None,
            container_id: None,
            input_endpoint_name: Some(asio_driver_name().to_string()),
            output_endpoint_name: Some(asio_driver_name().to_string()),
            layout_fingerprint: Some("sha256:abc".to_string()),
        };
        let json = serde_json::to_string(&affinity).expect("serialize");
        let parsed: DeviceAffinity = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, affinity);
    }

    #[test]
    fn capabilities_and_observation_round_trip() {
        let capabilities = DeviceCapabilities {
            catalog_id: asio_catalog_id(asio_driver_name()),
            capability_revision: 7,
            input_channel_names: vec!["Insert 1 L".to_string(), "Insert 1 R".to_string()],
            output_channel_names: vec!["Insert 1 L".to_string(), "Insert 1 R".to_string()],
            sample_rates_hz: vec![44_100, 48_000],
            buffer_sizes_samples: vec![128, 256],
            default_sample_rate_hz: Some(48_000),
            default_buffer_size_samples: Some(256),
            has_control_panel: true,
            vm_profile: Some(VmProfile::PotatoInsert),
            vm_observability: VmObservability::Connected,
            layout_fingerprint: "sha256:def".to_string(),
        };
        let json = serde_json::to_string(&capabilities).expect("serialize");
        let parsed: DeviceCapabilities = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, capabilities);

        let observation = VoiceMeeterObservation {
            status: VmObservability::Connected,
            voicemeeter_type: Some(3),
            option_sample_rate_hz: 48_000,
            a1_device_name: Some("Focusrite USB".to_string()),
            a1_sample_rate_hz: Some(48_000),
            patch_insert: vec![true, false, true],
            observation_generation: 42,
        };
        let json = serde_json::to_string(&observation).expect("serialize");
        let parsed: VoiceMeeterObservation = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, observation);
    }

    #[test]
    fn split_config_without_container_identity_rejected() {
        // Missing container ID.
        let mut config = config_for(DeviceBackend::WasapiShared);
        config.container_id = None;
        let err = validate_config_for_apply(&config).expect_err("container required");
        assert_eq!(err.code, codes::V4);

        // Empty container ID.
        config.container_id = Some(String::new());
        let err = validate_config_for_apply(&config).expect_err("non-empty container required");
        assert_eq!(err.code, codes::V4);

        // Missing endpoint IDs.
        let mut config = config_for(DeviceBackend::DirectSound);
        config.input_endpoint_id = None;
        let err = validate_config_for_apply(&config).expect_err("endpoint IDs required");
        assert_eq!(err.code, codes::V4);
        config.input_endpoint_id = Some(String::new());
        let err = validate_config_for_apply(&config).expect_err("non-empty endpoint IDs required");
        assert_eq!(err.code, codes::V4);
    }

    #[test]
    fn mismatched_container_pair_rejected() {
        validate_split_container_pair("{A}", "{A}").expect("same container passes");
        let err = validate_split_container_pair("{A}", "{B}").expect_err("mismatch");
        assert_eq!(err.code, codes::V4);
        let err = validate_split_container_pair("", "{A}").expect_err("empty");
        assert_eq!(err.code, codes::V4);
        let err = validate_split_container_pair("{A}", "").expect_err("empty");
        assert_eq!(err.code, codes::V4);
    }

    #[test]
    fn directional_catalog_rows_parse_and_block_at_apply() {
        for (reason, wire) in [
            (UnavailableReason::CaptureOnly, "capture_only"),
            (UnavailableReason::RenderOnly, "render_only"),
        ] {
            // A capture-only endpoint may legitimately lack an output
            // endpoint ID; it must still deserialize and remain representable.
            let raw = format!(
                r#"{{
                  "catalog_id": "sha256:abc",
                  "backend": "wasapi_shared",
                  "juce_type_name": "Windows Audio",
                  "display_name": "VB-Cable",
                  "input_endpoint_id": "{{in}}",
                  "output_endpoint_id": null,
                  "container_id": null,
                  "input_endpoint_name": "CABLE Output",
                  "output_endpoint_name": null,
                  "input_direct_sound_guid": null,
                  "output_direct_sound_guid": null,
                  "duplex": false,
                  "unavailable_reason": "{wire}"
                }}"#
            );
            let descriptor: DeviceDescriptor =
                serde_json::from_str(&raw).expect("directional rows must parse");
            assert!(!descriptor.duplex);
            assert_eq!(descriptor.unavailable_reason, Some(reason));
            let err = validate_descriptor_for_apply(&descriptor).expect_err("V3 at apply");
            assert_eq!(err.code, codes::V3);
        }
    }

    /// The engine alone says which two endpoints are a loop. What the ends are
    /// called, and that both are known to be a virtual cable's, is not enough: they
    /// can be ends of two of them.
    #[test]
    fn a_virtual_cable_loop_is_a_row_that_the_engine_calls_one() {
        let mut row = split_descriptor(DeviceBackend::WasapiShared);
        row.input_virtual_cable = true;
        row.output_virtual_cable = true;
        let ends = [&row.input_endpoint_id, &row.output_endpoint_id].map(Clone::clone);
        let [input, output] = ends.each_ref().map(|id| id.as_deref());
        assert!(!is_virtual_cable_loop(&[row.clone()], input, output));

        let mut wire = serde_json::to_value(&row).unwrap();
        wire["duplex"] = false.into();
        wire["unavailable_reason"] = "virtual_cable_loop".into();
        let row: DeviceDescriptor = serde_json::from_value(wire).unwrap();
        assert!(row.input_virtual_cable && row.output_virtual_cable);
        let rows = [asio_descriptor(), row];
        assert!(is_virtual_cable_loop(&rows, input, output));
        let lower = input.unwrap().to_lowercase();
        assert!(is_virtual_cable_loop(&rows, Some(&lower), output));
        assert!(!is_virtual_cable_loop(&rows, output, input));
        assert!(!is_virtual_cable_loop(&rows, input, input));
        assert!(!is_virtual_cable_loop(&rows, None, None));
        assert!(!is_virtual_cable_loop(&rows, None, output));
        let error = validate_descriptor_for_apply(&rows[1]).unwrap_err();
        assert_eq!(error.code, codes::V3);
    }

    #[test]
    fn asio_descriptor_rejects_endpoint_identity() {
        let mut descriptor = asio_descriptor();
        descriptor.input_endpoint_id = Some("{not-null}".to_string());
        let err = validate_descriptor_identity(&descriptor).expect_err("V2");
        assert_eq!(err.code, codes::V2);
    }

    #[test]
    fn backend_type_name_mismatch_is_v2() {
        let mut config = config_for(DeviceBackend::Asio);
        config.juce_type_name = "DirectSound".to_string();
        let err = validate_config_structure(&config).expect_err("V2");
        assert_eq!(err.code, codes::V2);
        assert!(validate_config_structure(&config_for(DeviceBackend::Asio)).is_ok());
    }

    #[test]
    fn legacy_selected_device_becomes_exact_asio_config() {
        let config = audio_config_from_legacy_selected_device(asio_driver_name())
            .expect("non-empty migrates");
        assert_eq!(config.backend, DeviceBackend::Asio);
        assert_eq!(config.juce_type_name, "ASIO");
        assert_eq!(config.display_name, asio_driver_name());
        assert_eq!(config.input_endpoint_id, None);
        assert_eq!(config.output_endpoint_id, None);
        assert_eq!(config.container_id, None);
        assert_eq!(
            config.input_endpoint_name.as_deref(),
            Some(asio_driver_name())
        );
        assert_eq!(
            config.output_endpoint_name.as_deref(),
            Some(asio_driver_name())
        );
        assert_eq!(config.sample_rate_hz, None);
        assert_eq!(config.buffer_size_samples, None);
        assert!(config.auto_reconnect);
        assert_eq!(config.last_layout_fingerprint, None);
        validate_config_for_apply(&config).expect("migrated ASIO config applies");
    }

    #[test]
    fn empty_legacy_selected_device_migrates_to_none() {
        assert_eq!(audio_config_from_legacy_selected_device(""), None);
        assert_eq!(audio_config_from_legacy_selected_device("   "), None);
    }

    #[test]
    fn legacy_binding_keeps_channels_without_rebase() {
        let binding = device_binding_from_legacy(Some("stereo"), Some(&[2, 3]));
        assert_eq!(binding.mode, BindingMode::Stereo);
        assert_eq!(binding.channels, vec![2, 3]);
        validate_binding_shape(&binding).expect("[2,3] is a valid stereo pair");
    }

    #[test]
    fn legacy_binding_missing_channels_defaults_0_1() {
        let binding = device_binding_from_legacy(Some("stereo"), None);
        assert_eq!(binding.mode, BindingMode::Stereo);
        assert_eq!(binding.channels, vec![0, 1]);
        // Missing portType derives mode from channel count.
        let mono = device_binding_from_legacy(None, Some(&[4]));
        assert_eq!(mono.mode, BindingMode::Mono);
        assert_eq!(mono.channels, vec![4]);
    }

    #[test]
    fn stereo_binding_requires_adjacent_pair() {
        for (channels, case) in [
            (vec![1, 2], "starts mid-pair"),
            (vec![3, 4], "starts mid-pair"),
            (vec![2, 4], "not adjacent"),
            (vec![3, 2], "reversed"),
            (vec![0, 1, 2], "too many"),
            (vec![2], "too few"),
        ] {
            let binding = DeviceBinding {
                mode: BindingMode::Stereo,
                channels,
            };
            let err = validate_binding_shape(&binding).expect_err(case);
            assert_eq!(err.code, codes::V6, "{case}");
        }
        validate_binding_shape(&DeviceBinding::stereo([0, 1])).expect("[0,1] valid");
        validate_binding_shape(&DeviceBinding::stereo([62, 63])).expect("[62,63] valid");
    }

    #[test]
    fn mono_binding_single_channel_passes() {
        validate_binding_shape(&DeviceBinding::mono(0)).expect("ch 0 valid");
        validate_binding_shape(&DeviceBinding::mono(5)).expect("ch 5 valid");
        let err = validate_binding_shape(&DeviceBinding {
            mode: BindingMode::Mono,
            channels: vec![0, 1],
        })
        .expect_err("mono holds exactly one channel");
        assert_eq!(err.code, codes::V6);
    }

    #[test]
    fn empty_binding_rejected() {
        let err = validate_binding_shape(&DeviceBinding {
            mode: BindingMode::Stereo,
            channels: vec![],
        })
        .expect_err("empty binding");
        assert_eq!(err.code, codes::V6);
    }

    #[test]
    fn duplicate_channels_rejected() {
        let err = validate_binding_shape(&DeviceBinding {
            mode: BindingMode::Stereo,
            channels: vec![2, 2],
        })
        .expect_err("duplicates");
        assert_eq!(err.code, codes::V7);
    }

    #[test]
    fn negative_channels_rejected_at_parse() {
        let result = serde_json::from_str::<DeviceBinding>(r#"{"mode":"mono","channels":[-1]}"#);
        assert!(result.is_err());
    }

    #[test]
    fn catalog_id_is_stable_and_prefixed() {
        let a = asio_catalog_id(asio_driver_name());
        let b = asio_catalog_id(asio_driver_name());
        assert_eq!(a, b);
        assert!(a.starts_with("sha256:"));
        assert_eq!(a.len(), "sha256:".len() + 64);

        let split_a = split_catalog_id(
            DeviceBackend::WasapiShared,
            "Windows Audio",
            "{in}",
            "{out}",
            "{container}",
        );
        let split_b = split_catalog_id(
            DeviceBackend::WasapiShared,
            "Windows Audio",
            "{in}",
            "{out}",
            "{container}",
        );
        assert_eq!(split_a, split_b);
    }

    #[test]
    fn catalog_id_varies_with_identity() {
        let base = split_catalog_id(
            DeviceBackend::WasapiShared,
            "Windows Audio",
            "{in}",
            "{out}",
            "{container}",
        );
        // Different container.
        assert_ne!(
            base,
            split_catalog_id(
                DeviceBackend::WasapiShared,
                "Windows Audio",
                "{in}",
                "{out}",
                "{other}"
            )
        );
        // Different backend.
        assert_ne!(
            base,
            split_catalog_id(
                DeviceBackend::WasapiExclusive,
                "Windows Audio (Exclusive Mode)",
                "{in}",
                "{out}",
                "{container}"
            )
        );
        // Different endpoint.
        assert_ne!(
            base,
            split_catalog_id(
                DeviceBackend::WasapiShared,
                "Windows Audio",
                "{in2}",
                "{out}",
                "{container}"
            )
        );
        // ASIO driver name is its identity.
        assert_ne!(asio_catalog_id("Driver A"), asio_catalog_id("Driver B"));
    }

    #[test]
    fn validation_codes_are_unique_and_ordered() {
        assert_eq!(codes::ALL.len(), 34);
        for (i, code) in codes::ALL.iter().enumerate() {
            assert_eq!(*code, format!("V{}", i + 1));
        }
        let mut seen = std::collections::HashSet::new();
        for code in codes::ALL {
            assert!(seen.insert(code), "duplicate code {code}");
        }
    }

    #[test]
    fn a_shared_route_has_one_id_for_both_groupings() {
        // Computed outside of this crate from the native preimage. The engine
        // rejects a route whose tagged container differs by a single byte.
        let (mic, phones) = ("{0.0.1.00000000}.{mic}", "{0.0.0.00000000}.{phones}");
        let container = independent_route_container_id(mic, phones);
        assert_eq!(
            container,
            "independent-route-v1:sha256:eba8173b4f64429886433ff514dfa5e05bd5ca698082bae06509f52e7c485b86"
        );
        assert_ne!(container, independent_route_container_id(phones, mic));

        let mut paired = split_descriptor(DeviceBackend::WasapiShared);
        paired.input_endpoint_id = Some(mic.to_string());
        paired.output_endpoint_id = Some(phones.to_string());
        paired.catalog_id = descriptor_catalog_id(&paired);
        let mut independent = paired.clone();
        independent.container_id = Some(container);
        independent.catalog_id = descriptor_catalog_id(&independent);
        assert_eq!(
            independent.catalog_id,
            "sha256:220e46eda3a2f6fec3c0c78c1bbe8004203db96f7b01d02c35077ccf080d2fe7"
        );
        let route = paired.shared_route().expect("a complete pair");
        assert_eq!(independent.shared_route(), Some(route));
        assert_eq!(route.id(), independent.catalog_id);
        assert_ne!(route.id(), paired.catalog_id);
        let rows = [independent.clone()];
        assert_eq!(route.find(&rows), Some(&independent));
        assert_eq!(route.find(&[independent.clone(), paired.clone()]), None);
        independent.duplex = false;
        assert_eq!(independent.shared_route(), None);
    }

    #[test]
    fn only_complete_shared_windows_endpoints_can_be_regrouped() {
        for backend in DeviceBackend::ALL {
            let shared = backend == DeviceBackend::WasapiShared;
            assert_eq!(descriptor_for(backend).shared_route().is_some(), shared);
            assert_eq!(config_for(backend).shared_route().is_some(), shared);
        }
        let whole = config_for(DeviceBackend::WasapiShared);
        for field in 0..4 {
            let mut config = whole.clone();
            match field {
                0 => config.input_endpoint_id = None,
                1 => config.output_endpoint_id = Some(String::new()),
                2 => config.container_id = None,
                _ => config.juce_type_name = "DirectSound".to_string(),
            }
            assert_eq!(config.shared_route(), None);
        }
    }
}
