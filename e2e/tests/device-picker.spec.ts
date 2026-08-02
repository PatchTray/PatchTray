import { test as base, expect, type Page } from '@playwright/test';
import { TAURI_MOCK_SCRIPT, emitMockEvent } from '../mocks/tauri-ipc';

/**
 * General Device I/O — Phase 1 picker acceptance (docs/general-device-io-plan.md §9):
 *   (a) no devices → empty state, start blocked with V1 copy
 *   (b) capture-only / render-only rows hidden by default; disabled with V3 once revealed
 *   (c) different-container pairing attempt → V4 surfaced (mocked apply rejection)
 *   (d) duplicate friendly names with distinct endpoint IDs → two distinguishable rows
 *   (e) ASIO selection → probe → capabilities summary → apply payload shape
 *   (f) DirectSound selection → legacy / high latency note
 *
 * The catalog/capabilities are events, so tests drive them with emitMockEvent;
 * command outcomes are recorded through __TAURI_MOCK_OVERRIDE__ functions
 * installed after navigation (functions cannot cross addInitScript).
 */

const test = base.extend<{ mockOverrides: Record<string, any> }>({
  mockOverrides: async ({}, use) => {
    await use({});
  },
  page: async ({ page, mockOverrides }, use) => {
    page.on('pageerror', (err) => {
      console.error(`[Browser PageError] ${err.message}\nStack: ${err.stack}`);
    });
    await page.addInitScript(TAURI_MOCK_SCRIPT);
    if (Object.keys(mockOverrides).length > 0) {
      await page.addInitScript((overrides) => {
        (window as any).__TAURI_MOCK_OVERRIDE__ = (window as any).__TAURI_MOCK_OVERRIDE__ || {};
        for (const [cmd, value] of Object.entries(overrides)) {
          (window as any).__TAURI_MOCK_OVERRIDE__[cmd] = value;
        }
      }, mockOverrides);
    }
    await page.goto('/');
    await page.waitForLoadState('load');
    await page.locator('header').waitFor({ state: 'visible', timeout: 15000 });
    await use(page);
  },
});

/* ─── Exact spec copy (§6) ─────────────────────────────────────────────── */

const V1 = 'Select a full-duplex audio device before starting audio.';
const V3 = 'PatchTray requires both input and output. This endpoint is capture-only or render-only.';
const V4 = 'Input and output must use endpoints from the same physical device; cross-device routing is not supported.';
const V19 = 'VoiceMeeter A1 is running at 48000 Hz, but PatchTray Insert is at 44100 Hz. Match the rates before opening Insert.';

/* ─── Fixtures ─────────────────────────────────────────────────────────── */

const FIRST_RUN_SETTINGS = {
  $schema:
    'https://raw.githubusercontent.com/PatchTray/PatchTray/main/json_schema/settings.schema.json',
  schema_version: 2,
  audio_device: null,
  preferences: {
    ui_scale: 100,
    start_with_windows: false,
    minimize_to_system_tray: true,
    hardware_acceleration: true,
  },
  plugin_directories: ['C:\\Program Files\\Common Files\\VST3'],
  setup: { completed: false, completed_at: null, skipped: false },
  tutorial: { completed: false, completed_at: null, skipped: false, current_step: 0 },
  active_preset: '',
};

const CONFIGURED_SETTINGS = {
  ...FIRST_RUN_SETTINGS,
  audio_device: {
    backend: 'asio',
    juce_type_name: 'ASIO',
    display_name: 'Focusrite USB ASIO',
    input_endpoint_id: null,
    output_endpoint_id: null,
    container_id: null,
    input_endpoint_name: null,
    output_endpoint_name: null,
    sample_rate_hz: 48000,
    buffer_size_samples: 256,
    auto_reconnect: true,
    last_layout_fingerprint: 'fp-e2e',
  },
  setup: { completed: true, completed_at: '2026-07-29T00:00:00Z', skipped: false },
};

const EXCLUSIVE_SETTINGS = {
  ...CONFIGURED_SETTINGS,
  audio_device: {
    backend: 'wasapi_exclusive',
    juce_type_name: 'Windows Audio (Exclusive Mode)',
    display_name: 'Speakers (Realtek High Definition Audio)',
    input_endpoint_id: '{endpoint-in-1}',
    output_endpoint_id: '{endpoint-out-1}',
    container_id: '{container-1}',
    input_endpoint_name: 'Microphone (Realtek High Definition Audio)',
    output_endpoint_name: 'Speakers (Realtek High Definition Audio)',
    sample_rate_hz: 48000,
    buffer_size_samples: 144,
    auto_reconnect: true,
    last_layout_fingerprint: 'fp-e2e',
  },
};

const EXCLUSIVE_256_SETTINGS = {
  ...EXCLUSIVE_SETTINGS,
  audio_device: {
    ...EXCLUSIVE_SETTINGS.audio_device,
    buffer_size_samples: 256,
  },
};

const POTATO_STARTUP_SETTINGS = {
  ...CONFIGURED_SETTINGS,
  audio_device: {
    ...CONFIGURED_SETTINGS.audio_device,
    display_name: 'Voicemeeter Potato Insert Virtual ASIO',
    sample_rate_hz: 48000,
    buffer_size_samples: 128,
    last_layout_fingerprint: 'fp-potato-e2e',
  },
  preferences: {
    ...CONFIGURED_SETTINGS.preferences,
    match_device_sample_rate_on_startup: true,
  },
};

const POTATO_STRICT_STARTUP_SETTINGS = {
  ...POTATO_STARTUP_SETTINGS,
  preferences: {
    ...POTATO_STARTUP_SETTINGS.preferences,
    match_device_sample_rate_on_startup: false,
  },
};

