import { useCallback, useEffect, useRef, type MutableRefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import { parameterStore } from "../../stores/parameterStore";

export type PresetDirtyRefs = {
  baselineFingerprintRef: MutableRefObject<string | null>;
  paramsDirtyRef: MutableRefObject<boolean>;
  suppressParamDirtyRef: MutableRefObject<boolean>;
  suppressParamDirtyTimeoutRef: MutableRefObject<number | undefined>;
};

/** Throttles high-rate parameter edits and owns preset parameter-dirty state. */
export function useParameterControls() {
  const lastSentParams = useRef(new Map<string, { value: number; time: number }>());
  const pendingParamTimeouts = useRef(new Map<string, ReturnType<typeof setTimeout>>());
  const pendingParamValues = useRef(new Map<string, number>());
  const baselineFingerprintRef = useRef<string | null>(null);
  const paramsDirtyRef = useRef(false);
  const suppressParamDirtyRef = useRef(false);
  const suppressParamDirtyTimeoutRef = useRef<number | undefined>(undefined);

  const setParamThrottled = useCallback((nodeId: string, paramId: number, valueNorm: number) => {
    const key = `${nodeId}:${paramId}`;
    pendingParamValues.current.set(key, valueNorm);
    const last = lastSentParams.current.get(key) ?? { value: 0, time: 0 };
    const timeSinceLast = Date.now() - last.time;

    const apply = () => {
      const value = pendingParamValues.current.get(key) ?? valueNorm;
      lastSentParams.current.set(key, { value, time: Date.now() });
      const pending = pendingParamTimeouts.current.get(key);
      if (pending) {
        clearTimeout(pending);
        pendingParamTimeouts.current.delete(key);
      }
      pendingParamValues.current.delete(key);
      void invoke("set_param", { nodeId, paramId, valueNorm: value }).catch((error) => {
        console.error("Failed to set param:", error);
      });
    };

    if (timeSinceLast >= 50) {
      apply();
    } else {
      const pending = pendingParamTimeouts.current.get(key);
      if (pending) clearTimeout(pending);
      const timeout = setTimeout(apply, 50 - timeSinceLast);
      pendingParamTimeouts.current.set(key, timeout);
    }
  }, []);

  const flushPendingParams = useCallback(async () => {
    const pending = Array.from(pendingParamTimeouts.current.entries());
    if (pending.length === 0) return;

    for (const [key, timeout] of pending) {
      clearTimeout(timeout);
      pendingParamTimeouts.current.delete(key);
      const value = pendingParamValues.current.get(key);
      if (value === undefined) continue;
      pendingParamValues.current.delete(key);
      const separator = key.lastIndexOf(":");
      if (separator <= 0) continue;
      const nodeId = key.slice(0, separator);
      const paramId = Number(key.slice(separator + 1));
      if (!Number.isFinite(paramId)) continue;
      lastSentParams.current.set(key, { value, time: Date.now() });
      try {
        await invoke("set_param", { nodeId, paramId, valueNorm: value });
      } catch (error) {
        console.error("Failed to flush param:", error);
      }
    }
    await new Promise<void>((resolve) => { setTimeout(resolve, 30); });
  }, []);

  /**
   * Cancel throttled writes for a batch of nodes (used when nodes leave the
   * graph). For every pending key with prefix `${nodeId}:`, clears the timeout
   * and drops pending value + throttle bookkeeping. Never invokes `set_param`.
   */
  const cancelPendingParamsForNodes = useCallback((nodeIds: Iterable<string>) => {
    const prefixes = Array.from(nodeIds, (nodeId) => `${nodeId}:`);
    if (prefixes.length === 0) return;
    const matches = (key: string) => prefixes.some((prefix) => key.startsWith(prefix));

    for (const [key, timeout] of pendingParamTimeouts.current) {
      if (matches(key)) clearTimeout(timeout);
    }
    for (const map of [
      pendingParamTimeouts.current,
      pendingParamValues.current,
      lastSentParams.current,
    ]) {
      for (const key of Array.from(map.keys())) {
        if (matches(key)) map.delete(key);
      }
    }
  }, []);

  const cancelPendingParamsForNode = useCallback((nodeId: string) => {
    cancelPendingParamsForNodes([nodeId]);
  }, [cancelPendingParamsForNodes]);

  const handleSetParam = useCallback((id: string, paramId: number, valueNorm: number) => {
    if (!suppressParamDirtyRef.current) paramsDirtyRef.current = true;
    parameterStore.update(`${id}:${paramId}`, valueNorm);
    setParamThrottled(id, paramId, valueNorm);
  }, [setParamThrottled]);

  useEffect(() => () => {
    pendingParamTimeouts.current.forEach((timeout) => { clearTimeout(timeout); });
    if (suppressParamDirtyTimeoutRef.current !== undefined) {
      window.clearTimeout(suppressParamDirtyTimeoutRef.current);
    }
  }, []);

  return {
    baselineFingerprintRef,
    paramsDirtyRef,
    suppressParamDirtyRef,
    suppressParamDirtyTimeoutRef,
    flushPendingParams,
    handleSetParam,
    cancelPendingParamsForNode,
    cancelPendingParamsForNodes,
  };
}
