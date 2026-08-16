import { expect, test, emitMockEvent } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

test.describe.configure({ mode: "serial" });

const descriptor = {
  catalog_id: "vm-insert",
  backend: "asio",
  juce_type_name: "ASIO",
  display_name: "Voicemeeter Insert Virtual ASIO",
  input_endpoint_id: null,
  output_endpoint_id: null,
  container_id: null,
  input_endpoint_name: null,
  output_endpoint_name: null,
  input_direct_sound_guid: null,
  output_direct_sound_guid: null,
  duplex: true,
  unavailable_reason: null,
};

async function configure(page: Page, count: number, type: 2 | 3, expectedWarning?: string) {
  await page.locator('button[title="ASIO Settings"]').click();
  await page.evaluate(({ count }) => {
    (window as any).__TAURI_MOCK_OVERRIDE__.probe_device = () => {
      setTimeout(() => (window as any).__TAURI_MOCK_EMIT__("audio-device-capabilities", {
        catalog_id: "vm-insert", capability_revision: 3,
        input_channel_names: Array.from({ length: count }, (_, i) => `Input ${i + 1}`),
        output_channel_names: Array.from({ length: count }, (_, i) => `Output ${i + 1}`),
        sample_rates_hz: [48000], buffer_sizes_samples: [256],
        default_sample_rate_hz: 48000, default_buffer_size_samples: 256,
        has_control_panel: false,
        vm_profile: count === 34 ? "potato_insert" : "banana_insert",
        vm_observability: "connected", layout_fingerprint: `vm-${count}`,
      }), 0);
      return null;
    };
  }, { count });
  await emitMockEvent(page, "audio-device-catalog", { revision: 3, descriptors: [descriptor] });
  await page.getByRole("option", { name: /voicemeeter insert virtual asio/i }).click();
  // Tauri's listen() registration is asynchronous. Under a busy full-suite
  // worker the observation can otherwise be emitted before App's listener is
  // installed, leaving the picker with its profile-derived labels and no V21
  // warning. Wait for both consumers before publishing the live observation.
  await page.waitForFunction(() => {
    const listeners = (window as any).__TAURI_MOCK_LISTENERS__ as Map<string, unknown> | undefined;
    return listeners?.has("voicemeeter-observation") && listeners.has("audio-device-capabilities");
  });
  await emitMockEvent(page, "voicemeeter-observation", {
    status: "connected", voicemeeter_type: type, option_sample_rate_hz: 48000,
    a1_device_name: "A1", a1_sample_rate_hz: 48000,
    patch_insert: Array(count).fill(true), observation_generation: 1,
  });
  await page.getByRole("button", { name: "[ apply device ]" }).click();
  // App learns the probed capabilities only when the apply callback commits,
  // so the V21 toast is created at this boundary (not when the observation is
  // emitted). Assert before closing the dialog or waiting through its 7s TTL.
  if (expectedWarning) await expect(page.getByText(expectedWarning)).toBeVisible();
  await page.getByRole("button", { name: "close settings" }).click();
  const inputNode = page.locator(".react-flow__node", { hasText: /device input/i }).first();
  await inputNode.click({ button: "right" });
  await page.getByRole("button", { name: "configure channels" }).click();
  return page.locator('[data-tour="port-config-dialog"]');
}

test("pins all 22 Banana indices in the port picker", async ({ page }) => {
  const picker = await configure(page, 22, 2);
  const expected = ["HW1", "HW2", "HW3", "VAIO 1/2", "VAIO 3/4", "VAIO 5/6", "VAIO 7/8", "AUX 1/2", "AUX 3/4", "AUX 5/6", "AUX 7/8"];
  await expect(picker.locator("[data-channels]")).toHaveCount(11);
  for (let pair = 0; pair < expected.length; pair++) {
    await expect(picker.locator(`[data-channels="${pair * 2},${pair * 2 + 1}"]`)).toContainText(expected[pair].toLowerCase());
  }
});

test("pins all 34 Potato indices in the port picker", async ({ page }) => {
  const picker = await configure(page, 34, 3);
  const expected = ["HW1", "HW2", "HW3", "HW4", "HW5", "VAIO 1/2", "VAIO 3/4", "VAIO 5/6", "VAIO 7/8", "AUX 1/2", "AUX 3/4", "AUX 5/6", "AUX 7/8", "VAIO3 1/2", "VAIO3 3/4", "VAIO3 5/6", "VAIO3 7/8"];
  await expect(picker.locator("[data-channels]")).toHaveCount(17);
  for (let pair = 0; pair < expected.length; pair++) {
    await expect(picker.locator(`[data-channels="${pair * 2},${pair * 2 + 1}"]`)).toContainText(expected[pair].toLowerCase());
  }
});

