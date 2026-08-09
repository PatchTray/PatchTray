import { invoke } from "@tauri-apps/api/core";
import type { ParamDescriptor } from "../types";
// NOTE: the `.ts` extension is required for Node's type-stripping to resolve
// this relative import when the coordinator is exercised by its node:test
// suite (the store itself is a normal Vite-resolved module).
import {
  resetPluginParamDiscoveryState,
  setPluginParamDiscoveryError,
  setPluginParamDiscoveryPending,
  setPluginParamDiscoveryReady,
} from "../stores/pluginParamDiscoveryStore.ts";

/**
 * Deduplicated plugin parameter request coordinator.
 *
 * The native engine serves two overlapping needs per plugin node:
 * - a base catalog of all parameters (metadata + current values), and
 * - targeted hydration of individual parameter IDs (expensive detail work:
 *   discrete options, taper probes, plain-text formatting) for parameters the
 *   UI previously only knew by ID.
 *
 * Without coordination, every preset load or search-result assignment would
 * issue a duplicate `get_plugin_params` invoke. This module keeps per-node
 * pending state so concurrent callers union their ID sets and no request is
 * sent twice for work that is already in flight or already hydrated.
 *
 * State is intentionally module-local (not React state): it is consulted
 * synchronously by `requestPluginParams` regardless of render timing, and it
 * is invalidated by `markPluginParamsReceived` as engine events arrive.
 */

/** Largest value addressable by a uint32 parameter id. */
const MAX_UINT32 = 0xffffffff;

/**
 * Per-node count of in-flight `get_plugin_params` invocations that deliver the
 * full catalog. Base requests (no hydration IDs) and hydration requests both
 * qualify: the native side necessarily returns the entire catalog whenever it
 * serves a request, so any outbound invocation satisfies a pending base
 * request. The count (not a boolean) lets a failed invocation release the
 * pending-base state only when no other catalog-bearing request remains.
 */
const catalogRequestsInFlight = new Map<string, number>();
/** Per-node IDs currently in flight as part of a hydration request. */
const pendingHydrationIds = new Map<string, Set<number>>();
/** Per-node IDs the engine has confirmed as hydrated (isHydrated=true). */
const hydratedIds = new Map<string, Set<number>>();

/**
 * Identity token for invoke promises that may settle after a node has been
 * removed or replaced under the same graph ID. Only nodes with an unresolved
 * transport promise retain a token, so delete/undo churn cannot grow these
 * maps for the lifetime of the application.
 */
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

/**
 * Staged per-node parameter requests for a preset load that has not yet been
 * applied by the engine. Preset loads must issue ZERO `get_plugin_params`
 * invokes before the `audio session transaction applied:` (kind-2) signal,
 * because a pre-apply request enqueues against a plugin cache that does not
 * yet contain the restored node IDs and would be lost. Entries are held here
 * and flushed by the kind-2 handler (or immediately when the apply ACK
 * arrived while the load was awaited). Entries with no usable hydration IDs
 * are retained so a base catalog request still fires on flush.
 */
let stagedPresetRequests = new Map<string, number[]>();

/**
 * Monotonically increasing count of graph apply-complete signals (kind-2
 * `audio session transaction applied:`). Preset loads snapshot this before
 * awaiting `load_preset` and compare afterwards: if it moved while the
 * invoke was in flight (live session), the kind-2 handler already ran and
 * will not run again, so the staged flush must happen immediately.
 */
let pluginParamApplyEpoch = 0;

export function getPluginParamApplyEpoch(): number {
  return pluginParamApplyEpoch;
}

/** Record one graph apply-complete signal; returns the new epoch. */
export function markPluginParamApplyComplete(): number {
  pluginParamApplyEpoch += 1;
  return pluginParamApplyEpoch;
}

/**
 * Replace the staged preset request set wholesale. IDs are normalized and
 * deduped; entries with zero usable IDs are kept so a base catalog request
 * fires on flush.
 */
export function stagePresetParamRequests(
  entries: Iterable<{ nodeId: string; hydrateParamIds?: number[] }>,
): void {
  const staged = new Map<string, number[]>();
  for (const entry of entries) {
    staged.set(entry.nodeId, normalizeParamIds(entry.hydrateParamIds));
  }
  stagedPresetRequests = staged;
}

/**
 * Snapshot and clear the staged preset requests, then issue each through
 * `requestPluginParams` (which already dedupes, so overlap with generic
 * per-node requests is safe). Stale entries are never reinserted, even on
 * failure. Idempotent when nothing is staged.
 */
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
    const reason = rejected[0].reason instanceof Error
      ? rejected[0].reason.message
      : String(rejected[0].reason);
    throw new Error(
      `${rejected.length} of ${results.length} staged preset parameter request(s) failed: ${reason}`,
    );
  }
}

