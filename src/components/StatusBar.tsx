import { Activity, Clock, Cpu } from "lucide-react";

import type { DeviceState } from "../types";

type StatusBarProps = {
  deviceState: DeviceState;
  statusRunning: boolean;
  totalLatencyMs: number;
  totalLatencySamples: number;
  pluginLatencyMs: number;
  hardwareLatencyMs: number;
};

export function StatusBar({
  deviceState,
  statusRunning,
  totalLatencyMs,
  totalLatencySamples,
  pluginLatencyMs,
  hardwareLatencyMs,
}: StatusBarProps) {
  return (
    <footer className="h-8 bg-card border-t border-border flex items-center justify-between px-4 text-xs text-muted-foreground z-20 shadow-sm transition-colors duration-200 select-none shrink-0">
      <div className="flex items-center gap-4">
        <div className="flex items-center gap-1.5">
          <Cpu className="h-3.5 w-3.5 text-muted-foreground" />
          <span>ASIO Driver: <span className="text-foreground font-semibold">{deviceState.driver_name || "No ASIO device open"}</span></span>
        </div>
        <div className="h-4 w-px bg-border" />
        <div className="flex items-center gap-1.5">
          <Activity className="h-3.5 w-3.5 text-muted-foreground" />
          <span>Format: <span className="text-foreground font-semibold">
            {statusRunning ? `${deviceState.sample_rate.toFixed(0)} Hz @ ${deviceState.buffer_size} samples` : "Stopped"}
          </span></span>
        </div>
      </div>
      <div className="flex items-center gap-4">
        <div className="flex items-center gap-1.5">
          <Clock className="h-3.5 w-3.5 text-muted-foreground" />
          <span>
            Latency RTL: <span className="text-foreground font-semibold">{totalLatencyMs.toFixed(1)} ms ({totalLatencySamples} samples)</span>
            <span className="text-[10px] text-muted-foreground ml-1">
              (Plugins: {pluginLatencyMs.toFixed(1)} ms | ASIO: {hardwareLatencyMs.toFixed(1)} ms)
            </span>
          </span>
        </div>
        <div className="h-4 w-px bg-border" />
        <div className={`flex items-center gap-1.5 font-semibold transition-colors duration-200 ${statusRunning ? "text-emerald-500" : "text-muted-foreground"}`}>
          <span className={`h-1.5 w-1.5 rounded-full ${statusRunning ? "bg-emerald-500 shadow-[0_0_8px_rgba(16,185,129,0.5)] animate-pulse" : "bg-muted-foreground"}`} />
          <span>{statusRunning ? "SYNCED" : "OFFLINE"}</span>
        </div>
      </div>
    </footer>
  );
}
