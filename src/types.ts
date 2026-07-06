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

export type PatchNodeData = {
  label: string;
  type: "input" | "output" | "plugin";
  path?: string;
  bypassed?: boolean;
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
};

export interface PluginLibraryItem {
  name: string;
  developer: string;
  category: string;
  path: string;
}
