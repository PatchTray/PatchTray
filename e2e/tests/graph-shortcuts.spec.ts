/**
 * Graph keyboard shortcuts: undo/redo, copy/cut/paste, duplicate, delete.
 *
 * The suite boots the app with an injected preset graph (same pattern as
 * preset-autoload.spec.ts) whose plugin paths match the default
 * scan_vst3_plugins mock (ReaEQ / ReaComp), so clipboard payload path
 * validation passes. Clipboard IPC is backed by the shared in-memory mock
 * clipboard in e2e/mocks/tauri-ipc.ts.
 *
 * Layout note: I/O nodes are 280 flow units wide and plugin nodes are 400,
 * so preset positions leave a visible gap for clickable edges.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

const REAEQ_PATH = "C:\\VST3\\ReaEQ.vst3";
const REACOMP_PATH = "C:\\VST3\\ReaComp.vst3";

type PresetNode = {
  id: string;
  type: "input" | "output" | "plugin";
  x: number;
  y: number;
  path?: string;
  pluginLabel?: string;
  state?: string;
};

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
      state: node.state ?? "",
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
) {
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
      active_preset: "Test",
    });
    overrides.list_presets = () => ["Test"];
    overrides.load_preset = () => ({ graph: preset, apply_error: null });
  }, { preset: pluginPreset(nodes, connections) });
  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
}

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

/** Number of plugin nodes: total nodes minus the two fixed I/O nodes. */
async function pluginCount(page: Page) {
  const total = await page.locator(".react-flow__node").count();
  return Math.max(0, total - 2);
}

async function edgeEndpoints(page: Page) {
  return page.locator(".react-flow__edge").evaluateAll((els) =>
    els.map((el) => {
      const label = el.getAttribute("aria-label") ?? "";
      const match = /Edge from (\S+) to (\S+)/.exec(label);
      return {
        source: match ? match[1] : null,
        target: match ? match[2] : null,
      };
    }),
  );
}

const BASE_GRAPH: { nodes: PresetNode[]; connections: Array<{ source: string; target: string }> } = {
  nodes: [
    { id: "preset-input", type: "input", x: 40, y: 200 },
    { id: "preset-output", type: "output", x: 1100, y: 200 },
  ],
  connections: [],
};

