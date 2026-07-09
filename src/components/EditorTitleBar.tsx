import { getCurrentWindow } from "@tauri-apps/api/window";
import { invoke } from "@tauri-apps/api/core";
import { useEffect } from "react";

// Title-bar strip for plugin-editor window, mirroring the main Header's style and theme.
export function EditorTitleBar() {
  const win = getCurrentWindow();
  const params = new URLSearchParams(window.location.search);
  // Extract title from parameters (name -> nodeId -> default label).
  const title = (params.get("name") || params.get("nodeId") || "plugin editor").toLowerCase();

  // Sync local theme state with the main window using shared localStorage.
  useEffect(() => {
    const saved = localStorage.getItem("theme");
    const isDark = saved !== "light";
    if (isDark) {
      document.documentElement.classList.add("dark");
    } else {
      document.documentElement.classList.remove("dark");
    }
  }, []);

  return (
    <header
      data-tauri-drag-region
      className="h-7 bg-[#0a090d] border-b border-[#e5e5e5]/10 flex items-center justify-between px-3 select-none shrink-0"
    >
      <span
        data-tauri-drag-region
        className="text-[10px] tracking-[0.08em] lowercase text-[#b2b2b2] truncate"
        title={title}
      >
        {title}
      </span>
      <div className="flex items-center gap-0.5">
        <button
          onClick={() => { win.minimize(); }}
          className="h-7 w-7 flex items-center justify-center text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#e5e5e5]/10 transition-colors cursor-pointer text-[11px]"
          title="Minimize"
        >
          ‒
        </button>
        <button
          onClick={async () => {
            // Enqueue the C++ detach/destroy of the JUCE child. Do NOT close this
            // window here — the event pump destroys it after C++ confirms the
            // child is detached (EVENT_WINDOW code=2), so teardown never races.
            const id = params.get("nodeId");
            if (id) {
              try {
                await invoke("close_plugin_editor", { nodeId: id });
              } catch {
                // ignore — the engine may already be tearing down
              }
            }
          }}
          className="h-7 w-7 flex items-center justify-center text-[#b2b2b2] hover:text-[#f5f5f5] hover:bg-[#ef4444] transition-colors cursor-pointer text-[11px]"
          title="Close"
        >
          ×
        </button>
      </div>
    </header>
  );
}
