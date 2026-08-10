import { expect, test, emitMockEvent } from "../fixtures/browser.fixture";
import {
  getLatestMockPluginParamRequestToken,
  getMockInvokeLog,
} from "../mocks/tauri-ipc";
import type { Locator, Page } from "@playwright/test";

const PARAM_IDENTITY = {
  plugin_generation: "9007199254741101",
  catalog_revision: 1,
} as const;
const REPLACEMENT_PARAM_IDENTITY = {
  plugin_generation: "9007199254741102",
  catalog_revision: 1,
} as const;

const preset = JSON.stringify({
  schema_version: 3,
  nodes: [
    { id: "input", type: "input", num_inputs: 0, num_outputs: 2, x: 20, y: 100, device_binding: { mode: "stereo", channels: [0, 1] } },
    { id: "plugin", type: "plugin", path: "C:\\VST3\\ReaEQ.vst3", pluginLabel: "ReaEQ", num_inputs: 2, num_outputs: 2, x: 430, y: 100 },
    { id: "output", type: "output", num_inputs: 2, num_outputs: 0, x: 900, y: 100, device_binding: { mode: "stereo", channels: [0, 1] } },
    {
      id: "midi",
      type: "midi_input",
      label: "Performance Keys",
      x: 60,
      y: 500,
      midi_binding: { identifier: "saved-exact-id", name: "Controller", protocol: "midi1" },
    },
  ],
  connections: [
    { kind: "audio", source: "input", source_channel: 0, target: "plugin", target_channel: 0 },
    { kind: "audio", source: "input", source_channel: 1, target: "plugin", target_channel: 1 },
    { kind: "audio", source: "plugin", source_channel: 0, target: "output", target_channel: 0 },
    { kind: "audio", source: "plugin", source_channel: 1, target: "output", target_channel: 1 },
    { kind: "midi", source: "midi", target: "plugin", filter: { channels: [1, 16] } },
  ],
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript(({ preset }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_settings = () => ({
      schema_version: 2,
      audio_device: null,
      preferences: { ui_scale: 100, start_with_windows: false, minimize_to_system_tray: true, hardware_acceleration: true },
      plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
      setup: { completed: true, skipped: false },
      tutorial: { completed: true, skipped: false, current_step: 0 },
      active_preset: "MIDI Test",
    });
    overrides.list_presets = () => ["MIDI Test"];
    overrides.load_preset = () => ({ graph: preset, apply_error: null });
    overrides.list_midi_inputs = () => ({
      revision: 4,
      inputs: [
        { identifier: "different-id", name: "Controller", protocol: "midi1", available: true },
        { identifier: "saved-exact-id", name: "Controller", protocol: "midi1", available: false },
      ],
    });
  }, { preset });
  await page.reload();
  await page.locator('.react-flow__node[data-id="midi"]').waitFor({ state: "visible" });
});

async function resetZoomToEdit(page: Page) {
  const canvas = page.locator('[data-tour="canvas-drop"]');
  const resetZoom = page.locator('button[title="Reset Zoom to 100%"]');
  await resetZoom.click();
  await expect(resetZoom).toHaveAccessibleName(/current zoom 100 percent/i);
  await expect(canvas).toHaveAttribute("data-zoom-tier", "edit");
}

async function zoomToOverview(page: Page) {
  const canvas = page.locator('[data-tour="canvas-drop"]');
  if (await canvas.getAttribute("data-zoom-tier") === "overview") return;

  await resetZoomToEdit(page);
  const zoomOut = page.locator('button[title="Zoom Out"]');
  for (let attempt = 0; attempt < 20; attempt += 1) {
    if (await canvas.getAttribute("data-zoom-tier") === "overview") break;
    await zoomOut.click();
    await page.waitForTimeout(220);
  }
  await expect(canvas).toHaveAttribute("data-zoom-tier", "overview");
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

async function emitPluginCapabilities(
  page: Page,
  identity: { plugin_generation: string; catalog_revision: number } = PARAM_IDENTITY,
  previousRequestToken?: string,
): Promise<string> {
  if (!await getLatestMockPluginParamRequestToken(page, "plugin")) {
    await emitMockEvent(page, "engine-event", {
      kind: 2,
      code: 0,
      message: "audio session transaction applied: MIDI routing e2e",
    });
  }
  await expect.poll(() =>
    getLatestMockPluginParamRequestToken(page, "plugin")
  ).not.toBeNull();
  if (previousRequestToken) {
    await expect.poll(() =>
      getLatestMockPluginParamRequestToken(page, "plugin")
    ).not.toBe(previousRequestToken);
  }
  const requestToken = await getLatestMockPluginParamRequestToken(page, "plugin");
  if (!requestToken) throw new Error("plugin catalog request token was not recorded");

  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "plugin",
      ...identity,
      request_token: requestToken,
      status: "discovering",
      phase: "catalog",
    }),
  });
  await emitMockEvent(page, "engine-event", {
    kind: 22,
    code: 0,
    message: JSON.stringify({
      node_id: "plugin",
      ...identity,
      accepts_midi: true,
      produces_midi: false,
    }),
  });
  return requestToken;
}

