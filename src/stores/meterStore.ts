/**
 * Direct-DOM meter store — no React re-renders on value updates.
 *
 * Mirrors the proven `IOPanel.tsx` 60fps pattern: the audio engine pushes meter
 * values at ~30Hz, and we write them straight to a subscribed DOM element via a
 * ref-held callback. React never re-renders on meter updates, so a node card
 * hosting 6 meters stays completely still while the bars move.
 *
 * Each meter registers a callback keyed by `${nodeId}:${paramId}`. The callback
 * receives `(valueNorm, plain)` and is expected to mutate a ref'd DOM node's
 * style directly (e.g. set `height` or `width`).
 */
export type MeterCallback = (valueNorm: number, plain: string) => void;

class MeterStore {
  private callbacks = new Map<string, MeterCallback>();

  subscribe(key: string, callback: MeterCallback): () => void {
    this.callbacks.set(key, callback);
    return () => {
      if (this.callbacks.get(key) === callback) {
        this.callbacks.delete(key);
      }
    };
  }

  unsubscribe(key: string): void {
    this.callbacks.delete(key);
  }

  /** Called by the engine-event listener at ~30Hz. */
  update(key: string, valueNorm: number, plain: string): void {
    const cb = this.callbacks.get(key);
    if (cb) cb(Math.max(0, Math.min(1, valueNorm)), plain);
  }

  has(key: string): boolean {
    return this.callbacks.has(key);
  }
}

export const meterStore = new MeterStore();