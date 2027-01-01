import { expect, test, emitMockEvent } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";
import { getMockInvokeLog } from "../mocks/tauri-ipc";

const descriptor = {
  catalog_id: "multi-io-device",
  backend: "asio",
  juce_type_name: "ASIO",
  display_name: "Multi I/O Test Device",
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

function capabilities(channelCount = 6) {
  return {
    catalog_id: descriptor.catalog_id,
    capability_revision: 3,
    input_channel_names: Array.from({ length: channelCount }, (_, index) => `Input ${index + 1}`),
    output_channel_names: Array.from({ length: channelCount }, (_, index) => `Output ${index + 1}`),
    sample_rates_hz: [48000],
    buffer_sizes_samples: [256],
    default_sample_rate_hz: 48000,
    default_buffer_size_samples: 256,
    has_control_panel: false,
    vm_profile: null,
    vm_observability: "unavailable",
    layout_fingerprint: `multi-io-${channelCount}`,
  };
}

async function configureDevice(page: Page, channelCount = 6) {
  await page.locator('button[title="ASIO Settings"]').click();
  const dialog = page.locator('div[role="dialog"]');
  await expect(dialog.getByText("no audio devices found")).toBeVisible();

  await page.evaluate((caps) => {
    (window as any).__TAURI_MOCK_OVERRIDE__.probe_device = (args: any) => {
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__("audio-device-capabilities", {
          ...caps,
          catalog_id: args.descriptor.catalog_id,
        });
      }, 0);
      return null;
    };
  }, capabilities(channelCount));
  await emitMockEvent(page, "audio-device-catalog", { revision: 2, descriptors: [descriptor] });
  await dialog.getByRole("option", { name: /multi i\/o test device/i }).click();
  await expect(dialog.getByText(`${channelCount} in · ${channelCount} out`)).toBeVisible();
  await dialog.getByRole("button", { name: "[ apply device ]" }).click();
  await dialog.getByRole("button", { name: "close settings" }).click();
  await expect(dialog).toBeHidden();
}

async function openPaneMenu(page: Page, x: number, y: number) {
  await page.locator(".react-flow__pane").click({ button: "right", position: { x, y } });
}

/** Channels of every node of one kind in the last session sent to the engine. */
async function sentChannels(page: Page, kind: "input" | "output") {
  const sessions = (await getMockInvokeLog(page)).filter(({ cmd }) => cmd === "apply_audio_session");
  const nodes: any[] = sessions.at(-1)?.args.request.graph.nodes ?? [];
  return nodes.filter((node) => node.type === kind).map((node) => node.device_binding.channels);
}

test("inputs and outputs can be added for as long as the device has channels", async ({ page }) => {
  await configureDevice(page, 6);
  const inputNodes = page.locator(".react-flow__node").filter({ hasText: /device input/i });
  const outputNodes = page.locator(".react-flow__node").filter({ hasText: /device output/i });
  await expect(inputNodes).toHaveCount(1);
  await expect(outputNodes).toHaveCount(1);

  // Every spot is empty canvas until the node added on it covers it.
  await openPaneMenu(page, 90, 60);
  await page.getByRole("button", { name: "add device input" }).click();
  await expect(inputNodes).toHaveCount(2);
  await openPaneMenu(page, 400, 60);
  await page.getByRole("button", { name: "add device input" }).click();
  await expect(inputNodes).toHaveCount(3);
  await openPaneMenu(page, 700, 60);
  await page.getByRole("button", { name: "add device output" }).click();
  await expect(outputNodes).toHaveCount(2);
  await openPaneMenu(page, 400, 330);
  await page.getByRole("button", { name: "add device output" }).click();
  await expect(outputNodes).toHaveCount(3);
  await expect(page.getByRole("dialog")).toHaveCount(0);

  // Inputs may read the same channels; every output gets a pair of its own.
  await expect.poll(() => sentChannels(page, "output")).toEqual([[0, 1], [2, 3], [4, 5]]);
  expect(await sentChannels(page, "input")).toHaveLength(3);

  // Six channels are three stereo pairs, so a fourth output has none left.
  await openPaneMenu(page, 400, 560);
  await page.getByRole("button", { name: "add device output" }).click();
  await expect(page.getByText("all available output channels are already owned")).toBeVisible();
  await expect(outputNodes).toHaveCount(3);
});

