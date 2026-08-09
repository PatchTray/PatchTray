import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";
import { getMockInvokeLog } from "../mocks/tauri-ipc";
import type { Page } from "@playwright/test";

/**
 * Hard five-page / 30-param cap (MAX_PARAM_PAGES / MAX_CURATED_PARAMS).
 *
 * The plugin metadata lane is the source of derived pagination: a catalog
 * with more than 30 eligible descriptors must auto-render at most five
 * pages, the configure UI must explain the curated cap, and parameters the
 * auto pages omit must remain searchable and assignable — with a targeted
 * hydration request when the picked descriptor is not yet deep-hydrated.
 * Per-page reset must only exist for explicitly configured pages, and the
 * context-menu reset must restore auto layout for the whole node.
 */

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";

// No pageCount on the plugin node: pagination must derive purely from the
// plugin-params metadata event, so these tests exercise the descriptor path.
const PRESET = JSON.stringify({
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
      id: "preset-plugin",
      type: "plugin",
      num_inputs: 2,
      num_outputs: 2,
      path: REAEQ_PATH,
      pluginLabel: "KHS Gate",
      x: 400,
      y: 200,
    },
    {
      id: "preset-output",
      type: "output",
      num_inputs: 2,
      num_outputs: 0,
      device_binding: { mode: "stereo", channels: [0, 1] },
      path: "",
      x: 940,
      y: 200,
    },
  ],
  connections: [
    { source: "preset-input", target: "preset-plugin" },
    { source: "preset-plugin", target: "preset-output" },
  ],
});

/** Local stand-in for ParamDescriptor (same shape engine events carry). */
type MockParamDescriptor = {
  id: number;
  title: string;
  shortTitle: string;
  units: string;
  defaultValueNormalized: number;
  currentValueNormalized: number;
  stepCount: number;
  unitId: number;
  unitName: string;
  flags: number;
  widgetType: "Knob" | "Toggle" | "Segmented" | "Dropdown" | "Meter" | "Hidden" | "Bypass" | "Preset";
  taper: string;
  discreteOptions: string[];
  currentValuePlain: string;
  isModulated: boolean;
  modDepth: number;
  isCurated: boolean;
  isHydrated: boolean;
};

function knobParam(id: number, isHydrated: boolean): MockParamDescriptor {
  const title = `knob ${String(id).padStart(2, "0")}`;
  return {
    id,
    title,
    shortTitle: title,
    units: "",
    defaultValueNormalized: 0.5,
    currentValueNormalized: 0.5,
    stepCount: 0,
    unitId: 0,
    unitName: "",
    flags: 0,
    widgetType: "Knob",
    taper: "Linear",
    discreteOptions: [],
    currentValuePlain: "0.50",
    isModulated: false,
    modDepth: 0,
    // All curated so the deterministic rank order is the emitted order.
    isCurated: true,
    isHydrated,
  };
}

/**
 * 40 eligible descriptors: the first 30 deep-hydrated, the tail lightweight
 * (id/title only, isHydrated false) so no auto-page triggers extra hydration
 * and the omitted tail stays searchable.
 */
function catalog40(): MockParamDescriptor[] {
  const params: MockParamDescriptor[] = [];
  for (let id = 1; id <= 40; id += 1) {
    params.push(knobParam(id, id <= 30));
  }
  return params;
}

async function bootWithPreset(page: Page) {
  await page.addInitScript(({ preset }) => {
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
      keybindings: {},
      active_preset: "Test",
    });
    overrides.list_presets = () => ["Test"];
    overrides.load_preset = () => ({ graph: preset, apply_error: null });
  }, { preset: PRESET });

  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
  await page.locator('.react-flow__node[data-id="preset-plugin"]').waitFor({ state: "visible" });
  await page.waitForTimeout(250);
}

