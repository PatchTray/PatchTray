export interface EngineEvent {
  kind: number;
  code: number;
  message: string;
}

/** Runtime MIDI input row. Identity is always the backend identifier, never the display name. */
export interface MidiInputDescriptor {
  identifier: string;
  name: string;
  protocol: string;
  available: boolean;
}

export interface MidiInputCatalog {
  revision: number;
  inputs: MidiInputDescriptor[];
}

/** Persisted binding for a MIDI input node (preset schema v3). */
export interface MidiBinding {
  identifier: string;
  name: string;
  protocol: string;
}

export type MidiSourceStatus =
  | "missing"
  | "opening"
  | "connected"
  | "disconnected"
  | "reconnecting"
  | "error";

export interface MidiSourceActivity {
  recent_message_count: number;
  last_event_age_ms: number | null;
  overflow_count: number;
  /**
   * Messages seen since the source opened. `recent_message_count` is a delta
   * over one 33 ms publish window, so it returns to the same small value poll
   * after poll during sustained play; only this cumulative counter reliably
   * distinguishes "still receiving" from "stopped". Absent until the first
   * activity event arrives.
   */
  total_message_count?: number;
}

export type MidiControlMessageKind =
  | "cc"
  | "note"
  | "pitch_bend"
  | "channel_pressure"
  | "program_change";

export interface MidiControlMessage {
  kind: MidiControlMessageKind;
  /** Present only for CC, note, and program-change messages. */
  number?: number;
}

export interface MidiControlSource {
  /** Exact native identifier. Display names are never matching authority. */
  device_identifier: string;
  protocol: "midi1";
  device_name?: string;
}

export interface MidiControlMatch {
  /** User-facing MIDI channel number, or null for any channel. */
  channel: number | null;
  message: MidiControlMessage;
}

export type MidiControlContinuousMode =
  | "absolute"
  | "relative_twos_complement"
  | "relative_binary_offset";

export interface MidiControlContinuousTransform {
  mode: MidiControlContinuousMode;
  pickup: boolean;
  invert: boolean;
  min: number;
  max: number;
  /** Percentage points per encoder unit. */
  sensitivity: number;
}

export type MidiControlDiscreteBehavior =
  | "toggle"
  | "momentary"
  | "on_only"
  | "off_only";

export interface MidiControlDiscreteTransform {
  behavior: MidiControlDiscreteBehavior;
}

export type MidiControlTarget =
  | { type: "node_param"; node_id: string; param_id: number }
  | { type: "node_action"; node_id: string; action: "bypass" | "mute" };

export interface MidiControlBinding {
  id: string;
  enabled: boolean;
  source: MidiControlSource;
  match: MidiControlMatch;
  transform: MidiControlContinuousTransform | MidiControlDiscreteTransform;
  target: MidiControlTarget;
}

/**
 * Presets preserve invalid records verbatim until the user explicitly removes
 * or corrects them. Valid records narrow through `isMidiControlBinding`.
 */
export type MidiControlBindingRecord = unknown;

export type MidiControlIssueCode =
  | "BIND_INVALID_ROOT"
  | "BIND_UNSUPPORTED_VERSION"
  | "BIND_INVALID_RECORD"
  | "BIND_LIMIT_REACHED"
  | "BIND_DUPLICATE_SOURCE"
  | "BIND_DUPLICATE_TARGET"
  | "BIND_UNKNOWN_NODE"
  | "BIND_PARAM_NOT_ELIGIBLE"
  | "BIND_ACTION_UNSUPPORTED"
  | "BIND_SOURCE_MISMATCH"
  | "BIND_BAD_RANGE";

export interface MidiControlIssue {
  code: MidiControlIssueCode | string;
  message?: string;
  binding_id?: string;
  binding_index?: number;
}

export interface MidiControlApplyResult {
  applied_count: number;
  issues: MidiControlIssue[];
}

