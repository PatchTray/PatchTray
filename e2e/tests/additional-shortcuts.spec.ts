/**
 * Additional graph keyboard shortcuts: the 21 commands beyond the core
 * edit set (undo/redo/copy/cut/paste/duplicate/delete) already covered by
 * graph-shortcuts.spec.ts.
 *
 * Coverage per command, observable through the browser harness:
 * - select-all (Ctrl+A): every node and edge gets `.selected`.
 * - save-preset (Ctrl+S): seeded selected preset saves through the mock
 *   `save_preset` invoke (captured on __TAURI_MOCK_INVOKE_LOG__) and the
 *   app's completion toast.
 * - fit-view (Ctrl+0) / reset-zoom (Ctrl+Shift+0): the `.react-flow__viewport`
 *   transform — reset lands on scale 1, fit animates away from it.
 * - toggle-bypass (Ctrl+B): uniform across the selection, undoable.
 * - focus-plugin-search (Ctrl+F): the sidebar search input takes focus.
 * - toggle-minimap (Ctrl+M): the minimap mounts/unmounts.
 * - toggle-param-config (Ctrl+E): configure mode toggles for the selection.
 * - toggle-plugin-editor (Ctrl+Shift+E): open/close IPC invokes captured on
 *   the mock invoke log; multi-selection is a silent no-op.
 * - open-settings (Ctrl+,): the settings dialog opens on the preferences tab.
 * - add-device-input/output (Ctrl+Shift+I/O): new I/O nodes appear (the mock
 *   license is Pro, so the entitlement gate passes).
 * - toggle-theme (Ctrl+Shift+D): the `dark` class on <html> flips.
 * - clear-graph (Ctrl+Shift+N): confirm dialog first, graph cleared only on
 *   confirm.
 * - nudge arrows: 10 flow-unit steps, repeat allowed (synthetic repeat
 *   keydowns), one history entry per step, suppressed on focused controls.
 * - rename-selection (F2): inline rename for exactly one selected plugin;
 *   multi-selection and an explicit unbind are inert.
 * - previous/next-param-page (PageUp/PageDown): clamped page navigation,
 *   repeat allowed, suppressed while a knob holds focus.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";
import {
  countMockInvokes,
  emitMockEvent,
  getLatestMockPluginParamRequestToken,
  getMockInvokeLog,
} from "../mocks/tauri-ipc";

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";
const REACOMP_PATH = "C:\\VST3\\ReaComp.vst3";
const PARAM_IDENTITY = {
  plugin_generation: "9007199254740993",
  catalog_revision: 1,
} as const;

type PresetNode = {
  id: string;
  type: "input" | "output" | "plugin";
  x: number;
  y: number;
  path?: string;
  pluginLabel?: string;
};

type PersistedKeybinding = { code?: string; key?: string; mod?: number; shift?: boolean };

function pluginPreset(nodes: PresetNode[], connections: Array<{ source: string; target: string }>): string {
  return JSON.stringify({
    schema_version: 2,
    nodes: nodes.map((node) => ({
      id: node.id,
      type: node.type,
      num_inputs: node.type === "output" ? 2 : 0,
      num_outputs: node.type === "input" ? 2 : 2,
      device_binding:
        node.type === "input" || node.type === "output"
          ? { mode: "stereo", channels: [0, 1] }
          : undefined,
      path: node.path ?? "",
      pluginLabel: node.pluginLabel,
      x: node.x,
      y: node.y,
    })),
    connections: connections.map((connection) => ({
      source: connection.source,
      source_channel: 0,
      target: connection.target,
      target_channel: 0,
    })),
  });
}

async function bootWithPreset(
  page: Page,
  nodes: PresetNode[],
  connections: Array<{ source: string; target: string }>,
  options?: { keybindings?: Record<string, PersistedKeybinding[]>; audioDevice?: unknown },
) {
  await page.addInitScript(({ preset, keybindings, audioDevice }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_settings = () => ({
      $schema: "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
      schema_version: 2,
      audio_device: audioDevice ?? null,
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
  }, { preset: pluginPreset(nodes, connections), keybindings: options?.keybindings ?? {}, audioDevice: options?.audioDevice ?? null });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
}

const BASE_GRAPH: { nodes: PresetNode[]; connections: Array<{ source: string; target: string }> } = {
  nodes: [
    { id: "preset-input", type: "input", x: 40, y: 200 },
    { id: "preset-output", type: "output", x: 1100, y: 200 },
  ],
  connections: [],
};

const singlePluginGraph = () => ({
  nodes: [...BASE_GRAPH.nodes, { id: "preset-plugin-a", type: "plugin" as const, x: 300, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" }],
  connections: [] as Array<{ source: string; target: string }>,
});

const twoPluginGraph = (connections: Array<{ source: string; target: string }> = []) => ({
  nodes: [
    ...BASE_GRAPH.nodes,
    { id: "preset-plugin-a", type: "plugin" as const, x: 300, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" },
    { id: "preset-plugin-b", type: "plugin" as const, x: 700, y: 200, path: REACOMP_PATH, pluginLabel: "ReaComp" },
  ],
  connections,
});

const node = (page: Page, id: string) =>
  page.locator(`.react-flow__node[data-id="${id}"]`);

/** Select a node via its body (not the label button, so focus stays off it). */
async function selectNode(page: Page, id: string) {
  const target = node(page, id);
  await target.waitFor({ state: "visible" });
  await target.click({ position: { x: 60, y: 90 } });
}

