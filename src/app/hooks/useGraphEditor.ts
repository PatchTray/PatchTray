import { useCallback, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  addEdge,
  reconnectEdge,
  useEdgesState,
  useNodesState,
  type Connection,
  type Edge,
  type Node,
  type ReactFlowProps,
} from "@xyflow/react";
import type { ToastOptions } from "../../components/AppToast";
import { meterStore } from "../../stores/meterStore";
import { parameterStore } from "../../stores/parameterStore";
import type { PatchNodeData } from "../../types";
import {
  appendEmptyParamPage,
  clampParamPage,
  filterEligibleNodeParams,
  normalizeParamPages,
  resolveTotalParamPages,
  setParamPageGrid,
} from "../../utils/graphUtils";
import { createInitialNodes } from "../graphModel";
import { useParameterControls } from "./useParameterControls";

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
  } = useParameterControls();
  const [nodes, setNodes, onNodesChange] = useNodesState<Node<PatchNodeData>>(createInitialNodes());
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);
  const nodesRef = useRef(nodes);
  const edgesRef = useRef(edges);

  useEffect(() => {
    nodesRef.current = nodes;
  }, [nodes]);

  useEffect(() => {
    edgesRef.current = edges;
  }, [edges]);

  const runCommand = useCallback((command: () => Promise<unknown>) => {
    void command().catch((error) => {
      showToast(String(error).toLowerCase(), { type: "error" });
    });
  }, [showToast]);

  const toggleBypass = useCallback((id: string) => {
    setNodes((current) => current.map((node) =>
      node.id === id
        ? { ...node, data: { ...node.data, bypassed: !node.data.bypassed } }
        : node,
    ));
  }, [setNodes]);

  const renameNode = useCallback((id: string, label: string) => {
    const nextLabel = label.trim();
    if (!nextLabel) return;
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      return {
        ...node,
        data: node.data.type === "plugin"
          ? { ...node.data, label: nextLabel, pluginLabel: nextLabel }
          : { ...node.data, label: nextLabel },
      };
    }));
  }, [setNodes]);

  const deletePlugin = useCallback((id: string) => {
    setNodes((current) => {
      const node = current.find((candidate) => candidate.id === id);
      for (const parameter of node?.data.params ?? []) {
        const key = `${id}:${parameter.id}`;
        parameterStore.remove(key);
        meterStore.unsubscribe(key);
      }
      return current.filter((candidate) => candidate.id !== id);
    });
    setEdges((current) => current.filter((edge) => edge.source !== id && edge.target !== id));
  }, [setEdges, setNodes]);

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
      const eligibleCount = filterEligibleNodeParams(node.data.params).length;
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

  const updateParamGrid = useCallback((id: string, page: number, grid: number[]) => {
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      const existing = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const paramPages = setParamPageGrid(existing, page, grid);
      const { paramGrid: _legacy, ...data } = node.data;
      return { ...node, data: { ...data, paramPages } };
    }));
  }, [setNodes]);

  const addParamPage = useCallback((id: string) => {
    setNodes((current) => current.map((node) => {
      if (node.id !== id) return node;
      const existing = normalizeParamPages(node.data.paramPages, node.data.paramGrid);
      const eligibleCount = filterEligibleNodeParams(node.data.params).length;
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
    let edgesChanged = false;
    let nodesChanged = false;
    const reachableFromInput = new Set(
      nodes.filter((node) => node.data.type === "input").map((node) => node.id),
    );
    let changed = true;
    while (changed) {
      changed = false;
      edges.forEach((edge) => {
        if (reachableFromInput.has(edge.source) && !reachableFromInput.has(edge.target)) {
          reachableFromInput.add(edge.target);
          changed = true;
        }
      });
    }

    const canReachOutput = new Set(
      nodes.filter((node) => node.data.type === "output").map((node) => node.id),
    );
    changed = true;
    while (changed) {
      changed = false;
      edges.forEach((edge) => {
        if (canReachOutput.has(edge.target) && !canReachOutput.has(edge.source)) {
          canReachOutput.add(edge.source);
          changed = true;
        }
      });
    }

    const nextNodes = nodes.map((node) => {
      if (node.data.type !== "plugin") return node;
      const isRouted = reachableFromInput.has(node.id) && canReachOutput.has(node.id);
      if (node.data.isRouted === isRouted) return node;
      nodesChanged = true;
      return { ...node, data: { ...node.data, isRouted } };
    });
    const nextEdges = edges.map((edge) => {
      const sourceNode = nodes.find((node) => node.id === edge.source);
      if (!sourceNode) return edge;
      const stroke = sourceNode.data.type === "input" || sourceNode.data.bypassed ? "#ff6600" : "#00ff66";
      if (
        edge.animated === true &&
        edge.style?.stroke === stroke &&
        edge.style?.strokeWidth === 2 &&
        edge.style?.strokeDasharray === "6, 4"
      ) {
        return edge;
      }
      edgesChanged = true;
      return {
        ...edge,
        animated: true,
        style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" },
      };
    });
    if (nodesChanged) setNodes(nextNodes);
    if (edgesChanged) setEdges(nextEdges);
  }, [edges, nodes, setEdges, setNodes]);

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
        node.data.onDelete === deletePlugin &&
        node.data.onOpenEditor === openEditor &&
        node.data.onCloseEditor === closeEditor &&
        node.data.onToggleCollapse === toggleCollapse &&
        node.data.onPageChange === pageChange &&
        node.data.onToggleConfigure === toggleConfigure &&
        node.data.onUpdateParamGrid === updateParamGrid &&
        node.data.onAddParamPage === addParamPage &&
        node.data.onSetParam === handleSetParam;
      if (callbacksAttached) return node;

      changed = true;
      return {
        ...node,
        data: {
          ...node.data,
          onRename: renameNode,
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
    toggleBypass,
    toggleCollapse,
    toggleConfigure,
    updateParamGrid,
  ]);

  useEffect(() => {
    setNodes((current) => attachPluginCallbacks(current));
  }, [attachPluginCallbacks, nodes, setNodes]);

  const onConnect = useCallback<NonNullable<FlowProps["onConnect"]>>((connection: Connection) => {
    if (connection.source === connection.target || !connection.sourceHandle || !connection.targetHandle) return;
    const sourceNode = nodes.find((node) => node.id === connection.source);
    const stroke = sourceNode?.data.type === "input" || sourceNode?.data.bypassed ? "#ff6600" : "#00ff66";
    setEdges((current) => addEdge({
      ...connection,
      animated: true,
      style: { stroke, strokeWidth: 2, strokeDasharray: "6, 4" },
    }, current));
  }, [nodes, setEdges]);

  const onReconnectStart = useCallback<NonNullable<FlowProps["onReconnectStart"]>>(() => {
    edgeReconnectSuccessful.current = false;
  }, []);

  const onReconnect = useCallback<NonNullable<FlowProps["onReconnect"]>>((oldEdge, connection) => {
    edgeReconnectSuccessful.current = true;
    setEdges((current) => reconnectEdge(oldEdge, connection, current));
  }, [setEdges]);

  const onReconnectEnd = useCallback<NonNullable<FlowProps["onReconnectEnd"]>>((_, edge) => {
    if (!edgeReconnectSuccessful.current) {
      setEdges((current) => current.filter((candidate) => candidate.id !== edge.id));
    }
    edgeReconnectSuccessful.current = true;
  }, [setEdges]);

  return {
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
  };
}
