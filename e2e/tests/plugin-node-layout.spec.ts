import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";
import { getLatestMockPluginParamRequestToken } from "../mocks/tauri-ipc";
import type { Locator, Page } from "@playwright/test";

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";
const PARAM_IDENTITY = {
  plugin_generation: "9007199254741201",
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
      pageCount: 22,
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

async function bootWithPreset(page: Page, applyError: Record<string, unknown> | null = null) {
  await page.addInitScript(({ preset, applyError }) => {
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
    overrides.load_preset = () => ({ graph: preset, apply_error: applyError });
  }, { preset: PRESET, applyError });

  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
  await page.locator('.react-flow__node[data-id="preset-plugin"]').waitFor({ state: "visible" });
  await page.waitForTimeout(250);
  await page.locator('button[title="Reset Zoom to 100%"]').click();
  await expect.poll(async () => page.locator(".react-flow__viewport").evaluate((element) => {
    const match = /scale\(([-\d.]+)\)/.exec((element as HTMLElement).style.transform);
    return match ? Number(match[1]) : 0;
  })).toBeCloseTo(1, 3);
  await expect(page.locator('[data-tour="canvas-drop"]')).toHaveAttribute("data-zoom-tier", "edit");
}

async function edgeEndpoint(path: Locator, end: "start" | "end") {
  return path.evaluate((element, endpoint) => {
    const edgePath = element as SVGPathElement;
    const localPoint = edgePath.getPointAtLength(endpoint === "start" ? 0 : edgePath.getTotalLength());
    const matrix = edgePath.getScreenCTM();
    if (!matrix) throw new Error("edge path has no screen transform");
    const screenPoint = new DOMPoint(localPoint.x, localPoint.y).matrixTransform(matrix);
    return { x: screenPoint.x, y: screenPoint.y };
  }, end);
}

async function emitPluginCapabilities(page: Page) {
  if (!await getLatestMockPluginParamRequestToken(page, "preset-plugin")) {
    await emitMockEvent(page, "engine-event", {
      kind: 2,
      code: 0,
      message: "audio session transaction applied: plugin layout e2e",
    });
  }
  await expect.poll(() =>
    getLatestMockPluginParamRequestToken(page, "preset-plugin")
  ).not.toBeNull();
  const requestToken = await getLatestMockPluginParamRequestToken(page, "preset-plugin");
  if (!requestToken) throw new Error("plugin catalog request token was not recorded");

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
  await emitMockEvent(page, "engine-event", {
    kind: 22,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin",
      ...PARAM_IDENTITY,
      accepts_midi: true,
      produces_midi: false,
    }),
  });
}

test("preset apply failure restores routing, marks the plugin, and can retry", async ({ page }) => {
  await bootWithPreset(page, {
    code: "plugin_probe_timeout",
    message: "plugin probe timed out",
    node_id: "preset-plugin",
    path: REAEQ_PATH,
    fingerprint: "mock-fingerprint",
    probe_status: "timeout",
    stage: "instantiation",
    retryable: true,
    quarantined: true,
  });

  const plugin = page.locator('.react-flow__node[data-id="preset-plugin"]');
  await expect(plugin.locator('[data-plugin-load-badge="error"]')).toBeVisible();
  await expect(plugin.locator('[data-plugin-load="error"]')).toBeVisible();
  await expect(page.locator(".react-flow__node")).toHaveCount(3);
  await expect(page.locator(".react-flow__edge")).toHaveCount(2);
  await expect(page.getByRole("alert").filter({
    hasText: "was restored to the canvas, but the unsafe plugin was not activated",
  })).toBeVisible();

  await page.getByRole("button", { name: "[ save ]", exact: true }).click();
  await page.getByRole("button", { name: "[ save anyway ]", exact: true }).click();
  await expect.poll(() => page.evaluate(() => {
    const saves = (window as any).__TAURI_MOCK_INVOKE_LOG__.filter(
      (entry: any) => entry.cmd === "save_preset",
    );
    return saves.at(-1)?.args?.unavailableNodeIds ?? null;
  })).toEqual(["preset-plugin"]);

  await plugin.click({ button: "right" });
  await page.getByRole("button", { name: "enable and retry plugin" }).click();
  await expect(plugin.locator("[data-plugin-load-badge]")).toHaveCount(0);
  await expect(page.locator(".react-flow__node")).toHaveCount(3);
  await expect(page.locator(".react-flow__edge")).toHaveCount(2);
  await expect.poll(() => page.evaluate(() =>
    (window as any).__TAURI_MOCK_INVOKE_LOG__.filter(
      (entry: any) => entry.cmd === "clear_plugin_quarantine" && entry.args?.path === "C:\\VST3\\ReaEQ.vst3",
    ).length,
  )).toBe(1);
});