/** Flow-coordinate transform of a node (zoom-independent difference checks). */
async function flowPosition(page: Page, id: string) {
  return node(page, id).evaluate((el) => {
    const match = /translate\(([-\d.]+)px,\s*([-\d.]+)px\)/.exec(el.style.transform);
    return match ? { x: Number(match[1]), y: Number(match[2]) } : null;
  });
}

async function roundedFlowPosition(page: Page, id: string) {
  const position = await flowPosition(page, id);
  return position ? { x: Math.round(position.x), y: Math.round(position.y) } : null;
}

/** Number of plugin nodes: total nodes minus the two fixed I/O nodes. */
async function pluginCount(page: Page) {
  const total = await page.locator(".react-flow__node").count();
  return Math.max(0, total - 2);
}

/** Number of device I/O nodes of one kind (data-node-kind lives on the card). */
const ioCount = (page: Page, kind: "input" | "output") =>
  page.locator(`[data-node-kind="${kind}"]`).count();

/** Viewport transform of the React Flow pane. */
async function viewportTransform(page: Page) {
  return page.locator(".react-flow__viewport").evaluate((el) => {
    const match = /translate\(([-\d.]+)px,\s*([-\d.]+)px\)\s*scale\(([-\d.]+)\)/.exec(el.style.transform);
    return match ? { x: Number(match[1]), y: Number(match[2]), scale: Number(match[3]) } : null;
  });
}

/** Waits out the load-time fitView animation (mirrors node-label-edit.stableBox). */
async function settleViewport(page: Page) {
  await page.waitForTimeout(350);
  let previous: Awaited<ReturnType<typeof viewportTransform>> = null;
  let stableSamples = 0;
  for (let attempt = 0; attempt < 60; attempt += 1) {
    await page.waitForTimeout(50);
    const current = await viewportTransform(page);
    if (
      previous &&
      current &&
      Math.abs(previous.x - current.x) < 0.001 &&
      Math.abs(previous.y - current.y) < 0.001 &&
      Math.abs(previous.scale - current.scale) < 0.001
    ) {
      stableSamples += 1;
      if (stableSamples >= 3) return;
    } else {
      stableSamples = 0;
    }
    previous = current;
  }
  throw new Error("viewport did not settle");
}

