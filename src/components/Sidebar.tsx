import { memo, useState, type MouseEvent, type Ref } from "react";

import type { PluginLibraryItem } from "../types";
import { IOPanel } from "./IOPanel";
import { useTelemetry } from "../stores/telemetryStore";

type SidebarProps = {
  statusRunning: boolean;
  pluginLatencyMs: number;
  hardwareLatencyMs: number;
  totalLatencyMs: number;
  searchQuery: string;
  onSearchQueryChange: (query: string) => void;
  searchInputRef?: Ref<HTMLInputElement>;
  filteredPlugins: PluginLibraryItem[];
  onAddPluginByPath: (name: string, path: string) => void;
  onToggleEngine: () => void;
  startDisabled?: boolean;
  isScanning: boolean;
  onRefreshPlugins: () => void;
  inputGain: number;
  outputGain: number;
  onGainChange: (type: "input" | "output", value: number) => void;
  isBackgrounded: boolean;
  onPluginContextMenu?: (event: MouseEvent, plugin: PluginLibraryItem) => void;
};

/**
 * Memoized: node drags rerender App on every pointer move, and this subtree
 * (the unvirtualized plugin list plus two IOPanels) is the most expensive
 * thing above the canvas. Every prop is a primitive or a stable callback, so
 * the default shallow comparison keeps it out of drag frames entirely.
 */
