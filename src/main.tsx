import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import { AppDialogProvider } from "./components/AppDialog";
import { AppToastProvider } from "./components/AppToast";
import { TutorialProvider } from "./tutorial/TutorialProvider";
import type { AppSettings } from "./types";
import "./index.css";

// Font preferences bootstrap. The three windows (main app, editor titlebar,
// tray menu) all load this entry, so font application lives here at module
// scope — never as an effect inside App.tsx, which only covers the main
// window. The guard mirrors the Tauri-environment convention used by the e2e
// IPC mock (e2e/mocks/tauri-ipc.ts injects window.__TAURI_INTERNALS__ before
// the bundle runs, as does the real runtime); outside Tauri (bare vite dev)
// the whole block is skipped. Tauri APIs are imported dynamically so the
// guard is the single gate and non-Tauri environments never touch them.
if ("__TAURI_INTERNALS__" in window) {
  void (async () => {
    const { invoke } = await import("@tauri-apps/api/core");
    const { listen } = await import("@tauri-apps/api/event");
    const { applyFontPreferences } = await import("./app/applyFontPreferences");
    try {
      const settings = await invoke<AppSettings>("get_settings");
      applyFontPreferences(settings.preferences);
    } catch {
      // Non-fatal: settings load failures leave the default font stack in place.
    }
    try {
      // Backend emits this after every successful update_settings with the
      // full saved AppSettings document as the payload.
      await listen<AppSettings>("settings-updated", (event) => {
        applyFontPreferences(event.payload?.preferences);
      });
    } catch {
      // Non-fatal: without the listener, fonts still apply on next boot.
    }
  })();
}

// The three windows (main App, plugin-editor titlebar strip, tray menu) all load
// this entry; heavy view code is split into lazy chunks so the 32px titlebar and
// tray windows never parse @xyflow/react or the graph UI.
const App = lazy(() => import("./App"));
const EditorTitleBar = lazy(() =>
  import("./components/EditorTitleBar").then((module) => ({ default: module.EditorTitleBar })),
);
const TrayMenu = lazy(() =>
  import("./components/TrayMenu").then((module) => ({ default: module.TrayMenu })),
);

// Suppress the native WebView context menu app-wide. Editable text fields
// (input / textarea / contenteditable) keep the native menu so clipboard
// copy/paste still works. The custom graph/component menus call preventDefault
// themselves and open via React state.
document.addEventListener("contextmenu", (event) => {
  const target = event.target as HTMLElement | null;
  const editable =
    target?.isContentEditable ||
    !!target?.closest("input, textarea, [contenteditable]");
  if (!editable) {
    event.preventDefault();
  }
});

// Block native drag-and-drop of webview content (selected text, images) so
// the UI can't be "picked up" like a webpage. Intentional drags — sidebar
// plugin entries and port rows in configure mode — opt in via draggable="true";
// dragging selected text out of editable fields also stays allowed.
document.addEventListener("dragstart", (event) => {
  const target = event.target as HTMLElement | null;
  const intentional =
    target?.closest('[draggable="true"]') ||
    target?.closest("input, textarea, [contenteditable]");
  if (!intentional) {
    event.preventDefault();
  }
});

// The plugin-editor Tauri window loads this same bundle with a query param so
// the top-strip child webview renders ONLY the title bar (no router).
const params = new URLSearchParams(window.location.search);
const view = params.get("view");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <AppDialogProvider>
      <AppToastProvider>
        <Suspense fallback={null}>
          {view === "editor-titlebar" ? <EditorTitleBar /> : view === "tray-menu" ? <TrayMenu /> : (
            <TutorialProvider>
              <App />
            </TutorialProvider>
          )}
        </Suspense>
      </AppToastProvider>
    </AppDialogProvider>
  </React.StrictMode>
);
