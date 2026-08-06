import { useSyncExternalStore } from "react";
import type { Telemetry } from "../types";
import { INITIAL_TELEMETRY } from "../app/defaults";

/**
 * Latest engine telemetry, push-updated at ~30 Hz by useEngineEvents.
 *
 * Kept OUTSIDE React state so a telemetry tick no longer re-renders the whole
 * App tree; only components that actually display telemetry subscribe.
 * Mirrors the ioMeterStore/parameterStore push pattern.
 */
class TelemetryStore {
  private value: Telemetry = INITIAL_TELEMETRY;
  private listeners = new Set<() => void>();

  get(): Telemetry {
    return this.value;
  }

  set(next: Telemetry): void {
    this.value = next;
    for (const listener of this.listeners) listener();
  }

  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
}

export const telemetryStore = new TelemetryStore();

export function useTelemetry(): Telemetry {
  return useSyncExternalStore(
    (listener) => telemetryStore.subscribe(listener),
    () => telemetryStore.get(),
  );
}
