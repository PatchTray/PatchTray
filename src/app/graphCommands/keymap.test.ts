import { strict as assert } from "node:assert";
import { test } from "node:test";

import {
  GRAPH_COMMAND_IDS,
  type GraphCommandId,
  type GraphKeyEvent,
} from "./types";
import {
  SHORTCUT_BINDINGS,
  formatGraphShortcut,
  formatGraphShortcutBinding,
  matchGraphShortcut,
  resolveGraphShortcutBindings,
  validateGraphShortcutBinding,
  type GraphShortcutBinding,
} from "./keymap";

/** Minimal event builder; the matcher only reads these six fields. */
function keyEvent(partial: Partial<GraphKeyEvent>): GraphKeyEvent {
  return {
    code: "",
    key: "",
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    ...partial,
  };
}

const ctrl = (code: string, key: string = code): GraphKeyEvent =>
  keyEvent({ code, key, ctrlKey: true });
const cmd = (code: string, key: string = code): GraphKeyEvent =>
  keyEvent({ code, key, metaKey: true });

test("defaults match exactly per platform", () => {
  assert.equal(matchGraphShortcut(ctrl("KeyZ", "z"), "windows"), "undo");
  assert.equal(matchGraphShortcut(cmd("KeyZ", "z"), "mac"), "undo");
  // Ctrl is not the primary modifier on macOS.
  assert.equal(matchGraphShortcut(ctrl("KeyZ", "z"), "mac"), null);
  // Bare letter without the primary modifier never matches.
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "KeyZ", key: "z" }), "windows"),
    null,
  );

  assert.equal(matchGraphShortcut(ctrl("KeyC", "c"), "windows"), "copy");
  assert.equal(matchGraphShortcut(ctrl("KeyX", "x"), "windows"), "cut");
  assert.equal(matchGraphShortcut(ctrl("KeyV", "v"), "windows"), "paste");
  assert.equal(matchGraphShortcut(ctrl("KeyD", "d"), "windows"), "duplicate");

  assert.equal(
    matchGraphShortcut(keyEvent({ code: "Delete", key: "Delete" }), "windows"),
    "delete-selection",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "Backspace", key: "Backspace" }), "windows"),
    "delete-selection",
  );
  // Exact semantics: unexpected Shift never matches the bare Delete binding.
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "Delete", key: "Delete", shiftKey: true }),
      "windows",
    ),
    null,
  );

  // Modifier exactness: extra Alt, secondary modifier, or Shift never matches.
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyZ", key: "z", ctrlKey: true, altKey: true }),
      "windows",
    ),
    null,
  );
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyZ", key: "z", ctrlKey: true, metaKey: true }),
      "windows",
    ),
    null,
  );
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyC", key: "c", ctrlKey: true, shiftKey: true }),
      "windows",
    ),
    null,
  );
});

test("default redo bindings are platform filtered", () => {
  assert.equal(matchGraphShortcut(ctrl("KeyY", "y"), "windows"), "redo");
  assert.equal(matchGraphShortcut(ctrl("KeyY", "y"), "linux"), "redo");
  assert.equal(matchGraphShortcut(ctrl("KeyY", "y"), "mac"), null);
  assert.equal(matchGraphShortcut(cmd("KeyY", "y"), "mac"), null);
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyZ", key: "z", ctrlKey: true, shiftKey: true }),
      "windows",
    ),
    "redo",
  );
});

test("formatGraphShortcut uses defaults and per-platform filtering", () => {
  assert.deepEqual(formatGraphShortcut("redo", "windows"), [
    "Ctrl+Shift+Z",
    "Ctrl+Y",
  ]);
  assert.deepEqual(formatGraphShortcut("redo", "mac"), ["Cmd+Shift+Z"]);
  assert.deepEqual(formatGraphShortcut("undo", "linux"), ["Ctrl+Z"]);
  assert.deepEqual(formatGraphShortcut("delete-selection", "windows"), [
    "Delete",
    "Backspace",
  ]);
});

