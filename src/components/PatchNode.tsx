import { useEffect, useState, type CSSProperties } from "react";
import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import {
  Trash2,
  Settings,
  ChevronLeft,
  ChevronRight,
  Power,
} from "lucide-react";

import type { PatchNodeData, ParamDescriptor } from "../types";
import { ParamWidget } from "./controls/ParamWidget";
import { parameterStore } from "../stores/parameterStore";

const PORT_BASE_CLASS =
  "!w-3 !h-3 !rounded-full !bg-white !border !border-[#dfdfdf] !shadow-md !flex !items-center !justify-center !cursor-pointer hover:!scale-105 active:!scale-95 !transition-transform !border-solid !opacity-100";

function JackInner() {
  return (
    <span className="w-1.5 h-1.5 rounded-full bg-[#0e1013] border border-neutral-700 shadow-inner block pointer-events-none" />
  );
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
      <div className="node-card w-48 rounded-lg flex flex-col font-sans select-none">
        {/* Header */}
        <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#24262f] bg-[#1a1c22] rounded-t-lg cursor-grab active:cursor-grabbing">
          <div className="flex items-center gap-1.5">
            <div className={`w-1.5 h-1.5 rounded-full ${statusRunning ? "led-green" : "led-off"}`}></div>
            <span className="font-mono text-[10px] font-bold text-white tracking-wider uppercase">
              {data.label.toUpperCase()}
            </span>
          </div>
          <div className="text-neutral-500">
            <svg className="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2.5">
              <path stroke-linecap="round" stroke-linejoin="round" d="M4 8h16M4 16h16" />
            </svg>
          </div>
        </div>
        {/* Body */}
        <div className="px-3 py-3 flex flex-col gap-3">
          <div>
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold">SOURCE</div>
            <div className="text-xs text-neutral-200 font-medium truncate" title={driverName}>
              {driverName}
            </div>
          </div>
          <div>
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold">STATUS</div>
            <div className={`text-xs font-medium flex items-center gap-1 ${statusRunning ? "text-emerald-400" : "text-neutral-500"}`}>
              {statusRunning ? "Active" : "Idle"}
            </div>
          </div>

          <div className="border-t border-[#24262f]/60 pt-3 mt-1">
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold mb-1">OUTPUT</div>
            <div className="text-xs text-neutral-300 font-mono relative">
              {data.portType === "mono" ? "Mono" : "Stereo"}
              {data.selectedChannels && data.selectedChannels.length > 0 && (
                <span className="text-neutral-500"> · Ch {data.selectedChannels.map((c) => c + 1).join("+")}</span>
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
      <div className="node-card w-48 rounded-lg flex flex-col font-sans select-none">
        {/* Header */}
        <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#24262f] bg-[#1a1c22] rounded-t-lg cursor-grab active:cursor-grabbing">
          <div className="flex items-center gap-1.5">
            <div className={`w-1.5 h-1.5 rounded-full ${statusRunning ? "led-green" : "led-off"}`}></div>
            <span className="font-mono text-[10px] font-bold text-white tracking-wider uppercase">
              {data.label.toUpperCase()}
            </span>
          </div>
          <div className="text-neutral-500">
            <svg className="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2.5">
              <path stroke-linecap="round" stroke-linejoin="round" d="M4 8h16M4 16h16" />
            </svg>
          </div>
        </div>
        {/* Body */}
        <div className="px-3 py-3 flex flex-col gap-3">
          <div>
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold">DESTINATION</div>
            <div className="text-xs text-neutral-200 font-medium truncate" title={driverName}>
              {driverName}
            </div>
          </div>
          <div>
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold">STATUS</div>
            <div className={`text-xs font-medium flex items-center gap-1 ${statusRunning ? "text-emerald-400" : "text-neutral-500"}`}>
              {statusRunning ? "Active" : "Idle"}
            </div>
          </div>

          <div className="border-t border-[#24262f]/60 pt-3 mt-1">
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold mb-1">INPUT</div>
            <div className="text-xs text-neutral-300 font-mono relative">
              {data.portType === "mono" ? "Mono" : "Stereo"}
              {data.selectedChannels && data.selectedChannels.length > 0 && (
                <span className="text-neutral-500"> · Ch {data.selectedChannels.map((c) => c + 1).join("+")}</span>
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
    backgroundColor: "#3a3f48",
    boxShadow: "inset 0 1px 2px rgba(0, 0, 0, 0.6)",
  };

  if (isBypassed) {
    // Bypassed (Orange)
    ledStyle = {
      backgroundColor: "#ff8a3d",
      boxShadow: "0 0 6px #ff8a3d, inset 0 1px 1px rgba(255, 255, 255, 0.4)",
    };
  } else if (isRouted) {
    // Active and routed (Green)
    ledStyle = {
      backgroundColor: "#3ddc97",
      boxShadow: "0 0 6px #3ddc97, inset 0 1px 1px rgba(255, 255, 255, 0.4)",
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
      className={`node-card w-80 rounded-lg flex flex-col font-sans select-none relative transition-all duration-200 ${
        data.configureMode
          ? "border-[#00f0ff] shadow-[0_0_12px_rgba(0,240,255,0.35)]"
          : ""
      }`}
    >
      {addingAtIndex !== null && data.configureMode && (
        <div className="fixed inset-0 z-40" onClick={() => { setAddingAtIndex(null); setSearchQuery(""); }} />
      )}

      {/* TODO: Large variant - widen to 340px if labels overflow */}

      {/* Header (36px) — Left: non-clickable LED + plugin name. Right: flat bypass icon, settings (GUI), delete. */}
      <div className="node-header h-[36px] flex items-center justify-between px-3 border-b border-[#24262f] bg-[#1a1c22] rounded-t-lg cursor-grab active:cursor-grabbing">
        {/* Left: status LED + plugin name (no longer centered) */}
        <div className="flex items-center gap-2 min-w-0">
          <div
            className="w-3 h-3 rounded-full flex-shrink-0"
            style={ledStyle}
            aria-label={isBypassed ? "Bypassed" : isRouted ? "Active" : "Disconnected"}
          />
          <span
            className="font-mono text-[11px] font-medium text-white tracking-wider uppercase truncate"
            title={data.label}
          >
            {data.label.toUpperCase()}
          </span>
        </div>

        {/* Right: flat bypass + settings (GUI) + delete */}
        <div className="flex items-center gap-1 nodrag flex-shrink-0">
          {/* Flat bypass icon — no background chrome, just hover color */}
          <button
            onClick={() => data.onToggleBypass?.(id)}
            className={`p-1 rounded transition-colors cursor-pointer ${
              isBypassed
                ? "text-[#ff8a3d] hover:text-[#ffae6b]"
                : "text-neutral-500 hover:text-neutral-200"
            }`}
            title={isBypassed ? "Activate Plugin (Unbypass)" : "Bypass Plugin"}
            aria-label={isBypassed ? "Unbypass" : "Bypass"}
          >
            <Power className="h-3.5 w-3.5" />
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
            className={`p-1 hover:bg-[#252831] rounded transition-colors cursor-pointer ${
              data.editorOpen ? "text-[#3ddc97]" : "text-neutral-500 hover:text-neutral-200"
            }`}
            title={data.editorOpen ? "Close GUI" : "Open GUI"}
            aria-label={data.editorOpen ? "Close GUI" : "Open GUI"}
          >
            <Settings className="h-3.5 w-3.5" />
          </button>

          <button
            onClick={() => data.onDelete?.(id)}
            className="text-neutral-500 hover:text-red-400 p-1 hover:bg-[#252831] rounded transition-colors cursor-pointer"
            title="Delete Plugin"
            aria-label="Delete Plugin"
          >
            <Trash2 className="h-3.5 w-3.5" />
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
                    className={`w-full h-[84px] flex flex-col items-center justify-center transition-all duration-150 relative nodrag ${
                      data.configureMode 
                        ? "border border-dashed border-neutral-600 rounded bg-[#1a1c22]/50 hover:border-neutral-400 cursor-grab active:cursor-grabbing" 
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
                        className="absolute top-1 right-1 text-neutral-500 hover:text-red-400 bg-[#141519] rounded-full p-0.5 shadow-sm transition-colors"
                        title="Remove Parameter"
                      >
                        <svg className="w-2.5 h-2.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" strokeWidth="2.5">
                          <path strokeLinecap="round" strokeLinejoin="round" d="M6 18L18 6M6 6l12 12" />
                        </svg>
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
                  className={`w-full h-[84px] flex flex-col items-center justify-center rounded border border-dashed transition-all duration-150 border-[#00f0ff] bg-[#00f0ff]/5 hover:bg-[#00f0ff]/10 cursor-pointer text-[#00f0ff] nodrag relative ${
                    draggedIndex === index && data.configureMode ? "opacity-30" : ""
                  }`}
                  title="Empty Parameter Slot"
                >
                  <span className="text-[14px] font-medium leading-none pointer-events-none">+</span>
                  <span className="text-[8px] font-mono mt-1 uppercase tracking-wider pointer-events-none">add</span>
                  
                  {addingAtIndex === index && (
                    <div className="absolute top-full left-1/2 -translate-x-1/2 mt-2 w-48 max-h-64 flex flex-col bg-[#1a1c22] border border-[#24262f] rounded-lg shadow-2xl z-50 py-1 cursor-default shadow-[0_4px_24px_rgba(0,0,0,0.5)]">
                      <div className="px-2 pb-1 border-b border-[#24262f]">
                        <input
                          autoFocus
                          className="w-full bg-[#0e1013] text-neutral-300 font-mono text-[10px] px-2 py-1 rounded outline-none border border-transparent focus:border-[#4cc2ff]"
                          placeholder="Search params..."
                          value={searchQuery}
                          onChange={(e) => setSearchQuery(e.target.value)}
                          onClick={(e) => e.stopPropagation()}
                        />
                      </div>
                      <div className="overflow-y-auto flex-1 flex flex-col pt-1">
                        {(() => {
                           const filtered = availableParams.filter(p => p.title.toLowerCase().includes(searchQuery.toLowerCase()));
                           if (filtered.length === 0) return <div className="px-3 py-2 text-[10px] text-neutral-500 font-mono text-center">No matches</div>;
                           // Limit rendering to 100 items to keep the DOM snappy, user can type to narrow down
                           return filtered.slice(0, 100).map(p => (
                             <button
                               key={p.id}
                               onClick={(e) => {
                                 e.stopPropagation();
                                 handleAddParam(index, p.id);
                                 setSearchQuery("");
                               }}
                               className="px-3 py-1.5 text-left text-[10px] font-mono text-neutral-300 hover:bg-[#252831] hover:text-white transition-colors truncate flex-shrink-0"
                               title={p.title}
                             >
                               {p.title}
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

      {/* Footer (32px) */}
      <div className="h-[32px] flex items-center justify-between px-6 border-t border-[#24262f] bg-[#141519] rounded-b-lg">
        {/* Left: Page selector */}
        <div className="w-1/3 flex justify-start">
          {totalPages > 1 && (
            <div className="flex items-center gap-1 text-neutral-400">
              <button
                onClick={() => {
                  if (currentPage > 0) {
                    data.onPageChange?.(id, currentPage - 1);
                  }
                }}
                disabled={currentPage === 0}
                className="p-0.5 hover:text-white disabled:opacity-30 disabled:pointer-events-none cursor-pointer"
                title="Previous Page"
              >
                <ChevronLeft className="h-3 w-3" />
              </button>
              <span className="font-mono text-[9px] select-none">
                PAGE <span className="text-[#00f0ff] font-semibold">{currentPage + 1}</span>/{totalPages}
              </span>
              <button
                onClick={() => {
                  if (currentPage < totalPages - 1) {
                    data.onPageChange?.(id, currentPage + 1);
                  }
                }}
                disabled={currentPage === totalPages - 1}
                className="p-0.5 hover:text-white disabled:opacity-30 disabled:pointer-events-none cursor-pointer"
                title="Next Page"
              >
                <ChevronRight className="h-3 w-3" />
              </button>
            </div>
          )}
        </div>

        {/* Center: Configure button */}
        <div className="w-1/3 flex justify-center nodrag">
          <button
            onClick={() => data.onToggleConfigure?.(id)}
            className={`font-mono text-[8px] font-bold uppercase tracking-wider px-2 py-0.5 rounded cursor-pointer transition-colors ${
              data.configureMode
                ? "bg-[#00f0ff]/10 text-[#00f0ff] border border-[#00f0ff]/30 hover:bg-[#00f0ff]/20"
                : "bg-[#252831] text-neutral-400 hover:text-white hover:bg-[#2f333e]"
            }`}
          >
            {data.configureMode ? "Done" : "Configure"}
          </button>
        </div>

        {/* Right: empty (MOD IN removed per layout feedback) */}
        <div className="w-1/3" />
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
        className="absolute font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold pointer-events-none"
        style={{ left: "10px", top: "auto", bottom: "16px", transform: "translateY(50%)" }}
      >
        IN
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
        className="absolute font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold pointer-events-none"
        style={{ right: "10px", top: "auto", bottom: "16px", transform: "translateY(50%)" }}
      >
        OUT
      </div>
    </div>
  );
}

export const nodeTypes = { patch: PatchNode };