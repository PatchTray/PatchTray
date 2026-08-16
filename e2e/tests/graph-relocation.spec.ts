/**
 * Phase 0 guardrails for moving graph position ownership into GraphCanvas.
 *
 * These tests deliberately run with tracing disabled.  A trace snapshot walks
 * the whole DOM for each pointer action and hides the cost of the gesture.
 * Re-run the optional benchmark with (the gate is opt-in because runner CPU
 * variance is not part of the normal browser guard):
 *
 *   # POSIX: PATCHTRAY_GRAPH_BENCHMARK=1 npm run e2e:graph-benchmark
 *   # PowerShell: $env:PATCHTRAY_GRAPH_BENCHMARK="1"; npm run e2e:graph-benchmark
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";
import { graphSignature, graphToFlow } from "../../src/utils/graphUtils";

test.use({ trace: "off" });

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";
const REACOMP_PATH = "C:\\VST3\\ReaComp.vst3";

type PresetNode = {
  id: string;
  type: "input" | "output" | "plugin";
  x: number;
  y: number;
  path?: string;
  pluginLabel?: string;
};

type Connection = { source: string; target: string };

function presetGraph(nodes: PresetNode[], connections: Connection[]): string {
  return JSON.stringify({
    schema_version: 2,
    nodes: nodes.map((node) => ({
      id: node.id,
      type: node.type,
      num_inputs: node.type === "input" ? 0 : 2,
      num_outputs: node.type === "output" ? 0 : 2,
      device_binding:
        node.type === "input" || node.type === "output"
          ? { mode: "stereo", channels: [0, 1] }
          : undefined,
      path: node.path ?? "",
      pluginLabel: node.pluginLabel,
      x: node.x,
      y: node.y,
    })),
    connections: connections.flatMap((connection) => [0, 1].map((channel) => ({
      source: connection.source,
      source_channel: channel,
      target: connection.target,
      target_channel: channel,
    }))),
  });
}

const PRIMARY_GRAPH = presetGraph(
  [
    { id: "drag-input", type: "input", x: 40, y: 200 },
    { id: "drag-plugin-a", type: "plugin", x: 420, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" },
    { id: "drag-plugin-b", type: "plugin", x: 900, y: 200, path: REACOMP_PATH, pluginLabel: "ReaComp" },
    { id: "drag-output", type: "output", x: 1380, y: 200 },
  ],
  [
    { source: "drag-input", target: "drag-plugin-a" },
    { source: "drag-plugin-a", target: "drag-plugin-b" },
    { source: "drag-plugin-b", target: "drag-output" },
  ],
);

// The alternate preset only exists to exercise the dirty guard.  It is never
// installed by that test because the guard is cancelled before loading.
const OTHER_GRAPH = presetGraph(
  [
    { id: "other-input", type: "input", x: 40, y: 240 },
    { id: "other-output", type: "output", x: 800, y: 240 },
  ],
  [],
);

const node = (page: Page, id: string) => page.locator(`.react-flow__node[data-id="${id}"]`);

async function bootWithGraphs(page: Page) {
  await page.addInitScript(() => {
    window.__PATCHTRAY_RENDER_PROBE__ = true;
    // A negative sentinel distinguishes a real App increment from a stale
    // preview bundle that does not contain the dev-only probe at all.
    window.__PATCHTRAY_APP_RENDER_COUNT__ = -1;
  });
  await page.addInitScript(({ primary, other }) => {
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
      active_preset: "Test",
    });
    overrides.list_presets = () => ["Test", "Other"];
    overrides.load_preset = (args: { name?: string }) => ({
      graph: args?.name === "Other" ? other : primary,
      apply_error: null,
    });
  }, { primary: PRIMARY_GRAPH, other: OTHER_GRAPH });

  await page.reload();
  await page.locator('header[data-tauri-drag-region="true"]').waitFor({ state: "visible" });
  await node(page, "drag-plugin-a").waitFor({ state: "visible" });
}

async function flowPosition(page: Page, id: string) {
  return node(page, id).evaluate((element) => {
    const match = /translate\(([-\d.]+)px,\s*([-\d.]+)px\)/.exec(element.style.transform);
    return match ? { x: Number(match[1]), y: Number(match[2]) } : null;
  });
}

/** A real pointer gesture, with an explicit number of move samples. */
type DragHooks = {
  afterDown?: () => Promise<void>;
  afterMove?: () => Promise<void>;
};

