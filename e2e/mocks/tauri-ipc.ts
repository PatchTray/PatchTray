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
    send_command: () => null,
    get_license_info: () => ({
      edition: "Pro",
      is_pro: true,
      customer_name: "Test User",
      customer_email: "test@example.com",
      product_name: "PatchTray Pro",
      status: "valid",
      last_verified_at: Date.now(),
    }),
    activate_license: () => ({
      edition: "Pro",
      is_pro: true,
      customer_name: "Test User",
      customer_email: "test@example.com",
      product_name: "PatchTray Pro",
      status: "valid",
      last_verified_at: Date.now(),
    }),
    deactivate_license: () => null,
    set_minimize_to_tray: () => null,
    get_settings: () => ({
      $schema: "https://raw.githubusercontent.com/CyR1en/PatchTray/main/json_schema/settings.schema.json",
      selected_device: "",
      preferences: {
        ui_scale: 100,
        start_with_windows: false,
        minimize_to_system_tray: true,
        hardware_acceleration: true,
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
    update_settings: (args) => args?.next ?? {
      $schema: "https://raw.githubusercontent.com/CyR1en/PatchTray/main/json_schema/settings.schema.json",
      selected_device: "",
      preferences: {
        ui_scale: 100,
        start_with_windows: false,
        minimize_to_system_tray: true,
        hardware_acceleration: true,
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
    },
    enumerate_devices: () => null,
    open_device: () => null,
    close_device: () => null,
    load_plugin: () => null,
    get_plugin_state: () => null,
    set_plugin_state: () => null,
    get_plugin_params: () => null,
    set_param: () => null,
    open_plugin_editor: () => null,
    close_plugin_editor: () => null,
    set_graph: () => null,
    save_preset: () => null,
    load_preset: () => '{"nodes":[],"edges":[]}',
    list_presets: () => ["Default", "Vocal Chain", "Guitar Rig"],
    delete_preset: () => null,
    scan_vst3_plugins: () => [
      { name: "ReaEQ", developer: "Cockos", category: "Fx|EQ", path: "C:\\\\VST3\\\\ReaEQ.vst3" },
      { name: "ReaComp", developer: "Cockos", category: "Fx|Dynamics", path: "C:\\\\VST3\\\\ReaComp.vst3" },
    ],
    pick_folder: () => "C:\\\\VST3",
  };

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

  window.__TAURI_INTERNALS__.invoke = async (cmd, args = {}) => {
    if (cmd === "plugin:event|listen") {
      return handleListen(args.event, args.handler);
    }
    if (cmd === "plugin:event|unlisten") {
      const id = args.eventId !== undefined ? args.eventId : args.id;
      handleUnlisten(args.event, id);
      return null;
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
