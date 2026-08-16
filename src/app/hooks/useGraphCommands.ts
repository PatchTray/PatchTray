import { useCallback, useMemo, useRef, useState } from "react";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { Edge, Node, ReactFlowInstance } from "@xyflow/react";
import type { DialogOptions } from "../../components/AppDialog";
import type { ToastOptions } from "../../components/AppToast";
import { FREE_TIER_VST3_NODE_LIMIT } from "../../constants";
import { setPluginParamCatalogPending } from "../../stores/pluginParamCatalogStore";
import type { PatchNodeData, PluginLibraryItem } from "../../types";
import {
  createGraphClipboardPayload,
  decodeGraphClipboardPayload,
  encodeGraphClipboardPayload,
  materializeGraphClipboardPayload,
  type GraphClipboardPayload,
  type GraphCommandId,
  GRAPH_RENAME_SELECTED_EVENT,
  type GraphRenameSelectedEventDetail,
} from "../graphCommands";
import {
  getNodeBounds,
  getSelectedCopyableNodes,
  getSelectedEdgeIds,
  getSelectedNodeIds,
  getSelectedPluginNodes,
  offsetNodePositions,
  patchPluginNodeData,
  selectOnly,
} from "../graphCommands";
import type { FlowPosition } from "../types";
import { pluginPathIsDisabled } from "../pluginQuarantine";
import {
  getGraphNodes,
  getGraphSnapshot,
  setGraphNodes,
  setGraphState,
} from "../../stores/graphStore";
import type {
  DeleteGraphElementsRequest,
  DeleteGraphElementsResult,
  DeleteGraphElementsWithHistoryOptions,
} from "./useGraphEditor";

type ShowToast = (message: string, options?: ToastOptions) => void;
type ShowAlert = (options: DialogOptions | string) => Promise<void>;

/** Horizontal/vertical cascade step for repeated pastes of the same content. */
const PASTE_CASCADE_STEP = 24;

/** Flow-pixel step of the nudge commands (one history entry per keydown). */
const NUDGE_STEP = 10;

/**
 * Horizontal anchor offset for add-device-input/output from the viewport
 * center, so both fresh I/O nodes are fully visible side by side.
 */
const IO_ANCHOR_HORIZONTAL_OFFSET = 200;

/** In-memory fallback clipboard: survives native clipboard write failures. */
type GraphClipboardMemory = {
  text: string;
  payload: GraphClipboardPayload;
};

export type UseGraphCommandsOptions = {
  capturePluginStates: (nodeIds: readonly string[]) => Promise<Record<string, string>>;
  deleteGraphElementsWithHistory: (
    request: DeleteGraphElementsRequest,
    options?: DeleteGraphElementsWithHistoryOptions,
  ) => Promise<DeleteGraphElementsResult>;
  commitGraphHistory: () => void;
  canUndoGraph: () => boolean;
  canRedoGraph: () => boolean;
  undoGraph: () => Promise<void>;
  redoGraph: () => Promise<void>;
  libraryPlugins: PluginLibraryItem[];
  disabledPlugins: string[];
  isProActive: boolean;
  showDialogAlert: ShowAlert;
  openLicenseSettings: () => void;
  showToast: ShowToast;
  reactFlowInstance: ReactFlowInstance<Node<PatchNodeData>, Edge> | null;
  // App-owned UI callbacks.
  /** Persist the current graph as the selected preset. */
  savePreset: () => void | Promise<void>;
  /** Fit the current graph bounds into the viewport. */
  fitView: () => void | Promise<void>;
  /** Reset the viewport zoom to 100%. */
  resetZoom: () => void | Promise<void>;
  /** Toggle the minimap overlay. */
  toggleMiniMap: () => void | Promise<void>;
  /** Focus the sidebar plugin search input. */
  focusPluginSearch: () => void | Promise<void>;
  /** Open the settings dialog. */
  openSettings: () => void | Promise<void>;
  /** Add a device I/O node of the given kind at a flow position. */
  addIoNode: (kind: "input" | "output", position: FlowPosition) => void | Promise<void>;
  /** Toggle the app theme (dark/light). */
  toggleTheme: () => void | Promise<void>;
  /** Clear the routing graph (destructive; caller owns confirmation). */
  clearGraph: () => void | Promise<void>;
  /** Open a plugin's native editor window. */
  openEditor: (id: string, name?: string) => void | Promise<void>;
  /** Close a plugin's native editor window. */
  closeEditor: (id: string) => void | Promise<void>;
  /** Navigate a plugin node to a (clamped) parameter page. */
  pageChange: (id: string, page: number) => void | Promise<void>;
};

