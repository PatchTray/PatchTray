import type { DeviceState } from "../types";

/** True when PatchTray still holds the device identity while audio is muted. */
export function isHeldMutedSession(state: DeviceState): boolean {
  return state.status === "Disconnected"
    || (state.status === "Error" && state.retry_delay_ms != null);
}

/**
 * Driver text shown by device I/O cards and the audio settings status card.
 * A terminal Error may retain a diagnostic driver name even though no session
 * is held, so that state must display as no open device.
 */
export function displayedDeviceDriver(
  state: DeviceState,
  selectedDevice: string,
): string {
  if (state.status === "Running" || isHeldMutedSession(state)) {
    return state.driver_name || selectedDevice || "No audio device open";
  }
  return "No audio device open";
}
