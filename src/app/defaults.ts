import type { DeviceState, Telemetry } from "../types";

export const INITIAL_TELEMETRY: Telemetry = {
  cpu_load: 0,
  headroom_us: 0,
  peak_load: 0,
  xrun_count: 0,
  dsp_xrun_count: 0,
  device_xrun_count: -1,
};

export const INITIAL_DEVICE_STATE: DeviceState = {
  status: "Stopped",
  driver_name: "No audio device open",
  sample_rate: 0,
  buffer_size: 0,
  input_latency: 0,
  output_latency: 0,
};