test("resolve merges sparse overrides; empty array unbinds", () => {
  const resolved = resolveGraphShortcutBindings(
    {
      redo: [],
      duplicate: [{ code: "KeyU", mod: true }],
    },
    "windows",
  );

  // Every known command ID is present, in deterministic order.
  assert.deepEqual(Object.keys(resolved), [...GRAPH_COMMAND_IDS]);
  // Missing commands keep their defaults.
  assert.deepEqual(resolved.undo, SHORTCUT_BINDINGS.undo);
  // Explicit empty array = unbound.
  assert.deepEqual(resolved.redo, []);
  assert.deepEqual(resolved.duplicate, [{ code: "KeyU", mod: true }]);

  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyZ", key: "z", ctrlKey: true, shiftKey: true }),
      "windows",
      resolved,
    ),
    null,
  );
  assert.equal(matchGraphShortcut(ctrl("KeyU", "u"), "windows", resolved), "duplicate");
  assert.equal(matchGraphShortcut(ctrl("KeyD", "d"), "windows", resolved), null);
  assert.deepEqual(formatGraphShortcut("redo", "windows", resolved), []);
});

test("resolve keeps defaults for empty overrides and applies platform filtering", () => {
  const windows = resolveGraphShortcutBindings({}, "windows");
  assert.deepEqual(windows.redo, SHORTCUT_BINDINGS.redo);

  const mac = resolveGraphShortcutBindings({}, "mac");
  assert.deepEqual(mac.redo, [{ code: "KeyZ", mod: true, shift: true }]);

  // A platform-restricted override binding is filtered like any other.
  const filtered = resolveGraphShortcutBindings(
    { undo: [{ code: "KeyZ", mod: true, platforms: ["windows"] }] },
    "mac",
  );
  assert.deepEqual(filtered.undo, []);

  // Resolved tables keep platforms metadata, so reusing one with another
  // platform stays correct (KeyY is still excluded on macOS).
  assert.equal(matchGraphShortcut(ctrl("KeyY", "y"), "mac", windows), null);
});

test("formatGraphShortcutBinding renders single bindings", () => {
  assert.equal(
    formatGraphShortcutBinding({ code: "KeyZ", mod: true, shift: true }, "windows"),
    "Ctrl+Shift+Z",
  );
  assert.equal(
    formatGraphShortcutBinding({ code: "KeyZ", mod: true, shift: true }, "mac"),
    "Cmd+Shift+Z",
  );
  assert.equal(
    formatGraphShortcutBinding({ code: "Digit1", mod: true }, "windows"),
    "Ctrl+1",
  );
  assert.equal(formatGraphShortcutBinding({ key: "Delete" }, "mac"), "Delete");
});

test("validate accepts the documented surface", () => {
  const assertValid = (binding: GraphShortcutBinding, command: GraphCommandId = "copy") =>
    assert.equal(
      validateGraphShortcutBinding(binding, command, SHORTCUT_BINDINGS, "windows"),
      null,
    );

  // KeyA is surface-valid but owned by select-all; unbind select-all in the
  // effective map to exercise the shape without the ownership conflict.
  const noSelectAll = resolveGraphShortcutBindings({ "select-all": [] }, "windows");
  assert.equal(
    validateGraphShortcutBinding(
      { code: "KeyA", mod: true },
      "save-preset",
      noSelectAll,
      "windows",
    ),
    null,
  );
  assertValid({ code: "Digit1", mod: true });
  assertValid({ code: "KeyA", mod: true, shift: true });
  assertValid({ key: "Delete" }, "delete-selection");
  assertValid({ key: "Backspace" }, "delete-selection");
});

test("validate checks platform-aware conflicts", () => {
  // Shift disambiguates: KeyY+Shift is not redo's exact KeyY binding.
  assert.equal(
    validateGraphShortcutBinding(
      { code: "KeyY", mod: true, shift: true },
      "copy",
      SHORTCUT_BINDINGS,
      "windows",
    ),
    null,
  );
  // On macOS redo has no KeyY binding (platform filtered), so no conflict.
  assert.equal(
    validateGraphShortcutBinding(
      { code: "KeyY", mod: true },
      "copy",
      SHORTCUT_BINDINGS,
      "mac",
    ),
    null,
  );
  // On Windows redo's exact KeyY binding conflicts.
  assert.equal(
    validateGraphShortcutBinding(
      { code: "KeyY", mod: true },
      "copy",
      SHORTCUT_BINDINGS,
      "windows",
    ),
    'conflicts with "redo" (Ctrl+Y)',
  );
  // The candidate's own command is skipped.
  assert.equal(
    validateGraphShortcutBinding(
      { key: "Delete" },
      "delete-selection",
      SHORTCUT_BINDINGS,
      "windows",
    ),
    null,
  );
});