test("exact identity, status/activity text, capability port, and MIDI edge treatment", async ({ page }) => {
  const midi = page.locator('.react-flow__node[data-id="midi"]');
  await expect(midi.getByText("[ missing ]")).toBeVisible();
  await expect(midi.locator("select")).toHaveValue("saved-exact-id");
  const plugin = page.locator('.react-flow__node[data-id="plugin"]');
  await expect(plugin.locator('[data-handleid="in-midi"]')).toHaveCount(0);
  await emitPluginCapabilities(page);
  await expect(plugin.locator('[data-handleid="in-midi"] [data-midi-port-visual]')).toBeVisible();
  await expect(page.getByText("MIDI · ch 1,16")).toBeVisible();

  await resetZoomToEdit(page);
  const midiPortVisual = plugin.locator('[data-edit-plugin-midi-port] [data-midi-port-visual]');
  const midiEdgePath = page.locator(
    '.react-flow__edge[data-id="preset-midi-edge-4"] .react-flow__edge-path',
  );
  await expect(midiPortVisual).toBeVisible();
  await expect(midiEdgePath).toHaveCount(1);
  await expect.poll(async () => {
    const endpoint = await edgeEndpoint(midiEdgePath, "end");
    const portLeftTip = await midiPortVisual.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return { x: rect.left, y: rect.top + rect.height / 2 };
    });
    return Math.max(Math.abs(endpoint.x - portLeftTip.x), Math.abs(endpoint.y - portLeftTip.y));
  }).toBeLessThan(1);

  const midiTargetHandle = plugin.locator('[data-handleid="in-midi"]');
  const visualBox = (await midiPortVisual.boundingBox())!;
  await page.mouse.move(visualBox.x + visualBox.width / 2, visualBox.y + visualBox.height / 2);
  await page.mouse.down();
  await page.mouse.move(visualBox.x - 40, visualBox.y + 100, { steps: 8 });
  const connectionPath = page.locator(".react-flow__connection-path");
  await expect(connectionPath).toBeVisible();
  await expect(midiTargetHandle).toHaveCSS("width", "0px");
  await expect.poll(async () => {
    const start = await edgeEndpoint(connectionPath, "start");
    const portLeftTip = await midiPortVisual.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return { x: rect.left, y: rect.top + rect.height / 2 };
    });
    return Math.max(Math.abs(start.x - portLeftTip.x), Math.abs(start.y - portLeftTip.y));
  }).toBeLessThan(1);
  await page.mouse.up();

  await emitMockEvent(page, "engine-event", {
    kind: 20,
    code: 0,
    message: JSON.stringify({ identifier: "saved-exact-id", node_id: "midi", state: "connected" }),
  });
  await emitMockEvent(page, "engine-event", {
    kind: 21,
    code: 0,
    message: JSON.stringify({ identifier: "saved-exact-id", recent_message_count: 7, last_event_age_ms: 3, overflow_delta: 2 }),
  });
  await expect(midi.getByText("[ connected ]")).toBeVisible();
  // Messages just landed, so the receive lamp latches on; overflow is only
  // rendered because this payload actually dropped messages.
  await expect(midi.locator('[data-midi-activity="receiving"]')).toBeVisible();
  await expect(midi.getByText("dropped 2 messages")).toBeVisible();

  // The lamp is a latch, not a level: with no further activity events it
  // releases on its own and the card reads idle again.
  await expect(midi.locator('[data-midi-activity="idle"]')).toBeVisible();
  await expect(midi.getByText("dropped 2 messages")).toBeVisible();
});