export interface MidiLearnCandidate {
  token: string | number;
  device_identifier: string;
  device_name: string;
  protocol: "midi1";
  channel: number;
  message: MidiControlMessage;
  settled: boolean;
}

export type MidiLearnSessionState =
  | "capturing_source"
  | "confirming"
  | "cancelled"
  | "expired"
  | "error";

export interface MidiLearnSessionEvent {
  token: string | number;
  state: MidiLearnSessionState;
  code?: string;
  error_code?: string;
  message?: string;
}

export interface MidiRuntimeControlEvent {
  node_id: string;
  action: "bypass" | "mute";
  value: boolean;
}

export interface MidiRuntimeControlBatchEvent {
  updates: MidiRuntimeControlEvent[];
}

export interface MidiControlDeviceState {
  device_identifier: string;
  state: MidiSourceStatus | "closed" | "available";
  error_code?: string;
  reasons?: Array<"graph_route" | "enabled_binding" | "active_learn">;
}

export interface MidiControlStateEvent {
  applied_count?: number;
  issues?: MidiControlIssue[];
  error_code?: string;
  bindings?: Array<{ id: string; active: boolean; error_code?: string }>;
  devices?: MidiControlDeviceState[];
  sources?: MidiControlDeviceState[];
}

export interface MidiControlActivityEvent {
  binding_id?: string;
  node_id?: string;
  action?: "bypass" | "mute";
  count?: number;
  matched_count?: number;
  pickup_wait_count?: number;
  /** Latest matching controller and target positions, both normalized 0..1. */
  controller_norm?: number;
  target_norm?: number;
  dispatch_count?: number;
  total_dispatch_count?: number;
  tap_overflow_count?: number;
  edge_overflow_count?: number;
}

export interface PluginMidiCapabilities {
  status: "pending" | "ready" | "error";
  accepts_midi?: boolean;
  produces_midi?: boolean;
  is_midi_effect?: boolean;
  supports_mpe?: boolean;
  error?: string;
}

/** Runtime-only result of VST3 safety preflight/hosting for one canvas node. */
export interface PluginLoadFailure {
  status: "error" | "quarantined";
  code?: string;
  message: string;
  probe_status?: string;
  stage?: string;
  retryable?: boolean;
}

export interface MidiChannelFilter {
  /** User-facing MIDI channel numbers. Empty/absent means all channels. */
  channels?: number[];
}

export type GraphEdgeData =
  | { kind: "audio" }
  | { kind: "midi"; filter?: MidiChannelFilter };

export interface Telemetry {
  cpu_load: number;
  headroom_us: number;
  peak_load: number;
  /** Aggregate retained for compatibility (DSP + supported device xruns). */
  xrun_count: number;
  /** PatchTray callback processing exceeded its block deadline. */
  dsp_xrun_count?: number;
  /** Native driver discontinuities; -1 when the backend cannot report them. */
  device_xrun_count?: number;
  in_peak_l?: number;
  in_peak_r?: number;
  in_rms_l?: number;
  in_rms_r?: number;
  out_peak_l?: number;
  out_peak_r?: number;
  out_rms_l?: number;
  out_rms_r?: number;
}

export interface DeviceState {
  status: string;
  driver_name: string;
  sample_rate: number;
  buffer_size: number;
  error_message?: string;
  input_latency?: number;
  output_latency?: number;
  backend?: DeviceBackend;
  juce_type_name?: string;
  display_name?: string;
  input_endpoint_id?: string | null;
  output_endpoint_id?: string | null;
  container_id?: string | null;
  session_generation?: number;
  active_input_channels?: number[];
  active_output_channels?: number[];
  error_code?: string | null;
  retry_delay_ms?: number | null;
}

export interface LicenseInfo {
  edition: string;
  is_pro: boolean;
  management_mode?: "admin" | "customer" | null;
  provider?: string | null;
  customer_name?: string | null;
  customer_email?: string | null;
  product_name?: string | null;
  status?: string | null;
  last_verified_at?: number | null;
  max_activations?: number | null;
  refresh_after?: number | null;
  valid_until?: number | null;
}

