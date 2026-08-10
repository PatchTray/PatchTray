import { useCallback, useSyncExternalStore } from "react";

/**
 * Singleton store of normalized parameter values keyed by `${nodeId}:${paramId}`.
 *
 * Designed for `useSyncExternalStore`: each (nodeId, paramId) pair has its own
 * listener set, so a value update re-renders only the single subscribed knob /
 * toggle — not the entire node card. This is critical because the C++ engine
 * pushes parameter changes at audio rate (e.g. when the user moves a control
 * inside the native VST3 editor), and we must not thrash React Flow's reconciler.
 *
 * The store is intentionally framework-agnostic; the React binding lives in the
 * `useParamValue` hook below.
 */
class ParameterStore {
  /** Current normalized value for each key. Defaults to 0 when unset. */
  private values = new Map<string, number>();
  /** Current plain text value for each key. Defaults to empty string. */
  private plainValues = new Map<string, string>();
  /** Per-key listener sets. */
  private listeners = new Map<string, Set<() => void>>();

  subscribe = (key: string, listener: () => void): (() => void) => {
    let set = this.listeners.get(key);
    if (!set) {
      set = new Set();
      this.listeners.set(key, set);
    }
    set.add(listener);
    return () => {
      const s = this.listeners.get(key);
      if (!s) return;
      s.delete(listener);
      if (s.size === 0) this.listeners.delete(key);
    };
  };

  getSnapshot = (key: string): number => {
    return this.values.get(key) ?? 0;
  };

  getPlainSnapshot = (key: string): string => {
    return this.plainValues.get(key) ?? "";
  };

  /** Update a parameter value and notify only subscribers for that key. */
  update(key: string, value: number, plain?: string): void {
    const clamped = Math.max(0, Math.min(1, value));
    const prevValue = this.values.get(key);
    const prevPlain = this.plainValues.get(key);
    
    let changed = false;
    if (prevValue !== clamped) {
      this.values.set(key, clamped);
      changed = true;
    }
    if (plain !== undefined && prevPlain !== plain) {
      this.plainValues.set(key, plain);
      changed = true;
    }
    
    if (changed) {
      this.emit(key);
    }
  }

  /**
   * Bulk-set a value WITHOUT emitting (used for initial hydration).
   * Skips the writes entirely when value/plain are already current, so
   * re-hydrating a node whose values never changed stays allocation-free.
   */
  hydrate(key: string, value: number, plain?: string): void {
    const clamped = Math.max(0, Math.min(1, value));
    const prevValue = this.values.get(key);
    const prevPlain = this.plainValues.get(key);
    if (prevValue === clamped && (plain === undefined || prevPlain === plain)) return;
    this.values.set(key, clamped);
    if (plain !== undefined) {
      this.plainValues.set(key, plain);
    }
  }

  /**
   * Seed a catalog value without replacing a value already owned by the live
   * parameter stream. Returns true only when the key was initialized.
   */
  initializeIfAbsent(key: string, value: number, plain?: string): boolean {
    if (this.values.has(key)) return false;
    this.values.set(key, Math.max(0, Math.min(1, value)));
    if (plain !== undefined) this.plainValues.set(key, plain);
    this.emit(key);
    return true;
  }

  /**
   * Apply an enrichment value seed without reverting a user or plugin move.
   * Missing keys are initialized. Existing keys may receive plain text only
   * while their normalized value still matches the value sampled by native.
   */
  seedIfUnchanged(key: string, sampledValue: number, plain?: string): void {
    const sampled = Math.max(0, Math.min(1, sampledValue));
    if (!this.values.has(key)) {
      this.values.set(key, sampled);
      if (plain !== undefined) this.plainValues.set(key, plain);
      this.emit(key);
      return;
    }
    if (
      plain !== undefined &&
      plain.length > 0 &&
      this.values.get(key) === sampled &&
      (this.plainValues.get(key) ?? "") === ""
    ) {
      this.plainValues.set(key, plain);
      this.emit(key);
    }
  }

  /** Remove a key (e.g. when a plugin node is deleted). */
  remove(key: string): void {
    this.values.delete(key);
    this.plainValues.delete(key);
    this.emit(key);
  }

  private emit(key: string): void {
    const set = this.listeners.get(key);
    if (!set) return;
    // Snapshot to guard against listeners mutating the set during iteration.
    for (const fn of Array.from(set)) fn();
  }
}

export const parameterStore = new ParameterStore();

/**
 * React binding for a single parameter value. Re-renders only the calling
 * component when its specific (nodeId, paramId) value changes.
 *
 * Returns a tuple of [normalizedValue, plainTextValue].
 */
export function useParamValue(nodeId: string, paramId: number): [number, string] {
  const key = `${nodeId}:${paramId}`;

  const subscribe = useCallback(
    (listener: () => void) => parameterStore.subscribe(key, listener),
    [key],
  );

  const getSnapshot = useCallback(
    () => parameterStore.getSnapshot(key),
    [key],
  );

  const getPlainSnapshot = useCallback(
    () => parameterStore.getPlainSnapshot(key),
    [key],
  );

  const value = useSyncExternalStore(subscribe, getSnapshot);
  const plain = useSyncExternalStore(subscribe, getPlainSnapshot);

  return [value, plain];
}