function asioDescriptor(overrides: Record<string, any> = {}) {
  return {
    catalog_id: 'asio-01',
    backend: 'asio',
    juce_type_name: 'ASIO',
    display_name: 'Focusrite USB ASIO',
    input_endpoint_id: null,
    output_endpoint_id: null,
    container_id: null,
    input_endpoint_name: null,
    output_endpoint_name: null,
    input_direct_sound_guid: null,
    output_direct_sound_guid: null,
    duplex: true,
    unavailable_reason: null,
    ...overrides,
  };
}

function splitDescriptor(backend: string, juceTypeName: string, overrides: Record<string, any> = {}) {
  return {
    catalog_id: 'split-01',
    backend,
    juce_type_name: juceTypeName,
    display_name: 'Speakers (Realtek High Definition Audio)',
    input_endpoint_id: '{endpoint-in-1}',
    output_endpoint_id: '{endpoint-out-1}',
    container_id: '{container-1}',
    input_endpoint_name: 'Microphone (Realtek High Definition Audio)',
    output_endpoint_name: 'Speakers (Realtek High Definition Audio)',
    input_direct_sound_guid: null,
    output_direct_sound_guid: null,
    duplex: true,
    unavailable_reason: null,
    ...overrides,
  };
}

/** Capabilities payload emitted by recording probe overrides. */
const PROBED_CAPS = {
  capability_revision: 7,
  input_channel_names: ['Input 1', 'Input 2'],
  output_channel_names: ['Output 1', 'Output 2'],
  sample_rates_hz: [44100, 48000],
  buffer_sizes_samples: [128, 256, 512],
  default_sample_rate_hz: 48000,
  default_buffer_size_samples: 256,
  has_control_panel: true,
  vm_profile: null,
  vm_observability: 'unavailable',
  layout_fingerprint: 'fp-e2e',
};

const EXCLUSIVE_CAPS = {
  ...PROBED_CAPS,
  buffer_sizes_samples: [144, 160, 256, 288, 480, 512],
  default_buffer_size_samples: 480,
};

const POTATO_CAPS = {
  ...PROBED_CAPS,
  input_channel_names: Array.from({ length: 34 }, (_, index) => `Input ${index + 1}`),
  output_channel_names: Array.from({ length: 34 }, (_, index) => `Output ${index + 1}`),
  default_buffer_size_samples: 128,
  vm_profile: 'potato_insert',
  vm_observability: 'connected',
  layout_fingerprint: 'fp-potato-e2e',
};

/* ─── Navigation helpers ───────────────────────────────────────────────── */

async function openSettingsDialog(page: Page) {
  await page.locator('button[title="ASIO Settings"]').click();
  const dialog = page.locator('div[role="dialog"]');
  await expect(dialog).toBeVisible();
  return dialog;
}

async function configureExactExclusiveStartup(
  page: Page,
  caps: Record<string, unknown> = EXCLUSIVE_CAPS,
) {
  await page.evaluate((exclusiveCaps) => {
    (window as any).__REC = {
      accept: [],
      apply: [],
      close: 0,
      settings: [],
    };
    const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
    overrides.probe_device = (args: any) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
          ...exclusiveCaps,
          catalog_id: args?.descriptor?.catalog_id ?? '',
        });
      }, 0);
      return null;
    };
    overrides.apply_audio_session = (args: any) => {
      (window as any).__REC.apply.push(args);
      const device = args.request.device;
      (window as any).__TAURI_MOCK_EMIT__('engine-event', {
        kind: 7,
        code: 0,
        message: JSON.stringify({
          status: 'Running',
          driver_name: device.display_name,
          sample_rate: device.sample_rate_hz,
          buffer_size: device.buffer_size_samples,
          backend: device.backend,
          juce_type_name: device.juce_type_name,
          input_endpoint_id: device.input_endpoint_id,
          output_endpoint_id: device.output_endpoint_id,
          container_id: device.container_id,
          session_generation: (window as any).__REC.apply.length + 1,
        }),
      });
      return null;
    };
    overrides.update_settings = (args: any) => {
      (window as any).__REC.settings.push(args);
      return { ...args.next, active_preset: '' };
    };
    overrides.accept_recovered_audio_format = (args: any) => {
      (window as any).__REC.accept.push(args);
      return args.recoveredDevice;
    };
    overrides.close_device = () => {
      (window as any).__REC.close += 1;
      return null;
    };
  }, caps);
}

async function enterWizard(page: Page) {
  await page.getByRole('button', { name: '[ start configuration ]', exact: true }).click();
  const dialog = page.locator('div[role="dialog"]');
  await expect(dialog.getByRole('heading', { name: /01\. audio device/ })).toBeVisible();
  return dialog;
}

/** The picker's default empty scan must land before tests emit a catalog,
 *  so listeners are guaranteed to be attached. */
async function waitForEmptyScan(page: Page) {
  await expect(page.getByText('no audio devices found')).toBeVisible();
}

/* ─── (a)(b) First-run wizard ──────────────────────────────────────────── */