test("multiple I/O nodes enforce binding ownership and apply one mask edit once", async ({ page }) => {
  await configureDevice(page);

  await openPaneMenu(page, 40, 40);
  await page.getByRole("button", { name: "add device input" }).click();
  // Use a different empty position because the input was placed at the first.
  await openPaneMenu(page, 500, 500);
  await page.getByRole("button", { name: "add device output" }).click();

  const inputNodes = page.locator(".react-flow__node").filter({ hasText: /device input/i });
  const outputNodes = page.locator(".react-flow__node").filter({ hasText: /device output/i });
  await expect(inputNodes).toHaveCount(2);
  await expect(outputNodes).toHaveCount(2);

  // The second input initially shares 1+2 with the first. It remains selectable,
  // while the non-canonical cross-pair 2+3 is never offered.
  const secondInput = page.locator(".react-flow__node", { hasText: "Device Input 2" });
  await secondInput.click({ button: "right" });
  await page.getByRole("button", { name: "configure channels" }).click();
  let picker = page.locator('[data-tour="port-config-dialog"]');
  await expect(picker.locator('[data-channels="0,1"]')).toBeEnabled();
  await expect(picker.locator('[data-channels="1,2"]')).toHaveCount(0);

  // Let the add-node debounce settle, then prove one binding edit produces one
  // graph/session submission rather than one submission per changed field.
  await page.waitForTimeout(850);
  await page.evaluate(() => {
    (window as any).__PHASE5_SESSION_APPLY_COUNT__ = 0;
    (window as any).__TAURI_MOCK_OVERRIDE__.apply_audio_session = () => {
      (window as any).__PHASE5_SESSION_APPLY_COUNT__ += 1;
      return null;
    };
  });
  await picker.locator('[data-channels="4,5"]').click();
  await picker.getByRole("button", { name: "[ save ]" }).click();
  await page.waitForTimeout(850);
  expect(await page.evaluate(() => (window as any).__PHASE5_SESSION_APPLY_COUNT__)).toBe(1);

  // Rebinding the input to another input node's pair is explicitly allowed.
  await secondInput.click({ button: "right" });
  await page.getByRole("button", { name: "configure channels" }).click();
  picker = page.locator('[data-tour="port-config-dialog"]');
  await picker.locator('[data-channels="0,1"]').click();
  await expect(picker.getByRole("button", { name: "[ save ]" })).toBeEnabled();
  await picker.getByRole("button", { name: "[ save ]" }).click();

  // The second output owns 3+4 automatically; the first output's 1+2 pair is
  // visible but unavailable, so hardware outputs cannot be double-owned.
  const secondOutput = page.locator(".react-flow__node", { hasText: "Device Output 2" });
  await secondOutput.click({ button: "right" });
  await page.getByRole("button", { name: "configure channels" }).click();
  picker = page.locator('[data-tour="port-config-dialog"]');
  await expect(picker.locator('[data-channels="0,1"]')).toBeDisabled();
  await expect(picker.locator('[data-channels="2,3"]')).toBeEnabled();
  await picker.getByRole("button", { name: "[ cancel ]" }).click();

  // The original node is not permanently special: with another input present,
  // it can be removed and the generated node becomes the survivor.
  await inputNodes.first().click({ button: "right" });
  await page.getByRole("button", { name: "delete node" }).click();
  await expect(inputNodes).toHaveCount(1);
  await expect(secondInput).toBeVisible();
  await secondInput.click({ button: "right" });
  await expect(page.getByRole("button", { name: "keep last input" })).toBeDisabled();
});