export interface LicenseRecoveryRequestResult {
  message: string;
  expires_in_seconds: number;
}

/** UI font size preset persisted under `preferences.font_size`. */
export type FontSizeSetting = "small" | "default" | "large";

/** Nested preferences under settings.json `preferences`. */
export interface AppPreferences {
  ui_scale: number;
  start_with_windows: boolean;
  minimize_to_system_tray: boolean;
  hardware_acceleration: boolean;
  /** Missing on older files; anything except explicit false uses the default-on policy. */
  match_device_sample_rate_on_startup?: boolean;
  /** UI font family; empty string = app default stack. */
  font_family_ui: string;
  /** Monospace font family; empty string = app default stack. */
  font_family_mono: string;
  /** UI font size preset. */
  font_size: FontSizeSetting;
}

/**
 * First-run setup wizard gate under settings.json `setup`.
 * Cold install (missing settings.json) → completed: false.
 * Existing files without a setup key migrate to completed: true on load.
 */
export interface SetupState {
  completed: boolean;
  /** ISO-8601 timestamp when setup finished or was skipped. */
  completed_at?: string | null;
  skipped: boolean;
}

export interface TutorialState {
  completed: boolean;
  completed_at?: string | null;
  skipped: boolean;
  /** 0 = not in progress; 1–5 = last active step */
  current_step: number;
}

/** Modifier bitmask bits for {@link KeyBinding.mod} (mirrors Rust KEYBINDING_MOD_*). */
export const KEYBINDING_MOD = {
  CTRL: 1,
  ALT: 2,
  SHIFT: 4,
  META: 8,
} as const;

/**
 * One keybinding entry in a command's array under settings.json `keybindings`
 * (additive v2 field; the Rust backend validates on save).
 *
 * - Exactly one of `code` (physical `KeyboardEvent.code`, e.g. `"KeyA"`) or
 *   `key` (logical `KeyboardEvent.key`, e.g. `"a"`) must be present.
 * - `mod` is a bitmask over Ctrl=1, Alt=2, Shift=4, Meta=8 (0 = none).
 * - `shift` is an explicit shift flag; when both are present it must agree
 *   with the Shift bit of `mod`.
 */
export interface KeyBinding {
  /** Physical key code (`KeyboardEvent.code`), e.g. `"KeyA"` / `"Digit1"`. */
  code?: string;
  /** Logical key (`KeyboardEvent.key`), e.g. `"a"` / `"Enter"`. */
  key?: string;
  /** Modifier bitmask (Ctrl=1, Alt=2, Shift=4, Meta=8); 0..=15. */
  mod?: number;
  /** Explicit shift flag; must agree with `mod`'s Shift bit when both present. */
  shift?: boolean;
}

/**
 * Backend settings document (`%APPDATA%/<identifier>/settings.json`).
 * Validated on the Rust side before save.
 * JSON Schema: json_schema/settings.schema.json
 */
export interface AppSettings {
  /** Optional; backend always rewrites this on save. */
  $schema?: string;
  /**
   * Persistence format version. Absent = v1 (legacy flat `selected_device`);
   * 2 = structured `audio_device` (see {@link AppSettingsV2}).
   */
  schema_version?: 1 | 2;
  /**
   * @deprecated v1 legacy flat ASIO driver name. Retained for read
   * compatibility; v2 persists {@link AppSettings.audio_device} instead.
   * Migration rules: docs/general-device-io-plan.md §5.2.
   */
  selected_device: string;
  /**
   * v2 structured audio device config (`null` = no device selected). Always
   * written on v2 saves; absent on v1 files.
   */
  audio_device?: AudioDeviceConfig | null;
  preferences: AppPreferences;
  plugin_directories: string[];
  setup: SetupState;
  tutorial: TutorialState;
  /**
   * Editable per-command keybinding overrides: command id → array of 0–2
   * {@link KeyBinding}s, mirroring the `GraphShortcutMap` the settings UI
   * edits. An empty array explicitly unbinds the command. Missing on older
   * documents / empty map = no overrides (app defaults); documents written
   * by the pre-array implementation (one binding object per command) are
   * migrated to one-element arrays by the backend on load.
   * On update, an omitted/null value preserves the persisted map, an empty
   * object resets all overrides, and a map replaces it (see
   * {@link SettingsUpdate}).
   */
  keybindings?: Record<string, KeyBinding[]>;
  /**
   * Last selected/saved preset name. Free tier may only use this single preset.
   *
   * Read-only from the frontend: the backend writes it after an authorized
   * preset save, load, rename, or delete, and rejects it as an input. See
   * {@link SettingsUpdate}.
   */
  readonly active_preset: string;
}

