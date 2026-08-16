import { useCallback, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  addEdge,
  applyEdgeChanges,
  applyNodeChanges,
  reconnectEdge,
  type Connection,
  type Edge,
  type EdgeChange,
  type Node,
  type NodeChange,
  type ReactFlowProps,
} from "@xyflow/react";
import type { ToastOptions } from "../../components/AppToast";
import { meterStore } from "../../stores/meterStore";
import { parameterStore } from "../../stores/parameterStore";
import {
  getGraphNodes,
  getGraphSnapshot,
  setGraphEdges,
  setGraphNodes,
  setGraphState,
  useGraphStructureRevision,
} from "../../stores/graphStore";
import {
  getPluginParamCatalogParams,
  setPluginParamCatalogPending,
} from "../../stores/pluginParamCatalogStore";
import type { ParamPageGrid, PatchNodeData } from "../../types";
import {
  appendEmptyParamPage,
  clampParamPage,
  filterEligibleNodeParams,
  normalizeParamPages,
  resolveTotalParamPages,
  setParamPageGrid,
  edgeSignalKind,
  midiEdgePresentation,
} from "../../utils/graphUtils";
import {
  createGraphSnapshot,
  GraphHistory,
  type GraphSnapshot,
} from "../graphCommands";
import { resetPluginParamRequestState } from "../pluginParamRequests";
import { useParameterControls } from "./useParameterControls";

export type DeleteGraphElementsRequest = {
  nodeIds?: Iterable<string>;
  edgeIds?: Iterable<string>;
};

export type DeleteGraphElementsResult = {
  removedNodeIds: string[];
  removedEdgeIds: string[];
  protectedNodeIds: string[];
};

/**
 * Optional input to the history-aware deletion path.
 * `preCapturedStates` carries live engine state that was already captured by
 * the caller (copy/cut) so the deletion does not capture the same plugin IDs
 * twice. Absent IDs keep their current `node.data.state`.
 */
export type DeleteGraphElementsWithHistoryOptions = {
  preCapturedStates?: Record<string, string>;
};

type ShowToast = (message: string, options?: ToastOptions) => void;
type FlowProps = ReactFlowProps<Node<PatchNodeData>, Edge>;

