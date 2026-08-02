import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";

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
      return preset;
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
