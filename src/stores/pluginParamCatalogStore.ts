import { useCallback, useSyncExternalStore } from "react";

import type { ParamDescriptor } from "../types";
import { markPluginParamSkeletonPending } from "../app/pluginParamDiagnostics.ts";
import { parameterStore } from "./parameterStore.ts";

export type PluginParamCatalogIdentity = {
  pluginGeneration: string;
  catalogRevision: number;
};

export type PluginParamCatalogState = {
  identity?: PluginParamCatalogIdentity;
  status: "absent" | "pending" | "ready" | "error";
  orderedIds: readonly number[];
  byId: ReadonlyMap<number, ParamDescriptor>;
  /** Frontend mutation counter used only for stable subscriber snapshots. */
  revision: number;
  error?: string;
};

export type PluginParamMetadataPatch = Partial<Pick<
  ParamDescriptor,
  "widgetType" | "taper" | "discreteOptions" | "plainMinimum" | "plainMaximum" | "isHydrated"
>> & {
  id: number;
  valueSeed?: { normalized: number; plain?: string };
};

const EMPTY_IDS: readonly number[] = Object.freeze([]);
const EMPTY_MAP: ReadonlyMap<number, ParamDescriptor> = new Map();
const ABSENT: PluginParamCatalogState = Object.freeze({
  status: "absent",
  orderedIds: EMPTY_IDS,
  byId: EMPTY_MAP,
  revision: 0,
});

type Entry = {
  state: PluginParamCatalogState;
  listeners: Set<() => void>;
};

function validIdentity(identity: PluginParamCatalogIdentity): boolean {
  return /^[1-9]\d*$/.test(identity.pluginGeneration) &&
    BigInt(identity.pluginGeneration) <= 18446744073709551615n &&
    Number.isSafeInteger(identity.catalogRevision) &&
    identity.catalogRevision > 0;
}

export function pluginParamCatalogIdentityEqual(
  left: PluginParamCatalogIdentity | undefined,
  right: PluginParamCatalogIdentity | undefined,
): boolean {
  return left !== undefined && right !== undefined &&
    left.pluginGeneration === right.pluginGeneration &&
    left.catalogRevision === right.catalogRevision;
}

class PluginParamCatalogStore {
  private entries = new Map<string, Entry>();
  private allListeners = new Set<() => void>();
  private allRevision = 0;

  getState(nodeId: string): PluginParamCatalogState {
    return this.entries.get(nodeId)?.state ?? ABSENT;
  }

  subscribe(nodeId: string, listener: () => void): () => void {
    if (!nodeId) return () => {};
    const entry = this.entries.get(nodeId) ?? this.createEntry(nodeId);
    entry.listeners.add(listener);
    return () => {
      const current = this.entries.get(nodeId);
      if (!current) return;
      current.listeners.delete(listener);
      if (current.listeners.size === 0 && current.state.status === "absent") {
        this.entries.delete(nodeId);
      }
    };
  }

  subscribeAll(listener: () => void): () => void {
    this.allListeners.add(listener);
    return () => this.allListeners.delete(listener);
  }

  getRevision(): number {
    return this.allRevision;
  }

  private createEntry(nodeId: string): Entry {
    const entry = { state: ABSENT, listeners: new Set<() => void>() };
    this.entries.set(nodeId, entry);
    return entry;
  }

  private publish(nodeId: string, next: PluginParamCatalogState): void {
    const entry = this.entries.get(nodeId) ?? this.createEntry(nodeId);
    entry.state = next;
    for (const listener of Array.from(entry.listeners)) listener();
    this.allRevision += 1;
    for (const listener of this.allListeners) listener();
  }

