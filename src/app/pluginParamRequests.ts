import { invoke } from "@tauri-apps/api/core";

import type { ParamDescriptor } from "../types";
import {
  getPluginParamCatalogState,
  invalidatePluginParamCatalog,
  pluginParamCatalogIdentityEqual,
  resetPluginParamCatalog,
  setPluginParamCatalogError,
  setPluginParamCatalogPending,
  type PluginParamCatalogIdentity,
} from "../stores/pluginParamCatalogStore.ts";
import {
  resetPluginParamDiscoveryState,
  setPluginParamDiscoveryError,
  setPluginParamDiscoveryPending,
  setPluginParamDiscoveryReady,
  setPluginParamEnrichmentFailed,
  setPluginParamEnrichmentPending,
} from "../stores/pluginParamDiscoveryStore.ts";

const MAX_UINT32 = 0xffffffff;
const MAX_UINT64 = 18446744073709551615n;

type NodeHydrationState = {
  identity?: PluginParamCatalogIdentity;
  pending: Set<number>;
  hydrated: Set<number>;
  /** IDs requested before the first generation-scoped catalog arrives. */
  deferred: Set<number>;
};

const catalogRequestsInFlight = new Set<string>();
const hydrationByNode = new Map<string, NodeHydrationState>();

// Catalog identity is not available until native discovery starts. Keep a
// frontend-owned token for that pre-identity window so a late lifecycle event
// from a deleted node cannot establish authority for a new node that reuses
// the same React Flow ID. Tokens are never reset during the process lifetime;
// deleting a node only drops its current association.
let nextCatalogRequestToken = 1n;
const catalogRequestTokens = new Map<string, string>();

function allocateCatalogRequestToken(nodeId: string): string {
  if (nextCatalogRequestToken > MAX_UINT64) {
    throw new Error("plugin parameter request token space exhausted");
  }
  const token = nextCatalogRequestToken.toString();
  nextCatalogRequestToken += 1n;
  catalogRequestTokens.set(nodeId, token);
  return token;
}

/**
 * Match a native catalog lifecycle payload to the current frontend request.
 * Exact plugin generation/revision remains authoritative after discovery has
 * established it; this guard exists only for the pre-identity catalog lane.
 */
export function pluginParamRequestTokenMatches(
  nodeId: string,
  requestToken: unknown,
): boolean {
  if (
    typeof requestToken !== "string" ||
    !/^[1-9]\d*$/.test(requestToken) ||
    requestToken.length > 20 ||
    BigInt(requestToken) > MAX_UINT64
  ) return false;
  return catalogRequestTokens.get(nodeId) === requestToken;
}

let nextInvokeGeneration = 1;
const invokeGenerations = new Map<string, number>();
const activeInvokeCounts = new Map<string, number>();

function beginInvokeGeneration(nodeId: string): number {
  const generation = invokeGenerations.get(nodeId) ?? 0;
  activeInvokeCounts.set(nodeId, (activeInvokeCounts.get(nodeId) ?? 0) + 1);
  return generation;
}

function invokeGenerationIsCurrent(nodeId: string, generation: number): boolean {
  return (invokeGenerations.get(nodeId) ?? 0) === generation;
}

function finishInvokeGeneration(nodeId: string): void {
  const count = activeInvokeCounts.get(nodeId) ?? 0;
  if (count > 1) {
    activeInvokeCounts.set(nodeId, count - 1);
    return;
  }
  activeInvokeCounts.delete(nodeId);
  invokeGenerations.delete(nodeId);
}

function invalidateActiveInvokeGeneration(nodeId: string): void {
  if ((activeInvokeCounts.get(nodeId) ?? 0) > 0) {
    invokeGenerations.set(nodeId, nextInvokeGeneration++);
  } else {
    invokeGenerations.delete(nodeId);
  }
}

let stagedPresetRequests = new Map<string, number[]>();
let pluginParamApplyEpoch = 0;

export function getPluginParamApplyEpoch(): number {
  return pluginParamApplyEpoch;
}

export function markPluginParamApplyComplete(): number {
  pluginParamApplyEpoch += 1;
  return pluginParamApplyEpoch;
}

function normalizeParamIds(ids: Iterable<number> | undefined): number[] {
  const normalized = new Set<number>();
  for (const id of ids ?? []) {
    if (Number.isInteger(id) && id >= 0 && id <= MAX_UINT32) normalized.add(id);
  }
  return [...normalized].sort((left, right) => left - right);
}

