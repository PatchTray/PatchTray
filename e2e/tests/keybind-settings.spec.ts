/**
 * Keyboard shortcut settings: the "keyboard" tab of SettingsDialog.
 *
 * Contract under test (persistence + recording + runtime):
 * - The tab renders one row per graph command (data-keybind-command) and
 *   rebinding commits a SPARSE `keybindings` override payload through
 *   update_settings in the persisted shape the backend validates: each
 *   command id maps to an ARRAY of 0–2 `KeyBinding`s (exactly one of
 *   code/key per entry, `mod` as a Ctrl=1/Alt=2/Shift=4/Meta=8 bitmask), and
 *   an EMPTY ARRAY is a durable explicit unbind.
 * - Recording is cancelled by Escape without persisting; conflicts fail
 *   inline and are never persisted; clear/unbind persists `[commandId]: []`
 *   and reset-all persists `{}`; an unrelated preference save keeps the
 *   persisted map intact; recorded bindings and unbinds survive a
 *   save/reload round-trip through the mock's persisted document.
 * - Persisted keybindings hydrate on boot and are honored by the graph
 *   shortcut runtime and the context-menu shortcut hints.
 *
 * The mock (e2e/mocks/tauri-ipc.ts) serves a stateful settings document with
 * backend patch semantics for `keybindings` (omitted/null carries forward,
 * `{}` resets all, a map replaces; legacy single-binding objects migrate to
 * one-element arrays; empty arrays are preserved) and captures every raw
 * update_settings payload (getMockLastUpdate / getMockUpdateLog). The mock's
 * per-page document does not itself survive a navigation, so the
 * save/reload assertions round-trip the document through the mock: the
 * persisted state is re-seeded before `page.reload()` exactly as a real
 * backend would serve it from disk on the next launch.
 *
 * Lane note: the App integration lane wires the graph-shortcut props into
 * SettingsDialog and resolved bindings into useGraphShortcuts/hints. Until
 * that lands, the keyboard tab shows "not available in this build" and
 * every test here skips via beforeEach with an explicit reason.
 *
 * Selectors are stable UI contracts: `li[data-keybind-command=...]` rows,
 * aria-labels on keycaps/reset controls, `#settings-tab-keyboard` /
 * `#settings-panel-keyboard` ids.
 */

import { expect, test } from "../fixtures/browser.fixture";
import {
  getMockLastUpdate,
  getMockSettingsState,
  getMockUpdateLog,
  seedMockSettings,
} from "../mocks/tauri-ipc";
import type { Page } from "@playwright/test";

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";

// ─── Settings dialog helpers ────────────────────────────────────────────────

const settingsButton = (page: Page) => page.locator('button[title="ASIO Settings"]');
const keyboardTab = (page: Page) => page.locator("#settings-tab-keyboard");
const keyboardPanel = (page: Page) => page.locator("#settings-panel-keyboard");
const row = (page: Page, commandId: string) =>
  page.locator(`li[data-keybind-command="${commandId}"]`);
const keycap = (page: Page, commandId: string, slot = 1) =>
  row(page, commandId).getByRole("button", {
    name: new RegExp(`rebind ${commandId.replace(/-/g, " ")} shortcut ${slot} of`),
  });
const recordButton = (page: Page, commandId: string) =>
  row(page, commandId).getByRole("button", {
    name: `cancel recording for ${commandId.replace(/-/g, " ")}`,
  });
const unboundButton = (page: Page, commandId: string) =>
  row(page, commandId).getByRole("button", {
    name: `record a shortcut for ${commandId.replace(/-/g, " ")}, currently unbound`,
  });

async function openKeyboardSettings(page: Page) {
  await settingsButton(page).click();
  await keyboardTab(page).click();
  await keyboardPanel(page).waitFor({ state: "visible" });
}

/**
 * Click a keycap to arm recording and wait until the capture-phase recorder
 * effect has committed (the DOM shows the armed label) plus one frame, so the
 * following key press is deterministically handled by the recorder.
 */
async function armRecording(page: Page, commandId: string) {
  await keycap(page, commandId).click();
  await expect(recordButton(page, commandId)).toBeVisible();
  await page.waitForTimeout(50);
}

