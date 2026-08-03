import type { Page } from '@playwright/test';

/**
 * Self-executing script string to be injected into Playwright pages via page.addInitScript().
 * It mocks window.__TAURI_INTERNALS__ and window.__TAURI_EVENT_PLUGIN_INTERNALS__.
 */
export const setupTauriMocks = `(function setupTauriMocks() {
  const MOCK_RESPONSES = {
    start_engine: () => true,
    stop_engine: () => null,
    engine_running: () => false,
    was_launched_with_autostart: () => false,
    set_gain: () => null,
    get_license_info: () => ({
      edition: "Pro",
      is_pro: true,
      management_mode: "customer",
      customer_name: "Test User",
      customer_email: "test@example.com",
      product_name: "PatchTray Pro",
      status: "valid",
      last_verified_at: Date.now(),
    }),
    activate_license: () => ({
      edition: "Pro",
      is_pro: true,
      management_mode: "customer",
      customer_name: "Test User",
      customer_email: "test@example.com",
      product_name: "PatchTray Pro",
      status: "valid",
      last_verified_at: Date.now(),
    }),
    deactivate_license: () => null,
    refresh_license: () => ({
      edition: "Pro",
      is_pro: true,
      management_mode: "customer",
      customer_name: "Test User",
      customer_email: "test@example.com",
      product_name: "PatchTray Pro",
      status: "valid",
      last_verified_at: Date.now(),
    }),
    request_license_recovery: () => ({
      message: "If that address has a PatchTray Pro license, a recovery code has been sent.",
      expires_in_seconds: 900,
    }),
    confirm_license_recovery: () => ({
      edition: "PatchTray Pro",
      is_pro: true,
      management_mode: "customer",
      customer_email: "t***@example.com",
      product_name: "PatchTray Pro",
      provider: "patchtray",
      status: "active",
      max_activations: 3,
      valid_until: 1788000000,
    }),
    set_minimize_to_tray: () => null,
    get_settings: () => ({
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
      plugin_directories: ["C:\\\\Program Files\\\\Common Files\\\\VST3"],
      // E2E defaults to completed so existing browser tests never open the wizard.
      setup: {
        completed: true,
        completed_at: "2026-01-01T00:00:00Z",
        skipped: false,
      },
      tutorial: {
        completed: false,
        completed_at: null,
        skipped: false,
        current_step: 0,
      },
      active_preset: "",
    }),
    // Mirrors the backend: active_preset is not read from the request, it is
    // carried over from state the frontend cannot write.
    update_settings: (args) => (args?.next ? { ...args.next, active_preset: "" } : {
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
      plugin_directories: ["C:\\\\Program Files\\\\Common Files\\\\VST3"],
      setup: {
        completed: true,
        completed_at: "2026-01-01T00:00:00Z",
        skipped: false,
      },
      tutorial: {
        completed: false,
        completed_at: null,
        skipped: false,
        current_step: 0,
      },
      active_preset: "",
    }),
    // General Device I/O (Phase 1): the scan answer is asynchronous — the
    // catalog arrives as an 'audio-device-catalog' event. The default catalog
    // is empty; tests populate it via emitMockEvent('audio-device-catalog', …).
    enumerate_devices: () => {
      setTimeout(() => {
        if (typeof window.__TAURI_MOCK_EMIT__ === "function") {
          window.__TAURI_MOCK_EMIT__("audio-device-catalog", { revision: 1, descriptors: [] });
        }
      }, 0);
      return null;
    },
    // Lazy probe (§3.2): answers with generic stereo capabilities echoing the
    // probed descriptor's catalog_id, emitted as 'audio-device-capabilities'.
    probe_device: (args) => {
      const descriptor = (args && args.descriptor) || {};
      setTimeout(() => {
        if (typeof window.__TAURI_MOCK_EMIT__ === "function") {
          window.__TAURI_MOCK_EMIT__("audio-device-capabilities", {
            catalog_id: descriptor.catalog_id || "",
            capability_revision: 1,
            input_channel_names: ["Input 1", "Input 2"],
            output_channel_names: ["Output 1", "Output 2"],
            sample_rates_hz: [44100, 48000],
            buffer_sizes_samples: [128, 256, 512],
            default_sample_rate_hz: 48000,
            default_buffer_size_samples: 256,
            has_control_panel: true,
            vm_profile: null,
            vm_observability: "unavailable",
            layout_fingerprint: "mock-fingerprint",
          });
        }
      }, 0);
      return null;
    },
    apply_audio_session: () => null,
    close_device: () => null,
    load_plugin: () => null,
    get_plugin_state: () => null,
    set_plugin_state: () => null,
    get_plugin_params: () => null,
    set_param: () => null,
    open_plugin_editor: () => null,
    close_plugin_editor: () => null,
    save_preset: () => null,
    load_preset: () => '{"nodes":[],"connections":[]}',
    list_presets: () => ["Default", "Vocal Chain", "Guitar Rig"],
    delete_preset: () => null,
    rename_preset: () => null,
    scan_vst3_plugins: () => [
      { name: "ReaEQ", developer: "Cockos", category: "Fx|EQ", path: "C:\\\\VST3\\\\ReaEQ.vst3" },
      { name: "ReaComp", developer: "Cockos", category: "Fx|Dynamics", path: "C:\\\\VST3\\\\ReaComp.vst3" },
    ],
    pick_folder: () => "C:\\\\VST3",
    // --- Updater / recovery mocks (Phase 5 E2E) ---
    get_startup_status: () => ({
      running_version: "0.1.0",
      recovery_mode: false,
      recovery_required: false,
      attempt_count: 0,
    }),
    check_for_update: () => ({
      available: false,
      current_version: "0.1.0",
    }),
    install_update: () => null,
    retry_after_update_recovery: () => ({
      running_version: "0.1.0",
      recovery_mode: false,
      recovery_required: false,
      attempt_count: 0,
    }),
  };

  // Per-test override map. Tests may set window.__TAURI_MOCK_OVERRIDE__[cmd] = value
  // (or a function (args) => value) to replace the default MOCK_RESPONSES entry.
  // This is checked BEFORE MOCK_RESPONSES so tests can inject recovery mode, update
  // availability, errors, etc. without touching the base script.
  window.__TAURI_MOCK_OVERRIDE__ = window.__TAURI_MOCK_OVERRIDE__ || {};

  window.__TAURI_INTERNALS__ = window.__TAURI_INTERNALS__ || {};
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = window.__TAURI_EVENT_PLUGIN_INTERNALS__ || {};

  // Mock metadata for Tauri v2 APIs
  window.__TAURI_INTERNALS__.metadata = {
    currentWindow: { label: "main" },
    currentWebview: { windowLabel: "main", label: "main" }
  };

  const callbacks = new Map();
  window.__TAURI_INTERNALS__.callbacks = callbacks;

  window.__TAURI_INTERNALS__.transformCallback = (callback, once = false) => {
    const identifier = Math.floor(Math.random() * 1000000000);
    callbacks.set(identifier, (data) => {
      if (once) {
        callbacks.delete(identifier);
      }
      return callback && callback(data);
    });
    return identifier;
  };

  const unregisterCallback = (id) => {
    callbacks.delete(id);
  };
  window.__TAURI_INTERNALS__.unregisterCallback = unregisterCallback;

  window.__TAURI_EVENT_PLUGIN_INTERNALS__.unregisterListener = (event, id) => {
    unregisterCallback(id);
  };

  const listeners = new Map();
  const idToCallback = new Map();

  window.__TAURI_MOCK_LISTENERS__ = listeners;

  const handleListen = (event, handlerId) => {
    const callbackWrapper = callbacks.get(handlerId);
    if (callbackWrapper) {
      callbackWrapper.handlerId = handlerId;
      if (!listeners.has(event)) {
        listeners.set(event, new Set());
      }
      listeners.get(event).add(callbackWrapper);
      idToCallback.set(handlerId, { event, callback: callbackWrapper });
    }
    return handlerId;
  };

  const handleUnlisten = (event, handlerId) => {
    const mapping = idToCallback.get(handlerId);
    if (mapping) {
      const set = listeners.get(mapping.event);
      if (set) {
        set.delete(mapping.callback);
        if (set.size === 0) {
          listeners.delete(mapping.event);
        }
      }
      idToCallback.delete(handlerId);
    }
    unregisterCallback(handlerId);
  };

  // Commands deliberately removed from the backend. The real app answers these
  // with "Command <name> not found", so the mock must not quietly resolve them —
  // a spec that starts calling one again should fail.
  const REMOVED_COMMANDS = ["send_command"];

  window.__TAURI_INTERNALS__.invoke = async (cmd, args = {}) => {
    if (REMOVED_COMMANDS.includes(cmd)) {
      throw new Error("Command " + cmd + " not found");
    }
    if (cmd === "plugin:event|listen") {
      return handleListen(args.event, args.handler);
    }
    if (cmd === "plugin:event|unlisten") {
      const id = args.eventId !== undefined ? args.eventId : args.id;
      handleUnlisten(args.event, id);
      return null;
    }

    // Per-test overrides take precedence over defaults.
    const override = window.__TAURI_MOCK_OVERRIDE__[cmd];
    if (override !== undefined) {
      return typeof override === "function" ? override(args) : override;
    }

    const handler = MOCK_RESPONSES[cmd];
    if (handler) {
      return handler(args);
    }

    console.warn("[Tauri IPC Mock] Unhandled command:", cmd, args);
    return null;
  };

  window.__TAURI_MOCK_EMIT__ = (event, payload) => {
    const set = listeners.get(event);
    if (set) {
      for (const callbackWrapper of set) {
        const handlerId = callbackWrapper.handlerId || 0;
        callbackWrapper({ event, payload, id: handlerId });
      }
    }
  };

  // Keep compatibility with legacy code
  window.__emitMockEvent = window.__TAURI_MOCK_EMIT__;
})();`;