test("VoiceMeeter observations cannot starve a pending graph apply", async ({ page }) => {
  const picker = await configure(page, 34, 3);

  // Let device setup's initial graph submission finish, then count only the
  // binding edit below. VoiceMeeter Remote observations arrive more often than
  // the graph debounce and previously cancelled that submission indefinitely.
  await page.waitForTimeout(850);
  await page.evaluate(() => {
    (window as any).__VM_SESSION_APPLY_COUNT__ = 0;
    (window as any).__VM_LAST_SESSION_APPLY__ = null;
    (window as any).__TAURI_MOCK_OVERRIDE__.apply_audio_session = (args: unknown) => {
      (window as any).__VM_SESSION_APPLY_COUNT__ += 1;
      (window as any).__VM_LAST_SESSION_APPLY__ = args;
      return null;
    };
  });

  await picker.locator('[data-channels="2,3"]').click();
  await picker.getByRole("button", { name: "[ save ]" }).click();

  await page.evaluate(async () => {
    for (let generation = 2; generation <= 13; generation += 1) {
      (window as any).__TAURI_MOCK_EMIT__("voicemeeter-observation", {
        status: "connected",
        voicemeeter_type: 3,
        option_sample_rate_hz: 48000,
        a1_device_name: "A1",
        a1_sample_rate_hz: 48000,
        patch_insert: Array(34).fill(true),
        observation_generation: generation,
      });
      await new Promise((resolve) => setTimeout(resolve, 90));
    }
  });

  const applied = await page.evaluate(() => ({
    count: (window as any).__VM_SESSION_APPLY_COUNT__,
    request: (window as any).__VM_LAST_SESSION_APPLY__,
  }));
  expect(applied.count).toBe(1);
  const inputNode = applied.request.request.graph.nodes.find((node: any) => node.type === "input");
  expect(inputNode.device_binding).toEqual({ mode: "stereo", channels: [2, 3] });
});

test("a stopped VoiceMeeter engine never sends a session transaction", async ({ page }) => {
  await configure(page, 34, 3);
  await page.waitForTimeout(850);
  await page.evaluate(() => {
    (window as any).__VM_APPLY_AFTER_STOP__ = 0;
    (window as any).__TAURI_MOCK_OVERRIDE__.apply_audio_session = () => {
      (window as any).__VM_APPLY_AFTER_STOP__ += 1;
      return null;
    };
  });

  // V17: Option.sr == 0. The observation is a dependency of the session-apply
  // effect (the startup rate decision reads it), so the engine stopping would
  // otherwise schedule an apply straight into the dead engine — tearing down the
  // session the native gate is deliberately holding muted.
  await emitMockEvent(page, "voicemeeter-observation", {
    status: "disconnected",
    voicemeeter_type: null,
    option_sample_rate_hz: 0,
    a1_device_name: null,
    a1_sample_rate_hz: null,
    patch_insert: [],
    observation_generation: 2,
  });
  await page.waitForTimeout(1200);

  expect(await page.evaluate(() => (window as any).__VM_APPLY_AFTER_STOP__)).toBe(0);

  // The engine returning is the native gate's recovery, not a reason to send a
  // transaction: doing so races VoiceMeeter's startup and fails the driver open.
  await emitMockEvent(page, "voicemeeter-observation", {
    status: "connected",
    voicemeeter_type: 3,
    option_sample_rate_hz: 48000,
    a1_device_name: "A1",
    a1_sample_rate_hz: 48000,
    patch_insert: Array(34).fill(true),
    observation_generation: 3,
  });
  await page.waitForTimeout(1200);

  expect(await page.evaluate(() => (window as any).__VM_APPLY_AFTER_STOP__)).toBe(0);
});

test("a graph edit made while the engine was down still applies on recovery", async ({ page }) => {
  const picker = await configure(page, 34, 3);
  await page.waitForTimeout(850);
  await page.evaluate(() => {
    (window as any).__VM_RECOVERY_APPLY__ = 0;
    (window as any).__VM_RECOVERY_LAST__ = null;
    (window as any).__TAURI_MOCK_OVERRIDE__.apply_audio_session = (args: unknown) => {
      (window as any).__VM_RECOVERY_APPLY__ += 1;
      (window as any).__VM_RECOVERY_LAST__ = args;
      return null;
    };
  });

  await emitMockEvent(page, "voicemeeter-observation", {
    status: "disconnected",
    voicemeeter_type: null,
    option_sample_rate_hz: 0,
    a1_device_name: null,
    a1_sample_rate_hz: null,
    patch_insert: [],
    observation_generation: 2,
  });

  // Edit the binding while the engine is down. The recovery skip must not
  // swallow a real change.
  await picker.locator('[data-channels="2,3"]').click();
  await picker.getByRole("button", { name: "[ save ]" }).click();
  await page.waitForTimeout(1000);
  expect(await page.evaluate(() => (window as any).__VM_RECOVERY_APPLY__)).toBe(0);

  await emitMockEvent(page, "voicemeeter-observation", {
    status: "connected",
    voicemeeter_type: 3,
    option_sample_rate_hz: 48000,
    a1_device_name: "A1",
    a1_sample_rate_hz: 48000,
    patch_insert: Array(34).fill(true),
    observation_generation: 3,
  });
  await page.waitForTimeout(1200);

  const applied = await page.evaluate(() => ({
    count: (window as any).__VM_RECOVERY_APPLY__,
    request: (window as any).__VM_RECOVERY_LAST__,
  }));
  expect(applied.count).toBe(1);
  const inputNode = applied.request.request.graph.nodes.find((node: any) => node.type === "input");
  expect(inputNode.device_binding).toEqual({ mode: "stereo", channels: [2, 3] });
});

test("Remote edition/count mismatch emits exact V21 and disables mapped labels", async ({ page }) => {
  const warning = "VoiceMeeter reported Potato, but Insert exposed 22 inputs / 22 outputs. Strip labels are disabled; verify channels by number.";
  const picker = await configure(page, 22, 3, warning);
  await expect(picker.locator('[data-channels="0,1"]')).toContainText("input 1 (ch 1)");
});