  setPending(nodeId: string, identity?: PluginParamCatalogIdentity): void {
    if (!nodeId || (identity && !validIdentity(identity))) return;
    const current = this.getState(nodeId);
    if (current.identity && identity && !pluginParamCatalogIdentityEqual(current.identity, identity)) {
      return;
    }
    // Targeted enrichment never makes a ready catalog pending again.
    if (current.status === "ready") return;
    const nextIdentity = current.identity ?? identity;
    if (
      current.status === "pending" &&
      current.error === undefined &&
      current.identity === nextIdentity
    ) return;
    this.publish(nodeId, {
      ...current,
      identity: nextIdentity,
      status: "pending",
      revision: current.revision + 1,
      error: undefined,
    });
  }

  setError(nodeId: string, error: string, identity?: PluginParamCatalogIdentity): boolean {
    if (!nodeId || (identity && !validIdentity(identity))) return false;
    const current = this.getState(nodeId);
    if (
      current.identity &&
      identity &&
      !pluginParamCatalogIdentityEqual(current.identity, identity)
    ) return false;
    this.publish(nodeId, {
      ...current,
      identity: current.identity ?? identity,
      status: "error",
      revision: current.revision + 1,
      error,
    });
    return true;
  }

  install(
    nodeId: string,
    identity: PluginParamCatalogIdentity,
    params: readonly ParamDescriptor[],
  ): boolean {
    if (!nodeId || !validIdentity(identity)) return false;
    const current = this.getState(nodeId);
    // A matching kind-23 `discovering` event establishes the generation that
    // this node incarnation expects before kind 13 is accepted. Requiring that
    // handshake prevents an old queued snapshot from populating a deleted and
    // immediately reused node ID after its store was reset.
    if (!pluginParamCatalogIdentityEqual(current.identity, identity) ||
        current.status === "ready") return false;

    const byId = new Map<number, ParamDescriptor>();
    const orderedIds: number[] = [];
    for (const param of params) {
      if (!Number.isInteger(param.id) || param.id < 0 || byId.has(param.id)) continue;
      byId.set(param.id, param);
      orderedIds.push(param.id);
    }

    const replacesInstance = current.identity !== undefined &&
      current.identity.pluginGeneration !== identity.pluginGeneration;
    if (replacesInstance) {
      for (const id of current.orderedIds) parameterStore.remove(`${nodeId}:${id}`);
    }
    for (const id of current.orderedIds) {
      if (!byId.has(id)) parameterStore.remove(`${nodeId}:${id}`);
    }
    for (const id of orderedIds) {
      const param = byId.get(id)!;
      parameterStore.initializeIfAbsent(
        `${nodeId}:${id}`,
        param.currentValueNormalized,
        param.currentValuePlain,
      );
    }

    this.publish(nodeId, {
      identity,
      status: "ready",
      orderedIds,
      byId,
      revision: current.revision + 1,
    });
    return true;
  }

  applyMetadata(
    nodeId: string,
    identity: PluginParamCatalogIdentity,
    patches: readonly PluginParamMetadataPatch[],
  ): { accepted: boolean; knownIds: number[] } {
    const current = this.getState(nodeId);
    if (current.status !== "ready" || !pluginParamCatalogIdentityEqual(current.identity, identity)) {
      return { accepted: false, knownIds: [] };
    }

    let nextById: Map<number, ParamDescriptor> | undefined;
    const knownIds: number[] = [];
    for (const patch of patches) {
      const previous = (nextById ?? current.byId).get(patch.id);
      if (!previous) continue;
      knownIds.push(patch.id);

      if (patch.valueSeed && Number.isFinite(patch.valueSeed.normalized)) {
        parameterStore.seedIfUnchanged(
          `${nodeId}:${patch.id}`,
          patch.valueSeed.normalized,
          patch.valueSeed.plain,
        );
      }

      const next: ParamDescriptor = {
        ...previous,
        ...(patch.widgetType !== undefined ? { widgetType: patch.widgetType } : {}),
        ...(patch.taper !== undefined ? { taper: patch.taper } : {}),
        ...(patch.discreteOptions !== undefined ? { discreteOptions: [...patch.discreteOptions] } : {}),
        ...(patch.plainMinimum !== undefined ? { plainMinimum: patch.plainMinimum } : {}),
        ...(patch.plainMaximum !== undefined ? { plainMaximum: patch.plainMaximum } : {}),
        ...(patch.isHydrated !== undefined ? { isHydrated: patch.isHydrated } : {}),
      };
      const changed = next.widgetType !== previous.widgetType ||
        next.taper !== previous.taper ||
        next.plainMinimum !== previous.plainMinimum ||
        next.plainMaximum !== previous.plainMaximum ||
        next.isHydrated !== previous.isHydrated ||
        next.discreteOptions.length !== previous.discreteOptions.length ||
        next.discreteOptions.some((option, index) => option !== previous.discreteOptions[index]);
      if (!changed) continue;
      nextById ??= new Map(current.byId);
      nextById.set(patch.id, next);
    }

    if (nextById) {
      this.publish(nodeId, {
        ...current,
        byId: nextById,
        revision: current.revision + 1,
      });
    }
    return { accepted: true, knownIds };
  }

