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
}

export interface DeviceState {
  status: string;
  driver_name: string;
  sample_rate: number;
  buffer_size: number;
  error_message?: string;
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
  onToggleBypass?: (id: string) => void;
  onDelete?: (id: string) => void;
  onOpenEditor?: (id: string) => void;
  onCloseEditor?: (id: string) => void;
};

export interface PluginLibraryItem {
  name: string;
  developer: string;
  category: string;
  path: string;
}