/**
 * Dispatch `times` synthetic repeat keydowns the way a real held key does:
 * one repeat per task with a short gap. A synchronous burst is dropped by
 * the command guard (runGuarded's busy flag is still set when the next
 * repeat arrives in the same task), so each repeat must complete its
 * microtask round-trip before the next one fires. Browser OS-level repeats
 * never fire in Playwright, so the stream must be simulated.
 */
async function pressRepeat(page: Page, key: string, code: string, times: number) {
  await page.evaluate(
    ({ key, code, times }) => {
      let dispatched = 0;
      const sendNext = () => {
        if (dispatched >= times) return;
        window.dispatchEvent(
          new KeyboardEvent("keydown", { key, code, repeat: true, bubbles: true }),
        );
        dispatched += 1;
        setTimeout(sendNext, 16);
      };
      sendNext();
    },
    { key, code, times },
  );
}

// ─── select-all ─────────────────────────────────────────────────────────────

test("Ctrl+A selects every node and edge", async ({ page }) => {
  const graph = twoPluginGraph([
    { source: "preset-input", target: "preset-plugin-a" },
    { source: "preset-plugin-a", target: "preset-plugin-b" },
  ]);
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await expect(page.locator(".react-flow__edge")).toHaveCount(2);

  await selectNode(page, "preset-plugin-a");
  await page.keyboard.press("Control+A");

  await expect(page.locator(".react-flow__node.selected")).toHaveCount(4);
  await expect(page.locator(".react-flow__edge.selected")).toHaveCount(2);
  const selectedIds = await page.locator(".react-flow__node.selected").evaluateAll((els) =>
    els.map((el) => el.getAttribute("data-id")));
  expect(selectedIds.sort()).toEqual([
    "preset-input",
    "preset-output",
    "preset-plugin-a",
    "preset-plugin-b",
  ]);
});

// ─── fit-view / reset-zoom ──────────────────────────────────────────────────

test("Ctrl+0 fits the graph and Ctrl+Shift+0 resets the viewport zoom", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await settleViewport(page);

  await page.keyboard.press("Control+Shift+0");
  await expect.poll(async () => (await viewportTransform(page))?.scale).toBe(1);

  await page.keyboard.press("Control+0");
  await expect.poll(async () => (await viewportTransform(page))?.scale).toBeLessThan(1);
});

// ─── toggle-bypass ──────────────────────────────────────────────────────────

test("Ctrl+B toggles bypass uniformly across the selection and undoes as one step", async ({ page }) => {
  const graph = twoPluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await selectNode(page, "preset-plugin-a");
  await node(page, "preset-plugin-b").click({ position: { x: 60, y: 90 }, modifiers: ["Control"] });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(2);

  const bypassButton = (id: string, name: "Bypass" | "Unbypass") =>
    node(page, id).getByRole("button", { name, exact: true });

  // Both start active; one Ctrl+B bypasses the whole selection uniformly.
  await page.keyboard.press("Control+B");
  await expect(bypassButton("preset-plugin-a", "Unbypass")).toBeVisible();
  await expect(bypassButton("preset-plugin-b", "Unbypass")).toBeVisible();

  // A second Ctrl+B un-bypasses every selected plugin uniformly again.
  await page.keyboard.press("Control+B");
  await expect(bypassButton("preset-plugin-a", "Bypass")).toBeVisible();
  await expect(bypassButton("preset-plugin-b", "Bypass")).toBeVisible();

  // Bypass again, then undo restores the pre-toggle state.
  await page.keyboard.press("Control+B");
  await expect(bypassButton("preset-plugin-a", "Unbypass")).toBeVisible();
  await page.keyboard.press("Control+Z");
  await expect(bypassButton("preset-plugin-a", "Bypass")).toBeVisible();
  await expect(bypassButton("preset-plugin-b", "Bypass")).toBeVisible();
});

// ─── focus-plugin-search ────────────────────────────────────────────────────

test("Ctrl+F focuses the sidebar plugin search input", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await page.keyboard.press("Control+F");
  const search = page.getByPlaceholder("search...");
  await expect(search).toBeFocused();
  await page.keyboard.type("rea");
  await expect(search).toHaveValue("rea");
});

