/**
 * Semantic graph zoom accessibility.
 *
 * The graph remains useful as an overview at the React Flow minimum zoom, but
 * the card's tiny inline controls are not a usable interaction surface there.
 * At that scale each edit card is replaced by a separately measured overview
 * card with its own ports. Selecting one supplies a readable screen-space
 * inspector without requiring the user to zoom back into edit mode.
 *
 * This file owns its preset boot helper so it can run independently of the
 * larger shortcut suites (and avoids coupling to their currently changing
 * fixtures).
 */

import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";
import {
  getLatestMockPluginParamRequestToken,
  getMockInvokeLog,
} from "../mocks/tauri-ipc";
import type { Locator, Page } from "@playwright/test";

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
      id: "preset-plugin-a",
      type: "plugin",
      num_inputs: 2,
      num_outputs: 2,
      path: REAEQ_PATH,
      pluginLabel: "Archetype Gojira Extended Suite",
      x: 440,
      y: 200,
    },
    {
      id: "preset-output",
      type: "output",
      num_inputs: 2,
      num_outputs: 0,
      device_binding: { mode: "stereo", channels: [0, 1] },
      path: "",
      x: 900,
      y: 200,
    },
  ],
  connections: [
    { source: "preset-input", target: "preset-plugin-a" },
    { source: "preset-plugin-a", target: "preset-output" },
    // An unrelated route lets the overview focus treatment prove that it dims
    // visual noise without hiding the selected node's signal path.
    { source: "preset-input", target: "preset-output" },
  ],
});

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
  await page.locator('.react-flow__node[data-id="preset-plugin-a"]').waitFor({ state: "visible" });
}

const canvas = (page: Page) => page.locator('[data-tour="canvas-drop"]');
const pluginNode = (page: Page) => page.locator('.react-flow__node[data-id="preset-plugin-a"]');
const pluginSummary = (page: Page) => pluginNode(page).locator("[data-node-summary]");
const pluginPrimary = (page: Page) => pluginSummary(page).locator("[data-semantic-node-primary]");
const viewport = (page: Page) => page.locator(".react-flow__viewport");

function overviewKnob(isHydrated: boolean) {
  return {
    id: 41,
    title: "overview gain",
    shortTitle: "gain",
    units: "dB",
    defaultValueNormalized: 0.5,
    currentValueNormalized: 0.5,
    stepCount: 0,
    unitId: 0,
    unitName: "dB",
    flags: 0,
    widgetType: "Knob",
    taper: "Linear",
    discreteOptions: [],
    currentValuePlain: "0.0",
    isModulated: false,
    modDepth: 0,
    isCurated: true,
    isHydrated,
  };
}

async function viewportScale(page: Page): Promise<number | null> {
  return viewport(page).evaluate((el) => {
    const match = /scale\(([-\d.]+)\)/.exec((el as HTMLElement).style.transform);
    return match ? Number(match[1]) : null;
  });
}

async function readScale(page: Page): Promise<number> {
  return (await viewportScale(page)) ?? -1;
}

/** Wait for the initial preset fit; this keeps zoom-tier assertions deterministic. */
async function settleViewport(page: Page) {
  await viewport(page).waitFor({ state: "visible" });
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeGreaterThan(0);
  await page.waitForTimeout(350);
}

async function resetZoom(page: Page) {
  await page.locator('button[title="Reset Zoom to 100%"]').click();
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(1, 3);
  await expect(canvas(page)).toHaveAttribute("data-zoom-tier", "edit");
}

/** Drive the viewport strictly below the 50% semantic-overview boundary. */
async function zoomToOverview(page: Page) {
  await resetZoom(page);
  const zoomOut = page.locator('button[title="Zoom Out"]');
  for (let attempt = 0; attempt < 20; attempt += 1) {
    if (await readScale(page) < 0.5) return;
    const previousScale = await readScale(page);
    const expectedScale = Math.max(0.25, previousScale - 0.03);
    await zoomOut.click();
    await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(expectedScale, 3);
  }
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeLessThan(0.5);
}

