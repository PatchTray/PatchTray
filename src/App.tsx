import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  type Edge,
  type Node,
  type ReactFlowInstance,
} from "@xyflow/react";

import { Header } from "./components/Header";
import { SettingsDialog, type SettingsTab } from "./components/SettingsDialog";
import { SetupIntro } from "./components/SetupIntro";
import { SetupWizard, type SetupWizardDraft } from "./components/SetupWizard";
import { Sidebar } from "./components/Sidebar";
import { StatusBar, type TutorialMode } from "./components/StatusBar";
import { ContextMenu } from "./components/ContextMenu";
import { UpdateNotice, UpdateRecoveryScreen } from "./components/UpdateUi";
import { PortConfigDialog } from "./components/PortConfigDialog";
import { useAppDialog } from "./components/AppDialog";
import { useAppToast } from "./components/AppToast";
import { GraphCanvas } from "./components/GraphCanvas";
import {
  FREE_TIER_VST3_NODE_LIMIT,
} from "./constants";
import type { AppSettings, DeviceBinding, PatchNodeData, SettingsUpdate, TutorialState } from "./types";
import { DEFAULT_APP_SETTINGS, DEFAULT_TUTORIAL_STATE } from "./types";
import { TutorialChrome } from "./tutorial/TutorialChrome";
import { useTutorialBridge } from "./tutorial/useTutorialBridge";
import { serializeGraph, graphSignature } from "./utils/graphUtils";
import type { FlowPosition, SettingsPatch } from "./app/types";
import { genericChannelNames, nodeBinding } from "./app/graphModel";
import { useAppTheme } from "./app/hooks/useAppTheme";
import { useWindowReveal } from "./app/hooks/useWindowReveal";
import { useUpdater } from "./app/hooks/useUpdater";
import { usePluginLibrary } from "./app/hooks/usePluginLibrary";
import { useGainControls } from "./app/hooks/useGainControls";
import { useLicenseManager } from "./app/hooks/useLicenseManager";
import { useGraphEditor } from "./app/hooks/useGraphEditor";
import { useEngineEvents } from "./app/hooks/useEngineEvents";
import { useGraphContextMenu } from "./app/hooks/useGraphContextMenu";
import { useContextMenuItems } from "./app/hooks/useContextMenuItems";
import { useGraphViewport } from "./app/hooks/useGraphViewport";
import { useAudioSessionSync } from "./app/hooks/useAudioSessionSync";
import { usePresets } from "./app/hooks/usePresets";
import { useIoNodes } from "./app/hooks/useIoNodes";

