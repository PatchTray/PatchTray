import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { IpcErrorInfo } from "../../audio/deviceCatalog";
import type { ToastOptions } from "../../components/AppToast";
import type { PluginLibraryItem } from "../../types";
import {
  mergeDisabledPluginPaths,
  normalizePluginQuarantineRecords,
  pluginPathIsDisabled,
  pluginPathKey,
  quarantinePathsWereRemoved,
  quarantineRecordFromError,
  type PluginQuarantineRecord,
} from "../pluginQuarantine";

type ShowToast = (message: string, options?: ToastOptions) => void;

function readLegacyDisabledPlugins(): string[] {
  try {
    const saved = localStorage.getItem("disabledPlugins");
    const parsed: unknown = saved ? JSON.parse(saved) : [];
    return Array.isArray(parsed) && parsed.every((value) => typeof value === "string") ? parsed : [];
  } catch {
    return [];
  }
}

function removePath(paths: readonly string[], path: string): string[] {
  const key = pluginPathKey(path);
  return paths.filter((candidate) => pluginPathKey(candidate) !== key);
}

function upsertRecord(
  records: readonly PluginQuarantineRecord[],
  record: PluginQuarantineRecord,
): PluginQuarantineRecord[] {
  return [...records.filter((candidate) => !pluginPathIsDisabled(candidate.path, [record.path])), record];
}

function manualRecord(path: string): PluginQuarantineRecord {
  return {
    path,
    fingerprint: "",
    probe_status: "manual",
    stage: "",
    reason: "plugin quarantined for future loads by user",
    updated_at_ms: Date.now(),
    manual: true,
  };
}

