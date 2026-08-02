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
import { PortConfigDialog } from "./components/PortConfigDialog";
import { useAppDialog } from "./components/AppDialog";
import { useAppToast } from "./components/AppToast";
import {
  eventLabels,
  FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION,
  FREE_TIER_IO_UPSELL_MESSAGE,
  FREE_TIER_PRESET_UPSELL_MESSAGE,
  FREE_TIER_VST3_NODE_LIMIT,
} from "./constants";
import type { AppPreferences, AppSettings, AudioDeviceConfig, DeviceAffinity, DeviceBinding, DeviceCapabilities, DeviceCatalogSnapshot, DeviceDescriptor, DeviceState, EngineEvent, LicenseInfo, LicenseRecoveryRequestResult, PatchNodeData, PluginLibraryItem, SettingsUpdate, Telemetry, ParamDescriptor, TutorialState, VoiceMeeterObservation } from "./types";
import { DEFAULT_APP_SETTINGS, DEFAULT_TUTORIAL_STATE } from "./types";
import { configMatchesDescriptor, parseIpcError, resolveVoiceMeeterChannelMap } from "./audio/deviceCatalog";
import { displayedDeviceDriver, isHeldMutedSession } from "./audio/deviceSessionPresentation";
import { resolveStartupSampleRate } from "./audio/startupSampleRate";
import { TutorialChrome } from "./tutorial/TutorialChrome";
import { getStep } from "./tutorial/steps";
import { useTutorialBridge } from "./tutorial/useTutorialBridge";

type SettingsPatch = {
  preferences?: Partial<AppPreferences>;
  plugin_directories?: string[];
  setup?: AppSettings["setup"];
  tutorial?: AppSettings["tutorial"];
};
import { graphToFlow, parseJson, serializeGraph, graphSignature, presetFingerprint, normalizeParamPages, setParamPageGrid, appendEmptyParamPage, filterEligibleNodeParams, clampParamPage, resolveTotalParamPages } from "./utils/graphUtils";

import { parameterStore } from "./stores/parameterStore";
import { meterStore } from "./stores/meterStore";
import { ioMeterStore, type IoMeterFrame } from "./stores/ioMeterStore";

const initialTelemetry: Telemetry = {
  cpu_load: 0,
  headroom_us: 0,
  peak_load: 0,
  xrun_count: 0,
  dsp_xrun_count: 0,
  device_xrun_count: -1,
};
const initialDeviceState: DeviceState = {
  status: "Stopped",
  driver_name: "No audio device open",
  sample_rate: 0,
  buffer_size: 0,
  input_latency: 0,
  output_latency: 0,
};

type FlowPosition = { x: number; y: number };

type GraphContextMenuState =
  | { type: "pane"; x: number; y: number; flowPosition: FlowPosition }
  | { type: "plugin-node" | "io-node" | "edge"; x: number; y: number; targetId: string }
  | { type: "sidebar-plugin"; x: number; y: number; plugin: PluginLibraryItem }
  | { type: "preset-save"; x: number; y: number };

/**
 * Next free "<stem> <n>" for a save-as prompt: bump a trailing number when the
 * name already has one, otherwise start at 2, then skip names already taken.
 */
function suggestPresetName(base: string, existing: string[]): string {
  const trimmed = base.trim() || "Preset";
  const numbered = /^(.*?)\s*(\d+)$/.exec(trimmed);
  const stem = numbered ? numbered[1].trim() || trimmed : trimmed;
  const taken = new Set(existing.map((preset) => preset.toLowerCase()));
  let ordinal = numbered ? Number(numbered[2]) + 1 : 2;
  while (taken.has(`${stem} ${ordinal}`.toLowerCase())) ordinal += 1;
  return `${stem} ${ordinal}`;
}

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

/**
 * How far the pointer may travel between right-press and release while still
 * counting as a click rather than a pan. Windows' own drag threshold is 4px;
 * this is deliberately looser so an unsteady hand can still reach the menu.
 */
const PANE_DRAG_THRESHOLD_PX = 8;

function isEditableContextTarget(target: EventTarget | null) {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || target.closest("input, textarea, [contenteditable]") !== null;
}

function nodeBinding(node: Node<PatchNodeData>): DeviceBinding | null {
  if (node.data.type !== "input" && node.data.type !== "output") return null;
  const channels = node.data.device_binding?.channels ?? node.data.selectedChannels ?? [0, 1];
  return {
    mode: node.data.device_binding?.mode ?? node.data.portType ?? (channels.length === 1 ? "mono" : "stereo"),
    channels: [...channels],
  };
}

function validateIoBindings(
  nodes: Node<PatchNodeData>[],
  capabilities: DeviceCapabilities | null,
): Map<string, string> {
  const errors = new Map<string, string>();
  const outputOwners = new Map<number, string[]>();
  for (const node of nodes) {
    const binding = nodeBinding(node);
    if (!binding) continue;
    const { channels, mode } = binding;
    const shapeValid =
      (mode === "mono" && channels.length === 1) ||
      (mode === "stereo" && channels.length === 2 && channels[0] % 2 === 0 && channels[1] === channels[0] + 1);
    if (!shapeValid || new Set(channels).size !== channels.length || channels.some((channel) => !Number.isInteger(channel) || channel < 0)) {
      errors.set(node.id, "Choose one channel for mono or one adjacent L/R pair for stereo.");
      continue;
    }
    const available = node.data.type === "input"
      ? capabilities?.input_channel_names.length
      : capabilities?.output_channel_names.length;
    const unavailableChannel = available === undefined
      ? undefined
      : channels.find((channel) => channel >= available);
    if (available !== undefined && unavailableChannel !== undefined) {
      errors.set(
        node.id,
        `“${node.data.label}” references ${node.data.type} channel ${unavailableChannel + 1}, but this device exposes channels 1–${available}.`,
      );
    }
    if (node.data.type === "output") {
      for (const channel of channels) {
        const owners = outputOwners.get(channel) ?? [];
        owners.push(node.id);
        outputOwners.set(channel, owners);
      }
    }
  }
  for (const [channel, owners] of outputOwners) {
    if (owners.length < 2) continue;
    const firstOwner = nodes.find((node) => node.id === owners[0]);
    for (const owner of owners.slice(1)) {
      errors.set(
        owner,
        `Output channel ${channel + 1} is already owned by “${firstOwner?.data.label ?? owners[0]}”. Sum signals before a single output node.`,
      );
    }
  }
  return errors;
}