/** Owns the generic graph editor; device binding and preset policy stay outside. */
export function useGraphEditor(showToast: ShowToast) {
  const edgeReconnectSuccessful = useRef(true);
  const {
    baselineFingerprintRef,
    paramsDirtyRef,
    suppressParamDirtyRef,
    suppressParamDirtyTimeoutRef,
    flushPendingParams,
    handleSetParam,
    cancelPendingParamsForNodes,
  } = useParameterControls();
  const structureRevision = useGraphStructureRevision();
  const setNodes = setGraphNodes;
  const setEdges = setGraphEdges;
  const onNodesChange = useCallback((changes: NodeChange<Node<PatchNodeData>>[]) => {
    setGraphNodes((current) => applyNodeChanges(changes, current));
  }, []);
  const onEdgesChange = useCallback((changes: EdgeChange<Edge>[]) => {
    setGraphEdges((current) => applyEdgeChanges(changes, current));
  }, []);

  /** Single stable undo/redo stack; one entry per user intent. */
  const historyRef = useRef(new GraphHistory());

  const runCommand = useCallback((command: () => Promise<unknown>) => {
    void command().catch((error) => {
      showToast(String(error).toLowerCase(), { type: "error" });
    });
  }, [showToast]);

  /**
   * Push a pre-change snapshot of the current graph and clear any redo branch.
   * Callers pass an explicit snapshot when they enhanced the state (e.g. with
   * live engine state) before mutating; otherwise the current refs are used.
   */
  const commitGraphHistory = useCallback((snapshot?: GraphSnapshot) => {
    const current = getGraphSnapshot();
    historyRef.current.push(
      snapshot ?? { nodes: current.nodes, edges: current.edges },
    );
  }, []);

  const clearGraphHistory = useCallback(() => {
    historyRef.current.clear();
  }, []);

  const canUndoGraph = useCallback(() => historyRef.current.canUndo, []);

  const canRedoGraph = useCallback(() => historyRef.current.canRedo, []);

  /**
   * Capture current engine plugin state for the supplied plugin IDs.
   * Pending throttled parameter writes are flushed first so the engine sees
   * recent knob changes. Throws on capture failure: destructive callers must
   * abort rather than proceed with stale state.
   */
  const capturePluginStates = useCallback(async (nodeIds: readonly string[]) => {
    if (nodeIds.length === 0) return {};
    await flushPendingParams();
    try {
      const states = await invoke<Record<string, string>>("capture_plugin_states", {
        nodeIds: Array.from(nodeIds),
      });
      return states ?? {};
    } catch (error) {
      throw new Error(`live state capture failed: ${String(error)}`);
    }
  }, [flushPendingParams]);

  /**
   * Patch live engine state strings into a snapshot's plugin nodes. IDs absent
   * from the map retain their existing `node.data.state` (the plugin may not
   * currently be instantiated on the engine).
   */
  const patchSnapshotStates = useCallback((snapshot: GraphSnapshot, states: Record<string, string>) => {
    const stateEntries = Object.entries(states);
    if (stateEntries.length === 0) return;
    const stateById = new Map(stateEntries);
    let changed = false;
    const nextNodes = snapshot.nodes.map((node) => {
      if (node.data.type !== "plugin") return node;
      const state = stateById.get(node.id);
      if (state === undefined || state === node.data.state) return node;
      changed = true;
      return { ...node, data: { ...node.data, state } };
    });
    if (changed) snapshot.nodes = nextNodes;
  }, []);

  const toggleBypass = useCallback((id: string) => {
    const target = getGraphNodes().find((node) => node.id === id);
    if (!target || target.data.type !== "plugin") return;
    const value = !target.data.bypassed;
    commitGraphHistory();
    setNodes((current) => current.map((node) =>
      node.id === id
        ? { ...node, data: { ...node.data, bypassed: value } }
        : node,
    ));
    void invoke("set_node_runtime_control", { nodeId: id, action: "bypass", value }).catch((error) => {
      setNodes((current) => current.map((node) =>
        node.id === id && node.data.bypassed === value
          ? { ...node, data: { ...node.data, bypassed: !value } }
          : node,
      ));
      showToast(`bypass failed: ${String(error).toLowerCase()}`, { type: "error" });
    });
  }, [commitGraphHistory, setNodes, showToast]);

  const toggleMute = useCallback((id: string) => {
    const target = getGraphNodes().find((node) => node.id === id);
    if (!target || target.data.type !== "plugin") return;
    const value = !target.data.muted;
    commitGraphHistory();
    setNodes((current) => current.map((node) =>
      node.id === id
        ? { ...node, data: { ...node.data, muted: value } }
        : node,
    ));
    void invoke("set_node_runtime_control", { nodeId: id, action: "mute", value }).catch((error) => {
      setNodes((current) => current.map((node) =>
        node.id === id && node.data.muted === value
          ? { ...node, data: { ...node.data, muted: !value } }
          : node,
      ));
      showToast(`mute failed: ${String(error).toLowerCase()}`, { type: "error" });
    });
  }, [commitGraphHistory, setNodes, showToast]);

  const renameNode = useCallback((id: string, label: string) => {
    const nextLabel = label.trim();
    if (!nextLabel) return;
    const target = getGraphNodes().find((node) => node.id === id);
    if (!target || target.data.label === nextLabel) return;
    commitGraphHistory();
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      return {
        ...node,
        data: node.data.type === "plugin"
          ? { ...node.data, label: nextLabel, pluginLabel: nextLabel }
          : { ...node.data, label: nextLabel },
      };
    }));
  }, [commitGraphHistory, setNodes]);

  /**
   * Idempotent resource cleanup for plugin nodes leaving the graph (deletion,
   * undo/redo transitions). Safe to call more than once per node: store
   * removals are no-ops for already-missing keys, and editor close is
   * best-effort via the existing runCommand pattern.
   */
  const cleanupRemovedPluginNodes = useCallback((removedNodes: readonly Node<PatchNodeData>[]) => {
    const removedPluginIds: string[] = [];
    for (const node of removedNodes) {
      if (node.data.type !== "plugin") continue;
      removedPluginIds.push(node.id);
      cancelPendingParamsForNodes([node.id]);
      for (const parameter of getPluginParamCatalogParams(node.id)) {
        const key = `${node.id}:${parameter.id}`;
        parameterStore.remove(key);
        meterStore.unsubscribe(key);
      }
      if (node.data.editorOpen) {
        runCommand(async () => {
          await invoke("close_plugin_editor", { nodeId: node.id });
        });
      }
    }
    // Removed plugins must forget any pending catalog/hydration requests and
    // hydrated knowledge so a reused/restored node ID can request metadata
    // again from scratch.
    if (removedPluginIds.length > 0) {
      resetPluginParamRequestState(removedPluginIds);
    }
  }, [cancelPendingParamsForNodes, runCommand]);

  /**
   * Synchronous, batch-capable graph deletion. Reads one atomic store snapshot
   * and publishes both collections together, so rapid consecutive commands
   * always operate on the freshest graph.
   * Invariants: unknown IDs are ignored, `deletable === false` nodes are
   * protected, at least one input and one output node always survive, and
   * every edge incident to a removed node is removed. No toast is shown here;
   * callers own feedback based on the returned result.
   */
  const deleteGraphElements = useCallback((request: DeleteGraphElementsRequest): DeleteGraphElementsResult => {
    const requestedNodeIds = new Set(Array.from(request.nodeIds ?? []));
    const requestedEdgeIds = new Set(Array.from(request.edgeIds ?? []));
    const { nodes: currentNodes, edges: currentEdges } = getGraphSnapshot();

    const protectedNodeIds: string[] = [];
    const removableIds = new Set<string>();

    // Partition requested nodes: unknown IDs are ignored; non-deletable nodes
    // are protected and reported; the rest are removal candidates.
    for (const node of currentNodes) {
      if (!requestedNodeIds.has(node.id)) continue;
      if (node.deletable === false) {
        protectedNodeIds.push(node.id);
      } else {
        removableIds.add(node.id);
      }
    }

    // I/O minimum-count rule: keep at least one input and one output. When a
    // request would remove every node of a kind, the earliest-in-graph-order
    // requested nodes are the ones kept (deterministic, not request order).
    for (const kind of ["input", "output"] as const) {
      const kindNodes = currentNodes.filter((node) => node.data.type === kind);
      const kindRequested = kindNodes.filter((node) => removableIds.has(node.id));
      const maxRemovable = Math.max(0, kindNodes.length - 1);
      const excess = kindRequested.length - maxRemovable;
      for (let index = 0; index < excess; index += 1) {
        const kept = kindRequested[index];
        removableIds.delete(kept.id);
        protectedNodeIds.push(kept.id);
      }
    }

    const removedNodeIds = currentNodes
      .filter((node) => removableIds.has(node.id))
      .map((node) => node.id);
    const removedNodeIdSet = new Set(removedNodeIds);

    // Explicitly requested edges plus every edge incident to a removed node.
    const removedEdgeIds = currentEdges
      .filter((edge) =>
        requestedEdgeIds.has(edge.id) ||
        removedNodeIdSet.has(edge.source) ||
        removedNodeIdSet.has(edge.target),
      )
      .map((edge) => edge.id);

    if (removedNodeIds.length > 0 || removedEdgeIds.length > 0) {
      const removedEdgeIdSet = new Set(removedEdgeIds);
      const removedNodes = currentNodes.filter((node) => removedNodeIdSet.has(node.id));
      const nextNodes = currentNodes.filter((node) => !removedNodeIdSet.has(node.id));
      const nextEdges = currentEdges.filter((edge) => !removedEdgeIdSet.has(edge.id));
      cleanupRemovedPluginNodes(removedNodes);
      setGraphState({ nodes: nextNodes, edges: nextEdges });
    }

    return { removedNodeIds, removedEdgeIds, protectedNodeIds };
  }, [cleanupRemovedPluginNodes]);

  /**
   * Apply a target snapshot as one transition: clean resources for plugin
   * nodes present in the current graph but absent from the target, then publish
   * one atomic graph state. Derived effects heal restored edge styling and
   * routing flags afterwards.
   */
  const applyGraphSnapshot = useCallback((snapshot: GraphSnapshot) => {
    const currentNodes = getGraphNodes();
    const currentById = new Map(currentNodes.map((node) => [node.id, node]));
    for (const node of snapshot.nodes) {
      if (node.data.type !== "plugin") continue;
      const current = currentById.get(node.id);
      if (!current || current.data.type !== "plugin" || current.data.path !== node.data.path) continue;
      for (const [action, field] of [["bypass", "bypassed"], ["mute", "muted"]] as const) {
        const value = Boolean(node.data[field]);
        if (Boolean(current.data[field]) === value) continue;
        void invoke("set_node_runtime_control", { nodeId: node.id, action, value }).catch((error) => {
          showToast(`${action} restore failed: ${String(error).toLowerCase()}`, { type: "error" });
        });
      }
    }
    const targetNodeIds = new Set(snapshot.nodes.map((node) => node.id));
    const removedNodes = currentNodes.filter((node) => !targetNodeIds.has(node.id));
    cleanupRemovedPluginNodes(removedNodes);
    const currentPluginPaths = new Map(
      currentNodes
        .filter((node) => node.data.type === "plugin")
        .map((node) => [node.id, node.data.path] as const),
    );
    const replacedPluginIds = snapshot.nodes
      .filter((node) =>
        node.data.type === "plugin" &&
        currentPluginPaths.has(node.id) &&
        currentPluginPaths.get(node.id) !== node.data.path)
      .map((node) => node.id);
    if (replacedPluginIds.length > 0) {
      resetPluginParamRequestState(replacedPluginIds);
    }
    for (const node of snapshot.nodes) {
      if (
        node.data.type === "plugin" &&
        (
          !currentPluginPaths.has(node.id) ||
          currentPluginPaths.get(node.id) !== node.data.path
        )
      ) {
        setPluginParamCatalogPending(node.id);
      }
    }
    setGraphState({ nodes: snapshot.nodes, edges: snapshot.edges });
  }, [cleanupRemovedPluginNodes, showToast]);

  /**
   * Move one step backward through history. Before mutating, the current
   * plugin instances that will disappear have their live state captured into
   * the current snapshot (stored on the redo stack). Capture failure aborts
   * the transition entirely.
   */
  const undoGraph = useCallback(async () => {
    const target = historyRef.current.peekUndo();
    if (!target) return;
    const initialGraph = getGraphSnapshot();
    const targetIds = new Set(target.nodes.map((node) => node.id));
    const disappearingPlugins = initialGraph.nodes
      .filter((node) => node.data.type === "plugin" && !targetIds.has(node.id))
      .map((node) => node.id);
    let capturedStates: Record<string, string> = {};
    if (disappearingPlugins.length > 0) {
      capturedStates = await capturePluginStates(disappearingPlugins);
    }
    // Latest semantics: history must store the graph that is actually being
    // replaced, including edits made while native state capture was pending.
    const latestGraph = getGraphSnapshot();
    const current = createGraphSnapshot(latestGraph.nodes, latestGraph.edges);
    patchSnapshotStates(current, capturedStates);
    const resolved = historyRef.current.undo(current);
    if (!resolved) return;
    applyGraphSnapshot(resolved);
  }, [applyGraphSnapshot, capturePluginStates, patchSnapshotStates]);

  /**
   * Move one step forward through history; mirror of `undoGraph` for the redo
   * stack.
   */
  const redoGraph = useCallback(async () => {
    const target = historyRef.current.peekRedo();
    if (!target) return;
    const initialGraph = getGraphSnapshot();
    const targetIds = new Set(target.nodes.map((node) => node.id));
    const disappearingPlugins = initialGraph.nodes
      .filter((node) => node.data.type === "plugin" && !targetIds.has(node.id))
      .map((node) => node.id);
    let capturedStates: Record<string, string> = {};
    if (disappearingPlugins.length > 0) {
      capturedStates = await capturePluginStates(disappearingPlugins);
    }
    // Latest semantics, matching undoGraph above.
    const latestGraph = getGraphSnapshot();
    const current = createGraphSnapshot(latestGraph.nodes, latestGraph.edges);
    patchSnapshotStates(current, capturedStates);
    const resolved = historyRef.current.redo(current);
    if (!resolved) return;
    applyGraphSnapshot(resolved);
  }, [applyGraphSnapshot, capturePluginStates, patchSnapshotStates]);

  /**
   * High-level, history-aware deletion used by every user-facing delete path
   * (keyboard delete, cut, context menu, node X button, I/O deletion, edge
   * disconnect). Builds a live-state-enhanced pre-change snapshot, runs the
   * low-level transition once, and pushes a single history entry when
   * something actually changed. Edge-only deletions never touch the engine.
   * Throws (after aborting) when live-state capture fails.
   */
  const deleteGraphElementsWithHistory = useCallback(async (
    request: DeleteGraphElementsRequest,
    options?: DeleteGraphElementsWithHistoryOptions,
  ): Promise<DeleteGraphElementsResult> => {
    const { nodes: currentNodes, edges: currentEdges } = getGraphSnapshot();
    const requestedNodeIds = new Set(Array.from(request.nodeIds ?? []));
    const requestedEdgeIds = new Set(Array.from(request.edgeIds ?? []));

    if (requestedNodeIds.size === 0 && requestedEdgeIds.size === 0) {
      return { removedNodeIds: [], removedEdgeIds: [], protectedNodeIds: [] };
    }

    const panicTargets = new Set<string>();
    for (const edge of currentEdges) {
      if (
        edgeSignalKind(edge) === "midi" &&
        (requestedEdgeIds.has(edge.id) || requestedNodeIds.has(edge.source) || requestedNodeIds.has(edge.target))
      ) {
        panicTargets.add(edge.target);
      }
    }
    await Promise.all(Array.from(panicTargets, (nodeId) =>
      invoke("midi_panic", { target: { kind: "plugin", node_id: nodeId } }).catch(() => undefined),
    ));

    // Only plugin instances that will actually disappear need live capture.
    const removablePluginIds = currentNodes
      .filter((node) =>
        requestedNodeIds.has(node.id) &&
        node.data.type === "plugin" &&
        node.deletable !== false,
      )
      .map((node) => node.id);

    const states: Record<string, string> = {};
    if (removablePluginIds.length > 0) {
      if (options?.preCapturedStates) {
        Object.assign(states, options.preCapturedStates);
      } else {
        Object.assign(states, await capturePluginStates(removablePluginIds));
      }
    }

    // Latest semantics: deleteGraphElements operates on the current store, so
    // capture the matching pre-delete history snapshot after all awaits.
    const latestGraph = getGraphSnapshot();
    const snapshot = createGraphSnapshot(latestGraph.nodes, latestGraph.edges);
    patchSnapshotStates(snapshot, states);

    const result = deleteGraphElements(request);
    if (result.removedNodeIds.length > 0 || result.removedEdgeIds.length > 0) {
      commitGraphHistory(snapshot);
    }
    return result;
  }, [capturePluginStates, commitGraphHistory, deleteGraphElements, patchSnapshotStates]);

  /**
   * User-facing single-node deletion (node X button, context menu). Routes
   * through the history-aware path so live state is captured and undo/redo
   * stay consistent. Errors surface through the shared toast channel.
   */
  const deletePlugin = useCallback((id: string) => {
    runCommand(async () => {
      await deleteGraphElementsWithHistory({ nodeIds: [id] });
    });
  }, [deleteGraphElementsWithHistory, runCommand]);

  const openEditor = useCallback((id: string, name?: string) => {
    runCommand(async () => {
      await invoke("open_plugin_editor", { nodeId: id, pluginName: name ?? id });
    });
  }, [runCommand]);

  const closeEditor = useCallback((id: string) => {
    runCommand(async () => {
      await invoke("close_plugin_editor", { nodeId: id });
    });
  }, [runCommand]);

  const toggleCollapse = useCallback((id: string) => {
    setNodes((current) => current.map((node) =>
      node.id === id
        ? { ...node, data: { ...node.data, collapsed: !node.data.collapsed } }
        : node,
    ));
  }, [setNodes]);

  const pageChange = useCallback((id: string, page: number) => {
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      const eligibleCount = filterEligibleNodeParams(getPluginParamCatalogParams(id)).length;
      const totalPages = resolveTotalParamPages(eligibleCount, node.data.pageCount);
      return {
        ...node,
        data: { ...node.data, currentPage: clampParamPage(page, totalPages) },
      };
    }));
  }, [setNodes]);

  const toggleConfigure = useCallback((id: string) => {
    setNodes((current) => current.map((node) =>
      node.id === id
        ? { ...node, data: { ...node.data, configureMode: !node.data.configureMode } }
        : node,
    ));
  }, [setNodes]);

  /**
   * Write one page's 6-slot grid. `null` clears that page back to
   * auto-population (per-page reset), which is distinct from an all-`-1`
   * grid that keeps the page explicitly empty.
   */
  const updateParamGrid = useCallback((id: string, page: number, grid: ParamPageGrid | null) => {
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      const existing = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const paramPages = setParamPageGrid(existing, page, grid);
      const { paramGrid: _legacy, ...data } = node.data;
      return { ...node, data: { ...data, paramPages } };
    }));
  }, [setNodes]);

  /**
   * Reset every page customization for a node: drop the page-aware grids and
   * the legacy flat grid, clear the user page floor, and return to page 0.
   * The node falls back to pure derived pagination over its curated params;
   * all other node data is preserved.
   */
  const resetParamPages = useCallback((id: string) => {
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      const { paramGrid: _legacy, paramPages: _pages, pageCount: _floor, ...data } = node.data;
      return { ...node, data: { ...data, currentPage: 0 } };
    }));
  }, [setNodes]);

  const addParamPage = useCallback((id: string) => {
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      const existing = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const eligibleCount = filterEligibleNodeParams(getPluginParamCatalogParams(id)).length;
      const { paramPages, pageCount, newPageIndex } = appendEmptyParamPage(
        existing,
        eligibleCount,
        node.data.pageCount,
      );
      const { paramGrid: _legacy, ...data } = node.data;
      return {
        ...node,
        data: { ...data, paramPages, pageCount, currentPage: newPageIndex },
      };
    }));
  }, [setNodes]);

  useEffect(() => {
    setGraphState((current) => {
      const { nodes, edges } = current;
      const nodeById = new Map(nodes.map((node) => [node.id, node]));
      const forward = new Map<string, string[]>();
      const backward = new Map<string, string[]>();
      for (const edge of edges) {
        if (edgeSignalKind(edge) !== "audio") continue;
        const outgoing = forward.get(edge.source);
        if (outgoing) outgoing.push(edge.target);
        else forward.set(edge.source, [edge.target]);
        const incoming = backward.get(edge.target);
        if (incoming) incoming.push(edge.source);
        else backward.set(edge.target, [edge.source]);
      }

      const traverse = (seeds: string[], adjacency: Map<string, string[]>) => {
        const seen = new Set(seeds);
        const queue = [...seeds];
        while (queue.length > 0) {
          for (const next of adjacency.get(queue.pop()!) ?? []) {
            if (seen.has(next)) continue;
            seen.add(next);
            queue.push(next);
          }
        }
        return seen;
      };
      const reachableFromInput = traverse(
        nodes.filter((node) => node.data.type === "input").map((node) => node.id),
        forward,
      );
      const canReachOutput = traverse(
        nodes.filter((node) => node.data.type === "output").map((node) => node.id),
        backward,
      );

      let nodesChanged = false;
      const nextNodes = nodes.map((node) => {
        if (node.data.type !== "plugin") return node;
        const isRouted = reachableFromInput.has(node.id) && canReachOutput.has(node.id);
        if (node.data.isRouted === isRouted) return node;
        nodesChanged = true;
        return { ...node, data: { ...node.data, isRouted } };
      });

      let edgesChanged = false;
      const nextEdges = edges.map((edge) => {
        if (edgeSignalKind(edge) === "midi") return edge;
        const sourceNode = nodeById.get(edge.source);
        if (!sourceNode) return edge;
        const sourceMuted = !!sourceNode.data.muted;
        const stroke = sourceMuted
          ? "#9ca3af"
          : sourceNode.data.type === "input" || sourceNode.data.bypassed
            ? "#ff6600"
            : "#00ff66";
        const animated = !sourceMuted;
        if (
          edge.animated === animated &&
          edge.style?.stroke === stroke &&
          edge.style?.strokeWidth === 2 &&
          edge.style?.strokeDasharray === "6, 4"
        ) return edge;
        edgesChanged = true;
        return {
          ...edge,
          animated,
          style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" },
        };
      });

      return {
        nodes: nodesChanged ? nextNodes : nodes,
        edges: edgesChanged ? nextEdges : edges,
      };
    });
  }, [structureRevision]);

  const attachPluginCallbacks = useCallback((flowNodes: Node<PatchNodeData>[]) => {
    let changed = false;
    const attachedNodes = flowNodes.map((node) => {
      if (node.data.type !== "plugin") {
        if (node.data.onRename === renameNode) return node;
        changed = true;
        return { ...node, data: { ...node.data, onRename: renameNode } };
      }

      const callbacksAttached =
        node.data.onRename === renameNode &&
        node.data.onToggleBypass === toggleBypass &&
        node.data.onToggleMute === toggleMute &&
        node.data.onDelete === deletePlugin &&
        node.data.onOpenEditor === openEditor &&
        node.data.onCloseEditor === closeEditor &&
        node.data.onToggleCollapse === toggleCollapse &&
        node.data.onPageChange === pageChange &&
        node.data.onToggleConfigure === toggleConfigure &&
        node.data.onUpdateParamGrid === updateParamGrid &&
        node.data.onAddParamPage === addParamPage &&
        node.data.onResetParamPages === resetParamPages &&
        node.data.onSetParam === handleSetParam;
      if (callbacksAttached) return node;

      changed = true;
      return {
        ...node,
        data: {
          ...node.data,
          onRename: renameNode,
          onToggleBypass: toggleBypass,
          onToggleMute: toggleMute,
          onDelete: deletePlugin,
          onOpenEditor: openEditor,
          onCloseEditor: closeEditor,
          onToggleCollapse: toggleCollapse,
          onPageChange: pageChange,
          onToggleConfigure: toggleConfigure,
          onUpdateParamGrid: updateParamGrid,
          onAddParamPage: addParamPage,
          onResetParamPages: resetParamPages,
          onSetParam: handleSetParam,
        },
      };
    });
    return changed ? attachedNodes : flowNodes;
  },
  [
    addParamPage,
    closeEditor,
    deletePlugin,
    handleSetParam,
    openEditor,
    pageChange,
    renameNode,
    resetParamPages,
    toggleBypass,
    toggleCollapse,
    toggleConfigure,
    toggleMute,
    updateParamGrid,
  ]);

  useEffect(() => {
    // Calling setNodes unconditionally schedules a second render pass on every
    // node change — including all ~60/sec of a node drag — because React has to
    // run the updater before it can discover the array came back identical.
    // Attachment is already idempotent, so check first and only commit when
    // something actually needs reattaching. The commit still goes through the
    // functional form so it cannot clobber a newer array.
    const nodes = getGraphNodes();
    if (attachPluginCallbacks(nodes) === nodes) return;
    setNodes((current) => attachPluginCallbacks(current));
  }, [attachPluginCallbacks, structureRevision, setNodes]);

  const onConnect = useCallback<NonNullable<FlowProps["onConnect"]>>((connection: Connection) => {
    if (connection.source === connection.target || !connection.sourceHandle || !connection.targetHandle) return;
    const { nodes, edges } = getGraphSnapshot();
    const sourceNode = nodes.find((node) => node.id === connection.source);
    const targetNode = nodes.find((node) => node.id === connection.target);
    const usesMidiHandle = connection.sourceHandle === "out-midi" || connection.targetHandle === "in-midi";
    if (usesMidiHandle) {
      const validShape =
        connection.sourceHandle === "out-midi" &&
        connection.targetHandle === "in-midi" &&
        sourceNode?.data.type === "midi_input" &&
        targetNode?.data.type === "plugin";
      if (!validShape) {
        showToast("the midi route is invalid: connect a midi input to a plugin midi port", { type: "warning" });
        return;
      }
      if (targetNode.data.midiCapabilities?.status !== "ready") {
        showToast(`${targetNode.data.label.toLowerCase()} midi capability is still pending`, { type: "warning" });
        return;
      }
      if (targetNode.data.midiCapabilities.accepts_midi !== true) {
        showToast(`${targetNode.data.label.toLowerCase()} does not accept midi input`, { type: "warning" });
        return;
      }
      if (edges.some((edge) => edge.source === connection.source && edge.target === connection.target && edgeSignalKind(edge) === "midi")) {
        showToast("the midi route is invalid: this route already exists", { type: "warning" });
        return;
      }
      commitGraphHistory();
      setEdges((current) => addEdge({
        ...connection,
        data: { kind: "midi" },
        ...midiEdgePresentation(),
      }, current));
      return;
    }
    // One history entry per connection, committed after validation and
    // immediately before the edge is added.
    commitGraphHistory();
    const sourceMuted = !!sourceNode?.data.muted;
    const stroke = sourceMuted ? "#9ca3af" : sourceNode?.data.type === "input" || sourceNode?.data.bypassed ? "#ff6600" : "#00ff66";
    setEdges((current) => addEdge({
      ...connection,
      data: { kind: "audio" },
      animated: !sourceMuted,
      style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" },
    }, current));
  }, [commitGraphHistory, setEdges, showToast]);

  const onReconnectStart = useCallback<NonNullable<FlowProps["onReconnectStart"]>>(() => {
    edgeReconnectSuccessful.current = false;
    // One entry for the whole reconnect gesture: a successful reconnect or a
    // drop-to-delete both land on this pre-gesture snapshot.
    commitGraphHistory();
  }, [commitGraphHistory]);

  const onReconnect = useCallback<NonNullable<FlowProps["onReconnect"]>>((oldEdge, connection) => {
    const wasMidi = edgeSignalKind(oldEdge) === "midi";
    const usesMidiHandle = connection.sourceHandle === "out-midi" || connection.targetHandle === "in-midi";
    const { nodes, edges } = getGraphSnapshot();
    const sourceNode = nodes.find((node) => node.id === connection.source);
    const targetNode = nodes.find((node) => node.id === connection.target);
    if (wasMidi !== usesMidiHandle || (wasMidi && (
      connection.sourceHandle !== "out-midi" ||
      connection.targetHandle !== "in-midi" ||
      sourceNode?.data.type !== "midi_input" ||
      targetNode?.data.type !== "plugin" ||
      targetNode.data.midiCapabilities?.status !== "ready" ||
      targetNode.data.midiCapabilities.accepts_midi !== true ||
      edges.some((edge) => edge.id !== oldEdge.id && edge.source === connection.source && edge.target === connection.target && edgeSignalKind(edge) === "midi")
    ))) {
      edgeReconnectSuccessful.current = true;
      showToast("the midi route is invalid", { type: "warning" });
      return;
    }
    edgeReconnectSuccessful.current = true;
    setEdges((current) => reconnectEdge(oldEdge, connection, current));
  }, [setEdges, showToast]);

  const onReconnectEnd = useCallback<NonNullable<FlowProps["onReconnectEnd"]>>((_, edge) => {
    if (!edgeReconnectSuccessful.current) {
      if (edgeSignalKind(edge) === "midi") {
        void invoke("midi_panic", {
          target: { kind: "plugin", node_id: edge.target },
        }).catch(() => {});
      }
      setEdges((current) => current.filter((candidate) => candidate.id !== edge.id));
    }
    edgeReconnectSuccessful.current = true;
  }, [setEdges]);

  return {
    setNodes,
    onNodesChange,
    setEdges,
    onEdgesChange,
    baselineFingerprintRef,
    paramsDirtyRef,
    suppressParamDirtyRef,
    suppressParamDirtyTimeoutRef,
    flushPendingParams,
    handleSetParam,
    renameNode,
    toggleBypass,
    toggleMute,
    deletePlugin,
    deleteGraphElements,
    deleteGraphElementsWithHistory,
    cleanupRemovedPluginNodes,
    commitGraphHistory,
    clearGraphHistory,
    canUndoGraph,
    canRedoGraph,
    undoGraph,
    redoGraph,
    capturePluginStates,
    openEditor,
    closeEditor,
    toggleCollapse,
    pageChange,
    toggleConfigure,
    updateParamGrid,
    addParamPage,
    resetParamPages,
    attachPluginCallbacks,
    onConnect,
    onReconnectStart,
    onReconnect,
    onReconnectEnd,
  };
}
