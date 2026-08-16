import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type SetStateAction,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Edge, Node } from "@xyflow/react";
import type { ChoiceDialogOptions, DialogOptions } from "../../components/AppDialog";
import type { ToastOptions } from "../../components/AppToast";
import type { IpcErrorInfo } from "../../audio/deviceCatalog";
import { FREE_TIER_PRESET_UPSELL_MESSAGE } from "../../constants";
import { meterStore } from "../../stores/meterStore";
import {
  getGraphSnapshot,
  setGraphState,
} from "../../stores/graphStore";
import { getPluginParamCatalogParams } from "../../stores/pluginParamCatalogStore";
import type {
  AppSettings,
  DeviceAffinity,
  MidiControlBindingRecord,
  MidiControlIssue,
  PatchNodeData,
} from "../../types";
import { MAX_PARAM_PAGES } from "../../types";
import {
  graphToFlow,
  inspectParamPageOverflow,
  normalizeParamPages,
  presetFingerprint,
  serializeGraph,
  type ParamPageOverflowReport,
} from "../../utils/graphUtils";
import {
  flushStagedPresetParamRequests,
  getPluginParamApplyEpoch,
  resetPluginParamRequestState,
  stagePresetParamRequests,
} from "../pluginParamRequests";
import { suggestPresetName } from "../graphModel";
import type { FlowPosition } from "../types";
import type { PresetDirtyRefs } from "./useParameterControls";

type ShowToast = (message: string, options?: ToastOptions) => void;
type ShowAlert = (options: DialogOptions | string) => Promise<void>;
type ShowConfirm = (options: DialogOptions | string) => Promise<boolean>;
type ShowPrompt = (options: DialogOptions | string) => Promise<string | null>;
type ShowChoice = (
  options: ChoiceDialogOptions | string,
) => Promise<"confirm" | "secondary" | "cancel">;

const MAX_UINT64 = 18446744073709551615n;

export interface PresetLoadResult {
  graph: string;
  apply_error?: IpcErrorInfo | null;
  session_applied?: boolean;
}

interface PresetLoadPreview {
  name: string;
  graph: string;
  request_token: string;
}

type PresetMigrationState = {
  presetName: string;
  report: ParamPageOverflowReport;
} | null;

type PresetCanvasSnapshot = {
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
  midiControlBindings: MidiControlBindingRecord[];
  midiControlRootIssue?: MidiControlIssue;
  selectedPreset: string;
  baselineFingerprint: string | null;
  paramsDirty: boolean;
  migrationReport: PresetMigrationState;
};

type ActivePresetLoad = {
  token: string;
  name: string;
  rollback: PresetCanvasSnapshot;
  previewGraph?: string;
  restoredNodes?: Node<PatchNodeData>[];
  restoredEdges?: Edge[];
  restoredMidiControlBindings?: MidiControlBindingRecord[];
  restoredMidiControlRootIssue?: MidiControlIssue;
  migrationReport?: PresetMigrationState;
};

/**
 * Distinct nonnegative param IDs assigned in a node's normalized pages
 * (always at most MAX_PARAM_PAGES after graphToFlow). These are the preserved
 * manual controls that native deep hydration must restore on preset load.
 */
function manualParamIdsForNode(node: Node<PatchNodeData>): number[] {
  const ids = new Set<number>();
  for (const page of normalizeParamPages(node.data.paramPages, node.data.paramGrid) ?? []) {
    for (const id of page ?? []) {
      if (Number.isInteger(id) && id >= 0) ids.add(id);
    }
  }
  return Array.from(ids).sort((left, right) => left - right);
}