test("retrying a transient probe error never creates manual quarantine", async ({ page }) => {
  await bootWithPreset(page, {
    code: "plugin_probe_incompatible",
    message: "probe protocol mismatch",
    node_id: "preset-plugin",
    path: REAEQ_PATH,
    fingerprint: "mock-fingerprint",
    probe_status: "protocol_error",
    stage: "decode",
    retryable: true,
    quarantined: false,
  });

  const plugin = page.locator('.react-flow__node[data-id="preset-plugin"]');
  await expect(plugin.locator('[data-plugin-load-badge="error"]')).toBeVisible();
  await expect(page.getByText("reaeq · cockos", { exact: true })).toBeVisible();

  await plugin.click({ button: "right" });
  await page.getByRole("button", { name: "enable and retry plugin" }).click();
  await expect(plugin.locator("[data-plugin-load-badge]")).toHaveCount(0);
  await expect(page.locator(".react-flow__node")).toHaveCount(3);
  await expect(page.locator(".react-flow__edge")).toHaveCount(2);
  expect(await page.evaluate(() =>
    (window as any).__TAURI_MOCK_INVOKE_LOG__
      .filter((entry: any) =>
        entry.cmd === "set_plugin_quarantine" || entry.cmd === "clear_plugin_quarantine")
      .map((entry: any) => entry.cmd),
  )).toEqual([]);
});

