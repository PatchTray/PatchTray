import { useCallback, useMemo, useRef, useState } from "react";
import { readText, writeText } from "@tauri-apps/plugin-clipboard-manager";
import type { Edge, Node, ReactFlowInstance } from "@xyflow/react";
import type { DialogOptions } from "../../components/AppDialog";
import type { ToastOptions } from "../../components/AppToast";
import { FREE_TIER_VST3_NODE_LIMIT } from "../../constants";
import type { PatchNodeData, PluginLibraryItem } from "../../types";
import {
  createGraphClipboardPayload,
  decodeGraphClipboardPayload,
  encodeGraphClipboardPayload,
  materializeGraphClipboardPayload,
  type GraphClipboardPayload,
  type GraphCommandId,
} from "../graphCommands";
import {
  getNodeBounds,
  getSelectedEdgeIds,
  getSelectedNodeIds,
  getSelectedPluginNodes,
  selectOnly,
} from "../graphCommands";
import type { FlowPosition } from "../types";
import type {
  DeleteGraphElementsRequest,
  DeleteGraphElementsResult,
  DeleteGraphElementsWithHistoryOptions,
} from "./useGraphEditor";

type ShowToast = (message: string, options?: ToastOptions) => void;
type ShowAlert = (options: DialogOptions | string) => Promise<void>;

/** Horizontal/vertical cascade step for repeated pastes of the same content. */
const PASTE_CASCADE_STEP = 24;

/** In-memory fallback clipboard: survives native clipboard write failures. */
type GraphClipboardMemory = {
  text: string;
  payload: GraphClipboardPayload;
};

export type UseGraphCommandsOptions = {
  nodesRef: React.MutableRefObject<Node<PatchNodeData>[]>;
  edgesRef: React.MutableRefObject<Edge[]>;
  setNodes: (nodes: Node<PatchNodeData>[]) => void;
  setEdges: (edges: Edge[]) => void;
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
};

/**
 * Typed command execution for the graph: keyboard shortcuts, context menus
 * and any future toolbar all call these same functions. Every command reads
 * the current graph from refs at execution time, and async destructive
 * commands are serialized so a second invocation while one is pending is
 * ignored.
 */