async function zoomToMinimum(page: Page) {
  await resetZoom(page);
  const zoomOut = page.locator('button[title="Zoom Out"]');
  for (let attempt = 0; attempt < 30; attempt += 1) {
    const previousScale = await readScale(page);
    if (previousScale <= 0.251) break;
    const expectedScale = Math.max(0.25, previousScale - 0.03);
    await zoomOut.click();
    await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(expectedScale, 3);
  }
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeLessThanOrEqual(0.251);
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeGreaterThanOrEqual(0.249);
}

const detailState = (details: Locator) => details.evaluateAll((elements) => elements.map((element) => {
  const html = element as HTMLElement & { inert?: boolean };
  const style = getComputedStyle(element);
  return {
    ariaHidden: element.getAttribute("aria-hidden"),
    hidden: html.hidden || element.hasAttribute("hidden") || style.display === "none",
    inert: html.inert === true || element.hasAttribute("inert"),
  };
}));

test("overview zoom redraws readable measured cards with unobstructed ports", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await zoomToOverview(page);

  await expect(canvas(page)).toHaveAttribute("data-zoom-tier", "overview");

  const summaries = page.locator("[data-node-summary]");
  const details = page.locator("[data-node-detail]");
  await expect(summaries).toHaveCount(3);
  await expect(details).toHaveCount(0);
  await expect(pluginSummary(page)).toBeVisible();
  await expect(pluginSummary(page)).toContainText("Archetype Gojira Extended Suite");

  const summaryText = await summaries.evaluateAll((elements) =>
    elements.map((element) => (element.textContent ?? "").trim()),
  );
  expect(summaryText.every((text) => text.length > 0), "every overview node needs a readable summary").toBe(true);

  const scale = await readScale(page);
  const metrics = await summaries.evaluateAll((elements) => elements.map((element) => {
    const card = element as HTMLElement;
    const cardRect = card.getBoundingClientRect();
    const cardStyle = getComputedStyle(card);
    const button = card.querySelector("[data-semantic-node-primary]") as HTMLElement;
    const header = card.querySelector("[data-semantic-node-header]") as HTMLElement;
    const body = card.querySelector("[data-semantic-node-body]") as HTMLElement;
    const footer = card.querySelector(".semantic-node-footer") as HTMLElement;
    const title = card.querySelector(".node-zoom-summary-title") as HTMLElement;
    const meta = card.querySelector(".node-zoom-summary-meta") as HTMLElement;
    const textBlocks = Array.from(card.querySelectorAll(
      ".node-zoom-summary-title, .node-zoom-summary-meta, .node-zoom-summary-binding",
    )) as HTMLElement[];
    const handles = Array.from(
      card.querySelectorAll(".semantic-node-footer .semantic-node-port"),
    ) as HTMLElement[];

    return {
      kind: card.dataset.nodeKind,
      actualCard: card.matches(".node-card.semantic-node-card") && card.hasAttribute("data-overview-node"),
      nestedCardCount: card.querySelectorAll(".node-card").length,
      layoutWidth: card.offsetWidth,
      layoutHeight: card.offsetHeight,
      physicalWidth: cardRect.width,
      physicalHeight: cardRect.height,
      backgroundColor: cardStyle.backgroundColor,
      backgroundImage: cardStyle.backgroundImage,
      titleFontSize: Number.parseFloat(getComputedStyle(title).fontSize),
      metaFontSize: Number.parseFloat(getComputedStyle(meta).fontSize),
      titleWhiteSpace: getComputedStyle(title).whiteSpace,
      titleTextOverflow: getComputedStyle(title).textOverflow,
      textFits: textBlocks.every((block) => {
        const style = getComputedStyle(block);
        return block.scrollWidth <= block.clientWidth + 1 && style.overflowX !== "hidden";
      }),
      targetWidth: button.getBoundingClientRect().width,
      targetHeight: button.getBoundingClientRect().height,
      sectionAlignment: [header, body, footer].map((section) => {
        const style = getComputedStyle(section);
        return {
          alignItems: style.alignItems,
          justifyContent: style.justifyContent,
        };
      }),
      edgePaddingTop: Number.parseFloat(getComputedStyle(header).paddingTop),
      edgePaddingBottom: Number.parseFloat(getComputedStyle(footer).paddingBottom),
      handles: handles.map((handle) => {
        const rect = handle.getBoundingClientRect();
        const style = getComputedStyle(handle);
        return {
          footerChild: handle.parentElement === footer,
          isTarget: handle.classList.contains("target"),
          isSource: handle.classList.contains("source"),
          width: rect.width,
          height: rect.height,
          visible: style.visibility !== "hidden" && Number.parseFloat(style.opacity) > 0.9,
          aboveSurface: Number.parseInt(style.zIndex, 10) >= 2,
          footerCenterOffset: Math.abs(
            (rect.top + rect.height / 2) -
            (footer.getBoundingClientRect().top + footer.getBoundingClientRect().height / 2),
          ),
          crossesLeftEdge: rect.left < cardRect.left && rect.right > cardRect.left,
          crossesRightEdge: rect.left < cardRect.right && rect.right > cardRect.right,
        };
      }),
    };
  }));

  expect(metrics.every((metric) => metric.actualCard)).toBe(true);
  expect(metrics.every((metric) => metric.nestedCardCount === 0), "overview cards need exactly one border surface").toBe(true);
  expect(metrics.every((metric) => metric.layoutWidth === 360), "all overview node kinds share a readable width").toBe(true);
  expect(metrics.every((metric) => metric.layoutHeight >= 184 && metric.layoutHeight < 300)).toBe(true);
  expect(metrics.every((metric) => Math.abs(metric.physicalWidth - 360 * scale) < 2)).toBe(true);
  expect(metrics.every((metric) => metric.physicalHeight >= 44)).toBe(true);
  expect(metrics.every((metric) => metric.backgroundImage === "none")).toBe(true);
  expect(metrics.every((metric) => metric.backgroundColor === "rgb(15, 14, 18)")).toBe(true);
  expect(metrics.every((metric) => metric.titleFontSize * scale >= 12)).toBe(true);
  expect(metrics.every((metric) => metric.metaFontSize * scale >= 10)).toBe(true);
  expect(metrics.every((metric) => metric.titleWhiteSpace === "normal" && metric.titleTextOverflow !== "ellipsis")).toBe(true);
  expect(metrics.every((metric) => metric.textFits), "overview text must wrap inside the card instead of clipping").toBe(true);
  expect(metrics.every((metric) => metric.targetWidth >= 44 && metric.targetHeight >= 44)).toBe(true);
  expect(metrics.every((metric) => (
    metric.sectionAlignment.every((alignment) => alignment.alignItems === "center") &&
    metric.sectionAlignment[0].justifyContent === "flex-start" &&
    metric.sectionAlignment.slice(1).every((alignment) => alignment.justifyContent === "center")
  )), "headers must be left aligned while every section remains vertically centered").toBe(true);
  expect(metrics.every((metric) => metric.edgePaddingTop === metric.edgePaddingBottom), "overview cards need balanced outer padding").toBe(true);

  const byKind = Object.fromEntries(metrics.map((metric) => [metric.kind, metric]));
  expect(byKind.input.handles).toHaveLength(1);
  expect(byKind.plugin.handles).toHaveLength(2);
  expect(byKind.output.handles).toHaveLength(1);
  expect(metrics.flatMap((metric) => metric.handles).every((handle) => (
    handle.footerChild && handle.footerCenterOffset < 1 && handle.width >= 7 &&
    handle.height >= 7 && handle.visible && handle.aboveSurface
  )), "overview audio ports must be centered within the footer and above the card surface").toBe(true);
  expect(byKind.input.handles.every((handle) => handle.isSource && handle.crossesRightEdge)).toBe(true);
  expect(byKind.plugin.handles.some((handle) => handle.isTarget && handle.crossesLeftEdge)).toBe(true);
  expect(byKind.plugin.handles.some((handle) => handle.isSource && handle.crossesRightEdge)).toBe(true);
  expect(byKind.output.handles.every((handle) => handle.isTarget && handle.crossesLeftEdge)).toBe(true);
});