test("validate rejects malformed and out-of-surface bindings", () => {
  const err = (
    binding: GraphShortcutBinding,
    command: GraphCommandId = "copy",
  ): string => {
    const message = validateGraphShortcutBinding(
      binding,
      command,
      SHORTCUT_BINDINGS,
      "windows",
    );
    assert.notEqual(message, null);
    return message as string;
  };

  assert.match(err({} as GraphShortcutBinding), /exactly one/);
  assert.match(err({ code: "KeyA", key: "Delete", mod: true }), /exactly one/);
  assert.match(err({ code: "" }), /non-empty/);
  assert.match(
    err({ code: "KeyA", mod: "yes" } as unknown as GraphShortcutBinding),
    /boolean/,
  );
  assert.match(err({ key: "Delete", mod: true }), /named keys/);
  assert.match(err({ key: "Delete", shift: true }), /named keys/);

  // Bare printable letter/digit without the primary modifier.
  assert.match(err({ code: "KeyA" }), /primary modifier/);
  assert.match(err({ code: "Digit5" }), /primary modifier/);

  // Reserved and browser-sensitive keys.
  assert.match(err({ key: "Escape" }), /reserved/);
  assert.match(err({ key: "Tab" }), /reserved/);
  assert.match(err({ key: "Enter" }), /reserved/);
  assert.match(err({ key: "Space" }), /reserved/);
  assert.match(err({ key: " " }), /reserved/);
  assert.match(err({ key: "PrintScreen" }), /reserved/);
  assert.match(err({ code: "F5", mod: true }), /not supported/);
  assert.match(err({ code: "Space", mod: true }), /not supported/);
  assert.match(err({ code: "ArrowLeft", mod: true }), /not supported/);
  assert.match(err({ code: "Keyz", mod: true }), /not supported/);
  // ArrowLeft is a supported bare named key; against the defaults it can only
  // conflict with nudge-left.
  assert.match(err({ key: "ArrowLeft" }), /conflicts with "nudge-left"/);
  assert.match(err({ key: "F5" }), /not supported/);

  // Alt/secondary modifiers and platforms metadata are rejected.
  assert.match(
    err({ code: "KeyA", mod: true, alt: true } as unknown as GraphShortcutBinding),
    /Alt/,
  );
  assert.match(
    err({ code: "KeyA", mod: true, altKey: true } as unknown as GraphShortcutBinding),
    /Alt/,
  );
  assert.match(
    err({ code: "KeyA", mod: true, platforms: ["windows"] }),
    /platforms/,
  );
  assert.match(err(null as unknown as GraphShortcutBinding), /object/);

  // Conflicts with another command's exact binding.
  assert.match(err({ key: "Delete" }), /conflicts with "delete-selection"/);
  assert.match(err({ code: "KeyZ", mod: true }), /conflicts with "undo"/);
});

test("validate checks conflicts against the effective map", () => {
  const resolved = resolveGraphShortcutBindings({ copy: [] }, "windows");
  // copy is unbound in the effective map: rebinding KeyC no longer conflicts.
  assert.equal(
    validateGraphShortcutBinding({ code: "KeyC", mod: true }, "undo", resolved, "windows"),
    null,
  );
  // ...while against the defaults it does.
  assert.equal(
    validateGraphShortcutBinding({ code: "KeyC", mod: true }, "undo", SHORTCUT_BINDINGS, "windows"),
    'conflicts with "copy" (Ctrl+C)',
  );
});

