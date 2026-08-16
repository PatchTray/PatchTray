import type { Page } from '@playwright/test';

/**
 * Self-executing script string to be injected into Playwright pages via page.addInitScript().
 * It mocks window.__TAURI_INTERNALS__ and window.__TAURI_EVENT_PLUGIN_INTERNALS__.
 */
export const setupTauriMocks = `(function setupTauriMocks() {
  let mainWindowBackgrounded = false;
  let pluginQuarantine = [];
  const pluginPathKey = (path) => String(path || "")
    .trim()
    .replaceAll("/", "\\\\")
    .replace(/\\\\+$/, "")
    .toLowerCase();
  const setMainWindowBackgrounded = (backgrounded) => {
    mainWindowBackgrounded = backgrounded;
    if (typeof window.__TAURI_MOCK_EMIT__ === "function") {
      window.__TAURI_MOCK_EMIT__("main-window-backgrounded", backgrounded);
    }
    return null;
  };
  const MOCK_RESPONSES = {
    "plugin:window|show": () => null,
    "plugin:window|is_visible": () => true,
    "plugin:webview|set_webview_zoom": () => null,
    hide_main_to_tray: () => setMainWindowBackgrounded(true),
    show_main_window: () => setMainWindowBackgrounded(false),
    get_main_window_backgrounded: () => mainWindowBackgrounded,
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
    // Stateful settings: served from / written to the authoritative
    // per-page document __TAURI_MOCK_SETTINGS_STATE__ (see below).
    get_settings: () => {
      const doc = cloneSettings(window.__TAURI_MOCK_SETTINGS_STATE__);
      // Load-time migration (mirrors the backend's deserialize_keybindings):
      // legacy pre-array single-binding-object entries become one-element
      // arrays, so seeds in either shape are served in the canonical form.
      doc.keybindings = normalizeKeybindings(doc.keybindings) ?? {};
      return doc;
    },
    // Mirrors the backend's patch semantics (src-tauri/src/settings.rs):
    // - keybindings: omitted/null preserves the persisted map, an empty
    //   object resets all overrides, and a map replaces it. Each command id
    //   maps to an array of 0..=2 bindings; an EMPTY ARRAY IS PRESERVED as a
    //   durable explicit unbind. Legacy single-binding-object entries are
    //   migrated to one-element arrays; entries that cannot round-trip the
    //   backend's validate_keybinding are dropped from their row (the row
    //   itself, even empty, is always kept).
    // - audio_device: a submitted config wins; null/absent carries the
    //   prior selection over unchanged.
    // - active_preset: backend-owned; carried over, never accepted.
    // Every raw request is captured on __TAURI_MOCK_LAST_UPDATE__ and
    // __TAURI_MOCK_UPDATE_LOG__ for deterministic payload assertions.
    update_settings: (args) => {
      const next = (args && args.next) || null;
      window.__TAURI_MOCK_UPDATE_LOG__.push(next);
      window.__TAURI_MOCK_LAST_UPDATE__ = next;
      const state = window.__TAURI_MOCK_SETTINGS_STATE__;
      if (!next) return cloneSettings(state);
      const merged = {
        ...next,
        audio_device:
          next.audio_device !== undefined && next.audio_device !== null
            ? next.audio_device
            : state.audio_device ?? null,
        keybindings: normalizeKeybindings(next.keybindings) ?? state.keybindings,
        active_preset: state.active_preset ?? "",
      };
      window.__TAURI_MOCK_SETTINGS_STATE__ = merged;
      return cloneSettings(merged);
    },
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
    list_plugin_quarantine: () => pluginQuarantine.map((record) => ({ ...record })),
    set_plugin_quarantine: (args) => {
      const path = String(args?.path || "").trim();
      if (!path) return null;
      const key = pluginPathKey(path);
      pluginQuarantine = pluginQuarantine.filter((record) => pluginPathKey(record.path) !== key);
      pluginQuarantine.push({
        path,
        fingerprint: "",
        probe_status: "manual",
        stage: "",
        reason: "plugin quarantined for future loads by user",
        updated_at_ms: Date.now(),
        manual: true,
      });
      return null;
    },
    clear_plugin_quarantine: (args) => {
      const key = pluginPathKey(args?.path);
      pluginQuarantine = pluginQuarantine.filter((record) => pluginPathKey(record.path) !== key);
      return null;
    },
    list_midi_inputs: () => ({
      revision: 1,
      inputs: [
        { identifier: "mock-midi-keyboard", name: "Mock MIDI Keyboard", protocol: "midi1", available: true },
      ],
    }),
    list_system_fonts: () => ["Geist", "Consolas", "Arial", "Courier New"],
    midi_panic: () => null,
    set_midi_control_bindings: (args) => ({
      applied_count: Array.isArray(args?.bindings) ? args.bindings.length : 0,
      issues: [],
    }),
    start_midi_learn: () => null,
    cancel_midi_learn: () => null,
    retry_midi_learn: () => null,
    set_node_runtime_control: () => null,
    close_device: () => null,
    load_plugin: () => null,
    get_plugin_state: () => null,
    set_plugin_state: () => null,
    get_plugin_params: () => null,
    set_param: () => null,
    open_plugin_editor: () => null,
    close_plugin_editor: () => null,
    // The backend persists the submitted graph and then emits the
    // "preset-saved" event the app awaits before completing the save flow
    // (mirrors the backend contract; the app times out after 10s without it).
    // Tests that need a custom store still override this command.
    save_preset: (args) => {
      const name = args && typeof args.name === "string" ? args.name : "";
      setTimeout(() => {
        if (typeof window.__TAURI_MOCK_EMIT__ === "function") {
          window.__TAURI_MOCK_EMIT__("preset-saved", { ok: true, name });
        }
      }, 0);
      return null;
    },
    load_preset: () => ({ graph: '{"nodes":[],"connections":[]}', apply_error: null }),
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
    // Live engine state capture (graph commands): answers one chunk per
    // requested plugin ID. Tests may override to simulate busy/timeout errors.
    capture_plugin_states: (args) => {
      const nodeIds = Array.isArray(args?.nodeIds) ? args.nodeIds : [];
      const states = {};
      for (const id of nodeIds) {
        states[id] = "mock-state-" + id;
      }
      return states;
    },
  };

  // Shared in-memory mock clipboard for the clipboard-manager plugin IPC.
  window.__TAURI_MOCK_CLIPBOARD__ = "";

  // ─── Stateful settings document (persisted keybindings support) ─────────
  // The authoritative settings document served by get_settings and written by
  // update_settings. Per-page: recreated on every navigation, so tests seed it
  // through seedMockSettings (an init script) before the app boots.
  // The "||= default" guard keeps a pre-seeded document from being clobbered
  // if an init script ever runs before this one.
  const defaultSettingsDocument = () => ({
    $schema: "https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json",
    schema_version: 2,
    audio_device: null,
    preferences: {
      ui_scale: 100,
      start_with_windows: false,
      minimize_to_system_tray: true,
      hardware_acceleration: true,
      match_device_sample_rate_on_startup: true,
      font_family_ui: "",
      font_family_mono: "",
      font_size: "default",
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
    keybindings: {},
    active_preset: "",
  });

  window.__TAURI_MOCK_SETTINGS_STATE__ = window.__TAURI_MOCK_SETTINGS_STATE__ || defaultSettingsDocument();
  // Raw update_settings payloads, in call order, for deterministic assertions.
  window.__TAURI_MOCK_UPDATE_LOG__ = window.__TAURI_MOCK_UPDATE_LOG__ || [];
  window.__TAURI_MOCK_LAST_UPDATE__ = window.__TAURI_MOCK_LAST_UPDATE__ || null;
  // Every raw invoke, in call order: { cmd, args } pairs for deterministic
  // assertions on commands the stateful settings helpers cannot observe
  // (save_preset, open/close_plugin_editor, …). Tests snapshot the log length
  // to assert "no new invocation happened".
  window.__TAURI_MOCK_INVOKE_LOG__ = window.__TAURI_MOCK_INVOKE_LOG__ || [];

  const cloneSettings = (value) => JSON.parse(JSON.stringify(value));

  // Convert a submitted keybindings value into the persisted map, mirroring
  // the backend's validate_keybinding rules (exactly one of code/key per
  // binding; mod clamped to the 0..15 bitmask; shift kept only when boolean).
  // Returns null when the submitted value is absent/null (patch semantics:
  // preserve prior). Each command id maps to an ARRAY of 0..=2 bindings; an
  // empty array is a durable explicit unbind and is always preserved. A
  // legacy single-binding-object entry (pre-array documents) is migrated to a
  // one-element array. Invalid bindings are dropped from their row.
  const normalizeKeybindings = (raw) => {
    if (raw === undefined || raw === null) return null;
    const normalized = {};
    for (const [commandId, value] of Object.entries(raw)) {
      const entries = Array.isArray(value) ? value : [value];
      const row = [];
      for (const binding of entries) {
        if (!binding || typeof binding !== "object" || Array.isArray(binding)) continue;
        const hasCode = typeof binding.code === "string" && binding.code.length > 0;
        const hasKey = typeof binding.key === "string" && binding.key.length > 0;
        if (hasCode === hasKey) continue; // backend: exactly one of code/key
        const entry = {};
        if (hasCode) entry.code = binding.code;
        else entry.key = binding.key;
        if (typeof binding.mod === "number") entry.mod = Math.min(15, Math.max(0, Math.trunc(binding.mod)));
        if (typeof binding.shift === "boolean") entry.shift = binding.shift;
        row.push(entry);
      }
      // Always keep the row: an empty array explicitly unbinds the command.
      normalized[commandId] = row.slice(0, 2); // backend caps rows at 2
    }
    return normalized;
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
    // Record every raw invocation (before overrides) so tests can assert on
    // commands the stateful helpers do not cover.
    window.__TAURI_MOCK_INVOKE_LOG__.push({ cmd, args });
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

    // Clipboard-manager plugin IPC backed by the shared mock clipboard string.
    // Argument shapes mirror @tauri-apps/plugin-clipboard-manager: write_text
    // receives { text, label? }, read_text receives no arguments.
    if (cmd === "plugin:clipboard-manager|write_text") {
      window.__TAURI_MOCK_CLIPBOARD__ = typeof args?.text === "string" ? args.text : "";
      return null;
    }
    if (cmd === "plugin:clipboard-manager|read_text") {
      return window.__TAURI_MOCK_CLIPBOARD__ ?? "";
    }

    // Opener plugin: no browser is launched under test. The raw invocation is
    // already in __TAURI_MOCK_INVOKE_LOG__, so tests assert on the url there.
    if (cmd === "plugin:opener|open_url") {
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

/**
 * Seed the mock's persisted settings document before the app boots.
 *
 * Top-level keys of `patch` replace the corresponding keys of the default
 * document served by the stateful `get_settings` (e.g.
 * `{ keybindings: { duplicate: [{ code: "KeyG", mod: 5 }] } }`; an empty
 * array seeds a durable explicit unbind). Legacy single-binding-object
 * entries are migrated to one-element arrays when served.
 * Register an init script, so call BEFORE navigation (or before a
 * `page.reload()`) for the patch to be visible when the app reads settings.
 */
export async function seedMockSettings(
  page: Page,
  patch: Record<string, any>
): Promise<void> {
  await page.addInitScript(({ patch }) => {
    const w = window as any;
    w.__TAURI_MOCK_SETTINGS_STATE__ = w.__TAURI_MOCK_SETTINGS_STATE__ || {};
    for (const [key, value] of Object.entries(patch)) {
      if (value === undefined) continue;
      w.__TAURI_MOCK_SETTINGS_STATE__[key] = value;
    }
  }, { patch });
}

/** Read the mock's current persisted settings document. */
export async function getMockSettingsState(page: Page): Promise<any> {
  return page.evaluate(() => {
    const state = (window as any).__TAURI_MOCK_SETTINGS_STATE__ ?? null;
    return JSON.parse(JSON.stringify(state));
  });
}

/** Read the raw `next` payload of the most recent `update_settings` call. */
export async function getMockLastUpdate(page: Page): Promise<any> {
  return page.evaluate(() => {
    const update = (window as any).__TAURI_MOCK_LAST_UPDATE__ ?? null;
    return JSON.parse(JSON.stringify(update));
  });
}

/** Read every raw `next` payload captured from `update_settings`, in order. */
export async function getMockUpdateLog(page: Page): Promise<any[]> {
  return page.evaluate(() => {
    const log = (window as any).__TAURI_MOCK_UPDATE_LOG__ ?? [];
    return JSON.parse(JSON.stringify(log));
  });
}

/**
 * Read every raw invoke recorded by the mock, in call order:
 * `Array<{ cmd: string; args: any }>`.
 */
export async function getMockInvokeLog(page: Page): Promise<Array<{ cmd: string; args: any }>> {
  return page.evaluate(() => {
    const log = (window as any).__TAURI_MOCK_INVOKE_LOG__ ?? [];
    return JSON.parse(JSON.stringify(log));
  });
}

/** Current catalog request token for a plugin node, if its base request ran. */
export async function getLatestMockPluginParamRequestToken(
  page: Page,
  nodeId: string,
): Promise<string | null> {
  const log = await getMockInvokeLog(page);
  for (let index = log.length - 1; index >= 0; index -= 1) {
    const request = log[index];
    if (
      request.cmd === "get_plugin_params" &&
      request.args?.nodeId === nodeId &&
      !Array.isArray(request.args?.hydrateParamIds)
    ) {
      return typeof request.args?.requestToken === "string"
        ? request.args.requestToken
        : null;
    }
  }
  return null;
}

/**
 * Count invocations of one command since the page booted (or since a test
 * replaced the log via `page.evaluate`).
 */
export async function countMockInvokes(page: Page, cmd: string): Promise<number> {
  return page.evaluate((target) => {
    const log = (window as any).__TAURI_MOCK_INVOKE_LOG__ ?? [];
    return log.filter((entry: { cmd: string }) => entry.cmd === target).length;
  }, cmd);
}
