import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";

export function TrayMenu() {
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const finalize = () => {
      if (rootRef.current) {
        const rect = rootRef.current.getBoundingClientRect();
        const width = Math.ceil(rect.width);
        const height = Math.ceil(rect.height);
        invoke("finalize_tray_menu", { width, height }).catch((err) => {
          console.error("failed to finalize tray menu:", err);
        });
      }
    };

    // 1st measure: requestAnimationFrame
    const rafId = requestAnimationFrame(() => {
      finalize();
    });

    // 2nd measure: ~60ms later
    const timeoutId = setTimeout(() => {
      finalize();
    }, 60);

    return () => {
      cancelAnimationFrame(rafId);
      clearTimeout(timeoutId);
    };
  }, []);

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        getCurrentWebviewWindow().close().catch(() => {});
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, []);

  const handleAction = async (action: string) => {
    try {
      await invoke("tray_action", { action });
    } catch (err) {
      console.error(`failed to invoke tray_action for ${action}:`, err);
    } finally {
      await getCurrentWebviewWindow().close();
    }
  };

  return (
    <div
      ref={rootRef}
      className="te-menu-enter flex w-[190px] select-none flex-col border border-[#e5e5e5]/15 bg-[#0a090d] py-1 font-mono text-[12px] lowercase tracking-[0.08em] text-[#b2b2b2]"
    >
      {/* Header */}
      <div className="mb-1 cursor-default select-none border-b border-[#e5e5e5]/5 bg-[#0f0e12] px-3 py-1 text-[11px] lowercase tracking-[0.1em] text-[#ff6600]">
        patchtray
      </div>

      {/* Show / Hide */}
      <button
        onClick={() => handleAction("show")}
        className="w-full text-left px-3 py-1.5 flex items-center justify-between transition-colors outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer text-[#b2b2b2] hover:bg-[#ff6600] hover:text-black"
      >
        show main window
      </button>
      <button
        onClick={() => handleAction("hide")}
        className="w-full text-left px-3 py-1.5 flex items-center justify-between transition-colors outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer text-[#b2b2b2] hover:bg-[#ff6600] hover:text-black"
      >
        hide to tray
      </button>

      <div className="h-[1px] bg-[#e5e5e5]/10 my-1" />

      {/* Settings */}
      <button
        onClick={() => handleAction("settings")}
        className="w-full text-left px-3 py-1.5 flex items-center justify-between transition-colors outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer text-[#b2b2b2] hover:bg-[#ff6600] hover:text-black"
      >
        settings
      </button>

      <div className="h-[1px] bg-[#e5e5e5]/10 my-1" />

      {/* Exit */}
      <button
        onClick={() => handleAction("exit")}
        className="w-full text-left px-3 py-1.5 flex items-center justify-between transition-colors outline-none focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#ff6600] cursor-pointer text-[#ef4444] hover:bg-[#ff6600] hover:text-black"
      >
        exit
      </button>
    </div>
  );
}