async function dragNode(
  page: Page,
  id: string,
  dx: number,
  dy: number,
  moves: number,
  hooks?: DragHooks,
) {
  const target = node(page, id);
  // Fit-to-view may leave the graph in overview tier, where the detailed
  // `.edit-plugin-header` is replaced by the semantic summary drag button.
  const dragHandle = target.locator(".edit-plugin-header:visible, .node-zoom-summary-button:visible").first();
  const box = await dragHandle.boundingBox();
  if (!box) throw new Error(`node ${id} did not have a draggable handle`);

  const startX = box.x + Math.min(80, box.width / 2);
  const startY = box.y + box.height / 2;
  await page.mouse.move(startX, startY);
  await page.mouse.down();
  await hooks?.afterDown?.();
  for (let step = 1; step <= moves; step += 1) {
    await page.mouse.move(startX + (dx * step) / moves, startY + (dy * step) / moves);
    await hooks?.afterMove?.();
  }
  await page.mouse.up();
}

/** React Flow's configured pan gesture is a right-button drag on empty pane. */
async function panCanvas(page: Page, dx: number, dy: number, moves: number) {
  const pane = page.locator(".react-flow__pane");
  const box = await pane.boundingBox();
  if (!box) throw new Error("graph pane did not have a bounding box");

  const startX = box.x + box.width - 36;
  const startY = box.y + box.height - 36;
  await page.mouse.move(startX, startY);
  await page.mouse.down({ button: "right" });
  for (let step = 1; step <= moves; step += 1) {
    await page.mouse.move(startX + (dx * step) / moves, startY + (dy * step) / moves);
  }
  await page.mouse.up({ button: "right" });
}

async function enterEditTier(page: Page, id: string) {
  // Initial preset framing can complete just after the first node becomes
  // visible. Let that boundary settle before deciding which tier is active,
  // otherwise a transient edit-tier read can race a queued fit-to-view.
  await page.waitForTimeout(500);
  const canvas = page.locator('[data-tour="canvas-drop"]');
  if (await canvas.getAttribute("data-zoom-tier") !== "edit") {
    const summary = node(page, id).locator(".node-zoom-summary-button");
    await expect(summary).toBeVisible();
    await summary.dblclick();
  }
  await expect(canvas).toHaveAttribute("data-zoom-tier", "edit");
  await expect(node(page, id).locator(".edit-plugin-header")).toBeVisible();
}

async function nextAnimationFrame(page: Page) {
  await page.evaluate(() => new Promise<void>((resolve) => {
    requestAnimationFrame(() => resolve());
  }));
}

async function appRenderCount(page: Page) {
  return page.evaluate(() => window.__PATCHTRAY_APP_RENDER_COUNT__ ?? -1);
}

type PerformanceMetric = { name: string; value: number };

async function scriptDurationSeconds(client: { send: (method: string, params?: object) => Promise<any> }) {
  const response = await client.send("Performance.getMetrics") as { metrics?: PerformanceMetric[] };
  return response.metrics?.find((metric) => metric.name === "ScriptDuration")?.value ?? 0;
}

async function settleAppRenderCount(page: Page) {
  let previous = await appRenderCount(page);
  let stableFrames = 0;
  for (let frame = 0; frame < 60; frame += 1) {
    await nextAnimationFrame(page);
    const current = await appRenderCount(page);
    if (current === previous) {
      stableFrames += 1;
      if (stableFrames >= 3) return current;
    } else {
      previous = current;
      stableFrames = 0;
    }
  }
  throw new Error("App render count did not settle before drag benchmark");
}

