import type { IpcErrorInfo } from "../audio/deviceCatalog";
import type { PluginLoadFailure } from "../types";

/** Backend-owned record for a plug-in that must not be hosted automatically. */
export interface PluginQuarantineRecord {
  path: string;
  fingerprint: string;
  probe_status: string;
  stage: string;
  reason: string;
  updated_at_ms: number;
  manual: boolean;
}

/**
 * Windows VST3 identity comparison for UI state. The backend remains the
 * authority and canonicalizes filesystem paths before persisting records;
 * this folding only joins its answer to scan/preset paths that differ in
 * slash style or case.
 */
export function pluginPathKey(path: string): string {
  return path.trim().replaceAll("/", "\\").replace(/\\+$/u, "").toLocaleLowerCase("en-US");
}

export function samePluginPath(left: string | undefined, right: string | undefined): boolean {
  if (!left || !right) return false;
  return pluginPathKey(left) === pluginPathKey(right);
}

export function pluginPathIsDisabled(path: string, disabledPaths: readonly string[]): boolean {
  const key = pluginPathKey(path);
  return disabledPaths.some((candidate) => pluginPathKey(candidate) === key);
}

function stringField(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** Treat backend/disk data as untrusted and retain only usable records. */
export function normalizePluginQuarantineRecords(value: unknown): PluginQuarantineRecord[] {
  if (!Array.isArray(value)) return [];
  const byPath = new Map<string, PluginQuarantineRecord>();
  for (const entry of value) {
    if (!entry || typeof entry !== "object") continue;
    const raw = entry as Record<string, unknown>;
    const path = stringField(raw.path).trim();
    if (!path) continue;
    const record: PluginQuarantineRecord = {
      path,
      fingerprint: stringField(raw.fingerprint),
      probe_status: stringField(raw.probe_status),
      stage: stringField(raw.stage),
      reason: stringField(raw.reason),
      updated_at_ms: typeof raw.updated_at_ms === "number" && Number.isFinite(raw.updated_at_ms)
        ? Math.max(0, Math.trunc(raw.updated_at_ms))
        : 0,
      manual: raw.manual === true,
    };
    const key = pluginPathKey(path);
    const previous = byPath.get(key);
    if (!previous || record.updated_at_ms >= previous.updated_at_ms) byPath.set(key, record);
  }
  return Array.from(byPath.values());
}

export function mergeDisabledPluginPaths(
  legacyPaths: readonly string[],
  records: readonly PluginQuarantineRecord[],
): string[] {
  const byPath = new Map<string, string>();
  for (const path of legacyPaths) {
    const trimmed = path.trim();
    if (trimmed) byPath.set(pluginPathKey(trimmed), trimmed);
  }
  // Prefer the backend's canonical spelling when both sources contain a path.
  for (const record of records) byPath.set(pluginPathKey(record.path), record.path);
  return Array.from(byPath.values());
}

export function quarantinePathsWereRemoved(
  previous: readonly PluginQuarantineRecord[],
  next: readonly PluginQuarantineRecord[],
): boolean {
  const nextPaths = new Set(next.map((record) => pluginPathKey(record.path)));
  return previous.some((record) => !nextPaths.has(pluginPathKey(record.path)));
}

export function quarantineRecordFromError(info: IpcErrorInfo): PluginQuarantineRecord | null {
  if (!info.path || (info.quarantined !== true && info.code !== "plugin_quarantined")) return null;
  return {
    path: info.path,
    fingerprint: info.fingerprint ?? "",
    probe_status: info.probe_status ?? "",
    stage: info.stage ?? "",
    reason: info.message,
    updated_at_ms: Date.now(),
    manual: info.code === "plugin_quarantined" && info.probe_status === "manual",
  };
}

export function pluginLoadFailureFromRecord(record: PluginQuarantineRecord): PluginLoadFailure {
  const detail = record.manual
    ? "plugin quarantined for future loads by user"
    : record.reason.trim() || "plugin was quarantined after a failed safety probe";
  return {
    status: record.manual ? "quarantined" : "error",
    code: record.manual ? "plugin_quarantined" : undefined,
    message: detail,
    probe_status: record.probe_status || undefined,
    stage: record.stage || undefined,
    retryable: true,
  };
}

export function pluginLoadFailureFromError(info: IpcErrorInfo): PluginLoadFailure {
  const manuallyQuarantined =
    info.code === "plugin_quarantined" && info.probe_status === "manual";
  return {
    status: info.code === "plugin_quarantined" ? "quarantined" : "error",
    code: info.code ?? undefined,
    message: manuallyQuarantined
      ? "plugin quarantined for future loads by user"
      : info.message,
    probe_status: info.probe_status,
    stage: info.stage,
    retryable: info.retryable,
  };
}
