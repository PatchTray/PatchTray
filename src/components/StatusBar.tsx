import { memo, useState, type MouseEvent } from "react";
import { ContextMenu, type ContextMenuItem } from "./ContextMenu";
import type { DeviceState } from "../types";

export type TutorialMode = "hidden" | "offer" | "active" | "resume";

type StatusBarProps = {
  deviceState: DeviceState;
  statusRunning: boolean;
  totalLatencyMs: number;
  totalLatencySamples: number;
  pluginLatencyMs: number;
  hardwareLatencyMs: number;
  onOpenSettings?: () => void;
  updateVersion?: string;
  onOpenUpdates?: () => void;
  tutorialMode?: TutorialMode;
  tutorialStep?: number;
  onRunGuide?: () => void;
  onExitGuide?: () => void;
  onResumeGuide?: () => void;
};

/** Memoized to stay out of node-drag rerenders; see the note on `Sidebar`. */
export const StatusBar = memo(function StatusBar({
  deviceState,
  statusRunning,
  totalLatencyMs,
  totalLatencySamples,
  pluginLatencyMs,
  hardwareLatencyMs,
  onOpenSettings,
  updateVersion,
  onOpenUpdates,
  tutorialMode = "hidden",
  tutorialStep,
  onRunGuide,
  onExitGuide,
  onResumeGuide,
}: StatusBarProps) {
  const [menu, setMenu] = useState<{ x: number; y: number; items: ContextMenuItem[] } | null>(null);

  const handleContextMenu = (event: MouseEvent) => {
    event.preventDefault();
    setMenu({
      x: event.clientX,
      y: event.clientY,
      items: [
        { isHeader: true, label: "device status" },
        { label: "open settings", onClick: () => onOpenSettings?.() },
      ],
    });
  };

  return (
    <>
      <footer
        data-tour="tutorial-status"
        onContextMenu={handleContextMenu}
        className="min-h-[28px] py-1 bg-[#0a090d] border-t border-[#e5e5e5]/10 flex items-center justify-between px-4 font-mono text-label tracking-normal lowercase text-[#b2b2b2] z-20 select-none shrink-0"
      >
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
          {updateVersion && (
            <>
              <button
                type="button"
                onClick={onOpenUpdates}
                aria-label={`update ${updateVersion} available`}
                className="text-[#ff6600] hover:text-[#ff8833] transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                [ update {updateVersion} available ]
              </button>
              <span className="text-[#e5e5e5]/20">│</span>
            </>
          )}
          {tutorialMode === "offer" && (
            <>
              <span className="text-[#b2b2b2]/70">new to patchtray?</span>
              <button
                type="button"
                onClick={onRunGuide}
                className="text-[#ff6600] hover:text-[#ff8833] transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                [ run guide ]
              </button>
              <span className="text-[#e5e5e5]/20">│</span>
            </>
          )}
          {tutorialMode === "active" && (
            <>
              <span className="text-[#ff6600]">
                tutorial · {String(tutorialStep ?? 0).padStart(2, "0")}/05
              </span>
              <button
                type="button"
                onClick={onExitGuide}
                className="text-[#b2b2b2] hover:text-[#ef4444] transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                [ exit ]
              </button>
              <span className="text-[#e5e5e5]/20">│</span>
            </>
          )}
          {tutorialMode === "resume" && (
            <>
              <button
                type="button"
                onClick={onResumeGuide}
                className="text-[#ff6600] hover:text-[#ff8833] transition-colors cursor-pointer outline-none focus-visible:outline focus-visible:outline-2 focus-visible:outline-[#ff6600] focus-visible:outline-offset-2"
              >
                [ resume guide ]
              </button>
              <span className="text-[#e5e5e5]/20">│</span>
            </>
          )}
          <span>
            rtl: <span className="text-[#f5f5f5]">{totalLatencyMs.toFixed(1)} ms ({totalLatencySamples} smp)</span>
            <span className="text-[#b2b2b2]/60 ml-1.5">
              plg {pluginLatencyMs.toFixed(1)} ms · hw {hardwareLatencyMs.toFixed(1)} ms
            </span>
          </span>
          <span className="text-[#e5e5e5]/20">│</span>
          <span className={statusRunning ? "text-[#00ff66]" : "text-[#b2b2b2]/50"}>
            [ {statusRunning ? "synced" : "offline"} ]
          </span>
        </div>
      </footer>

      {menu && (
        <ContextMenu x={menu.x} y={menu.y} items={menu.items} onClose={() => { setMenu(null); }} />
      )}
    </>
  );
});
