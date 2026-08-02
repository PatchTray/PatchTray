import type { MouseEvent as ReactMouseEvent } from "react";
import type { AppPreferences, AppSettings, PluginLibraryItem } from "../types";

export type SettingsPatch = {
  preferences?: Partial<AppPreferences>;
  plugin_directories?: string[];
  setup?: AppSettings["setup"];
  tutorial?: AppSettings["tutorial"];
};

export type FlowPosition = { x: number; y: number };

export type GraphContextMenuState =
  | { type: "pane"; x: number; y: number; flowPosition: FlowPosition }
  | { type: "plugin-node" | "io-node" | "edge"; x: number; y: number; targetId: string }
  | { type: "sidebar-plugin"; x: number; y: number; plugin: PluginLibraryItem }
  | { type: "preset-save"; x: number; y: number };

export type GraphContextMenuEvent = ReactMouseEvent | globalThis.MouseEvent;