test.describe('device picker — first-run wizard', () => {
  test.use({ mockOverrides: { get_settings: FIRST_RUN_SETTINGS } });

  test('(a) empty catalog shows a calm empty state and blocks next with the V1 copy', async ({
    page,
  }) => {
    const dialog = await enterWizard(page);
    await waitForEmptyScan(page);

    // No fake first entry: nothing selectable, nothing preselected.
    await expect(dialog.getByRole('option')).toHaveCount(0);

    // "Start" (advancing past the audio step) is blocked with exact V1 copy.
    await page.getByRole('button', { name: '[ next ]' }).click();
    await expect(page.locator('[role="alert"]').filter({ hasText: V1 })).toBeVisible();

    // §8.1.4: the empty catalog is skippable instead.
    await page.getByRole('button', { name: '[ skip ]' }).click();
    await expect(page.getByRole('heading', { name: /02\. ui scale/ })).toBeVisible();
  });

  test('(b) capture-only and render-only rows are hidden by default, and disabled with the V3 reason once revealed', async ({
    page,
  }) => {
    const dialog = await enterWizard(page);
    await waitForEmptyScan(page);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'capture-only-1',
          display_name: 'Microphone (Realtek High Definition Audio)',
          output_endpoint_id: null,
          output_endpoint_name: null,
          duplex: false,
          unavailable_reason: 'capture_only',
        }),
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'render-only-1',
          input_endpoint_id: null,
          input_endpoint_name: null,
          duplex: false,
          unavailable_reason: 'render_only',
        }),
      ],
    });

    // Default-ON hiding: an all-unavailable catalog shows no rows at all and
    // lands on an empty state that offers an obvious way back to the full list.
    const toggle = dialog.getByRole('switch', { name: 'hide unavailable' });
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await expect(dialog.getByText(/every device found is unavailable/)).toBeVisible();
    await expect(dialog.getByRole('option')).toHaveCount(0);

    await dialog.getByRole('button', { name: '[ show unavailable ]' }).click();
    await expect(toggle).toHaveAttribute('aria-checked', 'false');

    const captureRow = dialog.getByRole('option', { name: /microphone \(realtek/i });
    const renderRow = dialog.getByRole('option', { name: /speakers \(realtek/i });
    await expect(captureRow).toBeVisible();
    await expect(renderRow).toBeVisible();
    await expect(captureRow).toBeDisabled();
    await expect(renderRow).toBeDisabled();

    // Presentation-only direction suffixes + the exact V3 reason on each row.
    await expect(captureRow).toContainText('(input)');
    await expect(renderRow).toContainText('(output)');
    await expect(dialog.getByText(V3)).toHaveCount(2);

    // A directional-only catalog is still the skip path, not a selection.
    await page.getByRole('button', { name: '[ next ]' }).click();
    await expect(page.locator('[role="alert"]').filter({ hasText: V1 })).toBeVisible();
  });
});

/* ─── (c)(d)(e)(f) Settings dialog ─────────────────────────────────────── */