// ─── toggle-minimap ─────────────────────────────────────────────────────────

test("Ctrl+M toggles the minimap", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await expect(page.locator(".react-flow__minimap")).toHaveCount(0);
  await page.keyboard.press("Control+M");
  await expect(page.locator(".react-flow__minimap")).toBeVisible();
  await page.keyboard.press("Control+M");
  await expect(page.locator(".react-flow__minimap")).toHaveCount(0);
});

// ─── toggle-param-config ────────────────────────────────────────────────────

test("Ctrl+E toggles parameter configuration for the selection", async ({ page }) => {
  const graph = twoPluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await selectNode(page, "preset-plugin-a");
  await node(page, "preset-plugin-b").click({ position: { x: 60, y: 90 }, modifiers: ["Control"] });

  const cfgButton = (id: string, label: "[ cfg ]" | "[ done ]") =>
    node(page, id).getByRole("button", { name: label, exact: true });

  await page.keyboard.press("Control+E");
  await expect(cfgButton("preset-plugin-a", "[ done ]")).toBeVisible();
  await expect(cfgButton("preset-plugin-b", "[ done ]")).toBeVisible();

  await page.keyboard.press("Control+E");
  await expect(cfgButton("preset-plugin-a", "[ cfg ]")).toBeVisible();
  await expect(cfgButton("preset-plugin-b", "[ cfg ]")).toBeVisible();
});

// ─── toggle-plugin-editor ───────────────────────────────────────────────────

test("Ctrl+Shift+E opens and closes the selected plugin editor via IPC; multi-selection is a no-op", async ({ page }) => {
  const graph = twoPluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await selectNode(page, "preset-plugin-a");

  await page.keyboard.press("Control+Shift+E");
  await expect.poll(() => countMockInvokes(page, "open_plugin_editor")).toBe(1);
  const opened = (await getMockInvokeLog(page)).find((entry) => entry.cmd === "open_plugin_editor")!;
  expect(opened.args).toEqual({ nodeId: "preset-plugin-a", pluginName: "ReaEQ" });

  // The engine confirms the editor opened; the node reflects the live state.
  // The message contract is `"plugin editor opened:" + nodeId` (no separator
  // space — useEngineEvents derives the id via substring after that prefix).
  await emitMockEvent(page, "engine-event", {
    kind: 4,
    code: 0,
    message: "plugin editor opened:preset-plugin-a",
  });
  await expect(node(page, "preset-plugin-a").getByRole("button", { name: "Close GUI", exact: true })).toBeVisible();

  // The same shortcut now closes the editor.
  await page.keyboard.press("Control+Shift+E");
  await expect.poll(() => countMockInvokes(page, "close_plugin_editor")).toBe(1);
  const closed = (await getMockInvokeLog(page)).find((entry) => entry.cmd === "close_plugin_editor")!;
  expect(closed.args).toEqual({ nodeId: "preset-plugin-a" });

  await emitMockEvent(page, "engine-event", {
    kind: 4,
    code: 0,
    message: "plugin editor closed:preset-plugin-a",
  });
  await expect(node(page, "preset-plugin-a").getByRole("button", { name: "Open GUI", exact: true })).toBeVisible();

  // Two selected plugins: the command is a silent no-op.
  await node(page, "preset-plugin-b").click({ position: { x: 60, y: 90 }, modifiers: ["Control"] });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(2);
  await page.keyboard.press("Control+Shift+E");
  await expect.poll(() => countMockInvokes(page, "open_plugin_editor")).toBe(1);
  await expect.poll(() => countMockInvokes(page, "close_plugin_editor")).toBe(1);
});

// ─── open-settings ──────────────────────────────────────────────────────────

