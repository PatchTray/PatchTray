import { useCallback, useEffect, useMemo, useRef, useState, type DragEvent, type SetStateAction } from "react";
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
import { MidiEdgeConfigDialog } from "./components/MidiEdgeConfigDialog";
import { useAppDialog } from "./components/AppDialog";
import { useAppToast } from "./components/AppToast";
import { GraphCanvas } from "./components/GraphCanvas";
import { LearnMode } from "./components/LearnMode";
import {
  FREE_TIER_VST3_NODE_LIMIT,
} from "./constants";
import type { AppSettings, DeviceBinding, EngineEvent, FontSizeSetting, GraphEdgeData, KeyBinding, MidiBinding, MidiChannelFilter, MidiControlApplyResult, MidiControlBinding, MidiControlBindingRecord, MidiControlIssue, MidiControlStateEvent, MidiRuntimeControlBatchEvent, MidiRuntimeControlEvent, PatchNodeData, PluginLoadFailure, SettingsUpdate, TutorialState } from "./types";
import { DEFAULT_APP_SETTINGS, DEFAULT_TUTORIAL_STATE, KEYBINDING_MOD } from "./types";
import { TutorialChrome } from "./tutorial/TutorialChrome";
import { useTutorialBridge } from "./tutorial/useTutorialBridge";
import { serializeGraphValue, graphSignature, midiEdgePresentation } from "./utils/graphUtils";
import type { FlowPosition, SettingsPatch } from "./app/types";
import { unwrapEngineEventPayload } from "./app/engineEventPayload";
import { genericChannelNames, nodeBinding } from "./app/graphModel";
import { useAppTheme } from "./app/hooks/useAppTheme";
import { useWindowReveal } from "./app/hooks/useWindowReveal";
import { useUpdater } from "./app/hooks/useUpdater";
import { usePluginLibrary } from "./app/hooks/usePluginLibrary";
import { useGainControls } from "./app/hooks/useGainControls";
import { useLicenseManager } from "./app/hooks/useLicenseManager";
import { useGraphEditor } from "./app/hooks/useGraphEditor";
import { useShallowStableArray } from "./app/hooks/useShallowStableArray";
import { useEngineEvents } from "./app/hooks/useEngineEvents";
import { useMainWindowActivity } from "./app/hooks/useMainWindowActivity";
import { useGraphContextMenu } from "./app/hooks/useGraphContextMenu";
import { useContextMenuItems } from "./app/hooks/useContextMenuItems";
import { useGraphViewport } from "./app/hooks/useGraphViewport";
import { useAudioSessionSync } from "./app/hooks/useAudioSessionSync";
import type { IpcErrorInfo } from "./audio/deviceCatalog";
import {
  pluginLoadFailureFromError,
  pluginLoadFailureFromRecord,
  pluginPathKey,
  samePluginPath,
} from "./app/pluginQuarantine";
import { usePresets } from "./app/hooks/usePresets";
import { useIoNodes } from "./app/hooks/useIoNodes";
import { useGraphCommands } from "./app/hooks/useGraphCommands";
import { useGraphShortcuts } from "./app/hooks/useGraphShortcuts";
import {
  detectGraphPlatform,
  formatGraphShortcut,
  GRAPH_COMMAND_IDS,
  resolveGraphShortcutBindings,
  validateGraphShortcutBinding,
  type GraphCommandId,
  type GraphPlatform,
  type GraphShortcutBinding,
  type GraphShortcutMap,
  type GraphShortcutOverrides,
} from "./app/graphCommands";
import { createMidiNodeId, createPluginNodeId } from "./app/graphCommands";
import { setPluginParamCatalogPending, usePluginParamCatalogRevision } from "./stores/pluginParamCatalogStore";
import {
  getGraphNodes,
  getGraphSnapshot,
  setGraphEdges,
  setGraphNodes,
  setGraphState,
  useGraphStructureRevision,
} from "./stores/graphStore";
import { collectMidiControlTargets } from "./midiControl";
import { useMidiLearnSession } from "./app/hooks/useMidiLearnSession";

/* ---------------------------------------------------------------------- */
/* Graph-shortcut persistence bridge                                      */
/*                                                                        */
/* `AppSettings.keybindings` uses the backend's numeric modifier bitmask   */
/* (`KeyBinding.mod`: Ctrl=1, Alt=2, Shift=4, Meta=8) with 0–2 bindings    */
/* per command id (an empty array explicitly unbinds the command); the     */
/* runtime graph keymap uses abstract `GraphShortcutBinding` rows          */
/* (`mod: boolean` for the platform's primary modifier, `shift: boolean`)  */
/* in sparse `GraphShortcutOverrides`. These pure helpers convert both     */
/* directions without ever casting through any.                            */
/* ---------------------------------------------------------------------- */

/**
 * Convert one persisted `KeyBinding` (numeric modifier bitmask) into an
 * abstract graph binding for `platform`, or `null` when the entry cannot be
 * represented: both/neither of code/key, any unsupported secondary modifier
 * bit (Alt, or the non-primary Ctrl/Meta), or an explicit `shift` flag that
 * contradicts the Shift bit. `mod` 0 is accepted and yields a bare binding.
 */
function persistedBindingToGraph(
  persisted: KeyBinding,
  platform: GraphPlatform,
): GraphShortcutBinding | null {
  const hasCode = typeof persisted.code === "string" && persisted.code.length > 0;
  const hasKey = typeof persisted.key === "string" && persisted.key.length > 0;
  if (hasCode === hasKey) return null; // exactly one of code/key is required

  const primaryBit = platform === "mac" ? KEYBINDING_MOD.META : KEYBINDING_MOD.CTRL;
  const allowedBits = primaryBit | KEYBINDING_MOD.SHIFT;
  const bits = typeof persisted.mod === "number" ? persisted.mod : 0;
  if ((bits & ~allowedBits) !== 0) return null; // Alt / non-primary bit unsupported
  const shift = (bits & KEYBINDING_MOD.SHIFT) !== 0;
  if (persisted.shift !== undefined && persisted.shift !== shift) return null;

  return {
    ...(hasCode ? { code: persisted.code } : { key: persisted.key }),
    mod: (bits & primaryBit) !== 0,
    shift,
  };
}

/**
 * Build the runtime override table from a persisted map.
 *
 * Only known graph command IDs are considered (the backend deliberately keeps
 * unknown ids for forward compatibility, but the runtime cannot use them).
 * Hydration is order-independent across the persisted map, in two phases:
 *
 * 1. Every known command with an explicit persisted array — including `[]`
 *    — is provisionally seeded with `[]`. This frees the built-in defaults
 *    the map intends to replace or unbind before any nonempty row is
 *    validated, so a row may take a key that another explicitly persisted
 *    row frees no matter where each command falls in `GRAPH_COMMAND_IDS`.
 * 2. Nonempty rows are then processed in `GRAPH_COMMAND_IDS` order against a
 *    view of untouched-command defaults plus already accepted rows; rows not
 *    yet processed remain provisionally unbound until their turn. Genuine
 *    conflicts with untouched defaults are rejected, while conflicts between
 *    two persisted rows resolve deterministically to the earlier command.
 *
 * Each row's array is converted entry by entry: `[]` survives as an explicit
 * unbound override, and individual entries that fail conversion or
 * `validateGraphShortcutBinding` — including conflicts with the view — are
 * dropped defensively without discarding valid sibling entries. A nonempty
 * row whose entries are all dropped keeps its provisional `[]` rather than
 * falling back to its default, so the freed defaults never leak back into
 * the view and no invalid runtime binding ever reaches the matcher.
 */