test.describe('device picker — settings dialog', () => {
  test('(c) a different-container pairing rejection surfaces the V4 copy verbatim', async ({
    page,
  }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        splitDescriptor('wasapi_exclusive', 'Windows Audio (Exclusive Mode)', {
          catalog_id: 'wasapi-excl-1',
        }),
      ],
    });

    await dialog.getByRole('option', { name: /speakers \(realtek/i }).click();
    await expect(dialog.getByText('2 in · 2 out')).toBeVisible();

    // Exclusive modes must never submit the null/0 "device default" rate.
    // The picker displays the probed default as an explicit selection instead.
    const sampleRateSelect = dialog.locator('#device-picker-sample-rate');
    await expect(sampleRateSelect).toHaveValue('48000');
    await expect(sampleRateSelect.locator('option[value=""]')).toHaveCount(0);

    // The backend rejects the pairing at apply time (V4).
    await page.evaluate((v4) => {
      (window as any).__REC = { apply: [] };
      (window as any).__TAURI_MOCK_OVERRIDE__['apply_audio_session'] = (args: any) => {
        (window as any).__REC.apply.push(args);
        return Promise.reject(JSON.stringify({ code: 'V4', message: v4 }));
      };
    }, V4);

    await dialog.getByRole('button', { name: '[ apply device ]' }).click();
    await expect(dialog.locator('p[role="alert"]').filter({ hasText: V4 })).toBeVisible();
    await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);
    const appliedRate = await page.evaluate(
      () => (window as any).__REC.apply[0].request.device.sample_rate_hz,
    );
    expect(appliedRate).toBe(48000);
  });

  test('(d) duplicate friendly names render as two distinguishable selectable rows', async ({
    page,
  }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'dup-aaaa01',
          input_endpoint_id: '{endpoint-in-a}',
          output_endpoint_id: '{endpoint-out-a}',
          container_id: '{container-a}',
        }),
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'dup-bbbb02',
          input_endpoint_id: '{endpoint-in-b}',
          output_endpoint_id: '{endpoint-out-b}',
          container_id: '{container-b}',
        }),
      ],
    });

    const rows = dialog.getByRole('option', { name: /speakers \(realtek high definition audio\)/i });
    await expect(rows).toHaveCount(2);
    await expect(rows.nth(0)).toBeEnabled();
    await expect(rows.nth(1)).toBeEnabled();

    // Distinct catalog ids surface as subtle disambiguation tags.
    const firstText = await rows.nth(0).innerText();
    const secondText = await rows.nth(1).innerText();
    expect(firstText).toContain('#dup-aa');
    expect(secondText).toContain('#dup-bb');
    expect(firstText).not.toEqual(secondText);

    // Each row probes under its own catalog id.
    await page.evaluate((caps) => {
      (window as any).__REC = { probe: [] };
      (window as any).__TAURI_MOCK_OVERRIDE__['probe_device'] = (args: any) => {
        (window as any).__REC.probe.push(args);
        const d = args?.descriptor ?? {};
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: d.catalog_id ?? '',
          });
        }, 0);
        return null;
      };
    }, PROBED_CAPS);

    await rows.nth(1).click();
    await expect(dialog.getByText('2 in · 2 out')).toBeVisible();
    const probed = await page.evaluate(() =>
      (window as any).__REC.probe.map((args: any) => args.descriptor.catalog_id),
    );
    expect(probed).toEqual(['dup-bbbb02']);
  });

  test('(e) ASIO selection probes, summarizes, and applies with the session payload shape', async ({
    page,
  }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await page.evaluate((caps) => {
      (window as any).__REC = { probe: [], apply: [], settings: [] };
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides['probe_device'] = (args: any) => {
        (window as any).__REC.probe.push(args);
        const d = args?.descriptor ?? {};
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: d.catalog_id ?? '',
          });
        }, 0);
        return null;
      };
      overrides['update_settings'] = (args: any) => {
        (window as any).__REC.settings.push(args);
        return { ...(args?.next ?? {}), active_preset: '' };
      };
      overrides['apply_audio_session'] = (args: any) => {
        (window as any).__REC.apply.push(args);
        return null;
      };
    }, PROBED_CAPS);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [asioDescriptor()],
    });

    await dialog.getByRole('option', { name: /focusrite usb asio/i }).click();

    // Capability summary: counts, driver-reported names, panel availability.
    await expect(dialog.getByText('2 in · 2 out')).toBeVisible();
    await expect(dialog.getByText('Input 1 · Input 2')).toBeVisible();
    await expect(dialog.getByText('driver control panel')).toBeVisible();

    // ASIO: advertised dropdowns with a Device Default choice (§3.5).
    await dialog.locator('#device-picker-sample-rate').selectOption('44100');

    await dialog.getByRole('button', { name: '[ apply device ]' }).click();
    await expect(dialog.getByRole('option', { name: /focusrite usb asio/i })).toContainText('[ in use ]');

    const rec = await page.evaluate(() => (window as any).__REC);

    // Probe fired for exactly the selected descriptor (lazy, §3.2).
    expect(rec.probe).toHaveLength(1);
    expect(rec.probe[0].descriptor.catalog_id).toBe('asio-01');

    // Apply carries one complete device + graph transaction.
    expect(rec.apply).toHaveLength(1);
    expect(rec.apply[0].request.capability_revision).toBe(7);
    expect(rec.apply[0].request.device.backend).toBe('asio');
    expect(rec.apply[0].request.device.juce_type_name).toBe('ASIO');
    expect(rec.apply[0].request.device.display_name).toBe('Focusrite USB ASIO');
    expect(rec.apply[0].request.device.sample_rate_hz).toBe(44100);
    expect(rec.apply[0].request.device.buffer_size_samples).toBeNull();
    expect(rec.apply[0].request.device.last_layout_fingerprint).toBe('fp-e2e');
    expect(rec.apply[0].request.graph.nodes).toHaveLength(2);
    expect(rec.apply[0].request.graph.nodes[0].device_binding).toEqual({
      mode: 'stereo',
      channels: [0, 1],
    });
    expect(rec.apply[0].request.graph.nodes[1].device_binding).toEqual({
      mode: 'stereo',
      channels: [0, 1],
    });

    // The structured config is what update_settings persists.
    expect(rec.settings).toHaveLength(1);
    expect(rec.settings[0].next.audio_device.backend).toBe('asio');
    expect(rec.settings[0].next.audio_device.display_name).toBe('Focusrite USB ASIO');
    expect(rec.settings[0].next.active_preset).toBeUndefined();
  });

  test('(f) a DirectSound selection shows the legacy / high latency note', async ({ page }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        splitDescriptor('direct_sound', 'DirectSound', {
          catalog_id: 'ds-01',
          input_direct_sound_guid: '{ds-guid-in}',
          output_direct_sound_guid: '{ds-guid-out}',
        }),
      ],
    });

    // DirectSound groups last and is labeled as its own backend.
    await expect(dialog.getByRole('heading', { name: 'DirectSound' })).toBeVisible();

    await dialog.getByRole('option', { name: /speakers \(realtek/i }).click();
    await expect(dialog.getByText('2 in · 2 out')).toBeVisible();
    await expect(dialog.getByText(/legacy \/ high latency/)).toBeVisible();
  });

  test('unavailable rows are hidden by default and the toggle reveals them again', async ({
    page,
  }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        splitDescriptor('wasapi_shared', 'Windows Audio', { catalog_id: 'full-pair-1' }),
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'capture-only-1',
          display_name: 'Microphone (Realtek High Definition Audio)',
          output_endpoint_id: null,
          output_endpoint_name: null,
          duplex: false,
          unavailable_reason: 'capture_only',
        }),
      ],
    });

    const toggle = dialog.getByRole('switch', { name: 'hide unavailable' });
    await expect(toggle).toHaveAttribute('aria-checked', 'true');

    // A fresh picker shows only the usable pair, with an honest header count.
    // (The available pair's subtitle names its input endpoint, so the hidden
    // row is matched by its unique "(input)" direction suffix.)
    await expect(dialog.getByRole('option')).toHaveCount(1);
    await expect(
      dialog.getByRole('option', { name: /microphone \(realtek high definition audio\) \(input\)/i }),
    ).toHaveCount(0);
    await expect(dialog.getByText('1/2')).toBeVisible();

    // Toggle off: the directional endpoint returns, flagged and disabled.
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await expect(dialog.getByRole('option')).toHaveCount(2);
    await expect(
      dialog.getByRole('option', { name: /microphone \(realtek high definition audio\) \(input\)/i }),
    ).toBeDisabled();

    // And back on: hidden again.
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await expect(dialog.getByRole('option')).toHaveCount(1);
  });

  test('available rows float above unavailable ones within a backend group', async ({ page }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    // Unavailable endpoints listed FIRST in the catalog — the picker must
    // float the full-duplex pair above them once the filter is off.
    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'render-only-1',
          input_endpoint_id: null,
          input_endpoint_name: null,
          duplex: false,
          unavailable_reason: 'render_only',
        }),
        splitDescriptor('wasapi_shared', 'Windows Audio', {
          catalog_id: 'capture-only-1',
          display_name: 'Microphone (Realtek High Definition Audio)',
          output_endpoint_id: null,
          output_endpoint_name: null,
          duplex: false,
          unavailable_reason: 'capture_only',
        }),
        splitDescriptor('wasapi_shared', 'Windows Audio', { catalog_id: 'full-pair-1' }),
      ],
    });

    // Default hiding leaves only the usable pair (1 of 3 shown).
    await expect(dialog.getByRole('option')).toHaveCount(1);
    await expect(dialog.getByText('1/3')).toBeVisible();

    await dialog.getByRole('switch', { name: 'hide unavailable' }).click();

    const rows = dialog.getByRole('option');
    await expect(rows).toHaveCount(3);
    await expect(rows.nth(0)).toContainText('[ standby ]');
    await expect(rows.nth(1)).toContainText('[ unavailable ]');
    await expect(rows.nth(2)).toContainText('[ unavailable ]');
    // Stable within the unavailable class: catalog order (render before capture).
    await expect(rows.nth(1)).toContainText('(output)');
    await expect(rows.nth(2)).toContainText('(input)');
  });

  test('(g) V19 blocks a Potato rate mismatch before apply or persistence', async ({ page }) => {
    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await page.evaluate((caps) => {
      (window as any).__REC = { apply: 0, settings: 0 };
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.probe_device = (args: any) => {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: args.descriptor.catalog_id,
          });
        }, 0);
        return null;
      };
      overrides.apply_audio_session = () => {
        (window as any).__REC.apply += 1;
        return null;
      };
      overrides.update_settings = () => {
        (window as any).__REC.settings += 1;
        return null;
      };
    }, POTATO_CAPS);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 2,
      descriptors: [
        asioDescriptor({
          catalog_id: 'asio-potato',
          display_name: 'Voicemeeter Potato Insert Virtual ASIO',
        }),
      ],
    });
    await dialog.getByRole('option', { name: /voicemeeter potato insert virtual asio/i }).click();
    await expect(dialog.getByText('34 in · 34 out')).toBeVisible();

    await emitMockEvent(page, 'voicemeeter-observation', {
      status: 'connected',
      voicemeeter_type: 3,
      option_sample_rate_hz: 48000,
      a1_device_name: 'Focusrite USB ASIO',
      a1_sample_rate_hz: 48000,
      patch_insert: Array.from({ length: 34 }, () => false),
      observation_generation: 5,
    });

    await dialog.locator('#device-picker-sample-rate').selectOption('44100');
    await dialog.getByRole('button', { name: '[ apply device ]' }).click();
    await expect(dialog.locator('p[role="alert"]').filter({ hasText: V19 })).toBeVisible();
    await expect.poll(() => page.evaluate(() => (window as any).__REC)).toEqual({
      apply: 0,
      settings: 0,
    });
  });
});