async function emitCatalog(page: Page, params: MockParamDescriptor[]) {
  await emitMockEvent(page, "plugin-params", {
    kind: 2,
    code: 0,
    message: JSON.stringify({ node_id: "preset-plugin", params }),
  });
}

const card = (page: Page) => page.locator('.react-flow__node[data-id="preset-plugin"] .node-card');
const footer = (page: Page) => card(page).locator("[data-plugin-footer]");
const configureButton = (page: Page) => footer(page).locator("[data-plugin-configure-button]");
const nextPage = (page: Page) => page.getByTitle("Next Page");
const previousPage = (page: Page) => page.getByTitle("Previous Page");
const statusRow = (page: Page) => card(page).locator("[data-edit-plugin-status]");
const replaceSlot = (page: Page, title: string) => card(page).locator(`[aria-label="replace ${title}"]`);
const searchInput = (page: Page) => page.getByRole("combobox", { name: "search parameters" });
const resetPageButton = (page: Page) =>
  card(page).locator('[aria-label="reset parameter page 1 to auto"]');

test("a metadata event with 40 eligible params auto-renders only five pages and explains the curated cap", async ({ page }) => {
  await bootWithPreset(page);
  await emitCatalog(page, catalog40());

  // Derived pagination: 40 params would need 7 pages; the cap is five.
  await expect(footer(page).getByText("1/5", { exact: true })).toBeVisible();
  for (let i = 0; i < 4; i += 1) {
    await nextPage(page).click();
  }
  await expect(footer(page).getByText("5/5", { exact: true })).toBeVisible();
  await expect(nextPage(page)).toBeDisabled();

  // Configure mode: with every slot occupied the note names the full cap.
  await configureButton(page).click();
  await expect(statusRow(page)).toContainText("all 30 slots in use — remove one first");

  // Back on page 1, an open slot popover flips the note to the truncated
  // catalog size.
  for (let i = 0; i < 4; i += 1) {
    await previousPage(page).click();
  }
  await expect(footer(page).getByText("1/5", { exact: true })).toBeVisible();
  await replaceSlot(page, "knob 01").click();
  await expect(statusRow(page)).toContainText("top 30 of 40 shown");
  await page.keyboard.press("Escape");
  await expect(statusRow(page)).toContainText("all 30 slots in use — remove one first");
});

test("search finds a descriptor beyond the curated 30 and requests its hydration", async ({ page }) => {
  await bootWithPreset(page);
  await emitCatalog(page, catalog40());

  await configureButton(page).click();

  // The auto pages omit knob 31; the slot popover search still finds it.
  await replaceSlot(page, "knob 01").click();
  const search = searchInput(page);
  await expect(search).toBeVisible();
  await search.fill("knob 31");
  const option = page.getByRole("option", { name: "knob 31" });
  await expect(option).toBeVisible();
  await option.click();

  // The assignment landed on slot 1; the lightweight descriptor is still
  // partial, so the slot renders the loading placeholder.
  await expect(replaceSlot(page, "knob 31")).toBeVisible();
  await expect(card(page).locator('[data-param-slot-status="loading"]')).toBeVisible();

  // Selecting a non-hydrated result triggers the targeted hydration invoke.
  await expect
    .poll(async () => {
      const log = await getMockInvokeLog(page);
      return log.filter(
        (entry) =>
          entry.cmd === "get_plugin_params" &&
          entry.args?.nodeId === "preset-plugin" &&
          JSON.stringify(entry.args?.hydrateParamIds) === "[31]",
      ).length;
    })
    .toBe(1);
});

