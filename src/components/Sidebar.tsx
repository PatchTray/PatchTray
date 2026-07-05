import { useState } from "react";
import {
  Plus,
  Search,
  RefreshCw,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Gauge,
  SlidersHorizontal,
  PlugZap,
} from "lucide-react";

import type { PluginLibraryItem, Telemetry } from "../types";
import { IOPanel } from "./IOPanel";

type SidebarProps = {
  statusRunning: boolean;
  telemetry: Telemetry;
  pluginLatencyMs: number;
  hardwareLatencyMs: number;
  totalLatencyMs: number;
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
  pluginLatencyMs,
  hardwareLatencyMs,
  totalLatencyMs,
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
  const [isCollapsed, setIsCollapsed] = useState(false);
  const [telemetryExpanded, setTelemetryExpanded] = useState(false);
  const [ioExpanded, setIoExpanded] = useState(true);
  const [pluginsExpanded, setPluginsExpanded] = useState(true);

  // Helper to expand sidebar and focus a specific section
  const expandAndFocusSection = (section: "telemetry" | "io-panel" | "plugins") => {
    setIsCollapsed(false);
    if (section === "telemetry") setTelemetryExpanded(true);
    if (section === "io-panel") setIoExpanded(true);
    if (section === "plugins") setPluginsExpanded(true);

    setTimeout(() => {
      const element = document.getElementById(`sec-${section}`);
      if (element) {
        element.scrollIntoView({ behavior: "smooth", block: "start" });
      }
    }, 200);
  };

  if (isCollapsed) {
    return (
      <aside className="w-[56px] bg-card border-r border-border flex flex-col relative shrink-0 min-h-0 select-none z-10 transition-all duration-200">

        <button
          id="sidebar-toggle-btn"
          onClick={() => setIsCollapsed(false)}
          className="absolute top-4 -right-3 h-6 w-6 rounded-full bg-secondary dark:bg-neutral-800 border border-border flex items-center justify-center text-foreground hover:scale-105 shadow-md cursor-pointer transition-all duration-150 z-30 group"
          title="Expand Sidebar"
        >
          <ChevronRight className="h-3.5 w-3.5 group-hover:translate-x-0.5 transition-transform" />
        </button>


        <div className="absolute inset-0 flex flex-col items-center pt-6 pb-4 bg-transparent z-20">
          

          <button
            onClick={onToggleEngine}
            className="w-8 h-8 flex items-center justify-center hover:bg-secondary rounded-lg transition-colors mb-5 relative shrink-0"
            title={`ASIO Engine: ${statusRunning ? "RUNNING" : "STOPPED"} (Click to Toggle)`}
          >
            <span className={`h-2 w-2 rounded-full ${statusRunning ? "bg-emerald-500 animate-pulse shadow-[0_0_6px_rgba(16,185,129,0.8)]" : "bg-rose-500 shadow-[0_0_6px_rgba(244,63,94,0.8)]"}`} />
          </button>


          <div className="w-8 h-px bg-border mb-5 shrink-0" />


          <div className="flex flex-col gap-4 w-full px-2 flex-1 items-center">
            

            <div className="rail-btn-group relative flex justify-center">
              <button
                onClick={() => expandAndFocusSection("telemetry")}
                className="p-3 hover:bg-secondary text-muted-foreground hover:text-foreground rounded-xl transition-all duration-150 cursor-pointer flex items-center justify-center relative"
                title="ASIO Telemetry"
              >
                <Gauge className="h-5 w-5" />
              </button>
              <div className="rail-tooltip bg-popover text-popover-foreground border border-border text-xs px-2.5 py-1.5 rounded-lg shadow-md font-semibold flex items-center gap-2">
                <span>ASIO Telemetry</span>
                <span className="px-1.5 py-0.5 rounded bg-emerald-500/10 text-emerald-500 font-mono text-[10px]">
                  {(telemetry.cpu_load * 100).toFixed(1)}%
                </span>
              </div>
            </div>


            <IOPanel
              telemetry={telemetry}
              inputGain={inputGain}
              outputGain={outputGain}
              onGainChange={onGainChange}
              isCollapsed={true}
              onExpandSection={() => expandAndFocusSection("io-panel")}
            />


            <div className="rail-btn-group relative flex justify-center">
              <button
                onClick={() => expandAndFocusSection("plugins")}
                className="p-3 hover:bg-secondary text-muted-foreground hover:text-foreground rounded-xl transition-all duration-150 cursor-pointer flex items-center justify-center shrink-0"
                title="VST3 Plugins"
              >
                <PlugZap className="h-5 w-5" />
              </button>
              <div className="rail-tooltip bg-popover text-popover-foreground border border-border text-xs px-2.5 py-1.5 rounded-lg shadow-md font-semibold">
                VST3 Plugins ({filteredPlugins.length})
              </div>
            </div>

          </div>


          <div className="mt-auto px-2 w-full flex flex-col items-center gap-4 shrink-0">
            <button
              onClick={() => expandAndFocusSection("telemetry")}
              className="w-3 h-3 rounded-full bg-neutral-700 hover:bg-neutral-600 transition"
              title="Telemetry Status Area"
            />
          </div>

        </div>
      </aside>
    );
  }

  return (
    <aside className="w-[320px] bg-card border-r border-border flex flex-col relative transition-all duration-200 z-10 shadow-sm shrink-0 min-h-0">
      

      <button
        id="sidebar-toggle-btn"
        onClick={() => setIsCollapsed(true)}
        className="absolute top-4 -right-3 h-6 w-6 rounded-full bg-secondary dark:bg-neutral-800 border border-border flex items-center justify-center text-foreground hover:scale-105 shadow-md cursor-pointer transition-all duration-150 z-30 group"
        title="Collapse Sidebar"
      >
        <ChevronLeft className="h-3.5 w-3.5 group-hover:-translate-x-0.5 transition-transform" />
      </button>


      <div id="sidebar-main-content" className="flex-1 flex flex-col min-h-0 overflow-y-auto overflow-x-hidden">
        
        {/* SECTION 1: ASIO DRIVER TELEMETRY (ACCORDION) */}
        <section id="sec-telemetry" className="border-b border-border transition-colors duration-150">
          

          <div
            onClick={() => setTelemetryExpanded(!telemetryExpanded)}
            className="flex items-center justify-between px-4 py-3.5 hover:bg-secondary/40 cursor-pointer select-none group focus:outline-none"
            role="button"
            tabIndex={0}
            aria-expanded={telemetryExpanded}
          >
            <div className="flex items-center gap-2">
              <Gauge className="h-4 w-4 text-muted-foreground group-hover:text-foreground transition-colors" />
              <h2 className="text-[11px] font-bold text-muted-foreground uppercase tracking-wider group-hover:text-foreground transition-colors">
                ASIO Telemetry
              </h2>
            </div>
            
            <div className="flex items-center gap-3">
              {!telemetryExpanded && (
                <span className="text-[10px] font-mono font-semibold bg-secondary px-1.5 py-0.5 rounded text-foreground transition-all">
                  {(telemetry.cpu_load * 100).toFixed(1)}%
                </span>
              )}
              
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleEngine();
                }}
                className={`flex items-center gap-1.5 ${statusRunning ? "bg-emerald-500/10 border-emerald-500/20" : "bg-rose-500/10 border-rose-500/20"} border px-2 py-0.5 rounded-full transition-all duration-150`}
                title={statusRunning ? "Click to Stop Engine" : "Click to Start Engine"}
              >
                <span className={`h-1.5 w-1.5 rounded-full ${statusRunning ? "bg-emerald-500 animate-pulse shadow-[0_0_6px_rgba(16,185,129,0.8)]" : "bg-rose-500"}`} />
                <span className={`text-[9px] font-bold tracking-wider ${statusRunning ? "text-emerald-500" : "text-rose-500"}`}>
                  {statusRunning ? "RUNNING" : "STOPPED"}
                </span>
              </button>

              <ChevronDown className={`h-3.5 w-3.5 text-muted-foreground transition-transform duration-200 transform ${telemetryExpanded ? "rotate-180" : ""}`} />
            </div>
          </div>


          <div className={`accordion-content px-4 pb-4 space-y-3 bg-secondary/15 ${!telemetryExpanded ? "accordion-collapsed" : ""}`}>
            

            <div className="space-y-1.5">
              <div className="flex items-center justify-between text-[11px] font-medium">
                <span className="text-muted-foreground">ASIO DSP Workload</span>
                <span className="font-mono font-bold text-foreground">{(telemetry.cpu_load * 100).toFixed(1)}%</span>
              </div>
              <div className="h-2 w-full bg-secondary dark:bg-neutral-800 rounded-full overflow-hidden relative border border-border/20">
                <div
                  className="h-full bg-emerald-500 rounded-full transition-all duration-75"
                  style={{ width: `${Math.min(100, telemetry.cpu_load * 100)}%` }}
                />
                <div
                  className="absolute top-0 bottom-0 w-0.5 bg-foreground dark:bg-white shadow-[0_0_2px_rgba(255,255,255,0.8)]"
                  style={{ left: `${Math.min(100, telemetry.peak_load * 100)}%` }}
                />
              </div>
            </div>


            <div className="grid grid-cols-2 gap-2">
              <div className="bg-card border border-border p-2 rounded-lg flex flex-col justify-between hover:border-foreground/10 transition-colors shadow-2xs">
                <span className="text-[9px] text-muted-foreground font-semibold uppercase tracking-wider">Headroom</span>
                <span className="text-xs font-bold font-mono text-foreground mt-1">{(telemetry.headroom_us / 1000).toFixed(1)} ms</span>
              </div>
              <div className="bg-card border border-border p-2 rounded-lg flex flex-col justify-between hover:border-foreground/10 transition-colors shadow-2xs" title={`ASIO Hardware: ${hardwareLatencyMs.toFixed(1)} ms\nPlugins (VST3): ${pluginLatencyMs.toFixed(1)} ms`}>
                <span className="text-[9px] text-muted-foreground font-semibold uppercase tracking-wider">Total RTL</span>
                <span className="text-xs font-bold font-mono text-blue-500 mt-1">{totalLatencyMs.toFixed(1)} ms</span>
              </div>
              <div className="bg-card border border-border p-2 rounded-lg flex flex-col justify-between hover:border-foreground/10 transition-colors shadow-2xs">
                <span className="text-[9px] text-muted-foreground font-semibold uppercase tracking-wider">Peak Load</span>
                <span className="text-xs font-bold font-mono text-foreground mt-1">{(telemetry.peak_load * 100).toFixed(1)}%</span>
              </div>
              <div className="bg-card border border-border p-2 rounded-lg flex flex-col justify-between hover:border-foreground/10 transition-colors shadow-2xs">
                <span className="text-[9px] text-muted-foreground font-semibold uppercase tracking-wider">Xruns</span>
                <span className={`text-xs font-bold font-mono mt-1 ${telemetry.xrun_count > 0 ? "text-rose-500" : "text-muted-foreground"}`}>
                  {telemetry.xrun_count}
                </span>
              </div>
            </div>

          </div>
        </section>

        {/* SECTION 2: MASTER I/O & GAIN (ACCORDION) */}
        <section id="sec-io-panel" className="border-b border-border transition-colors duration-150">
          

          <div
            onClick={() => setIoExpanded(!ioExpanded)}
            className="flex items-center justify-between px-4 py-3.5 hover:bg-secondary/40 cursor-pointer select-none group focus:outline-none"
            role="button"
            tabIndex={0}
            aria-expanded={ioExpanded}
          >
            <div className="flex items-center gap-2">
              <SlidersHorizontal className="h-4 w-4 text-muted-foreground group-hover:text-foreground transition-colors" />
              <h2 className="text-[11px] font-bold text-muted-foreground uppercase tracking-wider group-hover:text-foreground transition-colors">
                Master I/O & Gain
              </h2>
            </div>
            
            <div className="flex items-center gap-2.5">
              <ChevronDown className={`h-3.5 w-3.5 text-muted-foreground transition-transform duration-200 transform ${ioExpanded ? "rotate-180" : ""}`} />
            </div>
          </div>


          <div className={`accordion-content bg-transparent ${!ioExpanded ? "accordion-collapsed" : ""}`}>
            <IOPanel
              telemetry={telemetry}
              inputGain={inputGain}
              outputGain={outputGain}
              onGainChange={onGainChange}
              isCollapsed={false}
            />
          </div>
        </section>

        {/* SECTION 3: VST3 PLUGIN LIBRARY (ACCORDION) */}
        <section id="sec-plugins" className="flex-1 flex flex-col min-h-0 min-w-0">
          

          <div
            onClick={() => setPluginsExpanded(!pluginsExpanded)}
            className="flex items-center justify-between px-4 py-3.5 hover:bg-secondary/40 cursor-pointer select-none group focus:outline-none shrink-0"
            role="button"
            tabIndex={0}
            aria-expanded={pluginsExpanded}
          >
            <div className="flex items-center gap-2">
              <PlugZap className="h-4 w-4 text-muted-foreground group-hover:text-foreground transition-colors" />
              <h2 className="text-[11px] font-bold text-muted-foreground uppercase tracking-wider group-hover:text-foreground transition-colors">
                VST3 Plugins
              </h2>
            </div>
            
            <div className="flex items-center gap-2">
              {!pluginsExpanded && (
                <span className="text-[10px] font-mono font-bold bg-secondary px-1.5 py-0.5 rounded text-foreground">
                  {filteredPlugins.length}
                </span>
              )}

              <button
                onClick={(e) => {
                  e.stopPropagation();
                  onRefreshPlugins();
                }}
                disabled={isScanning}
                className="p-1 hover:bg-secondary rounded text-muted-foreground hover:text-foreground transition disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer"
                title="Scan for VST3 Plugins"
              >
                <RefreshCw className={`h-3.5 w-3.5 ${isScanning ? "animate-spin" : ""}`} />
              </button>

              <ChevronDown className={`h-3.5 w-3.5 text-muted-foreground transition-transform duration-200 transform ${pluginsExpanded ? "rotate-180" : ""}`} />
            </div>
          </div>


          <div className={`accordion-content bg-transparent overflow-hidden ${pluginsExpanded ? "flex-1 flex flex-col min-h-0 px-4 pb-4" : "accordion-collapsed"}`}>
            

            <div className="relative shrink-0 mb-3 mt-1">
              <Search className="absolute left-3 top-2.5 h-4 w-4 text-muted-foreground pointer-events-none" />
              <input
                type="text"
                value={searchQuery}
                onChange={(e) => onSearchQueryChange(e.target.value)}
                className="w-full bg-secondary/85 hover:bg-secondary border border-border rounded-lg pl-9 pr-8 py-2 text-xs outline-none placeholder:text-muted-foreground focus:ring-2 focus:ring-ring focus:border-border transition-all duration-150"
                placeholder="Search plugin library..."
              />
              {searchQuery && (
                <button
                  onClick={() => onSearchQueryChange("")}
                  className="absolute right-2.5 top-2.5 text-muted-foreground hover:text-foreground transition-colors"
                  title="Clear Search"
                >
                  <Plus className="h-4 w-4 rotate-45" />
                </button>
              )}
            </div>


            <div className="flex-1 overflow-y-auto pr-1 flex flex-col gap-2 min-h-0">
              {isScanning ? (
                <div className="flex flex-col gap-2">
                  <div className="flex flex-col items-center justify-center p-6 border border-dashed border-border/60 rounded-xl bg-secondary/10 relative overflow-hidden select-none">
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
                      className="bg-card hover:bg-accent/40 border border-border hover:border-blue-500/50 p-2.5 rounded-lg cursor-grab active:cursor-grabbing flex items-center justify-between text-left transition group shrink-0 select-none hover:shadow-2xs"
                    >
                      <div className="min-w-0 flex-1 pr-2">
                        <div className="text-xs font-semibold text-foreground truncate">{plugin.name}</div>
                        <div className="text-[10px] text-muted-foreground truncate">{plugin.developer} &bull; {plugin.category}</div>
                      </div>
                      <Plus className="h-3.5 w-3.5 text-muted-foreground group-hover:text-foreground opacity-50 group-hover:opacity-100 transition shrink-0" />
                    </div>
                  ))}
                  {filteredPlugins.length === 0 && (
                    <div className="text-xs text-muted-foreground text-center py-4">No plugins found</div>
                  )}
                </>
              )}
            </div>

          </div>
        </section>

      </div>
    </aside>
  );
}