/**
 * The v2 settings document `update_settings` accepts, without `active_preset`,
 * which is entitlement state owned by the backend.
 */
export type SettingsUpdate = Omit<AppSettingsV2, "active_preset">;

export const SETTINGS_SCHEMA_URL =
  "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json";

export const DEFAULT_SETUP_STATE: SetupState = {
  completed: false,
  completed_at: null,
  skipped: false,
};

export const DEFAULT_TUTORIAL_STATE: TutorialState = {
  completed: false,
  completed_at: null,
  skipped: false,
  current_step: 0,
};

export const DEFAULT_APP_SETTINGS: AppSettings = {
  $schema: SETTINGS_SCHEMA_URL,
  selected_device: "",
  preferences: {
    ui_scale: 100,
    start_with_windows: false,
    minimize_to_system_tray: true,
    hardware_acceleration: true,
    match_device_sample_rate_on_startup: true,
    font_family_ui: "",
    font_family_mono: "",
    font_size: "default",
  },
  plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
  // Cold-install default; backend migrates existing files without setup → completed.
  setup: { ...DEFAULT_SETUP_STATE },
  tutorial: { ...DEFAULT_TUTORIAL_STATE },
  keybindings: {},
  active_preset: "",
};

/* -------------------------------------------------------------------------- */
/* General Device I/O — Phase 0 contracts (docs/general-device-io-plan.md §5) */
/*                                                                            */
/* These are wire/persistence formats shared with the Rust backend (serde)    */
/* and the C++ engine, so keys are snake_case by design.                      */
/* -------------------------------------------------------------------------- */

/**
 * Stable PatchTray backend enum (§3.1). Persisted; mirrors the Rust serde
 * DTOs. Kernel Streaming and any other type is unsupported (validation V2).
 */
export type DeviceBackend =
  | "asio"
  | "wasapi_shared"
  | "wasapi_exclusive"
  | "wasapi_low_latency"
  | "direct_sound";

/**
 * §3.1 backend → exact JUCE 8.0.14 AudioIODeviceType name.
 * Cross-type combinations (e.g. backend "asio" with "Windows Audio") are
 * invalid; enforced by the JSON schemas (if/then per backend) and by Rust.
 */
export const JUCE_TYPE_NAME = {
  asio: "ASIO",
  wasapi_shared: "Windows Audio",
  wasapi_exclusive: "Windows Audio (Exclusive Mode)",
  wasapi_low_latency: "Windows Audio (Low Latency Mode)",
  direct_sound: "DirectSound",
} as const satisfies Record<DeviceBackend, string>;

/** Exact JUCE type-name strings (values of {@link JUCE_TYPE_NAME}). */
export type JuceTypeName = (typeof JUCE_TYPE_NAME)[DeviceBackend];

/**
 * §5.1 runtime device catalog row. Runtime only — catalog IDs are hashes for
 * comparison, not durable hardware identifiers, and names never participate
 * in pairing or identity.
 */
