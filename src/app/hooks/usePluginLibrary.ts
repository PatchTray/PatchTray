import { useCallback, useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ToastOptions } from "../../components/AppToast";
import type { PluginLibraryItem } from "../../types";

type ShowToast = (message: string, options?: ToastOptions) => void;

function readDisabledPlugins(): string[] {
  try {
    const saved = localStorage.getItem("disabledPlugins");
    const parsed: unknown = saved ? JSON.parse(saved) : [];
    return Array.isArray(parsed) && parsed.every((value) => typeof value === "string") ? parsed : [];
  } catch {
    return [];
  }
}

export function usePluginLibrary(
  pluginDirs: string[],
  searchQuery: string,
  showToast: ShowToast,
) {
  const [libraryPlugins, setLibraryPlugins] = useState<PluginLibraryItem[]>([]);
  const [isScanning, setIsScanning] = useState(false);
  const [disabledPlugins, setDisabledPlugins] = useState<string[]>(readDisabledPlugins);

  useEffect(() => {
    localStorage.setItem("disabledPlugins", JSON.stringify(disabledPlugins));
  }, [disabledPlugins]);

  const scanPlugins = useCallback(async (dirs: string[] = pluginDirs) => {
    setIsScanning(true);
    try {
      const plugins = await invoke<PluginLibraryItem[]>("scan_vst3_plugins", { directories: dirs });
      setLibraryPlugins(plugins);
    } catch (error) {
      console.error("Failed to scan plugins:", error);
      showToast(`failed to scan plugins: ${String(error)}`, { type: "error" });
    } finally {
      setIsScanning(false);
    }
  }, [pluginDirs, showToast]);

  useEffect(() => {
    void scanPlugins();
  }, [scanPlugins]);

  const filteredPlugins = useMemo(() => {
    const query = searchQuery.toLowerCase();
    return libraryPlugins
      .filter((plugin) => !disabledPlugins.includes(plugin.path))
      .filter((plugin) =>
        plugin.name.toLowerCase().includes(query) ||
        plugin.developer.toLowerCase().includes(query) ||
        plugin.category.toLowerCase().includes(query),
      );
  }, [disabledPlugins, libraryPlugins, searchQuery]);

  const togglePluginDisabled = useCallback((path: string) => {
    setDisabledPlugins((current) =>
      current.includes(path)
        ? current.filter((pluginPath) => pluginPath !== path)
        : [...current, path],
    );
  }, []);

  return {
    libraryPlugins,
    filteredPlugins,
    isScanning,
    disabledPlugins,
    scanPlugins,
    togglePluginDisabled,
  };
}