/**
 * Typed command execution for the graph: keyboard shortcuts, context menus
 * and any future toolbar all call these same functions. Every command reads
 * the current graph from the external store at execution time, and async destructive
 * commands are serialized so a second invocation while one is pending is
 * ignored.
 */
export function useGraphCommands(options: UseGraphCommandsOptions) {
  const {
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
  } = options;

  const clipboardRef = useRef<GraphClipboardMemory | null>(null);
  const cascadeRef = useRef<{ text: string; offset: number } | null>(null);
  const busyRef = useRef(false);
  const [hasInMemoryClipboard, setHasInMemoryClipboard] = useState(false);

  /** Serialize async command bodies: never run overlapping transactions. */
  const runGuarded = useCallback(async (command: () => void | Promise<unknown>) => {
    if (busyRef.current) return;
    busyRef.current = true;
    try {
      await command();
    } catch (error) {
      showToast(String(error).toLowerCase(), { type: "error" });
    } finally {
      busyRef.current = false;
    }
  }, [showToast]);

  /** Select graph-owned nodes supported by clipboard operations. */
  const resolveTargetNodes = useCallback((
    nodeIds?: Iterable<string>,
    sourceNodes: Node<PatchNodeData>[] = getGraphNodes(),
  ) => {
    const currentNodes = sourceNodes;
    if (nodeIds) {
      const requested = new Set(Array.from(nodeIds));
      return currentNodes.filter((node) =>
        requested.has(node.id) && (node.data.type === "plugin" || node.data.type === "midi_input"));
    }
    return getSelectedCopyableNodes(currentNodes);
  }, []);

  const buildClipboardPayload = useCallback(async (
    targets: Node<PatchNodeData>[],
    edges: Edge[],
  ) => {
    const pluginIds = targets.filter((node) => node.data.type === "plugin").map((node) => node.id);
    const states = await capturePluginStates(pluginIds);
    return createGraphClipboardPayload(targets, edges, states);
  }, [capturePluginStates]);

  /** Persist the payload text to the in-memory clipboard plus the OS. */
  const storeClipboard = useCallback(async (text: string, payload: GraphClipboardPayload) => {
    clipboardRef.current = { text, payload };
    setHasInMemoryClipboard(true);
    try {
      await writeText(text);
    } catch {
      showToast("system clipboard is unavailable — copy kept in app memory", { type: "warning" });
    }
  }, [showToast]);

  const writeCluster = useCallback((insertedNodes: Node<PatchNodeData>[], insertedEdges: Edge[]) => {
    commitGraphHistory();
    for (const node of insertedNodes) {
      if (node.data.type === "plugin") setPluginParamCatalogPending(node.id);
    }
    const { nodes: currentNodes, edges: currentEdges } = getGraphSnapshot();
    const insertedNodeIds = new Set(insertedNodes.map((node) => node.id));
    const insertedEdgeIds = new Set(insertedEdges.map((edge) => edge.id));
    const { nodes: nextNodes, edges: nextEdges } = selectOnly(
      [...currentNodes, ...insertedNodes],
      [...currentEdges, ...insertedEdges],
      insertedNodeIds,
      insertedEdgeIds,
    );
    setGraphState({ nodes: nextNodes, edges: nextEdges });
  }, [commitGraphHistory]);

  /** Free-tier capacity gate; identical dialog/license behavior to add-plugin. */
  const enforcePluginCapacity = useCallback(async (additional: number): Promise<boolean> => {
    if (isProActive) return true;
    const pluginCount = getGraphNodes().filter((node) => node.data.type === "plugin").length;
    if (pluginCount + additional <= FREE_TIER_VST3_NODE_LIMIT) return true;
    await showDialogAlert({
      title: "system // limit",
      message: `free tier is limited to ${FREE_TIER_VST3_NODE_LIMIT} vst3 nodes. unlock pro in settings to add unlimited nodes`,
      confirmLabel: "ok",
    });
    openLicenseSettings();
    return false;
  }, [isProActive, openLicenseSettings, showDialogAlert]);

  /** Validate that every payload plugin path exists in the current library. */
  const validatePayloadPaths = useCallback((payload: GraphClipboardPayload): boolean => {
    const libraryPaths = new Set(libraryPlugins.map((plugin) => plugin.path));
    const invalid = payload.nodes.find((node) =>
      node.type === "plugin" && (
        !libraryPaths.has(node.path) || pluginPathIsDisabled(node.path, disabledPlugins)
      ));
    if (invalid) {
      showToast("cannot paste — plugin unavailable or disabled", { type: "warning" });
      return false;
    }
    return true;
  }, [disabledPlugins, libraryPlugins, showToast]);

  const payloadSpan = useCallback((payload: GraphClipboardPayload) => {
    let maxX = 0;
    let maxY = 0;
    for (const node of payload.nodes) {
      maxX = Math.max(maxX, node.x);
      maxY = Math.max(maxY, node.y);
    }
    return { x: maxX, y: maxY };
  }, []);

  /** Keyboard-paste anchor: viewport center, with a graph-bounds fallback. */
  const viewportCenterAnchor = useCallback((): FlowPosition => {
    const container = document.querySelector(".react-flow");
    if (container && reactFlowInstance) {
      const rect = container.getBoundingClientRect();
      return reactFlowInstance.screenToFlowPosition({
        x: rect.left + rect.width / 2,
        y: rect.top + rect.height / 2,
      });
    }
    const bounds = getNodeBounds(
      getGraphNodes().filter((node) => node.data.type === "plugin" || node.data.type === "midi_input"),
    );
    if (bounds) return { x: bounds.minX + 80, y: bounds.minY + 80 };
    return { x: 380, y: 140 };
  }, [reactFlowInstance]);

  // ─── Command cores (unguarded; serialized by the public wrappers below) ────

  const copyNodesCore = useCallback(async (nodeIds?: Iterable<string>) => {
    // Snapshot semantics: positions, membership, and edges are captured before
    // the live-state await so one clipboard payload is internally coherent.
    const snapshot = getGraphSnapshot();
    const targets = resolveTargetNodes(nodeIds, snapshot.nodes);
    if (targets.length === 0) return; // silent no-op
    const payload = await buildClipboardPayload(targets, snapshot.edges);
    if (payload.nodes.length === 0) return;
    await storeClipboard(encodeGraphClipboardPayload(payload), payload);
  }, [buildClipboardPayload, resolveTargetNodes, storeClipboard]);

  const cutNodesCore = useCallback(async (nodeIds?: Iterable<string>) => {
    // Snapshot semantics: use one graph value for the payload even if live-state
    // capture or the native clipboard write takes time.
    const snapshot = getGraphSnapshot();
    const targets = resolveTargetNodes(nodeIds, snapshot.nodes);
    if (targets.length === 0) return; // silent no-op
    // Capture once: the payload and the deletion snapshot share these states.
    const pluginIds = targets.filter((node) => node.data.type === "plugin").map((node) => node.id);
    const states = await capturePluginStates(pluginIds);
    const payload = createGraphClipboardPayload(targets, snapshot.edges, states);
    if (payload.nodes.length === 0) return;
    const text = encodeGraphClipboardPayload(payload);
    clipboardRef.current = { text, payload };
    setHasInMemoryClipboard(true);
    let clipboardWriteFailed = false;
    try {
      await writeText(text);
    } catch {
      clipboardWriteFailed = true;
    }
    await deleteGraphElementsWithHistory(
      { nodeIds: payload.nodes.map((node) => node.key) },
      { preCapturedStates: states },
    );
    if (clipboardWriteFailed) {
      showToast("system clipboard is unavailable — cut kept in app memory", { type: "warning" });
    }
  }, [capturePluginStates, deleteGraphElementsWithHistory, resolveTargetNodes, showToast]);

  const duplicateNodesCore = useCallback(async (nodeIds?: Iterable<string>) => {
    // Snapshot semantics: duplicate exactly the graph cluster selected at invoke
    // time, while the destination write re-reads the latest graph atomically.
    const snapshot = getGraphSnapshot();
    const targets = resolveTargetNodes(nodeIds, snapshot.nodes);
    if (targets.length === 0) return; // silent no-op
    const pluginIds = targets.filter((node) => node.data.type === "plugin").map((node) => node.id);
    if (!(await enforcePluginCapacity(pluginIds.length))) return;
    const states = await capturePluginStates(pluginIds);
    // Transient payload: never touches the OS or in-memory clipboard.
    const payload = createGraphClipboardPayload(targets, snapshot.edges, states);
    if (payload.nodes.length === 0) return;
    const bounds = getNodeBounds(targets);
    const anchor = bounds
      ? { x: bounds.minX + PASTE_CASCADE_STEP, y: bounds.minY + PASTE_CASCADE_STEP }
      : viewportCenterAnchor();
    const { nodes: freshNodes, edges: freshEdges } = materializeGraphClipboardPayload(payload, anchor);
    writeCluster(freshNodes, freshEdges);
  }, [
    capturePluginStates,
    enforcePluginCapacity,
    resolveTargetNodes,
    viewportCenterAnchor,
    writeCluster,
  ]);

  const pasteAtCore = useCallback(async (anchorOverride?: FlowPosition) => {
    let nativeText: string | null = null;
    try {
      nativeText = await readText();
    } catch {
      nativeText = null;
    }

    let payload: GraphClipboardPayload | null = null;
    if (nativeText !== null) {
      // Native read succeeded: foreign/invalid text is a silent no-op, and the
      // stale in-memory payload must NOT be used.
      payload = decodeGraphClipboardPayload(nativeText);
      if (!payload) return;
    } else {
      const memory = clipboardRef.current;
      if (!memory) {
        showToast("clipboard unavailable — copy a plugin or midi input first", { type: "warning" });
        return;
      }
      payload = memory.payload;
    }

    if (payload.nodes.length === 0) return;

    if (!validatePayloadPaths(payload)) return;
    if (!(await enforcePluginCapacity(payload.nodes.filter((node) => node.type === "plugin").length))) return;

    // Same clipboard text cascades +24/+24; a different text resets it.
    const cascadeKey = nativeText ?? clipboardRef.current?.text ?? "";
    const cascadeOffset =
      cascadeRef.current && cascadeRef.current.text === cascadeKey
        ? cascadeRef.current.offset
        : 0;

    const span = payloadSpan(payload);
    const base = anchorOverride ?? viewportCenterAnchor();
    const anchor = {
      x: base.x - span.x / 2 + cascadeOffset,
      y: base.y - span.y / 2 + cascadeOffset,
    };

    const { nodes: freshNodes, edges: freshEdges } = materializeGraphClipboardPayload(payload, anchor);
    writeCluster(freshNodes, freshEdges);
    cascadeRef.current = { text: cascadeKey, offset: cascadeOffset + PASTE_CASCADE_STEP };
  }, [
    enforcePluginCapacity,
    payloadSpan,
    validatePayloadPaths,
    viewportCenterAnchor,
    writeCluster,
  ]);

  const deleteSelectionCore = useCallback(async () => {
    const { nodes, edges } = getGraphSnapshot();
    const nodeIds = getSelectedNodeIds(nodes);
    const edgeIds = getSelectedEdgeIds(edges);
    if (nodeIds.length === 0 && edgeIds.length === 0) return; // silent no-op
    const result = await deleteGraphElementsWithHistory({ nodeIds, edgeIds });
    if (result.protectedNodeIds.length > 0) {
      showToast("some elements are protected and were not deleted", { type: "warning" });
    }
  }, [deleteGraphElementsWithHistory, showToast]);

  const deleteEdgeCore = useCallback(async (edgeId: string) => {
    await deleteGraphElementsWithHistory({ edgeIds: [edgeId] });
  }, [deleteGraphElementsWithHistory]);

  const deleteNodeCore = useCallback(async (nodeId: string) => {
    await deleteGraphElementsWithHistory({ nodeIds: [nodeId] });
  }, [deleteGraphElementsWithHistory]);

  const undoCore = useCallback(async () => {
    if (!canUndoGraph()) return; // silent no-op
    await undoGraph();
  }, [canUndoGraph, undoGraph]);

  const redoCore = useCallback(async () => {
    if (!canRedoGraph()) return; // silent no-op
    await redoGraph();
  }, [canRedoGraph, redoGraph]);

  // ─── Selection-based command cores (unguarded; serialized below) ─────────

  const selectAllCore = useCallback(() => {
    const { nodes: currentNodes, edges: currentEdges } = getGraphSnapshot();
    const { nodes: nextNodes, edges: nextEdges } = selectOnly(
      currentNodes,
      currentEdges,
      currentNodes.map((node) => node.id),
      currentEdges.map((edge) => edge.id),
    );
    setGraphState({ nodes: nextNodes, edges: nextEdges });
  }, []);

  const toggleBypassCore = useCallback(() => {
    const currentNodes = getGraphNodes();
    const plugins = getSelectedPluginNodes(currentNodes);
    if (plugins.length === 0) return; // silent no-op
    // Uniform: when every selected plugin is bypassed, enable all; otherwise
    // bypass all. One history entry covers the whole selection.
    const bypassed = !plugins.every((node) => node.data.bypassed === true);
    commitGraphHistory();
    const nextNodes = patchPluginNodeData(
      currentNodes,
      plugins.map((node) => node.id),
      { bypassed },
    );
    setGraphNodes(nextNodes);
  }, [commitGraphHistory]);

  const toggleParamConfigCore = useCallback(() => {
    const currentNodes = getGraphNodes();
    const plugins = getSelectedPluginNodes(currentNodes);
    if (plugins.length === 0) return; // silent no-op
    // Uniform toggle; deliberately no graph history (matches the single-node
    // configure behavior).
    const configureMode = !plugins.every((node) => node.data.configureMode === true);
    const nextNodes = patchPluginNodeData(
      currentNodes,
      plugins.map((node) => node.id),
      { configureMode },
    );
    setGraphNodes(nextNodes);
  }, []);

  const togglePluginEditorCore = useCallback(async () => {
    const plugins = getSelectedPluginNodes(getGraphNodes());
    if (plugins.length !== 1) return; // silent no-op
    const target = plugins[0];
    if (target.data.editorOpen) await closeEditor(target.id);
    else await openEditor(target.id, target.data.label);
  }, [closeEditor, openEditor]);

  const nudgeCore = useCallback((dx: number, dy: number) => {
    const currentNodes = getGraphNodes();
    const selectedIds = getSelectedNodeIds(currentNodes);
    if (selectedIds.length === 0) return; // silent no-op
    commitGraphHistory();
    const nextNodes = offsetNodePositions(currentNodes, selectedIds, dx, dy);
    setGraphNodes(nextNodes);
  }, [commitGraphHistory]);

  const previousParamPageCore = useCallback(() => {
    const plugins = getSelectedPluginNodes(getGraphNodes());
    if (plugins.length !== 1) return; // silent no-op
    pageChange(plugins[0].id, (plugins[0].data.currentPage ?? 0) - 1);
  }, [pageChange]);

  const nextParamPageCore = useCallback(() => {
    const plugins = getSelectedPluginNodes(getGraphNodes());
    if (plugins.length !== 1) return; // silent no-op
    pageChange(plugins[0].id, (plugins[0].data.currentPage ?? 0) + 1);
  }, [pageChange]);

  const renameSelectionCore = useCallback(() => {
    const targets = getSelectedCopyableNodes(getGraphNodes());
    if (targets.length !== 1) return; // silent no-op
    window.dispatchEvent(
      new CustomEvent<GraphRenameSelectedEventDetail>(GRAPH_RENAME_SELECTED_EVENT, {
        detail: { nodeId: targets[0].id },
      }),
    );
  }, []);

  const addIoNodeAtAnchorCore = useCallback(async (kind: "input" | "output") => {
    const anchor = viewportCenterAnchor();
    const offset = kind === "input" ? -IO_ANCHOR_HORIZONTAL_OFFSET : IO_ANCHOR_HORIZONTAL_OFFSET;
    await addIoNode(kind, { x: anchor.x + offset, y: anchor.y });
  }, [addIoNode, viewportCenterAnchor]);

  // ─── Public guarded entry points ──────────────────────────────────────────
  // Every exposed command (shortcut record AND context-menu actions) is
  // serialized through `runGuarded`: a second invocation while one is pending
  // is ignored, so capture/delete/paste transactions never overlap.

  const copyNodes = useCallback((nodeIds?: Iterable<string>) => {
    return runGuarded(() => copyNodesCore(nodeIds));
  }, [copyNodesCore, runGuarded]);

  const cutNodes = useCallback((nodeIds?: Iterable<string>) => {
    return runGuarded(() => cutNodesCore(nodeIds));
  }, [cutNodesCore, runGuarded]);

  const duplicateNodes = useCallback((nodeIds?: Iterable<string>) => {
    return runGuarded(() => duplicateNodesCore(nodeIds));
  }, [duplicateNodesCore, runGuarded]);

  const pasteAt = useCallback((anchorOverride?: FlowPosition) => {
    return runGuarded(() => pasteAtCore(anchorOverride));
  }, [pasteAtCore, runGuarded]);

  const deleteSelection = useCallback(() => {
    return runGuarded(deleteSelectionCore);
  }, [deleteSelectionCore, runGuarded]);

  const deleteEdge = useCallback((edgeId: string) => {
    return runGuarded(() => deleteEdgeCore(edgeId));
  }, [deleteEdgeCore, runGuarded]);

  const deleteNode = useCallback((nodeId: string) => {
    return runGuarded(() => deleteNodeCore(nodeId));
  }, [deleteNodeCore, runGuarded]);

  const undo = useCallback(() => {
    return runGuarded(undoCore);
  }, [runGuarded, undoCore]);

  const redo = useCallback(() => {
    return runGuarded(redoCore);
  }, [redoCore, runGuarded]);

  /** Stable per-command entry points for the shortcut layer. */
  const commands = useMemo<Record<GraphCommandId, () => void>>(() => ({
    undo: () => void undo(),
    redo: () => void redo(),
    copy: () => void copyNodes(),
    cut: () => void cutNodes(),
    paste: () => void pasteAt(),
    duplicate: () => void duplicateNodes(),
    "delete-selection": () => void deleteSelection(),
    "select-all": () => void runGuarded(selectAllCore),
    "save-preset": () => void runGuarded(() => savePreset()),
    "fit-view": () => void runGuarded(() => fitView()),
    "reset-zoom": () => void runGuarded(() => resetZoom()),
    "toggle-bypass": () => void runGuarded(toggleBypassCore),
    "focus-plugin-search": () => void runGuarded(() => focusPluginSearch()),
    "toggle-minimap": () => void runGuarded(() => toggleMiniMap()),
    "toggle-param-config": () => void runGuarded(toggleParamConfigCore),
    "toggle-plugin-editor": () => void runGuarded(togglePluginEditorCore),
    "open-settings": () => void runGuarded(() => openSettings()),
    "add-device-input": () => void runGuarded(() => addIoNodeAtAnchorCore("input")),
    "add-device-output": () => void runGuarded(() => addIoNodeAtAnchorCore("output")),
    "toggle-theme": () => void runGuarded(() => toggleTheme()),
    "clear-graph": () => void runGuarded(() => clearGraph()),
    "nudge-left": () => void runGuarded(() => nudgeCore(-NUDGE_STEP, 0)),
    "nudge-right": () => void runGuarded(() => nudgeCore(NUDGE_STEP, 0)),
    "nudge-up": () => void runGuarded(() => nudgeCore(0, -NUDGE_STEP)),
    "nudge-down": () => void runGuarded(() => nudgeCore(0, NUDGE_STEP)),
    "rename-selection": () => void runGuarded(renameSelectionCore),
    "previous-param-page": () => void runGuarded(previousParamPageCore),
    "next-param-page": () => void runGuarded(nextParamPageCore),
  }), [
    addIoNodeAtAnchorCore,
    clearGraph,
    copyNodes,
    cutNodes,
    deleteSelection,
    duplicateNodes,
    fitView,
    focusPluginSearch,
    nextParamPageCore,
    nudgeCore,
    openSettings,
    pasteAt,
    previousParamPageCore,
    redo,
    renameSelectionCore,
    resetZoom,
    runGuarded,
    savePreset,
    selectAllCore,
    toggleBypassCore,
    toggleMiniMap,
    toggleParamConfigCore,
    togglePluginEditorCore,
    toggleTheme,
    undo,
  ]);

  return {
    /** Shortcut dispatch record keyed by command ID. */
    commands,
    /** Explicit methods for context menus (target the context node by ID). */
    actions: {
      undo,
      redo,
      copyNodes,
      cutNodes,
      duplicateNodes,
      pasteAt,
      deleteEdge,
      deleteNode,
      deleteSelection,
    },
    hasInMemoryClipboard,
  };
}