function genericChannelNames(count: number, direction: "input" | "output"): string[] {
  return Array.from({ length: Math.max(1, count) }, (_, index) => `${direction} ${index + 1}`);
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
  const instabilityToastStateRef = useRef({
    sampleRateHz: 0,
    bufferSizeSamples: 0,
    emitted: false,
  });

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

  // Restored from settings.json via get_settings on init (not localStorage).
  const [selectedDevice, setSelectedDevice] = useState("");
  const settingsHydrated = useRef(false);
  /** Latest settings snapshot for partial updates (avoids stale closures). */
  const settingsRef = useRef<AppSettings>(DEFAULT_APP_SETTINGS);
  const startupSampleRateMatchDoneRef = useRef(false);
  /** Session request the native engine last committed (WIN-11: set only after
   *  the result-bearing apply resolves); suppresses identical re-sends. */
  const lastAppliedSessionKeyRef = useRef<string | null>(null);
  const [startupVmObservationWaitExpired, setStartupVmObservationWaitExpired] = useState(false);
  const [deviceState, setDeviceState] = useState<DeviceState>(initialDeviceState);
  const [probedDeviceCapabilities, setDeviceCapabilities] = useState<DeviceCapabilities | null>(null);
  const [deviceCatalog, setDeviceCatalog] = useState<DeviceCatalogSnapshot | null>(null);
  const [voiceMeeterObservation, setVoiceMeeterObservation] = useState<VoiceMeeterObservation | null>(null);
  // Only these two fields affect the mapped layout. Depending on the whole
  // observation object rebuilt this memo on every Remote poll — the payload is a
  // fresh object even when nothing changed — which handed a new capabilities
  // identity to every consumer. That silently cancelled the debounced graph
  // apply (its cleanup clears the pending timeout) faster than the debounce
  // could elapse, starving it indefinitely. Keep these as primitives.
  const voiceMeeterConnected = voiceMeeterObservation?.status === "connected";
  const voiceMeeterType = voiceMeeterObservation?.voicemeeter_type ?? null;
  // Resolve the map's Remote type to a primitive before memoizing capabilities.
  // A VoiceMeeter engine stop/start flips connected → disconnected → connected,
  // but the disconnected fallback resolves to the same edition, so capabilities
  // keep a stable identity straight through the interruption rather than
  // invalidating every consumer twice per recovery.
  const voiceMeeterRemoteType = useMemo(() => {
    const profile = probedDeviceCapabilities?.vm_profile;
    if (!profile) return null;
    return voiceMeeterConnected ? voiceMeeterType : profile === "banana_insert" ? 2 : 3;
  }, [probedDeviceCapabilities?.vm_profile, voiceMeeterConnected, voiceMeeterType]);
  const deviceCapabilities = useMemo<DeviceCapabilities | null>(() => {
    const caps = probedDeviceCapabilities;
    if (!caps || !caps.vm_profile) return caps;
    const map = resolveVoiceMeeterChannelMap(
      voiceMeeterRemoteType,
      caps.input_channel_names.length,
      caps.output_channel_names.length,
    );
    return {
      ...caps,
      input_channel_names: map.inputNames,
      output_channel_names: map.outputNames,
      vm_profile: map.profile,
      vm_layout_warning: map.warning,
    };
  }, [probedDeviceCapabilities, voiceMeeterRemoteType]);
  useEffect(() => {
    if (deviceCapabilities?.vm_layout_warning) {
      showToast(deviceCapabilities.vm_layout_warning, { type: "warning", duration: 7000 });
    }
  }, [deviceCapabilities?.vm_layout_warning, showToast]);
  const capabilityProbeTargetRef = useRef<string | null>(null);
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
  const nextIoNodeId = useRef(1);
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
  /** Where the right button went down, for the pane click-vs-pan threshold. */
  const rightPressOriginRef = useRef<{ x: number; y: number } | null>(null);
  /** True while a right-drag is still inside the dead zone. */
  const panDeadZoneRef = useRef(false);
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
  const [matchDeviceSampleRateOnStartup, setMatchDeviceSampleRateOnStartup] = useState(true);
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
      id: "device-input-1",
      type: "patch",
      position: { x: 50, y: 180 },
      draggable: true,
      deletable: false,
      data: {
        label: "Device Input",
        type: "input",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        device_binding: { mode: "stereo", channels: [0, 1] },
        driverName: initialDeviceState.driver_name,
      },
    },
    {
      id: "device-output-1",
      type: "patch",
      position: { x: 820, y: 180 },
      draggable: true,
      deletable: false,
      data: {
        label: "Device Output",
        type: "output",
        channels: 2,
        portType: "stereo",
        selectedChannels: [0, 1],
        device_binding: { mode: "stereo", channels: [0, 1] },
        driverName: initialDeviceState.driver_name,
      },
    },
  ]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);
  // Synchronous mirrors used by native-event handlers. In particular, a
  // successful audio-session ACK is the first point at which restored plugin
  // IDs are guaranteed to exist in the native cache.
  const nodesRef = useRef(nodes);
  const edgesRef = useRef(edges);

  useEffect(() => {
    nodesRef.current = nodes;
  }, [nodes]);

  useEffect(() => {
    edgesRef.current = edges;
  }, [edges]);

  /**
   * Adopt bindings the device picker rebound during a switch. Called only
   * after the engine accepted them, so a rejected apply never rewrites the
   * canvas. Widths follow the binding so serializeGraph re-derives the
   * per-channel connections correctly.
   */
  const applyBindingRemap = useCallback((bindings: Record<string, DeviceBinding>) => {
    setNodes((current) => current.map((node) => {
      const binding = bindings[node.id];
      if (!binding) return node;
      return {
        ...node,
        data: {
          ...node.data,
          device_binding: { mode: binding.mode, channels: [...binding.channels] },
          selectedChannels: [...binding.channels],
          portType: binding.mode,
          channels: binding.channels.length,
        },
      };
    }));
  }, [setNodes]);

  const deleteIoNode = useCallback((id: string) => {
    const node = nodes.find((candidate) => candidate.id === id);
    if (!node || (node.data.type !== "input" && node.data.type !== "output")) return;
    const sameKindCount = nodes.filter((candidate) => candidate.data.type === node.data.type).length;
    if (sameKindCount <= 1) {
      showToast(`the graph must keep at least one ${node.data.type} node`, { type: "warning" });
      return;
    }
    setNodes((current) => current.filter((candidate) => candidate.id !== id));
    setEdges((current) => current.filter((edge) => edge.source !== id && edge.target !== id));
  }, [nodes, setEdges, setNodes, showToast]);

  const addIoNode = useCallback(async (kind: "input" | "output", position: FlowPosition) => {
    const existingCount = nodes.filter((node) => node.data.type === kind).length;
    if (!isProActive && existingCount >= FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION) {
      await showDialogAlert({
        title: "system // pro feature",
        message: FREE_TIER_IO_UPSELL_MESSAGE,
        confirmLabel: "ok",
      });
      setActiveTab("license");
      setSettingsOpen(true);
      return;
    }

    setNodes((current) => {
      const configuredNames = kind === "input"
        ? deviceCapabilities?.input_channel_names
        : deviceCapabilities?.output_channel_names;
      const boundChannels = current
        .filter((node) => node.data.type === kind)
        .flatMap((node) => nodeBinding(node)?.channels ?? []);
      const channelCount = configuredNames?.length ?? Math.max(2, ...boundChannels.map((channel) => channel + 1));
      const occupied = new Set(
        kind === "output"
          ? current.filter((node) => node.data.type === "output").flatMap((node) => nodeBinding(node)?.channels ?? [])
          : [],
      );

      let binding: DeviceBinding | null = null;
      for (let channel = 0; channel + 1 < channelCount; channel += 2) {
        if (kind === "input" || (!occupied.has(channel) && !occupied.has(channel + 1))) {
          binding = { mode: "stereo", channels: [channel, channel + 1] };
          break;
        }
      }
      if (!binding) {
        const mono = Array.from({ length: channelCount }, (_, channel) => channel)
          .find((channel) => kind === "input" || !occupied.has(channel));
        if (mono !== undefined) binding = { mode: "mono", channels: [mono] };
      }
      if (!binding) {
        showToast("all available output channels are already owned", { type: "warning" });
        return current;
      }

      const ordinal = current.filter((node) => node.data.type === kind).length + 1;
      const id = `device-${kind}-${Date.now()}-${nextIoNodeId.current++}`;
      return [...current, {
        id,
        type: "patch",
        position,
        draggable: true,
        deletable: true,
        data: {
          label: `Device ${kind === "input" ? "Input" : "Output"} ${ordinal}`,
          type: kind,
          channels: binding.channels.length,
          portType: binding.mode,
          selectedChannels: [...binding.channels],
          device_binding: binding,
          driverName: deviceState.driver_name,
        },
      }];
    });
  }, [deviceCapabilities, deviceState.driver_name, isProActive, nodes, setNodes, showDialogAlert, showToast]);
  const bindingErrors = useMemo(
    () => validateIoBindings(nodes, deviceCapabilities),
    [nodes, deviceCapabilities],
  );
  const hasInvalidBindings = bindingErrors.size > 0;
  const currentDeviceAffinity = useMemo<DeviceAffinity | undefined>(() => {
    const config = settingsRef.current.audio_device;
    const layoutFingerprint = deviceCapabilities?.layout_fingerprint ?? config?.last_layout_fingerprint;
    if (!config || !layoutFingerprint) return undefined;
    return {
      backend: config.backend,
      juce_type_name: config.juce_type_name,
      input_endpoint_id: config.input_endpoint_id,
      output_endpoint_id: config.output_endpoint_id,
      container_id: config.container_id,
      input_endpoint_name: config.input_endpoint_name,
      output_endpoint_name: config.output_endpoint_name,
      layout_fingerprint: layoutFingerprint,
    };
  }, [deviceCapabilities?.layout_fingerprint, selectedDevice]);
  const currentDeviceAffinityRef = useRef(currentDeviceAffinity);

  useEffect(() => {
    currentDeviceAffinityRef.current = currentDeviceAffinity;
  }, [currentDeviceAffinity]);

  useEffect(() => {
    setNodes((current) => {
      let changed = false;
      const next = current.map((node) => {
        if (node.data.type !== "input" && node.data.type !== "output") return node;
        const bindingError = bindingErrors.get(node.id);
        if (node.data.bindingError === bindingError) return node;
        changed = true;
        return { ...node, data: { ...node.data, bindingError } };
      });
      return changed ? next : current;
    });
  }, [bindingErrors, setNodes]);

  // Dirty-tracking baseline: fingerprint the initial canvas once. Null-guarded so
  // the empty dep array stays a one-shot even under StrictMode double-invoke.
  useEffect(() => {
    baselineFingerprintRef.current ??= presetFingerprint(nodes, edges, currentDeviceAffinity);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /**
   * Dirty when any param was tweaked since the baseline, or the persisted graph
   * shape (nodes/edges/positions/config) differs from the last load/save.
   */
  const isPresetDirty = useCallback(() =>
    paramsDirtyRef.current ||
    (baselineFingerprintRef.current !== null && presetFingerprint(nodes, edges, currentDeviceAffinity) !== baselineFingerprintRef.current),
  [nodes, edges, currentDeviceAffinity]);

  /**
   * Reset the canvas to the blank slate: drop all plugin nodes (with the same
   * parameterStore/meterStore cleanup as deletePlugin) and every edge, and
   * collapse multi-I/O back to a single input and output at their default
   * positions. The survivor keeps its identity and channel binding — a binding
   * is device configuration, not routing — but reverts to the canonical
   * un-numbered label and the undeletable last-node status the boot graph uses.
   * The debounced session-apply effect tears down engine-side plugins on its own.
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
    // The first node of each kind survives. Restored presets mark every I/O
    // node `deletable: false` (graphUtils), so array order — the same order
    // that drives the ordinal labels — is the only stable way to pick one.
    const keepFirst = (kind: "input" | "output", position: FlowPosition) => {
      const node = nodes.find((candidate) => candidate.data.type === kind);
      if (!node) return [];
      return [{
        ...node,
        position,
        deletable: false,
        data: {
          ...node.data,
          label: kind === "input" ? "Device Input" : "Device Output",
        },
      }];
    };
    const blankNodes = [
      ...keepFirst("input", { x: 50, y: 180 }),
      ...keepFirst("output", { x: 820, y: 180 }),
    ];
    setNodes(blankNodes);
    setEdges([]);
    baselineFingerprintRef.current = presetFingerprint(blankNodes, [], currentDeviceAffinity);
    paramsDirtyRef.current = false;
    setPresetLoadedEpoch((epoch) => epoch + 1); // re-fit view on the blank canvas
  }, [nodes, setNodes, setEdges, currentDeviceAffinity]);

  useEffect(() => {
    let edgesChanged = false;
    let nodesChanged = false;

    // 1. Compute reachable from Input
    const reachableFromInput = new Set<string>();
    const inputNodes = nodes.filter((n) => n.data.type === "input");
    if (inputNodes.length > 0) {
      inputNodes.forEach((node) => reachableFromInput.add(node.id));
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
    const outputNodes = nodes.filter((n) => n.data.type === "output");
    if (outputNodes.length > 0) {
      outputNodes.forEach((node) => canReachOutput.add(node.id));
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
      const routed = reachableFromInput.has(node.id) && canReachOutput.has(node.id);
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

  /**
   * Pane context menu, owned here rather than via React Flow's
   * `onPaneContextMenu`.
   *
   * Right-drag pans (panOnDrag: [2]), and React Flow only emits the pane
   * context menu when the viewport transform never changed during the gesture
   * — a single pixel of movement counts as a pan and swallows the menu. That
   * is unusable with an unsteady hand, so we read the raw `contextmenu` event
   * (which the browser always fires) and apply a real distance threshold.
   *
   * Only the pane background is handled: nodes and edges keep their own
   * handlers, and overlay controls keep the browser default.
   */
  const handlePaneContextMenu = useCallback((event: ReactMouseEvent) => {
    const pane = flowContainerRef.current?.querySelector(".react-flow__pane");
    if (!pane || event.target !== pane) return;
    if (isEditableContextTarget(event.target)) return;

    const press = rightPressOriginRef.current;
    rightPressOriginRef.current = null;
    if (press && Math.hypot(event.clientX - press.x, event.clientY - press.y) > PANE_DRAG_THRESHOLD_PX) {
      return; // a deliberate pan, not a click
    }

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

  /**
   * Pan dead zone.
   *
   * d3-zoom (via React Flow) translates the viewport on every pixel of a
   * right-drag, so hand tremor visibly drifts the canvas even when the gesture
   * is meant as a click. d3-zoom binds `mousemove.zoom` on the window with
   * capture: true (d3-zoom/src/zoom.js), so this listener must also be on the
   * window in the capture phase, and must stop *immediate* propagation —
   * plain stopPropagation does not reach listeners on the same node. Being
   * registered at mount puts this ahead of d3's, which binds per gesture.
   *
   * Past the threshold the event is released untouched and d3-zoom resumes
   * ownership of the gesture, applying the full delta from the press point.
   */
  useEffect(() => {
    const onMouseMove = (event: MouseEvent) => {
      if (!panDeadZoneRef.current) return;
      const origin = rightPressOriginRef.current;
      if (!origin) return;
      if (Math.hypot(event.clientX - origin.x, event.clientY - origin.y) <= PANE_DRAG_THRESHOLD_PX) {
        event.stopImmediatePropagation();
        return;
      }
      panDeadZoneRef.current = false;
    };
    const leaveDeadZone = () => {
      panDeadZoneRef.current = false;
    };
    window.addEventListener("mousemove", onMouseMove, true);
    window.addEventListener("mouseup", leaveDeadZone, true);
    window.addEventListener("blur", leaveDeadZone);
    return () => {
      window.removeEventListener("mousemove", onMouseMove, true);
      window.removeEventListener("mouseup", leaveDeadZone, true);
      window.removeEventListener("blur", leaveDeadZone);
    };
  }, []);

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
      $schema: prev.$schema,
      schema_version: 2,
      audio_device: prev.audio_device ?? null,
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
      if (saved.audio_device?.display_name) setSelectedDevice(saved.audio_device.display_name);
      setUiScale(saved.preferences.ui_scale);
      setStartWithWindows(saved.preferences.start_with_windows);
      setMinimizeToTray(saved.preferences.minimize_to_system_tray);
      setHardwareAcceleration(saved.preferences.hardware_acceleration);
      setMatchDeviceSampleRateOnStartup(saved.preferences.match_device_sample_rate_on_startup !== false);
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

  const handleSavePortConfig = useCallback((nodeId: string, binding: DeviceBinding) => {
    // Single stereo/mono port per side — the handle id is always "out-stereo" (input node) or "in-stereo" (output node).
    const configuredNode = nodes.find((node) => node.id === nodeId);
    if (!configuredNode) return;
    const activeHandle = configuredNode.data.type === "input" ? "out-stereo" : "in-stereo";
    const activeHandles = new Set<string>([activeHandle]);

    setNodes((nds) =>
      nds.map((node) => {
        if (node.id === nodeId) {
          return {
            ...node,
            data: {
              ...node.data,
              portType: binding.mode,
              selectedChannels: [...binding.channels],
              device_binding: { mode: binding.mode, channels: [...binding.channels] },
              channels: binding.channels.length,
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
    if (configuredNode.data.type === "input" || configuredNode.data.type === "output") {
      tutorial.notifyPortSaved(configuredNode.data.type, binding.channels.length);
    }
  }, [nodes, setNodes, setEdges, tutorial]);

  const configNode = useMemo(() => {
    return nodes.find((n) => n.id === portConfigNodeId);
  }, [nodes, portConfigNodeId]);

  const configChannelNames = useMemo(() => {
    if (!configNode) return [];
    const names = configNode.data.type === "input"
      ? deviceCapabilities?.input_channel_names
      : deviceCapabilities?.output_channel_names;
    if (names && names.length > 0) return names;
    const highestBound = Math.max(
      1,
      ...nodes
        .filter((node) => node.data.type === configNode.data.type)
        .flatMap((node) => nodeBinding(node)?.channels ?? []),
    );
    return genericChannelNames(highestBound + 1, configNode.data.type === "input" ? "input" : "output");
  }, [configNode, deviceCapabilities, nodes]);

  const occupiedOutputChannels = useMemo(() => new Set(
    nodes
      .filter((node) => node.data.type === "output" && node.id !== configNode?.id)
      .flatMap((node) => nodeBinding(node)?.channels ?? []),
  ), [configNode?.id, nodes]);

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
    const unlistenCatalog = listen<{ revision: number; descriptors: DeviceDescriptor[] }>(
      "audio-device-catalog",
      ({ payload }) => {
        setDeviceCatalog(payload);
        const configured = settingsRef.current.audio_device;
        if (!configured) return;
        const descriptor = payload.descriptors.find((candidate) =>
          candidate.duplex && configMatchesDescriptor(configured, candidate));
        if (!descriptor) return;
        capabilityProbeTargetRef.current = descriptor.catalog_id;
        void invoke("probe_device", { descriptor }).catch(() => {});
      },
    );
    const unlistenCapabilities = listen<DeviceCapabilities>(
      "audio-device-capabilities",
      ({ payload }) => {
        if (capabilityProbeTargetRef.current === payload.catalog_id) {
          setDeviceCapabilities(payload);
        }
      },
    );
    const unlistenEngine = listen<EngineEvent>("engine-event", (event) => {
      const { kind, message } = event.payload;
      const label = eventLabels[kind] ?? `KIND_${kind}`;
      if (kind !== 3) {
        console.log(`${new Date().toLocaleTimeString()} ${label}: ${message}`);
      }
      if (kind === 3) setTelemetry(parseJson<Telemetry>(message) ?? initialTelemetry);
      if (kind === 7) {
        const parsed = parseJson<DeviceState>(message);
        if (parsed) {
          setDeviceState(parsed);
          const sampleRateHz = Math.round(parsed.sample_rate);
          const bufferSizeSamples = parsed.buffer_size;
          const instabilityToastState = instabilityToastStateRef.current;
          if (
            sampleRateHz > 0
            && bufferSizeSamples > 0
            && (
              instabilityToastState.sampleRateHz !== sampleRateHz
              || instabilityToastState.bufferSizeSamples !== bufferSizeSamples
            )
          ) {
            instabilityToastStateRef.current = {
              sampleRateHz,
              bufferSizeSamples,
              emitted: false,
            };
          }
          // Suppress device-state error toasts during setup (user has not confirmed a driver yet).
          if (parsed.error_message && !setupInProgressRef.current) {
            // A retry hint is authoritative even if an older/native edge
            // reports status=Error. V26 is an informational running-format
            // transition: the graph was muted and safely re-prepared. V17 is a
            // stopped VoiceMeeter engine: muted, exact identity held, and
            // recovered when the engine returns rather than on a retry clock,
            // so it carries no delay yet is equally non-terminal. V33 is a
            // split-bridge clock-drift notice: audio may glitch but the session
            // keeps running, so it is a warning, not a terminal error. V34 is
            // advisory runtime cadence telemetry: native rate-limits it to one
            // warning per actual sample-rate/buffer change and keeps the user's
            // selected session running.
            const transitional =
              parsed.error_code === "V26"
              || parsed.error_code === "V17"
              || parsed.error_code === "V33"
              || parsed.error_code === "V34"
              || parsed.retry_delay_ms != null;
            // A non-retry Error is the state side of a result-bearing apply
            // failure. The invoke caller owns its terminal presentation so a
            // single native failure cannot become two identical toasts.
            const terminalApplyError = parsed.status === "Error"
              && parsed.retry_delay_ms == null;
            const duplicateInstabilityWarning = parsed.error_code === "V34"
              && instabilityToastStateRef.current.emitted;
            const suppressToast = terminalApplyError || duplicateInstabilityWarning;
            if (!suppressToast) {
              showToast(parsed.error_message.toLowerCase(), {
                type: transitional ? "warning" : "error",
              });
              if (parsed.error_code === "V34") {
                instabilityToastStateRef.current.emitted = true;
              }
            }
          }
        }
      }
      if (kind === 5 && !setupInProgressRef.current) {
        showToast(message.toLowerCase(), { type: "error" });
      }
      if (kind === 2 && message.startsWith("audio session transaction applied:")) {
        // apply_audio_session is result-bearing (WIN-11): its IPC promise
        // resolves only after the complete native transaction commits. This
        // ACK is still emitted after set_graph succeeds and the native plugin
        // cache is ready, so parameter discovery is safe here.
        nodesRef.current.forEach((node) => {
          if (node.data.type === "plugin" && !node.data.params) {
            invoke("get_plugin_params", { nodeId: node.id }).catch((error) =>
              console.error("Rescan params failed:", error),
            );
          }
        });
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
    const unlistenIoMeterUpdate = listen<EngineEvent>("io-meter-update", (event) => {
      const parsed = parseJson<IoMeterFrame>(event.payload.message);
      if (parsed) ioMeterStore.ingest(parsed);
    });
    const unlistenVoiceMeeter = listen<VoiceMeeterObservation>("voicemeeter-observation", (event) => {
      setVoiceMeeterObservation((current) =>
        !current || event.payload.observation_generation >= current.observation_generation
          ? event.payload
          : current,
      );
    });
    return () => {
      unlistenCatalog.then((fn) => fn());
      unlistenCapabilities.then((fn) => fn());
      unlistenEngine.then((fn) => fn());
      unlistenLatency.then((fn) => fn());
      unlistenPluginParams.then((fn) => fn());
      unlistenParameterChanged.then((fn) => fn());
      unlistenMeterUpdate.then((fn) => fn());
      unlistenIoMeterUpdate.then((fn) => fn());
      unlistenVoiceMeeter.then((fn) => fn());
    };
  }, []);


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

  const handleMatchDeviceSampleRateOnStartupChange = useCallback((checked: boolean) => {
    setMatchDeviceSampleRateOnStartup(checked);
    void persistSettings({ preferences: { match_device_sample_rate_on_startup: checked } });
  }, [persistSettings]);

  const handleUiScaleChange = useCallback((scale: number) => {
    setUiScale(scale);
    void persistSettings({ preferences: { ui_scale: scale } });
  }, [persistSettings]);

  // Sync the active driver name and muted state onto all device I/O node cards.
  useEffect(() => {
    const driverName = displayedDeviceDriver(deviceState, selectedDevice);
    // A held session keeps its driver name, so the cards would otherwise keep
    // reading [ active ] while output is muted. A terminal Error also keeps a
    // diagnostic name, but does not own a live session and must remain idle.
    const sessionMuted = isHeldMutedSession(deviceState);
    setNodes((nds) => nds.map((node) =>
      (node.data.type === "input" || node.data.type === "output")
        ? { ...node, data: { ...node.data, driverName, sessionMuted } }
        : node
    ));
  }, [deviceState.driver_name, deviceState.status, deviceState.retry_delay_ms, selectedDevice, setNodes]);

  // Meters are push-driven: an interrupted session simply stops delivering
  // frames, leaving the last peaks frozen on the node and master meters as
  // though audio were still flowing. Clear them whenever audio is not running.
  useEffect(() => {
    if (deviceState.status !== "Running") ioMeterStore.reset();
  }, [deviceState.status]);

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

  useEffect(() => {
    const initApp = async () => {
      try {
        startupSampleRateMatchDoneRef.current = false;
        setStartupVmObservationWaitExpired(false);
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
          const savedDevice = (settings.audio_device?.display_name ?? "").trim();
          if (savedDevice) setSelectedDevice(savedDevice);
          const prefs = settings.preferences ?? DEFAULT_APP_SETTINGS.preferences;
          setUiScale(Math.min(150, Math.max(75, Math.round(Number(prefs.ui_scale) || 100))));
          setStartWithWindows(!!prefs.start_with_windows);
          setMinimizeToTray(prefs.minimize_to_system_tray !== false);
          setHardwareAcceleration(prefs.hardware_acceleration !== false);
          setMatchDeviceSampleRateOnStartup(prefs.match_device_sample_rate_on_startup !== false);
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
    // Either branch ends with the native session torn down or being rebuilt, so
    // the previously committed request must no longer suppress a re-send.
    lastAppliedSessionKeyRef.current = null;
    // Engine control thread runs for app lifetime; interactive toggle only opens/closes the device.
    if (engineRunning && deviceState.status === "Running") {
      await invoke("close_device");
      setEngineRunning(false);
    } else {
      if (hasInvalidBindings) {
        showToast("fix invalid device channel bindings before starting audio", { type: "warning" });
        return;
      }
      if (engineRunning) {
        // The UI is stopped/disconnected while the process-lifetime control
        // thread is still alive. Cancel its current reconnect generation, then
        // rescan; the resulting capability revision re-applies this session.
        // This makes one click on [ stopped ] retry instead of first acting as
        // a hidden Stop click and requiring a second click.
        await invoke("close_device");
      }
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
      (deviceState.status === "Running" ? selectedDevice : "No audio device open");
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
    // Keep the event-side mirror current even if the native ACK races React's
    // state commit after loading into an already-open session.
    nodesRef.current = nodesWithCallbacks;
    setNodes(nodesWithCallbacks);
    setEdges(restored.edges);
    baselineFingerprintRef.current = presetFingerprint(nodesWithCallbacks, restored.edges, currentDeviceAffinity);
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
  }, [attachPluginCallbacks, withLiveDriverName, setNodes, setEdges, currentDeviceAffinity]);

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

  // Guided tour: bring the camera to the step's canvas target. Node kinds, not
  // persisted IDs, identify I/O because presets and additional chains generate
  // their own stable node IDs.
  useEffect(() => {
    if (tutorialStatus !== "active" || !reactFlowInstance) return;
    const frame = getStep(tutorialStep)?.frame;
    if (!frame) return;

    const frameId = requestAnimationFrame(() => {
      reactFlowInstance.fitView({
        nodes: frame === "io"
          ? nodes
              .filter((node) => node.data.type === "input" || node.data.type === "output")
              .map((node) => ({ id: node.id }))
          : undefined,
        padding: 0.25,
        // Two nodes alone would otherwise fit at the 2x cap and read as a lurch.
        maxZoom: 1.2,
        duration: 240,
      });
    });
    return () => cancelAnimationFrame(frameId);
  }, [tutorialStatus, tutorialStep, reactFlowInstance, nodes]);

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
  /**
   * `saveAs` branches the current canvas into a new preset instead of
   * overwriting the selected one — the same write path, just always prompting.
   */
  const savePresetFlow = useCallback(async (options?: { saveAs?: boolean }): Promise<boolean> => {
    const saveAs = options?.saveAs === true;
    // Selected preset → overwrite in place. "no preset" or save-as → prompt.
    let name = saveAs ? "" : selectedPreset.trim();
    if (!name) {
      const prompted = await showDialogPrompt({
        title: "system // preset",
        message: saveAs ? "save the current graph as" : "preset name",
        defaultValue: saveAs ? suggestPresetName(selectedPreset, presets) : "Default",
        confirmLabel: saveAs ? "save as" : "save",
        cancelLabel: "cancel",
      });
      if (!prompted) return false;
      name = prompted.trim();
      if (!name) return false;
      if (saveAs && presets.includes(name) && name !== selectedPreset) {
        const overwrite = await showDialogConfirm({
          title: "system // preset",
          message: `a preset named ${name.toLowerCase()} already exists. overwrite it?`,
          confirmLabel: "overwrite",
          cancelLabel: "cancel",
          danger: true,
        });
        if (!overwrite) return false;
      }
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
    const uiGraph = serializeGraph(nodes, edges, currentDeviceAffinity);

    // Graph is already live — do not apply another session before save (empty state rebuild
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
    baselineFingerprintRef.current = presetFingerprint(nodes, edges, currentDeviceAffinity);
    paramsDirtyRef.current = false;
    showToast(`preset saved: ${name.toLowerCase()}`, { type: "success" });
    tutorial.notifyPresetSaved();
    return true;
  }, [selectedPreset, showDialogPrompt, showDialogConfirm, isProActive, presets, flushPendingParams, nodes, edges, currentDeviceAffinity, refreshPresets, showToast, tutorial]);

  const savePreset = () => runCommand(async () => {
    await savePresetFlow();
  });

  /**
   * Branch the current graph into a new preset. The free-tier slot check runs
   * before the prompt — asking for a name we would then have to reject is a
   * worse experience than saying so up front.
   */
  const savePresetAs = () => runCommand(async () => {
    if (!isProActive && presets.length >= 1) {
      await showDialogAlert({
        title: "system // pro feature",
        message: FREE_TIER_PRESET_UPSELL_MESSAGE,
        confirmLabel: "ok",
      });
      setActiveTab("license");
      setSettingsOpen(true);
      return;
    }
    await savePresetFlow({ saveAs: true });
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

    // A device chosen in the wizard is an explicit user apply, not a restored
    // cold-start session. Never rewrite that choice through the startup policy.
    if (draft.audioDevice) startupSampleRateMatchDoneRef.current = true;

    const selected = (draft.audioDevice?.display_name ?? draft.selectedDevice).trim();
    if (selected) setSelectedDevice(selected);
    setUiScale(draft.uiScale);
    setStartWithWindows(draft.startWithWindows);
    setMinimizeToTray(draft.minimizeToTray);
    setHardwareAcceleration(draft.hardwareAcceleration);
    if (draft.deviceCapabilities) {
      capabilityProbeTargetRef.current = draft.deviceCapabilities.catalog_id;
      setDeviceCapabilities(draft.deviceCapabilities);
    }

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
      schema_version: 2,
      audio_device: draft.audioDevice ?? current.audio_device ?? null,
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
      if (saved.audio_device?.display_name) setSelectedDevice(saved.audio_device.display_name);
      setUiScale(saved.preferences.ui_scale);
      setStartWithWindows(saved.preferences.start_with_windows);
      setMinimizeToTray(saved.preferences.minimize_to_system_tray);
      setHardwareAcceleration(saved.preferences.hardware_acceleration);
      setMatchDeviceSampleRateOnStartup(saved.preferences.match_device_sample_rate_on_startup !== false);
      setPluginDirs(saved.plugin_directories);
      setTutorialState(saved.tutorial ?? DEFAULT_TUTORIAL_STATE);
    } catch (e) {
      console.error("Failed to persist setup settings:", e);
      showToast("failed to save setup: " + String(e).toLowerCase(), { type: "error" });
      // Still dismiss so the user is not trapped; they can re-open settings.
      // active_preset is backend-owned, so the last known value carries over.
      settingsRef.current = { ...next, selected_device: "", active_preset: current.active_preset };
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

  const graphSig = useMemo(
    () => graphSignature(nodes, edges, currentDeviceAffinity),
    [nodes, edges, currentDeviceAffinity],
  );

  // VoiceMeeter Remote begins polling only after an Insert capability probe.
  // Give it a bounded window to report A1's live clock; if discovery is not
  // available, retain the existing native-open fallback.
  useEffect(() => {
    const waitingForVoiceMeeter =
      !startupSampleRateMatchDoneRef.current
      && matchDeviceSampleRateOnStartup
      && !startupVmObservationWaitExpired
      && deviceCapabilities?.vm_profile != null
      && (
        voiceMeeterObservation == null
        || (
          voiceMeeterObservation.status === "connected"
          && (
            voiceMeeterObservation.option_sample_rate_hz <= 0
            || voiceMeeterObservation.a1_sample_rate_hz == null
          )
        )
      );
    if (!waitingForVoiceMeeter) return;
    const handle = window.setTimeout(() => {
      setStartupVmObservationWaitExpired(true);
    }, 1500);
    return () => { window.clearTimeout(handle); };
  }, [
    matchDeviceSampleRateOnStartup,
    startupVmObservationWaitExpired,
    deviceCapabilities?.vm_profile,
    voiceMeeterObservation?.status,
    voiceMeeterObservation?.option_sample_rate_hz,
    voiceMeeterObservation?.a1_sample_rate_hz,
  ]);

  useEffect(() => {
    const configuredDevice = settingsRef.current.audio_device;
    const capabilityRevision = deviceCapabilities?.capability_revision;
    if (!engineRunning || hasInvalidBindings || !configuredDevice || !deviceCapabilities || capabilityRevision == null) return;

    // V17: never send a session transaction into a stopped VoiceMeeter engine.
    // The observation is part of this effect's dependencies because the startup
    // rate decision reads it, so without this guard the engine stopping would
    // itself schedule an apply — tearing down the session the native V17 gate is
    // deliberately holding, and publishing a second identical V17 notice. Also
    // covers "VoiceMeeter starts after PatchTray": no Insert open is attempted
    // until the engine reports a live rate. When it does, the status flips back
    // to connected, this effect re-runs, and any pending graph edit applies then.
    const voiceMeeterEngineStopped =
      deviceCapabilities.vm_profile != null
      && voiceMeeterObservation != null
      && (voiceMeeterObservation.status === "disconnected"
        || voiceMeeterObservation.option_sample_rate_hz <= 0);
    if (voiceMeeterEngineStopped) return;

    const isStartupApply = !startupSampleRateMatchDoneRef.current;

    // Never re-send a session PatchTray already applied. This effect re-runs
    // whenever any dependency changes identity — capabilities, or a VoiceMeeter
    // observation field such as A1's rate arriving late during startup — and a
    // redundant transaction is not free: it tears the device down and reopens it
    // through a full COM reload. After a VoiceMeeter recovery that meant a second
    // teardown moments after the native reconnect had already restored audio.
    // A real change (graph edit, device change, re-probe) alters this key and
    // still applies. Cleared by the engine toggle, whose whole purpose is to
    // rebuild a session the native side no longer holds.
    const startupDecision = isStartupApply
      ? resolveStartupSampleRate(
          configuredDevice,
          deviceCapabilities,
          voiceMeeterObservation,
          matchDeviceSampleRateOnStartup,
          startupVmObservationWaitExpired,
        )
      : {
          ready: true,
          device: configuredDevice,
          matched: false,
          repairedUnsupportedBuffer: false,
        };
    if (!startupDecision.ready) return;
    const startupFormatAdjusted =
      startupDecision.matched || startupDecision.repairedUnsupportedBuffer;

    const appliedKeyFor = (device: AudioDeviceConfig) => JSON.stringify({
      device,
      capabilityRevision,
      graph: graphSig,
    });

    // Never re-send a session PatchTray already applied. This effect re-runs
    // whenever any dependency changes identity — capabilities, or a VoiceMeeter
    // observation field such as A1's rate arriving late while VoiceMeeter starts
    // — and a redundant transaction is not free: it tears the device down and
    // reopens it through a full COM reload. After a VoiceMeeter recovery that
    // meant a second teardown moments after the native reconnect had already
    // restored audio. A real change (graph edit, device change, re-probe) alters
    // this key and still applies, and the engine toggle clears it because its
    // whole purpose is to rebuild a session the native side no longer holds.
    const appliedKey = appliedKeyFor(startupDecision.device);
    if (!isStartupApply && lastAppliedSessionKeyRef.current === appliedKey) return;

    let cancelled = false;
    const handle = window.setTimeout(() => {
      if (cancelled) return;
      if (isStartupApply) {
        startupSampleRateMatchDoneRef.current = true;
      }

      const graphPayload = JSON.parse(serializeGraph(
        nodesRef.current,
        edgesRef.current,
        currentDeviceAffinityRef.current,
      ));
      const commitSuccessfulCandidate = async (candidate: AudioDeviceConfig) => {
        if (cancelled) return;

        // WIN-11: only a result-bearing success may suppress a later retry.
        // The key must describe the candidate that actually committed.
        lastAppliedSessionKeyRef.current = appliedKeyFor(candidate);
        if (!isStartupApply) return;

        const formatChanged = candidate.sample_rate_hz !== configuredDevice.sample_rate_hz
          || candidate.buffer_size_samples !== configuredDevice.buffer_size_samples;
        if (!startupFormatAdjusted && !formatChanged) return;

        settingsRef.current = {
          ...settingsRef.current,
          audio_device: candidate,
        };
        const current = settingsRef.current;
        const next: SettingsUpdate = {
          $schema: current.$schema,
          schema_version: 2,
          audio_device: candidate,
          preferences: current.preferences,
          plugin_directories: current.plugin_directories,
          setup: current.setup ?? DEFAULT_APP_SETTINGS.setup,
          tutorial: current.tutorial ?? DEFAULT_APP_SETTINGS.tutorial,
        };
        try {
          const saved = await invoke<AppSettings>("update_settings", { next });
          if (cancelled) return;
          settingsRef.current = saved;
          setMatchDeviceSampleRateOnStartup(saved.preferences.match_device_sample_rate_on_startup !== false);
          if (startupDecision.repairedUnsupportedBuffer) {
            const savedBuffer = configuredDevice.buffer_size_samples === null
              ? "device-default"
              : `${configuredDevice.buffer_size_samples}-sample`;
            const recoveredBuffer = candidate.buffer_size_samples === null
              ? "device default"
              : `${candidate.buffer_size_samples} samples`;
            const recoveredRate = candidate.sample_rate_hz === null
              ? "device default"
              : `${candidate.sample_rate_hz}`;
            showToast(
              `the saved ${savedBuffer} format is no longer advertised by the driver; started at ${recoveredRate} hz / ${recoveredBuffer} and updated the saved device setting`,
              { type: "warning" },
            );
          }
        } catch (error) {
          console.error("Failed to persist startup audio-format adjustment:", error);
          if (!cancelled) {
            showToast("started with an adjusted device format, but failed to save it", { type: "warning" });
          }
        }
      };

      const runStartupApply = async () => {
        const candidate = startupDecision.device;
        try {
          await invoke("apply_audio_session", {
            request: {
              device: candidate,
              capability_revision: capabilityRevision,
              graph: graphPayload,
            },
          });
          await commitSuccessfulCandidate(candidate);
        } catch (error) {
          if (cancelled) return;
          const info = parseIpcError(error);
          console.error("Failed to apply audio session:", info.message);
          // Rust validation failures are serialized `{code,message}` strings.
          // Surface the exact human copy, never the transport envelope.
          showToast(info.message.toLowerCase(), { type: "error" });
        }
      };

      void runStartupApply();
    }, 700);
    return () => {
      cancelled = true;
      window.clearTimeout(handle);
    };
  }, [
    graphSig,
    engineRunning,
    hasInvalidBindings,
    deviceCapabilities,
    voiceMeeterObservation?.status,
    voiceMeeterObservation?.option_sample_rate_hz,
    voiceMeeterObservation?.a1_sample_rate_hz,
    matchDeviceSampleRateOnStartup,
    startupVmObservationWaitExpired,
    showToast,
  ]);

  const contextMenuItems = useMemo<ContextMenuItem[]>(() => {
    if (!contextMenu) return [];

    switch (contextMenu.type) {
      case "preset-save": {
        return [
          { label: "preset", isHeader: true },
          {
            label: selectedPreset
              ? `save to ${selectedPreset.toLowerCase()}`
              : "save…",
            onClick: savePreset,
          },
          {
            label: "save as…",
            onClick: savePresetAs,
          },
        ];
      }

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
          {
            label: "reload plugin",
            onClick: async () => {
              const ok = await showDialogConfirm({
                title: "reload plugin",
                message: "this slot will briefly mute and its editor will close while state is restored at the current audio format.",
                confirmLabel: "reload",
                cancelLabel: "cancel",
              });
              if (!ok) return;
              try {
                await invoke("reload_plugin", { nodeId: node.id });
              } catch (error) {
                showToast("failed to reload plugin: " + String(error), { type: "error" });
              }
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
        const sameKindCount = nodes.filter((candidate) => candidate.data.type === node.data.type).length;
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
            label: "open audio settings",
            onClick: () => {
              setSettingsOpen(true);
              setActiveTab("audio");
            },
          },
          { isDivider: true },
          {
            label: sameKindCount <= 1 ? `keep last ${node.data.type}` : "delete node",
            danger: true,
            disabled: sameKindCount <= 1,
            onClick: () => { deleteIoNode(node.id); },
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
          {
            label: `add device input${
              !isProActive
              && nodes.filter((node) => node.data.type === "input").length >= FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION
                ? " [pro]"
                : ""
            }`,
            onClick: () => {
              void addIoNode("input", {
                x: contextMenu.flowPosition.x - 96,
                y: contextMenu.flowPosition.y - 60,
              });
            },
          },
          {
            label: `add device output${
              !isProActive
              && nodes.filter((node) => node.data.type === "output").length >= FREE_TIER_IO_NODE_LIMIT_PER_DIRECTION
                ? " [pro]"
                : ""
            }`,
            onClick: () => {
              void addIoNode("output", {
                x: contextMenu.flowPosition.x - 96,
                y: contextMenu.flowPosition.y - 60,
              });
            },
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
              // Extra I/O nodes are destroyed too, so name them in the prompt
              // rather than letting the user discover it afterwards.
              const extraIoNodes =
                Math.max(0, nodes.filter((node) => node.data.type === "input").length - 1) +
                Math.max(0, nodes.filter((node) => node.data.type === "output").length - 1);
              const ok = await showDialogConfirm({
                title: "system // warning",
                message: extraIoNodes > 0
                  ? `are you sure you want to clear the routing graph? this will delete all plugin instances and connections, and remove ${extraIoNodes} extra device i/o node${extraIoNodes === 1 ? "" : "s"} — one input and one output are kept.`
                  : "are you sure you want to clear the routing graph? this will delete all plugin instances and connections.",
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
    isProActive,
    filteredPlugins,
    showMiniMap,
    reactFlowInstance,
    closeEditor,
    openEditor,
    toggleConfigure,
    toggleBypass,
    deletePlugin,
    deleteIoNode,
    addIoNode,
    addPluginByPath,
    showDialogConfirm,
    handleTogglePluginDisabled,
    setEdges,
    setNodes,
    clearCanvasToBlank,
    selectedPreset,
    savePreset,
    savePresetAs,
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
        onOpenSaveMenu={(anchor) => {
          setContextMenu((current) =>
            current?.type === "preset-save" ? null : { type: "preset-save", ...anchor });
        }}
        saveMenuOpen={contextMenu?.type === "preset-save"}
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
          startDisabled={!statusRunning && hasInvalidBindings}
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
          // Capture phase: React Flow's pane starts its own gesture handling on
          // pointerdown, so record the origin before anything can stop the event.
          onPointerDownCapture={(event) => {
            if (event.button === 2) {
              rightPressOriginRef.current = { x: event.clientX, y: event.clientY };
              panDeadZoneRef.current = true;
            }
          }}
          onContextMenu={handlePaneContextMenu}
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
            // No onPaneContextMenu: React Flow gates it on "the viewport never
            // moved", which one pixel of hand tremor defeats. The container's
            // own onContextMenu applies a real threshold instead.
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
        updateVersion={updateUi.phase === "available" && updateUi.dismissed ? updateUi.version : undefined}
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
          initialDevice={selectedDevice}
          sessionGraphJson={serializeGraph(nodes, edges, currentDeviceAffinity)}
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
          sessionGraphJson={serializeGraph(nodes, edges, currentDeviceAffinity)}
          deviceCatalog={deviceCatalog}
          deviceCapabilities={probedDeviceCapabilities}
          onBindingsRemapped={applyBindingRemap}
          onDeviceApplied={(config, capabilities) => {
            // Manual Settings applies always win over the one-shot startup policy.
            startupSampleRateMatchDoneRef.current = true;
            // DevicePicker owns and awaits this result-bearing transaction. Mark
            // that exact committed request so the debounced graph effect does
            // not tear it down and submit the same manual session a second time.
            const committedLayoutFingerprint = capabilities.layout_fingerprint ?? config.last_layout_fingerprint;
            const committedAffinity = committedLayoutFingerprint
              ? {
                  backend: config.backend,
                  juce_type_name: config.juce_type_name,
                  input_endpoint_id: config.input_endpoint_id,
                  output_endpoint_id: config.output_endpoint_id,
                  container_id: config.container_id,
                  input_endpoint_name: config.input_endpoint_name,
                  output_endpoint_name: config.output_endpoint_name,
                  layout_fingerprint: committedLayoutFingerprint,
                }
              : undefined;
            lastAppliedSessionKeyRef.current = JSON.stringify({
              device: config,
              capabilityRevision: capabilities.capability_revision,
              graph: graphSignature(nodesRef.current, edgesRef.current, committedAffinity),
            });
            settingsRef.current = {
              ...settingsRef.current,
              audio_device: config,
            };
            capabilityProbeTargetRef.current = capabilities.catalog_id;
            setDeviceCapabilities(capabilities);
            setSelectedDevice(config.display_name);
          }}
          deviceState={deviceState}
          voiceMeeterObservation={voiceMeeterObservation}
          matchDeviceSampleRateOnStartup={matchDeviceSampleRateOnStartup}
          onMatchDeviceSampleRateOnStartupChange={handleMatchDeviceSampleRateOnStartupChange}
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
          channelNames={configChannelNames}
          occupiedOutputChannels={occupiedOutputChannels}
          onClose={() => { setPortConfigNodeId(null); }}
          onSave={(binding) => handleSavePortConfig(configNode.id, binding)}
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


export default App;