test("overview footers reuse live edit-mode device meters and compact plugin controls", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await resetZoom(page);

  const editMeterVisual = await page.locator(
    '.react-flow__node[data-id="preset-input"] [data-node-detail] [data-io-meters="input"]',
  ).evaluate((meter) => {
    const row = meter.firstElementChild as HTMLElement;
    const label = row.children[0] as HTMLElement;
    const track = row.children[1] as HTMLElement;
    const level = track.firstElementChild as HTMLElement;
    return {
      labelFontSize: Number.parseFloat(getComputedStyle(label).fontSize),
      trackHeight: track.getBoundingClientRect().height,
      trackColor: getComputedStyle(track).backgroundColor,
      levelColor: getComputedStyle(level).backgroundColor,
    };
  });
  const editNodeTitleSize = await page.locator(
    '.react-flow__node[data-id="preset-plugin-a"] [data-node-detail] [data-node-primary-focus]',
  ).evaluate((title) => Number.parseFloat(getComputedStyle(title).fontSize));
  const editHeaderControlVisual = await page.locator(
    '.react-flow__node[data-id="preset-plugin-a"] [data-node-detail] .node-header button[title="bypass"]',
  ).evaluate((control) => {
    const style = getComputedStyle(control);
    return {
      backgroundColor: style.backgroundColor,
      borderTopWidth: style.borderTopWidth,
      fontFamily: style.fontFamily,
      fontSize: Number.parseFloat(style.fontSize),
      letterSpacing: Number.parseFloat(style.letterSpacing),
    };
  });
  expect(editNodeTitleSize).toBe(14);
  expect(editHeaderControlVisual.fontSize).toBe(13);
  expect(editMeterVisual.labelFontSize).toBe(11);

  await zoomToOverview(page);

  await expect(page.locator(".node-zoom-summary-hint")).toHaveCount(0);

  const inputMeter = page.locator('.react-flow__node[data-id="preset-input"] [data-semantic-node-meter="input"]');
  const outputMeter = page.locator('.react-flow__node[data-id="preset-output"] [data-semantic-node-meter="output"]');
  await expect(inputMeter).toBeVisible();
  await expect(outputMeter).toBeVisible();
  await expect(inputMeter.locator('[data-io-meters="input"] > div')).toHaveCount(2);
  await expect(outputMeter.locator('[data-io-meters="output"] > div')).toHaveCount(2);

  const overviewScale = await readScale(page);
  const overviewMeterVisual = await inputMeter.locator('[data-io-meters="input"]').evaluate((meter) => {
    const row = meter.firstElementChild as HTMLElement;
    const label = row.children[0] as HTMLElement;
    const track = row.children[1] as HTMLElement;
    const level = track.firstElementChild as HTMLElement;
    return {
      labelFontSize: Number.parseFloat(getComputedStyle(label).fontSize),
      trackHeight: track.getBoundingClientRect().height,
      trackColor: getComputedStyle(track).backgroundColor,
      levelColor: getComputedStyle(level).backgroundColor,
    };
  });
  expect(overviewMeterVisual.labelFontSize * overviewScale).toBeCloseTo(editMeterVisual.labelFontSize, 0);
  expect(overviewMeterVisual.trackHeight).toBeCloseTo(editMeterVisual.trackHeight, 0);
  expect(overviewMeterVisual.trackColor).toBe(editMeterVisual.trackColor);
  expect(overviewMeterVisual.levelColor).toBe(editMeterVisual.levelColor);

  const inputLevel = inputMeter.locator('[data-io-meter-channel="0"]');
  const outputLevel = outputMeter.locator('[data-io-meter-channel="0"]');
  await expect(inputMeter.locator("[data-io-meter-readout]")).toHaveCount(0);
  await expect(outputMeter.locator("[data-io-meter-readout]")).toHaveCount(0);

  await emitMockEvent(page, "io-meter-update", {
    kind: 18,
    code: 0,
    message: JSON.stringify({
      generation: 7,
      inputs: [{ channel: 0, peak: 0.25, rms: 0.1, clipped: false }],
      outputs: [{ channel: 0, peak: 0.5, rms: 0.2, clipped: true }],
    }),
  });

  await expect(inputLevel).toHaveAttribute("data-peak", "0.2500");
  await expect(outputLevel).toHaveAttribute("data-peak", "0.5000");
  await expect(outputMeter.locator('[data-clipped="true"]')).toHaveCount(1);
  expect(await inputLevel.evaluate((element) => Number.parseFloat((element as HTMLElement).style.width))).toBeCloseTo(50, 1);
  expect(await outputLevel.evaluate((element) => Number.parseFloat((element as HTMLElement).style.width))).toBeCloseTo(Math.sqrt(0.5) * 100, 1);

  const actions = pluginSummary(page).locator("[data-semantic-node-action]");
  await expect(actions).toHaveCount(4);
  await expect(actions).toHaveText(["[ b ]", "[ m ]", "[ g ]", "[ x ]"]);

  const bypass = pluginSummary(page).locator('[data-semantic-node-action="bypass"]');
  const mute = pluginSummary(page).locator('[data-semantic-node-action="mute"]');
  const gui = pluginSummary(page).locator('[data-semantic-node-action="gui"]');
  const close = pluginSummary(page).locator('[data-semantic-node-action="close"]');
  const overviewActionVisuals = await actions.evaluateAll((controls) => controls.map((control) => {
    const style = getComputedStyle(control);
    return {
      backgroundColor: style.backgroundColor,
      borderTopWidth: style.borderTopWidth,
      fontFamily: style.fontFamily,
      fontSize: Number.parseFloat(style.fontSize),
      letterSpacing: Number.parseFloat(style.letterSpacing),
    };
  }));
  expect(overviewActionVisuals.every((visual) => visual.backgroundColor === editHeaderControlVisual.backgroundColor)).toBe(true);
  expect(overviewActionVisuals.every((visual) => visual.borderTopWidth === editHeaderControlVisual.borderTopWidth)).toBe(true);
  expect(overviewActionVisuals.every((visual) => visual.fontFamily === editHeaderControlVisual.fontFamily)).toBe(true);
  expect(overviewActionVisuals[0].fontSize * overviewScale).toBeGreaterThanOrEqual(8);
  expect(overviewActionVisuals[0].letterSpacing / overviewActionVisuals[0].fontSize).toBeCloseTo(
    editHeaderControlVisual.letterSpacing / editHeaderControlVisual.fontSize,
    2,
  );
  await expect(bypass).toHaveAttribute("title", "Bypass");
  await expect(mute).toHaveAttribute("title", "Mute");
  await expect(gui).toHaveAttribute("title", "Open GUI");
  await expect(close).toHaveAttribute("title", "Close plugin");

  await expect(bypass).toHaveAttribute("aria-pressed", "false");
  await bypass.click();
  await expect(bypass).toHaveAttribute("aria-pressed", "true");
  await expect(bypass).toHaveAttribute("title", "Disable bypass");
  await expect(pluginSummary(page).locator(".semantic-status-text")).toHaveText("bypassed");
  await expect(page.locator("[data-node-inspector]")).toHaveCount(0);

  await mute.click();
  await expect(mute).toHaveAttribute("aria-pressed", "true");
  await expect(pluginSummary(page).locator(".semantic-status-text")).toHaveText("muted");
});