function hasCatalogRequest(nodeId: string): boolean {
  return (catalogRequestsInFlight.get(nodeId) ?? 0) > 0;
}

/** Human-readable failure text for a rejected invoke. */
function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function beginCatalogRequest(nodeId: string): void {
  catalogRequestsInFlight.set(nodeId, (catalogRequestsInFlight.get(nodeId) ?? 0) + 1);
}

function endCatalogRequest(nodeId: string): void {
  const count = catalogRequestsInFlight.get(nodeId);
  if (count === undefined) return;
  if (count <= 1) catalogRequestsInFlight.delete(nodeId);
  else catalogRequestsInFlight.set(nodeId, count - 1);
}

/** Keep only whole nonnegative uint32 values; dedupe and sort ascending. */
function normalizeParamIds(ids: Iterable<number> | undefined): number[] {
  const normalized = new Set<number>();
  for (const id of ids ?? []) {
    if (Number.isInteger(id) && id >= 0 && id <= MAX_UINT32) normalized.add(id);
  }
  return [...normalized].sort((a, b) => a - b);
}

function addPendingHydration(nodeId: string, ids: Iterable<number>): Set<number> {
  let pending = pendingHydrationIds.get(nodeId);
  if (!pending) {
    pending = new Set<number>();
    pendingHydrationIds.set(nodeId, pending);
  }
  for (const id of ids) pending.add(id);
  return pending;
}

function removePendingHydration(nodeId: string, ids: Iterable<number>): void {
  const pending = pendingHydrationIds.get(nodeId);
  if (!pending) return;
  for (const id of ids) pending.delete(id);
  if (pending.size === 0) pendingHydrationIds.delete(nodeId);
}

/**
 * Request the plugin parameter catalog, hydrating the given IDs if provided.
 *
 * - With no usable IDs (base catalog request): at most one catalog-bearing
 *   invoke per node at a time; duplicates while one is pending return
 *   immediately.
 * - With IDs: sends only IDs that are neither already hydrated nor already
 *   pending. Concurrent requests union correctly because pending IDs are
 *   tracked synchronously at call time. Because the native side necessarily
 *   returns the full catalog for a hydration request too, the request also
 *   establishes the pending-base state until the catalog event arrives.
 *
 * Resolves when the engine has accepted the request. If the invoke rejects,
 * only the pending hydration IDs added by this invocation are cleared, and the
 * pending-base state is released only when this invocation was the last
 * catalog-bearing request in flight — so a legitimate earlier base request is
 * never suppressed. The error is rethrown to the caller.
 */
export async function requestPluginParams(nodeId: string, hydrateParamIds?: number[]): Promise<void> {
  const ids = normalizeParamIds(hydrateParamIds);
  if (ids.length === 0) {
    if (hasCatalogRequest(nodeId)) return;
    beginCatalogRequest(nodeId);
    // Discovery lifecycle flips to pending synchronously with the real
    // invoke; deduped no-op calls return above without a transition.
    setPluginParamDiscoveryPending(nodeId);
    const invokeGeneration = beginInvokeGeneration(nodeId);
    try {
      await invoke("get_plugin_params", { nodeId });
    } catch (error) {
      if (invokeGenerationIsCurrent(nodeId, invokeGeneration)) {
        endCatalogRequest(nodeId);
        if (hasCatalogRequest(nodeId)) setPluginParamDiscoveryPending(nodeId);
        else setPluginParamDiscoveryError(nodeId, errorMessage(error));
      }
      throw error;
    } finally {
      finishInvokeGeneration(nodeId);
    }
    return;
  }

  const alreadyHydrated = hydratedIds.get(nodeId);
  const alreadyPending = pendingHydrationIds.get(nodeId);
  const missing = ids.filter((id) => !alreadyHydrated?.has(id) && !alreadyPending?.has(id));
  if (missing.length === 0) return;

  addPendingHydration(nodeId, missing);
  beginCatalogRequest(nodeId);
  setPluginParamDiscoveryPending(nodeId);
  const invokeGeneration = beginInvokeGeneration(nodeId);
  try {
    await invoke("get_plugin_params", { nodeId, hydrateParamIds: missing });
  } catch (error) {
    if (invokeGenerationIsCurrent(nodeId, invokeGeneration)) {
      removePendingHydration(nodeId, missing);
      endCatalogRequest(nodeId);
      if (hasCatalogRequest(nodeId)) setPluginParamDiscoveryPending(nodeId);
      else setPluginParamDiscoveryError(nodeId, errorMessage(error));
    }
    throw error;
  } finally {
    finishInvokeGeneration(nodeId);
  }
}

