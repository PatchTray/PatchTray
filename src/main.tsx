import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { EditorTitleBar } from "./components/EditorTitleBar";
import { TrayMenu } from "./components/TrayMenu";
import { AppDialogProvider } from "./components/AppDialog";
import { AppToastProvider } from "./components/AppToast";
import { TutorialProvider } from "./tutorial/TutorialProvider";
import "./index.css";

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

// Spike: the plugin-editor Tauri window loads this same bundle with a query
// param so the top-strip child webview renders ONLY the title bar (no router).
const params = new URLSearchParams(window.location.search);
const view = params.get("view");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <AppDialogProvider>
      <AppToastProvider>
        {view === "editor-titlebar" ? <EditorTitleBar /> : view === "tray-menu" ? <TrayMenu /> : (
          <TutorialProvider>
            <App />
          </TutorialProvider>
        )}
      </AppToastProvider>
    </AppDialogProvider>
  </React.StrictMode>
);