export interface DeviceDescriptor {
  /** Hash of backend-native identity. */
  catalog_id: string;
  backend: DeviceBackend;
  /** Exact JUCE type name; must equal `JUCE_TYPE_NAME[backend]`. */
  juce_type_name: JuceTypeName;
  display_name: string;
  /** IMMDevice ID; identity, not display. */
  input_endpoint_id: string | null;
  output_endpoint_id: string | null;
  /** PKEY_Device_ContainerId GUID. */
  container_id: string | null;
  /** Presentation / current JUCE create token. */
  input_endpoint_name: string | null;
  output_endpoint_name: string | null;
  input_direct_sound_guid: string | null;
  output_direct_sound_guid: string | null;
  /** The end is one of a virtual cable, by its driver's hardware ID. */
  input_virtual_cable: boolean;
  output_virtual_cable: boolean;
  duplex: boolean;
  /** `virtual_cable_loop`: both ends of one virtual cable; never opened. */
  unavailable_reason:
    | "capture_only"
    | "render_only"
    | "virtual_cable_loop"
    | null;
}

/** Last native catalog event retained by the app for picker remounts. */
export interface DeviceCatalogSnapshot {
  revision: number;
  descriptors: DeviceDescriptor[];
}

/** §5.1 runtime capabilities snapshot for one catalog row. */
export interface DeviceCapabilities {
  catalog_id: string;
  capability_revision: number;
  input_channel_names: string[];
  output_channel_names: string[];
  sample_rates_hz: number[];
  buffer_sizes_samples: number[];
  default_sample_rate_hz: number | null;
  default_buffer_size_samples: number | null;
  has_control_panel: boolean;
  vm_profile: "banana_insert" | "potato_insert" | null;
  vm_observability: "unavailable" | "disconnected" | "connected";
  /** Runtime presentation warning; never persisted or sent to native. */
  vm_layout_warning?: string | null;
  /**
   * Covers directional counts and normalized channel names. Affinity
   * metadata, not a replacement for endpoint/container IDs.
   */
  layout_fingerprint: string;
}

/**
 * §5.1 VoiceMeeter observation snapshot. Runtime only — never written to
 * settings or presets; consumers discard stale `observation_generation`s.
 */
export interface VoiceMeeterObservation {
  status: "unavailable" | "disconnected" | "connected";
  voicemeeter_type: 1 | 2 | 3 | null;
  /** Option.sr; 0 = stopped/restarting. */
  option_sample_rate_hz: number;
  /** Bus[0].device.name */
  a1_device_name: string | null;
  /** Bus[0].device.sr */
  a1_sample_rate_hz: number | null;
  /** Patch.Insert[k], exact VM map width. */
  patch_insert: boolean[];
  observation_generation: number;
}

/**
 * §5.2 persisted settings `audio_device` object (schema_version 2).
 * Endpoint IDs plus container ID select WASAPI/DirectSound; ASIO uses its
 * exact driver name. `display_name` and endpoint names are convenience
 * copies only. Null rate/buffer means the §3.5 policy.
 */
export interface AudioDeviceConfig {
  backend: DeviceBackend;
  /** Must equal `JUCE_TYPE_NAME[backend]` (cross-type configs are invalid). */
  juce_type_name: JuceTypeName;
  display_name: string;
  input_endpoint_id: string | null;
  output_endpoint_id: string | null;
  container_id: string | null;
  input_endpoint_name: string | null;
  output_endpoint_name: string | null;
  sample_rate_hz: number | null;
  buffer_size_samples: number | null;
  auto_reconnect: boolean;
  last_layout_fingerprint: string | null;
}

/**
 * §5.3 per-preset device affinity. Warns about semantic reuse; it does NOT
 * override the global selected device.
 */
export interface DeviceAffinity {
  backend: DeviceBackend;
  /** Must equal `JUCE_TYPE_NAME[backend]`. */
  juce_type_name: JuceTypeName;
  input_endpoint_id: string | null;
  output_endpoint_id: string | null;
  container_id: string | null;
  input_endpoint_name: string | null;
  output_endpoint_name: string | null;
  layout_fingerprint: string;
}

