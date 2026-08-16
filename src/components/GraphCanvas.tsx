import type {
  DragEventHandler,
  MouseEventHandler,
  PointerEventHandler,
  RefObject,
} from "react";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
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
import {
  getGraphSnapshot,
  useGraphEdges,
  useGraphNodes,
  useGraphStructureRevision,
} from "../stores/graphStore";
import type { FlowInteraction } from "../tutorial/useTutorialBridge";
import { FloatingToolbar } from "./FloatingToolbar";
import {
  GRAPH_BORDER_COMPENSATION_MAX_ZOOM,
  GRAPH_MAX_ZOOM,
  GRAPH_MIN_ZOOM,
  GRAPH_WHEEL_ACCELERATION_RESET_MS,
  GRAPH_ZOOM_TRANSITION_OPTIONS,
  GraphZoomProvider,
  resolveAcceleratedGraphZoomStep,
  resolveGraphZoomTier,
  type GraphZoomTier,
} from "./GraphZoomContext";
import { nodeTypes } from "./PatchNode";
import { SemanticNodeInspector } from "./SemanticNodeInspector";

type FlowProps = ReactFlowProps<Node<PatchNodeData>, Edge>;

const GRAPH_WHEEL_DELTA_THRESHOLD = 50;
const GRAPH_MULTI_SELECTION_KEYS = ["Shift", "Meta", "Control"];

function findOnlySelectedNode(nodes: Node<PatchNodeData>[]): Node<PatchNodeData> | null {
  let selected: Node<PatchNodeData> | null = null;
  for (const node of nodes) {
    if (!node.selected) continue;
    if (selected) return null;
    selected = node;
  }
  return selected;
}

type GraphCanvasProps = {
  flowContainerRef: RefObject<HTMLElement | null>;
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
  midiLearnActive?: boolean;
};

