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
import { parameterStore } from "../../stores/parameterStore";
import type { AppSettings, DeviceAffinity, PatchNodeData } from "../../types";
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

export interface PresetLoadResult {
  graph: string;
  apply_error?: IpcErrorInfo | null;
}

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
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
  nodesRef: MutableRefObject<Node<PatchNodeData>[]>;
  settingsRef: MutableRefObject<AppSettings>;
  setNodes: Dispatch<SetStateAction<Node<PatchNodeData>[]>>;
  setEdges: Dispatch<SetStateAction<Edge[]>>;
  currentDeviceAffinity: DeviceAffinity | undefined;
  prepareLoadedNodes: (nodes: Node<PatchNodeData>[]) => Node<PatchNodeData>[];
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
  nodes,
  edges,
  nodesRef,
  settingsRef,
  setNodes,
  setEdges,
  currentDeviceAffinity,
  prepareLoadedNodes,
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
  /**
   * Transient migration report for the currently loaded preset whose raw
   * content exceeded the hard five-page model (inspectParamPageOverflow ran
   * BEFORE graphToFlow truncated it). Non-null only while the loaded canvas
   * still derives from that preset; cleared on blank/new preset and after a
   * successful save.
   */
  const migrationReportRef = useRef<{ presetName: string; report: ParamPageOverflowReport } | null>(null);

  useEffect(() => {
    baselineFingerprintRef.current ??= presetFingerprint(nodes, edges, currentDeviceAffinity);
    // This intentionally captures only the initial canvas.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const isPresetDirty = useCallback(() =>
    paramsDirtyRef.current ||
    (
      baselineFingerprintRef.current !== null &&
      presetFingerprint(nodes, edges, currentDeviceAffinity) !== baselineFingerprintRef.current
    ),
  [baselineFingerprintRef, currentDeviceAffinity, edges, nodes, paramsDirtyRef]);

  const clearCanvasToBlank = useCallback(() => {
    // A blank canvas must not carry over per-node request knowledge; restored
    // nodes with reused IDs would otherwise skip metadata requests.
    resetPluginParamRequestState();
    nodes.forEach((node) => {
      if (node.data.type !== "plugin") return;
      node.data.params?.forEach((parameter) => {
        parameterStore.remove(`${node.id}:${parameter.id}`);
        meterStore.unsubscribe(`${node.id}:${parameter.id}`);
      });
    });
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
    setNodes(blankNodes);
    setEdges([]);
    baselineFingerprintRef.current = presetFingerprint(blankNodes, [], currentDeviceAffinity);
    paramsDirtyRef.current = false;
    // Blank/new preset state must not inherit the previous preset's migration warning.
    migrationReportRef.current = null;
    setPresetLoadedEpoch((epoch) => epoch + 1);
  }, [baselineFingerprintRef, currentDeviceAffinity, nodes, paramsDirtyRef, setEdges, setNodes]);

  const applyLoadedPreset = useCallback(async (name: string) => {
    suppressParamDirtyRef.current = true;
    if (suppressParamDirtyTimeoutRef.current !== undefined) {
      window.clearTimeout(suppressParamDirtyTimeoutRef.current);
      suppressParamDirtyTimeoutRef.current = undefined;
    }
    // Snapshot the apply-complete epoch before the load await: if it moves
    // while load_preset is in flight (live session), the kind-2 handler has
    // already run and the staged flush below must happen immediately.
    const applyEpochBeforeLoad = getPluginParamApplyEpoch();
    const loaded = await invoke<PresetLoadResult>("load_preset", { name });
    if (!loaded || typeof loaded.graph !== "string") {
      throw new Error("preset load returned an invalid graph recovery envelope");
    }
    const preset = loaded.graph;
    // Inspect the RAW preset string BEFORE graphToFlow truncates it: pages
    // beyond five are dropped in memory, but the source file is never
    // rewritten on load. The report keys the migration warning to this preset
    // until it is saved or the canvas is reset.
    const overflow = inspectParamPageOverflow(preset);
    migrationReportRef.current =
      overflow.declaredPages > MAX_PARAM_PAGES
        ? { presetName: name, report: overflow }
        : null;
    // Stale catalog/hydration knowledge must not suppress requests for reused
    // or restored node IDs after the whole graph is replaced.
    resetPluginParamRequestState();
    const restored = graphToFlow(preset);
    const restoredNodes = prepareLoadedNodes(restored.nodes);
    nodesRef.current = restoredNodes;
    setNodes(restoredNodes);
    setEdges(restored.edges);
    if (loaded.apply_error) {
      // Hydration comes first so the shared error handler can mark the exact
      // recovered node while every preset node and edge remains on canvas.
      onPluginApplyError(loaded.apply_error);
      showToast(
        `preset "${name.toLowerCase()}" was restored to the canvas, but the unsafe plugin was not activated. ${loaded.apply_error.message}`,
        { type: "warning" },
      );
    }
    // Preset loads issue ZERO get_plugin_params invokes before the engine
    // confirms the graph apply; stage the requests instead and flush them on
    // the kind-2 apply-complete signal (or right now if that signal already
    // arrived while load_preset was awaited).
    const stagedEntries: Array<{ nodeId: string; hydrateParamIds?: number[] }> = [];
    for (const node of restoredNodes) {
      if (node.data.type !== "plugin") continue;
      // Manual grid assignments survive via native deep hydration: request
      // them explicitly so preserved controls get full display metadata.
      stagedEntries.push({ nodeId: node.id, hydrateParamIds: manualParamIdsForNode(node) });
    }
    stagePresetParamRequests(stagedEntries);
    if (getPluginParamApplyEpoch() !== applyEpochBeforeLoad) {
      try {
        await flushStagedPresetParamRequests();
      } catch (error) {
        console.error("Preset plugin metadata refresh failed:", error);
      }
    }
    baselineFingerprintRef.current = presetFingerprint(restoredNodes, restored.edges, currentDeviceAffinity);
    paramsDirtyRef.current = false;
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
    setPresetLoadedEpoch((epoch) => epoch + 1);
  }, [
    baselineFingerprintRef,
    currentDeviceAffinity,
    nodesRef,
    onPluginApplyError,
    paramsDirtyRef,
    prepareLoadedNodes,
    setEdges,
    setNodes,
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
          await applyLoadedPreset(saved);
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
    const uiGraph = serializeGraph(nodes, edges, currentDeviceAffinity);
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
      const unavailableNodeIds = nodes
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
    baselineFingerprintRef.current = presetFingerprint(nodes, edges, currentDeviceAffinity);
    paramsDirtyRef.current = false;
    // The clamped layout is now persisted; drop the migration report so the
    // next save attempt is not re-confirmed.
    migrationReportRef.current = null;
    showToast(`preset saved: ${name.toLowerCase()}`, { type: "success" });
    notifyPresetSaved();
    return true;
  }, [
    baselineFingerprintRef,
    currentDeviceAffinity,
    edges,
    flushPendingParams,
    isProActive,
    nodes,
    notifyPresetSaved,
    paramsDirtyRef,
    presets,
    refreshPresets,
    selectedPreset,
    showDialogConfirm,
    showDialogPrompt,
    showToast,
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
      setSelectedPreset(name);
      await applyLoadedPreset(name);
    });
  }, [applyLoadedPreset, clearCanvasToBlank, guardUnsavedChanges, runPresetCommand, selectedPreset]);

  const loadPreset = useCallback(() => {
    runPresetCommand(async () => {
      if (!selectedPreset || !(await guardUnsavedChanges())) return;
      await applyLoadedPreset(selectedPreset);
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
  };
}