// Maintain backward compatibility for imports from fixtures/browser.fixture.ts
export const TAURI_MOCK_SCRIPT = setupTauriMocks;

/**
 * Playwright helper to emit a mocked backend event on the page.
 */
export async function emitMockEvent(
  page: Page,
  eventName: string,
  payload?: any
): Promise<void> {
  await page.evaluate(
    ({ eventName, payload }) => {
      if (typeof (window as any).__TAURI_MOCK_EMIT__ === "function") {
        (window as any).__TAURI_MOCK_EMIT__(eventName, payload);
      } else if (typeof (window as any).__emitMockEvent === "function") {
        (window as any).__emitMockEvent(eventName, payload);
      } else {
        console.error("[Tauri IPC Mock Helper] window.__TAURI_MOCK_EMIT__ is not defined on the page.");
      }
    },
    { eventName, payload }
  );
}

/**
 * Override a mocked Tauri IPC command response for a specific test.
 *
 * This must be called BEFORE the page navigates (i.e. before the browser fixture's
 * `page.goto('/')`) so the override is in place when the app's init effects fire.
 * The helper installs an init script that sets `window.__TAURI_MOCK_OVERRIDE__[cmd]`,
 * which the mock `invoke` checks before falling back to `MOCK_RESPONSES`.
 *
 * Pass a plain value (object, null, etc.) or a function `(args) => value`.
 */
export async function overrideMockResponse(
  page: Page,
  cmd: string,
  value: any
): Promise<void> {
  await page.addInitScript(({ cmd, value }) => {
    (window as any).__TAURI_MOCK_OVERRIDE__ = (window as any).__TAURI_MOCK_OVERRIDE__ || {};
    (window as any).__TAURI_MOCK_OVERRIDE__[cmd] = value;
  }, { cmd, value });
}

/**
 * Override multiple mocked Tauri IPC command responses at once, before navigation.
 */
export async function overrideMockResponses(
  page: Page,
  overrides: Record<string, any>
): Promise<void> {
  await page.addInitScript(({ overrides }) => {
    (window as any).__TAURI_MOCK_OVERRIDE__ = (window as any).__TAURI_MOCK_OVERRIDE__ || {};
    for (const [cmd, value] of Object.entries(overrides)) {
      (window as any).__TAURI_MOCK_OVERRIDE__[cmd] = value;
    }
  }, { overrides });
}