  invalidate(nodeId: string, identity: PluginParamCatalogIdentity): boolean {
    const current = this.getState(nodeId);
    if (!pluginParamCatalogIdentityEqual(current.identity, identity)) return false;
    this.reset(nodeId);
    return true;
  }

  reset(nodeId: string): void {
    if (!nodeId) return;
    const entry = this.entries.get(nodeId);
    if (!entry) return;
    for (const id of entry.state.orderedIds) parameterStore.remove(`${nodeId}:${id}`);
    if (entry.state.status === "absent") return;
    entry.state = ABSENT;
    for (const listener of Array.from(entry.listeners)) listener();
    this.allRevision += 1;
    for (const listener of this.allListeners) listener();
    if (entry.listeners.size === 0) this.entries.delete(nodeId);
  }

  resetAll(): void {
    for (const nodeId of Array.from(this.entries.keys())) this.reset(nodeId);
  }
}

const store = new PluginParamCatalogStore();

export function getPluginParamCatalogState(nodeId: string): PluginParamCatalogState {
  return store.getState(nodeId);
}

export function getPluginParamCatalogParams(nodeId: string): ParamDescriptor[] {
  const state = store.getState(nodeId);
  return state.orderedIds.flatMap((id) => {
    const descriptor = state.byId.get(id);
    return descriptor ? [descriptor] : [];
  });
}

export function setPluginParamCatalogPending(
  nodeId: string,
  identity?: PluginParamCatalogIdentity,
): void {
  if (store.getState(nodeId).status === "absent") {
    markPluginParamSkeletonPending(nodeId);
  }
  store.setPending(nodeId, identity);
}

export function setPluginParamCatalogError(
  nodeId: string,
  error: string,
  identity?: PluginParamCatalogIdentity,
): boolean {
  return store.setError(nodeId, error, identity);
}

export function installPluginParamCatalog(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
  params: readonly ParamDescriptor[],
): boolean {
  return store.install(nodeId, identity, params);
}

export function applyPluginParamMetadata(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
  patches: readonly PluginParamMetadataPatch[],
): { accepted: boolean; knownIds: number[] } {
  return store.applyMetadata(nodeId, identity, patches);
}

export function invalidatePluginParamCatalog(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
): boolean {
  return store.invalidate(nodeId, identity);
}

export function resetPluginParamCatalog(nodeIds?: Iterable<string>): void {
  if (nodeIds === undefined) {
    store.resetAll();
    return;
  }
  for (const nodeId of nodeIds) store.reset(nodeId);
}

export function usePluginParamCatalogState(nodeId: string): PluginParamCatalogState {
  const subscribe = useCallback((listener: () => void) => store.subscribe(nodeId, listener), [nodeId]);
  const getSnapshot = useCallback(() => store.getState(nodeId), [nodeId]);
  return useSyncExternalStore(subscribe, getSnapshot);
}

/** One small revision subscription for aggregate consumers such as target selectors. */
export function usePluginParamCatalogRevision(): number {
  return useSyncExternalStore(
    (listener) => store.subscribeAll(listener),
    () => store.getRevision(),
  );
}
