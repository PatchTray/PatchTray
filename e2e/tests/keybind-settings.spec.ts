/**
 * Keyboard shortcut settings: the "keyboard" tab of SettingsDialog.
 *
 * Contract under test (persistence + recording + runtime):
 * - The tab renders one row per graph command (data-keybind-command),
 *   grouped into four sections (editing, nodes, view, application & device),
 *   and rebinding commits a SPARSE `keybindings` override payload through
 *   update_settings in the persisted shape the backend validates: each
 *   command id maps to an ARRAY of 0–2 `KeyBinding`s (exactly one of
 *   code/key per entry, `mod` as a Ctrl=1/Alt=2/Shift=4/Meta=8 bitmask), and
 *   an EMPTY ARRAY is a durable explicit unbind.
 * - Recording captures letters/digits/Comma as `event.code` (Comma as a code
 *   so Ctrl/Cmd+, can be recorded and persists as `{ code: "Comma",
 *   mod: primaryBit }`) and named keys (F2, the four arrows, PageUp/PageDown,
 *   Delete/Backspace) as their bare `event.key` value — named-key defaults
 *   stay bare and conflict validation rejects any named key another command
 *   already holds, as well as modifiers on named keys.
 * - Recording is cancelled by Escape without persisting; conflicts fail
 *   inline and are never persisted; clear/unbind persists `[commandId]: []`
 *   and reset-all persists `{}`; an unrelated preference save keeps the
 *   persisted map intact; recorded bindings and unbinds survive a
 *   save/reload round-trip through the mock's persisted document.
 * - A compact local filter above the list narrows rows by command id,
 *   label, description or formatted binding, reports `N of 28 shown` /
 *   `no matches`, and is cleared by its [ clear ] button or by Escape while
 *   the input holds text — Escape never closes the dialog when a filter is
 *   active.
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
 * Selectors are stable UI contracts: `li[data-keybind-command=...]` rows,
 * `#keybind-group-<id>` section headings, `#keybind-filter` /
 * `span[role="status"]` filter chrome, aria-labels on keycaps/reset
 * controls, `#settings-tab-keyboard` / `#settings-panel-keyboard` ids.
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

const filterInput = (page: Page) => page.locator("#keybind-filter");
const filterClearButton = (page: Page) =>
  page.getByRole("button", { name: "clear the shortcut filter" });
/** The "N of 28 shown" / "no matches" counter (the page also has a `p role=status` live region). */
const filterCount = (page: Page) => keyboardPanel(page).locator("span[role='status']");
const visibleCommandRows = (page: Page) => page.locator("li[data-keybind-command]");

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

// ─── The four grouped sections, in display order ────────────────────────────
// Mirrors COMMAND_GROUPS in src/components/KeybindSettings.tsx (28 commands
// total: 9 editing + 10 nodes + 3 view + 6 application & device).

const COMMAND_GROUPS: Array<{ id: string; label: string; commands: string[] }> = [
  {
    id: "editing",
    label: "editing",
    commands: [
      "undo",
      "redo",
      "copy",
      "cut",
      "paste",
      "duplicate",
      "delete-selection",
      "select-all",
      "clear-graph",
    ],
  },
  {
    id: "nodes",
    label: "nodes",
    commands: [
      "toggle-bypass",
      "rename-selection",
      "nudge-left",
      "nudge-right",
      "nudge-up",
      "nudge-down",
      "toggle-param-config",
      "previous-param-page",
      "next-param-page",
      "toggle-plugin-editor",
    ],
  },
  {
    id: "view",
    label: "view",
    commands: ["fit-view", "reset-zoom", "toggle-minimap"],
  },
  {
    id: "application-device",
    label: "application & device",
    commands: [
      "add-device-input",
      "add-device-output",
      "focus-plugin-search",
      "save-preset",
      "toggle-theme",
      "open-settings",
    ],
  },
];

const rowsInGroup = (page: Page, groupId: string) =>
  page.locator(`section[aria-labelledby="keybind-group-${groupId}"] li[data-keybind-command]`);

const ALL_COMMAND_IDS = COMMAND_GROUPS.flatMap((group) => group.commands);

// ─── Tab surface ────────────────────────────────────────────────────────────