export const GraphCanvas = memo(function GraphCanvas({
  flowContainerRef,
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
  midiLearnActive = false,
}: GraphCanvasProps) {
  const structureRevision = useGraphStructureRevision();
  const semanticGraph = useMemo(() => getGraphSnapshot(), [structureRevision]);
  const edges = useGraphEdges();
  const [zoomTier, setZoomTier] = useState<GraphZoomTier>("edit");
  const reactFlowRef = useRef<ReactFlowInstance<Node<PatchNodeData>, Edge> | null>(null);
  const wheelDeltaRef = useRef(0);
  const wheelZoomTargetRef = useRef<number | null>(null);
  const wheelAccelerationRef = useRef<{
    direction: "in" | "out" | null;
    consecutiveSteps: number;
    lastStepAt: number;
  }>({ direction: null, consecutiveSteps: 0, lastStepAt: 0 });
  const wheelIdleTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  // Edit-tier drag frames never consume selection details. Avoid executing a
  // memo callback on every controlled position update; overview keeps the
  // small, explicit semantic scan it needs for focus presentation.
  const selectedNode = zoomTier === "edit"
    ? null
    : findOnlySelectedNode(semanticGraph.nodes);
  const selectedNodeId = selectedNode?.id ?? null;

  // These read the live graph from the React Flow instance rather than the
  // `nodes`/`edges` props. React Flow hands back a new array on every pointer
  // move, so depending on the props here would give every drag frame a fresh
  // callback identity — which rebuilds `graphZoomContext` below and rerenders
  // every node through context, defeating PatchNode's memo comparator.
  const clearSelectedEdges = useCallback(() => {
    const changes = (reactFlowRef.current?.getEdges() ?? [])
      .filter((edge) => edge.selected)
      .map((edge) => ({ id: edge.id, type: "select" as const, selected: false }));
    if (changes.length > 0) onEdgesChange(changes);
  }, [onEdgesChange]);

  const selectNode = useCallback((nodeId: string) => {
    clearSelectedEdges();
    onNodesChange((reactFlowRef.current?.getNodes() ?? []).map((node) => ({
      id: node.id,
      type: "select" as const,
      selected: node.id === nodeId,
    })));
  }, [clearSelectedEdges, onNodesChange]);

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
    onNodesChange((reactFlowRef.current?.getNodes() ?? [])
      .filter((node) => node.selected)
      .map((node) => ({ id: node.id, type: "select" as const, selected: false })));
    focusNodeControl(restoreNodeId, zoomTier !== "edit");
  }, [clearSelectedEdges, focusNodeControl, onNodesChange, zoomTier]);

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

  /**
   * Marks the canvas as mid-gesture so the animated cable strokes can pause.
   * Toggled via classList rather than state for the same reason `rf-zoomed-out`
   * is: a gesture must not push a React render of its own.
   */
  const setInteracting = useCallback((active: boolean) => {
    flowContainerRef.current?.classList.toggle("rf-interacting", active);
  }, [flowContainerRef]);

  const handleNodeDragStart = useCallback(() => {
    setInteracting(true);
    onNodeDragStart();
  }, [onNodeDragStart, setInteracting]);

  const handleNodeDragStop = useCallback(() => {
    setInteracting(false);
  }, [setInteracting]);

  const handleMoveStart: NonNullable<FlowProps["onMoveStart"]> = useCallback((event) => {
    setInteracting(true);
    if (event) onUserCameraChange();
  }, [onUserCameraChange, setInteracting]);

  const handleMoveEnd = useCallback(() => {
    setInteracting(false);
  }, [setInteracting]);

  useEffect(() => () => { setInteracting(false); }, [setInteracting]);

  // Safety net: every gesture ends in a pointerup/cancel, so this clears the
  // flag even if React Flow skips onNodeDragStop or onMoveEnd (an interrupted
  // viewport transition can). Without it a missed callback would leave the
  // cables frozen for the rest of the session.
  useEffect(() => {
    const container = flowContainerRef.current;
    if (!container) return;
    const clear = () => { setInteracting(false); };
    window.addEventListener("pointerup", clear);
    window.addEventListener("pointercancel", clear);
    return () => {
      window.removeEventListener("pointerup", clear);
      window.removeEventListener("pointercancel", clear);
    };
  }, [flowContainerRef, setInteracting]);

  useEffect(() => () => {
    if (wheelIdleTimerRef.current !== null) clearTimeout(wheelIdleTimerRef.current);
  }, []);

  const handleWheel = useCallback((event: WheelEvent) => {
    if (!flowInteraction.zoomOnScroll || event.ctrlKey) return;

    const target = event.target instanceof Element ? event.target : null;
    if (target?.closest(".nowheel, .knob, input, select, textarea, [contenteditable='true']")) return;

    event.preventDefault();
    event.stopPropagation();

    const container = flowContainerRef.current;
    const instance = reactFlowRef.current;
    if (!container || !instance) return;

    const pageScale = Math.max(1, container.clientHeight);
    const normalizedDelta = event.deltaY * (
      event.deltaMode === WheelEvent.DOM_DELTA_LINE
        ? 16
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE
          ? pageScale
          : 1
    );
    if (normalizedDelta === 0) return;

    if (
      wheelDeltaRef.current !== 0 &&
      Math.sign(wheelDeltaRef.current) !== Math.sign(normalizedDelta)
    ) {
      wheelDeltaRef.current = 0;
    }
    wheelDeltaRef.current += normalizedDelta;

    if (wheelIdleTimerRef.current !== null) clearTimeout(wheelIdleTimerRef.current);
    wheelIdleTimerRef.current = setTimeout(() => {
      wheelDeltaRef.current = 0;
      wheelZoomTargetRef.current = null;
      wheelAccelerationRef.current = {
        direction: null,
        consecutiveSteps: 0,
        lastStepAt: 0,
      };
      wheelIdleTimerRef.current = null;
    }, GRAPH_WHEEL_ACCELERATION_RESET_MS);

    if (Math.abs(wheelDeltaRef.current) < GRAPH_WHEEL_DELTA_THRESHOLD) return;
    const direction = wheelDeltaRef.current < 0 ? "in" : "out";
    wheelDeltaRef.current = 0;

    const viewport = instance.getViewport();
    const baseZoom = wheelZoomTargetRef.current ?? viewport.zoom;
    const now = performance.now();
    const acceleration = wheelAccelerationRef.current;
    const continuingGesture = acceleration.direction === direction &&
      now - acceleration.lastStepAt <= GRAPH_WHEEL_ACCELERATION_RESET_MS;
    const consecutiveSteps = continuingGesture ? acceleration.consecutiveSteps : 0;
    const nextZoom = resolveAcceleratedGraphZoomStep(baseZoom, direction, consecutiveSteps);
    wheelAccelerationRef.current = {
      direction,
      consecutiveSteps: consecutiveSteps + 1,
      lastStepAt: now,
    };
    wheelZoomTargetRef.current = nextZoom;
    if (nextZoom === viewport.zoom) return;

    const bounds = container.getBoundingClientRect();
    const pointerX = event.clientX - bounds.left;
    const pointerY = event.clientY - bounds.top;
    const zoomRatio = nextZoom / viewport.zoom;
    onUserCameraChange();
    void instance.setViewport({
      x: pointerX - (pointerX - viewport.x) * zoomRatio,
      y: pointerY - (pointerY - viewport.y) * zoomRatio,
      zoom: nextZoom,
    }, GRAPH_ZOOM_TRANSITION_OPTIONS);
  }, [flowContainerRef, flowInteraction.zoomOnScroll, onUserCameraChange]);

  useEffect(() => {
    const container = flowContainerRef.current;
    if (!container) return;
    container.addEventListener("wheel", handleWheel, { capture: true, passive: false });
    return () => container.removeEventListener("wheel", handleWheel, { capture: true });
  }, [flowContainerRef, handleWheel]);

  const handleMove: NonNullable<FlowProps["onMove"]> = useCallback((_, viewport) => {
    const nextTier = resolveGraphZoomTier(viewport.zoom);
    setZoomTier((current) => current === nextTier ? current : nextTier);
    flowContainerRef.current?.classList.toggle(
      "rf-zoomed-out",
      viewport.zoom <= GRAPH_BORDER_COMPENSATION_MAX_ZOOM,
    );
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
          : "Edit mode. Node controls are available inline. Zoom below 50 percent for readable summaries and a full-size inspector."}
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
        <GraphFlowSurface
          flowProps={{
            onNodesChange,
            onEdgesChange,
            onConnect,
            onReconnect,
            onReconnectStart,
            onReconnectEnd,
            onEdgeContextMenu,
            onNodeContextMenu,
            edgesReconnectable: !midiLearnActive,
            nodesConnectable: !midiLearnActive,
            nodesDraggable: !midiLearnActive,
            reconnectRadius: 8,
            nodeTypes,
            onInit: handleInit,
            onMoveStart: handleMoveStart,
            onMoveEnd: handleMoveEnd,
            onNodeDragStart: handleNodeDragStart,
            onNodeDragStop: handleNodeDragStop,
            onMove: handleMove,
            panOnDrag: flowInteraction.panOnDrag,
            selectionOnDrag: flowInteraction.selectionOnDrag,
            selectionMode: SelectionMode.Partial,
            multiSelectionKeyCode: GRAPH_MULTI_SELECTION_KEYS,
            deleteKeyCode: null,
            // PatchTray's named inner controls own focus and its configurable
            // keymap owns movement; the anonymous wrapper stays out of tab order.
            nodesFocusable: false,
            disableKeyboardA11y: true,
            minZoom: GRAPH_MIN_ZOOM,
            maxZoom: GRAPH_MAX_ZOOM,
            zoomOnScroll: false,
            zoomOnPinch: flowInteraction.zoomOnPinch,
            zoomOnDoubleClick: flowInteraction.zoomOnDoubleClick,
          }}
          zoomTier={zoomTier}
          edges={renderedEdges}
          showMiniMap={showMiniMap}
          onToggleMiniMap={onToggleMiniMap}
          onUserCameraChange={onUserCameraChange}
          onClearSelection={clearSelection}
          onConfigureIoNode={onConfigureIoNode}
        />
      </GraphZoomProvider>
    </section>
  );
});