test("new defaults match on windows", () => {
  const shiftCtrl = (code: string, key: string): GraphKeyEvent =>
    keyEvent({ code, key, ctrlKey: true, shiftKey: true });

  assert.equal(matchGraphShortcut(ctrl("KeyA", "a"), "windows"), "select-all");
  assert.equal(matchGraphShortcut(ctrl("KeyS", "s"), "windows"), "save-preset");
  assert.equal(matchGraphShortcut(ctrl("Digit0", "0"), "windows"), "fit-view");
  assert.equal(matchGraphShortcut(shiftCtrl("Digit0", "0"), "windows"), "reset-zoom");
  assert.equal(matchGraphShortcut(ctrl("KeyB", "b"), "windows"), "toggle-bypass");
  assert.equal(matchGraphShortcut(ctrl("KeyF", "f"), "windows"), "focus-plugin-search");
  assert.equal(matchGraphShortcut(ctrl("KeyM", "m"), "windows"), "toggle-minimap");
  assert.equal(matchGraphShortcut(ctrl("KeyE", "e"), "windows"), "toggle-param-config");
  assert.equal(
    matchGraphShortcut(shiftCtrl("KeyE", "e"), "windows"),
    "toggle-plugin-editor",
  );
  assert.equal(matchGraphShortcut(ctrl("Comma", ","), "windows"), "open-settings");
  assert.equal(matchGraphShortcut(shiftCtrl("KeyI", "i"), "windows"), "add-device-input");
  assert.equal(matchGraphShortcut(shiftCtrl("KeyO", "o"), "windows"), "add-device-output");
  assert.equal(matchGraphShortcut(shiftCtrl("KeyD", "d"), "windows"), "toggle-theme");
  assert.equal(matchGraphShortcut(shiftCtrl("KeyN", "n"), "windows"), "clear-graph");

  assert.equal(
    matchGraphShortcut(keyEvent({ code: "ArrowLeft", key: "ArrowLeft" }), "windows"),
    "nudge-left",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "ArrowRight", key: "ArrowRight" }), "windows"),
    "nudge-right",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "ArrowUp", key: "ArrowUp" }), "windows"),
    "nudge-up",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "ArrowDown", key: "ArrowDown" }), "windows"),
    "nudge-down",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "F2", key: "F2" }), "windows"),
    "rename-selection",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "PageUp", key: "PageUp" }), "windows"),
    "previous-param-page",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "PageDown", key: "PageDown" }), "windows"),
    "next-param-page",
  );
});

test("new defaults match on mac with Cmd, never Ctrl", () => {
  assert.equal(matchGraphShortcut(cmd("KeyA", "a"), "mac"), "select-all");
  assert.equal(matchGraphShortcut(ctrl("KeyA", "a"), "mac"), null);
  assert.equal(matchGraphShortcut(cmd("KeyB", "b"), "mac"), "toggle-bypass");
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "KeyE", key: "e", metaKey: true, shiftKey: true }), "mac"),
    "toggle-plugin-editor",
  );
  assert.equal(matchGraphShortcut(cmd("Comma", ","), "mac"), "open-settings");
  assert.equal(matchGraphShortcut(ctrl("Comma", ","), "mac"), null);
  assert.equal(matchGraphShortcut(cmd("Digit0", "0"), "mac"), "fit-view");
  // Bare named keys are platform-agnostic.
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "F2", key: "F2" }), "mac"),
    "rename-selection",
  );
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "PageDown", key: "PageDown" }), "mac"),
    "next-param-page",
  );
});

test("new defaults format per platform, Comma renders as ,", () => {
  assert.deepEqual(formatGraphShortcut("select-all", "windows"), ["Ctrl+A"]);
  assert.deepEqual(formatGraphShortcut("select-all", "mac"), ["Cmd+A"]);
  assert.deepEqual(formatGraphShortcut("fit-view", "mac"), ["Cmd+0"]);
  assert.deepEqual(formatGraphShortcut("reset-zoom", "windows"), ["Ctrl+Shift+0"]);
  assert.deepEqual(formatGraphShortcut("reset-zoom", "mac"), ["Cmd+Shift+0"]);
  assert.deepEqual(formatGraphShortcut("toggle-plugin-editor", "windows"), [
    "Ctrl+Shift+E",
  ]);
  assert.deepEqual(formatGraphShortcut("open-settings", "windows"), ["Ctrl+,"]);
  assert.deepEqual(formatGraphShortcut("open-settings", "mac"), ["Cmd+,"]);
  assert.deepEqual(formatGraphShortcut("nudge-left", "mac"), ["ArrowLeft"]);
  assert.deepEqual(formatGraphShortcut("rename-selection", "mac"), ["F2"]);
  assert.deepEqual(formatGraphShortcut("previous-param-page", "windows"), ["PageUp"]);
  assert.deepEqual(formatGraphShortcut("next-param-page", "windows"), ["PageDown"]);
  assert.equal(formatGraphShortcutBinding({ code: "Comma", mod: true }, "mac"), "Cmd+,");
  assert.equal(formatGraphShortcutBinding({ code: "Comma", mod: true }, "windows"), "Ctrl+,");
});