export const Sidebar = memo(function Sidebar({
  statusRunning,
  pluginLatencyMs,
  hardwareLatencyMs,
  totalLatencyMs,
  searchQuery,
  onSearchQueryChange,
  searchInputRef,
  filteredPlugins,
  onAddPluginByPath,
  onToggleEngine,
  startDisabled = false,
  isScanning,
  onRefreshPlugins,
  inputGain,
  outputGain,
  onGainChange,
  isBackgrounded,
  onPluginContextMenu,
}: SidebarProps) {
  const [isCollapsed, setIsCollapsed] = useState(false);
  const [telemetryExpanded, setTelemetryExpanded] = useState(false);
  const [ioExpanded, setIoExpanded] = useState(true);
  const [pluginsExpanded, setPluginsExpanded] = useState(true);
  const telemetry = useTelemetry();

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
      <aside className="w-[56px] bg-[#0f0e12] border-r border-[#e5e5e5]/20 flex flex-col relative shrink-0 min-h-0 select-none z-10 font-mono text-label tracking-[0.08em] font-normal">
        <button
          id="sidebar-toggle-btn"
          onClick={() => { setIsCollapsed(false); }}
          className="absolute top-4 -right-3 h-6 w-6 rounded-none bg-[#0f0e12] border border-[#e5e5e5]/20 flex items-center justify-center text-[#f5f5f5] hover:text-[#ff6600] hover:border-[#ff6600] cursor-pointer transition-colors duration-150 z-30 text-label whitespace-nowrap focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Expand Sidebar"
        >
          ⮞
        </button>

        <div className="absolute inset-0 flex flex-col items-center pt-6 pb-4 bg-transparent z-20">
          <button
            onClick={onToggleEngine}
            disabled={startDisabled}
            className="w-8 h-8 flex items-center justify-center hover:bg-[#e5e5e5]/10 rounded-none transition-colors mb-5 relative shrink-0 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] disabled:cursor-not-allowed disabled:opacity-30"
            title={`audio engine: ${statusRunning ? "running" : "stopped"} (click to toggle)`}
          >
            <span className={`h-2.5 w-2.5 rounded-none ${statusRunning ? "bg-[#00ff66]" : "bg-[#ef4444]"}`} />
          </button>

          <div className="w-8 h-px bg-[#e5e5e5]/20 mb-5 shrink-0" />

          <div className="flex flex-col gap-4 w-full px-2 flex-1 items-center">
            <div className="rail-btn-group relative flex justify-center w-full">
              <button
                onClick={() => { expandAndFocusSection("telemetry"); }}
                className="w-10 h-8 hover:bg-[#e5e5e5]/10 text-[#b2b2b2] hover:text-[#f5f5f5] rounded-none transition-colors duration-150 cursor-pointer flex items-center justify-center relative font-mono text-label tracking-[0.08em] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                title="ASIO Telemetry"
              >
                tel
              </button>
              <div className="rail-tooltip bg-[#0f0e12] text-[#f5f5f5] border border-[#e5e5e5]/20 text-label px-2 py-1.5 rounded-none shadow-none font-mono tracking-[0.08em] flex items-center gap-2">
                <span>telemetry</span>
                <span className="text-[#00ff66] font-mono">
                  {(telemetry.cpu_load * 100).toFixed(1)}%
                </span>
              </div>
            </div>

            <IOPanel
              inputGain={inputGain}
              outputGain={outputGain}
              onGainChange={onGainChange}
              isCollapsed={true}
              isBackgrounded={isBackgrounded}
              onExpandSection={() => { expandAndFocusSection("io-panel"); }}
            />

            <div className="rail-btn-group relative flex justify-center w-full">
              <button
                onClick={() => { expandAndFocusSection("plugins"); }}
                className="w-10 h-8 hover:bg-[#e5e5e5]/10 text-[#b2b2b2] hover:text-[#f5f5f5] rounded-none transition-colors duration-150 cursor-pointer flex items-center justify-center shrink-0 font-mono text-label tracking-[0.08em] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                title="VST3 Plugins"
              >
                vst
              </button>
              <div className="rail-tooltip bg-[#0f0e12] text-[#f5f5f5] border border-[#e5e5e5]/20 text-label px-2 py-1.5 rounded-none shadow-none font-mono tracking-[0.08em]">
                vst3 plugins ({filteredPlugins.length})
              </div>
            </div>
          </div>

          <div className="mt-auto px-2 w-full flex flex-col items-center gap-4 shrink-0">
            <button
              onClick={() => { expandAndFocusSection("telemetry"); }}
              className="w-3.5 h-3.5 rounded-none bg-neutral-700 hover:bg-neutral-600 transition focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
              title="telemetry status area"
            />
          </div>
        </div>
      </aside>
    );
  }

  return (
    <aside className="w-[320px] bg-[#0f0e12] border-r border-[#e5e5e5]/20 flex flex-col relative z-10 shrink-0 min-h-0 font-mono text-label tracking-[0.08em] font-normal">
      <button
        id="sidebar-toggle-btn"
        onClick={() => { setIsCollapsed(true); }}
        className="absolute top-4 -right-3 h-6 w-6 rounded-none bg-[#0f0e12] border border-[#e5e5e5]/20 flex items-center justify-center text-[#f5f5f5] hover:text-[#ff6600] hover:border-[#ff6600] cursor-pointer transition-colors duration-150 z-30 text-label whitespace-nowrap focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
          title="Collapse Sidebar"
        >
          ⮜
        </button>

      <div id="sidebar-main-content" className="flex-1 flex flex-col min-h-0 overflow-y-auto overflow-x-hidden">
        {/* SECTION 1: ASIO DRIVER TELEMETRY (ACCORDION) */}
        <section id="sec-telemetry" className="border-b border-[#e5e5e5]/10 transition-colors duration-150">
          <div
            onClick={() => { setTelemetryExpanded(!telemetryExpanded); }}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                setTelemetryExpanded(!telemetryExpanded);
              }
            }}
            className="flex items-center justify-between gap-2 px-4 py-3 hover:bg-[#e5e5e5]/5 cursor-pointer select-none group focus:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] text-[#b2b2b2]"
            role="button"
            tabIndex={0}
            aria-expanded={telemetryExpanded}
          >
            <div className="flex items-center gap-2 flex-1 min-w-0 pr-2">
              <span className="text-[#f5f5f5] min-w-0 truncate">telemetry ————</span>
              {!telemetryExpanded && (
                <span className="text-[#b2b2b2] shrink-0 font-mono text-tiny font-normal">
                  {(telemetry.cpu_load * 100).toFixed(1)}%
                </span>
              )}
            </div>

            <div className="flex items-center gap-3 shrink-0 font-mono text-label">
              <button
                disabled={startDisabled}
                onClick={(e) => {
                  e.stopPropagation();
                  onToggleEngine();
                }}
                className="focus:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] disabled:cursor-not-allowed disabled:opacity-30"
                title={statusRunning ? "click to stop engine" : startDisabled ? "fix invalid channel bindings before starting" : "click to start engine"}
              >
                <span className={`font-mono text-tiny font-normal tracking-[0.08em] ${statusRunning ? "text-[#00ff66]" : "text-[#ef4444]"}`}>
                  {statusRunning ? "[ running ]" : "[ stopped ]"}
                </span>
              </button>

              <span className="text-[#b2b2b2] group-hover:text-[#f5f5f5] transition-colors font-mono">
                {telemetryExpanded ? "[ ⮝ ]" : "[ ⮟ ]"}
              </span>
            </div>
          </div>

          <div className={`accordion-content px-4 pb-4 space-y-3 bg-[#e5e5e5]/5 ${!telemetryExpanded ? "accordion-collapsed" : ""}`}>
            <div className="space-y-1.5 mt-2">
              <div className="flex items-center justify-between text-label font-mono tracking-[0.08em]">
                <span className="text-[#b2b2b2]">dsp workload</span>
                <span className="text-[#f5f5f5]">{(telemetry.cpu_load * 100).toFixed(1)}%</span>
              </div>
              <div className="h-2 w-full bg-[#e5e5e5]/10 rounded-none overflow-hidden relative">
                <div
                  className="h-full origin-left bg-[#00ff66] transition-transform duration-75"
                  style={{ transform: `scaleX(${Math.min(1, Math.max(0, telemetry.cpu_load))})` }}
                />
                <div
                  className="absolute top-0 bottom-0 w-[1px] bg-[#f5f5f5]"
                  style={{ left: `${Math.min(100, telemetry.peak_load * 100)}%` }}
                />
              </div>
            </div>

            <div className="grid grid-cols-2 bg-[#e5e5e5]/20 gap-[1px] border border-[#e5e5e5]/20 rounded-none">
              <div className="bg-[#0f0e12] p-2 flex flex-col justify-between">
                <span className="text-tiny text-[#b2b2b2] font-mono tracking-[0.08em]">headroom</span>
                <span className="text-label font-mono text-[#f5f5f5] mt-1">{(telemetry.headroom_us / 1000).toFixed(1)} ms</span>
              </div>
              <div className="bg-[#0f0e12] p-2 flex flex-col justify-between" title={`device hardware: ${hardwareLatencyMs.toFixed(1)} ms\nplugins (vst3): ${pluginLatencyMs.toFixed(1)} ms`}>
                <span className="text-tiny text-[#b2b2b2] font-mono tracking-[0.08em]">total rtl</span>
                <span className="text-label font-mono text-[#ff6600] mt-1">{totalLatencyMs.toFixed(1)} ms</span>
              </div>
              <div className="bg-[#0f0e12] p-2 flex flex-col justify-between">
                <span className="text-tiny text-[#b2b2b2] font-mono tracking-[0.08em]">peak load</span>
                <span className="text-label font-mono text-[#f5f5f5] mt-1">{(telemetry.peak_load * 100).toFixed(1)}%</span>
              </div>
              <div
                className="bg-[#0f0e12] p-2 flex flex-col justify-between"
                title="DSP deadline misses / native device discontinuities"
              >
                <span className="text-tiny text-[#b2b2b2] font-mono tracking-[0.08em]">xruns dsp/dev</span>
                <span className={`text-label font-mono mt-1 ${telemetry.xrun_count > 0 ? "text-[#ef4444]" : "text-[#b2b2b2]"}`}>
                  {telemetry.dsp_xrun_count ?? telemetry.xrun_count}/{(telemetry.device_xrun_count ?? -1) >= 0 ? telemetry.device_xrun_count : "—"}
                </span>
              </div>
            </div>
          </div>
        </section>

        {/* SECTION 2: MASTER I/O & GAIN (ACCORDION) */}
        <section id="sec-io-panel" className="border-b border-[#e5e5e5]/10 transition-colors duration-150">
          <div
            onClick={() => { setIoExpanded(!ioExpanded); }}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                setIoExpanded(!ioExpanded);
              }
            }}
            className="flex items-center justify-between gap-2 px-4 py-3 hover:bg-[#e5e5e5]/5 cursor-pointer select-none group focus:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] font-mono text-label tracking-[0.08em] text-[#b2b2b2]"
            role="button"
            tabIndex={0}
            aria-expanded={ioExpanded}
          >
            <div className="flex items-center gap-2 flex-1 min-w-0 pr-2">
              <span className="text-[#f5f5f5] min-w-0 truncate">master i/o ————</span>
            </div>

            <div className="flex items-center gap-2.5 shrink-0">
              <span className="text-[#b2b2b2] group-hover:text-[#f5f5f5] transition-colors font-mono">
                {ioExpanded ? "[ ⮝ ]" : "[ ⮟ ]"}
              </span>
            </div>
          </div>

          <div className={`accordion-content bg-transparent ${!ioExpanded ? "accordion-collapsed" : ""}`}>
            <IOPanel
              inputGain={inputGain}
              outputGain={outputGain}
              onGainChange={onGainChange}
              isCollapsed={false}
              isBackgrounded={isBackgrounded}
            />
          </div>
        </section>

        {/* SECTION 3: VST3 PLUGIN LIBRARY (ACCORDION) */}
        <section id="sec-plugins" data-tour="plugin-library" className="flex-1 flex flex-col min-h-0 min-w-0">
          <div
            onClick={() => { setPluginsExpanded(!pluginsExpanded); }}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                setPluginsExpanded(!pluginsExpanded);
              }
            }}
            className="flex items-center justify-between gap-2 px-4 py-3 hover:bg-[#e5e5e5]/5 cursor-pointer select-none group focus:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] shrink-0 font-mono text-label tracking-[0.08em] text-[#b2b2b2]"
            role="button"
            tabIndex={0}
            aria-expanded={pluginsExpanded}
          >
            <div className="flex items-center gap-2 flex-1 min-w-0 pr-2">
              <span className="text-[#f5f5f5] min-w-0 truncate">vst3 plugins ————</span>
              <span className="text-[#b2b2b2] shrink-0 font-mono text-tiny font-normal">
                {filteredPlugins.length}
              </span>
            </div>

            <div className="flex items-center gap-2.5 shrink-0">
              <button
                onClick={(e) => {
                  e.stopPropagation();
                  onRefreshPlugins();
                }}
                disabled={isScanning}
                className="hover:text-[#ff6600] disabled:opacity-50 disabled:cursor-not-allowed cursor-pointer focus:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] font-mono text-label"
                title="scan for vst3 plugins"
              >
                {isScanning ? "[ scanning... ]" : "[ scan ]"}
              </button>

              <span className="text-[#b2b2b2] group-hover:text-[#f5f5f5] transition-colors font-mono font-normal">
                {pluginsExpanded ? "[ ⮝ ]" : "[ ⮟ ]"}
              </span>
            </div>
          </div>

          <div className={`accordion-content bg-transparent overflow-hidden ${pluginsExpanded ? "flex-1 flex flex-col min-h-0 px-4 pb-4" : "accordion-collapsed"}`}>
            <div className="relative shrink-0 mb-3 mt-1 font-mono">
              <input
                ref={searchInputRef}
                type="text"
                value={searchQuery}
                onChange={(e) => { onSearchQueryChange(e.target.value); }}
                className="w-full bg-[#0f0e12] hover:bg-[#e5e5e5]/5 border border-[#e5e5e5]/20 rounded-none px-3 py-1.5 text-label tracking-[0.08em] outline-none placeholder:text-[#a0a0a5] text-[#f5f5f5] focus:border-[#ff6600] focus-visible:ring-1 focus-visible:ring-[#ff6600] transition-colors duration-150"
                placeholder="search..."
              />
              {searchQuery && (
                <button
                  onClick={() => { onSearchQueryChange(""); }}
                  className="absolute right-2 top-0 bottom-0 text-[#b2b2b2] hover:text-[#ff6600] font-mono text-label cursor-pointer flex items-center focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600]"
                  title="clear search"
                >
                  [ × ]
                </button>
              )}
            </div>

            <div className="flex-1 overflow-y-auto pr-1 flex flex-col min-h-0 divide-y divide-[#e5e5e5]/10 border-t border-b border-[#e5e5e5]/10">
              {isScanning ? (
                <div className="py-4 text-center font-mono text-label tracking-[0.08em] text-[#b2b2b2] animate-pulse">
                  scanning...
                </div>
              ) : (
                <>
                  {filteredPlugins.map((plugin) => (
                    <div
                      key={plugin.name}
                      onClick={() => onAddPluginByPath(plugin.name, plugin.path)}
                      onContextMenu={(e) => {
                        if (onPluginContextMenu) {
                          e.preventDefault();
                          onPluginContextMenu(e, plugin);
                        }
                      }}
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
                      className="bg-[#0f0e12] hover:bg-[#e5e5e5]/5 py-2 px-1 cursor-grab active:cursor-grabbing flex items-center justify-between text-left transition duration-150 group shrink-0 select-none font-mono focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] plugin-row"
                    >
                      <div className="min-w-0 flex-1 pr-2">
                        <div className="text-label text-[#f5f5f5] tracking-[0.08em] truncate lowercase">
                          {plugin.name.toLowerCase()} · <span className="text-[#b2b2b2]">{plugin.developer.toLowerCase()}</span>
                        </div>
                      </div>
                      <span className="text-label text-[#b2b2b2] group-hover:text-[#ff6600] transition-colors shrink-0">
                        [ + ]
                      </span>
                    </div>
                  ))}
                  {filteredPlugins.length === 0 && (
                    <div className="text-label font-mono tracking-[0.08em] text-[#b2b2b2] text-center py-4">no plugins found</div>
                  )}
                </>
              )}
            </div>
          </div>
        </section>
      </div>
    </aside>
  );
});