/**
 * Reboot the app with whatever the mock currently holds as its persisted
 * document — the same settings a real backend would serve from disk on the
 * next launch. Used to pin that recorded bindings and `[]` unbinds survive a
 * save/reload round-trip.
 */
async function reloadWithPersistedSettings(page: Page) {
  const state = await getMockSettingsState(page);
  await seedMockSettings(page, { keybindings: state.keybindings });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
}

// The whole spec targets behavior the integration lane wires through
// SettingsDialog/useGraphShortcuts; skip with a reason until that exists.
test.beforeEach(async ({ page }) => {
  await openKeyboardSettings(page);
  const unavailable = keyboardPanel(page).locator("p", { hasText: "not available" });
  test.skip(
    (await unavailable.count()) > 0,
    "keyboard shortcut editing is not wired yet (integration lane pending)",
  );
  await page.locator('button[aria-label="close settings"]').click();
});

// ─── Tab surface ────────────────────────────────────────────────────────────

test("settings opens on the keyboard tab and renders all seven command rows", async ({ page }) => {
  await openKeyboardSettings(page);
  const commandIds = await page
    .locator("li[data-keybind-command]")
    .evaluateAll((els) => els.map((el) => el.getAttribute("data-keybind-command")));
  expect(commandIds).toEqual([
    "undo",
    "redo",
    "copy",
    "cut",
    "paste",
    "duplicate",
    "delete-selection",
  ]);
});

// ─── Recording lifecycle ────────────────────────────────────────────────────

test("clicking a binding enters recording; Escape cancels and leaves Settings open", async ({ page }) => {
  await openKeyboardSettings(page);
  await expect(keycap(page, "duplicate")).toContainText("ctrl+d");

  await armRecording(page, "duplicate");

  // Escape while armed must cancel the recording, not close the dialog.
  await page.keyboard.press("Escape");
  await expect(recordButton(page, "duplicate")).toHaveCount(0);
  await expect(keyboardPanel(page)).toBeVisible();
  await expect(keycap(page, "duplicate")).toContainText("ctrl+d");

  // Cancelling persisted nothing.
  expect(await getMockUpdateLog(page)).toHaveLength(0);
});

test("recording a valid custom combination commits a sparse keybindings override, updates the keycap, and survives a reload", async ({ page }) => {
  await openKeyboardSettings(page);
  await armRecording(page, "duplicate");
  await page.keyboard.press("Control+Shift+G");

  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");
  await expect(row(page, "duplicate").getByText("modified", { exact: true })).toBeVisible();

  // One update_settings call with a sparse map: only the rebound command
  // deviates from the defaults, in the persisted per-command ARRAY shape.
  await expect.poll(() => getMockUpdateLog(page)).toHaveLength(1);
  const update = await getMockLastUpdate(page);
  expect(Object.keys(update.keybindings)).toEqual(["duplicate"]);
  const persisted = update.keybindings.duplicate;
  expect(Array.isArray(persisted)).toBe(true);
  expect(persisted).toHaveLength(1);
  expect(persisted[0].code).toBe("KeyG");
  expect(persisted[0].key).toBeUndefined();
  expect(typeof persisted[0].mod).toBe("number");
  expect(persisted[0].mod & 1, "Ctrl bit (Ctrl=1)").toBe(1);
  expect(persisted[0].mod & 4, "Shift bit (Shift=4)").toBe(4);

  // The mock's persisted document matches the payload.
  const state = await getMockSettingsState(page);
  expect(state.keybindings).toEqual({ duplicate: persisted });

  // The alternate binding survives a save/reload: the next boot serves the
  // persisted document and the tab hydrates from it.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");
  await expect(row(page, "duplicate").getByText("modified", { exact: true })).toBeVisible();
});

