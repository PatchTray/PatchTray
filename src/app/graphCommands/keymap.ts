import {
  GRAPH_COMMAND_IDS,
  type GraphCommandId,
  type GraphKeyEvent,
  type GraphPlatform,
} from "./types";

/**
 * One entry of the data-driven shortcut table.
 *
 * - Letter/digit shortcuts match on `event.code` (e.g. `KeyZ`).
 * - Named keys match on `event.key` (e.g. `Delete`).
 * - Exactly one of `code` / `key` is set per entry.
 * - `mod` requires the primary modifier: Meta on macOS, Ctrl elsewhere.
 * - `shift` requires Shift to be pressed; entries default to no Shift.
 * - `platforms` restricts the entry to specific platforms; absent = all.
 */
export interface GraphShortcutBinding {
  /** Matched against `event.code` for letter/digit shortcuts. */
  code?: string;
  /** Matched against `event.key` for named keys. */
  key?: string;
  /** Requires the primary modifier (Meta on macOS, Ctrl on Windows/Linux). */
  mod?: boolean;
  /** Requires Shift. Defaults to false (unexpected Shift is rejected). */
  shift?: boolean;
  /** Platforms this binding applies to; absent = all platforms. */
  platforms?: readonly GraphPlatform[];
}

/**
 * A full shortcut table: every known command ID maps to its bindings.
 * `SHORTCUT_BINDINGS` is the canonical instance; per-platform views returned
 * by `resolveGraphShortcutBindings` share this shape and can be passed to
 * `matchGraphShortcut` / `formatGraphShortcut`.
 */
export type GraphShortcutMap = Readonly<
  Record<GraphCommandId, readonly GraphShortcutBinding[]>
>;

/**
 * Sparse, persisted user overrides. Only listed commands deviate from the
 * defaults; an explicit empty array unbinds the command. Overrides never
 * carry `platforms`: they are platform-agnostic, and built-in platform
 * filtering is applied during resolution.
 */
export type GraphShortcutOverrides = Partial<
  Record<GraphCommandId, readonly GraphShortcutBinding[]>
>;

/**
 * Single source of truth for every graph command shortcut. Exact matching
 * only: entries are checked in table order and the first fully matching
 * binding wins.
 */
export const SHORTCUT_BINDINGS: GraphShortcutMap = {
  undo: [{ code: "KeyZ", mod: true }],
  redo: [
    { code: "KeyZ", mod: true, shift: true },
    { code: "KeyY", mod: true, platforms: ["windows", "linux"] },
  ],
  copy: [{ code: "KeyC", mod: true }],
  cut: [{ code: "KeyX", mod: true }],
  paste: [{ code: "KeyV", mod: true }],
  duplicate: [{ code: "KeyD", mod: true }],
  "delete-selection": [{ key: "Delete" }, { key: "Backspace" }],
  "select-all": [{ code: "KeyA", mod: true }],
  "save-preset": [{ code: "KeyS", mod: true }],
  "fit-view": [{ code: "Digit0", mod: true }],
  "reset-zoom": [{ code: "Digit0", mod: true, shift: true }],
  "toggle-bypass": [{ code: "KeyB", mod: true }],
  "focus-plugin-search": [{ code: "KeyF", mod: true }],
  "toggle-minimap": [{ code: "KeyM", mod: true }],
  "toggle-param-config": [{ code: "KeyE", mod: true }],
  "toggle-plugin-editor": [{ code: "KeyE", mod: true, shift: true }],
  "open-settings": [{ code: "Comma", mod: true }],
  "add-device-input": [{ code: "KeyI", mod: true, shift: true }],
  "add-device-output": [{ code: "KeyO", mod: true, shift: true }],
  "toggle-theme": [{ code: "KeyD", mod: true, shift: true }],
  "clear-graph": [{ code: "KeyN", mod: true, shift: true }],
  "nudge-left": [{ key: "ArrowLeft" }],
  "nudge-right": [{ key: "ArrowRight" }],
  "nudge-up": [{ key: "ArrowUp" }],
  "nudge-down": [{ key: "ArrowDown" }],
  "rename-selection": [{ key: "F2" }],
  "previous-param-page": [{ key: "PageUp" }],
  "next-param-page": [{ key: "PageDown" }],
};

/**
 * Merge sparse user overrides over the defaults for one platform.
 *
 * - A command missing from `overrides` keeps its defaults.
 * - An explicit empty array unbinds the command on every platform.
 * - Bindings whose `platforms` excludes the given platform are omitted, so
 *   built-in platform filtering stays respected even for rebound commands.
 * - Every known command ID is present in the result, in `GRAPH_COMMAND_IDS`
 *   order (deterministic).
 *
 * The returned table keeps `platforms` metadata on entries, so it remains
 * correct even if it is later matched/formatted with a different platform
 * argument than the one it was resolved for.
 */
