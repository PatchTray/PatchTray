import type { MouseEvent as ReactMouseEvent } from "react";
import type {
  AppPreferences,
  AppSettings,
  KeyBinding,
  PluginLibraryItem,
} from "../types";

export type SettingsPatch = {
  preferences?: Partial<AppPreferences>;
  plugin_directories?: string[];
  setup?: AppSettings["setup"];
  tutorial?: AppSettings["tutorial"];
  /**
   * Keybinding overrides (command id → 0–2 bindings; an empty array
   * explicitly unbinds the command). Patch semantics, mirrored by the
   * backend: omitted/undefined preserves the persisted map; an explicit
   * empty object resets all overrides; a map replaces the map.
   */
  keybindings?: Record<string, KeyBinding[]> | null;
};

export type FlowPosition = { x: number; y: number };

export type GraphContextMenuState =
  | { type: "pane"; x: number; y: number; flowPosition: FlowPosition }
  | { type: "plugin-node" | "io-node" | "midi-node" | "edge"; x: number; y: number; targetId: string }
  | { type: "sidebar-plugin"; x: number; y: number; plugin: PluginLibraryItem }
  | { type: "preset-save"; x: number; y: number };

export type GraphContextMenuEvent = ReactMouseEvent | globalThis.MouseEvent;