function requestState(nodeId: string): NodeHydrationState {
  let state = hydrationByNode.get(nodeId);
  if (!state) {
    state = { pending: new Set(), hydrated: new Set(), deferred: new Set() };
    hydrationByNode.set(nodeId, state);
  }
  return state;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function stagePresetParamRequests(
  entries: Iterable<{ nodeId: string; hydrateParamIds?: number[] }>,
): void {
  const staged = new Map<string, number[]>();
  for (const entry of entries) {
    staged.set(entry.nodeId, normalizeParamIds(entry.hydrateParamIds));
    // This is synchronous and precedes the native request/apply continuation,
    // allowing the restored node to paint its stable skeleton immediately.
    setPluginParamCatalogPending(entry.nodeId);
    setPluginParamDiscoveryPending(entry.nodeId);
  }
  stagedPresetRequests = staged;
}

export async function flushStagedPresetParamRequests(): Promise<void> {
  const staged = stagedPresetRequests;
  stagedPresetRequests = new Map<string, number[]>();
  if (staged.size === 0) return;
  const results = await Promise.allSettled(
    Array.from(staged, ([nodeId, ids]) => requestPluginParams(nodeId, ids)),
  );
  const rejected = results.filter(
    (result): result is PromiseRejectedResult => result.status === "rejected",
  );
  if (rejected.length > 0) {
    const reason = errorMessage(rejected[0].reason);
    throw new Error(
      `${rejected.length} of ${results.length} staged preset parameter request(s) failed: ${reason}`,
    );
  }
}

async function requestBaseCatalog(nodeId: string): Promise<void> {
  if (getPluginParamCatalogState(nodeId).status === "ready") return;
  if (catalogRequestsInFlight.has(nodeId)) return;
  const requestToken = allocateCatalogRequestToken(nodeId);
  catalogRequestsInFlight.add(nodeId);
  setPluginParamCatalogPending(nodeId);
  setPluginParamDiscoveryPending(nodeId);
  const invokeGeneration = beginInvokeGeneration(nodeId);
  try {
    await invoke("get_plugin_params", { nodeId, requestToken });
  } catch (error) {
    if (
      invokeGenerationIsCurrent(nodeId, invokeGeneration) &&
      pluginParamRequestTokenMatches(nodeId, requestToken)
    ) {
      catalogRequestsInFlight.delete(nodeId);
      const message = errorMessage(error);
      setPluginParamCatalogError(nodeId, message);
      setPluginParamDiscoveryError(nodeId, message);
    }
    throw error;
  } finally {
    finishInvokeGeneration(nodeId);
  }
}

/**
 * Request a base catalog or generation-scoped metadata hydration. IDs supplied
 * before a catalog exists are retained and dispatched only after kind 13
 * supplies the exact generation/revision tuple.
 */
export async function requestPluginParams(nodeId: string, hydrateParamIds?: number[]): Promise<void> {
  const ids = normalizeParamIds(hydrateParamIds);
  if (ids.length === 0) {
    await requestBaseCatalog(nodeId);
    return;
  }

  const state = requestState(nodeId);
  const catalog = getPluginParamCatalogState(nodeId);
  const identity = catalog.status === "ready" ? catalog.identity : undefined;
  if (!identity) {
    for (const id of ids) {
      if (!state.hydrated.has(id)) state.deferred.add(id);
    }
    await requestBaseCatalog(nodeId);
    return;
  }

  if (!pluginParamCatalogIdentityEqual(state.identity, identity)) {
    state.identity = identity;
    state.pending.clear();
    state.hydrated.clear();
  }
  const missing = ids.filter(
    (id) => !state.hydrated.has(id) && !state.pending.has(id),
  );
  if (missing.length === 0) return;

  for (const id of missing) state.pending.add(id);
  setPluginParamEnrichmentPending(nodeId, missing);
  const invokeGeneration = beginInvokeGeneration(nodeId);
  try {
    await invoke("get_plugin_params", {
      nodeId,
      hydrateParamIds: missing,
      pluginGeneration: identity.pluginGeneration,
      catalogRevision: identity.catalogRevision,
      ...(catalogRequestTokens.has(nodeId)
        ? { requestToken: catalogRequestTokens.get(nodeId)! }
        : {}),
    });
  } catch (error) {
    if (invokeGenerationIsCurrent(nodeId, invokeGeneration) &&
        pluginParamCatalogIdentityEqual(state.identity, identity)) {
      for (const id of missing) state.pending.delete(id);
      setPluginParamEnrichmentFailed(nodeId, missing, errorMessage(error));
    }
    throw error;
  } finally {
    finishInvokeGeneration(nodeId);
  }
}

/** Kind 13 settles only the base request and establishes hydration identity. */
export function markPluginParamSnapshotReceived(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
  params: readonly ParamDescriptor[],
): void {
  invalidateActiveInvokeGeneration(nodeId);
  catalogRequestsInFlight.delete(nodeId);
  const state = requestState(nodeId);
  const deferred = [...state.deferred];
  state.deferred.clear();
  state.identity = identity;
  state.pending.clear();
  state.hydrated = new Set(
    params.filter((param) => param.isHydrated).map((param) => param.id),
  );
  setPluginParamDiscoveryReady(nodeId);
  if (deferred.length > 0) {
    void requestPluginParams(nodeId, deferred).catch((error) => {
      console.error("Deferred plugin parameter hydration failed:", error);
    });
  }
}

/** Kind 24 resolves only the IDs represented by accepted generation patches. */
export function markPluginParamMetadataReceived(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
  paramIds: Iterable<number>,
): boolean {
  const state = hydrationByNode.get(nodeId);
  if (!state || !pluginParamCatalogIdentityEqual(state.identity, identity)) return false;
  const ids = normalizeParamIds(paramIds);
  for (const id of ids) {
    state.pending.delete(id);
    state.hydrated.add(id);
  }
  setPluginParamEnrichmentPending(nodeId, ids);
  return true;
}

/** Kind 23 releases success, unknown, and failed IDs without touching catalog readiness. */
export function markPluginParamHydrationSettled(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
  settledParamIds: Iterable<number>,
  unknownParamIds: Iterable<number>,
  failedParamIds: Iterable<number>,
  error?: string,
  requestToken?: unknown,
  staleRequest = false,
): boolean {
  const state = hydrationByNode.get(nodeId);
  if (!state ||
      !pluginParamCatalogIdentityEqual(state.identity, identity) ||
      (staleRequest && !pluginParamRequestTokenMatches(nodeId, requestToken))) return false;
  if (staleRequest) {
    // Every hydration invoke for a catalog incarnation shares one request
    // token. Once native proves that incarnation stale, none of its pending
    // IDs can complete against the replacement. Releasing the token's whole
    // pending set makes one bounded, latest-token-wins deferred terminal
    // sufficient even when multiple stale commands met queue pressure.
    const pending = [...state.pending];
    state.pending.clear();
    if (pending.length > 0) {
      setPluginParamEnrichmentFailed(nodeId, pending, error);
    }
    return true;
  }
  const settled = normalizeParamIds(settledParamIds);
  const unknown = normalizeParamIds(unknownParamIds);
  const failed = normalizeParamIds(failedParamIds);
  for (const id of [...settled, ...unknown, ...failed]) state.pending.delete(id);
  for (const id of settled) state.hydrated.add(id);
  setPluginParamEnrichmentPending(nodeId, settled);
  const unavailable = [...unknown, ...failed];
  if (unavailable.length > 0) {
    setPluginParamEnrichmentFailed(nodeId, unavailable, error);
  }
  return true;
}

export function markPluginParamsNativeFailed(
  nodeId: string,
  error: string,
  identity?: PluginParamCatalogIdentity,
  scope: "catalog" | "enrichment" = "catalog",
  failedParamIds: Iterable<number> = [],
): void {
  if (scope === "enrichment") {
    const state = hydrationByNode.get(nodeId);
    if (!state || !pluginParamCatalogIdentityEqual(state.identity, identity)) return;
    const failed = normalizeParamIds(failedParamIds);
    const ids = failed.length > 0 ? failed : [...state.pending];
    for (const id of ids) state.pending.delete(id);
    setPluginParamEnrichmentFailed(nodeId, ids, error);
    return;
  }
  const current = getPluginParamCatalogState(nodeId);
  if (current.identity && !pluginParamCatalogIdentityEqual(current.identity, identity)) return;
  invalidateActiveInvokeGeneration(nodeId);
  catalogRequestsInFlight.delete(nodeId);
  if (setPluginParamCatalogError(nodeId, error, identity)) {
    setPluginParamDiscoveryError(nodeId, error);
  }
}

export function markPluginParamsInvalidated(
  nodeId: string,
  identity: PluginParamCatalogIdentity,
  requestToken?: unknown,
): { invalidated: boolean; replacementRequestIsStaged: boolean } {
  const hasStagedReplacementRequest = stagedPresetRequests.has(nodeId);
  const current = getPluginParamCatalogState(nodeId);
  const tokenScopedPreIdentityInvalidation =
    current.status === "pending" &&
    current.identity === undefined &&
    pluginParamRequestTokenMatches(nodeId, requestToken);
  if (!invalidatePluginParamCatalog(nodeId, identity) &&
      !tokenScopedPreIdentityInvalidation) {
    return { invalidated: false, replacementRequestIsStaged: hasStagedReplacementRequest };
  }
  if (tokenScopedPreIdentityInvalidation) resetPluginParamCatalog([nodeId]);
  invalidateActiveInvokeGeneration(nodeId);
  catalogRequestsInFlight.delete(nodeId);
  catalogRequestTokens.delete(nodeId);
  hydrationByNode.delete(nodeId);
  resetPluginParamDiscoveryState([nodeId]);
  return { invalidated: true, replacementRequestIsStaged: hasStagedReplacementRequest };
}

export function resetPluginParamRequestState(nodeIds?: Iterable<string>): void {
  if (nodeIds === undefined) {
    for (const nodeId of activeInvokeCounts.keys()) invalidateActiveInvokeGeneration(nodeId);
    catalogRequestsInFlight.clear();
    catalogRequestTokens.clear();
    hydrationByNode.clear();
    stagedPresetRequests = new Map<string, number[]>();
    resetPluginParamCatalog();
    resetPluginParamDiscoveryState();
    return;
  }
  const ids = Array.from(nodeIds);
  for (const nodeId of ids) {
    invalidateActiveInvokeGeneration(nodeId);
    catalogRequestsInFlight.delete(nodeId);
    catalogRequestTokens.delete(nodeId);
    hydrationByNode.delete(nodeId);
    stagedPresetRequests.delete(nodeId);
  }
  resetPluginParamCatalog(ids);
  resetPluginParamDiscoveryState(ids);
}
