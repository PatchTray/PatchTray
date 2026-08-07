import type {
  DragEventHandler,
  MouseEventHandler,
  PointerEventHandler,
  RefObject,
} from "react";
import { memo, useCallback, useMemo, useRef, useState } from "react";
import {
  MiniMap,
  ReactFlow,
  SelectionMode,
  type Edge,
  type Node,
  type ReactFlowInstance,
  type ReactFlowProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";

import type { PatchNodeData } from "../types";
import type { FlowInteraction } from "../tutorial/useTutorialBridge";
import { FloatingToolbar } from "./FloatingToolbar";
import {
  GRAPH_MIN_ZOOM,
  GRAPH_OVERVIEW_MAX_ZOOM,
  GraphZoomProvider,
  resolveGraphZoomTier,
  type GraphZoomTier,
} from "./GraphZoomContext";
import { nodeTypes } from "./PatchNode";
import { SemanticNodeInspector } from "./SemanticNodeInspector";

type FlowProps = ReactFlowProps<Node<PatchNodeData>, Edge>;

type GraphCanvasProps = {
  flowContainerRef: RefObject<HTMLElement | null>;
  nodes: Node<PatchNodeData>[];
  edges: Edge[];
  onNodesChange: NonNullable<FlowProps["onNodesChange"]>;
  onEdgesChange: NonNullable<FlowProps["onEdgesChange"]>;
  onConnect: NonNullable<FlowProps["onConnect"]>;
  onReconnect: NonNullable<FlowProps["onReconnect"]>;
  onReconnectStart: NonNullable<FlowProps["onReconnectStart"]>;
  onReconnectEnd: NonNullable<FlowProps["onReconnectEnd"]>;
  onEdgeContextMenu: NonNullable<FlowProps["onEdgeContextMenu"]>;
  onNodeContextMenu: NonNullable<FlowProps["onNodeContextMenu"]>;
  onInit: NonNullable<FlowProps["onInit"]>;
  onDragOver: DragEventHandler<HTMLElement>;
  onDrop: DragEventHandler<HTMLElement>;
  onPointerDownCapture: PointerEventHandler<HTMLElement>;
  onPaneContextMenu: MouseEventHandler<HTMLElement>;
  flowInteraction: FlowInteraction;
  showMiniMap: boolean;
  onToggleMiniMap: () => void;
  onConfigureIoNode: (nodeId: string) => void;
  onUserCameraChange: () => void;
  /** Fired once per node-drag gesture, before the first position change. */
  onNodeDragStart: () => void;
  /** Enables the continuously animated signal-flow cable strokes. */
  graphAnimationsEnabled: boolean;
};

export const GraphCanvas = memo(function GraphCanvas({
  flowContainerRef,
  nodes,
  edges,
  onNodesChange,
  onEdgesChange,
  onConnect,
  onReconnect,
  onReconnectStart,
  onReconnectEnd,
  onEdgeContextMenu,
  onNodeContextMenu,
  onInit,
  onDragOver,
  onDrop,
  onPointerDownCapture,
  onPaneContextMenu,
  flowInteraction,
  showMiniMap,
  onToggleMiniMap,
  onConfigureIoNode,
  onUserCameraChange,
  onNodeDragStart,
  graphAnimationsEnabled,
}: GraphCanvasProps) {
  const [zoomTier, setZoomTier] = useState<GraphZoomTier>("edit");
  const reactFlowRef = useRef<ReactFlowInstance<Node<PatchNodeData>, Edge> | null>(null);
  const selectedNode = useMemo(() => {
    const selected = nodes.filter((node) => node.selected);
    return selected.length === 1 ? selected[0] : null;
  }, [nodes]);
  const selectedNodeId = selectedNode?.id ?? null;

  const clearSelectedEdges = useCallback(() => {
    const changes = edges
      .filter((edge) => edge.selected)
      .map((edge) => ({ id: edge.id, type: "select" as const, selected: false }));
    if (changes.length > 0) onEdgesChange(changes);
  }, [edges, onEdgesChange]);

  const selectNode = useCallback((nodeId: string) => {
    clearSelectedEdges();
    onNodesChange(nodes.map((node) => ({
      id: node.id,
      type: "select" as const,
      selected: node.id === nodeId,
    })));
  }, [clearSelectedEdges, nodes, onNodesChange]);

  const focusNodeControl = useCallback((nodeId: string, summary = false) => {
    const escapedId = typeof CSS !== "undefined" && CSS.escape ? CSS.escape(nodeId) : nodeId;
    const selector = summary
      ? `.react-flow__node[data-id="${escapedId}"] [data-semantic-node-primary]`
      : `.react-flow__node[data-id="${escapedId}"] [data-node-primary-focus]`;
    requestAnimationFrame(() => {
      (flowContainerRef.current?.querySelector(selector) as HTMLElement | null)?.focus();
    });
  }, [flowContainerRef]);

  const clearSelection = useCallback((restoreNodeId: string) => {
    clearSelectedEdges();
    onNodesChange(nodes
      .filter((node) => node.selected)
      .map((node) => ({ id: node.id, type: "select" as const, selected: false })));
    focusNodeControl(restoreNodeId, zoomTier !== "edit");
  }, [clearSelectedEdges, focusNodeControl, nodes, onNodesChange, zoomTier]);

  const zoomToNode = useCallback((nodeId: string) => {
    const instance = reactFlowRef.current;
    if (!instance) return;
    const bounds = instance.getNodesBounds([nodeId]);
    if (bounds.width <= 0 || bounds.height <= 0) return;
    onUserCameraChange();
    void instance.setCenter(
      bounds.x + bounds.width / 2,
      bounds.y + bounds.height / 2,
      { zoom: 1, duration: 220 },
    ).then(() => {
      focusNodeControl(nodeId);
    });
  }, [focusNodeControl, onUserCameraChange]);

  const handleInit = useCallback((instance: ReactFlowInstance<Node<PatchNodeData>, Edge>) => {
    reactFlowRef.current = instance;
    onInit(instance);
  }, [onInit]);

  const handleMove: NonNullable<FlowProps["onMove"]> = useCallback((_, viewport) => {
    const nextTier = resolveGraphZoomTier(viewport.zoom);
    setZoomTier((current) => current === nextTier ? current : nextTier);
    flowContainerRef.current?.classList.toggle("rf-zoomed-out", viewport.zoom <= GRAPH_OVERVIEW_MAX_ZOOM);
  }, [flowContainerRef]);

  const graphZoomContext = useMemo(() => ({
    tier: zoomTier,
    inspectedNodeId: zoomTier === "overview" ? selectedNodeId : null,
    selectNode,
    zoomToNode,
  }), [selectNode, selectedNodeId, zoomTier, zoomToNode]);

  const renderedEdges = useMemo(
    () => edges.map((edge) => {
      const focusRoute = zoomTier !== "edit" && selectedNodeId !== null;
      const connected = focusRoute && (edge.source === selectedNodeId || edge.target === selectedNodeId);
      const animated = graphAnimationsEnabled ? edge.animated : false;
      if (!focusRoute && animated === edge.animated) return edge;

      const currentStrokeWidth = Number(edge.style?.strokeWidth ?? 2);
      return {
        ...edge,
        animated,
        style: {
          ...edge.style,
          ...(focusRoute ? {
            opacity: connected ? 1 : 0.16,
            strokeWidth: connected ? Math.max(3.5, currentStrokeWidth) : currentStrokeWidth,
          } : {}),
        },
      };
    }),
    [edges, graphAnimationsEnabled, selectedNodeId, zoomTier],
  );

  return (
    <section
      ref={flowContainerRef}
      data-tour="canvas-drop"
      data-zoom-tier={zoomTier}
      aria-label="audio routing graph"
      aria-describedby="graph-zoom-help"
      className="min-w-0 flex-1 speaker-grill relative"
      onDragOver={onDragOver}
      onDrop={onDrop}
      onPointerDownCapture={onPointerDownCapture}
      onContextMenu={onPaneContextMenu}
    >
      <span id="graph-zoom-help" className="sr-only">
        {zoomTier === "overview"
          ? "Overview mode. Activate a node summary to use its full-size inspector, or press Enter to zoom in for editing."
          : "Edit mode. Node controls are available inline. Zoom to 60 percent or below for readable summaries and a full-size inspector."}
      </span>
      <span
        data-graph-inspector-status
        role="status"
        aria-live="polite"
        aria-atomic="true"
        className="sr-only"
      >
        {zoomTier === "overview" && selectedNode
          ? `${selectedNode.data.label} inspector open. Use the selected node inspector landmark, or press Enter on its summary to open the detailed view.`
          : ""}
      </span>
      <GraphZoomProvider value={graphZoomContext}>
        <ReactFlow
          nodes={nodes}
          edges={renderedEdges}
          onNodesChange={onNodesChange}
          onEdgesChange={onEdgesChange}
          onConnect={onConnect}
          onReconnect={onReconnect}
          onReconnectStart={onReconnectStart}
          onReconnectEnd={onReconnectEnd}
          onEdgeContextMenu={onEdgeContextMenu}
          onNodeContextMenu={onNodeContextMenu}
          edgesReconnectable
          reconnectRadius={8}
          nodeTypes={nodeTypes}
          onInit={handleInit}
          onMoveStart={(event) => {
            if (event) onUserCameraChange();
          }}
          onNodeDragStart={onNodeDragStart}
          onMove={handleMove}
          panOnDrag={flowInteraction.panOnDrag}
          selectionOnDrag={flowInteraction.selectionOnDrag}
          selectionMode={SelectionMode.Partial}
          multiSelectionKeyCode={["Shift", "Meta", "Control"]}
          deleteKeyCode={null}
          // PatchTray's named inner controls own focus and its configurable keymap owns
          // movement. The anonymous React Flow wrapper is removed from the tab order.
          nodesFocusable={false}
          disableKeyboardA11y={true}
          minZoom={GRAPH_MIN_ZOOM}
          zoomOnScroll={flowInteraction.zoomOnScroll}
          zoomOnPinch={flowInteraction.zoomOnPinch}
          zoomOnDoubleClick={flowInteraction.zoomOnDoubleClick}
          className="bg-transparent"
        >
          <FloatingToolbar
            showMiniMap={showMiniMap}
            onToggleMiniMap={onToggleMiniMap}
            onUserCameraChange={onUserCameraChange}
          />
          <SemanticNodeInspector
            nodes={nodes}
            edges={edges}
            tier={zoomTier}
            onClearSelection={clearSelection}
            onConfigureIoNode={onConfigureIoNode}
          />
          {showMiniMap && <GraphMiniMap />}
        </ReactFlow>
      </GraphZoomProvider>
    </section>
  );
});
function GraphMiniMap() {
  return (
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
  );
}
