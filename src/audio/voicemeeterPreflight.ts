import type { DeviceCapabilities, VoiceMeeterObservation } from "../types";

/**
 * V19 presentation preflight for a recognized VoiceMeeter Insert device.
 * Rust repeats this check against its freshest Remote snapshot immediately
 * before accepting the complete session transaction.
 */
export function voiceMeeterRateMismatchMessage(
  requestedRateHz: number | null,
  capabilities: DeviceCapabilities,
  observation?: VoiceMeeterObservation | null,
): string | null {
  if (
    capabilities.vm_profile === null ||
    !observation ||
    observation.status !== "connected" ||
    observation.option_sample_rate_hz <= 0
  ) {
    return null;
  }

  const deviceRateHz = requestedRateHz ?? capabilities.default_sample_rate_hz;
  const voiceMeeterRateHz = observation.a1_sample_rate_hz;
  if (deviceRateHz === null || voiceMeeterRateHz === null || deviceRateHz === voiceMeeterRateHz) {
    return null;
  }

  return `VoiceMeeter A1 is running at ${voiceMeeterRateHz} Hz, but PatchTray Insert is at ${deviceRateHz} Hz. Match the rates before opening Insert.`;
}