test("graph navigation reaches and holds the new 25 percent zoom floor", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await zoomToMinimum(page);

  await expect(canvas(page)).toHaveAttribute("data-zoom-tier", "overview");
  await expect(page.locator('[title="Reset Zoom to 100%"]')).toHaveAccessibleName(/current zoom 25 percent/i);
  await expect(page.locator("[data-overview-node]")).toHaveCount(3);

  const floor = await readScale(page);
  await page.locator('button[title="Zoom Out"]').click();
  await page.waitForTimeout(100);
  expect(await readScale(page)).toBeCloseTo(floor, 4);
});

test("semantic overview starts below 50 percent after linear three-point zoom steps", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await resetZoom(page);

  const zoomOut = page.locator('button[title="Zoom Out"]');
  let expectedScale = 1;
  for (let click = 0; click < 16; click += 1) {
    expectedScale -= 0.03;
    await zoomOut.click();
    await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(expectedScale, 3);
  }

  expect(expectedScale).toBeGreaterThan(0.5);
  expect(expectedScale).toBeLessThan(0.52);
  await expect(canvas(page)).toHaveAttribute("data-zoom-tier", "edit");

  expectedScale -= 0.03;
  await zoomOut.click();
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(expectedScale, 3);
  expect(expectedScale).toBeLessThan(0.5);
  await expect(canvas(page)).toHaveAttribute("data-zoom-tier", "overview");
});

