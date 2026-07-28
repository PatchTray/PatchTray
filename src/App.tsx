import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent, type MouseEvent as ReactMouseEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  addEdge,
  ReactFlow,
  reconnectEdge,
  SelectionMode,
  type Connection,
  type Edge,
  type Node,
  useEdgesState,
  useNodesState,
  type ReactFlowInstance,
  MiniMap,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";

import { FloatingToolbar } from "./components/FloatingToolbar";


import { Header } from "./components/Header";
import { nodeTypes } from "./components/PatchNode";
import { SettingsDialog, type SettingsTab } from "./components/SettingsDialog";
import { SetupIntro } from "./components/SetupIntro";
import { SetupWizard, type SetupWizardDraft } from "./components/SetupWizard";
import { Sidebar } from "./components/Sidebar";
import { StatusBar, type TutorialMode } from "./components/StatusBar";
import { ContextMenu, type ContextMenuItem } from "./components/ContextMenu";
import { UpdateNotice, UpdateRecoveryScreen, type UpdateUiState } from "./components/UpdateUi";
import { useAppDialog } from "./components/AppDialog";
import { useAppToast } from "./components/AppToast";
import { eventLabels, channelNames, FREE_TIER_VST3_NODE_LIMIT } from "./constants";
import type { AppPreferences, AppSettings, DeviceState, EngineEvent, LicenseInfo, LicenseRecoveryRequestResult, PatchNodeData, PluginLibraryItem, SettingsUpdate, Telemetry, ParamDescriptor, TutorialState } from "./types";
import { DEFAULT_APP_SETTINGS, DEFAULT_TUTORIAL_STATE } from "./types";
import { TutorialChrome } from "./tutorial/TutorialChrome";
import { getStep } from "./tutorial/steps";
import { IO_INPUT_ID, IO_OUTPUT_ID } from "./tutorial/targets";
import { useTutorialBridge } from "./tutorial/useTutorialBridge";

type SettingsPatch = {
  selected_device?: string;
  preferences?: Partial<AppPreferences>;
  plugin_directories?: string[];
  setup?: AppSettings["setup"];
  tutorial?: AppSettings["tutorial"];
};
import { graphToFlow, parseJson, serializeGraph, graphSignature, presetFingerprint, normalizeParamPages, setParamPageGrid, appendEmptyParamPage, filterEligibleNodeParams, clampParamPage, resolveTotalParamPages } from "./utils/graphUtils";

import { parameterStore } from "./stores/parameterStore";
import { meterStore } from "./stores/meterStore";

const initialTelemetry: Telemetry = { cpu_load: 0, headroom_us: 0, peak_load: 0, xrun_count: 0 };
const initialDeviceState: DeviceState = {
  status: "Stopped",
  driver_name: "No ASIO device open",
  sample_rate: 0,
  buffer_size: 0,
  input_latency: 0,
  output_latency: 0,
};

type FlowPosition = { x: number; y: number };

type GraphContextMenuState =
  | { type: "pane"; x: number; y: number; flowPosition: FlowPosition }
  | { type: "plugin-node" | "io-node" | "edge"; x: number; y: number; targetId: string }
  | { type: "sidebar-plugin"; x: number; y: number; plugin: PluginLibraryItem };

type GraphContextMenuEvent = ReactMouseEvent | globalThis.MouseEvent;

type StartupStatus = {
  running_version: string;
  recovery_mode: boolean;
  recovery_required: boolean;
  source_version?: string;
  target_version?: string;
  phase?: "awaiting_updated_boot" | "booting_target" | "interrupted";
  attempt_count: number;
  message?: string;
};

type UpdateCheckResult = {
  available: boolean;
  current_version: string;
  version?: string;
  notes?: string;
  published_at?: string;
};

type UpdateStatusPayload = {
  phase: "checking" | "available" | "up_to_date" | "downloading" | "verifying" | "preparing" | "installing" | "error";
  version?: string;
  downloaded_bytes?: number;
  total_bytes?: number;
  error?: string;
};

function isEditableContextTarget(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || target.closest("input, textarea, [contenteditable]") !== null;
}