type UsePresetsOptions = PresetDirtyRefs & {
  engineRunning: boolean;
  isProActive: boolean;
  settingsRef: MutableRefObject<AppSettings>;
  presetLoadInProgressRef: MutableRefObject<number>;
  midiControlBindings: MidiControlBindingRecord[];
  midiControlRootIssue?: MidiControlIssue;
  setMidiControlBindings: Dispatch<SetStateAction<MidiControlBindingRecord[]>>;
  setMidiControlRootIssue: Dispatch<SetStateAction<MidiControlIssue | undefined>>;
  currentDeviceAffinity: DeviceAffinity | undefined;
  prepareLoadedNodes: (nodes: Node<PatchNodeData>[]) => Node<PatchNodeData>[];
  recordPresetSessionApplied: (
    nodes: Node<PatchNodeData>[],
    edges: Edge[],
    affinity: DeviceAffinity | undefined,
  ) => void;
  beginPresetSessionTransition: () => void;
  requestSessionSync: () => void;
  onPluginApplyError: (info: IpcErrorInfo) => void;
  flushPendingParams: () => Promise<void>;
  showDialogAlert: ShowAlert;
  showDialogConfirm: ShowConfirm;
  showDialogPrompt: ShowPrompt;
  showDialogChoice: ShowChoice;
  showToast: ShowToast;
  notifyPresetSaved: () => void;
  openLicenseSettings: () => void;
};