export function resolveGraphShortcutBindings(
  overrides: GraphShortcutOverrides,
  platform: GraphPlatform,
): GraphShortcutMap {
  const merged = overrides ?? {};
  const resolved = {} as Record<GraphCommandId, readonly GraphShortcutBinding[]>;
  for (const commandId of GRAPH_COMMAND_IDS) {
    const source = merged[commandId] ?? SHORTCUT_BINDINGS[commandId];
    resolved[commandId] = source.filter(
      (binding) => !binding.platforms || binding.platforms.includes(platform),
    );
  }
  return resolved;
}

/**
 * Match a keyboard event against the binding table.
 *
 * Pure and deterministic for a supplied platform: never calls
 * `preventDefault`, never inspects DOM focus, never touches `navigator`.
 * Alt is always rejected; the primary modifier and Shift must match exactly,
 * and the NON-primary modifier must also be false (e.g. Ctrl+Meta+C must not
 * match on Windows, Ctrl+Delete must not match on macOS).
 *
 * @param bindings effective per-platform table; defaults to
 * `SHORTCUT_BINDINGS`. Pass the result of `resolveGraphShortcutBindings` to
 * honor user overrides; `platform` should be the platform that table was
 * resolved for.
 * @returns the matched command ID, or `null` when nothing matches.
 */
export function matchGraphShortcut(
  event: GraphKeyEvent,
  platform: GraphPlatform,
  bindings: GraphShortcutMap = SHORTCUT_BINDINGS,
): GraphCommandId | null {
  if (event.altKey) return null;
  const primaryModifier = platform === "mac" ? event.metaKey : event.ctrlKey;
  const secondaryModifier = platform === "mac" ? event.ctrlKey : event.metaKey;

  for (const commandId of GRAPH_COMMAND_IDS) {
    for (const binding of bindings[commandId] ?? []) {
      if (binding.platforms && !binding.platforms.includes(platform)) continue;
      if (binding.code !== undefined && event.code !== binding.code) continue;
      if (binding.key !== undefined && event.key !== binding.key) continue;
      if (primaryModifier !== (binding.mod ?? false)) continue;
      if (secondaryModifier) continue;
      if (event.shiftKey !== (binding.shift ?? false)) continue;
      return commandId;
    }
  }
  return null;
}

/**
 * Human-readable shortcut hints for a command on a platform (menu labels,
 * help text). One entry per applicable binding, e.g.
 * `formatGraphShortcut("redo", "windows")` -> `["Ctrl+Shift+Z", "Ctrl+Y"]`.
 *
 * @param bindings effective per-platform table; defaults to
 * `SHORTCUT_BINDINGS`. Pass the result of `resolveGraphShortcutBindings` to
 * reflect user overrides.
 */
export function formatGraphShortcut(
  commandId: GraphCommandId,
  platform: GraphPlatform,
  bindings: GraphShortcutMap = SHORTCUT_BINDINGS,
): string[] {
  return bindings[commandId]
    .filter((binding) => !binding.platforms || binding.platforms.includes(platform))
    .map((binding) => formatBinding(binding, platform));
}

/**
 * Human-readable form of a single binding, e.g.
 * `formatGraphShortcutBinding({ code: "KeyZ", mod: true }, "mac")` ->
 * `"Cmd+Z"`.
 */
export function formatGraphShortcutBinding(
  binding: GraphShortcutBinding,
  platform: GraphPlatform,
): string {
  return formatBinding(binding, platform);
}

/**
 * Named `event.key` values the recorder may never bind: UI-critical keys
 * (Escape/Tab/Enter/Space), modifier keys themselves, and browser/OS-sensitive
 * keys (PrintScreen, ScrollLock, ContextMenu, lock toggles). Code-based
 * equivalents are additionally excluded by `CODE_PATTERN`.
 */
const RESERVED_KEY_VALUES: ReadonlySet<string> = new Set([
  "Escape",
  "Tab",
  "Enter",
  "Space",
  " ",
  "Alt",
  "Control",
  "Meta",
  "Shift",
  "CapsLock",
  "NumLock",
  "ScrollLock",
  "PrintScreen",
  "ContextMenu",
]);

/**
 * Named keys the recorder may bind, matching the defaults: Delete/Backspace,
 * the four arrow keys, F2, and PageUp/PageDown. All of these are bare — they
 * never take the primary modifier or Shift.
 */
const ALLOWED_NAMED_KEYS: ReadonlySet<string> = new Set([
  "Delete",
  "Backspace",
  "ArrowLeft",
  "ArrowRight",
  "ArrowUp",
  "ArrowDown",
  "F2",
  "PageUp",
  "PageDown",
]);

/**
 * Accepted `event.code` surface: letters (`KeyA`..`KeyZ`), digits
 * (`Digit0`..`Digit9`), and `Comma`. Everything else — function keys,
 * arrows, Space, Escape, other punctuation, etc. — is excluded.
 */