function App() {
  const {
    alert: showDialogAlert,
    confirm: showDialogConfirm,
    prompt: showDialogPrompt,
    choice: showDialogChoice,
  } = useAppDialog();
  const { showToast } = useAppToast();
  const appWindow = getCurrentWindow();

  const edgeReconnectSuccessful = useRef(true);

  const [theme, setTheme] = useState<"dark" | "light">(() => {
    const saved = localStorage.getItem("theme");
    return (saved as "dark" | "light") || "dark";
  });
  const [searchQuery, setSearchQuery] = useState("");

  useEffect(() => {
    localStorage.setItem("theme", theme);
    if (theme === "dark") {
      document.documentElement.classList.add("dark");
    } else {
      document.documentElement.classList.remove("dark");
    }
  }, [theme]);

  /**
   * True only after the native window has been shown and painted.
   * SetupIntro waits on this so boot CSS does not run while visible:false
   * (white-flash prevention) and finish before the user sees the window.
   */
  const [windowRevealed, setWindowRevealed] = useState(false);

  // Main window starts hidden (tauri.conf visible:false) to avoid WebView2 white flash.
  // Reveal after first paint. Empty deps only — appWindow is a new object each render
  // and must not be a dependency (that re-ran show/setFocus every update and stole focus).
  // No setFocus: close-to-tray + continuous focus would fight the user.
  // SetupIntro is mounted only after windowRevealed so boot CSS never runs while hidden.
  // On auto-start (--autostart from HKCU Run), keep the window hidden in the tray but
  // still mark initialization/reveal state ready so background setup proceeds normally.
  useEffect(() => {
    let cancelled = false;
    let revealTimer: number | undefined;
    const frame = requestAnimationFrame(() => {
      void invoke<boolean>("was_launched_with_autostart")
        .then(async (autostarted) => {
          if (cancelled) return;
          if (autostarted) {
            // Auto-start: stay hidden in the tray. Mark reveal-ready so
            // background init (engine, presets, update check) proceeds.
            setWindowRevealed(true);
            return;
          }
          // Manual launch: show the window after first paint.
          return getCurrentWindow()
            .show()
            .then(async () => {
              if (cancelled) return;
              // Wait until the OS reports visible, then settle so the first frame is carbon.
              try {
                const win = getCurrentWindow();
                for (let i = 0; i < 60; i++) {
                  if (cancelled) return;
                  if (await win.isVisible()) break;
                  await new Promise((r) => {
                    window.setTimeout(r, 16);
                  });
                }
              } catch {
                /* browser / e2e */
              }
              if (cancelled) return;
              requestAnimationFrame(() => {
                if (cancelled) return;
                // Longer settle: WebView2 can report visible before the user sees the surface.
                revealTimer = window.setTimeout(() => {
                  if (!cancelled) setWindowRevealed(true);
                }, 200);
              });
            });
        })
        .catch((err) => {
          console.error("Failed to check autostart / show main window:", err);
          if (!cancelled) setWindowRevealed(true);
        });
    });
    return () => {
      cancelled = true;
      cancelAnimationFrame(frame);
      if (revealTimer !== undefined) window.clearTimeout(revealTimer);
    };
  }, []);

  const [engineRunning, setEngineRunning] = useState(false);
  const [startupStatus, setStartupStatus] = useState<StartupStatus | null>(null);
  const [bootAttempt, setBootAttempt] = useState(0);
  const [recoveryRetrying, setRecoveryRetrying] = useState(false);
  const [updateUi, setUpdateUi] = useState<UpdateUiState>({ phase: "idle", dismissed: false });
  /** Hide interrupted-update banner after user dismiss; reset on new startup status with interruption. */
  const [interruptedDismissed, setInterruptedDismissed] = useState(false);
  /** Background boot checks must not open a persistent error panel (offline/dev/unconfigured). */
  const quietUpdateCheckRef = useRef(false);
  /** Latest updateUi snapshot so timer/listener re-check guards never read stale phase. */
  const updateUiRef = useRef<UpdateUiState>(updateUi);
  /** Last focus/online re-check timestamp; starts hot because startup just checked. */
  const lastPassiveRecheckRef = useRef(Date.now());
  /** Pending startup-check retry timers; cleared on unmount and when a chain restarts. */
  const startupRetryTimersRef = useRef<number[]>([]);

  const [devices, setDevices] = useState<string[]>([]);
  // Restored from settings.json via get_settings on init (not localStorage).
  const [selectedDevice, setSelectedDevice] = useState("");
  const settingsHydrated = useRef(false);
  /** Latest settings snapshot for partial updates (avoids stale closures). */
  const settingsRef = useRef<AppSettings>(DEFAULT_APP_SETTINGS);
  const [deviceState, setDeviceState] = useState<DeviceState>(initialDeviceState);
  const [telemetry, setTelemetry] = useState<Telemetry>(initialTelemetry);
  const [latencySamples, setLatencySamples] = useState(0);
  const [pluginLatencies, setPluginLatencies] = useState<Record<string, number>>({});
  const [presets, setPresets] = useState<string[]>([]);
  // Hydrated from settings.json `active_preset` in initApp (not localStorage primary).
  const [selectedPreset, setSelectedPreset] = useState("");
  const didAutoloadPreset = useRef(false);
  const [licenseInfo, setLicenseInfo] = useState<LicenseInfo>({ edition: "PatchTray Free", is_pro: false });
  const [settingsOpen, setSettingsOpen] = useState(false);
  /**
   * First-run setup flow.
   * null = not yet decided (settings still loading);
   * true = first run (intro then wizard); false = hide (completed / migrated / dismissed).
   */
  const [showSetupWizard, setShowSetupWizard] = useState<boolean | null>(null);
  /** Intro plays once before the wizard panel on first run. */
  const [showSetupIntro, setShowSetupIntro] = useState(false);
  const [setupFinishing, setSetupFinishing] = useState(false);
  /** Ref mirror for async engine listeners (avoid opening ASIO mid-setup). */
  const setupInProgressRef = useRef(false);
  const [portConfigNodeId, setPortConfigNodeId] = useState<string | null>(null);
  const [contextMenu, setContextMenu] = useState<GraphContextMenuState | null>(null);
  const [activeTab, setActiveTab] = useState<SettingsTab>("audio");
  const [tutorialState, setTutorialState] = useState<TutorialState>(DEFAULT_TUTORIAL_STATE);
  const [licenseKey, setLicenseKey] = useState("");
  const [showMiniMap, setShowMiniMap] = useState(false);

  useEffect(() => {
    const unlistenPromise = listen<LicenseInfo>("license-updated", ({ payload }) => {
      setLicenseInfo(payload);
    });
    return () => {
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  const [libraryPlugins, setLibraryPlugins] = useState<PluginLibraryItem[]>([]);
  const [isScanning, setIsScanning] = useState(false);
  const [reactFlowInstance, setReactFlowInstance] = useState<ReactFlowInstance<Node<PatchNodeData>, Edge> | null>(null);
  const [presetLoadedEpoch, setPresetLoadedEpoch] = useState(0);
  const flowContainerRef = useRef<HTMLElement>(null);
  /** Set on the first pan, zoom, or node drag — the auto-fit stands down after it. */
  const userMovedCamera = useRef(false);

  // Restored from settings.json `plugin_directories` on init.
  const [pluginDirs, setPluginDirs] = useState<string[]>(() => [
    ...DEFAULT_APP_SETTINGS.plugin_directories,
  ]);

  const [disabledPlugins, setDisabledPlugins] = useState<string[]>(() => {
    const saved = localStorage.getItem("disabledPlugins");
    return saved ? JSON.parse(saved) : [];
  });

  const [inputGain, setInputGain] = useState<number>(() => {
    const saved = localStorage.getItem("inputGain");
    return saved ? parseFloat(saved) : 0;
  });

  const [outputGain, setOutputGain] = useState<number>(() => {
    const saved = localStorage.getItem("outputGain");
    return saved ? parseFloat(saved) : 0;
  });

  useEffect(() => {
    localStorage.setItem("disabledPlugins", JSON.stringify(disabledPlugins));
  }, [disabledPlugins]);

  useEffect(() => {
    localStorage.setItem("inputGain", inputGain.toString());
  }, [inputGain]);

  useEffect(() => {
    localStorage.setItem("outputGain", outputGain.toString());
  }, [outputGain]);

  useEffect(() => {
    const unlistenPromise = listen("open-settings", () => {
      setSettingsOpen(true);
    });
    return () => {
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  /** Returns true when the check completed without error (regardless of update found). */
  const checkForUpdate = useCallback(async (options?: { userInitiated?: boolean }): Promise<boolean> => {
    const userInitiated = options?.userInitiated === true;
    quietUpdateCheckRef.current = !userInitiated;
    setUpdateUi((current) => ({
      ...current,
      phase: "checking",
      error: undefined,
      operation: "check",
      // User-initiated recheck should re-open the notice path; background stays non-intrusive.
      dismissed: userInitiated ? false : current.dismissed,
    }));
    try {
      const result = await invoke<UpdateCheckResult>("check_for_update");
      quietUpdateCheckRef.current = false;
      if (result.available && result.version) {
        setUpdateUi({
          phase: "available",
          currentVersion: result.current_version,
          version: result.version,
          notes: result.notes,
          operation: "check",
          dismissed: false,
        });
      } else {
        setUpdateUi({
          phase: "up_to_date",
          currentVersion: result.current_version,
          operation: "check",
          dismissed: true,
        });
        if (userInitiated) {
          showToast("already on the latest version", { type: "success", duration: 2500 });
        }
      }
      return true;
    } catch (error) {
      const message = String(error).toLowerCase();
      if (userInitiated) {
        quietUpdateCheckRef.current = false;
        setUpdateUi({
          phase: "error",
          error: message,
          operation: "check",
          dismissed: false,
        });
      } else {
        // Offline / unconfigured endpoint / dev builds: stay quiet; recheck chip remains available.
        quietUpdateCheckRef.current = false;
        console.warn("background update check failed:", error);
        setUpdateUi((current) => ({
          ...current,
          phase: "idle",
          error: undefined,
          operation: "check",
          dismissed: true,
        }));
      }
      return false;
    }
  }, [showToast]);

  const installUpdate = useCallback(() => {
    quietUpdateCheckRef.current = false;
    setUpdateUi((current) => ({
      ...current,
      phase: "downloading",
      error: undefined,
      operation: "install",
      dismissed: false,
    }));
    void invoke("install_update").catch((error) => {
      setUpdateUi((current) => ({
        ...current,
        phase: "error",
        error: String(error).toLowerCase(),
        operation: "install",
        dismissed: false,
      }));
    });
  }, []);

  const retryRecovery = useCallback(async () => {
    setRecoveryRetrying(true);
    try {
      const next = await invoke<StartupStatus>("retry_after_update_recovery");
      setStartupStatus(next);
      if (!next.recovery_mode) setBootAttempt((attempt) => attempt + 1);
    } catch (error) {
      showToast(`could not retry startup: ${String(error).toLowerCase()}`, { type: "error" });
    } finally {
      setRecoveryRetrying(false);
    }
  }, [showToast]);

  useEffect(() => {
    const unlistenPromise = listen<UpdateStatusPayload>("update-status", ({ payload }) => {
      // Backend emits error on failed check; suppress when this was a quiet background probe.
      if (payload.phase === "error" && quietUpdateCheckRef.current) {
        quietUpdateCheckRef.current = false;
        setUpdateUi((current) => ({
          ...current,
          phase: "idle",
          error: undefined,
          dismissed: true,
        }));
        return;
      }
      if (payload.phase !== "checking") {
        quietUpdateCheckRef.current = false;
      }
      setUpdateUi((current) => ({
        ...current,
        phase: payload.phase,
        version: payload.version ?? current.version,
        downloadedBytes: payload.downloaded_bytes ?? current.downloadedBytes,
        totalBytes: payload.total_bytes ?? current.totalBytes,
        error: payload.error,
        operation:
          ["downloading", "verifying", "preparing", "installing"].includes(payload.phase)
            ? "install"
            : payload.phase === "error"
              ? current.operation
              : "check",
        dismissed:
          payload.phase === "up_to_date"
            ? true
            : payload.phase === "checking"
              ? current.dismissed
              : false,
      }));
    });
    return () => {
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  // Keep the mirror current so the interval/focus guards below never act on stale phase.
  useEffect(() => {
    updateUiRef.current = updateUi;
  }, [updateUi]);

  /**
   * Guarded quiet re-check for timers and window events. Skips while a check or
   * install is in flight, or while an actionable result (update notice, install
   * error) owns the update UI. "up_to_date" is allowed through: it is only a
   * passive Settings indicator, so without it the periodic re-check could never
   * run again after the first successful probe.
   * Returns the check outcome, or null when the guard skipped the attempt.
   */
  const recheckUpdateQuietly = useCallback(async (): Promise<boolean | null> => {
    const { phase, operation } = updateUiRef.current;
    const mayRecheck =
      phase === "idle" ||
      phase === "up_to_date" ||
      (phase === "error" && operation === "check");
    if (!mayRecheck) return null;
    return checkForUpdate({ userInitiated: false });
  }, [checkForUpdate]);

  /**
   * Startup probe with recovery from a quietly-failed check: retries on a fixed
   * backoff (+30s, +2m, +10m), each attempt guarded so it never interrupts a
   * user-driven check/install, stopping permanently after the first success.
   */
  const checkForUpdateWithStartupRetry = useCallback(() => {
    // A fresh chain supersedes pending retries from a previous boot attempt.
    startupRetryTimersRef.current.forEach((timer) => window.clearTimeout(timer));
    startupRetryTimersRef.current = [];
    const RETRY_DELAYS_MS = [30_000, 2 * 60_000, 10 * 60_000];
    const scheduleAttempt = (attempt: number) => {
      if (attempt >= RETRY_DELAYS_MS.length) return;
      const timer = window.setTimeout(() => {
        void recheckUpdateQuietly().then((result) => {
          // null = guarded out (another flow owns the update UI) — stop the chain.
          if (result === null || result) return;
          scheduleAttempt(attempt + 1);
        });
      }, RETRY_DELAYS_MS[attempt]);
      startupRetryTimersRef.current.push(timer);
    };
    void checkForUpdate({ userInitiated: false }).then((ok) => {
      if (!ok) scheduleAttempt(0);
    });
  }, [checkForUpdate, recheckUpdateQuietly]);

  // Proactive re-check: the app can stay open for days while an update ships.
  useEffect(() => {
    const RECHECK_INTERVAL_MS = 4 * 60 * 60 * 1000;
    const interval = window.setInterval(() => {
      void recheckUpdateQuietly();
    }, RECHECK_INTERVAL_MS);
    return () => window.clearInterval(interval);
  }, [recheckUpdateQuietly]);

  // Refocus / network-restore re-check, throttled so focus churn can't spam probes.
  useEffect(() => {
    const PASSIVE_THROTTLE_MS = 5 * 60 * 1000;
    const onMaybeRecheck = () => {
      const now = Date.now();
      if (now - lastPassiveRecheckRef.current < PASSIVE_THROTTLE_MS) return;
      lastPassiveRecheckRef.current = now;
      void recheckUpdateQuietly();
    };
    window.addEventListener("focus", onMaybeRecheck);
    window.addEventListener("online", onMaybeRecheck);
    return () => {
      window.removeEventListener("focus", onMaybeRecheck);
      window.removeEventListener("online", onMaybeRecheck);
    };
  }, [recheckUpdateQuietly]);

  // Pending startup retry timers must not fire after unmount.
  useEffect(() => {
    return () => {
      startupRetryTimersRef.current.forEach((timer) => window.clearTimeout(timer));
      startupRetryTimersRef.current = [];
    };
  }, []);

  // Healthy post-update health check cleared recovery — resume normal initialization.
  useEffect(() => {
    const unlistenPromise = listen("update-recovery-complete", () => {
      setStartupStatus((current) =>
        current
          ? {
              ...current,
              recovery_mode: false,
              recovery_required: false,
              phase: undefined,
              message: undefined,
              attempt_count: 0,
            }
          : {
              running_version: "",
              recovery_mode: false,
              recovery_required: false,
              attempt_count: 0,
            },
      );
      setBootAttempt((attempt) => attempt + 1);
    });
    return () => {
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);


  const scanPlugins = useCallback(async (dirs: string[] | any = pluginDirs) => {
    const dirsArray = Array.isArray(dirs) ? dirs : pluginDirs;
    setIsScanning(true);
    try {
      const plugins = await invoke<PluginLibraryItem[]>("scan_vst3_plugins", { directories: dirsArray });
      setLibraryPlugins(plugins);
    } catch (e) {
      console.error("Failed to scan plugins:", e);
      showToast("failed to scan plugins: " + String(e), { type: "error" });
    } finally {
      setIsScanning(false);
    }
  }, [pluginDirs, showToast]);

  useEffect(() => {
    scanPlugins();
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
  }, [libraryPlugins, searchQuery, disabledPlugins]);

  // Preference toggles restored from settings.json on init.
  const [startWithWindows, setStartWithWindows] = useState(false);
  const [minimizeToTray, setMinimizeToTray] = useState(true);
  const [hardwareAcceleration, setHardwareAcceleration] = useState(true);
  const [uiScale, setUiScale] = useState(100);

  const isProActive = licenseInfo.is_pro;

  const toggleBypass = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, bypassed: !node.data.bypassed } } : node));
  }, []);

  const deletePlugin = useCallback((id: string) => {
    setNodes((nds) => {
      const node = nds.find((candidate) => candidate.id === id);
      // Drop UI-side subscriptions/state for the node being removed. The meter
      // store exposes explicit unsubscribe; parameterStore cleanup also emits
      // to any still-mounted widget before React removes the node.
      for (const param of node?.data.params ?? []) {
        const key = `${id}:${param.id}`;
        parameterStore.remove(key);
        meterStore.unsubscribe(key);
      }
      return nds.filter((candidate) => candidate.id !== id);
    });
    setEdges((eds) => eds.filter((edge) => edge.source !== id && edge.target !== id));
  }, []);

  const openEditor = useCallback((id: string, name?: string) => {
    runCommand(async () => {
      await invoke("open_plugin_editor", { nodeId: id, pluginName: name ?? id });
    });
  }, []);

  const closeEditor = useCallback((id: string) => {
    runCommand(async () => {
      await invoke("close_plugin_editor", { nodeId: id });
    });
  }, []);

  const toggleCollapse = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, collapsed: !node.data.collapsed } } : node));
  }, []);

  const pageChange = useCallback((id: string, page: number) => {
    setNodes((nds) => nds.map((node) => {
      if (node.id !== id) return node;
      // Defensive clamp against out-of-range navigation (params may lag pageCount).
      const eligibleCount = filterEligibleNodeParams(node.data.params).length;
      const totalPages = resolveTotalParamPages(eligibleCount, node.data.pageCount);
      const currentPage = clampParamPage(page, totalPages);
      return { ...node, data: { ...node.data, currentPage } };
    }));
  }, []);

  const toggleConfigure = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => node.id === id ? { ...node, data: { ...node.data, configureMode: !node.data.configureMode } } : node));
  }, []);

  const updateParamGrid = useCallback((id: string, page: number, grid: number[]) => {
    setNodes((nds) => nds.map((node) => {
      if (node.id !== id) return node;
      // Merge page-aware update; drop legacy flat paramGrid once customized.
      const existing = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const paramPages = setParamPageGrid(existing, page, grid);
      const { paramGrid: _legacy, ...rest } = node.data;
      return {
        ...node,
        data: {
          ...rest,
          paramPages,
        },
      };
    }));
  }, []);

  const addParamPage = useCallback((id: string) => {
    setNodes((nds) => nds.map((node) => {
      if (node.id !== id) return node;
      const existing = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      // Shared eligible filter with PatchNode so totalPages cannot drift.
      const eligibleCount = filterEligibleNodeParams(node.data.params).length;
      const { paramPages, pageCount, newPageIndex } = appendEmptyParamPage(
        existing,
        eligibleCount,
        node.data.pageCount,
      );
      const { paramGrid: _legacy, ...rest } = node.data;
      return {
        ...node,
        data: {
          ...rest,
          paramPages,
          pageCount,
          currentPage: newPageIndex,
        },
      };
    }));
  }, []);


  const lastSentParams = useRef<Map<string, { value: number; time: number }>>(new Map());
  const pendingParamTimeouts = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());
  /** Latest intended value per param key — used when flushing throttled set_param before save. */
  const pendingParamValues = useRef<Map<string, number>>(new Map());

  /** Fingerprint of the graph at last preset load/save — dirty-check baseline. */
  const baselineFingerprintRef = useRef<string | null>(null);
  /** True when any param was tweaked since the baseline (param values are not in the fingerprint). */
  const paramsDirtyRef = useRef(false);
  /** While a preset is being applied, engine-emitted parameter-changed events must not count as edits. */
  const suppressParamDirtyRef = useRef(false);
  const suppressParamDirtyTimeoutRef = useRef<number | undefined>(undefined);

  const setParamThrottled = useCallback((nodeId: string, paramId: number, valueNorm: number) => {
    const key = `${nodeId}:${paramId}`;
    pendingParamValues.current.set(key, valueNorm);
    const now = Date.now();
    const last = lastSentParams.current.get(key) ?? { value: 0, time: 0 };
    const timeSinceLast = now - last.time;

    const doInvoke = () => {
      const value = pendingParamValues.current.get(key) ?? valueNorm;
      lastSentParams.current.set(key, { value, time: Date.now() });
      const pending = pendingParamTimeouts.current.get(key);
      if (pending) {
        clearTimeout(pending);
        pendingParamTimeouts.current.delete(key);
      }
      pendingParamValues.current.delete(key);
      invoke("set_param", { nodeId, paramId, valueNorm: value }).catch((e) =>
        console.error("Failed to set param:", e)
      );
    };

    if (timeSinceLast >= 50) {
      doInvoke();
    } else {
      const pending = pendingParamTimeouts.current.get(key);
      if (pending) {
        clearTimeout(pending);
      }
      const timeout = setTimeout(doInvoke, 50 - timeSinceLast);
      pendingParamTimeouts.current.set(key, timeout);
    }
  }, []);

  /** Flush any throttled set_param calls so engine state matches UI before GET_GRAPH. */
  const flushPendingParams = useCallback(async () => {
    const pending = Array.from(pendingParamTimeouts.current.entries());
    if (pending.length === 0) return;

    for (const [key, timeout] of pending) {
      clearTimeout(timeout);
      pendingParamTimeouts.current.delete(key);
      const value = pendingParamValues.current.get(key);
      if (value === undefined) continue;
      pendingParamValues.current.delete(key);
      const sep = key.lastIndexOf(":");
      if (sep <= 0) continue;
      const nodeId = key.slice(0, sep);
      const paramId = Number(key.slice(sep + 1));
      if (!Number.isFinite(paramId)) continue;
      lastSentParams.current.set(key, { value, time: Date.now() });
      try {
        await invoke("set_param", { nodeId, paramId, valueNorm: value });
      } catch (e) {
        console.error("Failed to flush param:", e);
      }
    }
    // Brief settle so the control/message thread can apply setValue before getStateInformation.
    await new Promise((r) => setTimeout(r, 30));
  }, []);

  const handleSetParam = useCallback((id: string, paramId: number, valueNorm: number) => {
    if (!suppressParamDirtyRef.current) paramsDirtyRef.current = true;
    parameterStore.update(`${id}:${paramId}`, valueNorm);
    setParamThrottled(id, paramId, valueNorm);
  }, [setParamThrottled]);

  const [nodes, setNodes, onNodesChange] = useNodesState<Node<PatchNodeData>>([
    {
      id: "asio-input",
      type: "patch",
      position: { x: 50, y: 180 },
      draggable: true,
      deletable: false,
      data: {
        label: "ASIO Input",
        type: "input",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        driverName: initialDeviceState.driver_name,
      },
    },
    {
      id: "asio-output",
      type: "patch",
      position: { x: 820, y: 180 },
      draggable: true,
      deletable: false,
      data: {
        label: "ASIO Output",
        type: "output",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        driverName: initialDeviceState.driver_name,
      },
    },
  ]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);

  // Dirty-tracking baseline: fingerprint the initial canvas once. Null-guarded so
  // the empty dep array stays a one-shot even under StrictMode double-invoke.
  useEffect(() => {
    baselineFingerprintRef.current ??= presetFingerprint(nodes, edges);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /**
   * Dirty when any param was tweaked since the baseline, or the persisted graph
   * shape (nodes/edges/positions/config) differs from the last load/save.
   */
  const isPresetDirty = useCallback(() =>
    paramsDirtyRef.current ||
    (baselineFingerprintRef.current !== null && presetFingerprint(nodes, edges) !== baselineFingerprintRef.current),
  [nodes, edges]);

  /**
   * Reset the canvas to the blank slate: drop all plugin nodes (with the same
   * parameterStore/meterStore cleanup as deletePlugin) and every edge, keep the
   * I/O nodes and their channel config, and snap them back to default positions.
   * The debounced set_graph effect tears down engine-side plugins on its own.
   */
  const clearCanvasToBlank = useCallback(() => {
    // Clean sub-stores for removed plugin nodes (same pattern as deletePlugin).
    nodes.forEach((node) => {
      if (node.data.type !== "plugin") return;
      node.data.params?.forEach((param) => {
        parameterStore.remove(`${node.id}:${param.id}`);
        meterStore.unsubscribe(`${node.id}:${param.id}`);
      });
    });
    // Blank slate: keep I/O nodes (and their channel config), reset positions to defaults.
    const blankNodes = nodes
      .filter((n) => n.data.type === "input" || n.data.type === "output")
      .map((n) => ({ ...n, position: { x: n.data.type === "input" ? 50 : 820, y: 180 } }));
    setNodes(blankNodes);
    setEdges([]);
    baselineFingerprintRef.current = presetFingerprint(blankNodes, []);
    paramsDirtyRef.current = false;
    setPresetLoadedEpoch((epoch) => epoch + 1); // re-fit view on the blank canvas
  }, [nodes, setNodes, setEdges]);

  useEffect(() => {
    let edgesChanged = false;
    let nodesChanged = false;

    // 1. Compute reachable from Input
    const reachableFromInput = new Set<string>();
    const inputNode = nodes.find((n) => n.data.type === "input");
    if (inputNode) {
      reachableFromInput.add(inputNode.id);
      let changed = true;
      while (changed) {
        changed = false;
        edges.forEach((e) => {
          if (reachableFromInput.has(e.source) && !reachableFromInput.has(e.target)) {
            reachableFromInput.add(e.target);
            changed = true;
          }
        });
      }
    }

    // 2. Compute can reach Output
    const canReachOutput = new Set<string>();
    const outputNode = nodes.find((n) => n.data.type === "output");
    if (outputNode) {
      canReachOutput.add(outputNode.id);
      let changed = true;
      while (changed) {
        changed = false;
        edges.forEach((e) => {
          if (canReachOutput.has(e.target) && !canReachOutput.has(e.source)) {
            canReachOutput.add(e.source);
            changed = true;
          }
        });
      }
    }

    const newNodes = nodes.map((node) => {
      // Only plugin nodes use the isRouted flag for their LED
      if (node.data.type !== "plugin") return node;
      const routed = reachableFromInput.has(node.id) || canReachOutput.has(node.id);
      if (node.data.isRouted !== routed) {
        nodesChanged = true;
        return { ...node, data: { ...node.data, isRouted: routed } };
      }
      return node;
    });

    const newEdges = edges.map((edge) => {
      const sourceNode = nodes.find((n) => n.id === edge.source);
      if (!sourceNode) return edge;

      const isSourceInput = sourceNode.data.type === "input";
      const isBypassed = sourceNode.data.bypassed;

      let stroke = "#00ff66";
      let animated = true;

      if (isSourceInput) {
        stroke = "#ff6600";
      } else if (isBypassed) {
        stroke = "#ff6600";
        animated = true;
      }

      if (
        edge.animated !== animated ||
        edge.style?.stroke !== stroke ||
        edge.style?.strokeWidth !== 2 ||
        edge.style?.strokeDasharray !== "6, 4"
      ) {
        edgesChanged = true;
        return {
          ...edge,
          animated,
          style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" },
        };
      }
      return edge;
    });

    if (nodesChanged) {
      setNodes(newNodes);
    }
    if (edgesChanged) {
      setEdges(newEdges);
    }
  }, [nodes, edges, setEdges, setNodes]);

  useEffect(() => {
    setNodes((nds) => nds.map((node) => node.data.type === "plugin"
      ? {
          ...node,
          data: {
            ...node.data,
            onToggleBypass: toggleBypass,
            onDelete: deletePlugin,
            onOpenEditor: openEditor,
            onCloseEditor: closeEditor,
            onToggleCollapse: toggleCollapse,
            onPageChange: pageChange,
            onToggleConfigure: toggleConfigure,
            onUpdateParamGrid: updateParamGrid,
            onAddParamPage: addParamPage,
            onSetParam: handleSetParam,
          }
        }
      : node));
  }, [closeEditor, deletePlugin, openEditor, setNodes, toggleBypass, toggleCollapse, pageChange, toggleConfigure, updateParamGrid, addParamPage, handleSetParam]);

  const onConnect = useCallback((connection: Connection) => {
    if (connection.source === connection.target) return;
    if (!connection.sourceHandle || !connection.targetHandle) return;
    const sourceNode = nodes.find((n) => n.id === connection.source);
    const isSourceInput = sourceNode?.data.type === "input";
    const isBypassed = sourceNode?.data.bypassed;

    let stroke = "#00ff66";
    let animated = true;

    if (isSourceInput) {
      stroke = "#ff6600";
    } else if (isBypassed) {
      stroke = "#ff6600";
      animated = true;
    }

    setEdges((eds) => addEdge({
      ...connection,
      animated,
      style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" }
    }, eds));
  }, [nodes, setEdges]);

  const onReconnectStart = useCallback(() => {
    edgeReconnectSuccessful.current = false;
  }, []);

  const onReconnect = useCallback((oldEdge: Edge, newConnection: Connection) => {
    edgeReconnectSuccessful.current = true;
    setEdges((els) => reconnectEdge(oldEdge, newConnection, els));
  }, [setEdges]);

  const onReconnectEnd = useCallback((_: any, edge: Edge) => {
    if (!edgeReconnectSuccessful.current) {
      setEdges((eds) => eds.filter((e) => e.id !== edge.id));
    }
    edgeReconnectSuccessful.current = true;
  }, [setEdges]);

  const onEdgeContextMenu = useCallback((event: GraphContextMenuEvent, edge: Edge) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    setContextMenu({
      type: "edge",
      x: event.clientX,
      y: event.clientY,
      targetId: edge.id,
    });
  }, []);

  const handleNodeContextMenu = useCallback((event: GraphContextMenuEvent, node: Node<PatchNodeData>) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    const type = (node.data.type === "input" || node.data.type === "output") ? "io-node" : "plugin-node";
    setContextMenu({
      type,
      x: event.clientX,
      y: event.clientY,
      targetId: node.id,
    });
  }, []);

  const handlePaneContextMenu = useCallback((event: GraphContextMenuEvent) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    if (!reactFlowInstance) return;

    const screenPos = { x: event.clientX, y: event.clientY };
    const flowPos = reactFlowInstance.screenToFlowPosition(screenPos);

    setContextMenu({
      type: "pane",
      x: event.clientX,
      y: event.clientY,
      flowPosition: flowPos,
    });
  }, [reactFlowInstance]);

  const handleSidebarPluginContextMenu = useCallback((event: ReactMouseEvent, plugin: PluginLibraryItem) => {
    event.preventDefault();
    setContextMenu({
      type: "sidebar-plugin",
      x: event.clientX,
      y: event.clientY,
      plugin,
    });
  }, []);

  /**
   * Build + validate-save the settings document (backend schema).
   * `active_preset` is intentionally absent: the backend owns it and carries it
   * over from its own state.
   */
  const persistSettings = useCallback(async (patch: SettingsPatch) => {
    if (!settingsHydrated.current) return;
    const prev = settingsRef.current;
    const next: SettingsUpdate = {
      selected_device: patch.selected_device ?? prev.selected_device,
      preferences: {
        ...prev.preferences,
        ...(patch.preferences ?? {}),
      },
      plugin_directories: patch.plugin_directories ?? prev.plugin_directories,
      // Preserve setup gate across partial preference writes.
      setup: patch.setup ?? prev.setup ?? DEFAULT_APP_SETTINGS.setup,
      tutorial: patch.tutorial ?? prev.tutorial ?? DEFAULT_APP_SETTINGS.tutorial,
    };
    try {
      const saved = await invoke<AppSettings>("update_settings", { next });
      settingsRef.current = saved;
      // Keep UI in sync with server-side clamp/normalize.
      setSelectedDevice(saved.selected_device);
      setUiScale(saved.preferences.ui_scale);
      setStartWithWindows(saved.preferences.start_with_windows);
      setMinimizeToTray(saved.preferences.minimize_to_system_tray);
      setHardwareAcceleration(saved.preferences.hardware_acceleration);
      setPluginDirs(saved.plugin_directories);
      setTutorialState(saved.tutorial ?? DEFAULT_TUTORIAL_STATE);
    } catch (e) {
      console.error("Failed to persist settings:", e);
      showToast("failed to save settings: " + String(e).toLowerCase(), { type: "error" });
    }
  }, [showToast, setTutorialState]);

  /** Persist a tutorial-state patch through the settings pipeline. */
  const persistTutorial = useCallback((patch: Partial<TutorialState>) => {
    const next = { ...tutorialState, ...patch };
    setTutorialState(next);
    void persistSettings({ tutorial: next });
  }, [tutorialState, persistSettings]);

  // ─── Tutorial bridge: route effect, Esc, persistence, pan/zoom locks ──
  const tutorial = useTutorialBridge({
    nodes,
    edges,
    tutorialSettings: tutorialState,
    persistTutorial,
    portConfigOpen: portConfigNodeId !== null,
    settingsOpen,
    contextMenuOpen: contextMenu !== null,
    setupWizardOpen: showSetupWizard === true,
  });

  const handleSavePortConfig = useCallback((nodeId: string, portType: "mono" | "stereo", selectedChannels: number[]) => {
    // Single stereo/mono port per side — the handle id is always "out-stereo" (input node) or "in-stereo" (output node).
    const activeHandle = nodeId === "asio-input" ? "out-stereo" : "in-stereo";
    const activeHandles = new Set<string>([activeHandle]);

    setNodes((nds) =>
      nds.map((node) => {
        if (node.id === nodeId) {
          const channels = Math.max(...selectedChannels) + 1;
          return {
            ...node,
            data: {
              ...node.data,
              portType,
              selectedChannels,
              channels,
            },
          };
        }
        return node;
      })
    );

    // Remove any edges that were connected to handles that are no longer active on the node.
    setEdges((eds) =>
      eds.filter((edge) => {
        if (edge.source === nodeId) {
          return activeHandles.has(edge.sourceHandle ?? "");
        }
        if (edge.target === nodeId) {
          return activeHandles.has(edge.targetHandle ?? "");
        }
        return true;
      })
    );

    setPortConfigNodeId(null);
    tutorial.notifyPortSaved(nodeId, selectedChannels.length);
  }, [setNodes, setEdges, tutorial]);

  const configNode = useMemo(() => {
    return nodes.find((n) => n.id === portConfigNodeId);
  }, [nodes, portConfigNodeId]);

  useEffect(() => {
    const scale = uiScale / 100;
    // Native webview zoom scales client coordinates, getBoundingClientRect and
    // devicePixelRatio consistently, keeping React Flow's coordinate math correct
    // (unlike CSS `zoom` which breaks edge alignment, drop position and node dragging).
    try {
      getCurrentWebview().setZoom(scale).catch(() => {
        document.body.style.zoom = String(scale);
      });
    } catch {
      document.body.style.zoom = String(scale);
    }
  }, [uiScale]);

  useEffect(() => {
    const unlistenEngine = listen<EngineEvent>("engine-event", (event) => {
      const { kind, message } = event.payload;
      const label = eventLabels[kind] ?? `KIND_${kind}`;
      if (kind !== 3) {
        console.log(`${new Date().toLocaleTimeString()} ${label}: ${message}`);
      }
      if (kind === 3) setTelemetry(parseJson<Telemetry>(message) ?? initialTelemetry);
      if (kind === 6) {
        const parsed = parseJson<string[]>(message);
        if (parsed) {
          setDevices(parsed);
          // During first-run setup, never auto-pick the first enumerated driver —
          // that would open ASIO before the user chooses (and toast open failures).
          setSelectedDevice((current) => {
            if (current.trim()) return current;
            if (setupInProgressRef.current) return "";
            return parsed[0] || "";
          });
        }
      }
      if (kind === 7) {
        const parsed = parseJson<DeviceState>(message);
        if (parsed) {
          setDeviceState(parsed);
          // Suppress device-state error toasts during setup (user has not confirmed a driver yet).
          if (parsed.error_message && !setupInProgressRef.current) {
            showToast(parsed.error_message.toLowerCase(), { type: "error" });
          }
        }
      }
      if (kind === 5 && !setupInProgressRef.current) {
        showToast(message.toLowerCase(), { type: "error" });
      }
      if (kind === 4) {
        // EVENT_WINDOW: Authoritative editor status sync from C++ engine (code 0 = open, 2 = closed, 1 = error).
        const openedPrefix = "plugin editor opened:";
        const closedPrefix = "plugin editor closed:";
        if (message.startsWith(openedPrefix) || message.startsWith(closedPrefix)) {
          const isOpen = message.startsWith(openedPrefix);
          const nodeId = message.substring((isOpen ? openedPrefix : closedPrefix).length);
          setNodes((nds) => nds.map((node) =>
            node.id === nodeId ? { ...node, data: { ...node.data, editorOpen: isOpen } } : node
          ));
        } else if (event.payload.code === 1) {
          console.warn("Plugin editor error:", message);
        }
      }
    });
    const unlistenLatency = listen<EngineEvent>("latency-changed", (event) => {
      const parsed = parseJson<{
        latency_samples: number;
        plugins?: Array<{ node_id: string; latency_samples: number }>;
      }>(event.payload.message);
      setLatencySamples(parsed?.latency_samples ?? event.payload.code);

      const latencies: Record<string, number> = {};
      if (parsed?.plugins && Array.isArray(parsed.plugins)) {
        for (const p of parsed.plugins) {
          if (p && typeof p.node_id === "string" && typeof p.latency_samples === "number") {
            latencies[p.node_id] = p.latency_samples;
          }
        }
      }
      setPluginLatencies(latencies);
    });
    const unlistenPluginParams = listen<EngineEvent>("plugin-params", (event) => {
      const { message } = event.payload;
      const parsed = parseJson<{ node_id: string; params: ParamDescriptor[] }>(message);
      if (parsed) {
        const { node_id, params } = parsed;
        setNodes((nds) => nds.map((n) => n.id === node_id ? { ...n, data: { ...n.data, params } } : n));
        for (const p of params) {
          parameterStore.update(`${node_id}:${p.id}`, p.currentValueNormalized, p.currentValuePlain);
        }
      }
    });
    const unlistenParameterChanged = listen<EngineEvent>("parameter-changed", (event) => {
      const { message } = event.payload;
      const parsed = parseJson<{ node_id: string; param_id: number; value_norm: number; plain: string }>(message);
      if (parsed) {
        const { node_id, param_id, value_norm, plain } = parsed;
        // Native plugin-editor edits count as user edits (unless a preset apply is in flight).
        if (!suppressParamDirtyRef.current) paramsDirtyRef.current = true;
        parameterStore.update(`${node_id}:${param_id}`, value_norm, plain);
        setNodes((nds) => nds.map((n) => {
          if (n.id !== node_id) return n;
          if (!n.data.params) return n;
          const updatedParams = n.data.params.map((p) =>
            p.id === param_id
              ? { ...p, currentValueNormalized: value_norm, currentValuePlain: plain }
              : p
          );
          return { ...n, data: { ...n.data, params: updatedParams } };
        }));
      }
    });
    const unlistenMeterUpdate = listen<EngineEvent>("meter-update", (event) => {
      const { message } = event.payload;
      const parsed = parseJson<{ node_id: string; meters: { param_id: number; value_norm: number; plain: string }[] }>(message);
      if (parsed) {
        const { node_id, meters } = parsed;
        for (const m of meters) {
          meterStore.update(`${node_id}:${m.param_id}`, m.value_norm, m.plain);
        }
      }
    });
    return () => {
      unlistenEngine.then((fn) => fn());
      unlistenLatency.then((fn) => fn());
      unlistenPluginParams.then((fn) => fn());
      unlistenParameterChanged.then((fn) => fn());
      unlistenMeterUpdate.then((fn) => fn());
    };
  }, []);


  const handleSelectedDeviceChange = useCallback((device: string) => {
    setSelectedDevice(device);
    void persistSettings({ selected_device: device });
  }, [persistSettings]);

  const handleStartWithWindowsChange = useCallback((checked: boolean) => {
    setStartWithWindows(checked);
    void persistSettings({ preferences: { start_with_windows: checked } }).then(() => {
      // persistSettings already updates settingsRef.current on success, but
      // does not restore the toggle on failure. On a failed save, the
      // authoritative value is settingsRef.current.preferences.start_with_windows
      // (unchanged by the failed call), so snap the toggle back to it.
      // The generic error toast is already surfaced by persistSettings.
      // We detect failure by comparing: if settingsRef wasn't updated to the
      // requested value, the save failed.
      const authoritative = settingsRef.current.preferences.start_with_windows;
      if (authoritative !== checked) {
        setStartWithWindows(authoritative);
      }
    });
  }, [persistSettings]);

  const handleMinimizeToTrayChange = useCallback((checked: boolean) => {
    setMinimizeToTray(checked);
    void persistSettings({ preferences: { minimize_to_system_tray: checked } });
  }, [persistSettings]);

  const handleHardwareAccelerationChange = useCallback((checked: boolean) => {
    setHardwareAcceleration(checked);
    void persistSettings({ preferences: { hardware_acceleration: checked } });
  }, [persistSettings]);

  const handleUiScaleChange = useCallback((scale: number) => {
    setUiScale(scale);
    void persistSettings({ preferences: { ui_scale: scale } });
  }, [persistSettings]);

  // Sync the ASIO driver name onto the ASIO Input/Output node data so the cards can display it.
  useEffect(() => {
    const driverName = deviceState.driver_name || (deviceState.status === "Running" ? selectedDevice : "No ASIO device open");
    setNodes((nds) => nds.map((node) =>
      (node.data.type === "input" || node.data.type === "output")
        ? { ...node, data: { ...node.data, driverName } }
        : node
    ));
  }, [deviceState.driver_name, deviceState.status, selectedDevice, setNodes]);

  // Sync plugin latencies to nodes
  useEffect(() => {
    setNodes((nds) => nds.map((n) => {
      if (n.data.type !== "plugin") return n;
      const currentLat = n.data.latency ?? 0;
      const targetLat = pluginLatencies[n.id] ?? 0;
      if (currentLat === targetLat) return n;
      return { ...n, data: { ...n.data, latency: targetLat } };
    }));
  }, [pluginLatencies, setNodes]);

  // Open selected ASIO device. CRITICAL: dependency key must be a stable string derived from channel selection (not the raw nodes array) to avoid infinite loops during telemetry/state updates.
  const inputNode = nodes.find((n) => n.data.type === "input");
  const outputNode = nodes.find((n) => n.data.type === "output");
  const inputChannels = inputNode?.data.selectedChannels ?? [0, 1];
  const outputChannels = outputNode?.data.selectedChannels ?? [0, 1];
  const openDeviceKey = `${selectedDevice}|in${inputChannels.join(",")}|out${outputChannels.join(",")}`;

  useEffect(() => {
    // Do not open ASIO during first-run intro/wizard — no driver is confirmed yet.
    if (setupInProgressRef.current || showSetupWizard === true) return;
    if (engineRunning && selectedDevice.trim()) {
      const payload = JSON.stringify({
        device_name: selectedDevice,
        input_channels: inputChannels,
        output_channels: outputChannels,
      });
      console.log(`Opening ASIO device: ${selectedDevice} in_ch=[${inputChannels}] out_ch=[${outputChannels}]`);
      invoke("open_device", { deviceName: payload }).catch((e) => {
        console.error("Failed to open device:", e);
        showToast("failed to open device: " + String(e), { type: "error" });
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [openDeviceKey, engineRunning, showToast, showSetupWizard]);


  useEffect(() => {
    const initApp = async () => {
      try {
        // This is intentionally the first engine-adjacent call. Recovery mode is
        // backend-authoritative and must keep ASIO, presets, and the graph asleep.
        const status = await invoke<StartupStatus>("get_startup_status");
        setStartupStatus(status);
        // Interrupted installer transition (source still running) carries a message without recovery_mode.
        if (status.phase === "interrupted" || (status.message && !status.recovery_mode)) {
          setInterruptedDismissed(false);
        }
        if (status.recovery_mode) return;


        // Load settings before device enum so the saved driver wins over "first device".
        try {
          const settings = await invoke<AppSettings>("get_settings");
          settingsRef.current = settings;
          setTutorialState(settings.tutorial ?? DEFAULT_TUTORIAL_STATE);
          const savedDevice = (settings.selected_device ?? "").trim();
          if (savedDevice) setSelectedDevice(savedDevice);
          const prefs = settings.preferences ?? DEFAULT_APP_SETTINGS.preferences;
          setUiScale(Math.min(150, Math.max(75, Math.round(Number(prefs.ui_scale) || 100))));
          setStartWithWindows(!!prefs.start_with_windows);
          setMinimizeToTray(prefs.minimize_to_system_tray !== false);
          setHardwareAcceleration(prefs.hardware_acceleration !== false);
          if (Array.isArray(settings.plugin_directories) && settings.plugin_directories.length > 0) {
            setPluginDirs(settings.plugin_directories);
          }
          // Hydrate selectedPreset from settings.active_preset (authoritative
          // source, written by the backend after an authorized save or load).
          // When it is empty and a single preset exists, the backend adopts that
          // file as the free-tier slot, so no client-side migration is needed.
          const savedActivePreset = (settings.active_preset ?? "").trim();
          if (savedActivePreset) {
            setSelectedPreset(savedActivePreset);
          }
          // Backend migrates missing setup key → completed:true for existing installs.
          // Cold install (defaults) has completed:false → intro + wizard.
          const setupCompleted = settings.setup?.completed === true;
          const needsSetup = !setupCompleted;
          setupInProgressRef.current = needsSetup;
          setShowSetupWizard(needsSetup);
          setShowSetupIntro(needsSetup);
          // Returning users who finished setup but not the guide: status-bar offer only.
          // Never auto-START — user must click [ run guide ].
          // Defer offer until after this effect's state commits so tutorialSettings is current.
          if (setupCompleted) {
            const tut = settings.tutorial ?? DEFAULT_TUTORIAL_STATE;
            if (!tut.completed && !tut.skipped) {
              queueMicrotask(() => {
                tutorial.offerIfEligible();
              });
            }
          }
        } catch (e) {
          console.error("Failed to load settings:", e);
          // Fail closed for returning users: do not trap behind wizard if settings load fails.
          setupInProgressRef.current = false;
          setShowSetupWizard(false);
          setShowSetupIntro(false);
        } finally {
          settingsHydrated.current = true;
        }

        const running = await invoke<boolean>("engine_running");
        if (!running) {
          await invoke("start_engine");
        }
        setEngineRunning(true);
        await invoke("enumerate_devices");
        // Startup probe retries on a fixed backoff when the quiet check fails.
        checkForUpdateWithStartupRetry();

      } catch (e) {
        console.error("Failed to start audio engine:", e);
        showToast("failed to start audio engine: " + String(e), { type: "error" });
      }

      invoke<LicenseInfo>("get_license_info").then(setLicenseInfo).catch(() => {});
    };
    initApp();
    // tutorial.offerIfEligible is stable enough for one-shot hydrate; omit from deps to avoid re-init.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bootAttempt, checkForUpdateWithStartupRetry, showToast]);

  const runCommand = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (e) {
      showToast(String(e).toLowerCase(), { type: "error" });
    }
  };

  const lastSentGain = useRef<{ input: number; output: number; time: number }>({
    input: 0,
    output: 0,
    time: 0,
  });
  const pendingGainTimeout = useRef<any>(null);

  const applyGainThrottled = (input: number, output: number, force = false) => {
    const now = Date.now();
    const timeSinceLast = now - lastSentGain.current.time;

    const doInvoke = () => {
      lastSentGain.current = { input, output, time: Date.now() };
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
        pendingGainTimeout.current = null;
      }
      invoke("set_gain", {
        inputGainDb: input,
        outputGainDb: output,
      }).catch((e) => console.error("Failed to set gain:", e));
    };

    if (force || timeSinceLast >= 50) {
      doInvoke();
    } else {
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
      }
      pendingGainTimeout.current = setTimeout(doInvoke, 50 - timeSinceLast);
    }
  };

  const handleGainChange = (type: "input" | "output", value: number) => {
    let newInput = inputGain;
    let newOutput = outputGain;
    if (type === "input") {
      newInput = value;
      setInputGain(value);
    } else {
      newOutput = value;
      setOutputGain(value);
    }
    applyGainThrottled(newInput, newOutput);
  };


  useEffect(() => {
    if (engineRunning) {
      applyGainThrottled(inputGain, outputGain, true);
    }
  }, [engineRunning]);

  useEffect(() => {
    return () => {
      if (pendingGainTimeout.current) {
        clearTimeout(pendingGainTimeout.current);
      }
      pendingParamTimeouts.current.forEach((timeout) => { clearTimeout(timeout); });
    };
  }, []);

  const handleToggleEngine = () => runCommand(async () => {
    // Engine control thread runs for app lifetime; interactive toggle only opens/closes the device.
    if (engineRunning) {

      await invoke("close_device");
      setEngineRunning(false);
    } else {

      setEngineRunning(true);
      await invoke("enumerate_devices");
    }
  });

  const addPluginByPath = useCallback(async (name: string, path: string, customPosition?: FlowPosition) => {
    if (
      !isProActive
      && nodes.filter((node) => node.data.type === "plugin").length >= FREE_TIER_VST3_NODE_LIMIT
    ) {
      await showDialogAlert({
        title: "system // limit",
        message: `free tier is limited to ${FREE_TIER_VST3_NODE_LIMIT} vst3 nodes. unlock pro in settings to add unlimited nodes`,
        confirmLabel: "ok"
      });
      setSettingsOpen(true);
      return;
    }
    const id = `plugin-${Date.now()}`;
    const defaultPosition = (nds: Node<PatchNodeData>[]) => ({
      x: 380,
      y: 140 + nds.filter((node) => node.data.type === "plugin").length * 120
    });
    setNodes((nds) => [...nds, {
      id,
      type: "patch",
      position: customPosition ?? defaultPosition(nds),
      draggable: true,
      deletable: true,
      data: {
        label: name,
        pluginLabel: name,
        type: "plugin",
        path,
        channels: 2,
        bypassed: false,
        onToggleBypass: toggleBypass,
        onDelete: deletePlugin,
        onOpenEditor: openEditor,
        onCloseEditor: closeEditor,
        onToggleCollapse: toggleCollapse,
        onPageChange: pageChange,
        onToggleConfigure: toggleConfigure,
        onUpdateParamGrid: updateParamGrid,
        onAddParamPage: addParamPage,
        onSetParam: handleSetParam,
      },
    }]);
    tutorial.notifyPluginAdded(id);
  }, [isProActive, nodes, toggleBypass, deletePlugin, openEditor, closeEditor, toggleCollapse, pageChange, toggleConfigure, updateParamGrid, addParamPage, handleSetParam, setNodes, showDialogAlert, tutorial]);

  const handleAddPluginDir = useCallback((dir: string) => {
    if (pluginDirs.includes(dir)) return;
    const next = [...pluginDirs, dir];
    setPluginDirs(next);
    void persistSettings({ plugin_directories: next });
    scanPlugins(next);
  }, [pluginDirs, scanPlugins, persistSettings]);

  const handleRemovePluginDir = useCallback((dir: string) => {
    const next = pluginDirs.filter((d) => d !== dir);
    setPluginDirs(next);
    void persistSettings({ plugin_directories: next });
    scanPlugins(next);
  }, [pluginDirs, scanPlugins, persistSettings]);

  const handleTogglePluginDisabled = useCallback((path: string) => {
    setDisabledPlugins((prev) => {
      if (prev.includes(path)) {
        return prev.filter((p) => p !== path);
      } else {
        return [...prev, path];
      }
    });
  }, []);

  const onDragOver = useCallback((event: DragEvent) => {
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
  }, []);

  const onDrop = useCallback(
    (event: DragEvent) => {
      event.preventDefault();

      if (!reactFlowInstance) return;

      const rawData = event.dataTransfer.getData("application/reactflow");
      if (!rawData) return;

      try {
        const { name, path } = JSON.parse(rawData);

        const screenPos = reactFlowInstance.screenToFlowPosition({
          x: event.clientX,
          y: event.clientY,
        });

        const position = {
          x: screenPos.x - 104,
          y: screenPos.y - 68,
        };

        addPluginByPath(name, path, position);
      } catch (e) {
        console.error("Failed to parse drag-and-drop data:", e);
      }
    },
    [reactFlowInstance, addPluginByPath]
  );

  /** Stamp live ASIO driver label onto I/O nodes (presets do not store device identity). */
  const withLiveDriverName = useCallback((flowNodes: Node<PatchNodeData>[]) => {
    const driverName =
      deviceState.driver_name ||
      (deviceState.status === "Running" ? selectedDevice : "No ASIO device open");
    return flowNodes.map((node) =>
      node.data.type === "input" || node.data.type === "output"
        ? { ...node, data: { ...node.data, driverName } }
        : node,
    );
  }, [deviceState.driver_name, deviceState.status, selectedDevice]);

  const attachPluginCallbacks = useCallback((flowNodes: Node<PatchNodeData>[]) => {
    return flowNodes.map((node) =>
      node.data.type === "plugin"
        ? {
            ...node,
            data: {
              ...node.data,
              onToggleBypass: toggleBypass,
              onDelete: deletePlugin,
              onOpenEditor: openEditor,
              onCloseEditor: closeEditor,
              onToggleCollapse: toggleCollapse,
              onPageChange: pageChange,
              onToggleConfigure: toggleConfigure,
              onUpdateParamGrid: updateParamGrid,
              onAddParamPage: addParamPage,
              onSetParam: handleSetParam,
            },
          }
        : node,
    );
  }, [
    toggleBypass,
    deletePlugin,
    openEditor,
    closeEditor,
    toggleCollapse,
    pageChange,
    toggleConfigure,
    updateParamGrid,
    addParamPage,
    handleSetParam,
  ]);

  const applyLoadedPreset = useCallback(async (name: string) => {
    // Backend enforces free-tier single-slot; no client-side pro gate here.
    suppressParamDirtyRef.current = true;
    if (suppressParamDirtyTimeoutRef.current !== undefined) {
      window.clearTimeout(suppressParamDirtyTimeoutRef.current);
      suppressParamDirtyTimeoutRef.current = undefined;
    }
    const preset = await invoke<string>("load_preset", { name });
    const restored = graphToFlow(preset);
    const nodesWithCallbacks = withLiveDriverName(attachPluginCallbacks(restored.nodes));
    setNodes(nodesWithCallbacks);
    setEdges(restored.edges);
    baselineFingerprintRef.current = presetFingerprint(nodesWithCallbacks, restored.edges);
    paramsDirtyRef.current = false;
    // The engine emits parameter-changed events while applying restored state;
    // those must not count as user edits.
    suppressParamDirtyTimeoutRef.current = window.setTimeout(() => {
      suppressParamDirtyRef.current = false;
      suppressParamDirtyTimeoutRef.current = undefined;
    }, 2000);
    // Trigger fitting from an effect after React Flow has rendered and measured
    // the asynchronously restored nodes.
    setPresetLoadedEpoch((epoch) => epoch + 1);
    nodesWithCallbacks.forEach((node) => {
      if (node.data.type === "plugin") {
        invoke("get_plugin_params", { nodeId: node.id }).catch((err) =>
          console.error("Rescan params failed:", err),
        );
      }
    });
  }, [attachPluginCallbacks, withLiveDriverName, setNodes, setEdges]);

  const tutorialStatus = tutorial.state.status;
  const tutorialStep = tutorial.state.step;

  /**
   * While the guide runs it owns the camera: it locks pan/zoom and frames each
   * step's target itself. The housekeeping fits below are deferred (boot reveal,
   * preset autoload) and would otherwise land mid-guide and undo that framing —
   * leaving the user staring at a step target they cannot reach.
   */
  const tutorialOwnsCamera = useRef(false);
  useEffect(() => {
    tutorialOwnsCamera.current = tutorialStatus === "active";
  }, [tutorialStatus]);

  /**
   * Keep the graph fitted until the user takes the camera.
   *
   * A single fit N frames after reveal is not enough: the pane it measures is
   * not the pane the user ends up looking at. Webview zoom (ui scale) resizes
   * the whole viewport after settings hydrate, the window is created hidden and
   * shown later, and node dimensions are only known once React Flow has
   * measured them. A fit computed before any of that leaves a stale transform —
   * which is what showed up as "loads zoomed into the asio input node", the
   * left node being what survives the crop.
   *
   * So: fit only once the pane and the nodes have real dimensions, and re-fit
   * on every container resize until the user pans, zooms, or drags a node.
   */
  useEffect(() => {
    const container = flowContainerRef.current;
    if (!windowRevealed || !reactFlowInstance || !container) return;

    let frameId = 0;
    const refit = () => {
      cancelAnimationFrame(frameId);
      frameId = requestAnimationFrame(() => {
        if (userMovedCamera.current || tutorialOwnsCamera.current) return;

        const { width, height } = container.getBoundingClientRect();
        if (width < 1 || height < 1) return; // hidden window / collapsed pane

        const flowNodes = reactFlowInstance.getNodes();
        if (flowNodes.length === 0) return;
        // Unmeasured nodes have no bounds — fitting on them yields a garbage
        // transform that then sticks, since nothing re-fits afterwards.
        if (flowNodes.some((n) => !n.measured?.width || !n.measured?.height)) return;

        // maxZoom 1: a sparse graph should sit at 100%, never magnified.
        reactFlowInstance.fitView({ padding: 0.2, maxZoom: 1, duration: 0 });
      });
    };

    refit();
    const observer = new ResizeObserver(refit);
    observer.observe(container);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frameId);
    };
  }, [reactFlowInstance, windowRevealed]);

  useEffect(() => {
    if (presetLoadedEpoch === 0 || !windowRevealed || !reactFlowInstance) return;

    // Fit only once the restored nodes have real dimensions. A single rAF after
    // setNodes races React Flow's measurement pass — fitting then yields a
    // garbage transform that lands zoomed on the asio input node (the leftmost
    // node is what survives the crop). Retry per frame until the pane and every
    // node are measured, capped so a hidden window or a failed measure can't
    // spin forever.
    let frameId = 0;
    let attempts = 0;
    const fitWhenMeasured = () => {
      if (tutorialOwnsCamera.current) return;

      const rect = flowContainerRef.current?.getBoundingClientRect();
      const flowNodes = reactFlowInstance.getNodes();
      const paneReady = !!rect && rect.width >= 1 && rect.height >= 1;
      const nodesReady = flowNodes.length > 0
        && flowNodes.every((n) => n.measured?.width && n.measured?.height);

      if (paneReady && nodesReady) {
        // Same framing as the initial fit: a sparse graph should sit at 100%,
        // never magnified.
        reactFlowInstance.fitView({ padding: 0.2, maxZoom: 1, duration: 200 });
        return;
      }
      if (++attempts >= 60) return; // ~1s of frames — give up rather than spin
      frameId = requestAnimationFrame(fitWhenMeasured);
    };
    frameId = requestAnimationFrame(fitWhenMeasured);
    return () => cancelAnimationFrame(frameId);
  }, [presetLoadedEpoch, reactFlowInstance, windowRevealed]);

  // Guided tour: bring the camera to the step's canvas target. The guide locks
  // pan/zoom, so a target sitting outside the viewport (e.g. 'asio output' when
  // the user was zoomed into 'asio input') would otherwise be unreachable.
  useEffect(() => {
    if (tutorialStatus !== "active" || !reactFlowInstance) return;
    const frame = getStep(tutorialStep)?.frame;
    if (!frame) return;

    const frameId = requestAnimationFrame(() => {
      reactFlowInstance.fitView({
        nodes:
          frame === "io" ? [{ id: IO_INPUT_ID }, { id: IO_OUTPUT_ID }] : undefined,
        padding: 0.25,
        // Two nodes alone would otherwise fit at the 2x cap and read as a lurch.
        maxZoom: 1.2,
        duration: 240,
      });
    });
    return () => cancelAnimationFrame(frameId);
  }, [tutorialStatus, tutorialStep, reactFlowInstance]);

  // `active_preset` is not persisted from here. The backend records it as part
  // of an authorized save, load, rename, or delete, so selection state in the UI
  // can never become a source of preset authorization.

  // After the engine is up, restore the last selected preset (if it still exists).
  // Backend list_presets filters free tier to the active preset only.
  useEffect(() => {
    if (!engineRunning || didAutoloadPreset.current) return;
    didAutoloadPreset.current = true;

    void (async () => {
      try {
        const list = await invoke<string[]>("list_presets");
        setPresets(list);
        const saved = settingsRef.current.active_preset?.trim() || selectedPreset;
        if (saved && list.includes(saved)) {
          setSelectedPreset(saved);
          await applyLoadedPreset(saved);
        } else if (!saved && list.length > 0) {
          // No active preset but files exist (pro): leave unselected.
          setSelectedPreset("");
        } else if (!saved) {
          setSelectedPreset("");
        }
      } catch (e) {
        console.error("Failed to restore presets:", e);
      }
    })();
  }, [engineRunning, applyLoadedPreset, selectedPreset]);

  const refreshPresets = useCallback(() => {
    invoke<string[]>("list_presets").then((list) => {
      setPresets(list);
    }).catch((e) => {
      console.error("Failed to list presets:", e);
    });
  }, []);

  /**
   * Save flow shared by the save button and the unsaved-changes guard.
   * Returns true only when the save fully completed (preset-saved ok); false on
   * user cancel of the name prompt or free-tier rejection. Failures throw so the
   * caller's runCommand surfaces the error toast.
   */
  const savePresetFlow = useCallback(async (): Promise<boolean> => {
    // Selected preset → overwrite in place. "no preset" → prompt for a new name.
    let name = selectedPreset.trim();
    if (!name) {
      const prompted = await showDialogPrompt({
        title: "system // preset",
        message: "preset name",
        defaultValue: "Default",
        confirmLabel: "save",
        cancelLabel: "cancel",
      });
      if (!prompted) return false;
      name = prompted.trim();
      if (!name) return false;
    }

    // Free tier: reject if this would create a second preset file.
    // Allow if overwriting the existing free slot (selected or only name).
    if (!isProActive) {
      const isNewName = !presets.includes(name);
      const hasExistingPreset = presets.length >= 1;
      if (hasExistingPreset && isNewName && name !== selectedPreset) {
        showToast("free tier is limited to 1 preset.", { type: "warning" });
        return false;
      }
    }

    // Ensure last knob moves reach the engine before state capture.
    await flushPendingParams();
    const uiGraph = serializeGraph(nodes, edges);

    // Graph is already live — do not set_graph before save (empty state rebuild
    // stalled the control thread and raced param polling). save_preset is
    // fire-and-forget; completion arrives on "preset-saved".
    // Subscribe BEFORE invoke so we cannot miss a fast completion event.
    let settled = false;
    let resolveSaved!: (v: { ok: boolean; name: string; error?: string }) => void;
    let rejectSaved!: (e: Error) => void;
    const saved = new Promise<{ ok: boolean; name: string; error?: string }>((resolve, reject) => {
      resolveSaved = resolve;
      rejectSaved = reject;
    });

    const timer = window.setTimeout(() => {
      if (settled) return;
      settled = true;
      unlisten();
      rejectSaved(new Error("preset save timed out"));
    }, 10000);

    const unlisten = await listen<{ ok: boolean; name: string; error?: string }>(
      "preset-saved",
      (event) => {
        if (settled) return;
        if (event.payload.name !== name) return;
        settled = true;
        window.clearTimeout(timer);
        unlisten();
        resolveSaved(event.payload);
      },
    );

    await invoke("save_preset", { name, currentUiGraph: uiGraph });
    const result = await saved;
    if (!result.ok) {
      throw new Error(result.error || "preset save failed");
    }
    await refreshPresets();
    setSelectedPreset(name);
    // The saved graph becomes the dirty-check baseline.
    baselineFingerprintRef.current = presetFingerprint(nodes, edges);
    paramsDirtyRef.current = false;
    showToast(`preset saved: ${name.toLowerCase()}`, { type: "success" });
    tutorial.notifyPresetSaved();
    return true;
  }, [selectedPreset, showDialogPrompt, isProActive, presets, flushPendingParams, nodes, edges, refreshPresets, showToast, tutorial]);

  const savePreset = () => runCommand(async () => {
    await savePresetFlow();
  });

  /**
   * Unsaved-changes gate before preset switching / reload.
   * true = proceed (clean, saved, or discarded); false = abort the switch.
   */
  const guardUnsavedChanges = useCallback(async (): Promise<boolean> => {
    if (!isPresetDirty()) return true;
    const choice = await showDialogChoice({
      title: "system // unsaved changes",
      message: "the current preset has unsaved changes. save before switching?",
      confirmLabel: "save",
      secondaryLabel: "discard",
      cancelLabel: "cancel",
    });
    if (choice === "cancel") return false;
    if (choice === "secondary") return true;
    return await savePresetFlow(); // false (e.g. name prompt cancelled) aborts the switch
  }, [isPresetDirty, showDialogChoice, savePresetFlow]);

  const handlePresetChange = (name: string) => runCommand(async () => {
    if (name === selectedPreset) return;
    if (!(await guardUnsavedChanges())) return;
    if (!name) {
      setSelectedPreset("");
      clearCanvasToBlank();
      return;
    }
    // Backend enforces free-tier single-slot; no client-side pro gate.
    setSelectedPreset(name);
    await applyLoadedPreset(name);
  });

  const loadPreset = () => runCommand(async () => {
    if (!selectedPreset) return;
    if (!(await guardUnsavedChanges())) return;
    await applyLoadedPreset(selectedPreset);
  });

  const renamePreset = () => runCommand(async () => {
    if (!selectedPreset) return;
    const prompted = await showDialogPrompt({
      title: "system // preset",
      message: "rename preset",
      defaultValue: selectedPreset,
      confirmLabel: "rename",
      cancelLabel: "cancel",
    });
    if (!prompted) return;
    const newName = prompted.trim();
    if (!newName || newName === selectedPreset) return;
    await invoke("rename_preset", { oldName: selectedPreset, newName });
    await refreshPresets();
    setSelectedPreset(newName);
    showToast(`preset renamed: ${newName.toLowerCase()}`, { type: "success" });
  });

  const deletePreset = () => runCommand(async () => {
    if (!selectedPreset) return;
    await invoke("delete_preset", { name: selectedPreset });
    await refreshPresets();
    setSelectedPreset("");
  });

  const activateLicense = async (): Promise<boolean> => {
    try {
      const info = await invoke<LicenseInfo>("activate_license", { licenseKey });
      setLicenseInfo(info);
      setLicenseKey("");
      return info.is_pro === true;
    } catch (e) {
      showToast(String(e).toLowerCase(), { type: "error" });
      return false;
    }
  };

  const deactivateLicense = () => runCommand(async () => {
    await invoke("deactivate_license");
    setLicenseInfo(await invoke<LicenseInfo>("get_license_info"));
  });

  const requestLicenseRecovery = useCallback(
    async (email: string): Promise<LicenseRecoveryRequestResult> =>
      invoke<LicenseRecoveryRequestResult>("request_license_recovery", { email }),
    [],
  );

  const confirmLicenseRecovery = useCallback(
    async (email: string, code: string): Promise<boolean> => {
      const info = await invoke<LicenseInfo>("confirm_license_recovery", { email, code });
      setLicenseInfo(info);
      setLicenseKey("");
      return info.is_pro === true;
    },
    [],
  );

  /** Wizard-only activate: returns success without toast-blocking the flow. */
  const activateLicenseFromWizard = useCallback(async (key: string): Promise<boolean> => {
    try {
      const info = await invoke<LicenseInfo>("activate_license", { licenseKey: key });
      setLicenseInfo(info);
      return info.is_pro === true;
    } catch (e) {
      console.error("Wizard license activation failed:", e);
      return false;
    }
  }, []);

  const handleSetupIntroComplete = useCallback(() => {
    setShowSetupIntro(false);
  }, []);

  // Keep ref in sync for engine-event handlers.
  useEffect(() => {
    setupInProgressRef.current = showSetupWizard === true;
  }, [showSetupWizard]);

  /**
   * Finish / skip-all: write full settings document + setup.completed, apply UI, dismiss.
   * License activation already ran in-wizard if the user chose pro.
   * `options.startTutorial` — true when the user picked the interactive guide
   * on the finish step; false (skip/skip-all/blank canvas) marks the tutorial skipped.
   */
  const handleSetupWizardComplete = useCallback(async (draft: SetupWizardDraft, options?: { startTutorial?: boolean }) => {
    if (setupFinishing) return;
    setSetupFinishing(true);

    const selected = draft.selectedDevice.trim();
    if (selected) setSelectedDevice(selected);
    setUiScale(draft.uiScale);
    setStartWithWindows(draft.startWithWindows);
    setMinimizeToTray(draft.minimizeToTray);
    setHardwareAcceleration(draft.hardwareAcceleration);

    const startTutorial = options?.startTutorial === true;
    const completedAt = new Date().toISOString();
    const tutorialPatch: TutorialState = startTutorial
      ? { completed: false, skipped: false, current_step: 1, completed_at: null }
      : { completed: false, skipped: true, current_step: 0, completed_at: null };

    // Listed field by field rather than spread from the current document:
    // `active_preset` is backend-owned and must not be echoed back as an input.
    const current = settingsRef.current;
    const next: SettingsUpdate = {
      $schema: current.$schema,
      selected_device: selected || current.selected_device || "",
      preferences: {
        ...current.preferences,
        ui_scale: draft.uiScale,
        start_with_windows: draft.startWithWindows,
        minimize_to_system_tray: draft.minimizeToTray,
        hardware_acceleration: draft.hardwareAcceleration,
      },
      plugin_directories:
        current.plugin_directories?.length > 0
          ? current.plugin_directories
          : DEFAULT_APP_SETTINGS.plugin_directories,
      setup: {
        completed: true,
        completed_at: completedAt,
        skipped: draft.skippedAny,
      },
      tutorial: tutorialPatch,
    };

    try {
      if (!settingsHydrated.current) {
        settingsHydrated.current = true;
      }
      const saved = await invoke<AppSettings>("update_settings", { next });
      settingsRef.current = saved;
      setSelectedDevice(saved.selected_device);
      setUiScale(saved.preferences.ui_scale);
      setStartWithWindows(saved.preferences.start_with_windows);
      setMinimizeToTray(saved.preferences.minimize_to_system_tray);
      setHardwareAcceleration(saved.preferences.hardware_acceleration);
      setPluginDirs(saved.plugin_directories);
      setTutorialState(saved.tutorial ?? DEFAULT_TUTORIAL_STATE);
    } catch (e) {
      console.error("Failed to persist setup settings:", e);
      showToast("failed to save setup: " + String(e).toLowerCase(), { type: "error" });
      // Still dismiss so the user is not trapped; they can re-open settings.
      // active_preset is backend-owned, so the last known value carries over.
      settingsRef.current = { ...next, active_preset: current.active_preset };
    } finally {
      setupInProgressRef.current = false;
      setShowSetupIntro(false);
      setShowSetupWizard(false);
      setSetupFinishing(false);
      // Start the guide AFTER the wizard unmounts so the coach targets are visible.
      if (startTutorial) {
        tutorial.startGuide();
      }
    }
  }, [setupFinishing, showToast, setTutorialState, tutorial]);

  const nodesRef = useRef(nodes);
  const edgesRef = useRef(edges);

  useEffect(() => {
    nodesRef.current = nodes;
  }, [nodes]);

  useEffect(() => {
    edgesRef.current = edges;
  }, [edges]);

  const graphSig = useMemo(() => graphSignature(nodes, edges), [nodes, edges]);

  useEffect(() => {
    if (!engineRunning) return;
    const handle = window.setTimeout(() => {
      void invoke("set_graph", { graphJson: serializeGraph(nodesRef.current, edgesRef.current) })
        .then(() => {
          nodesRef.current.forEach((node) => {
            if (node.data.type === "plugin" && !node.data.params) {
              invoke("get_plugin_params", { nodeId: node.id }).catch(() => {});
            }
          });
        })
        .catch(() => {});
    }, 700);
    return () => { window.clearTimeout(handle); };
  }, [graphSig, engineRunning]);

  const contextMenuItems = useMemo<ContextMenuItem[]>(() => {
    if (!contextMenu) return [];

    switch (contextMenu.type) {
      case "edge": {
        return [
          { label: "connections / routing", isHeader: true },
          {
            label: "disconnect",
            shortcut: "del",
            onClick: () => {
              setEdges((eds) => eds.filter((e) => e.id !== contextMenu.targetId));
            },
          },
        ];
      }

      case "plugin-node": {
        const node = nodes.find((n) => n.id === contextMenu.targetId);
        if (!node) return [];
        return [
          { label: `${node.data.label.toLowerCase()}`, isHeader: true },
          {
            label: node.data.editorOpen ? "close editor" : "open editor",
            onClick: () => {
              if (node.data.editorOpen) {
                closeEditor(node.id);
              } else {
                openEditor(node.id, node.data.label);
              }
            },
          },
          {
            label: node.data.configureMode ? "exit param config" : "configure params",
            onClick: () => {
              toggleConfigure(node.id);
            },
          },
          {
            label: node.data.bypassed ? "enable plugin" : "bypass plugin",
            onClick: () => {
              toggleBypass(node.id);
            },
          },
          { isDivider: true },
          {
            label: "delete node",
            shortcut: "del",
            danger: true,
            onClick: () => {
              deletePlugin(node.id);
            },
          },
        ];
      }

      case "io-node": {
        const node = nodes.find((n) => n.id === contextMenu.targetId);
        if (!node) return [];
        return [
          { label: `${node.data.label.toLowerCase()}`, isHeader: true },
          {
            label: "configure channels",
            dataTour: "configure-channels",
            onClick: () => {
              setPortConfigNodeId(node.id);
            },
          },
          {
            label: "open settings (asio)",
            onClick: () => {
              setSettingsOpen(true);
              setActiveTab("audio");
            },
          },
        ];
      }

      case "pane": {
        return [
          { label: "canvas controls", isHeader: true },
          {
            label: "add plugin",
            disabled: filteredPlugins.length === 0,
            submenu: filteredPlugins.length > 0 ? filteredPlugins.map((plugin) => ({
              label: `${plugin.name.toLowerCase()} (${plugin.developer.toLowerCase()})`,
              onClick: () => {
                addPluginByPath(plugin.name, plugin.path, {
                  x: contextMenu.flowPosition.x - 104,
                  y: contextMenu.flowPosition.y - 68,
                });
              },
            })) : [{ label: "no plugins available", disabled: true }],
          },
          { isDivider: true },
          {
            label: "fit view",
            onClick: () => {
              userMovedCamera.current = true;
              void reactFlowInstance?.fitView({ duration: 200 });
            },
          },
          {
            label: "reset zoom",
            onClick: () => {
              userMovedCamera.current = true;
              void reactFlowInstance?.zoomTo(1);
            },
          },
          {
            label: showMiniMap ? "hide minimap" : "show minimap",
            onClick: () => { setShowMiniMap((val) => !val); },
          },
          { isDivider: true },
          {
            label: "clear routing graph",
            danger: true,
            onClick: async () => {
              const ok = await showDialogConfirm({
                title: "system // warning",
                message: "are you sure you want to clear the routing graph? this will delete all plugin instances and connections.",
                confirmLabel: "clear graph",
                cancelLabel: "cancel",
                danger: true
              });
              if (ok) {
                clearCanvasToBlank();
              }
            },
          },
        ];
      }

      case "sidebar-plugin": {
        const { plugin } = contextMenu;
        return [
          { label: `${plugin.name.toLowerCase()}`, isHeader: true },
          {
            label: "add instance to graph",
            onClick: () => {
              let centerPos: FlowPosition | undefined;
              const container = document.querySelector(".react-flow");
              if (container && reactFlowInstance) {
                const rect = container.getBoundingClientRect();
                const screenCenter = {
                  x: rect.left + rect.width / 2,
                  y: rect.top + rect.height / 2,
                };
                const flowPos = reactFlowInstance.screenToFlowPosition(screenCenter);
                centerPos = { x: flowPos.x - 104, y: flowPos.y - 68 };
              }
              addPluginByPath(plugin.name, plugin.path, centerPos);
            },
          },
          {
            label: "blacklist plugin",
            onClick: () => {
              handleTogglePluginDisabled(plugin.path);
            },
          },
          {
            label: "reveal path in explorer",
            disabled: true,
          },
        ];
      }

      default:
        return [];
    }
  }, [
    contextMenu,
    nodes,
    filteredPlugins,
    showMiniMap,
    reactFlowInstance,
    closeEditor,
    openEditor,
    toggleConfigure,
    toggleBypass,
    deletePlugin,
    addPluginByPath,
    showDialogConfirm,
    handleTogglePluginDisabled,
    setEdges,
    setNodes,
    clearCanvasToBlank,
    confirm,
  ]);

  const statusRunning = deviceState.status === "Running";
  const sampleRate = deviceState.sample_rate || 48000;
  const pluginLatencySamples = latencySamples;
  const pluginLatencyMs = sampleRate > 0 ? (pluginLatencySamples / sampleRate) * 1000 : 0;

  const hardwareLatencySamples = (deviceState.input_latency ?? 0) + (deviceState.output_latency ?? 0);
  const hardwareLatencyMs = sampleRate > 0 ? (hardwareLatencySamples / sampleRate) * 1000 : 0;

  const totalLatencyMs = pluginLatencyMs + hardwareLatencyMs;
  const totalLatencySamples = pluginLatencySamples + hardwareLatencySamples;

  // Tutorial status-bar segment mode.
  const tutorialMode: TutorialMode =
    tutorial.state.status === "active" ? "active"
    : tutorial.state.status === "offering" ? "offer"
    : "hidden";

  return (
    <main className="flex h-full w-full flex-col overflow-hidden bg-background text-foreground font-sans">
      <Header
        theme={theme}
        isProActive={isProActive}
        presets={presets}
        selectedPreset={selectedPreset}
        onPresetChange={handlePresetChange}
        onLoadPreset={loadPreset}
        onSavePreset={savePreset}
        onRenamePreset={renamePreset}
        onDeletePreset={deletePreset}
        onToggleTheme={() => { setTheme(theme === "dark" ? "light" : "dark"); }}
        onOpenSettings={() => { setSettingsOpen(true); }}
        onMinimizeToTray={() => appWindow.hide()}
        onMinimize={() => appWindow.minimize()}
        onToggleMaximize={() => appWindow.toggleMaximize()}
        onClose={() => appWindow.close()}
      />
      <div className="flex min-h-0 flex-1">
        <Sidebar
          statusRunning={statusRunning}
          telemetry={telemetry}
          pluginLatencyMs={pluginLatencyMs}
          hardwareLatencyMs={hardwareLatencyMs}
          totalLatencyMs={totalLatencyMs}
          searchQuery={searchQuery}
          onSearchQueryChange={setSearchQuery}
          filteredPlugins={filteredPlugins}
          onAddPluginByPath={addPluginByPath}
          onToggleEngine={handleToggleEngine}
          isScanning={isScanning}
          onRefreshPlugins={scanPlugins}
          inputGain={inputGain}
          outputGain={outputGain}
          onGainChange={handleGainChange}
          onPluginContextMenu={handleSidebarPluginContextMenu}
        />

        <section
          ref={flowContainerRef}
          data-tour="canvas-drop"
          className="min-w-0 flex-1 speaker-grill relative"
          onDragOver={onDragOver}
          onDrop={onDrop}
        >
          <ReactFlow
            nodes={nodes}
            edges={edges}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            onReconnect={onReconnect}
            onReconnectStart={onReconnectStart}
            onReconnectEnd={onReconnectEnd}
            onEdgeContextMenu={onEdgeContextMenu}
            onNodeContextMenu={handleNodeContextMenu}
            onPaneContextMenu={handlePaneContextMenu}
            edgesReconnectable={true}
            reconnectRadius={8}
            nodeTypes={nodeTypes}
            onInit={setReactFlowInstance}
            // `event` is null for programmatic viewport changes (our own fits),
            // so only a real gesture stands the auto-fit down.
            onMoveStart={(event) => {
              if (event) userMovedCamera.current = true;
            }}
            onNodeDragStart={() => {
              userMovedCamera.current = true;
            }}
            // At/below 60% zoom a 1px border lands on a fractional device pixel
            // and blends with the card (the orange turns muddy). Flag the container
            // so CSS can double the border width back onto whole pixels. Plain DOM
            // toggle, no re-render; idempotent across gestures and programmatic fits.
            onMove={(_, viewport) => {
              flowContainerRef.current?.classList.toggle('rf-zoomed-out', viewport.zoom <= 0.6);
            }}
            // Left-drag on empty pane owns the marquee; pan lives on the right
            // mouse button (see DEFAULT_FLOW_INTERACTION). Right-click without
            // dragging still opens the pane/node context menus, and dragging a
            // selected node moves the whole selection (React Flow built-in).
            panOnDrag={tutorial.flowInteraction.panOnDrag}
            selectionOnDrag={tutorial.flowInteraction.selectionOnDrag}
            selectionMode={SelectionMode.Partial}
            multiSelectionKeyCode={["Shift", "Meta", "Control"]}
            // Backspace would remove selected nodes through onNodesChange and
            // bypass our delete cleanup — deletion stays on the context menu.
            deleteKeyCode={null}
            zoomOnScroll={tutorial.flowInteraction.zoomOnScroll}
            zoomOnPinch={tutorial.flowInteraction.zoomOnPinch}
            zoomOnDoubleClick={tutorial.flowInteraction.zoomOnDoubleClick}
            className="bg-transparent"
          >
            <FloatingToolbar
              showMiniMap={showMiniMap}
              onToggleMiniMap={() => { setShowMiniMap((value) => !value); }}
              onUserCameraChange={() => { userMovedCamera.current = true; }}
            />
            {showMiniMap && (
              <div className="absolute bottom-4 right-4 z-50 flex w-[180px] select-none flex-col border border-[#e5e5e5]/15 bg-[#0a090d] font-mono text-[9px] lowercase tracking-[0.08em] text-[#b2b2b2]">
                <div className="flex h-6 items-center justify-between border-b border-[#e5e5e5]/10 bg-[#0f0e12] px-2.5">
                  <span>viewport scope</span>
                  <span className="flex items-center gap-1.5 text-[#666666]">
                    <span className="h-1 w-1 bg-[#ff6600]" />
                    active
                  </span>
                </div>
                <div className="relative h-[92px] bg-black">
                  <MiniMap
                    pannable
                    zoomable
                    position="bottom-right"
                    style={{
                      background: "#000000",
                      border: "none",
                      width: 180,
                      height: 92,
                      margin: 0,
                      borderRadius: 0,
                    }}
                    maskColor="rgba(15, 14, 18, 0.72)"
                    maskStrokeColor="#ff6600"
                    maskStrokeWidth={1}
                    nodeColor="rgba(229, 229, 229, 0.025)"
                    nodeStrokeColor={(node) => {
                      const nodeKind = (node.data as PatchNodeData | undefined)?.type;
                      return nodeKind === "input" || nodeKind === "output"
                        ? "rgba(229, 229, 229, 0.45)"
                        : "rgba(255, 102, 0, 0.75)";
                    }}
                    nodeStrokeWidth={1.5}
                  />
                </div>
              </div>
            )}
          </ReactFlow>
        </section>
      </div>

      <StatusBar
        deviceState={deviceState}
        statusRunning={statusRunning}
        totalLatencyMs={totalLatencyMs}
        totalLatencySamples={totalLatencySamples}
        pluginLatencyMs={pluginLatencyMs}
        hardwareLatencyMs={hardwareLatencyMs}
        onOpenSettings={() => { setSettingsOpen(true); }}
        updateVersion={updateUi.phase === "available" ? updateUi.version : undefined}
        onOpenUpdates={() => {
          setActiveTab("about");
          setSettingsOpen(true);
        }}
        tutorialMode={tutorialMode}
        tutorialStep={tutorial.state.step}
        onRunGuide={tutorial.startGuide}
        onExitGuide={tutorial.exitGuide}
      />

      {/* Carbon boot shield: hide the live canvas from first paint until first-run is
          decided and (if needed) SetupIntro has taken over. Without this, settings IPC
          + windowRevealed lag leaves a few frames of the regular app before the intro. */}
      {(startupStatus === null || showSetupWizard === null ||
        (showSetupWizard === true && showSetupIntro)) && (
        <div
          className="fixed inset-0 z-[190] bg-[#0f0e12]"
          aria-hidden="true"
        />
      )}

      {/* Full-page boot intro — mount ONLY after window is shown so CSS starts on a
          visible surface (never while visible:false). SetupIntro arms on its own mount. */}
      {showSetupWizard === true && showSetupIntro && windowRevealed && (
        <SetupIntro key="setup-intro-boot" onComplete={handleSetupIntroComplete} />
      )}

      {/* Wizard over dimmed live canvas (initial app state) after intro dismiss. */}
      {showSetupWizard === true && !showSetupIntro && (
        <SetupWizard
          devices={devices}
          initialDevice={selectedDevice}
          initialUiScale={uiScale}
          initialStartWithWindows={startWithWindows}
          initialMinimizeToTray={minimizeToTray}
          initialHardwareAcceleration={hardwareAcceleration}
          licenseInfo={licenseInfo}
          onSoftToast={(message) => {
            showToast(message, { type: "warning" });
          }}
          onUiScalePreview={(scale) => {
            setUiScale(scale);
          }}
          onActivateLicense={activateLicenseFromWizard}
          onComplete={(draft, options) => {
            void handleSetupWizardComplete(draft, options);
          }}
        />
      )}

      {settingsOpen && showSetupWizard !== true && (
        <SettingsDialog
          activeTab={activeTab}
          onActiveTabChange={setActiveTab}
          isProActive={isProActive}
          devices={devices}
          selectedDevice={selectedDevice}
          onSelectedDeviceChange={handleSelectedDeviceChange}
          deviceState={deviceState}
          startWithWindows={startWithWindows}
          onStartWithWindowsChange={handleStartWithWindowsChange}
          minimizeToTray={minimizeToTray}
          onMinimizeToTrayChange={handleMinimizeToTrayChange}
          hardwareAcceleration={hardwareAcceleration}
          onHardwareAccelerationChange={handleHardwareAccelerationChange}
          uiScale={uiScale}
          onUiScaleChange={handleUiScaleChange}
          licenseInfo={licenseInfo}
          licenseKey={licenseKey}
          onLicenseKeyChange={setLicenseKey}
          onActivateLicense={activateLicense}
          onDeactivateLicense={deactivateLicense}
          onRequestLicenseRecovery={requestLicenseRecovery}
          onConfirmLicenseRecovery={confirmLicenseRecovery}
          onClose={() => { setSettingsOpen(false); }}
          libraryPlugins={libraryPlugins}
          pluginDirs={pluginDirs}
          onAddPluginDir={handleAddPluginDir}
          onRemovePluginDir={handleRemovePluginDir}
          disabledPlugins={disabledPlugins}
          onTogglePluginDisabled={handleTogglePluginDisabled}
          currentVersion={updateUi.currentVersion ?? startupStatus?.running_version ?? ""}
          updateState={updateUi}
          onCheckForUpdates={() => {
            void checkForUpdate({ userInitiated: true });
          }}
          onInstallUpdate={() => {
            setSettingsOpen(false);
            installUpdate();
          }}
          onReplayGuide={() => { setSettingsOpen(false); tutorial.replayGuide(); }}
        />
      )}

      {configNode && (
        <PortConfigDialog
          node={configNode}
          onClose={() => { setPortConfigNodeId(null); }}
          onSave={(portType, selectedChannels) => handleSavePortConfig(configNode.id, portType, selectedChannels)}
        />
      )}

      {contextMenu && (
        <ContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          items={contextMenuItems}
          onClose={() => { setContextMenu(null); }}
        />
      )}

      <UpdateNotice
        state={updateUi}
        interruptedMessage={
          !interruptedDismissed &&
          startupStatus &&
          !startupStatus.recovery_mode &&
          (startupStatus.phase === "interrupted" ||
            // Source-binary interruption: message present, still on prior build.
            (Boolean(startupStatus.message) &&
              Boolean(startupStatus.source_version || startupStatus.target_version)))
            ? (startupStatus.message ?? "the previous update did not finish.")
            : null
        }
        onRetryCheck={() => {
          void checkForUpdate({ userInitiated: true });
        }}
        onInstallUpdate={installUpdate}
        onDismiss={() => {
          setUpdateUi((current) => ({ ...current, dismissed: true }));
        }}
        onDismissInterrupted={() => {
          setInterruptedDismissed(true);
        }}
      />
      {startupStatus?.recovery_mode && (
        <UpdateRecoveryScreen
          status={startupStatus}
          retrying={recoveryRetrying}
          onRetry={() => {
            void retryRecovery();
          }}
        />
      )}

      <TutorialChrome isPro={isProActive} />
    </main>
  );
}

