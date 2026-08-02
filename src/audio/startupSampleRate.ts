import type {
  AudioDeviceConfig,
  DeviceCapabilities,
  VoiceMeeterObservation,
} from "../types";

export interface StartupSampleRateDecision {
  /** False only while a VoiceMeeter Insert session is waiting for live A1 data. */
  ready: boolean;
  device: AudioDeviceConfig;
  /** The startup preference replaced the saved rate with the observed device rate. */
  matched: boolean;
  /** The saved WASAPI-exclusive buffer is no longer advertised and was repaired. */
  repairedUnsupportedBuffer: boolean;
}

/**
 * Resolve the device request used by the first automatic session apply.
 *
 * Ordinary devices expose their currently observed format as the probe's
 * default rate. VoiceMeeter Insert is special: its authoritative clock is the
 * live A1 device rate, so wait briefly for Remote instead of sending a stale
 * persisted rate into the V19 preflight.
 */
export function resolveStartupSampleRate(
  device: AudioDeviceConfig,
  capabilities: DeviceCapabilities,
  observation: VoiceMeeterObservation | null,
  enabled: boolean,
  voiceMeeterWaitExpired: boolean,
): StartupSampleRateDecision {
  let resolvedDevice = device;
  let repairedUnsupportedBuffer = false;

  // If the driver no longer advertises a persisted WASAPI-exclusive size,
  // sending the stale request only produces a Rust V20 preflight rejection and
  // leaves the app idle. Use the advertised driver default for this first
  // automatic apply (or Device Default when the driver did not expose one),
  // then let App persist it only after the result-bearing apply succeeds.
  // Empirical cadence qualification no longer removes advertised sizes.
  // User-driven applies still require an advertised value and never use this
  // one-shot startup repair.
  if (
    device.backend === "wasapi_exclusive"
    && device.buffer_size_samples !== null
    && !capabilities.buffer_sizes_samples.includes(device.buffer_size_samples)
  ) {
    const advertisedDefault = capabilities.default_buffer_size_samples;
    const replacementBuffer = advertisedDefault !== null
      && capabilities.buffer_sizes_samples.includes(advertisedDefault)
      ? advertisedDefault
      : null;
    resolvedDevice = { ...device, buffer_size_samples: replacementBuffer };
    repairedUnsupportedBuffer = true;
  }

  if (!enabled) {
    return {
      ready: true,
      device: resolvedDevice,
      matched: false,
      repairedUnsupportedBuffer,
    };
  }

  let observedRateHz = capabilities.default_sample_rate_hz;
  if (capabilities.vm_profile !== null) {
    const liveVoiceMeeterRate = observation?.status === "connected"
      && observation.option_sample_rate_hz > 0
      ? observation.a1_sample_rate_hz
      : null;

    if (liveVoiceMeeterRate !== null && liveVoiceMeeterRate !== undefined) {
      observedRateHz = liveVoiceMeeterRate;
    } else if (!voiceMeeterWaitExpired && observation?.status !== "unavailable" && observation?.status !== "disconnected") {
      return {
        ready: false,
        device: resolvedDevice,
        matched: false,
        repairedUnsupportedBuffer,
      };
    }
  }

  // Preserve the configured request when probing cannot establish a usable
  // supported rate. The backend remains authoritative for validation/fallback.
  if (
    observedRateHz === null
    || !capabilities.sample_rates_hz.includes(observedRateHz)
  ) {
    return {
      ready: true,
      device: resolvedDevice,
      matched: false,
      repairedUnsupportedBuffer,
    };
  }

  if (resolvedDevice.sample_rate_hz === observedRateHz) {
    return {
      ready: true,
      device: resolvedDevice,
      matched: false,
      repairedUnsupportedBuffer,
    };
  }

  return {
    ready: true,
    device: { ...resolvedDevice, sample_rate_hz: observedRateHz },
    matched: true,
    repairedUnsupportedBuffer,
  };
}