test("Ctrl+, opens the settings dialog on the preferences tab", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await page.keyboard.press("Control+,");
  const dialog = page.getByRole("dialog");
  await expect(dialog).toBeVisible();
  await expect(page.locator("#settings-tab-preferences")).toHaveAttribute("aria-selected", "true");
  await expect(page.locator("#settings-panel-preferences")).toBeVisible();

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
});

// ─── add-device-input / add-device-output ───────────────────────────────────

/**
 * Wide mock device: 8 channels per direction. Binding allocation for a
 * second output needs free channels — the seeded preset-output node already
 * owns channels 1+2 of the (implicit 2-channel) no-device fallback, so the
 * shortcuts must run against a probed device wider than that.
 */
const WIDE_DEVICE_DESCRIPTOR = {
  catalog_id: "wide-io-device",
  backend: "asio",
  juce_type_name: "ASIO",
  display_name: "Wide I/O Test Device",
  input_endpoint_id: null,
  output_endpoint_id: null,
  container_id: null,
  input_endpoint_name: null,
  output_endpoint_name: null,
  duplex: true,
  unavailable_reason: null,
};

const WIDE_DEVICE_CAPABILITIES = {
  catalog_id: WIDE_DEVICE_DESCRIPTOR.catalog_id,
  capability_revision: 3,
  input_channel_names: Array.from({ length: 8 }, (_, index) => `Input ${index + 1}`),
  output_channel_names: Array.from({ length: 8 }, (_, index) => `Output ${index + 1}`),
  sample_rates_hz: [48000],
  buffer_sizes_samples: [256],
  default_sample_rate_hz: 48000,
  default_buffer_size_samples: 256,
  has_control_panel: false,
  vm_profile: null,
  vm_observability: "unavailable",
  layout_fingerprint: "wide-io-e2e",
};

test("Ctrl+Shift+I and Ctrl+Shift+O add device input/output nodes", async ({ page }) => {
  // The app only probes the configured device once its catalog lands, so the
  // probe answer is overridden before boot and the catalog is emitted after.
  await page.addInitScript(({ descriptor, capabilities }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.probe_device = (args: any) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__("audio-device-capabilities", {
          ...capabilities,
          catalog_id: args.descriptor.catalog_id,
        });
      }, 0);
      return null;
    };
  }, { descriptor: WIDE_DEVICE_DESCRIPTOR, capabilities: WIDE_DEVICE_CAPABILITIES });

  await bootWithPreset(page, BASE_GRAPH.nodes, BASE_GRAPH.connections, {
    audioDevice: {
      backend: "asio",
      juce_type_name: "ASIO",
      display_name: WIDE_DEVICE_DESCRIPTOR.display_name,
      input_endpoint_id: null,
      output_endpoint_id: null,
      container_id: null,
      input_endpoint_name: null,
      output_endpoint_name: null,
      sample_rate_hz: 48000,
      buffer_size_samples: 256,
      auto_reconnect: true,
      last_layout_fingerprint: "wide-io-e2e",
    },
  });
  await node(page, "preset-input").waitFor({ state: "visible" });
  await expect.poll(() => ioCount(page, "input")).toBe(1);
  await expect.poll(() => ioCount(page, "output")).toBe(1);

  // Land the catalog so the app probes the wide device; the entitlement gate
  // (Pro license) and the binding allocation (8 channels per direction) then
  // both pass for the second node of each kind.
  await emitMockEvent(page, "audio-device-catalog", { revision: 2, descriptors: [WIDE_DEVICE_DESCRIPTOR] });
  await expect.poll(() => countMockInvokes(page, "probe_device")).toBe(1);

  await page.keyboard.press("Control+Shift+I");
  await expect.poll(() => ioCount(page, "input")).toBe(2);
  await expect(page.getByRole("button", { name: "rename Device Input 2", exact: true })).toBeVisible();

  await page.keyboard.press("Control+Shift+O");
  await expect.poll(() => ioCount(page, "output")).toBe(2);
  await expect(page.getByRole("button", { name: "rename Device Output 2", exact: true })).toBeVisible();
});

