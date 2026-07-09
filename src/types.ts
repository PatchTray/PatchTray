export interface EngineEvent {
  kind: number;
  code: number;
  message: string;
}

export interface Telemetry {
  cpu_load: number;
  headroom_us: number;
  peak_load: number;
  xrun_count: number;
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
}

export interface LicenseInfo {
  edition: string;
  is_pro: boolean;
  customer_name?: string | null;
  customer_email?: string | null;
  product_name?: string | null;
  status?: string | null;
  last_verified_at?: number | null;
}

/** Nested preferences under settings.json `preferences`. */
export interface AppPreferences {
  ui_scale: number;
  start_with_windows: boolean;
  minimize_to_system_tray: boolean;
  hardware_acceleration: boolean;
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

/**
 * Backend settings document (`%APPDATA%/<identifier>/settings.json`).
 * Validated on the Rust side before save.
 * JSON Schema: json_schema/settings.schema.json
 */
export interface AppSettings {
  /** Optional; backend always rewrites this on save. */
  $schema?: string;
  selected_device: string;
  preferences: AppPreferences;
  plugin_directories: string[];
  setup: SetupState;
  tutorial: TutorialState;
  /** Last selected/saved preset name. Free tier may only use this single preset. */
  active_preset: string;
}

export const SETTINGS_SCHEMA_URL =
  "https://raw.githubusercontent.com/CyR1en/PatchTray/main/json_schema/settings.schema.json";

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
  },
  plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
  // Cold-install default; backend migrates existing files without setup → completed.
  setup: { ...DEFAULT_SETUP_STATE },
  tutorial: { ...DEFAULT_TUTORIAL_STATE },
  active_preset: "",
};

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
  /** Whether this parameter is currently being modulated (e.g. by a macro). */
  isModulated: boolean;
  /** Modulation depth in normalized units, centered on the base value. */
  modDepth: number;
}

export type PatchNodeData = {
  label: string;
  type: "input" | "output" | "plugin";
  path?: string;
  bypassed?: boolean;
  isRouted?: boolean;
  state?: string;
  editorOpen?: boolean;
  channels: number;
  activeChannels?: number[];
  portType?: "mono" | "stereo";
  selectedChannels?: number[];
  driverName?: string;
  onToggleBypass?: (id: string) => void;
  onDelete?: (id: string) => void;
  onOpenEditor?: (id: string, name?: string) => void;
  onCloseEditor?: (id: string) => void;
  onToggleCollapse?: (id: string) => void;
  onSetParam?: (id: string, paramId: number, valueNorm: number) => void;
  onPageChange?: (id: string, page: number) => void;
  onToggleConfigure?: (id: string) => void;
  onUpdateParamGrid?: (id: string, grid: number[]) => void;
  /** Parameter descriptors for this plugin (Phase 7). */
  params?: ParamDescriptor[];
  /** Param IDs assigned to the 6 grid slots; 0 or missing = empty slot. */
  paramGrid?: number[];
  /** Current parameter page (0-based) when params exceed grid capacity. */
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
