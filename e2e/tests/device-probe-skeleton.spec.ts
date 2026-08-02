/**
 * Probing placeholder for the capability panel.
 *
 * Selecting a device used to unmount the whole capabilities section and
 * replace it with a one-line "probing…" note, so the inspector rail collapsed
 * and sprang back when the probe landed. It now renders a same-shape skeleton.
 *
 * The assertion that matters is the height delta between probing and ready:
 * that is the layout shift the user sees, and it is what regresses if the two
 * renderings drift apart.
 */

import { expect, test, emitMockEvent } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

const descriptor = {
  catalog_id: "probe-skeleton-device",
  backend: "asio",
  juce_type_name: "ASIO",
  display_name: "Multi I/O Test Device",
  input_endpoint_id: null, output_endpoint_id: null, container_id: null,
  input_endpoint_name: null, output_endpoint_name: null,
  input_direct_sound_guid: null, output_direct_sound_guid: null,
  duplex: true, unavailable_reason: null,
};

function capabilities(channelCount: number) {
  return {
    catalog_id: descriptor.catalog_id,
    capability_revision: 3,
    input_channel_names: Array.from({ length: channelCount }, (_, i) => `Input ${i + 1}`),
    output_channel_names: Array.from({ length: channelCount }, (_, i) => `Output ${i + 1}`),
    sample_rates_hz: [44100, 48000],
    buffer_sizes_samples: [128, 256, 512],
    default_sample_rate_hz: 48000,
    default_buffer_size_samples: 256,
    has_control_panel: false,
    vm_profile: null,
    vm_observability: "unavailable",
    layout_fingerprint: `probe-${channelCount}`,
  };
}

const rail = (page: Page) => page.locator('aside[aria-label="device configuration"]');
const railHeight = (page: Page) => rail(page).evaluate((el) => el.scrollHeight);

/** Opens settings with a probe that stays pending until explicitly resolved. */
async function openWithHeldProbe(page: Page, channelCount: number) {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.locator('button[title="ASIO Settings"]').click();
  const dialog = page.locator('div[role="dialog"]');
  await expect(dialog.getByText("no audio devices found")).toBeVisible();

  await page.evaluate((caps) => {
    (window as any).__RESOLVE_PROBE__ = null;
    (window as any).__TAURI_MOCK_OVERRIDE__.probe_device = (args: any) => {
      (window as any).__RESOLVE_PROBE__ = () => {
        (window as any).__TAURI_MOCK_EMIT__("audio-device-capabilities", {
          ...caps, catalog_id: args.descriptor.catalog_id,
        });
      };
      return null;
    };
  }, capabilities(channelCount));

  await emitMockEvent(page, "audio-device-catalog", { revision: 2, descriptors: [descriptor] });
  return dialog;
}

const resolveProbe = (page: Page) => page.evaluate(() => (window as any).__RESOLVE_PROBE__());

test("the capability panel keeps its footprint while probing", async ({ page }) => {
  const dialog = await openWithHeldProbe(page, 4);
  await dialog.getByRole("option", { name: /multi i\/o test device/i }).click();

  // The section stays mounted, labelled as busy rather than removed.
  const skeleton = dialog.locator('section[aria-label="probing Multi I/O Test Device"]');
  await expect(skeleton).toBeVisible();
  await expect(dialog.locator('[role="status"][aria-busy="true"]')).toBeVisible();
  // Field labels are known before the probe and render for real.
  await expect(skeleton.getByText("sample rate")).toBeVisible();
  await expect(skeleton.getByText("buffer size")).toBeVisible();
  // Nothing is applicable until the probe lands.
  await expect(dialog.getByRole("button", { name: "[ apply device ]" })).toBeDisabled();

  const probing = await railHeight(page);

  await resolveProbe(page);
  await expect(dialog.getByText(/^rev 3$/)).toBeVisible();
  const ready = await railHeight(page);

  expect(
    Math.abs(ready - probing),
    `rail shifted ${Math.abs(ready - probing)}px between probing and ready`,
  ).toBeLessThanOrEqual(8);
});

test("channel-name rows hold a fixed height regardless of channel count", async ({ page }) => {
  // 34 channels is VoiceMeeter Potato. The preview caps at four names plus a
  // "+n more" tail, which still wraps to a second line where a 2-channel device
  // fits on one — enough drift to unsettle the panel if left unclamped.
  const dialog = await openWithHeldProbe(page, 34);
  await dialog.getByRole("option", { name: /multi i\/o test device/i }).click();
  const probing = await railHeight(page);

  await resolveProbe(page);
  await expect(dialog.getByText(/^rev 3$/)).toBeVisible();
  const ready = await railHeight(page);

  expect(
    Math.abs(ready - probing),
    `wide device shifted ${Math.abs(ready - probing)}px`,
  ).toBeLessThanOrEqual(8);
  // The preview stays reachable on the tooltip even when the box clamps it.
  await expect(dialog.locator('[title*="+30 more"]')).toHaveCount(2);
});