test.describe('device picker — running-session cache reuse', () => {
  test.use({ mockOverrides: { get_settings: CONFIGURED_SETTINGS } });

  test('startup session validation surfaces V-code human copy without the JSON envelope', async ({
    page,
  }) => {
    await page.evaluate(({ caps, message }) => {
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.apply_audio_session = () =>
        Promise.reject(JSON.stringify({ code: 'V19', message }));
      overrides.probe_device = (args: any) => {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: args.descriptor.catalog_id,
          });
        }, 0);
        return null;
      };
    }, { caps: PROBED_CAPS, message: V19 });

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 7,
      descriptors: [asioDescriptor()],
    });

    const alert = page.getByRole('alert').filter({ hasText: V19 });
    await expect(alert).toBeVisible();
    await expect(alert).not.toContainText('"code"');
    await expect(alert).not.toContainText('failed to apply audio session');
  });

  test('opening Settings reuses the current catalog and capabilities without rescanning or probing', async ({
    page,
  }) => {
    await page.evaluate((caps) => {
      (window as any).__REC = { enumerate: 0, probe: 0 };
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.enumerate_devices = () => {
        (window as any).__REC.enumerate += 1;
        return null;
      };
      overrides.probe_device = (args: any) => {
        (window as any).__REC.probe += 1;
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: args.descriptor.catalog_id,
          });
        }, 0);
        return null;
      };
    }, PROBED_CAPS);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 7,
      descriptors: [asioDescriptor()],
    });
    await expect.poll(() => page.evaluate(() => (window as any).__REC.probe)).toBe(1);
    await page.waitForTimeout(50);
    await page.evaluate(() => {
      (window as any).__REC = { enumerate: 0, probe: 0 };
    });

    const dialog = await openSettingsDialog(page);
    await expect(dialog.getByText('2 in · 2 out')).toBeVisible();
    await expect(dialog.getByRole('option', { name: /focusrite usb asio/i })).toContainText('[ in use ]');
    await page.waitForTimeout(250);

    const afterOpen = await page.evaluate(() => (window as any).__REC);
    expect(afterOpen).toEqual({ enumerate: 0, probe: 0 });
  });
});

