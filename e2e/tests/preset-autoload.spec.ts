import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";
import { countMockInvokes, getMockInvokeLog } from "../mocks/tauri-ipc";

test("startup restores the active preset canvas before any device is opened", async ({ page }) => {
  await page.addInitScript(() => {
    const preset = JSON.stringify({
      schema_version: 2,
      nodes: [
        {
          id: "startup-input",
          type: "input",
          num_inputs: 0,
          num_outputs: 2,
          device_binding: { mode: "stereo", channels: [0, 1] },
          x: 40,
          y: 140,
        },
        {
          id: "startup-plugin",
          type: "plugin",
          path: "C:\\VST3\\StartupGate.vst3",
          pluginLabel: "Startup Gate",
          num_inputs: 2,
          num_outputs: 2,
          x: 360,
          y: 140,
        },
        {
          id: "startup-output",
          type: "output",
          num_inputs: 2,
          num_outputs: 0,
          device_binding: { mode: "stereo", channels: [0, 1] },
          x: 720,
          y: 140,
        },
      ],
      connections: [
        { source: "startup-input", source_channel: 0, target: "startup-plugin", target_channel: 0 },
        { source: "startup-input", source_channel: 1, target: "startup-plugin", target_channel: 1 },
        { source: "startup-plugin", source_channel: 0, target: "startup-output", target_channel: 0 },
        { source: "startup-plugin", source_channel: 1, target: "startup-output", target_channel: 1 },
      ],
    });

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
      },
      plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
      setup: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false },
      tutorial: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false, current_step: 0 },
      active_preset: "Startup",
    });
    overrides.list_presets = () => ["Startup"];
    overrides.load_preset = () => {
      (window as any).__PRESET_AUTOLOAD_COUNT__ =
        ((window as any).__PRESET_AUTOLOAD_COUNT__ ?? 0) + 1;
      return { graph: preset, apply_error: null };
    };
    overrides.get_plugin_params = () => {
      (window as any).__PRESET_PARAM_SCAN_COUNT__ =
        ((window as any).__PRESET_PARAM_SCAN_COUNT__ ?? 0) + 1;
      return null;
    };
    overrides.apply_audio_session = () => {
      (window as any).__PRESET_AUTOLOAD_APPLY_COUNT__ =
        ((window as any).__PRESET_AUTOLOAD_APPLY_COUNT__ ?? 0) + 1;
      return null;
    };
  });

  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });

  await expect(page.locator("header select")).toHaveValue("Startup");
  await expect(page.locator('.react-flow__node[data-id="startup-plugin"]')).toContainText(
    /startup gate/i,
  );
  await expect(page.locator(".react-flow__node")).toHaveCount(3);
  await expect
    .poll(() => page.evaluate(() => (window as any).__PRESET_AUTOLOAD_COUNT__ ?? 0))
    .toBe(1);
  expect(await page.evaluate(() => (window as any).__PRESET_AUTOLOAD_APPLY_COUNT__ ?? 0)).toBe(0);
  expect(await page.evaluate(() => (window as any).__PRESET_PARAM_SCAN_COUNT__ ?? 0)).toBe(0);

  // Parameter discovery must wait for native confirmation that set_graph has
  // completed and its plugin cache contains the restored node IDs.
  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: generation 1",
  });
  await expect
    .poll(() => page.evaluate(() => (window as any).__PRESET_PARAM_SCAN_COUNT__ ?? 0))
    .toBe(1);
});

test("startup autoload stages manual param hydration until the graph apply completes", async ({ page }) => {
  await page.addInitScript(() => {
    const preset = JSON.stringify({
      schema_version: 2,
      nodes: [
        {
          id: "manual-input",
          type: "input",
          num_inputs: 0,
          num_outputs: 2,
          device_binding: { mode: "stereo", channels: [0, 1] },
          x: 40,
          y: 140,
        },
        {
          id: "manual-plugin",
          type: "plugin",
          path: "C:\\VST3\\StartupGate.vst3",
          pluginLabel: "Startup Gate",
          num_inputs: 2,
          num_outputs: 2,
          x: 360,
          y: 140,
          // Manual grid assignments: page 1 pins IDs 5 and 12 (5 repeated to
          // prove normalization/dedupe), page 2 pins 31 — all within the
          // first five pages, so native deep hydration must restore them.
          paramPages: [[-1, 5, -1, 12, 5, -1], [-1, 31, -1, -1, -1, -1]],
        },
        {
          id: "manual-output",
          type: "output",
          num_inputs: 2,
          num_outputs: 0,
          device_binding: { mode: "stereo", channels: [0, 1] },
          x: 720,
          y: 140,
        },
      ],
      connections: [
        { source: "manual-input", target: "manual-plugin" },
        { source: "manual-plugin", target: "manual-output" },
      ],
    });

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
      },
      plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
      setup: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false },
      tutorial: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false, current_step: 0 },
      active_preset: "Manual",
    });
    overrides.list_presets = () => ["Manual"];
    overrides.load_preset = () => ({ graph: preset, apply_error: null });
  });

  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });

  await expect(page.locator('.react-flow__node[data-id="manual-plugin"]')).toContainText(
    /startup gate/i,
  );

  // The staged preset requests must not enqueue before the engine publishes
  // the applied graph: zero parameter scans so far.
  expect(await countMockInvokes(page, "get_plugin_params")).toBe(0);

  // Replacing a same-ID hosted plugin invalidates the outgoing handle before
  // the graph-applied ACK. That lifecycle event must preserve the incoming
  // preset's staged manual IDs and must not launch an untargeted base scan.
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({ node_id: "manual-plugin", status: "invalidated" }),
  });
  expect(await countMockInvokes(page, "get_plugin_params")).toBe(0);

  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: generation 1",
  });

  // The staged flush requests exactly the normalized distinct manual IDs.
  await expect
    .poll(async () => {
      const log = await getMockInvokeLog(page);
      return log.filter(
        (entry) =>
          entry.cmd === "get_plugin_params" &&
          entry.args?.nodeId === "manual-plugin" &&
          JSON.stringify(entry.args?.hydrateParamIds) === "[5,12,31]",
      ).length;
    })
    .toBe(1);
});