const singlePluginGraph = () => ({
  nodes: [...BASE_GRAPH.nodes, { id: "preset-plugin-a", type: "plugin" as const, x: 400, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" }],
  connections: [] as Array<{ source: string; target: string }>,
});

test("duplicate selected plugin creates one offset copy; undo removes it; redo restores it", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  await page.keyboard.press("Control+D");
  await expect.poll(() => pluginCount(page)).toBe(2);

  // The copy is selected; the original is deselected.
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(1);
  const selectedIds = await page.locator(".react-flow__node.selected").evaluateAll((els) =>
    els.map((el) => el.getAttribute("data-id")));
  expect(selectedIds[0]).toMatch(/^plugin-/);

  // The copy sits exactly +24/+24 flow units from the original.
  const original = await flowPosition(page, "preset-plugin-a");
  const copy = await flowPosition(page, selectedIds[0]!);
  expect(copy).not.toBeNull();
  expect(Math.round(copy!.x - original!.x)).toBe(24);
  expect(Math.round(copy!.y - original!.y)).toBe(24);

  await page.keyboard.press("Control+Z");
  await expect.poll(() => pluginCount(page)).toBe(1);

  await page.keyboard.press("Control+Y");
  await expect.poll(() => pluginCount(page)).toBe(2);
});

test("copy/paste of two connected plugins preserves the internal edge, remaps ids, undoes as one transaction", async ({ page }) => {
  await bootWithPreset(
    page,
    [
      { id: "preset-input", type: "input", x: 40, y: 200 },
      { id: "preset-plugin-a", type: "plugin", x: 400, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" },
      { id: "preset-plugin-b", type: "plugin", x: 850, y: 200, path: REACOMP_PATH, pluginLabel: "ReaComp" },
      { id: "preset-output", type: "output", x: 1300, y: 200 },
    ],
    [
      { source: "preset-input", target: "preset-plugin-a" },
      { source: "preset-plugin-a", target: "preset-plugin-b" },
    ],
  );
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await expect(page.locator(".react-flow__edge")).toHaveCount(2);

  await selectNode(page, "preset-plugin-a");
  await node(page, "preset-plugin-b").click({ position: { x: 60, y: 90 }, modifiers: ["Control"] });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(2);

  await page.keyboard.press("Control+C");
  await page.keyboard.press("Control+V");

  // 2 plugins + 2 pasted = 4; the input→A edge must NOT be duplicated, only
  // the internal A→B edge, so the total edge count grows by exactly one.
  await expect.poll(() => pluginCount(page)).toBe(4);
  await expect(page.locator(".react-flow__edge")).toHaveCount(3);

  const endpoints = await edgeEndpoints(page);
  const internalPasted = endpoints.find(
    (edge) =>
      edge.source !== null &&
      edge.source.startsWith("plugin-") &&
      edge.target !== null &&
      edge.target.startsWith("plugin-"),
  );
  expect(internalPasted, "a fresh internal edge between the pasted copies exists").toBeDefined();

  // Fresh ids: no pasted node reuses a preset id.
  const pastedIds = await page.locator(".react-flow__node").evaluateAll((els) =>
    els.map((el) => el.getAttribute("data-id")).filter((id) => id?.startsWith("plugin-")));
  expect(pastedIds).toHaveLength(2);
  expect(pastedIds).not.toContain("preset-plugin-a");
  expect(pastedIds).not.toContain("preset-plugin-b");

  // Paste is undone as one transaction.
  await page.keyboard.press("Control+Z");
  await expect.poll(() => pluginCount(page)).toBe(2);
  await expect(page.locator(".react-flow__edge")).toHaveCount(2);
});

test("context-menu copy on a selected node copies the whole selection; paste keeps relative layout and a shared offset", async ({ page }) => {
  await bootWithPreset(
    page,
    [
      { id: "preset-input", type: "input", x: 40, y: 200 },
      { id: "preset-plugin-a", type: "plugin", x: 400, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" },
      { id: "preset-plugin-b", type: "plugin", x: 850, y: 500, path: REACOMP_PATH, pluginLabel: "ReaComp" },
      { id: "preset-output", type: "output", x: 1300, y: 200 },
    ],
    [],
  );
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });

  // Two selected plugin nodes at distinct positions.
  await selectNode(page, "preset-plugin-a");
  await node(page, "preset-plugin-b").click({ position: { x: 60, y: 90 }, modifiers: ["Control"] });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(2);

  // Copy from the context menu on one of the selected nodes.
  await node(page, "preset-plugin-a").click({ button: "right", position: { x: 60, y: 90 } });
  await page.getByRole("button", { name: /^copy\b/ }).click();

  // The async copy command has completed once the mock system clipboard holds
  // the graph payload; then paste.
  await expect.poll(() =>
    page.evaluate(() => (window as any).__TAURI_MOCK_CLIPBOARD__ ?? ""),
  ).not.toBe("");
  await page.keyboard.press("Control+V");

  // Both plugins were pasted (not one).
  await expect.poll(() => pluginCount(page)).toBe(4);

  // Fresh ids for both pasted nodes.
  const pluginIds = await page.locator(".react-flow__node").evaluateAll((els) =>
    els.map((el) => el.getAttribute("data-id")).filter((id) => id?.startsWith("plugin-")));
  expect(pluginIds).toHaveLength(2);
  expect(pluginIds).not.toContain("preset-plugin-a");
  expect(pluginIds).not.toContain("preset-plugin-b");

  const sourceA = await flowPosition(page, "preset-plugin-a");
  const sourceB = await flowPosition(page, "preset-plugin-b");
  const pastedA = await flowPosition(page, pluginIds[0]!);
  const pastedB = await flowPosition(page, pluginIds[1]!);
  expect(sourceA).not.toBeNull();
  expect(sourceB).not.toBeNull();
  expect(pastedA).not.toBeNull();
  expect(pastedB).not.toBeNull();

  // Tiny tolerance for rendering, in flow units.
  const close = (a: number, b: number) => Math.abs(a - b) <= 2;

  // The pasted pair keeps the source pair's relative x/y displacement.
  expect(close(pastedA!.x - pastedB!.x, sourceA!.x - sourceB!.x)).toBe(true);
  expect(close(pastedA!.y - pastedB!.y, sourceA!.y - sourceB!.y)).toBe(true);

  // Every pasted node moved by the same group translation: one of the two
  // source↔copy matchings must yield identical offset vectors.
  const sameOffset = (copyOfA: { x: number; y: number }, copyOfB: { x: number; y: number }) =>
    close(copyOfA.x - sourceA!.x, copyOfB.x - sourceB!.x) &&
    close(copyOfA.y - sourceA!.y, copyOfB.y - sourceB!.y);
  expect(
    sameOffset(pastedA!, pastedB!) || sameOffset(pastedB!, pastedA!),
    "both pasted nodes share one group translation",
  ).toBe(true);
});

test("duplicate and paste keep working on a graph with many plugins", async ({ page }) => {
  await bootWithPreset(
    page,
    [
      { id: "preset-input", type: "input", x: 40, y: 200 },
      { id: "preset-plugin-a", type: "plugin", x: 400, y: 200, path: REAEQ_PATH, pluginLabel: "ReaEQ" },
      { id: "preset-plugin-b", type: "plugin", x: 850, y: 200, path: REACOMP_PATH, pluginLabel: "ReaComp" },
      { id: "preset-plugin-c", type: "plugin", x: 400, y: 600, path: REAEQ_PATH, pluginLabel: "ReaEQ" },
      { id: "preset-plugin-d", type: "plugin", x: 850, y: 600, path: REACOMP_PATH, pluginLabel: "ReaComp" },
      { id: "preset-output", type: "output", x: 1300, y: 200 },
    ],
    [
      { source: "preset-plugin-a", target: "preset-plugin-b" },
      { source: "preset-plugin-c", target: "preset-plugin-d" },
    ],
  );
  await node(page, "preset-plugin-d").waitFor({ state: "visible" });

  // Select-all also takes the I/O nodes, which duplicate and copy leave out.
  await page.keyboard.press("Control+A");
  await page.keyboard.press("Control+D");
  await expect.poll(() => pluginCount(page)).toBe(8);
  await expect(page.locator(".react-flow__edge")).toHaveCount(4);

  // The four copies are the selection now, so this adds four more.
  await page.keyboard.press("Control+C");
  await page.keyboard.press("Control+V");
  await expect.poll(() => pluginCount(page)).toBe(12);
  await expect(page.locator(".react-flow__edge")).toHaveCount(6);
  await expect(page.getByRole("dialog")).toHaveCount(0);

  await page.keyboard.press("Control+Z");
  await expect.poll(() => pluginCount(page)).toBe(8);
  await page.keyboard.press("Control+Z");
  await expect.poll(() => pluginCount(page)).toBe(4);
});

test("cut removes selected plugins and undo restores them", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  await page.keyboard.press("Control+X");
  await expect.poll(() => pluginCount(page)).toBe(0);

  await page.keyboard.press("Control+Z");
  await expect.poll(() => pluginCount(page)).toBe(1);
  await expect(node(page, "preset-plugin-a")).toBeVisible();
});