test("settings opens on the keyboard tab and renders all 28 command rows in four grouped sections", async ({ page }) => {
  await openKeyboardSettings(page);
  await expect(
    keyboardPanel(page).getByText(/rebind the 28 graph commands/),
  ).toBeVisible();

  // Every group heading exists with its title, and each section renders its
  // exact command ids in display order.
  for (const group of COMMAND_GROUPS) {
    const heading = page.locator(`#keybind-group-${group.id}`);
    await expect(heading).toContainText(group.label);
    await expect(rowsInGroup(page, group.id)).toHaveCount(group.commands.length);
  }

  const commandIds = await page
    .locator("li[data-keybind-command]")
    .evaluateAll((els) => els.map((el) => el.getAttribute("data-keybind-command")));
  expect(commandIds).toEqual(ALL_COMMAND_IDS);
  expect(commandIds).toHaveLength(28);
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

// ─── Local filter ───────────────────────────────────────────────────────────

test("the local filter narrows rows by label, command id and formatted shortcut, reports counts, and clears without closing settings", async ({ page }) => {
  await openKeyboardSettings(page);

  // By label: "nudge" matches the four nudge commands only.
  await filterInput(page).fill("nudge");
  await expect(visibleCommandRows(page)).toHaveCount(4);
  const nudgeIds = await visibleCommandRows(page).evaluateAll((els) =>
    els.map((el) => el.getAttribute("data-keybind-command")),
  );
  expect(nudgeIds).toEqual(["nudge-left", "nudge-right", "nudge-up", "nudge-down"]);
  await expect(filterCount(page)).toHaveText("4 of 28 shown");
  // The nodes section reports its own per-section count; empty sections hide.
  await expect(page.locator("#keybind-group-nodes")).toContainText("4 / 10");
  await expect(page.locator("#keybind-group-editing")).toHaveCount(0);

  // The [ clear ] button restores every row and clears the counter.
  await filterClearButton(page).click();
  await expect(visibleCommandRows(page)).toHaveCount(28);
  await expect(filterCount(page)).toHaveText("");

  // By command id (the dash exists only in the id, not the label).
  await filterInput(page).fill("delete-selection");
  await expect(visibleCommandRows(page)).toHaveCount(1);
  await expect(row(page, "delete-selection")).toBeVisible();
  await expect(filterCount(page)).toHaveText("1 of 28 shown");

  // By formatted shortcut: "ctrl+z" finds undo (redo is ctrl+shift+z/ctrl+y).
  await filterInput(page).fill("ctrl+z");
  await expect(visibleCommandRows(page)).toHaveCount(1);
  await expect(row(page, "undo")).toBeVisible();
  await expect(filterCount(page)).toHaveText("1 of 28 shown");

  // A nonsense query reports "no matches" with zero rows.
  await filterInput(page).fill("zzz-nonsense");
  await expect(filterCount(page)).toHaveText("no matches");
  await expect(visibleCommandRows(page)).toHaveCount(0);
  await expect(keyboardPanel(page).getByText(/no shortcuts match/)).toBeVisible();

  // Escape clears an active filter and must NOT close the settings dialog.
  await filterInput(page).fill("nudge");
  await page.keyboard.press("Escape");
  await expect(filterInput(page)).toHaveValue("");
  await expect(visibleCommandRows(page)).toHaveCount(28);
  await expect(filterCount(page)).toHaveText("");
  await expect(keyboardPanel(page)).toBeVisible();
});

// ─── Modifier keys: Ctrl/Cmd+, ──────────────────────────────────────────────

test("ctrl/cmd+comma records a Comma code binding with the primary modifier bit and displays ctrl+,/cmd+,", async ({ page }) => {
  await openKeyboardSettings(page);

  // The harness is Windows-hosted (Ctrl), but the assertion derives the
  // platform from the UA so the same spec stays correct on a mac host (Cmd,
  // Meta bit 8) and the press matches the platform's primary modifier.
  const mac = await page.evaluate(() => /Mac|iPhone|iPad/.test(navigator.userAgent));
  const primaryBit = mac ? 8 : 1;
  const display = mac ? "cmd+," : "ctrl+,";
  const shiftDisplay = mac ? "cmd+shift+," : "ctrl+shift+,";
  const press = (keys: string) => page.keyboard.press(mac ? keys.replace("Control", "Meta") : keys);

  // Ctrl/Cmd+, is open-settings' default; move it to Ctrl/Cmd+Shift+, so the
  // plain combination is free to record on another command.
  await armRecording(page, "open-settings");
  await press("Control+Shift+,");
  await expect(keycap(page, "open-settings")).toContainText(shiftDisplay);
  expect((await getMockLastUpdate(page)).keybindings["open-settings"]).toEqual([
    { code: "Comma", mod: primaryBit | 4 },
  ]);

  await armRecording(page, "toggle-theme");
  await press("Control+,");
  await expect(keycap(page, "toggle-theme")).toContainText(display);
  await expect(row(page, "toggle-theme").getByText("modified", { exact: true })).toBeVisible();

  // Comma persists as a CODE with exactly the platform's primary bit.
  const update = await getMockLastUpdate(page);
  expect(update.keybindings["toggle-theme"]).toEqual([{ code: "Comma", mod: primaryBit }]);
  expect((await getMockSettingsState(page)).keybindings["toggle-theme"]).toEqual([
    { code: "Comma", mod: primaryBit },
  ]);

  // And the comma binding survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "toggle-theme")).toContainText(display);
  await expect(keycap(page, "open-settings")).toContainText(shiftDisplay);
});

test("an earlier command can take Ctrl+, once the later open-settings default is rebound away, and survives echo + reload", async ({ page }) => {
  await openKeyboardSettings(page);

  // Move open-settings off Ctrl+, first (it sits LATER in GRAPH_COMMAND_IDS
  // than the new owner, so the claim exercises the freed-key hydration path)…
  await armRecording(page, "open-settings");
  await page.keyboard.press("Control+Shift+,");
  await expect(keycap(page, "open-settings")).toContainText("ctrl+shift+,");

  // …then the earlier toggle-minimap records the freed plain combination. The
  // keycap must stay ctrl+, AFTER the save echo re-hydrates the sparse map,
  // not just in the raw payload.
  await armRecording(page, "toggle-minimap");
  await page.keyboard.press("Control+,");
  await expect(keycap(page, "toggle-minimap")).toContainText("ctrl+,");
  await expect(row(page, "toggle-minimap").getByText("modified", { exact: true })).toBeVisible();
  await expect(row(page, "open-settings").getByText("modified", { exact: true })).toBeVisible();

  const update = await getMockLastUpdate(page);
  expect(update.keybindings["open-settings"]).toEqual([{ code: "Comma", mod: 5 }]);
  expect(update.keybindings["toggle-minimap"]).toEqual([{ code: "Comma", mod: 1 }]);

  // Runtime: Ctrl+, now drives the earlier command (minimap), and
  // Ctrl+Shift+, still drives open-settings.
  await page.locator('button[aria-label="close settings"]').click();
  const minimap = page.locator(".react-flow__minimap");
  await expect(minimap).toHaveCount(0);
  await page.keyboard.press("Control+,");
  await expect(minimap).toBeVisible();
  await page.keyboard.press("Control+Shift+,");
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.locator('button[aria-label="close settings"]').click();
  await expect(page.getByRole("dialog")).toHaveCount(0);

  // And the reassignment survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "toggle-minimap")).toContainText("ctrl+,");
  await expect(keycap(page, "open-settings")).toContainText("ctrl+shift+,");
  await expect(row(page, "toggle-minimap").getByText("modified", { exact: true })).toBeVisible();
});

// ─── Bare named keys (F2, arrows, page keys) ────────────────────────────────

test("bare F2, arrow and page keys record bare (mod 0) and named-key defaults stay unmodified", async ({ page }) => {
  await openKeyboardSettings(page);

  // Named-key defaults are bare: no ctrl/cmd prefix, compact keycap forms.
  await expect(keycap(page, "rename-selection")).toContainText("f2");
  await expect(keycap(page, "nudge-left")).toContainText("←");
  await expect(keycap(page, "nudge-up")).toContainText("↑");
  await expect(keycap(page, "previous-param-page")).toContainText("pgup");
  await expect(keycap(page, "next-param-page")).toContainText("pgdn");

  // Every named key starts out claimed by its default owner, so each rebind
  // first frees the key on its current owner, then records it bare elsewhere.
  // nudge-left moves off ArrowLeft…
  await armRecording(page, "nudge-left");
  await page.keyboard.press("Control+Shift+H");
  await expect(keycap(page, "nudge-left")).toContainText("ctrl+shift+h");

  // …rename-selection picks up the freed ArrowLeft (and frees F2)…
  await armRecording(page, "rename-selection");
  await page.keyboard.press("ArrowLeft");
  await expect(keycap(page, "rename-selection")).toContainText("←");
  expect((await getMockLastUpdate(page)).keybindings["rename-selection"]).toEqual([
    { key: "ArrowLeft", mod: 0 },
  ]);

  // …previous-param-page picks up the freed F2 (and frees PageUp)…
  await armRecording(page, "previous-param-page");
  await page.keyboard.press("F2");
  await expect(keycap(page, "previous-param-page")).toContainText("f2");
  expect((await getMockLastUpdate(page)).keybindings["previous-param-page"]).toEqual([
    { key: "F2", mod: 0 },
  ]);

  // …next-param-page picks up the freed PageUp (and frees PageDown)…
  await armRecording(page, "next-param-page");
  await page.keyboard.press("PageUp");
  await expect(keycap(page, "next-param-page")).toContainText("pgup");
  expect((await getMockLastUpdate(page)).keybindings["next-param-page"]).toEqual([
    { key: "PageUp", mod: 0 },
  ]);

  // …and the freed PageDown is recorded as next-param-page's second slot,
  // still bare.
  await row(page, "next-param-page")
    .getByRole("button", { name: "add another shortcut for next param page" })
    .click();
  await expect(recordButton(page, "next-param-page")).toBeVisible();
  await page.waitForTimeout(50);
  await page.keyboard.press("PageDown");
  await expect(keycap(page, "next-param-page", 2)).toContainText("pgdn");
  expect((await getMockLastUpdate(page)).keybindings["next-param-page"]).toEqual([
    { key: "PageUp", mod: 0 },
    { key: "PageDown", mod: 0 },
  ]);

  // The whole bare-named-key reassignment survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "rename-selection")).toContainText("←");
  await expect(keycap(page, "previous-param-page")).toContainText("f2");
  await expect(keycap(page, "next-param-page")).toContainText("pgup");
  await expect(keycap(page, "next-param-page", 2)).toContainText("pgdn");
});

test("nudge-left can take F2 once the later rename-selection default is rebound away, and survives echo + reload", async ({ page }) => {
  await openKeyboardSettings(page);

  // Rebind rename-selection off F2 first (it sits LATER in GRAPH_COMMAND_IDS
  // than the new owner, so the claim exercises the freed-key hydration path)…
  await armRecording(page, "rename-selection");
  await page.keyboard.press("Control+Shift+H");
  await expect(keycap(page, "rename-selection")).toContainText("ctrl+shift+h");

  // …then the earlier nudge-left records the freed F2. The keycap must stay
  // f2 AFTER the save echo re-hydrates the sparse map, not just in the raw
  // payload.
  await armRecording(page, "nudge-left");
  await page.keyboard.press("F2");
  await expect(keycap(page, "nudge-left")).toContainText("f2");
  await expect(row(page, "nudge-left").getByText("modified", { exact: true })).toBeVisible();

  const update = await getMockLastUpdate(page);
  expect(update.keybindings["rename-selection"]).toEqual([{ code: "KeyH", mod: 5 }]);
  expect(update.keybindings["nudge-left"]).toEqual([{ key: "F2", mod: 0 }]);

  // Runtime: F2 now nudges the selected node left instead of renaming.
  await page.locator('button[aria-label="close settings"]').click();
  const inputNode = page.locator(".react-flow__node", { hasText: /device input/i }).first();
  await inputNode.waitFor({ state: "visible" });
  const nodeX = () => inputNode.evaluate((el) => {
    const match = /translate\(([-\d.]+)px/.exec(el.style.transform);
    return match ? Number(match[1]) : null;
  });
  const xBefore = await nodeX();
  await inputNode.click({ position: { x: 40, y: 80 } });
  await page.keyboard.press("F2");
  await expect.poll(nodeX).toBe(xBefore! - 10);

  // And the reassignment survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "nudge-left")).toContainText("f2");
  await expect(keycap(page, "rename-selection")).toContainText("ctrl+shift+h");
  await expect(row(page, "nudge-left").getByText("modified", { exact: true })).toBeVisible();
});

test("PageDown can move to the earlier previous-param-page once next-param-page is unbound, and survives echo + reload", async ({ page }) => {
  await openKeyboardSettings(page);

  // Unbind next-param-page first: an explicit [] frees its PageDown default
  // (next-param-page sits LATER in GRAPH_COMMAND_IDS than the new owner)…
  await row(page, "next-param-page")
    .getByRole("button", { name: "remove all shortcuts for next param page" })
    .click();
  await expect(unboundButton(page, "next-param-page")).toBeVisible();

  // …then the earlier previous-param-page claims the freed PageDown as its
  // second slot. The keycap must show pgdn AFTER the save echo re-hydrates
  // the sparse map, not just in the raw payload.
  await row(page, "previous-param-page")
    .getByRole("button", { name: "add another shortcut for previous param page" })
    .click();
  await expect(recordButton(page, "previous-param-page")).toBeVisible();
  await page.waitForTimeout(50);
  await page.keyboard.press("PageDown");
  await expect(keycap(page, "previous-param-page")).toContainText("pgup");
  await expect(keycap(page, "previous-param-page", 2)).toContainText("pgdn");
  await expect(row(page, "previous-param-page").getByText("modified", { exact: true })).toBeVisible();

  const update = await getMockLastUpdate(page);
  expect(update.keybindings["next-param-page"]).toEqual([]);
  expect(update.keybindings["previous-param-page"]).toEqual([
    { key: "PageUp", mod: 0 },
    { key: "PageDown", mod: 0 },
  ]);

  // And the moved PageDown survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "previous-param-page")).toContainText("pgup");
  await expect(keycap(page, "previous-param-page", 2)).toContainText("pgdn");
  await expect(unboundButton(page, "next-param-page")).toBeVisible();
});

test("named-key conflicts and modifier misuse fail inline and are never persisted", async ({ page }) => {
  await openKeyboardSettings(page);
  const logBefore = (await getMockUpdateLog(page)).length;

  // F2 belongs to rename-selection's default: recording it on nudge-left
  // conflicts, the recorder stays armed, and nothing persists.
  await armRecording(page, "nudge-left");
  await page.keyboard.press("F2");
  await expect(row(page, "nudge-left").locator("p")).toContainText("conflicts with");
  await expect(recordButton(page, "nudge-left")).toBeVisible();

  // Named keys reject the primary modifier outright.
  await page.keyboard.press("Control+ArrowLeft");
  await expect(row(page, "nudge-left").locator("p")).toContainText(
    "named keys cannot use the primary modifier",
  );
  await expect(recordButton(page, "nudge-left")).toBeVisible();

  // PageDown belongs to next-param-page's default: it conflicts too.
  await page.keyboard.press("PageDown");
  await expect(row(page, "nudge-left").locator("p")).toContainText("conflicts with");
  await expect(recordButton(page, "nudge-left")).toBeVisible();

  expect(await getMockUpdateLog(page)).toHaveLength(logBefore);
  await page.keyboard.press("Escape");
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

// ─── Newly added command lifecycle ──────────────────────────────────────────

test("a command beyond the original seven (toggle-minimap) rebinds, survives a reload, and keeps reset/unbind array semantics", async ({ page }) => {
  await openKeyboardSettings(page);

  // Rebind the newly added toggle-minimap onto a fresh code combination.
  await armRecording(page, "toggle-minimap");
  await page.keyboard.press("Control+Shift+M");
  await expect(keycap(page, "toggle-minimap")).toContainText("ctrl+shift+m");
  await expect(row(page, "toggle-minimap").getByText("modified", { exact: true })).toBeVisible();
  const persisted = (await getMockLastUpdate(page)).keybindings["toggle-minimap"];
  expect(persisted).toEqual([{ code: "KeyM", mod: 5 }]);

  // The rebind survives a save/reload round-trip.
  await reloadWithPersistedSettings(page);
  await openKeyboardSettings(page);
  await expect(keycap(page, "toggle-minimap")).toContainText("ctrl+shift+m");
  await expect(row(page, "toggle-minimap").getByText("modified", { exact: true })).toBeVisible();

  // Unbind stays an explicit [] array in both the payload and the document.
  await row(page, "toggle-minimap")
    .getByRole("button", { name: "remove all shortcuts for toggle minimap" })
    .click();
  expect((await getMockLastUpdate(page)).keybindings["toggle-minimap"]).toEqual([]);
  expect((await getMockSettingsState(page)).keybindings["toggle-minimap"]).toEqual([]);
  await expect(unboundButton(page, "toggle-minimap")).toBeVisible();

  // Rebind again, then reset the row: the sparse map drops the row (the
  // command equals its default again) and the keycap returns to ctrl+m.
  await unboundButton(page, "toggle-minimap").click();
  await expect(recordButton(page, "toggle-minimap")).toBeVisible();
  await page.keyboard.press("Control+Shift+M");
  await expect(keycap(page, "toggle-minimap")).toContainText("ctrl+shift+m");
  await row(page, "toggle-minimap")
    .getByRole("button", { name: "reset toggle minimap to its default shortcut" })
    .click();
  await expect(keycap(page, "toggle-minimap")).toContainText("ctrl+m");
  await expect(row(page, "toggle-minimap").getByText("modified", { exact: true })).toHaveCount(0);
  expect((await getMockLastUpdate(page)).keybindings).toEqual({});
  expect((await getMockSettingsState(page)).keybindings).toEqual({});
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
    overrides.load_preset = () => ({ graph: preset, apply_error: null });
  }, { preset, keybindings });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
}

const node = (page: Page, id: string) => page.locator(`.react-flow__node[data-id="${id}"]`);

/**
 * Return a point whose hit target is the actual React Flow pane. The graph's
 * node cards are intentionally large at edit zoom, so a fixed pane-relative
 * coordinate can land inside a node and open its menu instead of the pane
 * menu. Keeping the hit-test here also makes this assertion resilient to
 * viewport/layout changes while preserving the real pointer path.
 */
async function emptyPanePoint(page: Page) {
  const pane = page.locator(".react-flow__pane");
  await pane.waitFor({ state: "visible" });
  return pane.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const candidates: Array<[number, number]> = [
      [8, 8],
      [Math.max(8, rect.width - 8), 8],
      [8, Math.max(8, rect.height - 8)],
      [Math.max(8, rect.width - 8), Math.max(8, rect.height - 8)],
      [rect.width * 0.05, rect.height * 0.5],
      [rect.width * 0.95, rect.height * 0.5],
      [rect.width * 0.5, rect.height * 0.05],
      [rect.width * 0.5, rect.height * 0.95],
    ];
    const point = candidates.find(([x, y]) =>
      document.elementFromPoint(rect.left + x, rect.top + y) === element,
    );
    if (!point) throw new Error("unable to find an unobstructed React Flow pane point");
    return { x: point[0], y: point[1] };
  });
}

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

test("a rebound command updates the graph runtime and the context-menu hint", async ({ page }) => {
  await bootWithGraph(page, { "toggle-minimap": [{ code: "KeyM", mod: 5 }] });
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  const minimap = page.locator(".react-flow__minimap");
  await expect(minimap).toHaveCount(0);

  // The replaced default (Ctrl+M) must no longer toggle the minimap…
  await page.keyboard.press("Control+M");
  await expect(minimap).toHaveCount(0);

  // …and the custom combination toggles it instead.
  await page.keyboard.press("Control+Shift+M");
  await expect(minimap).toBeVisible();

  // The pane menu hint reflects the changed binding (item says "hide minimap"
  // now that the minimap is on, but its shortcut must be the rebound one).
  await page.locator(".react-flow__pane").click({ button: "right", position: await emptyPanePoint(page) });
  const minimapItem = page.locator(".te-menu-enter").getByRole("button", { name: /minimap/i });
  await expect(minimapItem).toBeVisible();
  await expect(minimapItem).toContainText(/ctrl\+shift\+m/i);
  await expect(minimapItem).not.toContainText(/ctrl\+m/i);
});