const CODE_PATTERN = /^(?:Key[A-Z]|Digit[0-9]|Comma)$/;

/**
 * Pure validation for recorder UI input. Returns an error message, or `null`
 * when the binding is accepted for `commandId` on `platform`.
 *
 * Accepted surface (conservative, documented):
 * - `code`-based: `Key[A-Z]` / `Digit[0-9]` / `Comma` with `mod: true` (the
 *   primary modifier: Ctrl on Windows/Linux, Cmd on macOS) and optional
 *   `shift` — i.e. Ctrl/Cmd+letter/digit/comma, optionally with Shift;
 * - `key`-based: `Delete`, `Backspace`, the four arrows, `F2`, `PageUp` or
 *   `PageDown`, all bare (no modifiers), matching the defaults.
 *
 * Rejected: malformed shapes (no or dual code/key, non-string values,
 * non-boolean flags), Alt/secondary modifiers (the binding type has no Alt),
 * printable codes without the primary modifier, reserved Escape/Tab/Enter/
 * Space, browser-sensitive keys (F-keys other than F2, PrintScreen,
 * ScrollLock, ContextMenu, modifier/lock toggles), a `platforms` field
 * (persisted overrides never carry it), and any exact-modifier match with
 * another command's binding on `platform`.
 *
 * @param bindings the effective table to check conflicts against — pass the
 * result of `resolveGraphShortcutBindings` so user overrides are reflected.
 */
export function validateGraphShortcutBinding(
  binding: GraphShortcutBinding,
  commandId: GraphCommandId,
  bindings: GraphShortcutMap,
  platform: GraphPlatform,
): string | null {
  if (typeof binding !== "object" || binding === null) {
    return "binding must be an object";
  }
  const { code, key } = binding;
  if ((code === undefined) === (key === undefined)) {
    return "binding must set exactly one of code/key";
  }
  if (binding.mod !== undefined && typeof binding.mod !== "boolean") {
    return "mod must be a boolean";
  }
  if (binding.shift !== undefined && typeof binding.shift !== "boolean") {
    return "shift must be a boolean";
  }
  const raw = binding as unknown as Record<string, unknown>;
  if (raw.alt === true || raw.altKey === true) {
    return "Alt/secondary modifiers are not supported";
  }
  if (binding.platforms !== undefined) {
    return "overrides must not carry platforms";
  }

  if (code !== undefined) {
    if (typeof code !== "string" || code.length === 0) {
      return "code must be a non-empty string";
    }
    if (!CODE_PATTERN.test(code)) {
      return `code "${code}" is not supported`;
    }
    if (!binding.mod) {
      return "printable codes require the primary modifier (Ctrl on Windows/Linux, Cmd on macOS)";
    }
  } else if (key !== undefined) {
    if (typeof key !== "string" || key.length === 0) {
      return "key must be a non-empty string";
    }
    if (RESERVED_KEY_VALUES.has(key)) {
      return `"${key}" is reserved`;
    }
    if (!ALLOWED_NAMED_KEYS.has(key)) {
      return `key "${key}" is not supported`;
    }
    if (binding.mod) {
      return "named keys cannot use the primary modifier";
    }
    if (binding.shift) {
      return "named keys cannot use Shift";
    }
  }

  for (const other of GRAPH_COMMAND_IDS) {
    if (other === commandId) continue;
    for (const existing of bindings[other] ?? []) {
      if (existing.platforms && !existing.platforms.includes(platform)) continue;
      const sameKey = code !== undefined ? existing.code === code : existing.key === key;
      const sameModifiers =
        (existing.mod ?? false) === (binding.mod ?? false) &&
        (existing.shift ?? false) === (binding.shift ?? false);
      if (sameKey && sameModifiers) {
        return `conflicts with "${other}" (${formatBinding(existing, platform)})`;
      }
    }
  }
  return null;
}

/**
 * Best-effort platform detection for callers that cannot inject a platform.
 * The matcher itself never uses this; pass an explicit platform instead.
 */
export function detectGraphPlatform(): GraphPlatform {
  if (typeof navigator === "undefined") return "windows";
  const ua = navigator.userAgent;
  if (/Mac|iPhone|iPad/.test(ua)) return "mac";
  if (/Linux/.test(ua)) return "linux";
  return "windows";
}

function formatBinding(binding: GraphShortcutBinding, platform: GraphPlatform): string {
  const parts: string[] = [];
  if (binding.mod) parts.push(platform === "mac" ? "Cmd" : "Ctrl");
  if (binding.shift) parts.push("Shift");
  parts.push(binding.code !== undefined ? displayCode(binding.code) : binding.key ?? "");
  return parts.join("+");
}

function displayCode(code: string): string {
  if (code.startsWith("Key")) return code.slice(3);
  if (code.startsWith("Digit")) return code.slice(5);
  if (code === "Comma") return ",";
  return code;
}
