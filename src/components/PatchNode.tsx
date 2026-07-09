import { useCallback, useEffect, useState, type CSSProperties } from "react";
import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";

import type { PatchNodeData, ParamDescriptor } from "../types";
import { ParamWidget } from "./controls/ParamWidget";
import { parameterStore } from "../stores/parameterStore";

const PORT_BASE_CLASS =
  "!w-3 !h-3 !rounded-none !bg-[#f5f5f5] !border !border-[#e5e5e5]/30 !shadow-none !flex !items-center !justify-center !cursor-pointer hover:!bg-[#ff6600] !transition-colors !border-solid !opacity-100";

function JackInner() {
  return <span className="w-1 h-1 rounded-none bg-[#0f0e12] block pointer-events-none" />;
}

/** Plays the node entrance animation once on mount, then removes the class. */
function useNodeEntrance() {
  const [entering, setEntering] = useState(true);
  const onAnimationEnd = useCallback(() => { setEntering(false); }, []);
  return { entering, onAnimationEnd };
}

export function PatchNode({ id, data }: NodeProps<Node<PatchNodeData>>) {
  const isInput = data.type === "input";
  const isOutput = data.type === "output";

  const driverName = data.driverName || (data.driverName === "" ? "" : "No device open");
  const statusRunning = data.driverName && data.driverName !== "No ASIO device open" && data.driverName !== "";

  // Hydrate parameter store with current values from descriptors
  useEffect(() => {
    if (data.params) {
      for (const p of data.params) {
        parameterStore.hydrate(`${id}:${p.id}`, p.currentValueNormalized);
      }
    }
  }, [id, data.params]);

  if (isInput) {
    return (
      <div className="node-card w-48 flex flex-col select-none">
        {/* Header */}
        <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] cursor-grab active:cursor-grabbing">
          <div className="flex items-center gap-1.5">
            <div className={`te-led w-1.5 h-1.5 rounded-none ${statusRunning ? "bg-[#00ff66]" : "bg-[#1a1a1a]"}`}></div>
            <span className="font-mono text-[10px] tracking-[0.08em] lowercase text-[#f5f5f5]">
              {data.label.toLowerCase()}
            </span>
          </div>
        </div>
        {/* Body */}
        <div className="px-3 py-3 flex flex-col gap-3">
          <div>
            <div className="font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em]">source</div>
            <div className="text-xs text-[#f5f5f5] font-medium truncate" title={driverName}>
              {driverName}
            </div>
          </div>
          <div>
            <div className="font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em]">status</div>
            <div className={`text-xs font-medium flex items-center gap-1 ${statusRunning ? "text-[#00ff66]" : "text-[#b2b2b2]"}`}>
              {statusRunning ? "[ active ]" : "[ idle ]"}
            </div>
          </div>

          <div className="border-t border-[#e5e5e5]/10 pt-3 mt-1">
            <div className="font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em] mb-1">output</div>
            <div className="text-xs text-[#f5f5f5] font-mono relative">
              {data.portType === "mono" ? "mono" : "stereo"}
              {data.selectedChannels && data.selectedChannels.length > 0 && (
                <span className="text-[#b2b2b2]"> · ch {data.selectedChannels.map((c) => c + 1).join("+")}</span>
              )}
              <Handle
                id="out-stereo"
                type="source"
                position={Position.Right}
                className={PORT_BASE_CLASS}
                style={{ right: "-18px", top: "50%", transform: "translateY(-50%)" }}
              >
                <JackInner />
              </Handle>
            </div>
          </div>
        </div>
      </div>
    );
  }

  if (isOutput) {
    return (
      <div className="node-card w-48 flex flex-col select-none">
        {/* Header */}
        <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#e5e5e5]/10 bg-[#0a090d] cursor-grab active:cursor-grabbing">
          <div className="flex items-center gap-1.5">
            <div className={`te-led w-1.5 h-1.5 rounded-none ${statusRunning ? "bg-[#00ff66]" : "bg-[#1a1a1a]"}`}></div>
            <span className="font-mono text-[10px] tracking-[0.08em] lowercase text-[#f5f5f5]">
              {data.label.toLowerCase()}
            </span>
          </div>
        </div>
        {/* Body */}
        <div className="px-3 py-3 flex flex-col gap-3">
          <div>
            <div className="font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em]">destination</div>
            <div className="text-xs text-[#f5f5f5] font-medium truncate" title={driverName}>
              {driverName}
            </div>
          </div>
          <div>
            <div className="font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em]">status</div>
            <div className={`text-xs font-medium flex items-center gap-1 ${statusRunning ? "text-[#00ff66]" : "text-[#b2b2b2]"}`}>
              {statusRunning ? "[ active ]" : "[ idle ]"}
            </div>
          </div>

          <div className="border-t border-[#e5e5e5]/10 pt-3 mt-1">
            <div className="font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em] mb-1">input</div>
            <div className="text-xs text-[#f5f5f5] font-mono relative">
              {data.portType === "mono" ? "mono" : "stereo"}
              {data.selectedChannels && data.selectedChannels.length > 0 && (
                <span className="text-[#b2b2b2]"> · ch {data.selectedChannels.map((c) => c + 1).join("+")}</span>
              )}
              <Handle
                id="in-stereo"
                type="target"
                position={Position.Left}
                className={PORT_BASE_CLASS}
                style={{ left: "-18px", top: "50%", transform: "translateY(-50%)" }}
              >
                <JackInner />
              </Handle>
            </div>
          </div>
        </div>
      </div>
    );
  }

  // Redesigned Plugin type node
  const isBypassed = data.bypassed ?? false;
  const isRouted = data.isRouted ?? false;

  let ledStyle: CSSProperties = {
    backgroundColor: "#1a1a1a",
  };

  if (isBypassed) {
    // Bypassed (Orange)
    ledStyle = {
      backgroundColor: "#ff6600",
    };
  } else if (isRouted) {
    // Active and routed (Green)
    ledStyle = {
      backgroundColor: "#00ff66",
    };
  }
  // Otherwise it stays gray (unrouted, not bypassed)

  // Filter to eligible params (exclude Hidden, Bypass, and Preset)
  const eligibleParams = (data.params || []).filter((p) => {
    const isExcludedWidget = p.widgetType === "Hidden" || p.widgetType === "Bypass" || p.widgetType === "Preset";
    const titleLower = p.title.toLowerCase();
    const isBypassByName = titleLower === "bypass" || titleLower === "master bypass";
    const isMidi = titleLower.startsWith("midi ") || titleLower.includes("midi cc") || titleLower === "midi" || /^cc\s*\d+$/.test(titleLower);
    return !isExcludedWidget && !isBypassByName && !isMidi;
  });

  // Promote params whose title matches common names
  const COMMON_NAMES = [
    "gain", "output", "mix", "drive", "cutoff", "frequency",
    "resonance", "threshold", "ratio", "attack", "release",
    "volume", "pan"
  ];

  const matchesCommon = (title: string) => {
    const lowerTitle = title.toLowerCase();
    return COMMON_NAMES.some((name) => lowerTitle.includes(name));
  };

  const orderedParams = [...eligibleParams].sort((a, b) => {
    const aMatch = matchesCommon(a.title);
    const bMatch = matchesCommon(b.title);
    if (aMatch && !bMatch) return -1;
    if (!aMatch && bMatch) return 1;
    return 0;
  });

  const currentPage = data.currentPage || 0;
  const totalPages = Math.max(1, Math.ceil(orderedParams.length / 6));

  const gridSlots: (ParamDescriptor | null)[] = Array(6).fill(null);

  // Use the auto-populated grid as the baseline if user hasn't configured anything yet
  const autoGridIds: number[] = Array(6).fill(-1);
  const pageParams = orderedParams.slice(currentPage * 6, currentPage * 6 + 6);
  for (let i = 0; i < 6; i++) {
    if (pageParams[i]) autoGridIds[i] = pageParams[i].id;
  }

  const isUserConfigured = data.paramGrid && data.paramGrid.length > 0;
  const currentGrid = isUserConfigured ? data.paramGrid! : autoGridIds;
  
  if (isUserConfigured) {
    for (let i = 0; i < 6; i++) {
      const paramId = data.paramGrid![i];
      if (paramId !== undefined && paramId !== -1) {
        const found = (data.params || []).find((p) => p.id === paramId);
        gridSlots[i] = found || null;
      }
    }
  } else {
    for (let i = 0; i < 6; i++) {
      gridSlots[i] = pageParams[i] || null;
    }
  }

  const [draggedIndex, setDraggedIndex] = useState<number | null>(null);
  const [addingAtIndex, setAddingAtIndex] = useState<number | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const { entering: nodeEntering, onAnimationEnd: onNodeAnimationEnd } = useNodeEntrance();

  const availableParams = eligibleParams.filter((p) => !currentGrid.includes(p.id));

  const handleDragStart = (e: React.DragEvent, index: number) => {
    if (!data.configureMode) return;
    setDraggedIndex(index);
    e.dataTransfer.effectAllowed = "move";
    e.dataTransfer.setData("text/plain", index.toString());
  };

  const handleDragOver = (e: React.DragEvent) => {
    if (!data.configureMode) return;
    e.preventDefault();
    e.dataTransfer.dropEffect = "move";
  };

  const handleDrop = (e: React.DragEvent, dropIndex: number) => {
    if (!data.configureMode) return;
    e.preventDefault();
    if (draggedIndex === null || draggedIndex === dropIndex) {
      setDraggedIndex(null);
      return;
    }

    const nextGrid = [...currentGrid];
    // Swap the elements
    const temp = nextGrid[draggedIndex];
    nextGrid[draggedIndex] = nextGrid[dropIndex];
    nextGrid[dropIndex] = temp;

    data.onUpdateParamGrid?.(id, nextGrid);
    setDraggedIndex(null);
  };

  const handleRemove = (index: number) => {
    const nextGrid = [...currentGrid];
    nextGrid[index] = -1;
    data.onUpdateParamGrid?.(id, nextGrid);
  };

  const handleAddParam = (slotIndex: number, paramId: number) => {
    const nextGrid = [...currentGrid];
    nextGrid[slotIndex] = paramId;
    data.onUpdateParamGrid?.(id, nextGrid);
    setAddingAtIndex(null);
  };

  const onCommitParam = (paramId: number, valueNorm: number) => {
    parameterStore.update(`${id}:${paramId}`, valueNorm);
    data.onSetParam?.(id, paramId, valueNorm);
  };

  return (
    <div
      className={`node-card w-80 flex flex-col select-none relative transition-colors duration-200 ${
        nodeEntering ? "node-entering" : ""
      } ${
        data.configureMode
          ? "border-[#ff6600]/50"
          : ""
      }`}
      onAnimationEnd={onNodeAnimationEnd}
    >
      {addingAtIndex !== null && data.configureMode && (
        <div className="fixed inset-0 z-40" onClick={() => { setAddingAtIndex(null); setSearchQuery(""); }} />
      )}

      {/* TODO: Large variant - widen to 340px if labels overflow */}

      {/* Header (36px) — Left: non-clickable LED + plugin name. Right: flat bypass icon, settings (GUI), delete. */}
      <div className="node-header h-[36px] flex items-center justify-between px-3 border-b border-[#e5e5e5]/10 bg-[#0a090d] cursor-grab active:cursor-grabbing">
        {/* Left: status LED + plugin name (no longer centered) */}
        <div className="flex items-center gap-2 min-w-0">
          <div
            className="te-led w-3 h-3 rounded-none flex-shrink-0"
            style={ledStyle}
            aria-label={isBypassed ? "Bypassed" : isRouted ? "Active" : "Disconnected"}
          />
          <span
            className="font-mono text-[10px] tracking-[0.08em] lowercase text-[#f5f5f5] truncate"
            title={data.label}
          >
            {data.label.toLowerCase()}
          </span>
        </div>

        {/* Right: flat bypass + settings (GUI) + delete */}
        <div className="flex items-center gap-2.5 nodrag flex-shrink-0">
          {/* Flat bypass icon — no background chrome, just hover color */}
          <button
            onClick={() => data.onToggleBypass?.(id)}
            className={`font-mono text-[9px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              isBypassed
                ? "text-[#ff6600]"
                : "text-[#b2b2b2] hover:text-[#f5f5f5]"
            }`}
            title={isBypassed ? "Activate Plugin (Unbypass)" : "Bypass Plugin"}
            aria-label={isBypassed ? "Unbypass" : "Bypass"}
          >
            {isBypassed ? "[ byp ]" : "[ on ]"}
          </button>

          {/* Settings icon — replaces the old GUI/Sliders button */}
          <button
            onClick={() => {
              if (data.editorOpen) {
                data.onCloseEditor?.(id);
              } else {
                data.onOpenEditor?.(id, data.label);
              }
            }}
            className={`font-mono text-[9px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              data.editorOpen ? "text-[#00ff66]" : "text-[#b2b2b2] hover:text-[#f5f5f5]"
            }`}
            title={data.editorOpen ? "Close GUI" : "Open GUI"}
            aria-label={data.editorOpen ? "Close GUI" : "Open GUI"}
          >
            [ gui ]
          </button>

          <button
            onClick={() => data.onDelete?.(id)}
            className="font-mono text-[9px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#ef4444] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
            title="Delete Plugin"
            aria-label="Delete Plugin"
          >
            [ × ]
          </button>
        </div>
      </div>

      {/* Body (~140px) */}
      <div className="flex-1 flex flex-col">
        <div className="grid grid-cols-2 gap-x-4 gap-y-3 p-4 place-items-center">
          {gridSlots.map((slot, index) => {
            if (slot) {
              return (
                  <div
                    key={slot.id}
                    draggable={data.configureMode}
                    onDragStart={(e) => handleDragStart(e, index)}
                    onDragOver={handleDragOver}
                    onDrop={(e) => handleDrop(e, index)}
                    className={`w-full h-[84px] flex flex-col items-center justify-center transition-[border-color,background-color,opacity] duration-150 relative nodrag ${
                      data.configureMode 
                        ? "border border-dashed border-[#e5e5e5]/15 rounded-none bg-[#0a090d]/50 hover:border-[#ff6600]/50 cursor-grab active:cursor-grabbing" 
                        : ""
                    } ${
                      draggedIndex === index && data.configureMode ? "opacity-30" : ""
                    }`}
                  >
                    {data.configureMode && (
                      <button
                        onClick={(e) => {
                          e.stopPropagation();
                          handleRemove(index);
                        }}
                        className="absolute top-1 right-1 font-mono text-[8px] text-[#b2b2b2] hover:text-[#ef4444] bg-[#0a090d] transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                        title="Remove Parameter"
                      >
                        [ × ]
                      </button>
                    )}
                    <ParamWidget
                      nodeId={id}
                      param={slot}
                      onCommit={(v) => onCommitParam(slot.id, v)}
                    />
                  </div>
              );
            } else {
              if (!data.configureMode) return null;
              
              return (
                <div
                  key={`empty-${index}`}
                  draggable={data.configureMode}
                  onDragStart={(e) => handleDragStart(e, index)}
                  onDragOver={handleDragOver}
                  onDrop={(e) => handleDrop(e, index)}
                  onClick={() => {
                    if (addingAtIndex !== index) {
                      setSearchQuery("");
                      setAddingAtIndex(index);
                    }
                  }}
                  className={`w-full h-[84px] flex flex-col items-center justify-center rounded-none border border-dashed transition-[border-color,background-color,opacity] duration-150 border-[#ff6600] bg-[#ff6600]/5 hover:bg-[#ff6600]/10 cursor-pointer text-[#ff6600] nodrag relative ${
                    draggedIndex === index && data.configureMode ? "opacity-30" : ""
                  }`}
                  title="Empty Parameter Slot"
                >
                  <span className="font-mono text-[10px] leading-none pointer-events-none">[ + ]</span>
                  <span className="text-[7px] font-mono mt-1 lowercase tracking-[0.08em] pointer-events-none">add</span>
                  
                  {addingAtIndex === index && (
                    <div className="absolute top-full left-1/2 -translate-x-1/2 mt-2 w-48 max-h-64 flex flex-col bg-[#0a090d] border border-[#e5e5e5]/15 rounded-none z-50 py-1 cursor-default">
                      <div className="px-2 pb-1 border-b border-[#e5e5e5]/10">
                        <input
                          autoFocus
                          className="w-full bg-[#0f0e12] text-[#f5f5f5] font-mono text-[9px] tracking-[0.08em] px-2 py-1 rounded-none outline-none border border-transparent focus:border-[#ff6600]"
                          placeholder="search params..."
                          value={searchQuery}
                          onChange={(e) => { setSearchQuery(e.target.value); }}
                          onClick={(e) => { e.stopPropagation(); }}
                        />
                      </div>
                      <div className="overflow-y-auto flex-1 flex flex-col pt-1">
                        {(() => {
                           const filtered = availableParams.filter(p => p.title.toLowerCase().includes(searchQuery.toLowerCase()));
                           if (filtered.length === 0) return <div className="px-3 py-2 text-[8px] text-[#b2b2b2] font-mono text-center lowercase">no matches</div>;
                           // Limit rendering to 100 items to keep the DOM snappy, user can type to narrow down
                            return filtered.slice(0, 100).map(p => (
                              <button
                                key={p.id}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  handleAddParam(index, p.id);
                                  setSearchQuery("");
                                }}
                                className="px-3 py-1.5 text-left text-[8px] font-mono text-[#b2b2b2] hover:bg-[#ff6600]/10 hover:text-[#f5f5f5] transition-colors truncate flex-shrink-0 lowercase tracking-[0.08em] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                                title={p.title}
                              >
                                {p.title.toLowerCase()}
                              </button>
                            ))
                        })()}
                      </div>
                    </div>
                  )}
                </div>
              );
            }
          })}
        </div>
      </div>

      {/* Footer (32px) — 3 sections: pagination | cfg (centered) | sample count.
         px-8 (32px) padding clears the absolutely-positioned "in"/"out" port labels. */}
      <div className="h-[32px] flex items-center justify-between px-8 border-t border-[#e5e5e5]/10 bg-[#0a090d]">
        {/* Left: Page selector */}
        <div className="flex justify-start shrink-0">
          {totalPages > 1 && (
            <div className="flex items-center gap-2 text-[#b2b2b2] whitespace-nowrap">
              <button
                onClick={() => {
                  if (currentPage > 0) {
                    data.onPageChange?.(id, currentPage - 1);
                  }
                }}
                disabled={currentPage === 0}
                className="font-mono text-[9px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#f5f5f5] disabled:opacity-30 disabled:pointer-events-none cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                title="Previous Page"
              >
                ◀
              </button>
              <span className="font-mono text-[9px] tracking-[0.08em] select-none text-[#b2b2b2] whitespace-nowrap">
                <span className="text-[#ff6600] font-semibold">{currentPage + 1}</span>/{totalPages}
              </span>
              <button
                onClick={() => {
                  if (currentPage < totalPages - 1) {
                    data.onPageChange?.(id, currentPage + 1);
                  }
                }}
                disabled={currentPage === totalPages - 1}
                className="font-mono text-[9px] tracking-[0.08em] text-[#b2b2b2] hover:text-[#f5f5f5] disabled:opacity-30 disabled:pointer-events-none cursor-pointer focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                title="Next Page"
              >
                ▶
              </button>
            </div>
          )}
        </div>

        {/* Center: Configure button */}
        <div className="flex-1 flex justify-center nodrag">
          <button
            onClick={() => data.onToggleConfigure?.(id)}
            className={`font-mono text-[8px] tracking-[0.08em] cursor-pointer transition-colors focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] ${
              data.configureMode
                ? "text-[#ff6600]"
                : "text-[#b2b2b2] hover:text-[#f5f5f5]"
            }`}
          >
            {data.configureMode ? "[ done ]" : "[ cfg ]"}
          </button>
        </div>

        {/* Right: sample latency */}
        <div className="flex justify-end shrink-0">
          {data.latency !== undefined && data.latency > 0 && (
            <span className="font-mono text-[8px] tracking-[0.08em] text-[#b2b2b2] select-none whitespace-nowrap">
              {data.latency} smp
            </span>
          )}
        </div>
      </div>

      {/* Audio Input Port (Target) — left edge, aligned vertically with footer */}
      <Handle
        id="in-stereo"
        type="target"
        position={Position.Left}
        className={PORT_BASE_CLASS}
        style={{ left: "-6px", top: "auto", bottom: "16px", transform: "translateY(50%)" }}
      >
        <JackInner />
      </Handle>
      <div 
        className="absolute font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em] pointer-events-none"
        style={{ left: "10px", top: "auto", bottom: "16px", transform: "translateY(50%)" }}
      >
        in
      </div>

      {/* Audio Output Port (Source) — right edge, aligned vertically with footer */}
      <Handle
        id="out-stereo"
        type="source"
        position={Position.Right}
        className={PORT_BASE_CLASS}
        style={{ right: "-6px", top: "auto", bottom: "16px", transform: "translateY(50%)" }}
      >
        <JackInner />
      </Handle>
      <div 
        className="absolute font-mono text-[7px] text-[#b2b2b2] lowercase tracking-[0.1em] pointer-events-none"
        style={{ right: "10px", top: "auto", bottom: "16px", transform: "translateY(50%)" }}
      >
        out
      </div>
    </div>
  );
}

export const nodeTypes = { patch: PatchNode };