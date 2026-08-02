export interface IoMeterValue {
  channel: number;
  peak: number;
  rms: number;
  clipped: boolean;
}

export interface IoMeterFrame {
  generation: number;
  inputs: IoMeterValue[];
  outputs: IoMeterValue[];
}

export type IoMeterDirection = "input" | "output";
export type IoMeterCallback = (value: IoMeterValue) => void;

const SILENT: IoMeterValue = { channel: -1, peak: 0, rms: 0, clipped: false };

class IoMeterStore {
  private generation = 0;
  private callbacks = new Map<string, Set<IoMeterCallback>>();
  private aggregateCallbacks = new Map<IoMeterDirection, Set<IoMeterCallback>>();
  private values = new Map<string, IoMeterValue>();

  private key(direction: IoMeterDirection, channel: number): string {
    return `${direction}:${channel}`;
  }

  subscribe(direction: IoMeterDirection, channel: number, callback: IoMeterCallback): () => void {
    const key = this.key(direction, channel);
    const callbacks = this.callbacks.get(key) ?? new Set<IoMeterCallback>();
    callbacks.add(callback);
    this.callbacks.set(key, callbacks);
    callback(this.values.get(key) ?? { ...SILENT, channel });
    return () => {
      callbacks.delete(callback);
      if (callbacks.size === 0) this.callbacks.delete(key);
    };
  }

  ingest(frame: IoMeterFrame): boolean {
    if (!Number.isSafeInteger(frame.generation) || frame.generation < this.generation) return false;
    if (frame.generation > this.generation) {
      this.generation = frame.generation;
      this.values.clear();
      for (const [key, callbacks] of this.callbacks) {
        const channel = Number(key.slice(key.indexOf(":") + 1));
        for (const callback of callbacks) callback({ ...SILENT, channel });
      }
    }
    this.apply("input", frame.inputs);
    this.apply("output", frame.outputs);
    this.publishAggregate("input");
    this.publishAggregate("output");
    return true;
  }

  subscribeAggregate(direction: IoMeterDirection, callback: IoMeterCallback): () => void {
    const callbacks = this.aggregateCallbacks.get(direction) ?? new Set<IoMeterCallback>();
    callbacks.add(callback);
    this.aggregateCallbacks.set(direction, callbacks);
    callback(this.aggregate(direction));
    return () => {
      callbacks.delete(callback);
      if (callbacks.size === 0) this.aggregateCallbacks.delete(direction);
    };
  }

  aggregate(direction: IoMeterDirection): IoMeterValue {
    let aggregate: IoMeterValue = { ...SILENT };
    let clipped = false;
    const prefix = `${direction}:`;
    for (const [key, value] of this.values) {
      if (!key.startsWith(prefix)) continue;
      clipped ||= value.clipped;
      if (value.peak > aggregate.peak) aggregate = { ...value };
      else aggregate.rms = Math.max(aggregate.rms, value.rms);
    }
    aggregate.clipped = clipped;
    return aggregate;
  }

  /**
   * Drop every retained level and publish silence.
   *
   * Meters are push-driven, so an interrupted session simply stops delivering
   * frames and the last levels stay on screen — reading as though audio were
   * still flowing. The aggregate subscribers must be published too, or the
   * master I/O meters keep rendering their frozen peaks.
   */
  reset(): void {
    this.generation = 0;
    this.values.clear();
    for (const [key, callbacks] of this.callbacks) {
      const channel = Number(key.slice(key.indexOf(":") + 1));
      for (const callback of callbacks) callback({ ...SILENT, channel });
    }
    this.publishAggregate("input");
    this.publishAggregate("output");
  }

  private apply(direction: IoMeterDirection, values: IoMeterValue[]): void {
    for (const raw of values) {
      if (!Number.isInteger(raw.channel) || raw.channel < 0) continue;
      const value = {
        channel: raw.channel,
        peak: Math.max(0, Math.min(4, Number.isFinite(raw.peak) ? raw.peak : 0)),
        rms: Math.max(0, Math.min(4, Number.isFinite(raw.rms) ? raw.rms : 0)),
        clipped: Boolean(raw.clipped),
      };
      const key = this.key(direction, value.channel);
      this.values.set(key, value);
      for (const callback of this.callbacks.get(key) ?? []) callback(value);
    }
  }

  private publishAggregate(direction: IoMeterDirection): void {
    const value = this.aggregate(direction);
    for (const callback of this.aggregateCallbacks.get(direction) ?? []) callback(value);
  }
}

export const ioMeterStore = new IoMeterStore();