export type DeviceBindingMode = "mono" | "stereo";

/**
 * §5.3 per-I/O-node device channel binding.
 * `channels` are unique, ascending, absolute, zero-based device indices.
 * `mono` = exactly one channel; `stereo` = exactly two adjacent channels
 * `[2n, 2n+1]` (reversed or cross-pair bindings are invalid). Adjacency and
 * ascending order are enforced in Rust/preflight, not expressible in the
 * JSON Schema.
 */
export interface DeviceBinding {
  mode: DeviceBindingMode;
  channels: number[];
}

/** §5.3 persisted graph connection (one per-channel audio route). */
export type PresetGraphConnection =
  | {
      kind?: "audio";
      source: string;
      source_channel: number;
      target: string;
      target_channel: number;
    }
  | {
      kind: "midi";
      source: string;
      target: string;
      filter?: MidiChannelFilter;
    };

/** §5.3 persisted graph node (schema_version 2). */
export interface PresetGraphNodeV2 {
  id: string;
  type: "input" | "output" | "plugin";
  num_inputs: number;
  num_outputs: number;
  /**
   * Required on input/output nodes and forbidden on plugin nodes (§5.3
   * rule 1). Optional here only because TS cannot express the per-type
   * requirement structurally; enforced by the preset schema (v2 branch) and
   * by Rust. For input nodes `num_outputs`, for output nodes `num_inputs`,
   * equals `device_binding.channels.length` (§5.3 rule 4).
   */
  device_binding?: DeviceBinding;
  path?: string;
  /** User-defined input/output display name (§5.3). Absent → the node-type default. */
  label?: string;
  state?: string;
  bypassed?: boolean;
  muted?: boolean;
  /** @deprecated v1 read compatibility; mapped to `device_binding` on load. */
  portType?: "mono" | "stereo";
  /** @deprecated v1 read compatibility; mapped to `device_binding` on load. */
  selectedChannels?: number[];
}

/** §5.3 persisted preset graph document (schema_version 2). */
export interface PresetGraphV2 {
  $schema?: string;
  schema_version: 2;
  device_affinity: DeviceAffinity;
  nodes: PresetGraphNodeV2[];
  connections: PresetGraphConnection[];
  latency_samples?: number;
}

export interface PresetMidiInputNodeV3 {
  id: string;
  type: "midi_input";
  x?: number;
  y?: number;
  label?: string;
  midi_binding: MidiBinding;
}

/** Canonical preset graph written by the frontend after a v1/v2 in-memory migration. */
export interface PresetGraphV3 {
  $schema?: string;
  schema_version: 3;
  device_affinity?: DeviceAffinity;
  nodes: Array<PresetGraphNodeV2 | PresetMidiInputNodeV3>;
  connections: PresetGraphConnection[];
  latency_samples?: number;
}

/** Canonical preset graph written by builds with host-control bindings. */
export interface PresetGraphV4
  extends Omit<PresetGraphV3, "schema_version"> {
  schema_version: 4;
  midi_control_bindings: MidiControlBindingRecord[];
}

/**
 * §5.2 persisted settings document (schema_version 2). `audio_device` may be
 * `null` (no device selected). v1 `selected_device` migrates to an `asio`
 * config per the §5.2 rules; v2 saves serialize v2 only and do not continue
 * writing the deprecated `selected_device`.
 */
export interface AppSettingsV2
  extends Omit<AppSettings, "schema_version" | "audio_device" | "selected_device"> {
  schema_version: 2;
  audio_device: AudioDeviceConfig | null;
  /** @deprecated v2 saves do not write this; accepted on transitional reads. */
  selected_device?: string;
}

/** Widget kind chosen by the descriptor classifier (mirrors C++ `WidgetType`). */
export type WidgetType =
  | "Knob"
  | "Toggle"
  | "Segmented"
  | "Dropdown"
  | "Meter"
  | "Hidden"
  | "Bypass"
  | "Preset";

