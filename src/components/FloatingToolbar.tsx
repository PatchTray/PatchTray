import { Panel, useReactFlow, useViewport } from "@xyflow/react";

interface FloatingToolbarProps {
  showMiniMap: boolean;
  onToggleMiniMap: () => void;
}

export function FloatingToolbar({ showMiniMap, onToggleMiniMap }: FloatingToolbarProps) {
  const { zoomIn, zoomOut, setViewport, fitView } = useReactFlow();
  const { zoom, x, y } = useViewport();
  const zoomPercent = Math.round(zoom * 100);

  return (
    <Panel position="bottom-left" className="m-4 flex gap-2 select-none">
      {/* Zoom Control Pod */}
      <div className="flex items-center bg-[#0a090d] border border-[#e5e5e5]/15 h-7">
        <button
          onClick={() => { zoomOut(); }}
          className="h-full px-2 text-[9px] font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] border-r border-[#e5e5e5]/15 transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Zoom Out"
        >
          [ - ]
        </button>
        <button
          onClick={() => { setViewport({ zoom: 1, x, y }); }}
          className="h-full px-2 text-[9px] font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] border-r border-[#e5e5e5]/15 transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Reset Zoom to 100%"
        >
          [ {zoomPercent}% ]
        </button>
        <button
          onClick={() => { zoomIn(); }}
          className="h-full px-2 text-[9px] font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Zoom In"
        >
          [ + ]
        </button>
      </div>

      {/* View & Map Control Pod */}
      <div className="flex items-center bg-[#0a090d] border border-[#e5e5e5]/15 h-7">
        <button
          onClick={() => fitView({ duration: 200 })}
          className="h-full px-2.5 text-[9px] font-mono tracking-[0.08em] lowercase text-[#b2b2b2] hover:text-[#f5f5f5] border-r border-[#e5e5e5]/15 transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Fit Graph to Viewport"
        >
          [ fit ]
        </button>
        <button
          onClick={onToggleMiniMap}
          className={`h-full px-2.5 text-[9px] font-mono tracking-[0.08em] lowercase transition-colors cursor-pointer outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
            showMiniMap
              ? "text-[#ff6600] font-semibold"
              : "text-[#b2b2b2] hover:text-[#f5f5f5]"
          }`}
          title={showMiniMap ? "Hide Minimap" : "Show Minimap"}
        >
          [ map ]
        </button>
      </div>
    </Panel>
  );
}
