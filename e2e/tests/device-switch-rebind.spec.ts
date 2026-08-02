/**
 * Device-switch rebind review.
 *
 * Switching from a wide device (VoiceMeeter Insert, bindings on ch 3+4) to a
 * 2-channel device used to bounce off V7 in graph_policy.rs: the transaction
 * rolled back, the device never opened, and the canvas still showed the old
 * layout — so there was no way to learn what to rebind to without guessing.
 *
 * The picker now resolves it where the new capabilities are already known.
 */

import { expect, test, emitMockEvent } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

function device(id: string, name: string) {
  return {
    catalog_id: id,
    backend: "asio",
    juce_type_name: "ASIO",
    display_name: name,
    input_endpoint_id: null, output_endpoint_id: null, container_id: null,
    input_endpoint_name: null, output_endpoint_name: null,
    input_direct_sound_guid: null, output_direct_sound_guid: null,
    duplex: true, unavailable_reason: null,
  };
}

const WIDE = device("wide-device", "Voicemeeter Insert Virtual ASIO");
const NARROW = device("narrow-device", "Tiny Stereo Interface");

function capabilities(catalogId: string, channelCount: number) {
  return {
    catalog_id: catalogId,
    capability_revision: 3,
    input_channel_names: Array.from({ length: channelCount }, (_, i) => `Input ${i + 1}`),
    output_channel_names: Array.from({ length: channelCount }, (_, i) => `Output ${i + 1}`),
    sample_rates_hz: [48000],
    buffer_sizes_samples: [256],
    default_sample_rate_hz: 48000,
    default_buffer_size_samples: 256,
    has_control_panel: false,
    vm_profile: null,
    vm_observability: "unavailable",
    layout_fingerprint: `fp-${channelCount}`,
  };
}

/** Capability count is keyed by catalog_id so the two devices differ. */
async function installProbeMock(page: Page) {
  await page.evaluate(({ wide, narrow }) => {
    (window as any).__APPLIED__ = [];
    (window as any).__TAURI_MOCK_OVERRIDE__.probe_device = (args: any) => {
      const caps = args.descriptor.catalog_id === "wide-device" ? wide : narrow;
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__("audio-device-capabilities", caps);
      }, 0);
      return null;
    };
    (window as any).__TAURI_MOCK_OVERRIDE__.apply_audio_session = (args: any) => {
      (window as any).__APPLIED__.push(args.request.graph);
      return null;
    };
  }, { wide: capabilities("wide-device", 8), narrow: capabilities("narrow-device", 2) });
}

async function applyDevice(page: Page, name: RegExp) {
  const dialog = page.locator('div[role="dialog"]');
  await dialog.getByRole("option", { name }).click();
  await dialog.getByRole("button", { name: "[ apply device ]" }).click();
}

const lastAppliedGraph = (page: Page) =>
  page.evaluate(() => {
    const applied = (window as any).__APPLIED__;
    return applied[applied.length - 1];
  });

async function openPickerWithBothDevices(page: Page) {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.locator('button[title="ASIO Settings"]').click();
  const dialog = page.locator('div[role="dialog"]');
  await expect(dialog.getByText("no audio devices found")).toBeVisible();
  await installProbeMock(page);
  await emitMockEvent(page, "audio-device-catalog", { revision: 2, descriptors: [WIDE, NARROW] });
  return dialog;
}

test("switching to a narrower device offers a rebind instead of rolling back", async ({ page }) => {
  const dialog = await openPickerWithBothDevices(page);

  // Land on the wide device and move the I/O nodes onto ch 3+4.
  await applyDevice(page, /voicemeeter insert virtual asio/i);
  await dialog.getByRole("button", { name: "close settings" }).click();

  for (const nodeText of [/device input/i, /device output/i]) {
    await page.locator(".react-flow__node", { hasText: nodeText }).first().click({ button: "right" });
    await page.getByRole("button", { name: "configure channels" }).click();
    const picker = page.locator('[data-tour="port-config-dialog"]');
    await picker.locator('[data-channels="2,3"]').click();
    await picker.getByRole("button", { name: "[ save ]" }).click();
  }

  // Now switch to the 2-channel device: ch 3+4 cannot survive.
  await page.locator('button[title="ASIO Settings"]').click();
  await applyDevice(page, /tiny stereo interface/i);

  const review = dialog.locator('section[aria-label="rebind required"]');
  await expect(review).toBeVisible();
  await expect(review).toContainText("2 input and 2 output channels");
  // Both nodes listed, each showing the binding it is losing.
  await expect(review.locator("[data-remap-node]")).toHaveCount(2);
  await expect(review).toContainText("ch 3+4");

  // Proposal is pre-filled with the only pair this device has.
  const inputSelect = review.getByLabel("device input 1 binding");
  await expect(inputSelect).toHaveValue("stereo:0,1");

  await review.getByRole("button", { name: "[ rebind and apply ]" }).click();

  // One transaction carries the device and the corrected bindings.
  await expect.poll(async () => {
    const graph = await lastAppliedGraph(page);
    return graph?.nodes
      ?.filter((n: any) => n.type === "input" || n.type === "output")
      .map((n: any) => n.device_binding.channels.join("+"));
  }).toEqual(["0+1", "0+1"]);

  // The canvas adopts what the engine accepted, so nothing is left stale.
  await dialog.getByRole("button", { name: "close settings" }).click();
  await expect(page.locator('[data-binding-invalid="true"]')).toHaveCount(0);
  await expect(
    page.locator(".react-flow__node", { hasText: /device input/i }).first(),
  ).toContainText("ch 1+2");
});

test("a device that still fits applies with no review step", async ({ page }) => {
  const dialog = await openPickerWithBothDevices(page);
  await applyDevice(page, /voicemeeter insert virtual asio/i);

  // Default bindings are ch 1+2, which the wide device satisfies.
  await expect(dialog.locator('section[aria-label="rebind required"]')).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as any).__APPLIED__.length)).toBe(1);
});