function PortConfigDialog({
  node,
  onClose,
  onSave,
}: {
  node: Node<PatchNodeData>;
  onClose: () => void;
  onSave: (portType: "mono" | "stereo", selectedChannels: number[]) => void;
}) {
  const [portType, setPortType] = useState<"mono" | "stereo">(
    node.data.portType ?? "stereo"
  );
  const [selectedChannels, setSelectedChannels] = useState<number[]>(
    node.data.selectedChannels ?? [0, 1]
  );

  const handlePortTypeChange = (type: "mono" | "stereo") => {
    setPortType(type);
    if (type === "mono") {
      setSelectedChannels([selectedChannels[0] ?? 0]);
    } else {
      const first = selectedChannels[0] ?? 0;
      const second = first === 7 ? 6 : first + 1;
      setSelectedChannels([first, second]);
    }
  };

  const handleToggleChannel = (ch: number) => {
    if (portType === "mono") {
      if (selectedChannels.includes(ch)) {
        setSelectedChannels([]);
      } else {
        setSelectedChannels([ch]);
      }
    } else {
      const isL = ch % 2 === 0;
      if (selectedChannels.includes(ch)) {
        setSelectedChannels(selectedChannels.filter((c) => c !== ch));
      } else {
        const otherChannels = selectedChannels.filter((c) => (c % 2 === 0) !== isL);
        const newSelection = [...otherChannels, ch].sort((a, b) => a - b);
        setSelectedChannels(newSelection);
      }
    }
  };

  const handleSave = () => {
    onSave(portType, selectedChannels);
  };

  const selectedLCh = selectedChannels.find((c) => c % 2 === 0);
  const selectedRCh = selectedChannels.find((c) => c % 2 !== 0);
  const activeCh = selectedChannels[0];

  // z-[130]: above tutorial viewfinder/coach (z-120/121) so the dialog is not covered by the hint frame
  return (
    <div className="fixed inset-0 z-[130] flex items-center justify-center bg-black/75 p-6">
      <div data-tour="port-config-dialog" className="w-full max-w-md max-h-[calc(100%-4rem)] overflow-hidden flex flex-col border border-[#e5e5e5]/20 bg-[#0f0e12] select-none font-mono text-[11px] tracking-[0.08em] font-light lowercase text-[#b2b2b2] motion-safe:animate-in motion-safe:fade-in motion-safe:zoom-in-95 motion-safe:duration-150">
        {/* Header */}
        <div className="h-10 shrink-0 border-b border-[#e5e5e5]/20 flex items-center justify-between px-5">
          <span className="text-[11px] text-white">
            configure {node.data.label.toLowerCase()} ports
          </span>
          <button
            onClick={onClose}
            className="text-[#b2b2b2] hover:text-white transition-colors cursor-pointer text-[12px] p-1 font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [×]
          </button>
        </div>

        {/* Content Body */}
        <div className="p-6 flex flex-col gap-6 bg-[#0f0e12] overflow-y-auto min-h-0">
          
          {/* Mode Selection */}
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2 select-none">
              <span className="text-[10px] text-[#b2b2b2]">mode</span>
              <div className="flex-1 h-[1px] bg-[#e5e5e5]/10" />
            </div>
            <div className="flex gap-6">
              <button
                type="button"
                onClick={() => { handlePortTypeChange("mono"); }}
                className={`relative pb-1.5 text-[11px] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                  portType === "mono" ? "text-[#ff6600] font-normal" : "text-[#b2b2b2] hover:text-white"
                }`}
              >
                mono
                {portType === "mono" && (
                  <span className="absolute bottom-0 left-0 right-0 h-[2px] bg-[#ff6600]" />
                )}
              </button>
              <button
                type="button"
                onClick={() => { handlePortTypeChange("stereo"); }}
                className={`relative pb-1.5 text-[11px] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
                  portType === "stereo" ? "text-[#ff6600] font-normal" : "text-[#b2b2b2] hover:text-white"
                }`}
              >
                stereo
                {portType === "stereo" && (
                  <span className="absolute bottom-0 left-0 right-0 h-[2px] bg-[#ff6600]" />
                )}
              </button>
            </div>
          </div>

          {/* Channels Grid */}
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2 select-none">
              <span className="text-[10px] text-[#b2b2b2]">channels</span>
              <div className="flex-1 h-[1px] bg-[#e5e5e5]/10" />
            </div>

            <div className="border border-[#e5e5e5]/20 bg-[#070709] w-full">
              {/* L Row */}
              <div className="grid grid-cols-4 border-b border-[#e5e5e5]/20">
                {[0, 1, 2, 3].map((insertIndex) => {
                  const chL = insertIndex * 2;
                  const nameL = channelNames[chL] || `ch ${chL + 1}`;
                  const isSelected = selectedChannels.includes(chL);
                  return (
                    <div
                      key={`L-${insertIndex}`}
                      className="flex flex-col items-center justify-center py-4 border-r border-[#e5e5e5]/20 last:border-r-0"
                    >
                      <button
                        type="button"
                        onClick={() => { handleToggleChannel(chL); }}
                        title={nameL}
                        className="w-10 h-10 rounded-none border border-neutral-700 hover:border-neutral-200 flex items-center justify-center transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer focus:outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                        style={{
                          backgroundColor: "transparent",
                          borderColor: isSelected ? "#ffffff" : undefined,
                        }}
                      >
                        {isSelected && (
                          <div className="w-2.5 h-2.5 rounded-none bg-white" />
                        )}
                      </button>
                      <span className="text-[9px] mt-1.5 text-[#b2b2b2] select-none">l</span>
                    </div>
                  );
                })}
              </div>

              {/* R Row */}
              <div className="grid grid-cols-4 border-b border-[#e5e5e5]/20">
                {[0, 1, 2, 3].map((insertIndex) => {
                  const chR = insertIndex * 2 + 1;
                  const nameR = channelNames[chR] || `ch ${chR + 1}`;
                  const isSelected = selectedChannels.includes(chR);
                  return (
                    <div
                      key={`R-${insertIndex}`}
                      className="flex flex-col items-center justify-center py-4 border-r border-[#e5e5e5]/20 last:border-r-0"
                    >
                      <button
                        type="button"
                        onClick={() => { handleToggleChannel(chR); }}
                        title={nameR}
                        className="w-10 h-10 rounded-none border border-neutral-700 hover:border-neutral-200 flex items-center justify-center transition-colors duration-150 ease-[cubic-bezier(0.16,1,0.3,1)] cursor-pointer focus:outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                        style={{
                          backgroundColor: "transparent",
                          borderColor: isSelected ? "#ff6600" : undefined,
                        }}
                      >
                        {isSelected && (
                          <div className="w-2.5 h-2.5 rounded-none bg-[#ff6600]" />
                        )}
                      </button>
                      <span className="text-[9px] mt-1.5 text-[#b2b2b2] select-none">r</span>
                    </div>
                  );
                })}
              </div>

              {/* Pair Numbers Row */}
              <div className="grid grid-cols-4 bg-[#0a0a0c]">
                {[1, 2, 3, 4].map((num) => (
                  <div
                    key={`num-${num}`}
                    className="flex items-center justify-center py-2 text-[10px] text-[#b2b2b2] border-r border-[#e5e5e5]/20 last:border-r-0 font-normal select-none"
                  >
                    {num}
                  </div>
                ))}
              </div>
            </div>
          </div>

          {/* OLED Readout */}
          <div className="flex flex-col gap-3">
            <div className="flex items-center gap-2 select-none">
              <span className="text-[10px] text-[#b2b2b2]">readout</span>
              <div className="flex-1 h-[1px] bg-[#e5e5e5]/10" />
            </div>

            <div className="w-full bg-[#000000] border border-[#e5e5e5]/15 p-3 select-none flex flex-col gap-1 text-[11px] text-[#00ff66] font-mono lowercase">
              {portType === "stereo" ? (
                <>
                  <div className="flex items-center gap-2">
                    <span className="opacity-50">ch l:</span>
                    <span>
                      {selectedLCh !== undefined ? (channelNames[selectedLCh] || `ch ${selectedLCh + 1}`).toLowerCase() : "--- unassigned ---"}
                    </span>
                  </div>
                  <div className="flex items-center gap-2">
                    <span className="opacity-50">ch r:</span>
                    <span>
                      {selectedRCh !== undefined ? (channelNames[selectedRCh] || `ch ${selectedRCh + 1}`).toLowerCase() : "--- unassigned ---"}
                    </span>
                  </div>
                </>
              ) : (
                <>
                  <div className="flex items-center gap-2">
                    <span className="opacity-50">mono:</span>
                    <span>
                      {activeCh !== undefined ? (channelNames[activeCh] || `ch ${activeCh + 1}`).toLowerCase() : "--- unassigned ---"}
                    </span>
                  </div>
                  <div className="flex items-center gap-2 opacity-35">
                    <span className="opacity-50">aux:</span>
                    <span>floating</span>
                  </div>
                </>
              )}
            </div>
          </div>

        </div>

        {/* Footer */}
        <div className="h-14 border-t border-[#e5e5e5]/20 flex items-center justify-end px-5 gap-5 bg-[#0f0e12]">
          <button
            onClick={onClose}
            className="text-[#b2b2b2] hover:text-white transition-colors cursor-pointer text-[11px] font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [ cancel ]
          </button>
          <button
            onClick={handleSave}
            className="text-[#ff6600] hover:text-white transition-colors cursor-pointer text-[11px] font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          >
            [ save ]
          </button>
        </div>

      </div>
    </div>
  );
}

export default App;