function hydrateGraphShortcutOverrides(
  persisted: Record<string, KeyBinding[]> | undefined,
  platform: GraphPlatform,
): GraphShortcutOverrides {
  const overrides: GraphShortcutOverrides = {};
  if (!persisted) return overrides;
  // Phase 1: free every explicitly persisted command's defaults up front
  // (an explicit array means the map intends to replace or unbind it), so
  // the order of the persisted rows cannot strand a later command's freed
  // keys behind an earlier command's untouched default.
  for (const commandId of GRAPH_COMMAND_IDS) {
    if (Array.isArray(persisted[commandId])) {
      overrides[commandId] = [];
    }
  }
  // Phase 2: validate nonempty rows in GRAPH_COMMAND_IDS order against an
  // accumulating view of untouched defaults plus already accepted rows;
  // later explicit rows stay provisionally unbound (first valid row wins).
  let resolved = resolveGraphShortcutBindings(overrides, platform);
  for (const commandId of GRAPH_COMMAND_IDS) {
    const entries = persisted[commandId];
    if (!Array.isArray(entries) || entries.length === 0) continue;
    const row: GraphShortcutBinding[] = [];
    for (const entry of entries) {
      const binding = persistedBindingToGraph(entry, platform);
      if (binding === null) continue;
      // Drop same-chord duplicates inside one row and conflicts with the
      // view (untouched defaults / previously accepted rows).
      if (row.some((existing) => bindingIdentity(existing) === bindingIdentity(binding))) continue;
      if (validateGraphShortcutBinding(binding, commandId, resolved, platform) !== null) continue;
      row.push(binding);
    }
    if (row.length === 0) continue; // fully invalid row stays provisionally unbound
    overrides[commandId] = row;
    resolved = resolveGraphShortcutBindings(overrides, platform);
  }
  return overrides;
}

/** Structural identity of one binding; `platforms` is metadata, not identity. */
function bindingIdentity(binding: GraphShortcutBinding): string {
  return [
    binding.code ?? "",
    binding.key ?? "",
    binding.mod ? "mod" : "",
    binding.shift ? "shift" : "",
  ].join("|");
}

function samePluginLoadFailure(
  left: PluginLoadFailure | undefined,
  right: PluginLoadFailure | undefined,
): boolean {
  return left?.status === right?.status &&
    left?.code === right?.code &&
    left?.message === right?.message &&
    left?.probe_status === right?.probe_status &&
    left?.stage === right?.stage &&
    left?.retryable === right?.retryable;
}

/** Copy of one binding without `platforms` metadata (overrides never carry it). */
function withoutPlatforms(binding: GraphShortcutBinding): GraphShortcutBinding {
  return binding.platforms === undefined
    ? binding
    : { code: binding.code, key: binding.key, mod: binding.mod, shift: binding.shift };
}

/** Order-sensitive row equality, mirroring the matcher's first-match order. */
function sameBindingRow(
  left: readonly GraphShortcutBinding[],
  right: readonly GraphShortcutBinding[],
): boolean {
  return (
    left.length === right.length &&
    left.every((binding, index) => bindingIdentity(binding) === bindingIdentity(right[index]))
  );
}

/**
 * Diff the UI's full effective map against the platform-resolved defaults
 * into sparse overrides: equal rows are omitted, `[]` rows stay explicitly
 * unbound, and changed rows are kept with `platforms` stripped.
 */
function effectiveMapToOverrides(
  effective: GraphShortcutMap,
  platform: GraphPlatform,
): GraphShortcutOverrides {
  const defaults = resolveGraphShortcutBindings({}, platform);
  const overrides: GraphShortcutOverrides = {};
  for (const commandId of GRAPH_COMMAND_IDS) {
    const row = (effective[commandId] ?? []).map(withoutPlatforms);
    if (sameBindingRow(row, defaults[commandId])) continue;
    overrides[commandId] = row;
  }
  return overrides;
}

/**
 * Project runtime overrides onto the backend's sparse map: every graph
 * binding in a row (up to two, the UI's cap) becomes one persisted
 * `KeyBinding`, and an explicitly unbound row stays `[commandId]: []` rather
 * than being omitted, so the unbind survives reloads. Abstract `mod` folds
 * into the platform's numeric primary bit; Shift joins the bitmask.
 */
function overridesToPersisted(
  overrides: GraphShortcutOverrides,
  platform: GraphPlatform,
): Record<string, KeyBinding[]> {
  const primaryBit = platform === "mac" ? KEYBINDING_MOD.META : KEYBINDING_MOD.CTRL;
  const persisted: Record<string, KeyBinding[]> = {};
  for (const commandId of GRAPH_COMMAND_IDS) {
    const row = overrides[commandId];
    if (!row) continue;
    if (row.length === 0) {
      // Explicit unbound: an empty array is the persisted representation.
      persisted[commandId] = [];
      continue;
    }
    persisted[commandId] = row.map((binding) => {
      const mod = (binding.mod ? primaryBit : 0) | (binding.shift ? KEYBINDING_MOD.SHIFT : 0);
      const entry: KeyBinding = { mod };
      if (binding.code !== undefined) entry.code = binding.code;
      else if (binding.key !== undefined) entry.key = binding.key;
      return entry;
    });
  }
  return persisted;
}