test("new defaults keep exact modifier matching", () => {
  // Extra Shift/Alt/secondary modifier never matches a plain mod binding.
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyA", key: "a", ctrlKey: true, shiftKey: true }),
      "windows",
    ),
    null,
  );
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyA", key: "a", ctrlKey: true, metaKey: true }),
      "windows",
    ),
    null,
  );
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "KeyB", key: "b", ctrlKey: true, altKey: true }),
      "windows",
    ),
    null,
  );
  // Shift+Comma yields key "<" with code Comma; exact matching rejects it.
  assert.equal(
    matchGraphShortcut(
      keyEvent({ code: "Comma", key: "<", ctrlKey: true, shiftKey: true }),
      "windows",
    ),
    null,
  );
  // Bare named keys reject every modifier.
  for (const extra of [
    { ctrlKey: true },
    { metaKey: true },
    { shiftKey: true },
    { altKey: true },
  ] as const) {
    for (const code of ["ArrowLeft", "F2", "PageUp", "Delete"]) {
      assert.equal(
        matchGraphShortcut(keyEvent({ code, key: code, ...extra }), "windows"),
        null,
        `${code} with ${JSON.stringify(extra)} must not match`,
      );
    }
  }
});

test("default table has no conflicting bindings on any platform", () => {
  for (const platform of ["windows", "mac", "linux"] as const) {
    const seen = new Map<string, GraphCommandId>();
    for (const commandId of GRAPH_COMMAND_IDS) {
      for (const binding of SHORTCUT_BINDINGS[commandId]) {
        if (binding.platforms && !binding.platforms.includes(platform)) continue;
        const signature = `${binding.code ?? binding.key}:${binding.mod ?? false}:${binding.shift ?? false}`;
        const prior = seen.get(signature);
        assert.equal(
          prior,
          undefined,
          `signature ${signature} on ${platform} bound to both ${prior} and ${commandId}`,
        );
        seen.set(signature, commandId);
      }
    }
  }
});

test("every non-platform-filtered default validates against the table", () => {
  // redo's KeyY entry carries platforms metadata, which validation rejects by
  // design (overrides never carry it), so platform-filtered defaults are
  // skipped; everything else must be a legal, conflict-free recording.
  for (const platform of ["windows", "mac", "linux"] as const) {
    for (const commandId of GRAPH_COMMAND_IDS) {
      for (const binding of SHORTCUT_BINDINGS[commandId]) {
        if (binding.platforms) continue;
        assert.equal(
          validateGraphShortcutBinding(binding, commandId, SHORTCUT_BINDINGS, platform),
          null,
          `default for ${commandId} rejected on ${platform}`,
        );
      }
    }
  }
});

test("validate accepts the new named keys bare only", () => {
  const cases: Array<[GraphShortcutBinding, GraphCommandId]> = [
    [{ key: "ArrowLeft" }, "nudge-left"],
    [{ key: "ArrowRight" }, "nudge-right"],
    [{ key: "ArrowUp" }, "nudge-up"],
    [{ key: "ArrowDown" }, "nudge-down"],
    [{ key: "F2" }, "rename-selection"],
    [{ key: "PageUp" }, "previous-param-page"],
    [{ key: "PageDown" }, "next-param-page"],
  ];
  for (const [binding, command] of cases) {
    for (const platform of ["windows", "mac"] as const) {
      assert.equal(
        validateGraphShortcutBinding(binding, command, SHORTCUT_BINDINGS, platform),
        null,
        `${JSON.stringify(binding)} for ${command} rejected on ${platform}`,
      );
    }
    // The same key with a modifier or Shift is rejected.
    assert.match(
      validateGraphShortcutBinding(
        { ...binding, mod: true },
        command,
        SHORTCUT_BINDINGS,
        "windows",
      ) as string,
      /named keys/,
    );
    assert.match(
      validateGraphShortcutBinding(
        { ...binding, shift: true },
        command,
        SHORTCUT_BINDINGS,
        "windows",
      ) as string,
      /named keys/,
    );
  }
});

