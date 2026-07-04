import { Plus, Search, RefreshCw } from "lucide-react";

import type { PluginLibraryItem, Telemetry } from "../types";
import { IOPanel } from "./IOPanel";

type SidebarProps = {
  statusRunning: boolean;
  telemetry: Telemetry;
  latencyMs: number;
  searchQuery: string;
  onSearchQueryChange: (query: string) => void;
  filteredPlugins: PluginLibraryItem[];
  onAddPluginByPath: (name: string, path: string) => void;
  onToggleEngine: () => void;
  isScanning: boolean;
  onRefreshPlugins: () => void;
  inputGain: number;
  outputGain: number;
  onGainChange: (type: "input" | "output", value: number) => void;
};

export function Sidebar({
  statusRunning,
  telemetry,
  latencyMs,
  searchQuery,
  onSearchQueryChange,
  filteredPlugins,
  onAddPluginByPath,
  onToggleEngine,
  isScanning,
  onRefreshPlugins,
  inputGain,
  outputGain,
  onGainChange,
}: SidebarProps) {
  return (
    <aside className="w-80 bg-card border-r border-border flex flex-col transition-all duration-200 z-10 shadow-sm shrink-0 min-h-0">
      <div className="p-4 border-b border-border flex flex-col gap-3">
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-semibold text-muted-foreground uppercase tracking-wider">ASIO Driver Telemetry</h3>
          <button
            onClick={onToggleEngine}
            className="flex items-center gap-2 hover:opacity-80 transition focus:outline-none cursor-pointer"
          >
            <span className={`h-2 w-2 rounded-full ${statusRunning ? "bg-emerald-500 shadow-[0_0_8px_rgba(16,185,129,0.5)] animate-pulse" : "bg-rose-500 shadow-[0_0_8px_rgba(244,63,94,0.5)]"}`} />
            <span className={`text-xs font-medium uppercase tracking-wider ${statusRunning ? "text-emerald-500" : "text-rose-500"}`}>
              {statusRunning ? "RUNNING" : "STOPPED"}
            </span>
          </button>
        </div>

        <div className="bg-secondary/40 border border-border rounded-lg p-3 flex flex-col gap-3">
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between text-xs">
              <span className="text-muted-foreground">ASIO CPU Load</span>
              <span className="font-mono font-semibold text-foreground">{(telemetry.cpu_load * 100).toFixed(1)}%</span>
            </div>
            <div className="h-2 w-full bg-secondary rounded-full overflow-hidden relative">
              <div
                className="h-full bg-emerald-500 rounded-full transition-all duration-100"
                style={{ width: `${Math.min(100, telemetry.cpu_load * 100)}%` }}
              />
              <div
                className="absolute top-0 bottom-0 w-0.5 bg-foreground dark:bg-white"
                style={{ left: `${Math.min(100, telemetry.peak_load * 100)}%` }}
              />
            </div>
          </div>

          <div className="grid grid-cols-2 gap-2 mt-1">
            <TelemetryStat label="Headroom" value={`${(telemetry.headroom_us / 1000).toFixed(1)} ms`} />
            <TelemetryStat label="Latency Sum" value={`${latencyMs.toFixed(1)} ms`} valueClassName="text-blue-500" />
            <TelemetryStat label="Peak Load" value={`${(telemetry.peak_load * 100).toFixed(1)}%`} />
            <TelemetryStat
              label="Xruns"
              value={telemetry.xrun_count}
              valueClassName={telemetry.xrun_count > 0 ? "text-rose-500" : "text-muted-foreground"}
            />
          </div>
        </div>
      </div>

      <IOPanel
        telemetry={telemetry}
        inputGain={inputGain}
        outputGain={outputGain}
        onGainChange={onGainChange}
      />

      <div className="flex-1 flex flex-col min-h-0 p-4">
        <div className="flex items-center justify-between mb-3">
          <h3 className="text-xs font-semibold text-muted-foreground uppercase tracking-wider">VST3 Plugin Library</h3>
          <button
            onClick={() => onRefreshPlugins()}
            disabled={isScanning}
            className="p-1 hover:bg-secondary rounded text-muted-foreground hover:text-foreground transition disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
            title="Scan for VST3 Plugins"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${isScanning ? "animate-spin" : ""}`} />
          </button>
        </div>

        <div className="relative mb-3">
          <Search className="absolute left-2.5 top-2.5 h-4 w-4 text-muted-foreground" />
          <input
            type="text"
            value={searchQuery}
            onChange={(e) => onSearchQueryChange(e.target.value)}
            className="w-full bg-secondary border border-border rounded-md pl-9 pr-3 py-2 text-sm outline-none placeholder:text-muted-foreground focus:ring-1 focus:ring-ring focus:border-ring transition"
            placeholder="Search plugin library..."
          />
        </div>

        <div className="flex-1 overflow-y-auto pr-1 flex flex-col gap-2 min-h-0">
          {isScanning ? (
            <div className="flex flex-col gap-2">
              <div className="flex flex-col items-center justify-center p-6 border border-dashed border-border/60 rounded-xl bg-secondary/10 relative overflow-hidden select-none">
                {/* Visual grid effect inside the scanner card */}
                <div className="absolute inset-0 bg-[linear-gradient(to_right,#8080800a_1px,transparent_1px),linear-gradient(to_bottom,#8080800a_1px,transparent_1px)] bg-[size:14px_24px] pointer-events-none" />
                <div className="relative z-10 flex flex-col items-center">
                  <RefreshCw className="h-5 w-5 text-blue-500 animate-spin mb-2" />
                  <span className="text-xs font-medium text-foreground">Scanning VST3 Library</span>
                  <span className="text-[10px] text-muted-foreground mt-0.5 text-center">Parsing plugin descriptors...</span>
                </div>
              </div>
              {Array.from({ length: 3 }).map((_, i) => (
                <div
                  key={i}
                  className="bg-card border border-border/40 p-2.5 rounded-lg flex items-center justify-between animate-pulse select-none"
                  style={{ animationDelay: `${i * 150}ms` }}
                >
                  <div className="flex-1 space-y-1.5 py-0.5">
                    <div className="h-3 bg-secondary rounded w-3/4" />
                    <div className="h-2.5 bg-secondary rounded w-1/2" />
                  </div>
                </div>
              ))}
            </div>
          ) : (
            <>
              {filteredPlugins.map((plugin) => (
                <div
                  key={plugin.name}
                  onClick={() => onAddPluginByPath(plugin.name, plugin.path)}
                  draggable={true}
                  onDragStart={(event) => {
                    event.dataTransfer.setData("application/reactflow", JSON.stringify({ name: plugin.name, path: plugin.path }));
                    event.dataTransfer.effectAllowed = "move";
                  }}
                  role="button"
                  tabIndex={0}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' || e.key === ' ') {
                      onAddPluginByPath(plugin.name, plugin.path);
                    }
                  }}
                  className="bg-card hover:bg-accent/50 border border-border hover:border-blue-500/50 p-2.5 rounded-lg cursor-grab active:cursor-grabbing flex items-center justify-between text-left transition group shrink-0 select-none"
                >
                  <div>
                    <div className="text-xs font-semibold text-foreground">{plugin.name}</div>
                    <div className="text-[10px] text-muted-foreground">{plugin.developer} ({plugin.category})</div>
                  </div>
                  <Plus className="h-3.5 w-3.5 text-muted-foreground group-hover:text-foreground opacity-50 group-hover:opacity-100 transition" />
                </div>
              ))}
              {filteredPlugins.length === 0 && (
                <div className="text-xs text-muted-foreground text-center py-4">No plugins found</div>
              )}
            </>
          )}
        </div>
      </div>
    </aside>
  );
}

type TelemetryStatProps = {
  label: string;
  value: string | number;
  valueClassName?: string;
};

function TelemetryStat({ label, value, valueClassName = "text-foreground" }: TelemetryStatProps) {
  return (
    <div className="bg-card border border-border p-2 rounded-md">
      <span className="text-[10px] text-muted-foreground font-medium uppercase">{label}</span>
      <div className={`text-sm font-semibold font-mono mt-0.5 ${valueClassName}`}>
        {value}
      </div>
    </div>
  );
}