function App() {
  const {
    alert: showDialogAlert,
    confirm: showDialogConfirm,
    prompt: showDialogPrompt,
    choice: showDialogChoice,
  } = useAppDialog();
  const { showToast } = useAppToast();
  const appWindow = getCurrentWindow();

  const { theme, toggleTheme } = useAppTheme();
  const windowRevealed = useWindowReveal();
  const [searchQuery, setSearchQuery] = useState("");

  const [engineRunning, setEngineRunning] = useState(false);
  const {
    startupStatus,
    bootAttempt,
    recoveryRetrying,
    updateUi,
    interruptedMessage,
    loadStartupStatus,
    checkForUpdate,
    checkForUpdateWithStartupRetry,
    installUpdate,
    retryRecovery,
    dismissUpdate,
    dismissInterrupted,
  } = useUpdater(showToast);

  // Restored from settings.json via get_settings on init (not localStorage).
  const [selectedDevice, setSelectedDevice] = useState("");
  const settingsHydrated = useRef(false);
  const settingsRef = useRef<AppSettings>(DEFAULT_APP_SETTINGS);

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [showSetupWizard, setShowSetupWizard] = useState<boolean | null>(null);
  const [showSetupIntro, setShowSetupIntro] = useState(false);
  const [setupFinishing, setSetupFinishing] = useState(false);
  const setupInProgressRef = useRef(false);
  const [portConfigNodeId, setPortConfigNodeId] = useState<string | null>(null);
  const [activeTab, setActiveTab] = useState<SettingsTab>("audio");
  const [tutorialState, setTutorialState] = useState<TutorialState>(DEFAULT_TUTORIAL_STATE);
  const [showMiniMap, setShowMiniMap] = useState(false);
  const [reactFlowInstance, setReactFlowInstance] = useState<ReactFlowInstance<Node<PatchNodeData>, Edge> | null>(null);
  const flowContainerRef = useRef<HTMLElement>(null);

  const [pluginDirs, setPluginDirs] = useState<string[]>(() => [
    ...DEFAULT_APP_SETTINGS.plugin_directories,
  ]);
  const [startWithWindows, setStartWithWindows] = useState(false);
  const [minimizeToTray, setMinimizeToTray] = useState(true);
  const [hardwareAcceleration, setHardwareAcceleration] = useState(true);
  const [matchDeviceSampleRateOnStartup, setMatchDeviceSampleRateOnStartup] = useState(true);
  const [uiScale, setUiScale] = useState(100);

  const openLicenseSettings = useCallback(() => {
    setActiveTab("license");
    setSettingsOpen(true);
  }, []);

  const {
    licenseInfo,
    licenseKey,
    setLicenseKey,
    loadLicenseInfo,
    activateLicense,
    deactivateLicense,
    refreshLicense,
    requestLicenseRecovery,
    confirmLicenseRecovery,
    activateLicenseFromWizard,
  } = useLicenseManager(showToast);

  const { inputGain, outputGain, handleGainChange } = useGainControls(engineRunning);

  useEffect(() => {
    const unlistenPromise = listen("open-settings", () => {
      setSettingsOpen(true);
    });
    return () => {
      unlistenPromise.then((unlisten) => unlisten());
    };
  }, []);

  const {
    libraryPlugins,
    filteredPlugins,
    isScanning,
    disabledPlugins,
    scanPlugins,
    togglePluginDisabled: handleTogglePluginDisabled,
  } = usePluginLibrary(pluginDirs, searchQuery, showToast);

  const isProActive = licenseInfo.is_pro;

  const {
    nodes,
    setNodes,
    onNodesChange,
    nodesRef,
    edges,
    setEdges,
    onEdgesChange,
    edgesRef,
    baselineFingerprintRef,
    paramsDirtyRef,
    suppressParamDirtyRef,
    suppressParamDirtyTimeoutRef,
    flushPendingParams,
    handleSetParam,
    renameNode,
    toggleBypass,
    deletePlugin,
    openEditor,
    closeEditor,
    toggleCollapse,
    pageChange,
    toggleConfigure,
    updateParamGrid,
    addParamPage,
    attachPluginCallbacks,
    onConnect,
    onReconnectStart,
    onReconnect,
    onReconnectEnd,
  } = useGraphEditor(showToast);
  const {
    deviceState,
    probedDeviceCapabilities,
    deviceCapabilities,
    deviceCatalog,
    voiceMeeterObservation,
    telemetry,
    latencySamples,
    capabilityProbeTargetRef,
    setProbedDeviceCapabilities: setDeviceCapabilities,
  } = useEngineEvents({
    selectedDevice,
    settingsRef,
    setupInProgressRef,
    nodesRef,
    setNodes,
    paramsDirtyRef,
    suppressParamDirtyRef,
    showToast,
  });

  const {
    contextMenu,
    setContextMenu,
    handleEdgeContextMenu: onEdgeContextMenu,
    handleNodeContextMenu,
    handlePaneContextMenu,
    handlePointerDownCapture,
    handleSidebarPluginContextMenu,
  } = useGraphContextMenu({ flowContainerRef, reactFlowInstance });

  /**
   * Adopt bindings the device picker rebound during a switch. Called only
   * after the engine accepted them, so a rejected apply never rewrites the
   * canvas. Widths follow the binding so serializeGraph re-derives the
   * per-channel connections correctly.
   */
  const {
    applyBindingRemap,
    deleteIoNode,
    addIoNode,
    hasInvalidBindings,
    currentDeviceAffinity,
    currentDeviceAffinityRef,
  } = useIoNodes({
    nodes,
    setNodes,
    setEdges,
    deviceCapabilities,
    deviceDriverName: deviceState.driver_name,
    selectedDevice,
    isProActive,
    settingsRef,
    showDialogAlert,
    showToast,
    openLicenseSettings,
  });
  const graphSig = useMemo(
    () => graphSignature(nodes, edges, currentDeviceAffinity),
    [nodes, edges, currentDeviceAffinity],
  );

  const {
    resetStartupPolicy,
    markStartupPolicyComplete,
    resetAppliedSession,
    recordManualDeviceApply,
  } = useAudioSessionSync({
    engineRunning,
    hasInvalidBindings,
    graphSignatureValue: graphSig,
    deviceCapabilities,
    voiceMeeterObservation,
    matchDeviceSampleRateOnStartup,
    setMatchDeviceSampleRateOnStartup,
    nodesRef,
    edgesRef,
    currentDeviceAffinityRef,
    settingsRef,
    showToast,
  });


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

  useEffect(() => {
    const initApp = async () => {
      try {
        resetStartupPolicy();
        // This is intentionally the first engine-adjacent call. Recovery mode is
        // backend-authoritative and must keep ASIO, presets, and the graph asleep.
        const status = await loadStartupStatus();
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

      loadLicenseInfo();
    };
    initApp();
    // tutorial.offerIfEligible is stable enough for one-shot hydrate; omit from deps to avoid re-init.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [bootAttempt, checkForUpdateWithStartupRetry, loadLicenseInfo, loadStartupStatus, resetStartupPolicy, showToast]);

  const runCommand = async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (e) {
      showToast(String(e).toLowerCase(), { type: "error" });
    }
  };

  const handleToggleEngine = () => runCommand(async () => {
    // Either branch ends with the native session torn down or being rebuilt, so
    // the previously committed request must no longer suppress a re-send.
    resetAppliedSession();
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
        onRename: renameNode,
      },
    }]);
    tutorial.notifyPluginAdded(id);
  }, [isProActive, nodes, toggleBypass, deletePlugin, openEditor, closeEditor, toggleCollapse, pageChange, toggleConfigure, updateParamGrid, addParamPage, handleSetParam, renameNode, setNodes, showDialogAlert, tutorial]);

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

  const prepareLoadedNodes = useCallback(
    (flowNodes: Node<PatchNodeData>[]) => withLiveDriverName(attachPluginCallbacks(flowNodes)),
    [attachPluginCallbacks, withLiveDriverName],
  );

  const {
    presets,
    selectedPreset,
    setSelectedPreset,
    presetLoadedEpoch,
    savePreset,
    savePresetAs,
    handlePresetChange,
    loadPreset,
    renamePreset,
    deletePreset,
    clearCanvasToBlank,
  } = usePresets({
    engineRunning,
    isProActive,
    nodes,
    edges,
    nodesRef,
    settingsRef,
    setNodes,
    setEdges,
    currentDeviceAffinity,
    prepareLoadedNodes,
    flushPendingParams,
    baselineFingerprintRef,
    paramsDirtyRef,
    suppressParamDirtyRef,
    suppressParamDirtyTimeoutRef,
    showDialogAlert,
    showDialogConfirm,
    showDialogPrompt,
    showDialogChoice,
    showToast,
    notifyPresetSaved: tutorial.notifyPresetSaved,
    openLicenseSettings,
  });

  const tutorialStatus = tutorial.state.status;
  const tutorialStep = tutorial.state.step;
  const userMovedCamera = useGraphViewport({
    flowContainerRef,
    reactFlowInstance,
    nodes,
    windowRevealed,
    presetLoadedEpoch,
    tutorialStatus,
    tutorialStep,
  });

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
    if (draft.audioDevice) markStartupPolicyComplete();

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
  }, [markStartupPolicyComplete, setupFinishing, showToast, setTutorialState, tutorial]);

  const contextMenuItems = useContextMenuItems({
    contextMenu,
    nodes,
    filteredPlugins,
    isProActive,
    selectedPreset,
    showMiniMap,
    reactFlowInstance,
    userMovedCamera,
    setEdges,
    setShowMiniMap,
    setSettingsOpen,
    setActiveTab,
    setPortConfigNodeId,
    showDialogConfirm,
    showToast,
    actions: {
      closeEditor,
      openEditor,
      toggleConfigure,
      toggleBypass,
      deletePlugin,
      deleteIoNode,
      addIoNode,
      addPluginByPath,
      togglePluginDisabled: handleTogglePluginDisabled,
      clearCanvasToBlank,
      savePreset,
      savePresetAs,
    },
  });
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
        onToggleTheme={toggleTheme}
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

        <GraphCanvas
          flowContainerRef={flowContainerRef}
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
          onInit={setReactFlowInstance}
          onDragOver={onDragOver}
          onDrop={onDrop}
          onPointerDownCapture={handlePointerDownCapture}
          onPaneContextMenu={handlePaneContextMenu}
          flowInteraction={tutorial.flowInteraction}
          showMiniMap={showMiniMap}
          onToggleMiniMap={() => { setShowMiniMap((visible) => !visible); }}
          onUserCameraChange={() => { userMovedCamera.current = true; }}
        />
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
            recordManualDeviceApply(config, capabilities);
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
          onRefreshLicense={refreshLicense}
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
        interruptedMessage={interruptedMessage}
        onRetryCheck={() => {
          void checkForUpdate({ userInitiated: true });
        }}
        onInstallUpdate={installUpdate}
        onDismiss={dismissUpdate}
        onDismissInterrupted={dismissInterrupted}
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