/** Parameter taper / scaling curve (mirrors C++ `TaperType`). */
export type TaperType = "Linear" | "Log" | "Bipolar";

/**
 * Parameter descriptor — mirrors the C++ `ParamDescriptor` struct shipped across
 * the FFI boundary. All numeric values are normalized to [0,1] unless noted.
 */
export interface ParamDescriptor {
  id: number;
  title: string;
  shortTitle: string;
  units: string;
  defaultValueNormalized: number;
  currentValueNormalized: number;
  /** Number of discrete steps; 0 = continuous. */
  stepCount: number;
  unitId: number;
  unitName: string;
  /** Bitfield of VST3 parameter flags (kCanAutomate, kIsBypass, ...). */
  flags: number;
  widgetType: WidgetType;
  taper: TaperType;
  /** Labels for discrete/segmented/dropdown widgets. Empty for continuous. */
  discreteOptions: string[];
  /** Pre-formatted human-readable plain value (e.g. "-6.0 dB", "1.00:1"). */
  currentValuePlain: string;
  /** Plug-in-reported plain values at normalized 0 and 1, when hydrated. */
  plainMinimum?: string;
  plainMaximum?: string;
  /** Whether this parameter is currently being modulated (e.g. by a macro). */
  isModulated: boolean;
  /** Modulation depth in normalized units, centered on the base value. */
  modDepth: number;
  /**
   * Auto-page recommendation from native discovery: true when the engine
   * curates this param for the node grid. `prioritizeCommonNodeParams` ranks
   * curated params ahead of common-title matches when auto-populating pages.
   */
  isCurated: boolean;
  /**
   * Deep display metadata readiness: true when the native side has hydrated
   * full display info (options, units, plain-value text) for this param.
   * Lightweight discovery entries carry id/title only until deep hydration.
   */
  isHydrated: boolean;
}

/** Number of parameter slots on each node page (2×3 grid). */
export const PARAM_GRID_SLOTS = 6;

/** Hard upper bound on parameter pages per node (hard five-page model). */
export const MAX_PARAM_PAGES = 5;

/** Maximum params assignable across all pages (2×3 grid × 5 pages). */
export const MAX_CURATED_PARAMS = PARAM_GRID_SLOTS * MAX_PARAM_PAGES;

/**
 * One page of grid slot assignments: param IDs in fixed 6-slot order.
 * Sentinel `-1` means empty slot. Length is always `PARAM_GRID_SLOTS` after normalize.
 */
export type ParamPageGrid = number[];

/**
 * Sparse page-aware customization map.
 * Index = 0-based page.
 * - `null` / missing entry = auto-populate that page from ordered eligible params.
 * - Explicit grid (including all `-1`) = user-configured page; all `-1` is cleared
 *   (empty slots), not the same as auto.
 * Normalization clamps the map to at most `MAX_PARAM_PAGES` pages.
 */
export type ParamPages = Array<ParamPageGrid | null | undefined>;


