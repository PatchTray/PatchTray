import { getCurrentWindow } from "@tauri-apps/api/window";
import { invoke } from "@tauri-apps/api/core";
import { Minus, X } from "lucide-react";
import { useEffect } from "react";

// Title-bar strip rendered inside the plugin-editor window's top child webview.
// The bare native region below hosts the reparented JUCE plugin editor (WS_CHILD).
// Mirrors the main Header's window-control styling and theme.
export function EditorTitleBar() {
  const win = getCurrentWindow();
  const params = new URLSearchParams(window.location.search);
  // URLSearchParams already percent-decodes the value; prefer the plugin name,
  // fall back to the node ID, then a generic label.
  const title = params.get("name") || params.get("nodeId") || "Plugin Editor";

  // Match the main window's theme. The main app stores the theme in localStorage
  // and applies it via the `dark` class on <html>. This strip webview loads the
  // same bundle, so it shares localStorage — read the theme and apply the class
  // here too so the title bar matches the main window's dark/light appearance.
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
      className="h-[32px] bg-card border-b border-border flex items-center justify-between px-3 select-none shrink-0"
    >
      <span
        data-tauri-drag-region
        className="font-semibold text-sm text-foreground truncate"
        title={title}
      >
        {title}
      </span>
      <div className="flex items-center gap-0.5">
        <button
          onClick={() => win.minimize()}
          className="h-8 w-8 flex items-center justify-center hover:bg-secondary rounded text-muted-foreground hover:text-foreground transition cursor-pointer"
          title="Minimize"
        >
          <Minus className="h-3.5 w-3.5" />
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
          className="h-8 w-8 flex items-center justify-center hover:bg-red-600 hover:text-white rounded text-muted-foreground transition cursor-pointer"
          title="Close"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </div>
    </header>
  );
}