test.describe('device picker — advisory exclusive cadence policy', () => {
  test.use({ mockOverrides: { get_settings: EXCLUSIVE_SETTINGS } });

  test.describe('exact persisted format', () => {
    test.use({ mockOverrides: { get_settings: EXCLUSIVE_256_SETTINGS } });

    test('startup opens the persisted buffer exactly once without rewriting settings', async ({
      page,
    }) => {
      await configureExactExclusiveStartup(page);
      await emitMockEvent(page, 'audio-device-catalog', {
        revision: 21,
        descriptors: [splitDescriptor(
          'wasapi_exclusive',
          'Windows Audio (Exclusive Mode)',
        )],
      });

      await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);
      await page.waitForTimeout(350);
      const rec = await page.evaluate(() => (window as any).__REC);
      expect(rec.apply).toHaveLength(1);
      expect(rec.apply[0].request.device.sample_rate_hz).toBe(48000);
      expect(rec.apply[0].request.device.buffer_size_samples).toBe(256);
      expect(rec.settings).toHaveLength(0);
      expect(rec.accept).toHaveLength(0);
      expect(rec.close).toBe(0);
      await expect(page.getByText('[ active ]', { exact: true }).first()).toBeVisible();
      await expect(page.getByText('[ muted ]', { exact: true })).toHaveCount(0);
      await expect(page.getByRole('alert').filter({ hasText: 'cadence check' })).toHaveCount(0);
    });

    test('manual buffer changes apply and persist the exact selected value', async ({ page }) => {
      await configureExactExclusiveStartup(page);
      await emitMockEvent(page, 'audio-device-catalog', {
        revision: 22,
        descriptors: [splitDescriptor(
          'wasapi_exclusive',
          'Windows Audio (Exclusive Mode)',
        )],
      });
      await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);

      const dialog = await openSettingsDialog(page);
      await dialog.getByRole('option', { name: /speakers \(realtek/i }).click();
      await expect(dialog.getByText('2 in · 2 out')).toBeVisible();
      await dialog.locator('#device-picker-buffer-size').selectOption('288');
      await dialog.getByRole('button', { name: '[ apply device ]' }).click();

      await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(2);
      await expect.poll(() => page.evaluate(() => (window as any).__REC.settings.length)).toBe(1);
      const rec = await page.evaluate(() => (window as any).__REC);
      expect(rec.apply[1].request.device.sample_rate_hz).toBe(48000);
      expect(rec.apply[1].request.device.buffer_size_samples).toBe(288);
      expect(rec.settings[0].next.audio_device.sample_rate_hz).toBe(48000);
      expect(rec.settings[0].next.audio_device.buffer_size_samples).toBe(288);
      expect(rec.accept).toHaveLength(0);
      expect(rec.close).toBe(0);

      // The committed child transaction must not be resent by the graph effect.
      await page.waitForTimeout(900);
      await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(2);
    });

    test('instability stays advisory and toasts once until the actual format changes', async ({
      page,
    }) => {
      await configureExactExclusiveStartup(page);
      await emitMockEvent(page, 'audio-device-catalog', {
        revision: 23,
        descriptors: [splitDescriptor(
          'wasapi_exclusive',
          'Windows Audio (Exclusive Mode)',
        )],
      });
      await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);

      const emitRunning = async (
        bufferSize: number,
        errorCode?: string,
        errorMessage?: string,
      ) => emitMockEvent(page, 'engine-event', {
        kind: 7,
        code: 0,
        message: JSON.stringify({
          status: 'Running',
          driver_name: EXCLUSIVE_256_SETTINGS.audio_device.display_name,
          sample_rate: 48000,
          buffer_size: bufferSize,
          backend: 'wasapi_exclusive',
          juce_type_name: 'Windows Audio (Exclusive Mode)',
          input_endpoint_id: '{endpoint-in-1}',
          output_endpoint_id: '{endpoint-out-1}',
          container_id: '{container-1}',
          session_generation: 4,
          error_code: errorCode,
          retry_delay_ms: null,
          error_message: errorMessage,
        }),
      });

      const warning256 =
        'Audio instability detected at 48000 Hz / 256 samples. Increase the buffer size if you hear crackling or dropouts.';
      await emitRunning(256, 'V34', warning256);
      await emitRunning(256, 'V34', warning256);

      const instabilityAlerts = page.getByRole('alert').filter({
        hasText: 'audio instability detected at 48000 hz',
      });
      await expect(instabilityAlerts).toHaveCount(1);
      await expect(page.getByText('[ active ]', { exact: true }).first()).toBeVisible();
      await expect(page.getByText('[ muted ]', { exact: true })).toHaveCount(0);

      // A real format change re-arms the warning. Repeated warnings at that
      // format are still collapsed to one toast.
      await emitRunning(288);
      const warning288 =
        'Audio instability detected at 48000 Hz / 288 samples. Increase the buffer size if you hear crackling or dropouts.';
      await emitRunning(288, 'V34', warning288);
      await emitRunning(288, 'V34', warning288);
      await expect(instabilityAlerts).toHaveCount(2);

      // Returning to a previously warned buffer is still a real change and
      // begins a new format residency, so it receives one fresh warning.
      await emitRunning(256);
      await emitRunning(256, 'V34', warning256);
      await emitRunning(256, 'V34', warning256);
      await expect(instabilityAlerts).toHaveCount(3);

      const rec = await page.evaluate(() => (window as any).__REC);
      expect(rec.apply).toHaveLength(1);
      expect(rec.settings).toHaveLength(0);
      expect(rec.accept).toHaveLength(0);
      expect(rec.close).toBe(0);
    });
  });

  test('fresh startup repairs a no-longer-advertised saved buffer before applying', async ({
    page,
  }) => {
    await page.evaluate(({ caps, settings }) => {
      (window as any).__REC = { apply: [], settings: [] };
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.probe_device = (args: any) => {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: args.descriptor.catalog_id,
            capability_revision: 13,
            buffer_sizes_samples: [480, 512],
            default_buffer_size_samples: 480,
          });
        }, 0);
        return null;
      };
      overrides.apply_audio_session = (args: any) => {
        (window as any).__REC.apply.push(args);
        return null;
      };
      overrides.update_settings = (args: any) => {
        (window as any).__REC.settings.push(args);
        return { ...settings, ...args.next, audio_device: args.next.audio_device };
      };
    }, { caps: PROBED_CAPS, settings: EXCLUSIVE_SETTINGS });

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 13,
      descriptors: [splitDescriptor(
        'wasapi_exclusive',
        'Windows Audio (Exclusive Mode)',
      )],
    });

    await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);
    await expect.poll(() => page.evaluate(() => (window as any).__REC.settings.length)).toBe(1);
    const rec = await page.evaluate(() => (window as any).__REC);
    expect(rec.apply[0].request.device.sample_rate_hz).toBe(48000);
    expect(rec.apply[0].request.device.buffer_size_samples).toBe(480);
    expect(rec.settings[0].next.audio_device.sample_rate_hz).toBe(48000);
    expect(rec.settings[0].next.audio_device.buffer_size_samples).toBe(480);
    await expect(page.getByRole('alert')).toContainText(
      'saved 144-sample format is no longer advertised by the driver; started at 48000 hz / 480 samples and updated the saved device setting',
    );
  });
});

