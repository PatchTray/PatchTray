import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import { Trash2 } from "lucide-react";

import type { PatchNodeData } from "../types";

const PORT_BASE_CLASS =
  "!w-3 !h-3 !rounded-full !bg-white !border !border-[#dfdfdf] !shadow-md !flex !items-center !justify-center !cursor-pointer hover:!scale-105 active:!scale-95 !transition-transform !border-solid !opacity-100";
const PORT_CLASS_LEFT =
  `${PORT_BASE_CLASS} !-left-1.5`;
const PORT_CLASS_RIGHT =
  `${PORT_BASE_CLASS} !-right-1.5`;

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

  // Plugin type node
  return (
    <div className="node-card w-60 rounded-lg flex flex-col font-sans select-none">
      {/* Header */}
      <div className="node-header flex items-center justify-between px-3 py-2 border-b border-[#24262f] bg-[#1a1c22] rounded-t-lg cursor-grab active:cursor-grabbing">
        <div className="flex items-center gap-1.5 max-w-[70%]">
          <div className={`w-1.5 h-1.5 rounded-full ${data.bypassed ? "led-amber" : "led-green"}`}></div>
          <span className="font-mono text-[10px] font-bold text-white tracking-wider uppercase truncate" title={data.label}>
            {data.label.toUpperCase()}
          </span>
        </div>
        <div className="flex items-center gap-2 nodrag">
          <button
            onClick={() => data.onDelete?.(id)}
            className="text-neutral-500 hover:text-red-400 p-1 hover:bg-[#252831] rounded transition-colors cursor-pointer"
            title="Delete Plugin"
          >
            <Trash2 className="h-3.5 w-3.5" />
          </button>
          <div className="text-neutral-500">
            <svg className="w-3.5 h-3.5" fill="none" viewBox="0 0 24 24" stroke="currentColor" stroke-width="2.5">
              <path stroke-linecap="round" stroke-linejoin="round" d="M4 8h16M4 16h16" />
            </svg>
          </div>
        </div>
      </div>

      {/* Body */}
      <div className="px-3 py-3 flex flex-col gap-4">
        <div className="flex justify-between items-start">
          <div>
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold">FORMAT</div>
            <div className="text-xs text-neutral-200 font-medium">VST3</div>
          </div>
          <div className="text-right">
            <div className="font-mono text-[7px] text-neutral-500 uppercase tracking-widest font-semibold">STATUS</div>
            <div className={`text-xs font-medium ${data.bypassed ? "text-amber-400" : "text-emerald-400"}`}>
              {data.bypassed ? "Bypassed" : "Active"}
            </div>
          </div>
        </div>

        {/* Buttons Row — BYPASS + GUI only (Hide removed per user request) */}
        <div className="flex gap-2 nodrag">
          <button
            onClick={() => data.onToggleBypass?.(id)}
            className={`group relative flex-1 bg-[#252831] hover:bg-[#2f333e] text-[#dfdfdf] active:bg-[#1b1c22] border border-[#3b3f4d] rounded py-1.5 px-2 text-[9px] font-sans tracking-wider font-semibold select-none transition-all flex items-center justify-center gap-1.5 shadow-sm cursor-pointer ${
              data.bypassed ? "bg-[#1c1d22] text-[#ff7a00] border-neutral-700 shadow-inner" : ""
            }`}
          >
            <span className={`w-1.5 h-1.5 rounded-full ${data.bypassed ? "led-red" : "led-off"}`}></span>
            BYPASS
          </button>

          <button
            onClick={() => {
              if (data.editorOpen) {
                data.onCloseEditor?.(id);
              } else {
                data.onOpenEditor?.(id, data.label);
              }
            }}
            className={`group relative flex-1 bg-[#252831] hover:bg-[#2f333e] text-[#dfdfdf] active:bg-[#1b1c22] border border-[#3b3f4d] rounded py-1.5 px-2 text-[9px] font-sans tracking-wider font-semibold select-none transition-all flex items-center justify-center gap-1.5 shadow-sm cursor-pointer ${
              data.editorOpen ? "bg-[#1c1d22] text-white border-neutral-700 shadow-inner" : ""
            }`}
          >
            <span className={`w-1.5 h-1.5 rounded-full ${data.editorOpen ? "led-green" : "led-off"}`}></span>
            GUI
          </button>
        </div>
      </div>

      {/* Single stereo input port — direct child of node-card, vertically centered */}
      <Handle
        id="in-stereo"
        type="target"
        position={Position.Left}
        className={PORT_CLASS_LEFT}
        style={{ top: "50%", transform: "translateY(-50%)" }}
      >
        <JackInner />
      </Handle>
      {/* Single stereo output port — direct child of node-card, vertically centered */}
      <Handle
        id="out-stereo"
        type="source"
        position={Position.Right}
        className={PORT_CLASS_RIGHT}
        style={{ top: "50%", transform: "translateY(-50%)" }}
      >
        <JackInner />
      </Handle>
    </div>
  );
}

export const nodeTypes = { patch: PatchNode };