export type PatchNodeData = {
  /**
   * Display title on the node. For plugins this is the library/product name
   * (or path-stem / "VST3 Plugin" fallback after restore).
   */
  label: string;
  type: "input" | "output" | "plugin" | "midi_input";
  path?: string;
  /**
   * Phase D: persisted plugin display name (UI-only, merged into presets).
   * Initialized from the plugin library name when the node is created.
   * When absent on load, `label` is derived from path stem or "VST3 Plugin".
   */
  pluginLabel?: string;
  bypassed?: boolean;
  muted?: boolean;
  isRouted?: boolean;
  state?: string;
  editorOpen?: boolean;
  channels: number;
  activeChannels?: number[];
  portType?: "mono" | "stereo";
  selectedChannels?: number[];
  /**
   * General Device I/O (§5.3): per-I/O-node device channel binding.
   * Supersedes legacy `portType`/`selectedChannels` on v2 graphs; only
   * meaningful on input/output nodes.
   */
  device_binding?: DeviceBinding;
  /** Runtime-only validation message for a binding that cannot be applied. */
  bindingError?: string;
  driverName?: string;
  /**
   * Runtime-only: the session owns this exact device but is muted and holding it
   * (a V17 VoiceMeeter engine stop, or a disconnect awaiting reconnect). The
   * device is still selected, so `driverName` alone cannot distinguish this from
   * a healthy session.
   */
  sessionMuted?: boolean;
  /** Persisted exact MIDI source binding; meaningful only for midi_input nodes. */
  midi_binding?: MidiBinding;
  /** Runtime catalog used by the node configuration select. Never persisted. */
  midiInputs?: MidiInputDescriptor[];
  /** Runtime source lifecycle and bounded activity telemetry. Never persisted. */
  midiStatus?: MidiSourceStatus;
  midiErrorCode?: string;
  midiActivity?: MidiSourceActivity;
  /** Runtime processor facts. These are never persisted as routing authority. */
  midiCapabilities?: PluginMidiCapabilities;
  /** Runtime-only hosting failure. Never serialized into a preset graph. */
  pluginLoadFailure?: PluginLoadFailure;
  /** Commits a user-defined node display name. */
  onRename?: (id: string, label: string) => void;
  onToggleBypass?: (id: string) => void;
  onToggleMute?: (id: string) => void;
  onDelete?: (id: string) => void;
  onOpenEditor?: (id: string, name?: string) => void;
  onCloseEditor?: (id: string) => void;
  onToggleCollapse?: (id: string) => void;
  onSetParam?: (id: string, paramId: number, valueNorm: number) => void;
  onPageChange?: (id: string, page: number) => void;
  onToggleConfigure?: (id: string) => void;
  onMidiBindingChange?: (id: string, binding: MidiBinding) => void;
  onMidiPanic?: (target: { kind: "plugin" | "source" | "all"; node_id?: string; identifier?: string }) => void;
  /**
   * Update the 6-slot customization for a specific page (page-aware).
   * `page` is 0-based; `grid` is length-6 param IDs (`-1` = empty).
   * Pass `null` for `grid` to reset that page back to auto-population
   * (distinct from writing an all-`-1` grid, which keeps it explicitly empty).
   */
  onUpdateParamGrid?: (id: string, page: number, grid: ParamPageGrid | null) => void;
  /**
   * Reset all page customizations (paramPages + pageCount) for a node back to
   * auto-derived pagination.
   */
  onResetParamPages?: (id: string) => void;
  /**
   * Append a user page: empty 6-slot grid + persisted `pageCount`.
   * Navigates to the new page after add.
   */
  onAddParamPage?: (id: string) => void;
  /**
   * @deprecated Transitional runtime catalog. New events install descriptors
   * in pluginParamCatalogStore and never write this React Flow node field.
   */
  params?: ParamDescriptor[];
  /**
   * Page-aware param slot customizations.
   * Prefer this over legacy flat `paramGrid`.
   */
  paramPages?: ParamPages;
  /**
   * @deprecated Legacy flat 6-slot grid (page 0 only). Accepted on load and
   * normalized into `paramPages[0]`; not written on new saves.
   */
  paramGrid?: number[];
  /**
   * User-defined minimum page count (persisted, hard 1..5 bound). When set,
   * total pages is max(derived-from-params, pageCount), capped at 5. Absent →
   * pure derived pagination.
   */
  pageCount?: number;
  /** Current parameter page (0-based, always < MAX_PARAM_PAGES). */
  currentPage?: number;
  /** Whether the parameter grid is collapsed to a single summary row. */
  collapsed?: boolean;
  /** Whether the node is in "configure" mode (grid slots editable). */
  configureMode?: boolean;
  /** Plugin's own latency in samples (Phase 6). */
  latency?: number;
};

export interface PluginLibraryItem {
  name: string;
  developer: string;
  category: string;
  path: string;
}
