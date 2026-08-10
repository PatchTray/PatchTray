import { emitMockEvent, expect, test } from "../fixtures/browser.fixture";
import {
  countMockInvokes,
  getLatestMockPluginParamRequestToken,
  getMockInvokeLog,
} from "../mocks/tauri-ipc";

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

  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: generation 1",
  });

  // The staged flush first establishes the generation-scoped catalog. Once
  // native publishes that snapshot, the coordinator sends exactly the
  // normalized distinct manual IDs as a metadata hydration request.
  await expect.poll(() =>
    getLatestMockPluginParamRequestToken(page, "manual-plugin")
  ).not.toBeNull();
  const requestToken = await getLatestMockPluginParamRequestToken(page, "manual-plugin");
  if (!requestToken) throw new Error("catalog request token was not recorded");
  const identity = { plugin_generation: "9007199254740993", catalog_revision: 1 };
  await emitMockEvent(page, "plugin-param-discovery", {
    kind: 23,
    code: 0,
    message: JSON.stringify({
      node_id: "manual-plugin",
      ...identity,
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
      node_id: "manual-plugin",
      ...identity,
      params: [],
    }),
  });

  await expect
    .poll(async () => {
      const log = await getMockInvokeLog(page);
      return log.filter(
        (entry) =>
          entry.cmd === "get_plugin_params" &&
          entry.args?.nodeId === "manual-plugin" &&
          JSON.stringify(entry.args?.hydrateParamIds) === "[5,12,31]" &&
          entry.args?.pluginGeneration === identity.plugin_generation &&
          entry.args?.catalogRevision === identity.catalog_revision,
      ).length;
    })
    .toBe(1);
});

