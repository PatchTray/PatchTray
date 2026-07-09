import { useState, type MouseEvent } from "react";
import { ContextMenu, type ContextMenuItem } from "./ContextMenu";
import type { DeviceState } from "../types";

type StatusBarProps = {
  deviceState: DeviceState;
  statusRunning: boolean;
  totalLatencyMs: number;
  totalLatencySamples: number;
  pluginLatencyMs: number;
  hardwareLatencyMs: number;
  onOpenSettings?: () => void;
};

export function StatusBar({
  deviceState,
  statusRunning,
  totalLatencyMs,
  totalLatencySamples,
  pluginLatencyMs,
  hardwareLatencyMs,
  onOpenSettings,
}: StatusBarProps) {
  const [menu, setMenu] = useState<{ x: number; y: number; items: ContextMenuItem[] } | null>(null);

  const handleContextMenu = (event: MouseEvent) => {
    event.preventDefault();
    setMenu({
      x: event.clientX,
      y: event.clientY,
      items: [
        { isHeader: true, label: "device status" },
        { label: "open settings (asio)", onClick: () => onOpenSettings?.() },
      ],
    });
  };

  return (
    <>
      <footer
        onContextMenu={handleContextMenu}
        className="min-h-[28px] py-1 bg-[#0a090d] border-t border-[#e5e5e5]/10 flex items-center justify-between px-4 font-mono text-[10px] tracking-normal lowercase text-[#b2b2b2] z-20 select-none shrink-0"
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
}