test("a conflicting combination shows an inline error and is not persisted", async ({ page }) => {
  await openKeyboardSettings(page);
  await armRecording(page, "duplicate");
  await page.keyboard.press("Control+Shift+G");
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");

  const logBefore = (await getMockUpdateLog(page)).length;
  const stateBefore = await getMockSettingsState(page);

  // Ctrl+C belongs to copy: the recorder rejects it inline and stays armed.
  await armRecording(page, "duplicate");
  await page.keyboard.press("Control+C");
  await expect(row(page, "duplicate").locator("p")).toContainText("conflicts with");
  await expect(recordButton(page, "duplicate")).toBeVisible();

  // Nothing was persisted: no new update, mock document unchanged.
  expect(await getMockUpdateLog(page)).toHaveLength(logBefore);
  expect((await getMockSettingsState(page)).keybindings).toEqual(stateBefore.keybindings);

  // The armed recorder accepts the next valid combination.
  await page.keyboard.press("Control+Shift+H");
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+h");
  expect(await getMockUpdateLog(page)).toHaveLength(logBefore + 1);
});

// ─── Clear / reset payload semantics ────────────────────────────────────────

test("clearing a binding persists an explicit [] unbind that hydrates as unbound", async ({ page }) => {
  await openKeyboardSettings(page);
  await armRecording(page, "duplicate");
  await page.keyboard.press("Control+Shift+G");
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");

  const logBefore = (await getMockUpdateLog(page)).length;
  await row(page, "duplicate")
    .getByRole("button", { name: "remove all shortcuts for duplicate" })
    .click();

  // The clear commits `[commandId]: []` — a durable explicit unbind, not an
  // omission: the raw payload and the persisted document both keep it.
  expect(await getMockUpdateLog(page)).toHaveLength(logBefore + 1);
  const update = await getMockLastUpdate(page);
  expect(update.keybindings.duplicate).toEqual([]);
  const state = await getMockSettingsState(page);
  expect(state.keybindings.duplicate).toEqual([]);

  // The row hydrates as unbound (unbound keycap + modified badge) and stays
  // that way — the unbind is the persisted state, not a transient default.
  await expect(unboundButton(page, "duplicate")).toBeVisible();
  await expect(keycap(page, "duplicate")).toHaveCount(0);
  await expect(row(page, "duplicate").getByText("modified", { exact: true })).toBeVisible();

  // And the unbind survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(unboundButton(page, "duplicate")).toBeVisible();
  await expect(keycap(page, "duplicate")).toHaveCount(0);
});

test("reset all restores default keycaps, clears modified state, and persists an empty map", async ({ page }) => {
  await openKeyboardSettings(page);
  await armRecording(page, "duplicate");
  await page.keyboard.press("Control+Shift+G");
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");
  await armRecording(page, "copy");
  await page.keyboard.press("Control+Shift+J");
  await expect(keycap(page, "copy")).toContainText("ctrl+shift+j");
  expect(await getMockUpdateLog(page)).toHaveLength(2);

  const resetAll = page.getByRole("button", { name: "reset all shortcuts to their defaults" });
  await resetAll.click();
  await page.getByRole("button", { name: "[ yes, reset all ]" }).click();

  await expect(keycap(page, "duplicate")).toContainText("ctrl+d");
  await expect(keycap(page, "copy")).toContainText("ctrl+c");
  await expect(page.getByText("modified", { exact: true })).toHaveCount(0);
  await expect(resetAll).toBeDisabled();

  // Reset-all is persisted as the documented "empty object resets all
  // overrides" contract.
  expect(await getMockUpdateLog(page)).toHaveLength(3);
  expect((await getMockSettingsState(page)).keybindings).toEqual({});
});

// ─── Persistence interplay ──────────────────────────────────────────────────

test("a subsequent unrelated preference save preserves persisted keybindings", async ({ page }) => {
  await openKeyboardSettings(page);
  await armRecording(page, "duplicate");
  await page.keyboard.press("Control+Shift+G");
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");
  const override = (await getMockSettingsState(page)).keybindings.duplicate;

  await page.locator("#settings-tab-preferences").click();
  const traySwitch = page.locator("#pref-minimize-to-tray");
  await traySwitch.click();
  await expect(traySwitch).toHaveAttribute("aria-checked", "false");

  const state = await getMockSettingsState(page);
  expect(state.keybindings.duplicate).toEqual(override);
  expect(state.preferences.minimize_to_system_tray).toBe(false);

  // The app carries the full keybinding map on every save; the replace patch
  // semantics are idempotent, so the override survives.
  const last = await getMockLastUpdate(page);
  expect(last.preferences.minimize_to_system_tray).toBe(false);
  expect(last.keybindings?.duplicate).toEqual(override);
});

