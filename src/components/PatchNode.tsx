import { Handle, Position, type Node, type NodeProps } from "@xyflow/react";
import { ArrowLeft, ArrowRight, Sliders, Trash2 } from "lucide-react";

import type { PatchNodeData } from "../types";

export function PatchNode({ id, data }: NodeProps<Node<PatchNodeData>>) {
  const isInput = data.type === "input";
  const isOutput = data.type === "output";
  const isPlugin = data.type === "plugin";

  const channelsToRender = (isInput || isOutput)
    ? (data.activeChannels ?? [0, 1, 2, 3, 4, 5, 6, 7])
    : Array.from({ length: data.channels ?? 2 }, (_, i) => i);

  let containerClass = "min-w-52 rounded-xl border bg-card text-card-foreground shadow-lg select-none transition duration-150";
  if (isInput) {
    containerClass += " border-2 border-blue-500/30 bg-blue-500/5 dark:bg-blue-950/10";
  } else if (isOutput) {
    containerClass += " border-2 border-emerald-500/30 bg-emerald-500/5 dark:bg-emerald-950/10";
  } else {
    containerClass += " border border-border hover:border-muted-foreground/60";
  }

  return (
    <div className={containerClass}>
      {isInput && (
        <div className="flex items-center justify-between bg-blue-500/10 border-b border-blue-500/20 px-3 py-2 rounded-t-xl">
          <span className="text-xs font-bold text-blue-500 uppercase tracking-wider flex items-center gap-1.5">
            <ArrowRight className="h-3.5 w-3.5" />
            → ASIO Input
          </span>
        </div>
      )}

      {isOutput && (
        <div className="flex items-center justify-between bg-emerald-500/10 border-b border-emerald-500/20 px-3 py-2 rounded-t-xl">
          <span className="text-xs font-bold text-emerald-500 uppercase tracking-wider flex items-center gap-1.5">
            <ArrowLeft className="h-3.5 w-3.5" />
            ← ASIO Output
          </span>
        </div>
      )}

      {isPlugin && (
        <div className="flex items-center justify-between bg-secondary/80 border-b border-border px-3 py-2 rounded-t-xl">
          <span className="text-xs font-bold truncate flex items-center gap-1.5 max-w-[85%]">
            <Sliders className="h-3.5 w-3.5 text-muted-foreground" />
            <span className="truncate" title={data.label}>{data.label}</span>
          </span>
          <button
            onClick={() => data.onDelete?.(id)}
            className="text-muted-foreground hover:text-destructive transition-colors p-1 hover:bg-secondary rounded cursor-pointer"
            title="Delete Plugin"
          >
            <Trash2 className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      <div className="p-3 flex flex-col gap-3">
        {isPlugin && (
          <div className="flex gap-1.5">
            <button
              onClick={() => data.onToggleBypass?.(id)}
              className={`flex-1 text-[11px] font-semibold py-1 rounded border transition-colors cursor-pointer ${
                data.bypassed
                  ? "bg-rose-500/10 text-rose-500 border-rose-500/20"
                  : "bg-secondary text-secondary-foreground hover:bg-secondary/80 border-border"
              }`}
            >
              {data.bypassed ? "Bypassed" : "Bypass"}
            </button>

            <button
              onClick={() => data.onOpenEditor?.(id, data.label)}
              className={`flex-1 text-[11px] font-semibold py-1 rounded border transition-colors cursor-pointer ${
                data.editorOpen
                  ? "bg-blue-500/10 text-blue-500 border-blue-500/20"
                  : "bg-secondary text-secondary-foreground hover:bg-secondary/80 border-border"
              }`}
            >
              Open GUI
            </button>

            <button
              onClick={() => data.onCloseEditor?.(id)}
              className="text-[11px] font-semibold py-1 px-2 rounded border bg-secondary text-muted-foreground hover:text-foreground border-border hover:bg-secondary/80 transition-colors cursor-pointer"
            >
              Hide
            </button>
          </div>
        )}

        {isPlugin ? (
          <div className="grid grid-cols-2 gap-4 pt-1">
            <div className="flex flex-col gap-2">
              {channelsToRender.map((channel) => (
                <div key={`in-${channel}`} className="flex items-center gap-1.5 relative h-6">
                  <Handle
                    id={`in-${channel}`}
                    type="target"
                    position={Position.Left}
                    className="!bg-blue-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-left-[13px]"
                  />
                  <span className="text-[11px] font-medium text-muted-foreground font-mono">In {channel + 1}</span>
                </div>
              ))}
            </div>

            <div className="flex flex-col gap-2 text-right">
              {channelsToRender.map((channel) => (
                <div key={`out-${channel}`} className="flex items-center justify-end gap-1.5 relative h-6">
                  <span className="text-[11px] font-medium text-muted-foreground font-mono">Out {channel + 1}</span>
                  <Handle
                    id={`out-${channel}`}
                    type="source"
                    position={Position.Right}
                    className="!bg-emerald-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-right-[13px]"
                  />
                </div>
              ))}
            </div>
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {(() => {
              const selected = data.selectedChannels ?? [0, 1];
              const portType = data.portType ?? "stereo";

              if (portType === "mono") {
                const ch = selected[0] ?? 0;
                const label = `Mono (Ch ${ch + 1})`;
                return (
                  <div key="mono" className="flex items-center justify-between relative h-6 px-1">
                    {isOutput && (
                      <Handle
                        id="in-0"
                        type="target"
                        position={Position.Left}
                        className="!bg-blue-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-left-[14px]"
                      />
                    )}
                    <span className="text-[11px] font-medium text-muted-foreground font-mono truncate max-w-full">
                      {label}
                    </span>
                    {isInput && (
                      <Handle
                        id="out-0"
                        type="source"
                        position={Position.Right}
                        className="!bg-emerald-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-right-[14px]"
                      />
                    )}
                  </div>
                );
              } else {
                const leftCh = selected[0] ?? 0;
                const rightCh = selected[1] ?? 1;
                return (
                  <>
                    <div key="left" className="flex items-center justify-between relative h-6 px-1">
                      {isOutput && (
                        <Handle
                          id="in-0"
                          type="target"
                          position={Position.Left}
                          className="!bg-blue-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-left-[14px]"
                        />
                      )}
                      <span className="text-[11px] font-medium text-muted-foreground font-mono truncate max-w-full">
                        L (Ch {leftCh + 1})
                      </span>
                      {isInput && (
                        <Handle
                          id="out-0"
                          type="source"
                          position={Position.Right}
                          className="!bg-emerald-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-right-[14px]"
                        />
                      )}
                    </div>
                    <div key="right" className="flex items-center justify-between relative h-6 px-1">
                      {isOutput && (
                        <Handle
                          id="in-1"
                          type="target"
                          position={Position.Left}
                          className="!bg-blue-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-left-[14px]"
                        />
                      )}
                      <span className="text-[11px] font-medium text-muted-foreground font-mono truncate max-w-full">
                        R (Ch {rightCh + 1})
                      </span>
                      {isInput && (
                        <Handle
                          id="out-1"
                          type="source"
                          position={Position.Right}
                          className="!bg-emerald-500 !w-2.5 !h-2.5 !border-card hover:!scale-125 transition-transform !-right-[14px]"
                        />
                      )}
                    </div>
                  </>
                );
              }
            })()}
          </div>
        )}
      </div>
    </div>
  );
}

export const nodeTypes = { patch: PatchNode };
