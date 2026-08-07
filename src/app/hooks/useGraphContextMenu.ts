import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type MouseEventHandler,
  type PointerEventHandler,
  type RefObject,
} from "react";
import type { Edge, Node, ReactFlowInstance } from "@xyflow/react";
import type { PatchNodeData, PluginLibraryItem } from "../../types";
import type { GraphContextMenuEvent, GraphContextMenuState } from "../types";
import { isEditableContextTarget } from "../graphModel";

const PANE_DRAG_THRESHOLD_PX = 8;

type UseGraphContextMenuOptions = {
  flowContainerRef: RefObject<HTMLElement | null>;
  reactFlowInstance: ReactFlowInstance<Node<PatchNodeData>, Edge> | null;
};

/** Owns graph/sidebar context-menu state and the pane's right-click dead zone. */
export function useGraphContextMenu({
  flowContainerRef,
  reactFlowInstance,
}: UseGraphContextMenuOptions) {
  const [contextMenu, setContextMenu] = useState<GraphContextMenuState | null>(null);
  const rightPressOriginRef = useRef<{ x: number; y: number } | null>(null);
  const panDeadZoneRef = useRef(false);

  const handleEdgeContextMenu = useCallback((event: GraphContextMenuEvent, edge: Edge) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    setContextMenu({
      type: "edge",
      x: event.clientX,
      y: event.clientY,
      targetId: edge.id,
    });
  }, []);

  const handleNodeContextMenu = useCallback((event: GraphContextMenuEvent, node: Node<PatchNodeData>) => {
    if (isEditableContextTarget(event.target)) return;
    event.preventDefault();
    setContextMenu({
      type: node.data.type === "input" || node.data.type === "output"
        ? "io-node"
        : node.data.type === "midi_input"
          ? "midi-node"
          : "plugin-node",
      x: event.clientX,
      y: event.clientY,
      targetId: node.id,
    });
  }, []);

  const handlePaneContextMenu = useCallback<MouseEventHandler<HTMLElement>>((event) => {
    const pane = flowContainerRef.current?.querySelector(".react-flow__pane");
    if (!pane || event.target !== pane || isEditableContextTarget(event.target)) return;

    const press = rightPressOriginRef.current;
    rightPressOriginRef.current = null;
    if (press && Math.hypot(event.clientX - press.x, event.clientY - press.y) > PANE_DRAG_THRESHOLD_PX) {
      return;
    }

    event.preventDefault();
    if (!reactFlowInstance) return;
    setContextMenu({
      type: "pane",
      x: event.clientX,
      y: event.clientY,
      flowPosition: reactFlowInstance.screenToFlowPosition({ x: event.clientX, y: event.clientY }),
    });
  }, [flowContainerRef, reactFlowInstance]);

  const handlePointerDownCapture = useCallback<PointerEventHandler<HTMLElement>>((event) => {
    if (event.button !== 2) return;
    rightPressOriginRef.current = { x: event.clientX, y: event.clientY };
    panDeadZoneRef.current = true;
  }, []);

  useEffect(() => {
    const onMouseMove = (event: MouseEvent) => {
      if (!panDeadZoneRef.current) return;
      const origin = rightPressOriginRef.current;
      if (!origin) return;
      if (Math.hypot(event.clientX - origin.x, event.clientY - origin.y) <= PANE_DRAG_THRESHOLD_PX) {
        event.stopImmediatePropagation();
        return;
      }
      panDeadZoneRef.current = false;
    };
    const leaveDeadZone = () => {
      panDeadZoneRef.current = false;
    };
    window.addEventListener("mousemove", onMouseMove, true);
    window.addEventListener("mouseup", leaveDeadZone, true);
    window.addEventListener("blur", leaveDeadZone);
    return () => {
      window.removeEventListener("mousemove", onMouseMove, true);
      window.removeEventListener("mouseup", leaveDeadZone, true);
      window.removeEventListener("blur", leaveDeadZone);
    };
  }, []);

  const handleSidebarPluginContextMenu = useCallback((
    event: React.MouseEvent,
    plugin: PluginLibraryItem,
  ) => {
    event.preventDefault();
    setContextMenu({
      type: "sidebar-plugin",
      x: event.clientX,
      y: event.clientY,
      plugin,
    });
  }, []);

  return {
    contextMenu,
    setContextMenu,
    handleEdgeContextMenu,
    handleNodeContextMenu,
    handlePaneContextMenu,
    handlePointerDownCapture,
    handleSidebarPluginContextMenu,
  };
}