test("plugin header stays on one row and edge endpoints meet the footer port centers", async ({ page }) => {
  await bootWithPreset(page);

  await emitPluginCapabilities(page);
  await emitMockEvent(page, "latency-changed", {
    kind: 0,
    code: 106,
    message: JSON.stringify({
      latency_samples: 106,
      plugins: [{ node_id: "preset-plugin", latency_samples: 106 }],
    }),
  });
  const card = page.locator('.react-flow__node[data-id="preset-plugin"] .node-card');
  const detailLayout = card.locator(":scope > [data-edit-plugin-layout]");
  const header = detailLayout.locator(":scope > [data-edit-plugin-header]");
  const footer = card.locator("[data-plugin-footer]");
  const midiInput = card.locator(":scope > [data-edit-plugin-midi-port]");
  const midiVisual = midiInput.locator("[data-midi-port-visual]");
  const midiLabel = card.locator(":scope > [data-edit-plugin-midi-label]");
  const latency = footer.locator("[data-plugin-latency]");
  const outputLabel = footer.locator("[data-plugin-output-label]");
  const inputHandle = footer.locator(":scope > .react-flow__handle-left");
  const outputHandle = footer.locator(":scope > .react-flow__handle-right");
  const configureButton = footer.locator("[data-plugin-configure-button]");
  const ioCardWidths = await Promise.all([
    page.locator('.node-card[data-node-kind="input"]').evaluate((element) => Number.parseFloat(getComputedStyle(element).width)),
    page.locator('.node-card[data-node-kind="output"]').evaluate((element) => Number.parseFloat(getComputedStyle(element).width)),
  ]);

  const headerLayout = await header.evaluate((element) => {
    const headerRect = element.getBoundingClientRect();
    const actionButtons = Array.from(element.querySelectorAll("button")).slice(-4);
    return {
      cardWidth: Number.parseFloat(getComputedStyle(element.closest(".node-card") as HTMLElement).width),
      flexDirection: getComputedStyle(element).flexDirection,
      headerHeight: headerRect.height,
      buttonCenters: actionButtons.map((button) => {
        const rect = button.getBoundingClientRect();
        return rect.top + rect.height / 2;
      }),
    };
  });

  expect(headerLayout.cardWidth).toBeCloseTo(400, 0);
  expect(ioCardWidths).toEqual([280, 280]);
  expect(headerLayout.flexDirection).toBe("row");
  expect(headerLayout.headerHeight).toBeLessThan(50);
  expect(headerLayout.buttonCenters).toHaveLength(4);
  expect(Math.max(...headerLayout.buttonCenters) - Math.min(...headerLayout.buttonCenters)).toBeLessThan(1);

  await expect(midiVisual).toBeVisible();
  await expect(midiLabel).toHaveText("MIDI");
  await expect(latency).toHaveText("106 smp");
  // Legacy migration: the persisted 22-page preset clamps to the five-page
  // layout model — the footer reports 1/5, never the stale 1/22.
  await expect(footer.getByText("1/5", { exact: true })).toBeVisible();
  await expect(footer.getByText("1/22", { exact: true })).toHaveCount(0);
  await expect(configureButton).toHaveText("[ cfg ]");
  const hardenedLayout = await card.evaluate((element) => {
    const cardRect = element.getBoundingClientRect();
    const layout = element.querySelector("[data-edit-plugin-layout]") as HTMLElement;
    const header = layout.querySelector("[data-edit-plugin-header]") as HTMLElement;
    const body = layout.querySelector("[data-edit-plugin-body]") as HTMLElement;
    const footer = layout.querySelector("[data-edit-plugin-footer]") as HTMLElement;
    const midi = element.querySelector("[data-edit-plugin-midi-port]") as HTMLElement;
    const midiVisual = midi.querySelector("[data-midi-port-visual]") as HTMLElement;
    const midiLabel = element.querySelector("[data-edit-plugin-midi-label]") as HTMLElement;
    const midiRect = midiVisual.getBoundingClientRect();
    const midiLabelRect = midiLabel.getBoundingClientRect();
    const latencyRect = (footer.querySelector("[data-plugin-latency]") as HTMLElement).getBoundingClientRect();
    const outputLabelRect = (footer.querySelector("[data-plugin-output-label]") as HTMLElement).getBoundingClientRect();
    return {
      display: getComputedStyle(layout).display,
      orderedSections:
        layout.children[0] === header &&
        layout.children[1] === body &&
        layout.children[2] === footer,
      footerHeight: footer.getBoundingClientRect().height,
      midiIsCardChild: midi.parentElement === element,
      midiCenterOffsetX: Math.abs((midiRect.left + midiRect.width / 2) - cardRect.left),
      midiCenterOffsetY: Math.abs(
        (midiRect.top + midiRect.height / 2) - (cardRect.top + cardRect.height / 2),
      ),
      midiLabelCenterOffsetY: Math.abs(
        (midiLabelRect.top + midiLabelRect.height / 2) - (cardRect.top + cardRect.height / 2),
      ),
      latencyOutputGap: outputLabelRect.left - latencyRect.right,
    };
  });

  expect(hardenedLayout.display).toBe("grid");
  expect(hardenedLayout.orderedSections).toBe(true);
  expect(hardenedLayout.footerHeight).toBeCloseTo(32, 1);
  expect(hardenedLayout.midiIsCardChild).toBe(true);
  expect(hardenedLayout.midiCenterOffsetX).toBeLessThan(1);
  expect(hardenedLayout.midiCenterOffsetY).toBeLessThan(1);
  expect(hardenedLayout.midiLabelCenterOffsetY).toBeLessThan(1);
  expect(hardenedLayout.latencyOutputGap).toBeGreaterThanOrEqual(12);

  const configureAlignment = await footer.evaluate((element) => {
    const footerRect = element.getBoundingClientRect();
    const buttonRect = (element.querySelector("[data-plugin-configure-button]") as HTMLElement).getBoundingClientRect();
    return Math.abs(
      (buttonRect.left + buttonRect.width / 2) - (footerRect.left + footerRect.width / 2),
    );
  });
  expect(configureAlignment).toBeLessThan(1);

  const portLayout = await footer.evaluate((element) => {
    const footerRect = element.getBoundingClientRect();
    const elementCenter = (selector: string) => {
      const rect = (element.querySelector(selector) as HTMLElement).getBoundingClientRect();
      return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    };
    return {
      footerCenterY: footerRect.top + footerRect.height / 2,
      input: elementCenter('[data-plugin-port-visual="left"]'),
      output: elementCenter('[data-plugin-port-visual="right"]'),
    };
  });

  expect(Math.abs(portLayout.input.y - portLayout.footerCenterY)).toBeLessThan(1);
  expect(Math.abs(portLayout.output.y - portLayout.footerCenterY)).toBeLessThan(1);

  const incomingPath = page.locator(
    '.react-flow__edge[aria-label="Edge from preset-input to preset-plugin"] .react-flow__edge-path',
  );
  const outgoingPath = page.locator(
    '.react-flow__edge[aria-label="Edge from preset-plugin to preset-output"] .react-flow__edge-path',
  );
  await expect(incomingPath).toHaveCount(1);
  await expect(outgoingPath).toHaveCount(1);

  const incomingTarget = await edgeEndpoint(incomingPath, "end");
  const outgoingSource = await edgeEndpoint(outgoingPath, "start");
  expect(incomingTarget.x).toBeCloseTo(portLayout.input.x, 1);
  expect(incomingTarget.y).toBeCloseTo(portLayout.input.y, 1);
  expect(outgoingSource.x).toBeCloseTo(portLayout.output.x, 1);
  expect(outgoingSource.y).toBeCloseTo(portLayout.output.y, 1);

  await expect(inputHandle).toBeVisible();
  await expect(outputHandle).toBeVisible();

  await configureButton.click();
  await expect(configureButton).toHaveText("[ done ]");
  await expect(midiLabel).toHaveCount(0);
  await expect(midiVisual).toBeVisible();

  await configureButton.click();
  await expect(configureButton).toHaveText("[ cfg ]");
  await expect(midiLabel).toHaveText("MIDI");
});