test.describe('device picker — startup sample-rate matching', () => {
  test.use({ mockOverrides: { get_settings: POTATO_STARTUP_SETTINGS } });

  test('default-on policy adopts live VoiceMeeter A1 rate and persists the accepted format', async ({
    page,
  }) => {
    await page.evaluate((caps) => {
      (window as any).__REC = { apply: [], settings: [] };
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.probe_device = (args: any) => {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: args.descriptor.catalog_id,
          });
          (window as any).__TAURI_MOCK_EMIT__('voicemeeter-observation', {
            status: 'connected',
            voicemeeter_type: 3,
            option_sample_rate_hz: 44100,
            a1_device_name: 'Focusrite USB ASIO',
            a1_sample_rate_hz: 44100,
            patch_insert: Array.from({ length: 34 }, () => false),
            observation_generation: 1,
          });
        }, 0);
        return null;
      };
      overrides.apply_audio_session = (args: any) => {
        (window as any).__REC.apply.push(args);
        return null;
      };
      overrides.update_settings = (args: any) => {
        (window as any).__REC.settings.push(args);
        return { ...args.next, active_preset: '' };
      };
    }, POTATO_CAPS);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 8,
      descriptors: [asioDescriptor({
        catalog_id: 'asio-potato',
        display_name: 'Voicemeeter Potato Insert Virtual ASIO',
      })],
    });

    await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);
    await expect.poll(() => page.evaluate(() => (window as any).__REC.settings.length)).toBe(1);
    const rec = await page.evaluate(() => (window as any).__REC);
    expect(rec.apply[0].request.device.sample_rate_hz).toBe(44100);
    expect(rec.apply[0].request.device.buffer_size_samples).toBe(128);
    expect(rec.settings[0].next.audio_device.sample_rate_hz).toBe(44100);
    expect(rec.settings[0].next.preferences.match_device_sample_rate_on_startup).toBe(true);

    const dialog = await openSettingsDialog(page);
    await expect(dialog.getByRole('switch', { name: 'match device sample rate on startup' }))
      .toHaveAttribute('aria-checked', 'true');
  });
});

/* ─── WIN-11 result-bearing apply ─────────────────────────────────────── */