test("a native async hydration failure turns the partial slot into a retry", async ({ page }) => {
  await bootWithPreset(page);
  await emitCatalog(page, catalog40());
  await configureButton(page).click();
  await replaceSlot(page, "knob 01").click();
  await searchInput(page).fill("knob 31");
  await page.getByRole("option", { name: "knob 31" }).click();

  await expect(card(page).locator('[data-param-slot-status="loading"]')).toBeVisible();
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin",
      status: "error",
      error: "native hydration exploded",
    }),
  });

  const unavailable = card(page).locator('[data-param-slot-status="unavailable"]');
  await expect(unavailable).toContainText("parameter unavailable");
  const retry = unavailable.getByRole("button", { name: "retry loading knob 31" });
  await retry.click();
  await expect(card(page).locator('[data-param-slot-status="loading"]')).toBeVisible();
  await expect
    .poll(async () => {
      const log = await getMockInvokeLog(page);
      return log.filter(
        (entry) =>
          entry.cmd === "get_plugin_params" &&
          entry.args?.nodeId === "preset-plugin" &&
          JSON.stringify(entry.args?.hydrateParamIds) === "[31]",
      ).length;
    })
    .toBe(2);

  const hydrated = catalog40();
  hydrated[30] = knobParam(31, true);
  await emitCatalog(page, hydrated);
  await expect(card(page).locator('[data-param-slot-status]')).toHaveCount(0);
  await expect(card(page).locator('[aria-label="knob 31"]')).toBeVisible();
});

test("plugin invalidation rehydrates a reused partial parameter id", async ({ page }) => {
  await bootWithPreset(page);
  await emitCatalog(page, catalog40());
  await configureButton(page).click();
  await replaceSlot(page, "knob 01").click();
  await searchInput(page).fill("knob 31");
  await page.getByRole("option", { name: "knob 31" }).click();

  const targetedRequestCount = async () => {
    const log = await getMockInvokeLog(page);
    return log.filter(
      (entry) =>
        entry.cmd === "get_plugin_params" &&
        entry.args?.nodeId === "preset-plugin" &&
        JSON.stringify(entry.args?.hydrateParamIds) === "[31]",
    ).length;
  };
  await expect.poll(targetedRequestCount).toBe(1);

  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({ node_id: "preset-plugin", status: "invalidated" }),
  });
  await expect(replaceSlot(page, "knob 31")).toHaveCount(0);
  // The replacement catalog may legally reuse the same ParamID while still
  // requiring deep hydration. Its old component-local request marker must not
  // suppress a fresh targeted request.
  await emitCatalog(page, catalog40());
  await expect.poll(targetedRequestCount).toBe(2);
});

test("per-page reset and context-menu reset both restore auto layout", async ({ page }) => {
  await bootWithPreset(page);
  await emitCatalog(page, catalog40());

  await configureButton(page).click();

  // An auto-populated page offers no per-page reset.
  await expect(resetPageButton(page)).toHaveCount(0);

  // Configure page 1 by replacing its first slot.
  await replaceSlot(page, "knob 01").click();
  await searchInput(page).fill("knob 31");
  await page.getByRole("option", { name: "knob 31" }).click();
  await expect(resetPageButton(page)).toBeVisible();

  // Per-page reset returns the page to auto-population.
  await resetPageButton(page).click();
  await expect(replaceSlot(page, "knob 01")).toBeVisible();
  await expect(resetPageButton(page)).toHaveCount(0);

  // Context-menu reset (with confirmation) clears the customization again.
  await replaceSlot(page, "knob 01").click();
  await searchInput(page).fill("knob 31");
  await page.getByRole("option", { name: "knob 31" }).click();
  await expect(resetPageButton(page)).toBeVisible();

  const node = page.locator('.react-flow__node[data-id="preset-plugin"]');
  const box = (await node.boundingBox())!;
  await page.mouse.click(box.x + box.width / 2, box.y + 8, { button: "right" });
  await page.getByRole("button", { name: "reset parameter pages" }).click();
  await page
    .locator('[role="dialog"][aria-modal="true"]')
    .getByRole("button", { name: "[ reset ]" })
    .click();

  await expect(replaceSlot(page, "knob 01")).toBeVisible();
  await expect(resetPageButton(page)).toHaveCount(0);
});