test("plugin invalidation clears stale MIDI capabilities before replacement discovery", async ({ page }) => {
  await resetZoomToEdit(page);
  const plugin = page.locator('.react-flow__node[data-id="plugin"]');
  const midiPort = plugin.locator('[data-edit-plugin-midi-port] [data-midi-port-visual]');
  await expect(midiPort).toHaveCount(0);

  const initialRequestToken = await emitPluginCapabilities(page);
  await expect(midiPort).toBeVisible();

  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "plugin",
      ...PARAM_IDENTITY,
      status: "invalidated",
    }),
  });
  await expect(midiPort).toHaveCount(0);

  // A capability result for the replacement reconciles the pending state.
  await emitPluginCapabilities(page, REPLACEMENT_PARAM_IDENTITY, initialRequestToken);
  await expect(midiPort).toBeVisible();
});

test("MIDI edge channel dialog traps focus, owns shortcuts, closes on Escape, and restores focus", async ({ page }) => {
  await emitPluginCapabilities(page);
  await resetZoomToEdit(page);

  const midi = page.locator('.react-flow__node[data-id="midi"]');
  const panicButton = midi.getByRole("button", { name: "[ panic ]" });

  // Select a copyable node so Control+D would have an observable background
  // effect if the modal did not own keyboard input. Keep a persistent control
  // focused before opening the edge context menu as the restoration target.
  await midi.click({ position: { x: 100, y: 120 } });
  await panicButton.focus();
  await expect(panicButton).toBeFocused();

  const midiEdge = page.locator(
    '.react-flow__edge[data-id="preset-midi-edge-4"] .react-flow__edge-path',
  );
  // Dispatch directly to the path: React Flow's visible label can overlap the
  // curve and legitimately intercept a coordinate-based Playwright click.
  await midiEdge.dispatchEvent("contextmenu", { button: 2 });
  await page.getByRole("button", { name: "configure midi channels" }).click();

  const dialog = page.getByRole("dialog", { name: "midi route channels" });
  await expect(dialog).toBeVisible();
  const allChannels = dialog.getByRole("checkbox", { name: "all channels" });
  const apply = dialog.getByRole("button", { name: "apply" });
  await expect(allChannels).toBeFocused();

  // The first and last controls wrap in both directions.
  await page.keyboard.press("Shift+Tab");
  await expect(apply).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(allChannels).toBeFocused();

  const midiCount = await page.locator('[data-node-kind="midi_input"]').count();
  await page.keyboard.press("Control+D");
  await expect(page.locator('[data-node-kind="midi_input"]')).toHaveCount(midiCount);

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(panicButton).toBeFocused();
});

test("the receive lamp stays lit through a stream that reports an unchanging per-poll delta", async ({ page }) => {
  const midi = page.locator('.react-flow__node[data-id="midi"]');
  await emitMockEvent(page, "engine-event", {
    kind: 20,
    code: 0,
    message: JSON.stringify({ identifier: "saved-exact-id", node_id: "midi", state: "connected" }),
  });

  // Sustained play at a steady rate reports the same `recent_message_count`
  // on every 33 ms publish. Deduping on that field alone would coalesce the
  // whole stream into "no change" and let the latch expire mid-performance,
  // so the cumulative total is what has to keep the lamp alive here.
  for (let poll = 0; poll < 8; poll += 1) {
    await emitMockEvent(page, "engine-event", {
      kind: 21,
      code: 0,
      message: JSON.stringify({
        identifier: "saved-exact-id",
        recent_message_count: 1,
        message_count: poll + 1,
        last_event_age_ms: 2,
      }),
    });
    await page.waitForTimeout(33);
  }
  await expect(midi.locator('[data-midi-activity="receiving"]')).toBeVisible();

  // No overflow in any of those payloads, so the alert line never appears.
  await expect(midi.getByText(/dropped/)).toHaveCount(0);

  // And the latch still releases once the stream stops.
  await expect(midi.locator('[data-midi-activity="idle"]')).toBeVisible({ timeout: 3000 });
});