// ─── toggle-theme ───────────────────────────────────────────────────────────

test("Ctrl+Shift+D toggles the theme", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  const isDark = () => page.evaluate(() => document.documentElement.classList.contains("dark"));
  await expect.poll(isDark).toBe(true);

  await page.keyboard.press("Control+Shift+D");
  await expect.poll(isDark).toBe(false);

  await page.keyboard.press("Control+Shift+D");
  await expect.poll(isDark).toBe(true);
});

// ─── clear-graph ────────────────────────────────────────────────────────────

test("Ctrl+Shift+N clears the graph only after confirmation", async ({ page }) => {
  const graph = singlePluginGraph();
  graph.connections = [{ source: "preset-input", target: "preset-plugin-a" }];
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await expect(page.locator(".react-flow__edge")).toHaveCount(1);

  // First press: the confirmation appears, the graph stays untouched.
  await page.keyboard.press("Control+Shift+N");
  const dialog = page.getByRole("dialog");
  await expect(dialog.getByText(/are you sure you want to clear the routing graph/)).toBeVisible();
  await expect(dialog.getByRole("button", { name: "[ clear graph ]", exact: true })).toBeVisible();
  await expect.poll(() => pluginCount(page)).toBe(1);
  await expect(page.locator(".react-flow__edge")).toHaveCount(1);

  // Cancelling keeps everything.
  await dialog.getByRole("button", { name: "[ cancel ]", exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await expect.poll(() => pluginCount(page)).toBe(1);

  // Confirming clears plugins, connections, and every extra I/O node.
  await page.keyboard.press("Control+Shift+N");
  await expect(page.getByRole("dialog").getByRole("button", { name: "[ clear graph ]", exact: true })).toBeVisible();
  await page.getByRole("dialog").getByRole("button", { name: "[ clear graph ]", exact: true }).click();
  await expect.poll(() => pluginCount(page)).toBe(0);
  await expect(page.locator(".react-flow__edge")).toHaveCount(0);
  await expect(page.locator(".react-flow__node")).toHaveCount(2);
});

// ─── nudge arrows ───────────────────────────────────────────────────────────

test("arrow keys nudge selected nodes by 10 and repeat; focused inputs keep their arrows", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  const origin = (await roundedFlowPosition(page, "preset-plugin-a"))!;

  await page.keyboard.press("ArrowRight");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual({ x: origin.x + 10, y: origin.y });
  await page.keyboard.press("ArrowLeft");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual(origin);

  await page.keyboard.press("ArrowUp");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual({ x: origin.x, y: origin.y - 10 });
  await page.keyboard.press("ArrowDown");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual(origin);

  // Key-repeat: two held repeats move 20 and each stays its own history entry.
  await pressRepeat(page, "ArrowRight", "ArrowRight", 2);
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual({ x: origin.x + 20, y: origin.y });
  await page.keyboard.press("Control+Z");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual({ x: origin.x + 10, y: origin.y });
  await page.keyboard.press("Control+Z");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual(origin);

  // A focused text input keeps its arrow keys: the graph must not move.
  const search = page.getByPlaceholder("search...");
  await search.click();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual(origin);
});

// ─── rename-selection ───────────────────────────────────────────────────────

test("F2 renames a uniquely selected plugin and ignores multi-selection", async ({ page }) => {
  const graph = twoPluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await selectNode(page, "preset-plugin-a");
  await page.keyboard.press("F2");

  const input = page.getByLabel("node label");
  await expect(input).toBeVisible();
  await expect(input).toHaveValue("ReaEQ");
  await input.fill("My Eq");
  await input.press("Enter");
  await expect(input).toHaveCount(0);
  await expect(node(page, "preset-plugin-a").getByRole("button", { name: "rename My Eq", exact: true })).toBeVisible();

  // Two selected plugins: F2 opens nothing.
  await node(page, "preset-plugin-b").click({ position: { x: 60, y: 90 }, modifiers: ["Control"] });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(2);
  await page.keyboard.press("F2");
  await expect(page.getByLabel("node label")).toHaveCount(0);
});

test("an unbound rename-selection shortcut is inert", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections, {
    keybindings: { "rename-selection": [] },
  });
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  await page.keyboard.press("F2");
  await expect(page.getByLabel("node label")).toHaveCount(0);
});

