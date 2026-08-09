/** Work item for a serialized, latest-desired-state queue. */
export interface KeyedTask<T> {
  key: string;
  value: T;
}

/**
 * Runs at most one asynchronous task at a time. While one is active, newly
 * submitted work replaces the pending slot, so rapid graph edits produce one
 * current apply followed by at most one apply of the latest desired graph.
 */
export class LatestOnlyTaskQueue<T> {
  private activeKey: string | null = null;
  private pending: KeyedTask<T> | null = null;
  private disposed = false;

  /** Worker returns true only when the desired state was successfully committed. */
  constructor(private readonly worker: (value: T) => Promise<boolean>) {}

  enqueue(task: KeyedTask<T>): void {
    if (this.disposed) return;
    if (this.activeKey !== null) {
      // An identical active request already represents this desired state.
      if (task.key === this.activeKey && this.pending === null) return;
      this.pending = task;
      return;
    }
    void this.run(task);
  }

  dispose(): void {
    this.disposed = true;
    this.pending = null;
  }

  private async run(first: KeyedTask<T>): Promise<void> {
    let current: KeyedTask<T> | null = first;
    while (current && !this.disposed) {
      this.activeKey = current.key;
      let succeeded = false;
      try {
        succeeded = await this.worker(current.value);
      } catch (error) {
        // The queue is a scheduling primitive: one rejected item must never
        // strand the pending latest state. Domain error handling belongs in
        // the worker; retain a diagnostic for accidental uncaught failures.
        console.error("Latest-only task failed:", error);
      }
      if (this.disposed) break;
      const completedKey: string = current.key;
      current = this.pending;
      this.pending = null;
      // A matching pending request is redundant only when the active attempt
      // actually committed. After failure it represents an explicit retry.
      if (succeeded && current?.key === completedKey) current = null;
    }
    this.activeKey = null;
  }
}