test("persisted keybindings hydrate into the keyboard tab on boot", async ({ page }) => {
  await seedMockSettings(page, {
    keybindings: { duplicate: [{ code: "KeyG", mod: 5 }] },
  });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });

  await openKeyboardSettings(page);
  await expect(keycap(page, "duplicate")).toContainText("ctrl+shift+g");
  await expect(row(page, "duplicate").getByText("modified", { exact: true })).toBeVisible();
  await expect(
    row(page, "duplicate").getByRole("button", {
      name: "reset duplicate to its default shortcut",
    }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "reset all shortcuts to their defaults" }),
  ).toBeEnabled();
});

// ─── Graph runtime + menu hints (seeded bindings) ───────────────────────────

type PersistedKeybinding = { code?: string; key?: string; mod?: number; shift?: boolean };

/** Boot with a single-plugin preset graph and persisted keybinding overrides. */
async function bootWithGraph(page: Page, keybindings: Record<string, PersistedKeybinding[]>) {
  const preset = JSON.stringify({
    schema_version: 2,
    nodes: [
      {
        id: "preset-input",
        type: "input",
        num_inputs: 0,
        num_outputs: 2,
        device_binding: { mode: "stereo", channels: [0, 1] },
        path: "",
        x: 40,
        y: 200,
      },
      {
        id: "preset-plugin-a",
        type: "plugin",
        num_inputs: 2,
        num_outputs: 2,
        path: REAEQ_PATH,
        pluginLabel: "ReaEQ",
        x: 300,
        y: 200,
      },
      {
        id: "preset-output",
        type: "output",
        num_inputs: 2,
        num_outputs: 0,
        device_binding: { mode: "stereo", channels: [0, 1] },
        path: "",
        x: 1100,
        y: 200,
      },
    ],
    connections: [],
  });
  await page.addInitScript(({ preset, keybindings }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_settings = () => ({
      $schema: "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
      schema_version: 2,
      audio_device: null,
      preferences: {
        ui_scale: 100,
        start_with_windows: false,
        minimize_to_system_tray: true,
        hardware_acceleration: true,
        match_device_sample_rate_on_startup: true,
      },
      plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
      setup: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false },
      tutorial: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false, current_step: 0 },
      keybindings,
      active_preset: "Test",
    });
    overrides.list_presets = () => ["Test"];
    overrides.load_preset = () => preset;
  }, { preset, keybindings });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
}

const node = (page: Page, id: string) => page.locator(`.react-flow__node[data-id="${id}"]`);

/** Select a node via its body (not the label button, so focus stays off it). */
async function selectNode(page: Page, id: string) {
  const target = node(page, id);
  await target.waitFor({ state: "visible" });
  await target.click({ position: { x: 60, y: 90 } });
}

/** Number of plugin nodes: total nodes minus the two fixed I/O nodes. */
async function pluginCount(page: Page) {
  const total = await page.locator(".react-flow__node").count();
  return Math.max(0, total - 2);
}

test("a persisted custom binding is honored by the graph runtime and the old default is inactive", async ({ page }) => {
  await bootWithGraph(page, { duplicate: [{ code: "KeyG", mod: 5 }] });
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  // The replaced default (Ctrl+D) must no longer duplicate.
  await page.keyboard.press("Control+D");
  await expect.poll(() => pluginCount(page)).toBe(1);

  // The custom combination duplicates instead.
  await page.keyboard.press("Control+Shift+G");
  await expect.poll(() => pluginCount(page)).toBe(2);
});

test("context-menu shortcut hints reflect a persisted changed binding", async ({ page }) => {
  await bootWithGraph(page, { duplicate: [{ code: "KeyG", mod: 5 }] });
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await node(page, "preset-plugin-a").click({ button: "right", position: { x: 60, y: 90 } });

  const duplicateItem = page.getByRole("button", { name: /duplicate/i });
  await expect(duplicateItem).toBeVisible();
  await expect(duplicateItem).toContainText(/ctrl\+shift\+g/i);
  await expect(duplicateItem).not.toContainText(/ctrl\+d/i);
});
