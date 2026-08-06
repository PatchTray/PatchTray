import type {
  DragEventHandler,
  MouseEventHandler,
  PointerEventHandler,
  RefObject,
} from "react";
import { memo, useMemo } from "react";
import {
  MiniMap,
  ReactFlow,
  SelectionMode,
  type Edge,
  type Node,
  type ReactFlowProps,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";

import type { PatchNodeData } from "../types";
import type { FlowInteraction } from "../tutorial/useTutorialBridge";
import { FloatingToolbar } from "./FloatingToolbar";
import { nodeTypes } from "./PatchNode";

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
  onUserCameraChange,
  onNodeDragStart,
  graphAnimationsEnabled,
}: GraphCanvasProps) {
  const renderedEdges = useMemo(
    () => graphAnimationsEnabled
      ? edges
      : edges.map((edge) => edge.animated ? { ...edge, animated: false } : edge),
    [edges, graphAnimationsEnabled],
  );

  return (
    <section
      ref={flowContainerRef}
      data-tour="canvas-drop"
      className="min-w-0 flex-1 speaker-grill relative"
      onDragOver={onDragOver}
      onDrop={onDrop}
      onPointerDownCapture={onPointerDownCapture}
      onContextMenu={onPaneContextMenu}
    >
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
        onInit={onInit}
        onMoveStart={(event) => {
          if (event) onUserCameraChange();
        }}
        onNodeDragStart={onNodeDragStart}
        onMove={(_, viewport) => {
          flowContainerRef.current?.classList.toggle("rf-zoomed-out", viewport.zoom <= 0.6);
        }}
        panOnDrag={flowInteraction.panOnDrag}
        selectionOnDrag={flowInteraction.selectionOnDrag}
        selectionMode={SelectionMode.Partial}
        multiSelectionKeyCode={["Shift", "Meta", "Control"]}
        deleteKeyCode={null}
        // PatchTray owns configurable keyboard commands (arrows/F2/Page keys), so disable
        // React Flow's native keyboard selection/movement to avoid double-handling.
        disableKeyboardA11y={true}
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
        {showMiniMap && <GraphMiniMap />}
      </ReactFlow>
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