test("delete removes selected node and selected edge; undo restores both", async ({ page }) => {
  const graph = singlePluginGraph();
  graph.connections = [{ source: "preset-input", target: "preset-plugin-a" }];
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await expect(page.locator(".react-flow__edge")).toHaveCount(1);

  // Node deletion.
  await selectNode(page, "preset-plugin-a");
  await page.keyboard.press("Delete");
  await expect.poll(() => pluginCount(page)).toBe(0);
  await page.keyboard.press("Control+Z");
  await expect.poll(() => pluginCount(page)).toBe(1);

  // Edge deletion (select the edge itself).
  await node(page, "preset-plugin-a").click({ position: { x: 60, y: 90 } });
  const edgePath = page.locator('.react-flow__edge[data-id="preset-edge-0"] .react-flow__edge-interaction');
  await edgePath.click();
  await page.keyboard.press("Backspace");
  await expect(page.locator(".react-flow__edge")).toHaveCount(0);
  await page.keyboard.press("Control+Z");
  await expect(page.locator(".react-flow__edge")).toHaveCount(1);
});

test("shortcuts do not fire while the sidebar search input is focused; native text undo is not stolen", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  const search = page.getByPlaceholder("search...");
  await search.click();
  await page.keyboard.type("abc");
  await expect(search).toHaveValue("abc");

  // Ctrl+Z inside the input performs native text undo, not a graph undo.
  await page.keyboard.press("Control+Z");
  await expect(search).toHaveValue("ab");

  // Ctrl+D and Delete must not touch the graph while the input is focused.
  await page.keyboard.press("Control+D");
  await page.keyboard.press("Delete");
  await expect.poll(() => pluginCount(page)).toBe(1);
  await expect(search).toHaveValue("ab");
});