export function usePluginLibrary(
  pluginDirs: string[],
  searchQuery: string,
  showToast: ShowToast,
) {
  const [libraryPlugins, setLibraryPlugins] = useState<PluginLibraryItem[]>([]);
  const [isScanning, setIsScanning] = useState(false);
  // Retained only as a migration/fallback for installs created before the
  // backend-owned quarantine store existed.
  const [legacyDisabledPlugins, setLegacyDisabledPlugins] = useState<string[]>(readLegacyDisabledPlugins);
  const [quarantineRecords, setQuarantineRecords] = useState<PluginQuarantineRecord[]>([]);
  const [quarantineHydrated, setQuarantineHydrated] = useState(false);
  const [pluginQuarantineReady, setPluginQuarantineReady] = useState(false);
  const [pluginRetryRevision, setPluginRetryRevision] = useState(0);
  const quarantineRecordsRef = useRef<PluginQuarantineRecord[]>([]);
  const quarantineHydratedRef = useRef(false);
  const legacyMigrationAttemptedRef = useRef(false);

  useEffect(() => {
    localStorage.setItem("disabledPlugins", JSON.stringify(legacyDisabledPlugins));
  }, [legacyDisabledPlugins]);

  const replaceQuarantineRecords = useCallback((
    next: PluginQuarantineRecord[],
    bumpWhenBackendRemoved: boolean,
  ) => {
    const previous = quarantineRecordsRef.current;
    quarantineRecordsRef.current = next;
    setQuarantineRecords(next);
    if (
      bumpWhenBackendRemoved &&
      quarantineHydratedRef.current &&
      quarantinePathsWereRemoved(previous, next)
    ) {
      // Fingerprint changes auto-invalidate backend records. Removing the
      // stale UI failure must also make the unchanged graph run preflight.
      setPluginRetryRevision((revision) => revision + 1);
    }
  }, []);

  const refreshPluginQuarantine = useCallback(async () => {
    try {
      const records = await invoke<PluginQuarantineRecord[] | null>("list_plugin_quarantine");
      replaceQuarantineRecords(normalizePluginQuarantineRecords(records), true);
    } catch (error) {
      console.error("Failed to read plugin quarantine:", error);
      showToast(`failed to read plugin quarantine: ${String(error)}`, { type: "error" });
    } finally {
      quarantineHydratedRef.current = true;
      setQuarantineHydrated(true);
    }
  }, [replaceQuarantineRecords, showToast]);

  useEffect(() => {
    void refreshPluginQuarantine();
  }, [refreshPluginQuarantine]);

  // One-time migration of the old WebView-local list into the backend store,
  // which is available before any preset/session reaches the native engine.
  useEffect(() => {
    if (!quarantineHydrated || legacyMigrationAttemptedRef.current) return;
    legacyMigrationAttemptedRef.current = true;
    const missing = legacyDisabledPlugins.filter((path) =>
      !quarantineRecords.some((record) => pluginPathIsDisabled(path, [record.path])));
    if (missing.length === 0) {
      setPluginQuarantineReady(true);
      return;
    }
    void (async () => {
      let pending = [...missing];
      let lastFailures: unknown[] = [];
      const retryDelaysMs = [150, 500];
      for (let attempt = 0; attempt < 3 && pending.length > 0; attempt += 1) {
        const attemptedPaths = pending;
        const results = await Promise.allSettled(
          attemptedPaths.map((path) => invoke("set_plugin_quarantine", { path })),
        );
        const migrated = attemptedPaths.filter((_, index) => results[index]?.status === "fulfilled");
        pending = attemptedPaths.filter((_, index) => results[index]?.status === "rejected");
        lastFailures = results
          .filter((result): result is PromiseRejectedResult => result.status === "rejected")
          .map((result) => result.reason);
        if (migrated.length > 0) {
          replaceQuarantineRecords(migrated.reduce(
            (records, path) => upsertRecord(records, manualRecord(path)),
            quarantineRecordsRef.current,
          ), false);
          // The backend is authoritative after a successful migration.
          setLegacyDisabledPlugins((current) =>
            current.filter((path) => !migrated.some((candidate) =>
              pluginPathIsDisabled(path, [candidate]))));
        }
        if (pending.length > 0 && attempt < retryDelaysMs.length) {
          await new Promise<void>((resolve) => {
            window.setTimeout(resolve, retryDelaysMs[attempt]);
          });
        }
      }
      if (pending.length > 0) {
        console.error("Failed to migrate legacy plugin quarantine:", lastFailures);
        showToast(
          `could not migrate ${pending.length} legacy plugin quarantine entr${pending.length === 1 ? "y" : "ies"}; audio startup is paused. restart PatchTray after backend storage is available.`,
          { type: "error", duration: Infinity },
        );
        return;
      }
      await refreshPluginQuarantine();
      setPluginQuarantineReady(true);
    })();
  }, [
    legacyDisabledPlugins,
    quarantineHydrated,
    quarantineRecords,
    refreshPluginQuarantine,
    replaceQuarantineRecords,
    showToast,
  ]);

  const disabledPlugins = useMemo(
    () => mergeDisabledPluginPaths(legacyDisabledPlugins, quarantineRecords),
    [legacyDisabledPlugins, quarantineRecords],
  );

  const scanPlugins = useCallback(async (dirs: string[] = pluginDirs) => {
    setIsScanning(true);
    try {
      const plugins = await invoke<PluginLibraryItem[]>("scan_vst3_plugins", { directories: dirs });
      setLibraryPlugins(plugins);
      // A scan can invalidate records whose on-disk fingerprint changed.
      await refreshPluginQuarantine();
    } catch (error) {
      console.error("Failed to scan plugins:", error);
      showToast(`failed to scan plugins: ${String(error)}`, { type: "error" });
    } finally {
      setIsScanning(false);
    }
  }, [pluginDirs, refreshPluginQuarantine, showToast]);

  useEffect(() => {
    void scanPlugins();
  }, [scanPlugins]);

  const filteredPlugins = useMemo(() => {
    const query = searchQuery.toLowerCase();
    return libraryPlugins
      .filter((plugin) => !pluginPathIsDisabled(plugin.path, disabledPlugins))
      .filter((plugin) =>
        plugin.name.toLowerCase().includes(query) ||
        plugin.developer.toLowerCase().includes(query) ||
        plugin.category.toLowerCase().includes(query),
      );
  }, [disabledPlugins, libraryPlugins, searchQuery]);

  /** Explicit future-load allow/quarantine control from library settings. */
  const togglePluginDisabled = useCallback(async (path: string) => {
    const wasDisabled = pluginPathIsDisabled(path, disabledPlugins);
    try {
      if (wasDisabled) {
        await invoke("clear_plugin_quarantine", { path });
        setLegacyDisabledPlugins((current) => removePath(current, path));
        replaceQuarantineRecords(quarantineRecordsRef.current.filter((record) =>
          !pluginPathIsDisabled(record.path, [path])), false);
      } else {
        await invoke("set_plugin_quarantine", { path });
        replaceQuarantineRecords(
          upsertRecord(quarantineRecordsRef.current, manualRecord(path)),
          false,
        );
      }
      // Both transitions affect whether the current graph is hostable. This
      // also makes enable an explicit retry even when graph JSON is unchanged.
      setPluginRetryRevision((revision) => revision + 1);
      await refreshPluginQuarantine();
    } catch (error) {
      console.error("Failed to update plugin quarantine:", error);
      showToast(`failed to ${wasDisabled ? "allow future loads of" : "quarantine future loads of"} plugin: ${String(error)}`, {
        type: "error",
      });
    }
  }, [disabledPlugins, refreshPluginQuarantine, replaceQuarantineRecords, showToast]);

  /**
   * Retry a failed node without changing future-load policy. A persisted
   * quarantine must be cleared first; a transient failure needs only a new
   * session generation and must never become a manual quarantine.
   */
  const retryPluginLoad = useCallback(async (path: string) => {
    const wasQuarantined = pluginPathIsDisabled(path, disabledPlugins);
    try {
      if (wasQuarantined) {
        await invoke("clear_plugin_quarantine", { path });
        setLegacyDisabledPlugins((current) => removePath(current, path));
        replaceQuarantineRecords(quarantineRecordsRef.current.filter((record) =>
          !pluginPathIsDisabled(record.path, [path])), false);
      }
      setPluginRetryRevision((revision) => revision + 1);
      if (wasQuarantined) await refreshPluginQuarantine();
    } catch (error) {
      console.error("Failed to retry plugin load:", error);
      showToast(`failed to retry plugin load: ${String(error)}`, { type: "error" });
    }
  }, [disabledPlugins, refreshPluginQuarantine, replaceQuarantineRecords, showToast]);

  /** Merge the record already persisted by a rejected backend preflight. */
  const recordPluginPreflightFailure = useCallback((info: IpcErrorInfo) => {
    const record = quarantineRecordFromError(info);
    if (!record) return;
    replaceQuarantineRecords(upsertRecord(quarantineRecordsRef.current, record), false);
  }, [replaceQuarantineRecords]);

  return {
    libraryPlugins,
    filteredPlugins,
    isScanning,
    disabledPlugins,
    quarantineRecords,
    pluginQuarantineReady,
    pluginRetryRevision,
    scanPlugins,
    togglePluginDisabled,
    retryPluginLoad,
    recordPluginPreflightFailure,
  };
}