type ControlledFlowProps = Omit<FlowProps, "nodes" | "edges" | "children" | "className">;

type GraphFlowSurfaceProps = {
  flowProps: ControlledFlowProps;
  zoomTier: GraphZoomTier;
  edges: Edge[];
  showMiniMap: boolean;
  onToggleMiniMap: () => void;
  onUserCameraChange: () => void;
  onClearSelection: (nodeId: string) => void;
  onConfigureIoNode: (nodeId: string) => void;
};

/** The only position-subscribing render surface in the canvas module. */
const GraphFlowSurface = memo(function GraphFlowSurface({
  flowProps,
  zoomTier,
  edges,
  showMiniMap,
  onToggleMiniMap,
  onUserCameraChange,
  onClearSelection,
  onConfigureIoNode,
}: GraphFlowSurfaceProps) {
  const nodes = useGraphNodes();

  return (
    <ReactFlow
      {...flowProps}
      nodes={nodes}
      edges={edges}
      className="bg-transparent"
    >
      <FloatingToolbar
        showMiniMap={showMiniMap}
        onToggleMiniMap={onToggleMiniMap}
        onUserCameraChange={onUserCameraChange}
      />
      <GraphSemanticNodeInspector
        tier={zoomTier}
        onClearSelection={onClearSelection}
        onConfigureIoNode={onConfigureIoNode}
      />
      {showMiniMap && <GraphMiniMap />}
    </ReactFlow>
  );
});

/**
 * Semantic inspector data changes only when graph structure changes. Keeping
 * this subscription below GraphCanvas prevents position frames from executing
 * its catalog/discovery hook tree while preserving tear-safe graph reads.
 */
const GraphSemanticNodeInspector = memo(function GraphSemanticNodeInspector({
  tier,
  onClearSelection,
  onConfigureIoNode,
}: {
  tier: GraphZoomTier;
  onClearSelection: (nodeId: string) => void;
  onConfigureIoNode: (nodeId: string) => void;
}) {
  const structureRevision = useGraphStructureRevision();
  const graph = useMemo(() => getGraphSnapshot(), [structureRevision]);
  return (
    <SemanticNodeInspector
      nodes={graph.nodes}
      edges={graph.edges}
      tier={tier}
      onClearSelection={onClearSelection}
      onConfigureIoNode={onConfigureIoNode}
    />
  );
});

const GraphMiniMap = memo(function GraphMiniMap() {
  return (
    <div className="absolute bottom-4 right-4 z-50 flex w-[180px] select-none flex-col border border-[#e5e5e5]/15 bg-[#0a090d] font-mono text-tiny lowercase tracking-[0.08em] text-[#b2b2b2]">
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
});
