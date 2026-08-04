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

  assertValid({ code: "KeyA", mod: true });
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
  assert.match(err({ key: "ArrowLeft" }), /not supported/);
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