test("MIDI out port centers on the card edge, tracks its label, and anchors the edge at its right tip", async ({ page }) => {
  await emitPluginCapabilities(page);
  await resetZoomToEdit(page);

  const card = page.locator('.react-flow__node[data-id="midi"] .node-card');
  const outHandle = card.locator("[data-midi-output-port]");
  const outVisual = outHandle.locator("[data-midi-port-visual]");
  await expect(outVisual).toBeVisible();
  await expect(outHandle).toHaveCSS("width", "0px");

  const alignment = await card.evaluate((element) => {
    const cardRect = element.getBoundingClientRect();
    const label = element.querySelector("[data-midi-output-label]") as HTMLElement;
    const visual = element.querySelector("[data-midi-output-port] [data-midi-port-visual]") as HTMLElement;
    const labelRect = label.getBoundingClientRect();
    const visualRect = visual.getBoundingClientRect();
    return {
      centerOffsetX: Math.abs((visualRect.left + visualRect.width / 2) - cardRect.right),
      centerOffsetY: Math.abs(
        (visualRect.top + visualRect.height / 2) - (labelRect.top + labelRect.height / 2),
      ),
    };
  });
  expect(alignment.centerOffsetX).toBeLessThan(1);
  expect(alignment.centerOffsetY).toBeLessThan(1);

  const midiEdgePath = page.locator(
    '.react-flow__edge[data-id="preset-midi-edge-4"] .react-flow__edge-path',
  );
  await expect(midiEdgePath).toHaveCount(1);
  await expect.poll(async () => {
    const start = await edgeEndpoint(midiEdgePath, "start");
    const portRightTip = await outVisual.evaluate((element) => {
      const rect = element.getBoundingClientRect();
      return { x: rect.right, y: rect.top + rect.height / 2 };
    });
    return Math.max(Math.abs(start.x - portRightTip.x), Math.abs(start.y - portRightTip.y));
  }).toBeLessThan(1);
});

test("semantic plugin MIDI input stays centered on the body left edge", async ({ page }) => {
  await emitPluginCapabilities(page);
  await zoomToOverview(page);

  const card = page.locator('.react-flow__node[data-id="plugin"] [data-node-summary]');
  const midiInput = card.locator("[data-semantic-midi-port]");
  await expect(midiInput).toBeVisible();

  const alignment = await card.evaluate((element) => {
    const cardRect = element.getBoundingClientRect();
    const body = element.querySelector("[data-semantic-node-body]") as HTMLElement;
    const midi = element.querySelector("[data-semantic-midi-port]") as HTMLElement;
    const midiVisual = midi.querySelector("[data-midi-port-visual]") as HTMLElement;
    const bodyRect = body.getBoundingClientRect();
    const midiRect = midiVisual.getBoundingClientRect();
    const midiStyle = getComputedStyle(midiVisual);
    return {
      bodyChild: midi.parentElement === body,
      backgroundColor: midiStyle.backgroundColor,
      borderColor: midiStyle.borderTopColor,
      horizontalOffset: Math.abs((midiRect.left + midiRect.width / 2) - cardRect.left),
      verticalOffset: Math.abs(
        (midiRect.top + midiRect.height / 2) - (bodyRect.top + bodyRect.height / 2),
      ),
    };
  });

  expect(alignment.bodyChild).toBe(true);
  expect(alignment.backgroundColor).toBe("rgb(15, 14, 18)");
  expect(alignment.borderColor).toBe("rgb(255, 159, 67)");
  expect(alignment.horizontalOffset).toBeLessThan(1);
  expect(alignment.verticalOffset).toBeLessThan(1);
});

test("MIDI node duplicate, undo/redo, and source panic use the shared graph actions", async ({ page }) => {
  const midi = page.locator('[data-node-kind="midi_input"]');
  // Select through the activity text, below the native <select>; clicking the
  // source row can open its dropdown instead of selecting the React Flow node.
  await midi.first().click({ position: { x: 100, y: 120 } });
  await page.keyboard.press("Control+D");
  await expect(midi).toHaveCount(2);
  await page.keyboard.press("Control+Z");
  await expect(midi).toHaveCount(1);
  await page.keyboard.press("Control+Shift+Z");
  await expect(midi).toHaveCount(2);

  await midi.last().getByRole("button", { name: "[ panic ]" }).click();
  const log = await getMockInvokeLog(page);
  expect(log.some((entry) => entry.cmd === "midi_panic" && entry.args?.target?.identifier === "saved-exact-id")).toBe(true);
});