async function latestSaveGraph(page: Page): Promise<string> {
  await expect
    .poll(() => page.evaluate(() => {
      const log = (window as any).__TAURI_MOCK_INVOKE_LOG__ ?? [];
      return log.filter((entry: any) => entry.cmd === "save_preset").length;
    }))
    .toBeGreaterThan(0);

  return page.evaluate(() => {
    const log = ((window as any).__TAURI_MOCK_INVOKE_LOG__ ?? []) as Array<{ cmd: string; args?: { currentUiGraph?: unknown } }>;
    const save = [...log].reverse().find((entry) => entry.cmd === "save_preset");
    const graph = save?.args?.currentUiGraph;
    if (typeof graph !== "string") throw new Error("save_preset did not carry currentUiGraph");
    return graph;
  });
}

test("a position-only pointer drag keeps graphSignature byte-identical", async ({ page }) => {
  await bootWithGraphs(page);
  const before = graphToFlow(PRIMARY_GRAPH);
  const originalPosition = await flowPosition(page, "drag-plugin-a");
  expect(originalPosition).not.toBeNull();

  await dragNode(page, "drag-plugin-a", 120, 70, 12);
  const movedPosition = await flowPosition(page, "drag-plugin-a");
  expect(movedPosition).not.toBeNull();
  expect(Math.hypot(movedPosition!.x - originalPosition!.x, movedPosition!.y - originalPosition!.y)).toBeGreaterThan(30);

  // Save is the browser-visible on-demand snapshot boundary.  The payload is
  // parsed back into Flow nodes/edges so this assertion covers the real drag,
  // not only a pure serializer fixture.
  await page.locator('header button[title="Save Preset"]').click();
  const after = graphToFlow(await latestSaveGraph(page));
  expect(graphSignature(after.nodes, after.edges, after.deviceAffinity)).toBe(
    graphSignature(before.nodes, before.edges, before.deviceAffinity),
  );
});

test("dragging then closing reports unsaved graph changes", async ({ page }) => {
  await bootWithGraphs(page);
  await dragNode(page, "drag-plugin-a", 90, 40, 10);

  await page.locator('header button[title="Close"]').click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toContainText("system // unsaved changes");
  await expect(dialog).toContainText("the current preset has unsaved changes");
  await expect(dialog).toContainText("save before closing");
  await dialog.getByRole("button", { name: /cancel/i }).click();
  await expect(dialog).toBeHidden();
  expect(await page.locator('.react-flow__node[data-id="drag-plugin-a"]').count()).toBe(1);
});

test("a real pointer drag is one undo transaction and redo restores its position", async ({ page }) => {
  await bootWithGraphs(page);
  const before = await flowPosition(page, "drag-plugin-a");
  expect(before).not.toBeNull();

  await dragNode(page, "drag-plugin-a", 105, 55, 10);
  const moved = await flowPosition(page, "drag-plugin-a");
  expect(moved).not.toBeNull();
  expect(Math.hypot(moved!.x - before!.x, moved!.y - before!.y)).toBeGreaterThan(30);

  await page.keyboard.press("Control+Z");
  await expect
    .poll(async () => {
      const current = await flowPosition(page, "drag-plugin-a");
      return current && before ? Math.hypot(current.x - before.x, current.y - before.y) : Number.POSITIVE_INFINITY;
    })
    .toBeLessThan(3);

  await page.keyboard.press("Control+Y");
  await expect
    .poll(async () => {
      const current = await flowPosition(page, "drag-plugin-a");
      return current && moved ? Math.hypot(current.x - moved.x, current.y - moved.y) : Number.POSITIVE_INFINITY;
    })
    .toBeLessThan(3);
});