test("live preset replacement paints the incoming skeleton before native apply resolves", async ({ page }) => {
  await page.addInitScript(() => {
    const pluginGraph = (id: string, label: string) => JSON.stringify({
      schema_version: 3,
      nodes: [{
        id,
        type: "plugin",
        path: "C:\\VST3\\" + label + ".vst3",
        pluginLabel: label,
        num_inputs: 2,
        num_outputs: 2,
        x: 360,
        y: 140,
      }],
      connections: [],
    });
    const oldGraph = pluginGraph("outgoing-plugin", "Outgoing");
    const newGraph = pluginGraph("incoming-plugin", "Incoming");
    const brokenGraph = pluginGraph("broken-plugin", "Broken");
    const slowGraph = pluginGraph("slow-plugin", "Slow");
    const latestGraph = pluginGraph("latest-plugin", "Latest");

    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_settings = () => ({
      $schema: "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
      schema_version: 2,
      audio_device: {
        backend: "asio",
        juce_type_name: "ASIO",
        display_name: "Fixture ASIO",
        input_endpoint_id: null,
        output_endpoint_id: null,
        container_id: null,
        input_endpoint_name: null,
        output_endpoint_name: null,
        sample_rate_hz: 48000,
        buffer_size_samples: 256,
        auto_reconnect: true,
        last_layout_fingerprint: "mock-fingerprint",
      },
      preferences: {
        ui_scale: 100,
        start_with_windows: false,
        minimize_to_system_tray: true,
        hardware_acceleration: true,
      },
      plugin_directories: ["C:\\Program Files\\Common Files\\VST3"],
      setup: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false },
      tutorial: { completed: true, completed_at: "2026-01-01T00:00:00Z", skipped: false, current_step: 0 },
      active_preset: "Old",
    });
    overrides.list_presets = () => ["Old", "New", "Broken", "Slow", "Latest"];
    overrides.enumerate_devices = () => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__("audio-device-catalog", {
          revision: 1,
          descriptors: [{
            catalog_id: "fixture-asio",
            backend: "asio",
            juce_type_name: "ASIO",
            display_name: "Fixture ASIO",
            input_endpoint_id: null,
            output_endpoint_id: null,
            container_id: null,
            input_endpoint_name: null,
            output_endpoint_name: null,
            input_direct_sound_guid: null,
            output_direct_sound_guid: null,
            duplex: true,
            unavailable_reason: null,
          }],
        });
      }, 0);
      return null;
    };
    overrides.load_preset = ({ name, requestToken }: { name: string; requestToken?: string }) => {
      if (name === "Old") {
        return { graph: oldGraph, apply_error: null, session_applied: false };
      }

      if (name === "Broken") {
        (window as any).__TAURI_MOCK_EMIT__("preset-load-preview", {
          name,
          graph: brokenGraph,
          request_token: requestToken,
        });
        (window as any).__PRESET_LOAD_PENDING__ = true;
        return new Promise((_resolve, reject) => {
          (window as any).__FAIL_PRESET_LOAD__ = () => {
            (window as any).__PRESET_LOAD_PENDING__ = false;
            reject(new Error("device_open_failed"));
          };
        });
      }

      if (name === "Slow") {
        (window as any).__TAURI_MOCK_EMIT__("preset-load-preview", {
          name,
          graph: slowGraph,
          request_token: requestToken,
        });
        return new Promise((_resolve, reject) => {
          (window as any).__SUPERSEDE_SLOW_PRESET_LOAD__ = () => {
            reject(new Error("preset_load_superseded"));
          };
        });
      }

      if (name === "Latest") {
        (window as any).__TAURI_MOCK_EMIT__("preset-load-preview", {
          name,
          graph: latestGraph,
          request_token: requestToken,
        });
        return { graph: latestGraph, apply_error: null, session_applied: true };
      }

      // The backend publishes the validated graph before beginning expensive
      // plugin construction, while the result-bearing command remains pending.
      (window as any).__TAURI_MOCK_EMIT__("preset-load-preview", {
        name,
        graph: newGraph,
        request_token: requestToken,
      });
      (window as any).__PRESET_LOAD_PENDING__ = true;
      return new Promise((resolve) => {
        (window as any).__COMPLETE_PRESET_LOAD__ = () => {
          (window as any).__TAURI_MOCK_EMIT__("plugin-param-discovery", {
            kind: 23,
            code: 0,
            message: JSON.stringify({ node_id: "outgoing-plugin", status: "invalidated" }),
          });
          (window as any).__TAURI_MOCK_EMIT__("engine-event", {
            kind: 2,
            code: 0,
            message: "audio session transaction applied: generation 2",
          });
          (window as any).__PRESET_LOAD_PENDING__ = false;
          resolve({ graph: newGraph, apply_error: null, session_applied: true });
        };
      });
    };
    overrides.get_plugin_params = () => null;
  });

  await page.reload();
  await page.locator("header").waitFor({ state: "visible" });
  await expect(page.locator('.react-flow__node[data-id="outgoing-plugin"]')).toBeVisible();
  expect(await countMockInvokes(page, "get_plugin_params")).toBe(0);
  await expect.poll(() => countMockInvokes(page, "apply_audio_session")).toBe(1);

  await page.locator("header select").selectOption("New");
  const incoming = page.locator('.react-flow__node[data-id="incoming-plugin"]');
  await expect(incoming).toBeVisible();
  await expect(page.locator('.react-flow__node[data-id="outgoing-plugin"]')).toHaveCount(0);
  await expect(incoming.locator('[data-param-discovery="pending"]')).toBeVisible();
  await expect(incoming.locator("[data-param-skeleton-cell]")).toHaveCount(6);
  expect(await page.evaluate(() => (window as any).__PRESET_LOAD_PENDING__)).toBe(true);
  expect(await countMockInvokes(page, "get_plugin_params")).toBe(0);

  // An outgoing graph sync may already be in flight when the dropdown is
  // changed. Its late ACK must not consume the incoming preset's staged IDs.
  await emitMockEvent(page, "engine-event", {
    kind: 2,
    code: 0,
    message: "audio session transaction applied: stale outgoing generation",
  });
  expect(await countMockInvokes(page, "get_plugin_params")).toBe(0);

  // Painting the preview must not let the normal 700 ms graph debounce enqueue
  // a duplicate apply that would supersede load_preset's transaction.
  await page.waitForTimeout(900);
  expect(await countMockInvokes(page, "apply_audio_session")).toBe(1);

  await page.evaluate(() => { (window as any).__COMPLETE_PRESET_LOAD__(); });
  await expect
    .poll(async () => {
      const log = await getMockInvokeLog(page);
      return log.filter(
        (entry) =>
          entry.cmd === "get_plugin_params" &&
          entry.args?.nodeId === "incoming-plugin",
      ).length;
    })
    .toBe(1);

  const log = await getMockInvokeLog(page);
  expect(
    log.filter(
      (entry) =>
        entry.cmd === "get_plugin_params" &&
        entry.args?.nodeId === "outgoing-plugin",
    ),
  ).toHaveLength(0);
  // load_preset committed the graph; no second session apply is needed.
  expect(await countMockInvokes(page, "apply_audio_session")).toBe(1);

  // A hard native failure restores the last committed canvas and selection;
  // only soft plugin preflight failures are allowed to keep the preview.
  await page.locator("header select").selectOption("Broken");
  const broken = page.locator('.react-flow__node[data-id="broken-plugin"]');
  await expect(broken).toBeVisible();
  await expect(broken.locator("[data-param-skeleton-cell]")).toHaveCount(6);
  await page.evaluate(() => { (window as any).__FAIL_PRESET_LOAD__(); });
  await expect(page.locator("header select")).toHaveValue("New");
  await expect(page.locator('.react-flow__node[data-id="incoming-plugin"]')).toBeVisible();
  await expect(broken).toHaveCount(0);
  await page.waitForTimeout(900);
  expect(await countMockInvokes(page, "apply_audio_session")).toBe(1);
  const afterRollbackLog = await getMockInvokeLog(page);
  expect(afterRollbackLog.filter(
    (entry) => entry.cmd === "get_plugin_params" && entry.args?.nodeId === "broken-plugin",
  )).toHaveLength(0);

  // Latest selection owns discovery even if an older load has not delivered
  // its superseded result yet. Its applied result must flush immediately; the
  // older finalizer must not trigger a duplicate graph apply afterward.
  await page.locator("header select").selectOption("Slow");
  await expect(page.locator('.react-flow__node[data-id="slow-plugin"]')).toBeVisible();
  await page.locator("header select").selectOption("Latest");
  await expect(page.locator('.react-flow__node[data-id="latest-plugin"]')).toBeVisible();
  await expect.poll(async () => (await getMockInvokeLog(page)).filter(
    (entry) => entry.cmd === "get_plugin_params" && entry.args?.nodeId === "latest-plugin",
  ).length).toBe(1);
  await page.evaluate(() => { (window as any).__SUPERSEDE_SLOW_PRESET_LOAD__(); });
  await page.waitForTimeout(900);
  await expect(page.locator("header select")).toHaveValue("Latest");
  expect(await countMockInvokes(page, "apply_audio_session")).toBe(1);
});