test("Comma recording, conflicts, and formatting", () => {
  assert.equal(
    validateGraphShortcutBinding(
      { code: "Comma", mod: true },
      "open-settings",
      SHORTCUT_BINDINGS,
      "windows",
    ),
    null,
  );
  // Bare Comma without the primary modifier is rejected.
  assert.match(
    validateGraphShortcutBinding(
      { code: "Comma" },
      "open-settings",
      SHORTCUT_BINDINGS,
      "windows",
    ) as string,
    /primary modifier/,
  );
  // Shift+Comma is a different exact combo (key "<"), so it validates as a
  // new binding... but not without mod.
  assert.match(
    validateGraphShortcutBinding(
      { code: "Comma", shift: true },
      "open-settings",
      SHORTCUT_BINDINGS,
      "windows",
    ) as string,
    /primary modifier/,
  );
  // Reusing the default combo under another command conflicts.
  assert.equal(
    validateGraphShortcutBinding(
      { code: "Comma", mod: true },
      "copy",
      SHORTCUT_BINDINGS,
      "windows",
    ),
    'conflicts with "open-settings" (Ctrl+,)',
  );
  // Hints render Comma as "," on both platforms.
  assert.deepEqual(formatGraphShortcut("open-settings", "mac"), ["Cmd+,"]);
  assert.deepEqual(formatGraphShortcut("open-settings", "windows"), ["Ctrl+,"]);
});

test("resolve applies sparse overrides and unbind to new commands", () => {
  const resolved = resolveGraphShortcutBindings(
    {
      "toggle-bypass": [],
      "nudge-left": [{ code: "KeyN", mod: true }],
      "select-all": [{ code: "KeyJ", mod: true }],
    },
    "windows",
  );

  assert.deepEqual(resolved["toggle-bypass"], []);
  assert.deepEqual(resolved["nudge-left"], [{ code: "KeyN", mod: true }]);
  assert.deepEqual(resolved["select-all"], [{ code: "KeyJ", mod: true }]);

  // Unbound by the empty-array override.
  assert.equal(matchGraphShortcut(ctrl("KeyB", "b"), "windows", resolved), null);
  assert.deepEqual(formatGraphShortcut("toggle-bypass", "windows", resolved), []);
  // Rebinding replaces the default: bare ArrowLeft no longer matches...
  assert.equal(
    matchGraphShortcut(keyEvent({ code: "ArrowLeft", key: "ArrowLeft" }), "windows", resolved),
    null,
  );
  // ...and the new binding matches instead.
  assert.equal(matchGraphShortcut(ctrl("KeyN", "n"), "windows", resolved), "nudge-left");
  assert.deepEqual(formatGraphShortcut("nudge-left", "windows", resolved), ["Ctrl+N"]);
  // select-all moved to Ctrl+J.
  assert.equal(matchGraphShortcut(ctrl("KeyA", "a"), "windows", resolved), null);
  assert.equal(matchGraphShortcut(ctrl("KeyJ", "j"), "windows", resolved), "select-all");
  // Commands not overridden keep their defaults.
  assert.equal(matchGraphShortcut(ctrl("KeyF", "f"), "windows", resolved), "focus-plugin-search");

  // Unbinding works on mac too and hides the hint.
  const macResolved = resolveGraphShortcutBindings({ "open-settings": [] }, "mac");
  assert.deepEqual(macResolved["open-settings"], []);
  assert.equal(matchGraphShortcut(cmd("Comma", ","), "mac", macResolved), null);
  assert.deepEqual(formatGraphShortcut("open-settings", "mac", macResolved), []);
});