test.describe('device picker — WIN-11 result-bearing apply', () => {
  test.use({ mockOverrides: { get_settings: CONFIGURED_SETTINGS } });

  test('persistence follows the correlated native result through pending, rejected, and committed phases', async ({
    page,
  }) => {
    const splitName = 'Speakers (Realtek High Definition Audio)';

    await page.evaluate(
      ({ caps, settings, splitName }) => {
        (window as any).__REC = { apply: [], settings: [], getSettings: 0, order: [] };
        (window as any).__APPLY = [];
        const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
        overrides.probe_device = (args: any) => {
          setTimeout(() => {
            (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
              ...caps,
              catalog_id: args.descriptor.catalog_id,
            });
          }, 0);
          return null;
        };
        overrides.get_settings = () => {
          (window as any).__REC.getSettings += 1;
          (window as any).__REC.order.push('get');
          return settings;
        };
        overrides.update_settings = (args: any) => {
          (window as any).__REC.settings.push(args);
          (window as any).__REC.order.push('update');
          return { ...(args?.next ?? {}), active_preset: '' };
        };
        // Only the user's candidate apply is deferred; startup applies for the
        // already-configured device resolve immediately.
        overrides.apply_audio_session = (args: any) => {
          (window as any).__REC.apply.push(args);
          if (args?.request?.device?.display_name === splitName) {
            return new Promise((resolve, reject) => {
              (window as any).__APPLY.push({ resolve, reject });
            });
          }
          return null;
        };
      },
      { caps: PROBED_CAPS, settings: CONFIGURED_SETTINGS, splitName },
    );

    const dialog = await openSettingsDialog(page);
    await waitForEmptyScan(page);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 9,
      descriptors: [
        asioDescriptor(),
        splitDescriptor('wasapi_exclusive', 'Windows Audio (Exclusive Mode)'),
      ],
    });

    // The committed device (from settings) is marked in use before any apply.
    await expect(dialog.getByRole('option', { name: /focusrite usb asio/i })).toContainText('[ in use ]');

    await dialog.getByRole('option', { name: /speakers \(realtek/i }).click();
    await expect(dialog.getByText('2 in · 2 out')).toBeVisible();

    // Drop startup/hydration noise before the user-driven phases.
    await page.evaluate(() => {
      (window as any).__REC = { apply: [], settings: [], getSettings: 0, order: [] };
    });

    /* Pending phase: the IPC stays open for the whole native transaction. */
    await dialog.getByRole('button', { name: '[ apply device ]' }).click();
    await expect.poll(() => page.evaluate(() => (window as any).__APPLY.length)).toBe(1);

    const applyingButton = dialog.getByRole('button', { name: '[ applying… ]' });
    await expect(applyingButton).toBeVisible();
    await expect(applyingButton).toBeDisabled();

    // Neither the settings snapshot nor the persistence call may run while
    // the transaction is pending.
    await expect.poll(() => page.evaluate(() => (window as any).__REC.getSettings)).toBe(0);
    await expect.poll(() => page.evaluate(() => (window as any).__REC.settings.length)).toBe(0);

    // The rollback device's unrelated Running state is observability only: it
    // must not resolve the correlated IPC nor authorize persistence.
    await emitMockEvent(page, 'engine-event', {
      kind: 7,
      code: 0,
      message: JSON.stringify({
        status: 'Running',
        driver_name: 'Focusrite USB ASIO',
        sample_rate: 48000,
        buffer_size: 256,
      }),
    });
    await expect(applyingButton).toBeVisible();
    await expect.poll(() => page.evaluate(() => (window as any).__REC.settings.length)).toBe(0);
    await expect.poll(() => page.evaluate(() => (window as any).__REC.getSettings)).toBe(0);

    /* Rejection phase: a failed native result never persists. */
    await page.evaluate(() => {
      (window as any).__APPLY[0].reject(
        JSON.stringify({
          code: 'device_open_failed',
          message: 'the endpoint is held by another driver',
        }),
      );
    });
    await expect(
      dialog.locator('p[role="alert"]').filter({ hasText: 'the endpoint is held by another driver' }),
    ).toBeVisible();

    const rejected = await page.evaluate(() => (window as any).__REC);
    expect(rejected.settings).toHaveLength(0);
    expect(rejected.getSettings).toBe(0);
    expect(rejected.order).toEqual([]);

    // The committed selection stays on the previous device.
    await expect(dialog.getByRole('option', { name: /focusrite usb asio/i })).toContainText('[ in use ]');
    await expect(dialog.getByRole('option', { name: /speakers \(realtek/i })).not.toContainText('[ in use ]');
    await expect(dialog.getByRole('button', { name: '[ apply device ]' })).toBeEnabled();

    /* Resolution phase: a committed result persists exactly once, from a
       fresh post-apply snapshot. */
    await dialog.getByRole('button', { name: '[ apply device ]' }).click();
    await expect.poll(() => page.evaluate(() => (window as any).__APPLY.length)).toBe(2);
    await page.evaluate(() => {
      (window as any).__APPLY[1].resolve(null);
    });

    await expect(dialog.getByRole('option', { name: /speakers \(realtek/i })).toContainText('[ in use ]');
    await expect(dialog.getByRole('option', { name: /focusrite usb asio/i })).not.toContainText('[ in use ]');
    await page.waitForTimeout(900);

    const committed = await page.evaluate(() => (window as any).__REC);
    expect(committed.apply).toHaveLength(2);
    expect(committed.getSettings).toBe(1);
    expect(committed.settings).toHaveLength(1);
    expect(committed.order).toEqual(['get', 'update']);
    expect(committed.settings[0].next.audio_device.display_name).toBe(splitName);
    expect(committed.settings[0].next.active_preset).toBeUndefined();
  });
});

test.describe('device picker — strict startup sample rate', () => {
  test.use({ mockOverrides: { get_settings: POTATO_STRICT_STARTUP_SETTINGS } });

  test('disabled policy retains the saved rate and the audio setting can be toggled on', async ({
    page,
  }) => {
    await page.evaluate((caps) => {
      (window as any).__REC = { apply: [], settings: [] };
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.probe_device = (args: any) => {
        setTimeout(() => {
          (window as any).__TAURI_MOCK_EMIT__('audio-device-capabilities', {
            ...caps,
            catalog_id: args.descriptor.catalog_id,
          });
          (window as any).__TAURI_MOCK_EMIT__('voicemeeter-observation', {
            status: 'connected',
            voicemeeter_type: 3,
            option_sample_rate_hz: 44100,
            a1_device_name: 'Focusrite USB ASIO',
            a1_sample_rate_hz: 44100,
            patch_insert: Array.from({ length: 34 }, () => false),
            observation_generation: 1,
          });
        }, 0);
        return null;
      };
      overrides.apply_audio_session = (args: any) => {
        (window as any).__REC.apply.push(args);
        return null;
      };
      overrides.update_settings = (args: any) => {
        (window as any).__REC.settings.push(args);
        return { ...args.next, active_preset: '' };
      };
    }, POTATO_CAPS);

    await emitMockEvent(page, 'audio-device-catalog', {
      revision: 8,
      descriptors: [asioDescriptor({
        catalog_id: 'asio-potato',
        display_name: 'Voicemeeter Potato Insert Virtual ASIO',
      })],
    });

    await expect.poll(() => page.evaluate(() => (window as any).__REC.apply.length)).toBe(1);
    const startup = await page.evaluate(() => (window as any).__REC);
    expect(startup.apply[0].request.device.sample_rate_hz).toBe(48000);
    expect(startup.settings).toHaveLength(0);

    const dialog = await openSettingsDialog(page);
    const toggle = dialog.getByRole('switch', { name: 'match device sample rate on startup' });
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await expect.poll(() => page.evaluate(() => (window as any).__REC.settings.length)).toBe(1);
    const saved = await page.evaluate(() => (window as any).__REC.settings[0]);
    expect(saved.next.preferences.match_device_sample_rate_on_startup).toBe(true);
  });
});