test("shortcuts do not fire while the port config dialog is open", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  // Open PortConfig from the input node's context menu.
  const inputNode = node(page, "preset-input");
  await inputNode.click({ button: "right", position: { x: 60, y: 90 } });
  await page.getByRole("button", { name: "configure channels" }).click();
  const dialog = page.getByRole("dialog", { name: "port configuration" });
  await expect(dialog).toBeVisible();

  await page.keyboard.press("Control+D");
  await page.keyboard.press("Delete");
  await page.keyboard.press("Control+V");
  await expect.poll(() => pluginCount(page)).toBe(1);

  await dialog.getByRole("button", { name: "[ cancel ]" }).click();
  await expect(dialog).toHaveCount(0);
});

test("foreign clipboard text does not paste the stale in-memory graph payload", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  await page.keyboard.press("Control+C");
  await expect.poll(() => pluginCount(page)).toBe(1);

  // Foreign text replaces the mock system clipboard; the in-memory payload is
  // stale and must NOT be used.
  await page.evaluate(() => {
    (window as any).__TAURI_MOCK_CLIPBOARD__ = "hello world";
  });
  await page.keyboard.press("Control+V");
  await page.keyboard.press("Control+V");
  await expect.poll(() => pluginCount(page)).toBe(1);

  // When the native clipboard read throws, the in-memory payload takes over.
  await page.evaluate(() => {
    (window as any).__TAURI_MOCK_OVERRIDE__["plugin:clipboard-manager|read_text"] = () => {
      throw new Error("clipboard unavailable");
    };
  });
  await page.keyboard.press("Control+V");
  await expect.poll(() => pluginCount(page)).toBe(2);
});

test("delete/backspace do not delete graph content while a toolbar button has focus", async ({ page }) => {
  const graph = singlePluginGraph();
  await bootWithPreset(page, graph.nodes, graph.connections);
  await node(page, "preset-plugin-a").waitFor({ state: "visible" });
  await selectNode(page, "preset-plugin-a");

  // Focus a toolbar button, then hammer Delete/Backspace: no graph change.
  await page.getByTitle("Fit Graph to Viewport").click();
  await expect(page.getByTitle("Fit Graph to Viewport")).toBeFocused();
  await page.keyboard.press("Delete");
  await page.keyboard.press("Backspace");
  await expect.poll(() => pluginCount(page)).toBe(1);

  // At semantic overview zoom, selecting the node can activate its summary
  // button. That interactive control correctly keeps bare Delete guarded.
  // Clear interactive focus while preserving graph selection; Delete now
  // exercises the unguarded graph-command path.
  await selectNode(page, "preset-plugin-a");
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await expect.poll(() => page.evaluate(() => document.activeElement === document.body)).toBe(true);
  await page.keyboard.press("Delete");
  await expect.poll(() => pluginCount(page)).toBe(0);
});
