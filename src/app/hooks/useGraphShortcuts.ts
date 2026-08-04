import { useEffect, useRef } from "react";
import {
  detectGraphPlatform,
  matchGraphShortcut,
  type GraphCommandId,
  type GraphPlatform,
  type GraphShortcutMap,
} from "../graphCommands";
import { isEditableContextTarget } from "../graphModel";

type UseGraphShortcutsOptions = {
  /** Dispatches a matched command to the command layer. */
  execute: (command: GraphCommandId) => void;
  /**
   * State-based suppression: any dialog/PortConfig/context menu/setup/
   * recovery/tutorial-active condition the caller already tracks. The
   * listener additionally re-checks `[role="dialog"]` at keypress time.
   */
  suppressed: boolean;
  /** Injectable platform for deterministic tests; defaults to detection. */
  platform?: GraphPlatform;
  /**
   * Effective per-platform binding table (the caller's
   * `resolveGraphShortcutBindings(overrides, platform)` result). Read through
   * the state ref so rebinds never re-register the window listener; defaults
   * to the built-in `SHORTCUT_BINDINGS`.
   */
  bindings?: GraphShortcutMap;
};

/**
 * Interactive controls that must hold keyboard focus for Delete/Backspace to
 * be withheld (so focused buttons/sliders/inputs never delete graph content).
 */
const INTERACTIVE_FOCUS_SELECTOR = [
  "button",
  "a[href]",
  "input",
  "textarea",
  "select",
  "[contenteditable]",
  "[role='slider']",
  "[role='button']",
  "[role='tab']",
  "[role='spinbutton']",
  "[role='combobox']",
  "[role='option']",
  "[role='listbox']",
].join(", ");

function isInteractiveFocus(): boolean {
  const active = document.activeElement;
  if (!active || active === document.body) return false;
  if (!(active instanceof HTMLElement)) return false;
  return active.closest(INTERACTIVE_FOCUS_SELECTOR) !== null;
}

/**
 * Bare-key commands that must never fire while an interactive control holds
 * focus: Delete/Backspace, the arrow keys, PageUp/PageDown and F2 are also
 * native interactions for focused knobs/tabs/inputs, so the listener returns
 * before `preventDefault` and lets the focused control handle them.
 */
const FOCUS_GUARDED_COMMANDS: ReadonlySet<GraphCommandId> = new Set([
  "delete-selection",
  "nudge-left",
  "nudge-right",
  "nudge-up",
  "nudge-down",
  "rename-selection",
  "previous-param-page",
  "next-param-page",
]);

/**
 * Key-repeat policy: undo/redo, the four nudges and page navigation repeat
 * while a key is held; every other command fires once per press.
 */
const REPEATABLE_COMMANDS: ReadonlySet<GraphCommandId> = new Set([
  "undo",
  "redo",
  "nudge-left",
  "nudge-right",
  "nudge-up",
  "nudge-down",
  "previous-param-page",
  "next-param-page",
]);

/**
 * Single bubble-phase `window` keydown listener owning shortcut matching,
 * suppression, repeat policy and `preventDefault` for the main app webview.
 * Mounted only inside App; capture-phase modal handlers (dialog Escape etc.)
 * run before this listener and may stop propagation.
 */
export function useGraphShortcuts({
  execute,
  suppressed,
  platform,
  bindings,
}: UseGraphShortcutsOptions) {
  // Latest values are read through a ref so the listener is mounted exactly
  // once and never re-subscribed on unrelated renders (including rebinds).
  const stateRef = useRef({ execute, suppressed, bindings });
  stateRef.current = { execute, suppressed, bindings };

  useEffect(() => {
    const resolvedPlatform = platform ?? detectGraphPlatform();

    const onKeyDown = (event: KeyboardEvent) => {
      const { execute: run, suppressed: isSuppressed, bindings: activeBindings } = stateRef.current;
      if (isSuppressed) return;
      // Any open dialog (app dialogs, settings, port config, setup screens)
      // takes keyboard priority over graph shortcuts.
      if (document.querySelector('[role="dialog"]')) return;

      const command = matchGraphShortcut(event, resolvedPlatform, activeBindings);
      if (!command) return;

      // Never steal native text editing: inputs/textareas/contenteditable
      // keep their browser-level clipboard/undo behavior.
      if (isEditableContextTarget(event.target)) return;

      // Bare-key commands (delete, nudges, page keys, rename) require
      // canvas/pane/body focus — never a focused button, link, slider, tab,
      // input, or other interactive control (which keeps arrows/Page keys
      // working on focused knobs, tabs and inputs).
      if (FOCUS_GUARDED_COMMANDS.has(command) && isInteractiveFocus()) return;

      // Undo/redo, nudges and page navigation repeat while held; every other
      // command fires once per press.
      const repeatable = REPEATABLE_COMMANDS.has(command);
      if (!repeatable && event.repeat) return;

      // Recognized shortcut in an unsuppressed main-app context: always
      // preventDefault, even when the command is a silent no-op, so WebView
      // browser defaults (bookmark/history shortcuts) never fire.
      event.preventDefault();
      run(command);
    };

    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [platform]);
}
