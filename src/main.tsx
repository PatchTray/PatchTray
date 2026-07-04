import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { EditorTitleBar } from "./components/EditorTitleBar";
import "./index.css";

// Spike: the plugin-editor Tauri window loads this same bundle with a query
// param so the top-strip child webview renders ONLY the title bar (no router).
const params = new URLSearchParams(window.location.search);
const view = params.get("view");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    {view === "editor-titlebar" ? <EditorTitleBar /> : <App />}
  </React.StrictMode>
);
