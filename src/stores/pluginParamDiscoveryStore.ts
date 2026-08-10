import { useCallback, useSyncExternalStore } from "react";

/**
 * External per-node store for the asynchronous plugin parameter discovery
 * lifecycle: `idle → pending → ready | error`, plus per-ID enrichment retry
 * markers that do not demote a ready base catalog.
 *
 * The store lives OUTSIDE React state and OUTSIDE node data on purpose: a
 * discovery status change must re-render only the single subscribed node,
 * never remap the whole React Flow node array. `useSyncExternalStore` with
 * per-node listener sets and stable snapshots provides exactly that — the
 * snapshot object for a node is replaced only when its state actually
 * changes, and equal-state guards make duplicate `discovering` events,
 * re-emitted catalogs, and repeated resets allocation-free no-ops.
 *
 * Per-node snapshots are the source of truth and OUTLIVE their listeners:
 * unsubscribing (node unmount, viewport/tier changes) never discards
 * pending/error/ready state. Only `resetPluginParamDiscoveryState` clears
 * it — the request coordinator calls it for removed nodes and wholesale
 * preset/session teardown, which keeps memory bounded.
 *
 * Setters are safe no-ops for empty/missing node ids. No timers.
 */
export type PluginParamDiscoveryState = {
  status: "idle" | "pending" | "ready" | "error";
  error?: string;
  failedParamIds: ReadonlySet<number>;
};

/** Shared immutable snapshot for nodes with no recorded state. */
const EMPTY_PARAM_IDS: ReadonlySet<number> = new Set();
const IDLE: PluginParamDiscoveryState = Object.freeze({
  status: "idle",
  failedParamIds: EMPTY_PARAM_IDS,
});

type Entry = {
  state: PluginParamDiscoveryState;
  listeners: Set<() => void>;
};

class PluginParamDiscoveryStore {
  private entries = new Map<string, Entry>();

  getState(nodeId: string): PluginParamDiscoveryState {
    return this.entries.get(nodeId)?.state ?? IDLE;
  }

  subscribe(nodeId: string, listener: () => void): () => void {
    const entry = this.entries.get(nodeId) ?? this.createEntry(nodeId);
    entry.listeners.add(listener);
    // Unsubscribe removes ONLY the listener. The per-node entry — and with
    // it any pending/error/ready snapshot — survives until
    // resetPluginParamDiscoveryState explicitly resets it: React Flow can
    // unmount/remount a node (viewport/tier changes) while discovery is in
    // flight, and discarding the entry here would fall back to idle or lose
    // a retry error with no lifecycle transition having occurred. Memory
    // stays bounded because the request coordinator resets removed nodes and
    // wholesale preset/session teardown resets everything.
    return () => {
      const current = this.entries.get(nodeId);
      if (!current) return;
      current.listeners.delete(listener);
    };
  }

  private createEntry(nodeId: string): Entry {
    const entry = { state: IDLE, listeners: new Set<() => void>() };
    this.entries.set(nodeId, entry);
    return entry;
  }

  setState(nodeId: string, next: PluginParamDiscoveryState): void {
    if (!nodeId) return;
    const entry = this.entries.get(nodeId) ?? this.createEntry(nodeId);
    // Equal-state guard: identical status/error must not replace the snapshot
    // or wake subscribers (duplicate discovering events, re-emitted catalogs).
    if (
      entry.state.status === next.status &&
      entry.state.error === next.error &&
      entry.state.failedParamIds === next.failedParamIds
    ) return;
    entry.state = next;
    if (entry.listeners.size === 0) return;
    // Snapshot to guard against listeners mutating the set during iteration.
    for (const listener of Array.from(entry.listeners)) listener();
  }

  reset(nodeId: string): void {
    if (!nodeId) return;
    const entry = this.entries.get(nodeId);
    if (!entry) return;
    const wasIdle = entry.state.status === "idle" &&
      entry.state.error === undefined &&
      entry.state.failedParamIds.size === 0;
    entry.state = IDLE;
    if (wasIdle) return;
    if (entry.listeners.size === 0) return;
    for (const listener of Array.from(entry.listeners)) listener();
  }

  resetAll(): void {
    for (const entry of this.entries.values()) {
      const wasIdle = entry.state.status === "idle" &&
        entry.state.error === undefined &&
        entry.state.failedParamIds.size === 0;
      entry.state = IDLE;
      if (wasIdle || entry.listeners.size === 0) continue;
      for (const listener of Array.from(entry.listeners)) listener();
    }
  }
}

const store = new PluginParamDiscoveryStore();

/** Synchronous read of a node's discovery lifecycle state (no subscription). */
export function getPluginParamDiscoveryState(nodeId: string): PluginParamDiscoveryState {
  return store.getState(nodeId);
}

/** Record that parameter discovery is in flight for a node. */
export function setPluginParamDiscoveryPending(nodeId: string): void {
  store.setState(nodeId, { status: "pending", failedParamIds: EMPTY_PARAM_IDS });
}

/** Record that parameter descriptors are available for a node. */
export function setPluginParamDiscoveryReady(nodeId: string): void {
  store.setState(nodeId, { status: "ready", failedParamIds: EMPTY_PARAM_IDS });
}

/** Record that parameter discovery failed for a node. */
export function setPluginParamDiscoveryError(nodeId: string, error: string): void {
  store.setState(nodeId, { status: "error", error, failedParamIds: EMPTY_PARAM_IDS });
}

/** Clear retry markers for IDs entering a new enrichment request. */
export function setPluginParamEnrichmentPending(nodeId: string, paramIds: Iterable<number>): void {
  const current = store.getState(nodeId);
  if (current.failedParamIds.size === 0) return;
  const next = new Set(current.failedParamIds);
  for (const id of paramIds) next.delete(id);
  if (next.size === current.failedParamIds.size) return;
  store.setState(nodeId, {
    ...current,
    error: next.size > 0 ? current.error : undefined,
    failedParamIds: next.size > 0 ? next : EMPTY_PARAM_IDS,
  });
}

/** Record only the controls whose enrichment failed; the catalog stays ready. */
export function setPluginParamEnrichmentFailed(
  nodeId: string,
  paramIds: Iterable<number>,
  error?: string,
): void {
  const current = store.getState(nodeId);
  const next = new Set(current.failedParamIds);
  for (const id of paramIds) next.add(id);
  const nextError = error ?? current.error;
  if (next.size === current.failedParamIds.size && current.error === nextError) return;
  store.setState(nodeId, {
    ...current,
    error: nextError,
    failedParamIds: next,
  });
}

/**
 * Reset discovery lifecycle state. Without node IDs, resets every node
 * (engine session teardown / wholesale preset load); with node IDs, only
 * those nodes (per-node teardown / graph edit). No-op for unknown ids.
 */
export function resetPluginParamDiscoveryState(nodeIds?: Iterable<string>): void {
  if (nodeIds === undefined) {
    store.resetAll();
    return;
  }
  for (const nodeId of nodeIds) store.reset(nodeId);
}

/**
 * React binding: subscribes only to the given node's lifecycle state, so a
 * discovery transition re-renders this component — and only this component.
 */
export function usePluginParamDiscoveryState(nodeId: string): PluginParamDiscoveryState {
  const subscribe = useCallback(
    (listener: () => void) => store.subscribe(nodeId, listener),
    [nodeId],
  );
  const getSnapshot = useCallback(() => store.getState(nodeId), [nodeId]);
  return useSyncExternalStore(subscribe, getSnapshot);
}