function App() {
  // Explicitly opt in so production-preview E2E can enforce the architectural
  // render boundary without adding any persistent instrumentation state.
  if (window.__PATCHTRAY_RENDER_PROBE__ === true) {
    window.__PATCHTRAY_APP_RENDER_COUNT__ = (window.__PATCHTRAY_APP_RENDER_COUNT__ ?? 0) + 1;
  }
  const {
    alert: showDialogAlert,
    confirm: showDialogConfirm,
    prompt: showDialogPrompt,
    choice: showDialogChoice,
  } = useAppDialog();
  const { showToast } = useAppToast();
  const pluginParamCatalogRevision = usePluginParamCatalogRevision();
  // Stable identity so the window-control callbacks below stay stable, which
  // is what lets the memoized Header skip node-drag rerenders.
  const appWindow = useMemo(() => getCurrentWindow(), []);





  const { theme, toggleTheme } = useAppTheme();
  const {
    isBackgrounded: mainWindowBackgrounded,
    backgroundedRef: mainWindowBackgroundedRef,
  } = useMainWindowActivity();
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

  // Graph keyboard shortcuts: reactive overrides hydrated from
  // settings.json `keybindings`, edited via the settings "keyboard" tab.
  // `graphShortcutBindings` is the single effective table driving the
  // matcher and every menu hint; `graphShortcutDefaults` is the
  // platform-resolved built-in view the settings UI diffs/resets against.
  const shortcutPlatform = useMemo(() => detectGraphPlatform(), []);
  const [graphShortcutOverrides, setGraphShortcutOverrides] = useState<GraphShortcutOverrides>({});
  const graphShortcutDefaults = useMemo(
    () => resolveGraphShortcutBindings({}, shortcutPlatform),
    [shortcutPlatform],
  );
  const graphShortcutBindings = useMemo(
    () => resolveGraphShortcutBindings(graphShortcutOverrides, shortcutPlatform),
    [graphShortcutOverrides, shortcutPlatform],
  );

  const [settingsOpen, setSettingsOpen] = useState(false);
  const [showSetupWizard, setShowSetupWizard] = useState<boolean | null>(null);
  const [showSetupIntro, setShowSetupIntro] = useState(false);
  const [setupFinishing, setSetupFinishing] = useState(false);
  const setupInProgressRef = useRef(false);
  const [portConfigNodeId, setPortConfigNodeId] = useState<string | null>(null);
  const [midiEdgeConfigId, setMidiEdgeConfigId] = useState<string | null>(null);
  const midiEdgeConfigReturnFocusRef = useRef<HTMLElement | null>(null);
  const [activeTab, setActiveTab] = useState<SettingsTab>("audio");
  const [midiControlBindingsState, setMidiControlBindingsState] = useState<MidiControlBindingRecord[]>([]);
  const midiControlBindingsRef = useRef<MidiControlBindingRecord[]>([]);
  const [midiControlRustIssues, setMidiControlRustIssues] = useState<MidiControlIssue[]>([]);
  const [midiControlNativeIssues, setMidiControlNativeIssues] = useState<MidiControlIssue[]>([]);
  const [midiControlRootIssue, setMidiControlRootIssue] = useState<MidiControlIssue>();
  const [midiControlFocusBindingId, setMidiControlFocusBindingId] = useState<string>();
  const midiControlValidationGenerationRef = useRef(0);
  const midiControlPresetGenerationRef = useRef(0);
  const midiControlApplyQueueRef = useRef<Promise<void> | null>(null);
  const midiControlNativeBaselineRef = useRef<{
    bindings: MidiControlBindingRecord[];
    rootIssue?: MidiControlIssue;
  }>({ bindings: [] });
  const setMidiControlBindings = useCallback((update: SetStateAction<MidiControlBindingRecord[]>) => {
    setMidiControlBindingsState((current) => {
      const next = typeof update === "function" ? update(current) : update;
      midiControlBindingsRef.current = next;
      return next;
    });
  }, []);
  const midiControlIssues = useMemo(() => {
    const combined: MidiControlIssue[] = [];
    const seen = new Set<string>();
    for (const issue of [...midiControlRustIssues, ...midiControlNativeIssues]) {
      const indexedRecord = issue.binding_index === undefined
        ? undefined
        : midiControlBindingsState[issue.binding_index];
      const indexedId = typeof indexedRecord === "object" && indexedRecord !== null &&
        "id" in indexedRecord && typeof indexedRecord.id === "string"
        ? indexedRecord.id
        : undefined;
      const bindingKey = issue.binding_id ?? indexedId;
      const key = `${issue.code}:${bindingKey ?? `#${issue.binding_index ?? "root"}`}`;
      if (seen.has(key)) continue;
      seen.add(key);
      combined.push(issue);
    }
    return combined;
  }, [midiControlBindingsState, midiControlNativeIssues, midiControlRustIssues]);
  const enqueueMidiControlApply = useCallback(<T,>(operation: () => Promise<T>): Promise<T> => {
    const pending = midiControlApplyQueueRef.current
      ? midiControlApplyQueueRef.current.then(operation)
      : operation();
    midiControlApplyQueueRef.current = pending.then(
      () => undefined,
      () => undefined,
    );
    return pending;
  }, []);
  const [tutorialState, setTutorialState] = useState<TutorialState>(DEFAULT_TUTORIAL_STATE);
  const [showMiniMap, setShowMiniMap] = useState(false);
  const [reactFlowInstance, setReactFlowInstance] = useState<ReactFlowInstance<Node<PatchNodeData>, Edge> | null>(null);
  const flowContainerRef = useRef<HTMLElement>(null);
  // Attached to the sidebar plugin search input; focusPluginSearch drives it
  // (never direct DOM queries).
  const pluginSearchInputRef = useRef<HTMLInputElement>(null);

  const [pluginDirs, setPluginDirs] = useState<string[]>(() => [
    ...DEFAULT_APP_SETTINGS.plugin_directories,
  ]);
  const [startWithWindows, setStartWithWindows] = useState(false);
  const [minimizeToTray, setMinimizeToTray] = useState(true);
  const [hardwareAcceleration, setHardwareAcceleration] = useState(true);
  const [matchDeviceSampleRateOnStartup, setMatchDeviceSampleRateOnStartup] = useState(true);
  const [uiScale, setUiScale] = useState(100);
  const [uiFontFamily, setUiFontFamily] = useState("");
  const [monoFontFamily, setMonoFontFamily] = useState("");
  const [fontSize, setFontSize] = useState<FontSizeSetting>("default");
  const [systemFonts, setSystemFonts] = useState<string[]>([]);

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
    quarantineRecords,
    pluginQuarantineReady,
    pluginRetryRevision,
    scanPlugins,
    togglePluginDisabled: handleTogglePluginDisabled,
    retryPluginLoad: handleRetryPluginLoad,
    recordPluginPreflightFailure,
  } = usePluginLibrary(pluginDirs, searchQuery, showToast);

  const isProActive = licenseInfo.is_pro;

  const {
    setNodes,
    onNodesChange,
    onEdgesChange,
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
    resetParamPages,
    attachPluginCallbacks,
    deleteGraphElementsWithHistory,
    commitGraphHistory,
    clearGraphHistory,
    canUndoGraph,
    canRedoGraph,
    undoGraph,
    redoGraph,
    capturePluginStates,
    onConnect,
    onReconnectStart,
    onReconnect,
    onReconnectEnd,
  } = useGraphEditor(showToast);
  const graphStructureRevision = useGraphStructureRevision();
  // Backend preset loads can publish native graph events before their invoke
  // resolves. This shared depth counter lets event handlers distinguish that
  // transition from ordinary graph applies, including overlapping loads.
  const presetLoadInProgressRef = useRef(0);

  const quarantineByPath = useMemo(() => new Map(
    quarantineRecords.map((record) => [pluginPathKey(record.path), record] as const),
  ), [quarantineRecords]);

  const applyPluginQuarantine = useCallback((
    flowNodes: Node<PatchNodeData>[],
    clearMissing: boolean,
  ): Node<PatchNodeData>[] => {
    let changed = false;
    const next = flowNodes.map((node) => {
      if (node.data.type !== "plugin" || !node.data.path) return node;
      const record = quarantineByPath.get(pluginPathKey(node.data.path));
      if (record) {
        const failure = pluginLoadFailureFromRecord(record);
        if (samePluginLoadFailure(node.data.pluginLoadFailure, failure)) return node;
        changed = true;
        return { ...node, data: { ...node.data, pluginLoadFailure: failure } };
      }
      if (!clearMissing || node.data.pluginLoadFailure == null) return node;
      changed = true;
      return {
        ...node,
        data: {
          ...node.data,
          pluginLoadFailure: undefined,
          ...(node.data.midiCapabilities?.status === "error"
            ? { midiCapabilities: { status: "pending" as const } }
            : {}),
        },
      };
    });
    return changed ? next : flowNodes;
  }, [quarantineByPath]);

  const lastPluginRetryRevisionRef = useRef(pluginRetryRevision);
  useEffect(() => {
    const clearMissing = lastPluginRetryRevisionRef.current !== pluginRetryRevision;
    lastPluginRetryRevisionRef.current = pluginRetryRevision;
    const current = getGraphNodes();
    const next = applyPluginQuarantine(current, clearMissing);
    if (next === current) return;
    setGraphNodes(next);
  }, [applyPluginQuarantine, graphStructureRevision, pluginRetryRevision]);

  const handlePluginApplyError = useCallback((info: IpcErrorInfo) => {
    recordPluginPreflightFailure(info);
    const failure = pluginLoadFailureFromError(info);
    const current = getGraphNodes();
    let changed = false;
    const next = current.map((node) => {
      if (node.data.type !== "plugin") return node;
      const matchesNode = info.node_id != null && node.id === info.node_id;
      const matchesPath = samePluginPath(info.path, node.data.path);
      if ((!matchesNode && !matchesPath) || samePluginLoadFailure(node.data.pluginLoadFailure, failure)) {
        return node;
      }
      changed = true;
      return { ...node, data: { ...node.data, pluginLoadFailure: failure } };
    });
    if (!changed) return;
    // Runtime status only: preserve every node, edge, state blob, and position.
    setGraphNodes(next);
  }, [recordPluginPreflightFailure]);

  const {
    deviceState,
    probedDeviceCapabilities,
    deviceCapabilities,
    deviceCatalog,
    voiceMeeterObservation,
    midiInputCatalog,
    midiControlDeviceStates,
    latencySamples,
    capabilityProbeTargetRef,
    setProbedDeviceCapabilities: setDeviceCapabilities,
  } = useEngineEvents({
    selectedDevice,
    settingsRef,
    setupInProgressRef,
    presetLoadInProgressRef,
    paramsDirtyRef,
    suppressParamDirtyRef,
    backgroundedRef: mainWindowBackgroundedRef,
    showToast,
  });

  useEffect(() => {
    let disposed = false;
    let stopControlState: (() => void) | undefined;
    let stopRuntimeControl: (() => void) | undefined;
    void listen<MidiControlStateEvent | EngineEvent>("midi-control-state", ({ payload: rawPayload }) => {
      if (disposed) return;
      const payload = unwrapEngineEventPayload<MidiControlStateEvent>(rawPayload);
      if (!payload) return;
      const nativeIssues: MidiControlIssue[] = [
        ...(Array.isArray(payload.issues) ? payload.issues : []),
        ...(Array.isArray(payload.bindings) ? payload.bindings.flatMap((binding) =>
          binding.error_code
            ? [{ code: binding.error_code, binding_id: binding.id }]
            : [],
        ) : []),
        ...(payload.error_code ? [{ code: payload.error_code }] : []),
      ];
      // Kind 25 is an authoritative latest-wins native snapshot. Replacing
      // this layer lets a clean table clear prior C++ guard failures without
      // erasing the richer Rust validation result for inert raw records.
      setMidiControlNativeIssues(nativeIssues);
    }).then((stop) => { stopControlState = stop; });
    void listen<MidiRuntimeControlEvent | MidiRuntimeControlBatchEvent | EngineEvent>("midi-runtime-control", ({ payload: rawPayload }) => {
      const payload = unwrapEngineEventPayload<MidiRuntimeControlEvent | MidiRuntimeControlBatchEvent>(rawPayload);
      if (disposed || !payload) return;
      const updates = "updates" in payload ? payload.updates : [payload];
      const byTarget = new Map(updates
        .filter((update) => update.action === "bypass" || update.action === "mute")
        .map((update) => [`${update.node_id}:${update.action}`, update]));
      if (byTarget.size === 0) return;
      setNodes((current) => current.map((node) => {
        const bypass = byTarget.get(`${node.id}:bypass`);
        const mute = byTarget.get(`${node.id}:mute`);
        if (!bypass && !mute) return node;
        const bypassed = bypass?.value ?? node.data.bypassed;
        const muted = mute?.value ?? node.data.muted;
        if (node.data.bypassed === bypassed && node.data.muted === muted) return node;
        return { ...node, data: { ...node.data, bypassed, muted } };
      }));
    }).then((stop) => { stopRuntimeControl = stop; });
    return () => {
      disposed = true;
      stopControlState?.();
      stopRuntimeControl?.();
    };
  }, [setNodes]);

  const sendMidiPanic = useCallback((target: {
    kind: "plugin" | "source" | "all";
    node_id?: string;
    identifier?: string;
  }) => {
    void invoke("midi_panic", { target }).then(
      () => showToast("midi panic sent", { type: "success" }),
      (error) => showToast(`midi panic failed: ${String(error).toLowerCase()}`, { type: "error" }),
    );
  }, [showToast]);

  const changeMidiBinding = useCallback((nodeId: string, requested: MidiBinding) => {
    const descriptor = midiInputCatalog.inputs.find((input) => input.identifier === requested.identifier);
    if (!descriptor) {
      showToast("choose a midi input from the current exact-id catalog", { type: "warning" });
      return;
    }
    const binding: MidiBinding = {
      identifier: descriptor.identifier,
      name: descriptor.name,
      protocol: descriptor.protocol,
    };
    const current = getGraphNodes();
    const target = current.find((node) => node.id === nodeId && node.data.type === "midi_input");
    if (!target || target.data.midi_binding?.identifier === binding.identifier) return;
    if (target.data.midi_binding?.identifier) {
      void invoke("midi_panic", {
        target: { kind: "source", node_id: nodeId, identifier: target.data.midi_binding.identifier },
      }).catch(() => {});
    }
    commitGraphHistory();
    const next = current.map((node) => node.id === nodeId
      ? {
          ...node,
          data: {
            ...node.data,
            midi_binding: binding,
            midiStatus: descriptor.available ? "opening" as const : "missing" as const,
            midiErrorCode: undefined,
          },
        }
      : node);
    setGraphNodes(next);
  }, [commitGraphHistory, midiInputCatalog.inputs, showToast]);

  const attachMidiRuntime = useCallback((flowNodes: Node<PatchNodeData>[]) => {
    let changed = false;
    const attached = flowNodes.map((node) => {
      if (node.data.type === "midi_input") {
        if (
          node.data.midiInputs === midiInputCatalog.inputs &&
          node.data.onMidiBindingChange === changeMidiBinding &&
          node.data.onMidiPanic === sendMidiPanic
        ) return node;
        changed = true;
        return {
          ...node,
          data: {
            ...node.data,
            midiInputs: midiInputCatalog.inputs,
            onMidiBindingChange: changeMidiBinding,
            onMidiPanic: sendMidiPanic,
          },
        };
      }
      if (node.data.type === "plugin" && node.data.onMidiPanic !== sendMidiPanic) {
        changed = true;
        return { ...node, data: { ...node.data, onMidiPanic: sendMidiPanic } };
      }
      return node;
    });
    return changed ? attached : flowNodes;
  }, [changeMidiBinding, midiInputCatalog.inputs, sendMidiPanic]);

  const needsMidiRuntimeAttachment = useMemo(() => getGraphNodes().some((node) =>
    node.data.type === "midi_input"
      ? node.data.midiInputs !== midiInputCatalog.inputs ||
        node.data.onMidiBindingChange !== changeMidiBinding ||
        node.data.onMidiPanic !== sendMidiPanic
      : node.data.type === "plugin" && node.data.onMidiPanic !== sendMidiPanic
  ), [changeMidiBinding, graphStructureRevision, midiInputCatalog.inputs, sendMidiPanic]);

  useEffect(() => {
    if (!needsMidiRuntimeAttachment) return;
    setNodes((current) => attachMidiRuntime(current));
  }, [attachMidiRuntime, needsMidiRuntimeAttachment, setNodes]);

  const {
    contextMenu,
    setContextMenu,
    handleEdgeContextMenu,
    handleNodeContextMenu,
    handlePaneContextMenu,
    handlePointerDownCapture,
    handleSidebarPluginContextMenu,
  } = useGraphContextMenu({ flowContainerRef, reactFlowInstance });

  const onEdgeContextMenu = useCallback<typeof handleEdgeContextMenu>((event, edge) => {
    const activeElement = document.activeElement;
    midiEdgeConfigReturnFocusRef.current =
      activeElement instanceof HTMLElement && activeElement !== document.body
        ? activeElement
        : null;
    handleEdgeContextMenu(event, edge);
  }, [handleEdgeContextMenu]);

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
    deleteGraphElementsWithHistory,
    onBeforeGraphMutation: commitGraphHistory,
    deviceCapabilities,
    deviceDriverName: deviceState.driver_name,
    selectedDevice,
    isProActive,
    settingsRef,
    showDialogAlert,
    showToast,
    openLicenseSettings,
  });

  const applyMidiControlBindings = useCallback(async (next: MidiControlBindingRecord[]) => {
    const presetGeneration = midiControlPresetGenerationRef.current;
    midiControlBindingsRef.current = next;
    setMidiControlBindings(next);
    setMidiControlRootIssue(undefined);
    const generation = ++midiControlValidationGenerationRef.current;
    try {
      const result = await enqueueMidiControlApply(() => {
        if (presetGeneration !== midiControlPresetGenerationRef.current) {
          return Promise.reject(new Error("MIDI mapping session changed"));
        }
        const { nodes, edges } = getGraphSnapshot();
        return invoke<MidiControlApplyResult>("set_midi_control_bindings", {
          bindings: next,
          graph: serializeGraphValue(
            nodes,
            edges,
            currentDeviceAffinityRef.current,
            next,
          ),
        });
      });
      if (presetGeneration === midiControlPresetGenerationRef.current) {
        // Native commands are serialized, so every success advances this
        // rollback point in the exact order the compiled table was published.
        midiControlNativeBaselineRef.current = { bindings: next };
      }
      if (generation === midiControlValidationGenerationRef.current) {
        setMidiControlRustIssues(Array.isArray(result?.issues) ? result.issues : []);
      }
      return result;
    } catch (error) {
      const currentPreset = presetGeneration === midiControlPresetGenerationRef.current;
      if (currentPreset && generation === midiControlValidationGenerationRef.current) {
        const baseline = midiControlNativeBaselineRef.current;
        midiControlBindingsRef.current = baseline.bindings;
        setMidiControlBindings(baseline.bindings);
        setMidiControlRootIssue(baseline.rootIssue);
        setMidiControlRustIssues([{ code: "BIND_INVALID_RECORD", message: String(error) }]);
      }
      if (currentPreset) {
        showToast(`MIDI mappings could not be applied: ${String(error).toLowerCase()}`, { type: "error" });
      }
      throw error;
    }
  }, [currentDeviceAffinityRef, enqueueMidiControlApply, setMidiControlBindings, showToast]);

  const validateMidiControlBindingsForGraph = useCallback(async () => {
    const presetGeneration = midiControlPresetGenerationRef.current;
    const bindings = midiControlBindingsRef.current;
    const generation = ++midiControlValidationGenerationRef.current;
    try {
      const result = await enqueueMidiControlApply(() => {
        if (presetGeneration !== midiControlPresetGenerationRef.current) {
          return Promise.reject(new Error("MIDI mapping session changed"));
        }
        const { nodes, edges } = getGraphSnapshot();
        return invoke<MidiControlApplyResult>("set_midi_control_bindings", {
          bindings,
          graph: serializeGraphValue(
            nodes,
            edges,
            currentDeviceAffinityRef.current,
            bindings,
          ),
        });
      });
      if (presetGeneration === midiControlPresetGenerationRef.current) {
        midiControlNativeBaselineRef.current = { bindings };
      }
      if (generation === midiControlValidationGenerationRef.current) {
        setMidiControlRustIssues(Array.isArray(result?.issues) ? result.issues : []);
      }
    } catch (error) {
      const currentPreset = presetGeneration === midiControlPresetGenerationRef.current;
      if (currentPreset && generation === midiControlValidationGenerationRef.current) {
        setMidiControlRustIssues([{ code: "BIND_INVALID_RECORD", message: String(error) }]);
      }
      if (currentPreset) {
        showToast(`MIDI mappings could not be validated: ${String(error).toLowerCase()}`, { type: "error" });
      }
    }
  }, [currentDeviceAffinityRef, enqueueMidiControlApply, showToast]);

  const graphSig = useMemo(() => {
    const { nodes, edges } = getGraphSnapshot();
    return graphSignature(nodes, edges, currentDeviceAffinity);
  }, [currentDeviceAffinity, graphStructureRevision]);

  const {
    resetStartupPolicy,
    markStartupPolicyComplete,
    resetAppliedSession,
    recordManualDeviceApply,
    recordPresetSessionApplied,
    beginPresetSessionTransition,
    requestSessionSync,
  } = useAudioSessionSync({
    engineRunning,
    hasInvalidBindings,
    graphSignatureValue: graphSig,
    deviceCapabilities,
    voiceMeeterObservation,
    matchDeviceSampleRateOnStartup,
    setMatchDeviceSampleRateOnStartup,
    currentDeviceAffinityRef,
    midiControlBindingsRef,
    settingsRef,
    presetLoadInProgressRef,
    pluginQuarantineReady,
    pluginRetryRevision,
    onPluginApplyError: handlePluginApplyError,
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
      // Always carry the keybinding map: the backend's patch semantics make
      // the submitted map replace (or with `{}` reset) the persisted one, so
      // unrelated saves must echo the current map to keep it intact.
      keybindings: patch.keybindings ?? prev.keybindings,
    };
    try {
      const saved = await invoke<AppSettings>("update_settings", { next });
      settingsRef.current = saved;
      // Backend-echoed keybindings are authoritative: re-hydrate runtime
      // overrides so the matcher/menu hints never go stale after any save.
      setGraphShortcutOverrides(hydrateGraphShortcutOverrides(saved.keybindings, shortcutPlatform));
      // Keep UI in sync with server-side clamp/normalize.
      if (saved.audio_device?.display_name) setSelectedDevice(saved.audio_device.display_name);
      setUiScale(saved.preferences.ui_scale);
      setStartWithWindows(saved.preferences.start_with_windows);
      setMinimizeToTray(saved.preferences.minimize_to_system_tray);
      setHardwareAcceleration(saved.preferences.hardware_acceleration);
      setMatchDeviceSampleRateOnStartup(saved.preferences.match_device_sample_rate_on_startup !== false);
      setUiFontFamily(saved.preferences.font_family_ui ?? "");
      setMonoFontFamily(saved.preferences.font_family_mono ?? "");
      setFontSize(saved.preferences.font_size ?? "default");
      setPluginDirs(saved.plugin_directories);
      setTutorialState(saved.tutorial ?? DEFAULT_TUTORIAL_STATE);
      return saved;
    } catch (e) {
      console.error("Failed to persist settings:", e);
      showToast("failed to save settings: " + String(e).toLowerCase(), { type: "error" });
    }
  }, [showToast, setTutorialState, shortcutPlatform]);

  /** Persist a tutorial-state patch through the settings pipeline. */
  const persistTutorial = useCallback((patch: Partial<TutorialState>) => {
    const next = { ...tutorialState, ...patch };
    setTutorialState(next);
    void persistSettings({ tutorial: next });
  }, [tutorialState, persistSettings]);

  // ─── Tutorial bridge: route effect, Esc, persistence, pan/zoom locks ──
  const tutorial = useTutorialBridge({
    tutorialSettings: tutorialState,
    persistTutorial,
    portConfigOpen: portConfigNodeId !== null,
    settingsOpen,
    contextMenuOpen: contextMenu !== null,
    setupWizardOpen: showSetupWizard === true,
  });

  const handleSavePortConfig = useCallback((nodeId: string, binding: DeviceBinding) => {
    // Single stereo/mono port per side — the handle id is always "out-stereo" (input node) or "in-stereo" (output node).
    const configuredNode = getGraphNodes().find((node) => node.id === nodeId);
    if (!configuredNode) return;
    // Port binding is a persisted graph edit: one history entry, committed
    // after the target is located and before any node/edge mutation.
    commitGraphHistory();
    const activeHandle = configuredNode.data.type === "input" ? "out-stereo" : "in-stereo";
    const activeHandles = new Set<string>([activeHandle]);

    setGraphState((current) => ({
      nodes: current.nodes.map((node) => {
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
      }),
      // Remove any edges that were connected to handles that are no longer active on the node.
      edges: current.edges.filter((edge) => {
        if (edge.source === nodeId) {
          return activeHandles.has(edge.sourceHandle ?? "");
        }
        if (edge.target === nodeId) {
          return activeHandles.has(edge.targetHandle ?? "");
        }
        return true;
      }),
    }));

    setPortConfigNodeId(null);
    if (configuredNode.data.type === "input" || configuredNode.data.type === "output") {
      tutorial.notifyPortSaved(configuredNode.data.type, binding.channels.length);
    }
  }, [tutorial, commitGraphHistory]);

  const configNode = useMemo(() => {
    return getGraphNodes().find((node) => node.id === portConfigNodeId);
  }, [graphStructureRevision, portConfigNodeId]);

  const configChannelNames = useMemo(() => {
    if (!configNode) return [];
    const names = configNode.data.type === "input"
      ? deviceCapabilities?.input_channel_names
      : deviceCapabilities?.output_channel_names;
    if (names && names.length > 0) return names;
    const highestBound = Math.max(
      1,
      ...getGraphNodes()
        .filter((node) => node.data.type === configNode.data.type)
        .flatMap((node) => nodeBinding(node)?.channels ?? []),
    );
    return genericChannelNames(highestBound + 1, configNode.data.type === "input" ? "input" : "output");
  }, [configNode, deviceCapabilities, graphStructureRevision]);

  const occupiedOutputChannels = useMemo(() => new Set(
    getGraphNodes()
      .filter((node) => node.data.type === "output" && node.id !== configNode?.id)
      .flatMap((node) => nodeBinding(node)?.channels ?? []),
  ), [configNode?.id, graphStructureRevision]);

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

  const handleUiFontFamilyChange = useCallback((family: string) => {
    setUiFontFamily(family);
    void persistSettings({ preferences: { font_family_ui: family } });
  }, [persistSettings]);

  const handleMonoFontFamilyChange = useCallback((family: string) => {
    setMonoFontFamily(family);
    void persistSettings({ preferences: { font_family_mono: family } });
  }, [persistSettings]);

  const handleFontSizeChange = useCallback((size: FontSizeSetting) => {
    setFontSize(size);
    void persistSettings({ preferences: { font_size: size } });
  }, [persistSettings]);

  const handleResetFontSettings = useCallback(() => {
    setUiFontFamily("");
    setMonoFontFamily("");
    setFontSize("default");
    void persistSettings({
      preferences: {
        font_family_ui: "",
        font_family_mono: "",
        font_size: "default",
      },
    });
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
          setGraphShortcutOverrides(hydrateGraphShortcutOverrides(settings.keybindings, shortcutPlatform));
          setTutorialState(settings.tutorial ?? DEFAULT_TUTORIAL_STATE);
          const savedDevice = (settings.audio_device?.display_name ?? "").trim();
          if (savedDevice) setSelectedDevice(savedDevice);
          const prefs = settings.preferences ?? DEFAULT_APP_SETTINGS.preferences;
          setUiScale(Math.min(150, Math.max(75, Math.round(Number(prefs.ui_scale) || 100))));
          setStartWithWindows(!!prefs.start_with_windows);
          setMinimizeToTray(prefs.minimize_to_system_tray !== false);
          setHardwareAcceleration(prefs.hardware_acceleration !== false);
          setMatchDeviceSampleRateOnStartup(prefs.match_device_sample_rate_on_startup !== false);
          setUiFontFamily(prefs.font_family_ui ?? "");
          setMonoFontFamily(prefs.font_family_mono ?? "");
          setFontSize(prefs.font_size ?? "default");
          // Installed system fonts for the font customization UI. Best-effort:
          // outside Tauri (or on failure) the list simply stays empty.
          invoke<string[]>("list_system_fonts").then(setSystemFonts).catch(() => {});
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

  // Memoized because callbacks handed to memoized children (Sidebar's engine
  // toggle) depend on it; a fresh function each render would reopen those
  // subtrees on every node-drag pointer move.
  const runCommand = useCallback(async (fn: () => Promise<unknown>) => {
    try {
      await fn();
    } catch (e) {
      showToast(String(e).toLowerCase(), { type: "error" });
    }
  }, [showToast]);

  const handleToggleEngine = useCallback(() => runCommand(async () => {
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
  }), [
    deviceState.status,
    engineRunning,
    hasInvalidBindings,
    resetAppliedSession,
    runCommand,
    setEngineRunning,
    showToast,
  ]);

  const addPluginByPath = useCallback(async (name: string, path: string, customPosition?: FlowPosition) => {
    const current = getGraphNodes();
    if (
      !isProActive
      && current.filter((node) => node.data.type === "plugin").length >= FREE_TIER_VST3_NODE_LIMIT
    ) {
      await showDialogAlert({
        title: "system // limit",
        message: `free tier is limited to ${FREE_TIER_VST3_NODE_LIMIT} vst3 nodes. unlock pro in settings to add unlimited nodes`,
        confirmLabel: "ok"
      });
      setSettingsOpen(true);
      return;
    }
    const id = createPluginNodeId();
    const defaultPosition = (nds: Node<PatchNodeData>[]) => ({
      x: 380,
      y: 140 + nds.filter((node) => node.data.type === "plugin").length * 120
    });
    const pluginNode: Node<PatchNodeData> = {
      id,
      type: "patch",
      position: customPosition ?? defaultPosition(current),
      draggable: true,
      deletable: true,
      data: {
        label: name,
        pluginLabel: name,
        type: "plugin",
        path,
        channels: 2,
        bypassed: false,
        muted: false,
        midiCapabilities: { status: "pending" },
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
    };
    // One history entry per add; publish synchronously so rapid commands see
    // the freshest graph.
    setPluginParamCatalogPending(id);
    commitGraphHistory();
    const next = [...current, pluginNode];
    setGraphNodes(next);
    tutorial.notifyPluginAdded(id);
  }, [isProActive, toggleBypass, deletePlugin, openEditor, closeEditor, toggleCollapse, pageChange, toggleConfigure, updateParamGrid, addParamPage, handleSetParam, renameNode, commitGraphHistory, showDialogAlert, tutorial]);

  const addMidiInputNode = useCallback((position: FlowPosition) => {
    const descriptor = midiInputCatalog.inputs.find((input) => input.available) ?? midiInputCatalog.inputs[0];
    if (!descriptor) {
      showToast("no midi inputs are currently available", { type: "warning" });
      return;
    }
    const id = createMidiNodeId();
    const current = getGraphNodes();
    const node: Node<PatchNodeData> = {
      id,
      type: "patch",
      position,
      draggable: true,
      deletable: true,
      data: {
        label: "MIDI Input",
        type: "midi_input",
        channels: 0,
        midi_binding: {
          identifier: descriptor.identifier,
          name: descriptor.name,
          protocol: descriptor.protocol,
        },
        midiInputs: midiInputCatalog.inputs,
        midiStatus: descriptor.available ? "opening" : "missing",
        midiActivity: { recent_message_count: 0, last_event_age_ms: null, overflow_count: 0 },
        onRename: renameNode,
        onMidiBindingChange: changeMidiBinding,
        onMidiPanic: sendMidiPanic,
      },
    };
    commitGraphHistory();
    const next = [...current, node];
    setGraphNodes(next);
  }, [changeMidiBinding, commitGraphHistory, midiInputCatalog.inputs, renameNode, sendMidiPanic, showToast]);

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
    (flowNodes: Node<PatchNodeData>[]) => applyPluginQuarantine(
      attachMidiRuntime(withLiveDriverName(attachPluginCallbacks(flowNodes))),
      false,
    ),
    [applyPluginQuarantine, attachMidiRuntime, attachPluginCallbacks, withLiveDriverName],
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
    guardUnsavedChanges,
  } = usePresets({
    engineRunning: engineRunning && pluginQuarantineReady,
    isProActive,
    settingsRef,
    presetLoadInProgressRef,
    midiControlBindings: midiControlBindingsState,
    midiControlRootIssue,
    setMidiControlBindings,
    setMidiControlRootIssue,
    currentDeviceAffinity,
    prepareLoadedNodes,
    recordPresetSessionApplied,
    beginPresetSessionTransition,
    requestSessionSync,
    onPluginApplyError: handlePluginApplyError,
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

  useEffect(() => {
    // Preset load/blank/rollback installs a new native authority. Invalidate
    // queued work from the prior session and seed rollback from the installed
    // preset before its post-load validation is enqueued below.
    midiControlPresetGenerationRef.current += 1;
    midiControlValidationGenerationRef.current += 1;
    midiControlNativeBaselineRef.current = {
      bindings: midiControlBindingsRef.current,
      rootIssue: midiControlRootIssue,
    };
    setMidiControlRustIssues([]);
    setMidiControlNativeIssues([]);
    // Root-issue edits within a preset are part of the queued transaction;
    // only a preset lifecycle epoch establishes a new external baseline.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [presetLoadedEpoch]);

  useEffect(() => {
    if (presetLoadedEpoch === 0 || midiControlRootIssue) return;
    // load_preset and routing edits publish only valid compiled rows. Re-run
    // the public validator so preserved invalid rows and newly stale targets
    // retain their stable BIND_* issues without treating this as a user edit.
    void validateMidiControlBindingsForGraph();
  }, [graphSig, midiControlRootIssue, presetLoadedEpoch, validateMidiControlBindingsForGraph]);

  const midiControlTargetOptions = useMemo(
    () => collectMidiControlTargets(getGraphNodes()),
    // Opening Settings is a deliberate refresh point for the external
    // parameter-catalog store, whose descriptor updates do not mutate nodes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [graphStructureRevision, pluginParamCatalogRevision, settingsOpen, presetLoadedEpoch],
  );
  const openMidiControlSettings = useCallback((focusBindingId?: string) => {
    setMidiControlFocusBindingId(focusBindingId);
    setActiveTab("midi");
    setSettingsOpen(true);
  }, []);

  const midiLearnAvailableSources = useMemo(
    () => midiInputCatalog.inputs
      .filter((input) => input.available)
      .map((input) => ({ identifier: input.identifier, name: input.name })),
    [midiInputCatalog.inputs],
  );

  /**
   * Routed MIDI source identifiers whose array identity survives a node drag.
   * `nodes` is replaced on every pointer move, but the bindings this derives
   * from are not — and the identity feeds the learn session's native listener
   * subscriptions.
   */
  const midiLearnRoutedSources = useShallowStableArray(useMemo(
    () => getGraphNodes().flatMap((node) =>
      node.data.type === "midi_input" && node.data.midi_binding?.identifier
        ? [node.data.midi_binding.identifier]
        : [],
    ),
    [graphStructureRevision],
  ));

  const confirmMidiControlConflicts = useCallback((message: string) => showDialogConfirm({
    title: "system // MIDI mapping conflict",
    message,
    confirmLabel: "replace mappings",
    cancelLabel: "cancel",
    danger: true,
  }), [showDialogConfirm]);
  const midiLearn = useMidiLearnSession({
    bindings: midiControlBindingsState,
    targetOptions: midiControlTargetOptions,
    selectedPreset,
    applyBindings: applyMidiControlBindings,
    confirmConflicts: confirmMidiControlConflicts,
    openMidiSettings: openMidiControlSettings,
    availableSources: midiLearnAvailableSources,
    routedSourceIdentifiers: midiLearnRoutedSources,
    isBackgrounded: mainWindowBackgrounded,
  });

  const tutorialStatus = tutorial.state.status;
  const tutorialStep = tutorial.state.step;
  const userMovedCamera = useGraphViewport({
    flowContainerRef,
    reactFlowInstance,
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

  // Preset load/clear is a history boundary: both undo and redo stacks reset
  // whenever presetLoadedEpoch advances (initial epoch 0 is skipped).
  const lastPresetEpochRef = useRef(presetLoadedEpoch);
  useEffect(() => {
    if (lastPresetEpochRef.current === presetLoadedEpoch) return;
    lastPresetEpochRef.current = presetLoadedEpoch;
    if (presetLoadedEpoch > 0) {
      clearGraphHistory();
    }
  }, [clearGraphHistory, presetLoadedEpoch]);

  // App capabilities shared by keyboard commands and context-menu actions.
  const focusPluginSearch = useCallback(() => {
    pluginSearchInputRef.current?.focus();
    pluginSearchInputRef.current?.select();
  }, []);

  const openSettings = useCallback(() => {
    setActiveTab("preferences");
    setSettingsOpen(true);
  }, []);

  const fitView = useCallback(() => {
    userMovedCamera.current = true;
    reactFlowInstance?.fitView({ duration: 200 });
  }, [reactFlowInstance]);

  const resetZoom = useCallback(() => {
    userMovedCamera.current = true;
    // zoomTo keeps the current viewport center while restoring zoom 1.
    void reactFlowInstance?.zoomTo(1);
  }, [reactFlowInstance]);

  const toggleMiniMap = useCallback(() => {
    setShowMiniMap((visible) => !visible);
  }, []);

  const handleUserCameraChange = useCallback(() => {
    userMovedCamera.current = true;
  }, []);

  const handleNodeDragStart = useCallback(() => {
    userMovedCamera.current = true;
    commitGraphHistory();
  }, [commitGraphHistory]);

  const clearGraph = useCallback(async () => {
    const nodes = getGraphNodes();
    const extraIoNodes =
      Math.max(0, nodes.filter((node) => node.data.type === "input").length - 1) +
      Math.max(0, nodes.filter((node) => node.data.type === "output").length - 1);
    const confirmed = await showDialogConfirm({
      title: "system // warning",
      message: extraIoNodes > 0
        ? `are you sure you want to clear the routing graph? this will delete all plugin instances and connections, and remove ${extraIoNodes} extra device i/o node${extraIoNodes === 1 ? "" : "s"} — one input and one output are kept.`
        : "are you sure you want to clear the routing graph? this will delete all plugin instances and connections.",
      confirmLabel: "clear graph",
      cancelLabel: "cancel",
      danger: true,
    });
    if (confirmed) {
      // Latest semantics: confirmation may stay open while the graph changes.
      // The clear operation itself therefore re-reads the store.
      clearCanvasToBlank();
    }
  }, [showDialogConfirm, clearCanvasToBlank]);

  const graphCommands = useGraphCommands({
    capturePluginStates,
    deleteGraphElementsWithHistory,
    commitGraphHistory,
    canUndoGraph,
    canRedoGraph,
    undoGraph,
    redoGraph,
    libraryPlugins,
    disabledPlugins,
    isProActive,
    showDialogAlert,
    openLicenseSettings,
    showToast,
    reactFlowInstance,
    savePreset,
    fitView,
    resetZoom,
    toggleMiniMap,
    focusPluginSearch,
    openSettings,
    addIoNode,
    toggleTheme,
    clearGraph,
    openEditor,
    closeEditor,
    pageChange,
  });

  // Platform-formatted shortcut hints shared by context menus and the keymap.
  // Derived from the effective (overridden) table so rebinds are reflected
  // in every menu without duplicating keymap resolution elsewhere.
  const shortcutHints = useMemo(() => {
    const hints = {} as Record<GraphCommandId, string[]>;
    for (const commandId of GRAPH_COMMAND_IDS) {
      hints[commandId] = formatGraphShortcut(commandId, shortcutPlatform, graphShortcutBindings);
    }
    return hints;
  }, [shortcutPlatform, graphShortcutBindings]);

  // Shortcuts are suppressed while any blocking surface owns the UI: settings,
  // context menu, port config, setup wizard/intro, recovery, active tutorial.
  // (Open app dialogs are additionally checked at keypress time via
  // [role="dialog"].)
  const shortcutsSuppressed =
    midiLearn.active ||
    settingsOpen ||
    contextMenu !== null ||
    portConfigNodeId !== null ||
    midiEdgeConfigId !== null ||
    showSetupWizard === true ||
    showSetupIntro ||
    startupStatus?.recovery_mode === true ||
    tutorial.state.status === "active";

  const executeGraphCommand = useCallback((command: GraphCommandId) => {
    graphCommands.commands[command]();
  }, [graphCommands]);

  /** Rebind/clear one command from the settings UI: diff the emitted full
   * effective map into sparse overrides, apply them optimistically, then
   * adopt the backend's authoritative echo after the save (reverting to the
   * persisted map when the save fails). */
  const handleGraphShortcutsChange = useCallback(async (
    _commandId: GraphCommandId,
    nextBindings: GraphShortcutMap,
  ) => {
    const nextOverrides = effectiveMapToOverrides(nextBindings, shortcutPlatform);
    // Optimistic: the matcher and menu hints switch immediately.
    setGraphShortcutOverrides(nextOverrides);
    const saved = await persistSettings({
      keybindings: overridesToPersisted(nextOverrides, shortcutPlatform),
    });
    if (!saved) {
      // Failed save: the persisted map is still authoritative.
      setGraphShortcutOverrides(hydrateGraphShortcutOverrides(settingsRef.current.keybindings, shortcutPlatform));
    }
  }, [persistSettings, shortcutPlatform]);

  /** Reset every command to its default: clear runtime state immediately and
   * persist an explicit empty map (backend resets all overrides). */
  const handleGraphShortcutsResetAll = useCallback(async () => {
    setGraphShortcutOverrides({});
    const saved = await persistSettings({ keybindings: {} });
    if (!saved) {
      setGraphShortcutOverrides(hydrateGraphShortcutOverrides(settingsRef.current.keybindings, shortcutPlatform));
    }
  }, [persistSettings, shortcutPlatform]);

  useGraphShortcuts({
    execute: executeGraphCommand,
    suppressed: shortcutsSuppressed,
    platform: shortcutPlatform,
    bindings: graphShortcutBindings,
  });

  /**
   * Context-menu copy/cut/duplicate target resolution: when the right-clicked
   * node is part of the current multi-selection, run the command on the whole
   * selection (no explicit IDs, so the existing selection path applies); a
   * right-click on an unselected node keeps targeting just that node.
   */
  const contextNodeIsSelected = useCallback(
    (id: string) => getGraphNodes().some((node) => node.id === id && node.selected === true),
    [],
  );

  const configuredMidiEdge = useMemo(() => {
    if (!midiEdgeConfigId) return null;
    return getGraphSnapshot().edges.find((edge) => edge.id === midiEdgeConfigId) ?? null;
  }, [graphStructureRevision, midiEdgeConfigId]);

  useEffect(() => {
    if (midiEdgeConfigId && !configuredMidiEdge) {
      setMidiEdgeConfigId(null);
    }
  }, [configuredMidiEdge, midiEdgeConfigId]);

  const saveMidiEdgeFilter = useCallback((filter?: MidiChannelFilter) => {
    if (!midiEdgeConfigId) return;
    const snapshot = getGraphSnapshot();
    const target = snapshot.edges.find((edge) => edge.id === midiEdgeConfigId);
    if (!target || (target.data as GraphEdgeData | undefined)?.kind !== "midi") {
      setMidiEdgeConfigId(null);
      return;
    }
    void invoke("midi_panic", { target: { kind: "plugin", node_id: target.target } }).catch(() => {});
    commitGraphHistory();
    const next = snapshot.edges.map((edge) => edge.id === midiEdgeConfigId
      ? {
          ...edge,
          data: { kind: "midi" as const, ...(filter ? { filter } : {}) },
          ...midiEdgePresentation(filter),
        }
      : edge);
    setGraphEdges(next);
    setMidiEdgeConfigId(null);
  }, [commitGraphHistory, midiEdgeConfigId]);

  const contextMenuItems = useContextMenuItems({
    contextMenu,
    filteredPlugins,
    isProActive,
    selectedPreset,
    showMiniMap,
    reactFlowInstance,
    setSettingsOpen,
    setActiveTab,
    setPortConfigNodeId,
    showDialogConfirm,
    showToast,
    hints: shortcutHints,
    hasInMemoryClipboard: graphCommands.hasInMemoryClipboard,
    actions: {
      closeEditor,
      openEditor,
      toggleConfigure,
      resetParamPages,
      toggleBypass,
      deletePlugin,
      deleteIoNode,
      addIoNode,
      addMidiInput: addMidiInputNode,
      addPluginByPath,
      togglePluginDisabled: handleTogglePluginDisabled,
      retryPluginLoad: handleRetryPluginLoad,
      fitView: graphCommands.commands["fit-view"],
      resetZoom: graphCommands.commands["reset-zoom"],
      toggleMiniMap: graphCommands.commands["toggle-minimap"],
      clearGraph: graphCommands.commands["clear-graph"],
      savePreset,
      savePresetAs,
      cutNode: (id) => { void graphCommands.actions.cutNodes(contextNodeIsSelected(id) ? undefined : [id]); },
      copyNode: (id) => { void graphCommands.actions.copyNodes(contextNodeIsSelected(id) ? undefined : [id]); },
      duplicateNode: (id) => { void graphCommands.actions.duplicateNodes(contextNodeIsSelected(id) ? undefined : [id]); },
      deleteEdge: (id) => { void graphCommands.actions.deleteEdge(id); },
      pasteAt: (position) => { void graphCommands.actions.pasteAt(position); },
      configureMidiEdge: setMidiEdgeConfigId,
      sendMidiPanic,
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

  // Chrome callbacks are hoisted out of the JSX so the memoized Header and
  // StatusBar see stable props. Inline arrows here would hand them a fresh
  // identity on every node-drag pointer move and undo the memo.
  const openSettingsDialog = useCallback(() => { setSettingsOpen(true); }, []);

  const openSaveMenu = useCallback((anchor: { x: number; y: number }) => {
    setContextMenu((current) =>
      current?.type === "preset-save" ? null : { type: "preset-save", ...anchor });
  }, [setContextMenu]);

  const handleMinimizeToTray = useCallback(() => {
    void invoke<void>("hide_main_to_tray").catch((error) => {
      console.error("Failed to hide main window to tray:", error);
    });
  }, []);

  const minimizeWindow = useCallback(() => appWindow.minimize(), [appWindow]);
  const toggleMaximizeWindow = useCallback(() => appWindow.toggleMaximize(), [appWindow]);
  const closeWindow = useCallback(async () => {
    if (!(await guardUnsavedChanges("closing"))) return;
    await appWindow.close();
  }, [appWindow, guardUnsavedChanges]);

  const openUpdates = useCallback(() => {
    setActiveTab("about");
    setSettingsOpen(true);
  }, []);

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
        onOpenSaveMenu={openSaveMenu}
        saveMenuOpen={contextMenu?.type === "preset-save"}
        onRenamePreset={renamePreset}
        onDeletePreset={deletePreset}
        onToggleTheme={toggleTheme}
        onOpenSettings={openSettingsDialog}
        onMinimizeToTray={handleMinimizeToTray}
        onMinimize={minimizeWindow}
        onToggleMaximize={toggleMaximizeWindow}
        onClose={closeWindow}
      />
      <div className="flex min-h-0 flex-1">
        <Sidebar
          statusRunning={statusRunning}
          pluginLatencyMs={pluginLatencyMs}
          hardwareLatencyMs={hardwareLatencyMs}
          totalLatencyMs={totalLatencyMs}
          searchQuery={searchQuery}
          onSearchQueryChange={setSearchQuery}
          searchInputRef={pluginSearchInputRef}
          filteredPlugins={filteredPlugins}
          onAddPluginByPath={addPluginByPath}
          onToggleEngine={handleToggleEngine}
          startDisabled={!statusRunning && hasInvalidBindings}
          isScanning={isScanning}
          onRefreshPlugins={scanPlugins}
          inputGain={inputGain}
          outputGain={outputGain}
          onGainChange={handleGainChange}
          isBackgrounded={mainWindowBackgrounded}
          onPluginContextMenu={handleSidebarPluginContextMenu}
        />

        <GraphCanvas
          flowContainerRef={flowContainerRef}
          graphAnimationsEnabled={hardwareAcceleration && !mainWindowBackgrounded}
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
          onToggleMiniMap={toggleMiniMap}
          onConfigureIoNode={setPortConfigNodeId}
          onUserCameraChange={handleUserCameraChange}
          onNodeDragStart={handleNodeDragStart}
          midiLearnActive={midiLearn.active}
        />
      </div>

      <StatusBar
        deviceState={deviceState}
        statusRunning={statusRunning}
        totalLatencyMs={totalLatencyMs}
        totalLatencySamples={totalLatencySamples}
        pluginLatencyMs={pluginLatencyMs}
        hardwareLatencyMs={hardwareLatencyMs}
        onOpenSettings={openSettingsDialog}
        updateVersion={updateUi.phase === "available" && updateUi.dismissed ? updateUi.version : undefined}
        onOpenUpdates={openUpdates}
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
          currentDeviceAffinity={currentDeviceAffinity}
          midiControlBindings={midiControlBindingsState}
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
          currentDeviceAffinity={currentDeviceAffinity}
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
          systemFonts={systemFonts}
          uiFontFamily={uiFontFamily}
          monoFontFamily={monoFontFamily}
          fontSize={fontSize}
          onUiFontFamilyChange={handleUiFontFamilyChange}
          onMonoFontFamilyChange={handleMonoFontFamilyChange}
          onFontSizeChange={handleFontSizeChange}
          onResetFontSettings={handleResetFontSettings}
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
          graphShortcutBindings={graphShortcutBindings}
          graphShortcutDefaults={graphShortcutDefaults}
          graphShortcutPlatform={shortcutPlatform}
          onGraphShortcutsChange={handleGraphShortcutsChange}
          onGraphShortcutsResetAll={handleGraphShortcutsResetAll}
          midiControlBindings={midiControlBindingsState}
          midiControlIssues={midiControlIssues}
          midiControlRootIssue={midiControlRootIssue}
          midiInputCatalog={midiInputCatalog}
          midiControlDeviceStates={midiControlDeviceStates}
          midiControlFocusBindingId={midiControlFocusBindingId}
          onMidiControlBindingsChange={applyMidiControlBindings}
          onMidiControlLearn={(origin) => {
            setSettingsOpen(false);
            setMidiControlFocusBindingId(undefined);
            midiLearn.startSelectingTarget(origin);
          }}
          onMidiControlRelearn={(binding: MidiControlBinding, targetLabel, origin) => {
            setSettingsOpen(false);
            setMidiControlFocusBindingId(undefined);
            midiLearn.startRelearn(binding, targetLabel, origin);
          }}
          onMidiControlConfirm={(message) => showDialogConfirm({
            title: "system // MIDI mappings",
            message,
            confirmLabel: "confirm",
            cancelLabel: "cancel",
            danger: true,
          })}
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

      {configuredMidiEdge && (
        <MidiEdgeConfigDialog
          filter={(configuredMidiEdge.data as GraphEdgeData | undefined)?.kind === "midi"
            ? (configuredMidiEdge.data as Extract<GraphEdgeData, { kind: "midi" }>).filter
            : undefined}
          returnFocusTo={midiEdgeConfigReturnFocusRef.current}
          onClose={() => setMidiEdgeConfigId(null)}
          onSave={saveMidiEdgeFilter}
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
      <LearnMode />
    </main>
  );
}


export default App;
