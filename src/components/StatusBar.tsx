import type { DeviceState, PatchNodeData } from "../types";
import type { Node } from "@xyflow/react";

type StatusBarProps = {
  deviceState: DeviceState;
  statusRunning: boolean;
  totalLatencyMs: number;
  totalLatencySamples: number;
  pluginLatencyMs: number;
  hardwareLatencyMs: number;
  pluginLatencies: Record<string, number>;
  nodes: Node<PatchNodeData>[];
};

export function StatusBar({
  deviceState,
  statusRunning,
  totalLatencyMs,
  totalLatencySamples,
  pluginLatencyMs,
  hardwareLatencyMs,
  pluginLatencies,
  nodes,
}: StatusBarProps) {
  const sampleRate = deviceState.sample_rate || 48000;
  const pluginBreakdown = nodes
    .filter((n) => n.data.type === "plugin")
    .map((n) => {
      const samples = pluginLatencies[n.id] ?? 0;
      return {
        id: n.id,
        label: n.data.label,
        samples,
        ms: (samples / sampleRate) * 1000,
      };
    })
    .filter((item) => item.samples > 0);

  return (
    <footer className="min-h-[28px] py-1 bg-[#0a090d] border-t border-[#e5e5e5]/10 flex items-center justify-between px-4 text-[10px] tracking-[0.08em] lowercase text-[#b2b2b2] z-20 select-none shrink-0">
      <div className="flex items-center gap-4">
        <span>
          drv: <span className="text-[#f5f5f5]">{deviceState.driver_name || "none"}</span>
        </span>
        <span className="text-[#e5e5e5]/20">│</span>
        <span>
          fmt: <span className="text-[#f5f5f5]">
            {statusRunning ? `${deviceState.sample_rate.toFixed(0)} hz @ ${deviceState.buffer_size} smp` : "stopped"}
          </span>
        </span>
      </div>
      <div className="flex items-center gap-4">
        <div className="flex flex-col items-end">
          <span>
            rtl: <span className="text-[#f5f5f5]">{totalLatencyMs.toFixed(1)} ms ({totalLatencySamples} smp)</span>
            <span className="text-[#b2b2b2]/60 ml-1.5">
              plg {pluginLatencyMs.toFixed(1)} ms · hw {hardwareLatencyMs.toFixed(1)} ms
            </span>
          </span>
          {pluginBreakdown.length > 0 && (
            <div className="flex flex-col items-end gap-0.5 mt-1 font-mono text-[9px] text-[#b2b2b2]/60 tracking-[0.08em]">
              {pluginBreakdown.map((item) => (
                <div key={item.id}>
                  {item.label}: <span className="text-[#f5f5f5]">{item.samples} smp</span> ({item.ms.toFixed(2)} ms)
                </div>
              ))}
            </div>
          )}
        </div>
        <span className="text-[#e5e5e5]/20">│</span>
        <span className={statusRunning ? "text-[#00ff66]" : "text-[#b2b2b2]/50"}>
          [ {statusRunning ? "synced" : "offline"} ]
        </span>
      </div>
    </footer>
  );
}
