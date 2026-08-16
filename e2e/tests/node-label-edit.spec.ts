/**
 * Node-label interaction regression.
 *
 * The device-node header label doubles as the node's drag surface: the
 * display-state button is deliberately NOT `nodrag`, so press-and-move over
 * it must drag the node, while a double-click (or Enter/Space on the
 * focused button) swaps in a `nodrag` input for inline renaming. The keymap's
 * rename-selection command (F2 by default) opens editing only for the
 * uniquely selected PLUGIN node through GRAPH_RENAME_SELECTED_EVENT
 * (file-explorer convention; the plugin-only gate lives in
 * useGraphCommands.renameSelectionCore). Long labels must never widen the
 * node; the display button truncates and exposes the full value via
 * title/accessible name instead.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page, Locator } from "@playwright/test";

const LONG_LABEL = "Extremely Long Renamed Device Input Label That Must Overflow The Header";

const inputNode = (page: import("@playwright/test").Page) =>
  page.locator(".react-flow__node", { hasText: /device input/i }).first();
const renameButton = (page: import("@playwright/test").Page) =>
  page.getByRole("button", { name: "rename Device Input", exact: true });
const labelInput = (page: import("@playwright/test").Page) => page.getByLabel("node label");

/** Boot with a single-plugin preset so the plugin-only F2 rename has a target. */
async function bootWithPlugin(page: Page) {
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
        path: "C:\\VST3\\ReaEQ.vst3",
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
  }, { preset });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
  await page.waitForTimeout(250);
  await page.locator('button[title="Reset Zoom to 100%"]').click();
  await expect(page.locator('[data-tour="canvas-drop"]')).toHaveAttribute("data-zoom-tier", "edit");
}

const pluginNode = (page: import("@playwright/test").Page) =>
  page.locator('.react-flow__node[data-id="preset-plugin-a"]');

/** Waits out the load-time fitView so bounding-box comparisons start settled. */
async function stableBox(locator: Locator) {
  const page = locator.page();
  await page.waitForTimeout(350);
  let previous: Awaited<ReturnType<Locator["boundingBox"]>> = null;
  let stableSamples = 0;
  for (let attempt = 0; attempt < 60; attempt += 1) {
    await page.waitForTimeout(50);
    const current = await locator.boundingBox();
    if (
      previous &&
      current &&
      Math.abs(current.x - previous.x) < 0.5 &&
      Math.abs(current.y - previous.y) < 0.5 &&
      Math.abs(current.width - previous.width) < 0.5 &&
      Math.abs(current.height - previous.height) < 0.5
    ) {
      stableSamples += 1;
      if (stableSamples >= 3) return current;
    } else {
      stableSamples = 0;
    }
    previous = current;
  }
  throw new Error("bounding box did not settle");
}

test("pressing and moving over the displayed label drags the node", async ({ page }) => {
  const button = renameButton(page);
  await button.waitFor({ state: "visible" });
  await expect(button).toHaveText("Device Input");
  const node = inputNode(page);

  const before = await stableBox(node);
  // fitView has settled, so the label box can be read directly.
  const start = (await button.boundingBox())!;

  const dx = 90;
  const dy = 70;
  await page.mouse.move(start.x + start.width / 2, start.y + start.height / 2);
  await page.mouse.down();
  await expect(node).toHaveClass(/selected/);
  expect(
    await node.evaluate((element) => getComputedStyle(element).backfaceVisibility),
    "a moved selection needs WebView compositor isolation to avoid stale paint trails",
  ).toBe("hidden");
  await page.mouse.move(start.x + start.width / 2 + dx, start.y + start.height / 2 + dy, { steps: 12 });
  await page.mouse.up();

  const after = await stableBox(node);
  const movedX = after.x - before.x;
  const movedY = after.y - before.y;

  // The node follows the pointer; comparing screen deltas is zoom-independent.
  expect(Math.hypot(movedX, movedY), "drag from the label must move the node").toBeGreaterThan(50);
  expect(Math.abs(movedX - dx)).toBeLessThanOrEqual(12);
  expect(Math.abs(movedY - dy)).toBeLessThanOrEqual(12);

  // The gesture ends in display mode, not editing.
  await expect(button).toBeVisible();
  await expect(labelInput(page)).toHaveCount(0);
});

test("double-click opens the rename input and Escape restores the label", async ({ page }) => {
  const button = renameButton(page);
  await button.waitFor({ state: "visible" });
  const input = labelInput(page);

  await button.dblclick();
  await expect(input).toBeVisible();
  await expect(input).toHaveValue("Device Input");

  await input.press("Escape");
  await expect(input).toHaveCount(0);
  await expect(button).toBeVisible();
  await expect(button).toHaveAccessibleName("rename Device Input");
});

test("F2 on a uniquely selected plugin commits a long label without widening the node", async ({ page }) => {
  await bootWithPlugin(page);
  const node = pluginNode(page);
  await node.waitFor({ state: "visible" });
  const header = node.locator(".node-header");
  await expect(node.getByRole("button", { name: "rename ReaEQ", exact: true })).toHaveText("ReaEQ");

  // Select exactly one plugin via its body, not the label button, so focus
  // stays off the button and F2 must come through the keymap's
  // rename-selection command.
  await node.click({ position: { x: 40, y: 80 } });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(1);

  const nodeBefore = await stableBox(node);
  const headerBefore = await stableBox(header);

  await page.keyboard.press("F2");
  const input = labelInput(page);
  await expect(input).toBeVisible();
  await expect(input).toHaveValue("ReaEQ");
  await input.fill(LONG_LABEL);
  await input.press("Enter");
  await expect(input).toHaveCount(0);

  // The full value stays reachable on the display button, verbatim.
  const display = page.getByRole("button", { name: `rename ${LONG_LABEL}`, exact: true });
  await expect(display).toBeVisible();
  await expect(display).toHaveAccessibleName(`rename ${LONG_LABEL}`);
  await expect(display).toHaveAttribute("title", `${LONG_LABEL} - double-click to rename`);

  // ...but neither the node nor its header may grow to fit it.
  const nodeAfter = (await node.boundingBox())!;
  const headerAfter = (await header.boundingBox())!;
  expect(Math.abs(nodeAfter.width - nodeBefore.width)).toBeLessThanOrEqual(1);
  expect(Math.abs(headerAfter.width - headerBefore.width)).toBeLessThanOrEqual(1);

  // And the visible text is genuinely overflow-clipped, not wrapped or shrunk.
  const clipping = await display.evaluate((el) => {
    const style = getComputedStyle(el);
    return {
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
      overflowX: style.overflowX,
      whiteSpace: style.whiteSpace,
      textOverflow: style.textOverflow,
    };
  });
  expect(clipping.scrollWidth).toBeGreaterThan(clipping.clientWidth);
  expect(clipping.overflowX).toBe("hidden");
  expect(clipping.whiteSpace).toBe("nowrap");
  expect(clipping.textOverflow).toBe("ellipsis");
});