test("mouse-wheel zoom uses the same cursor-centered three-point step", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await resetZoom(page);

  const pane = page.locator(".react-flow__pane");
  await pane.hover({ position: { x: 300, y: 180 } });
  await page.mouse.wheel(0, -100);
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(1.03, 3);

  await page.mouse.wheel(0, 100);
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(1, 3);
});

test("sustained wheel zoom accelerates and resets to precision after a pause", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await resetZoom(page);

  const pane = page.locator(".react-flow__pane");
  await pane.hover({ position: { x: 300, y: 180 } });
  await pane.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    for (let step = 0; step < 4; step += 1) {
      element.dispatchEvent(new WheelEvent("wheel", {
        bubbles: true,
        cancelable: true,
        clientX: rect.left + 300,
        clientY: rect.top + 180,
        deltaY: -100,
      }));
    }
  });
  // Sustained input ramps 3% + 5% + 7% + 9%.
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(1.24, 3);

  await page.waitForTimeout(400);
  await page.mouse.wheel(0, 100);
  // A pause resets the next movement to the precise 3% step.
  await expect.poll(() => readScale(page), { timeout: 5000 }).toBeCloseTo(1.21, 3);
});

test("selecting an overview summary opens a readable inspector with one action row", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await zoomToOverview(page);

  const summary = pluginSummary(page);
  await expect(summary).toBeVisible();
  await pluginPrimary(page).click();

  const inspector = page.locator('[data-node-inspector][data-node-id="preset-plugin-a"]');
  await expect(inspector).toBeVisible();
  const summaryButton = pluginPrimary(page);
  await expect(summaryButton).toHaveAttribute("aria-expanded", "true");
  await expect(summaryButton).toHaveAttribute("aria-controls", "semantic-node-inspector-preset-plugin-a");
  await expect(page.locator("[data-graph-inspector-status]")).toContainText("Archetype Gojira Extended Suite inspector open");
  await expect(inspector.locator("[data-inspector-connection-count]")).toHaveText("2");

  const inspectorTypography = await inspector.evaluate((element) => {
    const title = element.querySelector("h2") as HTMLElement;
    const parameterLabelProbe = document.createElement("span");
    parameterLabelProbe.className = "param-control-label";
    element.appendChild(parameterLabelProbe);
    const parameterLabelSize = Number.parseFloat(getComputedStyle(parameterLabelProbe).fontSize);
    parameterLabelProbe.remove();
    return {
      titleSize: Number.parseFloat(getComputedStyle(title).fontSize),
      parameterLabelSize,
    };
  });
  expect(inspectorTypography).toEqual({ titleSize: 13, parameterLabelSize: 12 });

  const inspectorTitle = inspector.locator("h2");
  await inspectorTitle.dblclick();
  const inspectorTitleInput = inspector.getByLabel("inspector node label");
  await expect(inspectorTitleInput).toHaveValue("Archetype Gojira Extended Suite");
  await inspectorTitleInput.fill("MiXeD Inspector Title");
  await inspectorTitleInput.press("Enter");
  await expect(inspectorTitleInput).toHaveCount(0);
  await expect(inspector.locator("h2")).toHaveText("MiXeD Inspector Title");
  await expect(pluginSummary(page).locator(".node-zoom-summary-title")).toHaveText("MiXeD Inspector Title");

  const routeStyles = await page.locator(".react-flow__edge").evaluateAll((elements) => elements.map((element) => {
    const path = element.querySelector(".react-flow__edge-path") as SVGPathElement | null;
    if (!path) return null;
    const style = getComputedStyle(path);
    return {
      opacity: Number.parseFloat(style.opacity),
      strokeWidth: Number.parseFloat(style.strokeWidth),
    };
  }).filter((style): style is { opacity: number; strokeWidth: number } => style !== null));
  expect(routeStyles.filter((style) => style.opacity < 0.3)).toHaveLength(1);
  expect(routeStyles.filter((style) => style.opacity > 0.9 && style.strokeWidth >= 3.5)).toHaveLength(2);

  const inspectorMetrics = await inspector.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const style = getComputedStyle(element);
    return {
      // Screen-space surfaces should not be shrunk by the graph viewport.
      physicalToLayoutWidth: rect.width / Math.max(1, (element as HTMLElement).offsetWidth),
      physicalToLayoutHeight: rect.height / Math.max(1, (element as HTMLElement).offsetHeight),
      fontSize: Number.parseFloat(style.fontSize),
    };
  });
  expect(inspectorMetrics.physicalToLayoutWidth).toBeGreaterThan(0.85);
  expect(inspectorMetrics.physicalToLayoutHeight).toBeGreaterThan(0.85);
  expect(inspectorMetrics.fontSize).toBeGreaterThanOrEqual(10);

  const inspectorButtons = inspector.locator("button");
  await expect(inspectorButtons).not.toHaveCount(0);
  const names = await inspectorButtons.evaluateAll((buttons) => buttons.map((button) => {
    const aria = button.getAttribute("aria-label");
    const title = button.getAttribute("title");
    return (aria || title || button.textContent || "").trim();
  }));
  expect(names.every((name) => name.length > 0), "inspector actions need accessible names").toBe(true);

  const actionRow = inspector.locator("[data-inspector-actions]");
  const actionButtons = actionRow.locator("button");
  await expect(actionButtons).toHaveText(["[ bypass ]", "[ mute ]", "[ gui ]", "[ delete ]"]);
  await actionButtons.nth(0).click();
  await actionButtons.nth(1).click();
  await expect(actionButtons).toHaveText(["[ bypassed ]", "[ muted ]", "[ gui ]", "[ delete ]"]);
  const actionLayout = await actionRow.evaluate((element) => {
    const buttons = Array.from(element.querySelectorAll("button"));
    const rects = buttons.map((button) => button.getBoundingClientRect());
    return {
      fits: element.scrollWidth <= element.clientWidth,
      flexWrap: getComputedStyle(element).flexWrap,
      centerSpread: Math.max(...rects.map((rect) => rect.top + rect.height / 2))
        - Math.min(...rects.map((rect) => rect.top + rect.height / 2)),
    };
  });
  expect(actionLayout).toEqual({ fits: true, flexWrap: "nowrap", centerSpread: 0 });
});

