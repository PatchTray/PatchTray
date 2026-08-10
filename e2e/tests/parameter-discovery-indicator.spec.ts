import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";
import {
  getLatestMockPluginParamRequestToken,
  getMockInvokeLog,
} from "../mocks/tauri-ipc";
import type { Page } from "@playwright/test";

/**
 * Parameter-grid discovery indicator.
 *
 * While a plugin's descriptor catalog is discovered asynchronously, the grid
 * area shows a clean nonblocking state instead of a hollow card:
 *   idle    → neutral placeholder before any request (`no parameters yet`)
 *   pending → activity LED + `discovering parameters…` once the catalog
 *             request is in flight (real get_plugin_params invoke)
 *   error   → `parameter discovery failed` + `[ retry ]`; retry issues
 *             exactly one new get_plugin_params invoke
 *   empty   → `no parameters discovered` when the catalog lands with zero
 *             descriptors
 * Once any descriptors exist the indicator is gone and the grid renders
 * unchanged; the rest of the node stays fully interactive throughout.
 */

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";
const PARAM_IDENTITY = {
  plugin_generation: "9007199254740993",
  catalog_revision: 1,
} as const;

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
  widgetType: "Knob";
  taper: string;
  discreteOptions: string[];
  currentValuePlain: string;
  isModulated: boolean;
  modDepth: number;
  isCurated: boolean;
  isHydrated: boolean;
};

function knobParam(id: number): MockParamDescriptor {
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
    isCurated: true,
    isHydrated: true,
  };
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

/** Engine applied the session graph → the app requests catalogs for plugins. */
async function emitGraphApplied(page: Page) {
  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: e2e",
  });
}

async function emitCatalog(page: Page, params: MockParamDescriptor[]) {
  const requestToken = await getLatestMockPluginParamRequestToken(page, "preset-plugin");
  if (!requestToken) throw new Error("catalog request token was not recorded");
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin",
      ...PARAM_IDENTITY,
      request_token: requestToken,
      status: "discovering",
      phase: "catalog",
    }),
  });
  await emitMockEvent(page, "plugin-params", {
    kind: 13,
    code: 0,
    message: JSON.stringify({
      schema_version: 2,
      node_id: "preset-plugin",
      ...PARAM_IDENTITY,
      params,
    }),
  });
}

/** Kind-23 native discovery lifecycle event. */
async function emitNativeDiscoveryError(page: Page, error: string) {
  const requestToken = await getLatestMockPluginParamRequestToken(page, "preset-plugin");
  if (!requestToken) throw new Error("catalog request token was not recorded");
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin",
      ...PARAM_IDENTITY,
      request_token: requestToken,
      status: "error",
      phase: "catalog",
      scope: "catalog",
      error,
    }),
  });
}

const card = (page: Page) => page.locator('.react-flow__node[data-id="preset-plugin"] .node-card');
const discoveryBlock = (page: Page) => card(page).locator("[data-param-discovery]");
const paramInvokes = (page: Page) =>
  getMockInvokeLog(page).then((log) =>
    log.filter((entry) => entry.cmd === "get_plugin_params" && entry.args?.nodeId === "preset-plugin"),
  );

test("the six-cell skeleton paints before apply completion without requesting a catalog", async ({ page }) => {
  await bootWithPreset(page);

  const pending = card(page).locator('[data-param-discovery="pending"]');
  await expect(pending).toBeVisible();
  await expect(pending.locator("[data-param-skeleton-cell]")).toHaveCount(6);
  // The optimistic paint precedes the engine apply ACK and native request.
  await expect(discoveryBlock(page)).toHaveCount(1);
  expect(await paramInvokes(page)).toHaveLength(0);
});

test("pending indicator follows the real catalog request and the node stays interactive", async ({ page }) => {
  await bootWithPreset(page);
  await emitGraphApplied(page);

  // The apply signal triggers a real get_plugin_params invoke for the plugin.
  await expect.poll(async () => (await paramInvokes(page)).length).toBeGreaterThan(0);

  // Pending presentation: activity LED + grounded copy, polite status role.
  const pending = card(page).locator('[data-param-discovery="pending"]');
  await expect(pending).toBeVisible();
  await expect(pending).toContainText("discovering parameters…");
  await expect(pending.locator("[data-param-skeleton-cell]")).toHaveCount(6);
  await expect(pending).toHaveAttribute("role", "status");

  // The rest of the node is unaffected: a header action still works while
  // discovery is in flight.
  const bypass = card(page).locator('[title="bypass"]');
  await expect(bypass).toHaveAttribute("aria-label", "Bypass");
  await bypass.click();
  await expect(bypass).toHaveAttribute("aria-label", "Unbypass");

  // Catalog lands: indicator gone, grid renders the discovered controls.
  await emitCatalog(page, [knobParam(1), knobParam(2)]);
  await expect(discoveryBlock(page)).toHaveCount(0);
  await expect(card(page).locator('[aria-label="knob 01"]')).toBeVisible();
  await expect(card(page).locator('[aria-label="knob 02"]')).toBeVisible();
});

test("native discovery failure shows retry and retry issues exactly one new request", async ({ page }) => {
  await bootWithPreset(page);
  await emitGraphApplied(page);
  await expect.poll(async () => (await paramInvokes(page)).length).toBe(1);
  await emitNativeDiscoveryError(page, "native scan exploded");

  const failed = card(page).locator('[data-param-discovery="error"]');
  await expect(failed).toBeVisible();
  await expect(failed).toContainText("parameter discovery failed");
  await expect(failed).toHaveAttribute("role", "alert");
  // The native error text is carried on the failure copy.
  await expect(failed.locator('span[title="native scan exploded"]')).toBeVisible();

  const retry = failed.getByRole("button", { name: "retry parameter discovery for KHS Gate" });
  await expect(retry).toBeVisible();

  // The matching native error settles the first request; retry produces
  // exactly one fresh token/invoke and flips pending synchronously.
  expect(await paramInvokes(page)).toHaveLength(1);
  await retry.click();
  await expect.poll(async () => (await paramInvokes(page)).length).toBe(2);
  await expect(card(page).locator('[data-param-discovery="pending"]')).toBeVisible();
  await expect(failed).toHaveCount(0);
});

test("an empty catalog settles to the empty state", async ({ page }) => {
  await bootWithPreset(page);
  await emitGraphApplied(page);
  await expect.poll(async () => (await paramInvokes(page)).length).toBeGreaterThan(0);

  // The engine answers with zero descriptors: ready lifecycle, empty grid.
  await emitCatalog(page, []);
  const empty = card(page).locator('[data-param-discovery="empty"]');
  await expect(empty).toBeVisible();
  await expect(empty).toContainText("no parameters discovered");
  await expect(discoveryBlock(page)).toHaveCount(1);
});