// ─── param pages ────────────────────────────────────────────────────────────

/** Local stand-in for the app's ParamDescriptor shape (no src import needed). */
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

function knobParam(id: number, title: string): MockParamDescriptor {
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
    isCurated: false,
    isHydrated: true,
  };
}

test("PageUp/PageDown flip parameter pages and stay suppressed on focused knobs", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  // 13 eligible knobs derive 3 pages; select the node before params arrive so
  // the selection click never lands on a knob.
  await selectNode(page, "preset-plugin-a");
  const titles = ["Gain", "Drive", "Cutoff", "Resonance", "Attack", "Release", "Threshold", "Ratio", "Mix", "Output", "Pan", "Depth", "Tone"];
  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: page shortcuts e2e",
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
      params: titles.map((title, index) => knobParam(index + 1, title)),
    }),
  });

  const indicator = (page: Page, text: string) =>
    page.getByText(text, { exact: true });

  await expect(indicator(page, "1/3")).toBeVisible();

  await page.keyboard.press("PageDown");
  await expect(indicator(page, "2/3")).toBeVisible();
  await page.keyboard.press("PageUp");
  await expect(indicator(page, "1/3")).toBeVisible();

  // Key-repeat advances one page per repeat and clamps at the last page.
  await pressRepeat(page, "PageDown", "PageDown", 2);
  await expect(indicator(page, "3/3")).toBeVisible();
  await page.keyboard.press("PageUp");
  await expect(indicator(page, "2/3")).toBeVisible();
  // Back to the first page, where the Gain knob renders (6 slots per page).
  await page.keyboard.press("PageUp");
  await expect(indicator(page, "1/3")).toBeVisible();

  // A focused knob keeps PageDown/arrows: the page must not change and the
  // node must not move, while the knob itself still responds to arrows.
  const gainKnob = page.getByRole("slider", { name: "Gain", exact: true });
  await expect(gainKnob).toHaveAttribute("aria-valuenow", "0.5");
  // The knob preventDefaults pointer-down (drag start), so a click never
  // focuses it — focus it directly, as keyboard navigation would.
  const before = (await roundedFlowPosition(page, "preset-plugin-a"))!;
  await gainKnob.focus();
  await expect.poll(() => page.evaluate(() => ({
    role: document.activeElement?.getAttribute("role"),
    label: document.activeElement?.getAttribute("aria-label"),
  }))).toEqual({ role: "slider", label: "Gain" });
  await page.keyboard.press("PageDown");
  await expect(indicator(page, "1/3")).toBeVisible();
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual(before);
  await page.keyboard.press("ArrowLeft");
  await expect(gainKnob).toHaveAttribute("aria-valuenow", "0.49");
  await expect.poll(() => roundedFlowPosition(page, "preset-plugin-a")).toEqual(before);
});

// ─── save-preset ────────────────────────────────────────────────────────────

test("Ctrl+S saves the selected preset through the backend save flow", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  await page.keyboard.press("Control+S");
  await expect.poll(() => countMockInvokes(page, "save_preset")).toBe(1);
  const saved = (await getMockInvokeLog(page)).find((entry) => entry.cmd === "save_preset")!;
  expect(saved.args.name).toBe("Test");
  expect(typeof saved.args.currentUiGraph).toBe("string");
  expect(saved.args.currentUiGraph).toContain("preset-plugin-a");

  // The flow completes: the backend's preset-saved event resolves the save
  // and the app confirms through its success toast.
  await expect(page.getByText("preset saved: test", { exact: true })).toBeVisible();
});