test("overview inspector surfaces targeted hydration failure and retries the partial parameter", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await zoomToOverview(page);
  await pluginPrimary(page).click();

  const inspector = page.locator('[data-node-inspector][data-node-id="preset-plugin-a"]');
  await expect(inspector).toBeVisible();
  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: overview e2e",
  });
  await expect.poll(() =>
    getLatestMockPluginParamRequestToken(page, "preset-plugin-a")
  ).not.toBeNull();
  const requestToken = await getLatestMockPluginParamRequestToken(page, "preset-plugin-a");
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin-a",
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
      node_id: "preset-plugin-a",
      ...PARAM_IDENTITY,
      params: [overviewKnob(false)],
    }),
  });

  const targetedRequestCount = async () => {
    const log = await getMockInvokeLog(page);
    return log.filter((entry) =>
      entry.cmd === "get_plugin_params" &&
      entry.args?.nodeId === "preset-plugin-a" &&
      JSON.stringify(entry.args?.hydrateParamIds) === "[41]"
    ).length;
  };
  await expect(inspector.locator('[data-param-slot-status="loading"]')).toBeVisible();
  await expect.poll(targetedRequestCount).toBe(1);

  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin-a",
      ...PARAM_IDENTITY,
      status: "error",
      phase: "enrichment",
      scope: "enrichment",
      failed_param_ids: [41],
      error: "targeted hydration failed",
    }),
  });

  const unavailable = inspector.locator('[data-param-slot-status="unavailable"]');
  await expect(unavailable).toContainText("parameter unavailable");
  await unavailable.getByRole("button", { name: "retry loading overview gain in inspector" }).click();
  await expect(inspector.locator('[data-param-slot-status="loading"]')).toBeVisible();
  await expect.poll(targetedRequestCount).toBe(2);

  // A user move after the snapshot owns the live value; the later metadata
  // seed must not restore the snapshot's stale 0.5.
  const slider = inspector.getByRole("slider", { name: "overview gain" });
  await slider.press("End");
  await expect(slider).toHaveAttribute("aria-valuenow", "1");

  await emitMockEvent(page, "plugin-param-metadata", {
    kind: 24,
    code: 0,
    message: JSON.stringify({
      schema_version: 1,
      node_id: "preset-plugin-a",
      ...PARAM_IDENTITY,
      patches: [{
        id: 41,
        widgetType: "Knob",
        taper: "Linear",
        discreteOptions: [],
        isHydrated: true,
        valueSeed: { normalized: 0.5, plain: "0.0" },
      }],
    }),
  });
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "preset-plugin-a",
      ...PARAM_IDENTITY,
      request_token: requestToken,
      status: "settled",
      phase: "enrichment",
      settled_param_ids: [41],
      unknown_param_ids: [],
      failed_param_ids: [],
    }),
  });
  await expect(inspector.locator('[data-param-slot-status]')).toHaveCount(0);
  await expect(slider).toHaveAttribute("aria-valuenow", "1");
});