/** Owns preset selection, persistence, autoload, and dirty-change guards. */
export function usePresets({
  engineRunning,
  isProActive,
  settingsRef,
  presetLoadInProgressRef,
  midiControlBindings,
  midiControlRootIssue,
  setMidiControlBindings,
  setMidiControlRootIssue,
  currentDeviceAffinity,
  prepareLoadedNodes,
  recordPresetSessionApplied,
  beginPresetSessionTransition,
  requestSessionSync,
  onPluginApplyError,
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
  notifyPresetSaved,
  openLicenseSettings,
}: UsePresetsOptions) {
  const [presets, setPresets] = useState<string[]>([]);
  const [selectedPreset, setSelectedPreset] = useState("");
  const [presetLoadedEpoch, setPresetLoadedEpoch] = useState(0);
  const didAutoloadPreset = useRef(false);
  const nextPresetLoadTokenRef = useRef(1n);
  const activePresetLoadRef = useRef<ActivePresetLoad | null>(null);
  const sessionSyncAfterPresetLoadsRef = useRef(true);
  const previewListenerReadyRef = useRef<Promise<void> | null>(null);
  const handlePresetPreviewRef = useRef<(preview: PresetLoadPreview) => void>(() => {});
  /**
   * Transient migration report for the currently loaded preset whose raw
   * content exceeded the hard five-page model (inspectParamPageOverflow ran
   * BEFORE graphToFlow truncated it). Non-null only while the loaded canvas
   * still derives from that preset; cleared on blank/new preset and after a
   * successful save.
   */
  const migrationReportRef = useRef<PresetMigrationState>(null);

  useEffect(() => {
    const { nodes, edges } = getGraphSnapshot();
    baselineFingerprintRef.current ??= presetFingerprint(
      nodes,
      edges,
      currentDeviceAffinity,
      midiControlBindings,
    );
    // This intentionally captures only the initial canvas.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const installPresetGraph = useCallback((transition: ActivePresetLoad, graph: string) => {
    const active = activePresetLoadRef.current;
    if (active?.token !== transition.token || active.name !== transition.name) return;
    if (transition.previewGraph === graph && transition.restoredNodes && transition.restoredEdges) return;

    // Inspect before graphToFlow truncates pages beyond the supported limit.
    const overflow = inspectParamPageOverflow(graph);
    const migrationReport: PresetMigrationState = overflow.declaredPages > MAX_PARAM_PAGES
      ? { presetName: transition.name, report: overflow }
      : null;
    const restored = graphToFlow(graph);
    const restoredNodes = prepareLoadedNodes(restored.nodes);

    // Pending must be visible to the external stores before React paints the
    // incoming nodes, otherwise the first frame briefly renders empty controls.
    resetPluginParamRequestState();
    stagePresetParamRequests(restoredNodes.flatMap((node) =>
      node.data.type === "plugin"
        ? [{ nodeId: node.id, hydrateParamIds: manualParamIdsForNode(node) }]
        : [],
    ));

    transition.previewGraph = graph;
    transition.restoredNodes = restoredNodes;
    transition.restoredEdges = restored.edges;
    transition.restoredMidiControlBindings = restored.midiControlBindings;
    transition.restoredMidiControlRootIssue = restored.midiControlRootIssue;
    transition.migrationReport = migrationReport;
    migrationReportRef.current = migrationReport;
    setMidiControlBindings(restored.midiControlBindings);
    setMidiControlRootIssue(restored.midiControlRootIssue);
    baselineFingerprintRef.current = presetFingerprint(
      restoredNodes,
      restored.edges,
      currentDeviceAffinity,
      restored.midiControlBindings,
    );
    paramsDirtyRef.current = false;
    setGraphState({ nodes: restoredNodes, edges: restored.edges });
    // Frame and history-reset the selected canvas now, not after plug-in load.
    setPresetLoadedEpoch((epoch) => epoch + 1);
  }, [
    baselineFingerprintRef,
    currentDeviceAffinity,
    paramsDirtyRef,
    prepareLoadedNodes,
    setMidiControlBindings,
    setMidiControlRootIssue,
  ]);

  handlePresetPreviewRef.current = (preview) => {
    const active = activePresetLoadRef.current;
    if (
      !active ||
      preview.request_token !== active.token ||
      preview.name !== active.name ||
      typeof preview.graph !== "string"
    ) return;
    try {
      installPresetGraph(active, preview.graph);
    } catch (error) {
      // The result-bearing command remains authoritative and will surface the
      // same invalid graph through its normal error path.
      console.error("Failed to install preset preview:", error);
    }
  };

  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const ready = listen<PresetLoadPreview>("preset-load-preview", (event) => {
      handlePresetPreviewRef.current(event.payload);
    }).then((stop) => {
      if (disposed) stop();
      else unlisten = stop;
    }).catch((error) => {
      // Final load_preset results still install the graph if event delivery is
      // unavailable, preserving compatibility and failure recovery.
      console.error("Failed to listen for preset previews:", error);
    });
    previewListenerReadyRef.current = ready;
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const isPresetDirty = useCallback(() =>
    {
      const { nodes, edges } = getGraphSnapshot();
      return midiControlRootIssue !== undefined ||
        paramsDirtyRef.current ||
        (
          baselineFingerprintRef.current !== null &&
          presetFingerprint(nodes, edges, currentDeviceAffinity, midiControlBindings) !== baselineFingerprintRef.current
        );
    },
  [baselineFingerprintRef, currentDeviceAffinity, midiControlBindings, midiControlRootIssue, paramsDirtyRef]);

  const clearCanvasToBlank = useCallback(() => {
    const { nodes } = getGraphSnapshot();
    activePresetLoadRef.current = null;
    // A blank canvas must not carry over per-node request knowledge; restored
    // nodes with reused IDs would otherwise skip metadata requests.
    nodes.forEach((node) => {
      if (node.data.type !== "plugin") return;
      getPluginParamCatalogParams(node.id).forEach((parameter) => {
        meterStore.unsubscribe(`${node.id}:${parameter.id}`);
      });
    });
    resetPluginParamRequestState();
    const keepFirst = (kind: "input" | "output", position: FlowPosition) => {
      const node = nodes.find((candidate) => candidate.data.type === kind);
      if (!node) return [];
      return [{
        ...node,
        position,
        // Deletion is allowed at the node level; deleteGraphElements enforces
        // that the last I/O node in either direction must survive.
        deletable: true,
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
    setGraphState({ nodes: blankNodes, edges: [] });
    setMidiControlBindings([]);
    setMidiControlRootIssue(undefined);
    baselineFingerprintRef.current = presetFingerprint(blankNodes, [], currentDeviceAffinity, []);
    paramsDirtyRef.current = false;
    // Blank/new preset state must not inherit the previous preset's migration warning.
    migrationReportRef.current = null;
    setPresetLoadedEpoch((epoch) => epoch + 1);
  }, [
    baselineFingerprintRef,
    currentDeviceAffinity,
    paramsDirtyRef,
    setMidiControlBindings,
    setMidiControlRootIssue,
  ]);

  const applyLoadedPreset = useCallback(async (name: string, previousSelectedPreset: string) => {
    if (nextPresetLoadTokenRef.current > MAX_UINT64) {
      throw new Error("preset load request token space exhausted");
    }
    const token = nextPresetLoadTokenRef.current.toString();
    nextPresetLoadTokenRef.current += 1n;
    beginPresetSessionTransition();
    // Latest selection wins this shared terminal decision. An older load that
    // settles last must not re-enable automatic sync after the current preset
    // ended in a terminal plug-in preflight failure.
    sessionSyncAfterPresetLoadsRef.current = true;
    const precedingTransition = activePresetLoadRef.current;
    const transition: ActivePresetLoad = {
      token,
      name,
      // Rapid selections share the last non-preview rollback point. A stale
      // failed load can therefore never restore another provisional canvas.
      rollback: precedingTransition?.rollback ?? (() => {
        const { nodes, edges } = getGraphSnapshot();
        return {
          nodes,
          edges,
          midiControlBindings,
          midiControlRootIssue,
          selectedPreset: previousSelectedPreset,
          baselineFingerprint: baselineFingerprintRef.current,
          paramsDirty: paramsDirtyRef.current,
          migrationReport: migrationReportRef.current,
        };
      })(),
    };
    activePresetLoadRef.current = transition;
    presetLoadInProgressRef.current += 1;
    let transitionActive = true;
    const finishPresetLoadTransition = (): boolean => {
      if (!transitionActive) return presetLoadInProgressRef.current === 0;
      transitionActive = false;
      presetLoadInProgressRef.current = Math.max(0, presetLoadInProgressRef.current - 1);
      return presetLoadInProgressRef.current === 0;
    };
    try {
      suppressParamDirtyRef.current = true;
      if (suppressParamDirtyTimeoutRef.current !== undefined) {
        window.clearTimeout(suppressParamDirtyTimeoutRef.current);
        suppressParamDirtyTimeoutRef.current = undefined;
      }
      // The listener is registered before invoking native so a fast preview
      // cannot race the WebView subscription during startup autoload.
      await (previewListenerReadyRef.current ?? Promise.resolve());
      // Snapshot the apply-complete epoch before the load await: if it moves
      // while load_preset is in flight (live session), the kind-2 handler has
      // already run and the staged flush below must happen immediately.
      const applyEpochBeforeLoad = getPluginParamApplyEpoch();
      const loaded = await invoke<PresetLoadResult>("load_preset", { name, requestToken: token });
      if (!loaded || typeof loaded.graph !== "string") {
        throw new Error("preset load returned an invalid graph recovery envelope");
      }

      // A newer dropdown choice owns the visible canvas and all follow-up UI.
      // Native supersession still resolves this older result exactly once.
      if (activePresetLoadRef.current?.token !== token) return;

      // Event delivery is the fast path. This fallback preserves behavior for
      // older backends, tests, or a WebView whose preview event could not emit.
      installPresetGraph(transition, loaded.graph);
      const restoredNodes = transition.restoredNodes;
      const restoredEdges = transition.restoredEdges;
      if (!restoredNodes || !restoredEdges) {
        throw new Error("preset load did not install its recovered canvas");
      }
      if (loaded.apply_error) {
        // The preview remains visible for the intentionally soft plugin
        // preflight failure; quarantine marks the exact recovered node.
        onPluginApplyError(loaded.apply_error);
        showToast(
          `preset "${name.toLowerCase()}" was restored to the canvas, but the unsafe plugin was not activated. ${loaded.apply_error.message}`,
          { type: "warning" },
        );
        // Probe/quarantine failures are terminal for this attempt. Retrying
        // immediately through normal graph sync would repeat the same child
        // probe; the explicit enable/retry action owns that next attempt.
        sessionSyncAfterPresetLoadsRef.current = false;
      }
      if (loaded.session_applied === true) {
        recordPresetSessionApplied(restoredNodes, restoredEdges, currentDeviceAffinity);
      }
      // Once the incoming IDs are staged, either this continuation or a later
      // kind-2 handler can safely flush them. Release the transition before the
      // optional await so unrelated engine events are not suppressed.
      finishPresetLoadTransition();
      const applyCompletedDuringLoad =
        loaded.session_applied === true ||
        (
          loaded.session_applied === undefined &&
          getPluginParamApplyEpoch() !== applyEpochBeforeLoad
        );
      if (applyCompletedDuringLoad) {
        try {
          await flushStagedPresetParamRequests();
        } catch (error) {
          console.error("Preset plugin metadata refresh failed:", error);
        }
      }
      if (migrationReportRef.current) {
        const { report } = migrationReportRef.current;
        showToast(
          `preset "${name.toLowerCase()}" has ${report.declaredPages} pages; layout is limited to ${MAX_PARAM_PAGES} pages. review before saving.`,
          { type: "warning" },
        );
      }
      suppressParamDirtyTimeoutRef.current = window.setTimeout(() => {
        suppressParamDirtyRef.current = false;
        suppressParamDirtyTimeoutRef.current = undefined;
      }, 2000);
      if (activePresetLoadRef.current?.token === token) activePresetLoadRef.current = null;
    } catch (error) {
      // Superseded loads resolve only their native transaction; the latest
      // transition remains the sole owner of the canvas and error surface.
      if (activePresetLoadRef.current?.token !== token) return;

      const rollback = transition.rollback;
      resetPluginParamRequestState();
      stagePresetParamRequests(rollback.nodes.flatMap((node) =>
        node.data.type === "plugin"
          ? [{ nodeId: node.id, hydrateParamIds: manualParamIdsForNode(node) }]
          : [],
      ));
      migrationReportRef.current = rollback.migrationReport;
      baselineFingerprintRef.current = rollback.baselineFingerprint;
      paramsDirtyRef.current = rollback.paramsDirty;
      setSelectedPreset(rollback.selectedPreset);
      setGraphState({ nodes: rollback.nodes, edges: rollback.edges });
      setMidiControlBindings(rollback.midiControlBindings);
      setMidiControlRootIssue(rollback.midiControlRootIssue);
      setPresetLoadedEpoch((epoch) => epoch + 1);
      suppressParamDirtyRef.current = false;
      activePresetLoadRef.current = null;
      finishPresetLoadTransition();
      try {
        await flushStagedPresetParamRequests();
      } catch (refreshError) {
        console.error("Rolled-back preset metadata refresh failed:", refreshError);
      }
      throw error;
    } finally {
      const allPresetLoadsFinished = finishPresetLoadTransition();
      if (allPresetLoadsFinished && sessionSyncAfterPresetLoadsRef.current) requestSessionSync();
    }
  }, [
    baselineFingerprintRef,
    beginPresetSessionTransition,
    currentDeviceAffinity,
    installPresetGraph,
    midiControlBindings,
    midiControlRootIssue,
    onPluginApplyError,
    paramsDirtyRef,
    presetLoadInProgressRef,
    recordPresetSessionApplied,
    requestSessionSync,
    setMidiControlBindings,
    setMidiControlRootIssue,
    showToast,
    suppressParamDirtyRef,
    suppressParamDirtyTimeoutRef,
  ]);

  useEffect(() => {
    if (!engineRunning || didAutoloadPreset.current) return;
    didAutoloadPreset.current = true;
    void (async () => {
      try {
        const list = await invoke<string[]>("list_presets");
        setPresets(list);
        const saved = settingsRef.current.active_preset?.trim() || selectedPreset.trim();
        if (saved && list.includes(saved)) {
          setSelectedPreset(saved);
          await applyLoadedPreset(saved, selectedPreset);
        } else if (!saved) {
          setSelectedPreset("");
        }
      } catch (error) {
        console.error("Failed to restore presets:", error);
      }
    })();
  }, [applyLoadedPreset, engineRunning, selectedPreset, settingsRef]);

  const refreshPresets = useCallback(async () => {
    try {
      setPresets(await invoke<string[]>("list_presets"));
    } catch (error) {
      console.error("Failed to list presets:", error);
    }
  }, []);

  const savePresetFlow = useCallback(async (options?: { saveAs?: boolean }): Promise<boolean> => {
    const saveAs = options?.saveAs === true;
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

    if (!isProActive) {
      const isNewName = !presets.includes(name);
      if (presets.length >= 1 && isNewName && name !== selectedPreset) {
        showToast("free tier is limited to 1 preset.", { type: "warning" });
        return false;
      }
    }

    // The loaded preset exceeded the hard five-page model; saving would
    // persist only the first five page layouts. Confirm exactly once per
    // attempt — the user may cancel to consolidate before saving. The source
    // file was never rewritten on load, so nothing is lost by cancelling.
    if (migrationReportRef.current) {
      const { report } = migrationReportRef.current;
      const omitted = report.overflowParamIds.length;
      const confirmed = await showDialogConfirm({
        title: "system // preset",
        message:
          `this preset has ${report.declaredPages} pages and ${omitted} control${omitted === 1 ? "" : "s"} ` +
          `on pages beyond the ${MAX_PARAM_PAGES}-page layout limit. only the first ${MAX_PARAM_PAGES} page layouts ` +
          "will be saved; the omitted controls remain in the plugin state and are still searchable. " +
          "cancel to consolidate them into the first pages before saving.",
        confirmLabel: "save anyway",
        cancelLabel: "cancel",
        danger: true,
      });
      if (!confirmed) return false;
    }

    await flushPendingParams();
    // Snapshot semantics: every artifact in this save attempt is derived from
    // one atomic graph captured after pending parameter writes are flushed.
    const saveSnapshot = getGraphSnapshot();
    const uiGraph = serializeGraph(
      saveSnapshot.nodes,
      saveSnapshot.edges,
      currentDeviceAffinity,
      midiControlBindings,
    );
    let settled = false;
    let resolveSaved!: (value: { ok: boolean; name: string; error?: string }) => void;
    let rejectSaved!: (error: Error) => void;
    const saved = new Promise<{ ok: boolean; name: string; error?: string }>((resolve, reject) => {
      resolveSaved = resolve;
      rejectSaved = reject;
    });
    let unlisten = () => {};
    const timer = window.setTimeout(() => {
      if (settled) return;
      settled = true;
      unlisten();
      rejectSaved(new Error("preset save timed out"));
    }, 10_000);
    unlisten = await listen<{ ok: boolean; name: string; error?: string }>("preset-saved", (event) => {
      if (settled || event.payload.name !== name) return;
      settled = true;
      window.clearTimeout(timer);
      unlisten();
      resolveSaved(event.payload);
    });

    try {
      const unavailableNodeIds = saveSnapshot.nodes
        .filter((node) => node.data.type === "plugin" && node.data.pluginLoadFailure != null)
        .map((node) => node.id);
      await invoke("save_preset", {
        name,
        currentUiGraph: uiGraph,
        unavailableNodeIds,
      });
      const result = await saved;
      if (!result.ok) throw new Error(result.error || "preset save failed");
    } catch (error) {
      if (!settled) {
        settled = true;
        window.clearTimeout(timer);
        unlisten();
      }
      throw error;
    }

    await refreshPresets();
    setSelectedPreset(name);
    baselineFingerprintRef.current = presetFingerprint(
      saveSnapshot.nodes,
      saveSnapshot.edges,
      currentDeviceAffinity,
      midiControlBindings,
    );
    paramsDirtyRef.current = false;
    setMidiControlRootIssue(undefined);
    // The clamped layout is now persisted; drop the migration report so the
    // next save attempt is not re-confirmed.
    migrationReportRef.current = null;
    showToast(`preset saved: ${name.toLowerCase()}`, { type: "success" });
    notifyPresetSaved();
    return true;
  }, [
    baselineFingerprintRef,
    currentDeviceAffinity,
    flushPendingParams,
    isProActive,
    midiControlBindings,
    notifyPresetSaved,
    paramsDirtyRef,
    presets,
    refreshPresets,
    selectedPreset,
    showDialogConfirm,
    showDialogPrompt,
    showToast,
    setMidiControlRootIssue,
  ]);

  const runPresetCommand = useCallback((command: () => Promise<unknown>) => {
    void command().catch((error) => {
      showToast(String(error).toLowerCase(), { type: "error" });
    });
  }, [showToast]);

  const savePreset = useCallback(() => {
    runPresetCommand(async () => { await savePresetFlow(); });
  }, [runPresetCommand, savePresetFlow]);

  const savePresetAs = useCallback(() => {
    runPresetCommand(async () => {
      if (!isProActive && presets.length >= 1) {
        await showDialogAlert({
          title: "system // pro feature",
          message: FREE_TIER_PRESET_UPSELL_MESSAGE,
          confirmLabel: "ok",
        });
        openLicenseSettings();
        return;
      }
      await savePresetFlow({ saveAs: true });
    });
  }, [isProActive, openLicenseSettings, presets.length, runPresetCommand, savePresetFlow, showDialogAlert]);

  const guardUnsavedChanges = useCallback(async (
    pendingAction: "switching" | "closing" = "switching",
  ): Promise<boolean> => {
    if (!isPresetDirty()) return true;
    const choice = await showDialogChoice({
      title: "system // unsaved changes",
      message: `the current preset has unsaved changes. save before ${pendingAction}?`,
      confirmLabel: "save",
      secondaryLabel: "discard",
      cancelLabel: "cancel",
    });
    if (choice === "cancel") return false;
    if (choice === "secondary") return true;
    return savePresetFlow();
  }, [isPresetDirty, savePresetFlow, showDialogChoice]);

  const handlePresetChange = useCallback((name: string) => {
    runPresetCommand(async () => {
      if (name === selectedPreset || !(await guardUnsavedChanges())) return;
      if (!name) {
        setSelectedPreset("");
        clearCanvasToBlank();
        return;
      }
      const previousPreset = selectedPreset;
      setSelectedPreset(name);
      await applyLoadedPreset(name, previousPreset);
    });
  }, [applyLoadedPreset, clearCanvasToBlank, guardUnsavedChanges, runPresetCommand, selectedPreset]);

  const loadPreset = useCallback(() => {
    runPresetCommand(async () => {
      if (!selectedPreset || !(await guardUnsavedChanges())) return;
      await applyLoadedPreset(selectedPreset, selectedPreset);
    });
  }, [applyLoadedPreset, guardUnsavedChanges, runPresetCommand, selectedPreset]);

  const renamePreset = useCallback(() => {
    runPresetCommand(async () => {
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
  }, [refreshPresets, runPresetCommand, selectedPreset, showDialogPrompt, showToast]);

  const deletePreset = useCallback(() => {
    runPresetCommand(async () => {
      if (!selectedPreset) return;
      await invoke("delete_preset", { name: selectedPreset });
      await refreshPresets();
      setSelectedPreset("");
    });
  }, [refreshPresets, runPresetCommand, selectedPreset]);

  return {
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
  };
}