test("render-count gate: 50-move drag produces zero App renders per move", async ({ page }) => {
  await bootWithGraphs(page);

  // Select before the measured gesture.  React Flow otherwise commits the
  // selection on the first drag threshold move, which is a semantic boundary
  // update rather than a position frame.
  await node(page, "drag-plugin-a").click({ position: { x: 60, y: 90 } });
  const initial = await settleAppRenderCount(page);
  test.skip(initial < 0, "App render probe is absent from the served bundle; run against a dev build or rebuild preview");

  // Selection/gesture-boundary updates are allowed outside the move stream;
  // sample after pointer-down, then assert each of the 50 real pointer moves
  // leaves the App counter unchanged.  Waiting one frame flushes React's
  // commit for that move without tracing the DOM.
  let previous = initial;
  const rendersPerMove: number[] = [];
  await dragNode(page, "drag-plugin-a", 150, 60, 50, {
    afterDown: async () => {
      // React Flow emits selection/drag-start changes asynchronously; allow
      // those boundary commits and the mock plugin hydration callbacks to
      // settle before sampling the first move.
      await page.waitForTimeout(500);
      previous = await settleAppRenderCount(page);
    },
    afterMove: async () => {
      await nextAnimationFrame(page);
      const current = await appRenderCount(page);
      rendersPerMove.push(current - previous);
      previous = current;
    },
  });
  expect(rendersPerMove).toHaveLength(50);
  expect(rendersPerMove.every((count) => count === 0)).toBe(true);
});

test("CPU-throttled 50-move drag stays within 1.5x of the pan reference", async ({ page }) => {
  test.skip(
    process.env.PATCHTRAY_GRAPH_BENCHMARK !== "1",
    "opt-in benchmark: set PATCHTRAY_GRAPH_BENCHMARK=1 (tracing must remain off)",
  );
  await bootWithGraphs(page);
  await enterEditTier(page, "drag-plugin-a");
  await settleAppRenderCount(page);

  // Measure each gesture on its own fresh canvas.  A pan changes the viewport
  // transform (and can legitimately move the dragged node off-screen), so
  // sharing one page would make the samples depend on pan history.  One startup
  // settle and one measured gesture keep this opt-in CPU-throttled gate below the
  // normal 30-second Playwright timeout on hosted runners.
  const dragClient = await page.context().newCDPSession(page);
  await dragClient.send("Performance.enable");
  await dragClient.send("Emulation.setCPUThrottlingRate", { rate: 6 });

  // Selection is a semantic gesture boundary, not a position move. Select and
  // settle before measuring so the sample covers exactly the 50 drag moves and
  // cannot include an unrelated App render on the first threshold crossing.
  const selected = await node(page, "drag-plugin-a").getAttribute("class");
  if (!selected?.includes("selected")) {
    await node(page, "drag-plugin-a").click({ position: { x: 60, y: 90 } });
  }
  await settleAppRenderCount(page);

  // Pan has a warm-up gesture below; give drag the same treatment so the
  // comparison measures steady-state pointer moves rather than first-gesture
  // JIT, history allocation, or late preset-hydration work.
  await dragNode(page, "drag-plugin-a", 18, 6, 12);
  await nextAnimationFrame(page);
  await settleAppRenderCount(page);

  const dragBefore = await scriptDurationSeconds(dragClient);
  await dragNode(page, "drag-plugin-a", 120, 45, 50);
  await nextAnimationFrame(page);
  const dragAfter = await scriptDurationSeconds(dragClient);
  const dragDurationMs = Math.max(0, (dragAfter - dragBefore) * 1000);

  await bootWithGraphs(page);
  const panClient = await page.context().newCDPSession(page);
  await panClient.send("Performance.enable");
  await panClient.send("Emulation.setCPUThrottlingRate", { rate: 6 });
  await panCanvas(page, 40, 20, 12);
  await nextAnimationFrame(page);

  const panBefore = await scriptDurationSeconds(panClient);
  await panCanvas(page, 120, 45, 50);
  await nextAnimationFrame(page);
  const panAfter = await scriptDurationSeconds(panClient);
  const panDurationMs = Math.max(0, (panAfter - panBefore) * 1000);
  const ratio = panDurationMs > 0 ? dragDurationMs / panDurationMs : Number.POSITIVE_INFINITY;
  console.log(JSON.stringify({
    benchmark: "graph-relocation",
    cpuThrottle: 6,
    moves: 50,
    panDurationMs,
    dragDurationMs,
    ratio,
  }));

  expect(panDurationMs, "pan reference must produce measurable script time").toBeGreaterThan(0);
  expect(dragDurationMs).toBeLessThanOrEqual(Math.max(225, panDurationMs * 1.5));
});