test("a legacy 22-page preset renders 1/5, navigation caps at 5/5, and the add-page control disables at the cap", async ({ page }) => {
  await bootWithPreset(page);

  const card = page.locator('.react-flow__node[data-id="preset-plugin"] .node-card');
  const footer = card.locator("[data-plugin-footer]");
  const nextPage = page.getByTitle("Next Page");
  const previousPage = page.getByTitle("Previous Page");
  const configureButton = footer.locator("[data-plugin-configure-button]");

  // Migration clamp: the fixture's over-cap pageCount renders as 1/5 and the
  // legacy total never surfaces.
  await expect(footer.getByText("1/5", { exact: true })).toBeVisible();
  await expect(footer.getByText("1/22", { exact: true })).toHaveCount(0);

  // Next-page navigation must not exceed the clamped five-page layout.
  for (let i = 0; i < 4; i += 1) {
    await nextPage.click();
  }
  await expect(footer.getByText("5/5", { exact: true })).toBeVisible();
  await expect(nextPage).toBeDisabled();

  // A previous/next round-trip stays pinned to the cap.
  await previousPage.click();
  await expect(footer.getByText("4/5", { exact: true })).toBeVisible();
  await nextPage.click();
  await expect(footer.getByText("5/5", { exact: true })).toBeVisible();

  // At 5/5 in configure mode the add-page control stays visible but disabled,
  // explaining the cap instead of hiding it.
  await configureButton.click();
  const addPage = page.getByRole("button", { name: "Add parameter page" });
  await expect(addPage).toBeVisible();
  await expect(addPage).toBeDisabled();
  await expect(addPage).toHaveAttribute("title", "maximum of 5 pages");
  await expect(addPage).toHaveAttribute("aria-disabled", "true");
});
