/**
 * Shared types for the graph command layer. Deliberately small: command IDs
 * plus the minimal keyboard-event input used by shortcut matching. No generic
 * command framework lives here.
 */

/**
 * Command IDs handled by the graph command layer. Names are plain strings so
 * they double as menu/analytics keys; the union type is derived from the list
 * so both stay in sync.
 */
export const GRAPH_COMMAND_IDS = [
  "undo",
  "redo",
  "copy",
  "cut",
  "paste",
  "duplicate",
  "delete-selection",
] as const;

export type GraphCommandId = (typeof GRAPH_COMMAND_IDS)[number];

/**
 * Platform shortcut matching is performed against. Injected rather than read
 * from `navigator` so tests and integration code stay deterministic.
 */
export type GraphPlatform = "mac" | "windows" | "linux";

/**
 * Minimal keyboard-event input shared by shortcut matching and tests.
 * Every real `KeyboardEvent` satisfies this shape.
 */
export interface GraphKeyEvent {
  code: string;
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
}