test("returning to 50% or above restores inline detail semantics and clears stale inspector state", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await zoomToOverview(page);

  await pluginPrimary(page).click();
  const inspector = page.locator('[data-node-inspector][data-node-id="preset-plugin-a"]');
  await expect(inspector).toBeVisible();

  await resetZoom(page);
  await expect(canvas(page)).not.toHaveAttribute("data-zoom-tier", "overview");

  const details = page.locator("[data-node-detail]");
  const states = await detailState(details);
  expect(states.length).toBeGreaterThan(0);
  expect(states.every((state) => !state.hidden && !state.inert && state.ariaHidden !== "true"),
    "edit zoom must restore full detail to the accessibility tree",
  ).toBe(true);

  // A pane click clears selection; the overview inspector must not linger once
  // the graph is back in its normal edit surface.
  const pane = page.locator(".react-flow__pane");
  await pane.click({ position: { x: 30, y: 30 } });
  await expect(inspector).toBeHidden();
  await expect(pluginNode(page).locator("[data-node-detail]")).toBeVisible();
});

test("closing the overview inspector restores focus without reopening it", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await zoomToOverview(page);

  const summary = pluginSummary(page);
  await pluginPrimary(page).click();

  const inspector = page.locator('[data-node-inspector][data-node-id="preset-plugin-a"]');
  await expect(inspector).toBeVisible();
  await inspector.getByRole("button", { name: "close selected node inspector" }).click();

  await expect(inspector).toBeHidden();
  await expect(pluginPrimary(page)).toBeFocused();
  await expect(pluginPrimary(page)).toHaveAttribute("aria-expanded", "false");
  await page.waitForTimeout(100);
  await expect(inspector).toBeHidden();
});

test("multi-selection does not claim that multiple overview inspectors are expanded", async ({ page }) => {
  await bootWithPreset(page);
  await settleViewport(page);
  await resetZoom(page);

  await pluginNode(page).click({ position: { x: 80, y: 100 } });
  await page.locator('.react-flow__node[data-id="preset-input"]').click({
    position: { x: 70, y: 80 },
    modifiers: ["Control"],
  });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(2);

  await zoomToOverview(page);
  await expect(page.locator('[data-node-summary] button[aria-expanded="true"]')).toHaveCount(0);
  await expect(page.locator("[data-node-inspector]")).toHaveCount(0);
});