test("clearing the routing graph collapses multi-I/O back to one input and one output", async ({ page }) => {
  await configureDevice(page);

  await openPaneMenu(page, 40, 40);
  await page.getByRole("button", { name: "add device input" }).click();
  await openPaneMenu(page, 500, 500);
  await page.getByRole("button", { name: "add device output" }).click();

  const inputNodes = page.locator(".react-flow__node").filter({ hasText: /device input/i });
  const outputNodes = page.locator(".react-flow__node").filter({ hasText: /device output/i });
  await expect(inputNodes).toHaveCount(2);
  await expect(outputNodes).toHaveCount(2);

  // The confirm names the extra nodes rather than destroying them silently.
  await openPaneMenu(page, 300, 300);
  await page.getByRole("button", { name: "clear routing graph" }).click();
  await expect(page.getByText(/remove 2 extra device i\/o nodes/)).toBeVisible();
  await page.getByRole("button", { name: "[ clear graph ]" }).click();

  await expect(inputNodes).toHaveCount(1);
  await expect(outputNodes).toHaveCount(1);
  // The survivor reverts to the canonical un-numbered label and the UI blocks
  // deleting it because it is the last input, not because that node is fixed.
  await expect(page.locator(".react-flow__node", { hasText: "Device Input 2" })).toHaveCount(0);
  await inputNodes.first().click({ button: "right" });
  await expect(page.getByRole("button", { name: "keep last input" })).toBeDisabled();
});

test("an extra input restored from a preset can be deleted", async ({ page }) => {
  await configureDevice(page);

  const multiInputPreset = JSON.stringify({
    schema_version: 2,
    nodes: [
      {
        id: "loaded-input-primary",
        type: "input",
        label: "a2",
        num_inputs: 0,
        num_outputs: 2,
        device_binding: { mode: "stereo", channels: [2, 3] },
        x: 50,
        y: 180,
      },
      {
        id: "loaded-input-extra",
        type: "input",
        label: "Device Input 2",
        num_inputs: 0,
        num_outputs: 2,
        device_binding: { mode: "stereo", channels: [4, 5] },
        x: 50,
        y: 420,
      },
      {
        id: "loaded-output",
        type: "output",
        num_inputs: 2,
        num_outputs: 0,
        device_binding: { mode: "stereo", channels: [0, 1] },
      },
    ],
    connections: [],
  });
  await page.evaluate((preset) => {
    (window as any).__TAURI_MOCK_OVERRIDE__.load_preset = () => ({ graph: preset, apply_error: null });
  }, multiInputPreset);

  await page.locator("header select").selectOption("Default");
  await page.getByRole("button", { name: "[ discard ]" }).click();

  const inputNodes = page.locator(".react-flow__node").filter({
    has: page.locator('[data-node-kind="input"]'),
  });
  await expect(inputNodes).toHaveCount(2);

  const extraInput = page.locator(".react-flow__node", { hasText: "Device Input 2" });
  await extraInput.click({ button: "right" });
  await page.getByRole("button", { name: "delete node" }).click();

  await expect(extraInput).toHaveCount(0);
  await expect(inputNodes).toHaveCount(1);
  await expect(page.getByText("the graph must keep at least one input node")).toHaveCount(0);
});

test("an out-of-range loaded binding remains visible and blocks Start", async ({ page }) => {
  await configureDevice(page);

  const invalidPreset = JSON.stringify({
    schema_version: 2,
    nodes: [
      {
        id: "loaded-input",
        type: "input",
        num_inputs: 0,
        num_outputs: 2,
        device_binding: { mode: "stereo", channels: [6, 7] },
      },
      {
        id: "loaded-output",
        type: "output",
        num_inputs: 2,
        num_outputs: 0,
        device_binding: { mode: "stereo", channels: [0, 1] },
      },
    ],
    connections: [],
  });
  await page.evaluate((preset) => {
    (window as any).__TAURI_MOCK_OVERRIDE__.load_preset = () => ({ graph: preset, apply_error: null });
  }, invalidPreset);

  await page.locator("header select").selectOption("Default");
  // Selecting a device changes preset affinity, so switching presets correctly
  // passes through the existing unsaved-changes guard.
  await page.getByRole("button", { name: "[ discard ]" }).click();
  const invalidNode = page.locator('[data-binding-invalid="true"]');
  await expect(invalidNode).toBeVisible();
  await expect(invalidNode).toContainText("references input channel 7");
  await expect(page.locator('button[title="fix invalid channel bindings before starting"]')).toBeDisabled();
});