export function useGraphCommands(options: UseGraphCommandsOptions) {
  const {
    nodesRef,
    edgesRef,
    setNodes,
    setEdges,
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
  } = options;

  const clipboardRef = useRef<GraphClipboardMemory | null>(null);
  const cascadeRef = useRef<{ text: string; offset: number } | null>(null);
  const busyRef = useRef(false);
  const [hasInMemoryClipboard, setHasInMemoryClipboard] = useState(false);

  /** Serialize async command bodies: never run overlapping transactions. */
  const runGuarded = useCallback(async (command: () => Promise<unknown>) => {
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

  /** Select the plugin nodes a command targets: explicit IDs or the current selection. */
  const resolveTargetPlugins = useCallback((nodeIds?: Iterable<string>) => {
    const currentNodes = nodesRef.current;
    if (nodeIds) {
      const requested = new Set(Array.from(nodeIds));
      return currentNodes.filter((node) => requested.has(node.id) && node.data.type === "plugin");
    }
    return getSelectedPluginNodes(currentNodes);
  }, [nodesRef]);

  /** Capture + build the clipboard payload for the supplied plugin nodes. */
  const buildClipboardPayload = useCallback(async (plugins: Node<PatchNodeData>[]) => {
    const states = await capturePluginStates(plugins.map((node) => node.id));
    return createGraphClipboardPayload(plugins, edgesRef.current, states);
  }, [capturePluginStates, edgesRef]);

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
    const currentNodes = nodesRef.current;
    const currentEdges = edgesRef.current;
    const insertedNodeIds = new Set(insertedNodes.map((node) => node.id));
    const insertedEdgeIds = new Set(insertedEdges.map((edge) => edge.id));
    const { nodes: nextNodes, edges: nextEdges } = selectOnly(
      [...currentNodes, ...insertedNodes],
      [...currentEdges, ...insertedEdges],
      insertedNodeIds,
      insertedEdgeIds,
    );
    nodesRef.current = nextNodes;
    edgesRef.current = nextEdges;
    setNodes(nextNodes);
    setEdges(nextEdges);
  }, [commitGraphHistory, nodesRef, edgesRef, setNodes, setEdges]);

  /** Free-tier capacity gate; identical dialog/license behavior to add-plugin. */
  const enforcePluginCapacity = useCallback(async (additional: number): Promise<boolean> => {
    if (isProActive) return true;
    const pluginCount = nodesRef.current.filter((node) => node.data.type === "plugin").length;
    if (pluginCount + additional <= FREE_TIER_VST3_NODE_LIMIT) return true;
    await showDialogAlert({
      title: "system // limit",
      message: `free tier is limited to ${FREE_TIER_VST3_NODE_LIMIT} vst3 nodes. unlock pro in settings to add unlimited nodes`,
      confirmLabel: "ok",
    });
    openLicenseSettings();
    return false;
  }, [isProActive, nodesRef, openLicenseSettings, showDialogAlert]);

  /** Validate that every payload plugin path exists in the current library. */
  const validatePayloadPaths = useCallback((payload: GraphClipboardPayload): boolean => {
    const libraryPaths = new Set(libraryPlugins.map((plugin) => plugin.path));
    const disabled = new Set(disabledPlugins);
    const invalid = payload.nodes.find((node) =>
      !libraryPaths.has(node.path) || disabled.has(node.path));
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
      nodesRef.current.filter((node) => node.data.type === "plugin"),
    );
    if (bounds) return { x: bounds.minX + 80, y: bounds.minY + 80 };
    return { x: 380, y: 140 };
  }, [nodesRef, reactFlowInstance]);

  // ─── Command cores (unguarded; serialized by the public wrappers below) ────

  const copyNodesCore = useCallback(async (nodeIds?: Iterable<string>) => {
    const plugins = resolveTargetPlugins(nodeIds);
    if (plugins.length === 0) return; // silent no-op
    const payload = await buildClipboardPayload(plugins);
    await storeClipboard(encodeGraphClipboardPayload(payload), payload);
  }, [buildClipboardPayload, resolveTargetPlugins, storeClipboard]);

  const cutNodesCore = useCallback(async (nodeIds?: Iterable<string>) => {
    const plugins = resolveTargetPlugins(nodeIds);
    if (plugins.length === 0) return; // silent no-op
    // Capture once: the payload and the deletion snapshot share these states.
    const states = await capturePluginStates(plugins.map((node) => node.id));
    const payload = createGraphClipboardPayload(plugins, edgesRef.current, states);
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
      { nodeIds: plugins.map((node) => node.id) },
      { preCapturedStates: states },
    );
    if (clipboardWriteFailed) {
      showToast("system clipboard is unavailable — cut kept in app memory", { type: "warning" });
    }
  }, [capturePluginStates, deleteGraphElementsWithHistory, edgesRef, showToast]);

  const duplicateNodesCore = useCallback(async (nodeIds?: Iterable<string>) => {
    const plugins = resolveTargetPlugins(nodeIds);
    if (plugins.length === 0) return; // silent no-op
    if (!(await enforcePluginCapacity(plugins.length))) return;
    const states = await capturePluginStates(plugins.map((node) => node.id));
    // Transient payload: never touches the OS or in-memory clipboard.
    const payload = createGraphClipboardPayload(plugins, edgesRef.current, states);
    const bounds = getNodeBounds(plugins);
    const anchor = bounds
      ? { x: bounds.minX + PASTE_CASCADE_STEP, y: bounds.minY + PASTE_CASCADE_STEP }
      : viewportCenterAnchor();
    const { nodes: freshNodes, edges: freshEdges } = materializeGraphClipboardPayload(payload, anchor);
    writeCluster(freshNodes, freshEdges);
  }, [
    capturePluginStates,
    edgesRef,
    enforcePluginCapacity,
    resolveTargetPlugins,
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
        showToast("clipboard unavailable — copy a plugin node first", { type: "warning" });
        return;
      }
      payload = memory.payload;
    }

    if (!validatePayloadPaths(payload)) return;
    if (!(await enforcePluginCapacity(payload.nodes.length))) return;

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
    const nodeIds = getSelectedNodeIds(nodesRef.current);
    const edgeIds = getSelectedEdgeIds(edgesRef.current);
    if (nodeIds.length === 0 && edgeIds.length === 0) return; // silent no-op
    const result = await deleteGraphElementsWithHistory({ nodeIds, edgeIds });
    if (result.protectedNodeIds.length > 0) {
      showToast("some elements are protected and were not deleted", { type: "warning" });
    }
  }, [deleteGraphElementsWithHistory, nodesRef, showToast]);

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
  }), [
    copyNodes,
    cutNodes,
    deleteSelection,
    duplicateNodes,
    pasteAt,
    redo,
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