/**
 * Record a `plugin-params` engine event for a node.
 *
 * Satisfies every outstanding catalog-bearing and hydration request (a single
 * event carries the full catalog), and replaces the node's hydrated-ID set
 * with exactly the IDs the engine confirmed as hydrated (isHydrated=true).
 */
export function markPluginParamsReceived(nodeId: string, params: ParamDescriptor[]): void {
  invalidateActiveInvokeGeneration(nodeId);
  catalogRequestsInFlight.delete(nodeId);
  // Kind-13 always carries the full catalog, so it terminates every targeted
  // hydration request for this node, including an unknown/removed ParamID
  // that cannot appear in the payload. Rebuild (rather than append to) the
  // hydrated set so a replacement plugin cannot inherit stale knowledge from
  // the previous handle under the same node id.
  pendingHydrationIds.delete(nodeId);
  const hydrated = new Set<number>();
  for (const parameter of params) {
    if (parameter.isHydrated) {
      hydrated.add(parameter.id);
    }
  }
  if (hydrated.size > 0) hydratedIds.set(nodeId, hydrated);
  else hydratedIds.delete(nodeId);
  // Kind-13 plugin-params is the sole successful completion event: the node
  // is ready even when the descriptor metadata is identical to a re-emitted
  // catalog (the store's equal-state guard makes that a no-op notify).
  setPluginParamDiscoveryReady(nodeId);
}

/**
 * Record a native-side async discovery failure (kind-23 "error" status) for a
 * node. The native engine reports failures the invoke waiter cannot observe,
 * so this releases the same request-coordinator markers a rejection would
 * (catalog in-flight + pending hydration) and moves the discovery lifecycle
 * to error — a later `requestPluginParams` for that node re-issues cleanly.
 * Already-confirmed hydrated knowledge is retained: those IDs succeeded and
 * need not be re-requested.
 */
export function markPluginParamsNativeFailed(nodeId: string, error: string): void {
  invalidateActiveInvokeGeneration(nodeId);
  catalogRequestsInFlight.delete(nodeId);
  pendingHydrationIds.delete(nodeId);
  setPluginParamDiscoveryError(nodeId, error);
}

/**
 * Record that the hosted plugin identity for a node changed while metadata
 * was cached or in flight. Unlike an ordinary discovery failure, every piece
 * of coordinator knowledge is handle-specific and must be discarded before a
 * request for the replacement can be accepted.
 */
export function markPluginParamsInvalidated(nodeId: string): boolean {
  const hasStagedReplacementRequest = stagedPresetRequests.has(nodeId);
  invalidateActiveInvokeGeneration(nodeId);
  catalogRequestsInFlight.delete(nodeId);
  pendingHydrationIds.delete(nodeId);
  hydratedIds.delete(nodeId);
  resetPluginParamDiscoveryState([nodeId]);
  // A preset replacement stages its manual ParamIDs before the native graph
  // apply. Invalidation belongs to the outgoing handle; it must clear all
  // handle-specific knowledge without deleting the incoming preset's staged
  // hydration request. The caller uses the return value to avoid issuing an
  // un-targeted request before the apply-complete flush.
  return hasStagedReplacementRequest;
}

/**
 * Clear per-node request state (pending catalog requests, pending hydration,
 * hydrated knowledge) and the matching discovery lifecycle state. Without
 * node IDs, clears state for every node — used when the engine session is
 * torn down or a preset is loaded wholesale — and also empties the staged
 * preset request map. With specific node IDs, only those nodes are dropped
 * from the coordinator maps, the staged map, and the lifecycle store.
 * The apply epoch is never reset: it only ever moves forward.
 */
export function resetPluginParamRequestState(nodeIds?: Iterable<string>): void {
  if (nodeIds === undefined) {
    for (const nodeId of activeInvokeCounts.keys()) {
      invalidateActiveInvokeGeneration(nodeId);
    }
    catalogRequestsInFlight.clear();
    pendingHydrationIds.clear();
    hydratedIds.clear();
    stagedPresetRequests = new Map<string, number[]>();
    resetPluginParamDiscoveryState();
    return;
  }
  const ids = Array.from(nodeIds);
  for (const nodeId of ids) {
    invalidateActiveInvokeGeneration(nodeId);
    catalogRequestsInFlight.delete(nodeId);
    pendingHydrationIds.delete(nodeId);
    hydratedIds.delete(nodeId);
    stagedPresetRequests.delete(nodeId);
  }
  resetPluginParamDiscoveryState(ids);
}
