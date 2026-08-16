import { memo } from "react";
import { Panel, useReactFlow, useViewport } from "@xyflow/react";

import {
  GRAPH_ZOOM_TRANSITION_OPTIONS,
  resolveGraphZoomStep,
} from "./GraphZoomContext";

interface FloatingToolbarProps {
  showMiniMap: boolean;
  onToggleMiniMap: () => void;
  /**
   * Fired before any camera control here runs. These reach React Flow as
   * programmatic viewport changes, so `onMoveStart` cannot tell them apart from
   * the app's own fits — the parent needs to hear about them directly.
   */
  onUserCameraChange?: () => void;
}

export const FloatingToolbar = memo(function FloatingToolbar({
  showMiniMap,
  onToggleMiniMap,
  onUserCameraChange,
}: FloatingToolbarProps) {
  const { zoomTo, setViewport, fitView } = useReactFlow();
  const { zoom, x, y } = useViewport();
  const zoomPercent = Math.round(zoom * 100);

  const changeZoom = (direction: "in" | "out") => {
    onUserCameraChange?.();
    void zoomTo(resolveGraphZoomStep(zoom, direction), GRAPH_ZOOM_TRANSITION_OPTIONS);
  };

  return (
    <Panel position="bottom-left" className="m-4 flex gap-2 select-none">
      {/* Zoom Control Pod */}
      <div className="flex items-center bg-[#0a090d] border border-[#e5e5e5]/15 h-7">
        <button
          onClick={() => changeZoom("out")}
          aria-label="zoom graph out"
          className="h-full px-2 text-tiny font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] border-r border-[#e5e5e5]/15 transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Zoom Out"
        >
          [ - ]
        </button>
        <button
          onClick={() => {
            onUserCameraChange?.();
            void setViewport({ zoom: 1, x, y }, GRAPH_ZOOM_TRANSITION_OPTIONS);
          }}
          aria-label={`reset graph zoom, current zoom ${zoomPercent} percent`}
          className="h-full px-2 text-tiny font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] border-r border-[#e5e5e5]/15 transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Reset Zoom to 100%"
        >
          [ {zoomPercent}% ]
        </button>
        <button
          onClick={() => changeZoom("in")}
          aria-label="zoom graph in"
          className="h-full px-2 text-tiny font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Zoom In"
        >
          [ + ]
        </button>
      </div>

      {/* View & Map Control Pod */}
      <div className="flex items-center bg-[#0a090d] border border-[#e5e5e5]/15 h-7">
        <button
          onClick={() => { onUserCameraChange?.(); void fitView({ duration: 200 }); }}
          aria-label="fit graph to viewport"
          className="h-full px-2.5 text-tiny font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] border-r border-[#e5e5e5]/15 transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Fit Graph to Viewport"
        >
          [ fit ]
        </button>
        <button
          onClick={onToggleMiniMap}
          aria-label={showMiniMap ? "hide graph minimap" : "show graph minimap"}
          className={`h-full px-2.5 text-tiny font-mono tracking-[0.08em] lowercase transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
            showMiniMap
              ? "text-[#ff6600] font-semibold"
              : "text-[#b2b2b2] hover:text-[#f5f5f5]"
          }`}
          title={showMiniMap ? "Hide Minimap" : "Show Minimap"}
        >
          [ map ]
        </button>
      </div>
      <span role="status" aria-live="polite" className="sr-only">
        Graph zoom {zoomPercent} percent.
      </span>
    </Panel>
  );
});
