import { expect, test, emitMockEvent } from "../fixtures/browser.fixture";

test("I/O meter events update node DOM directly and reject stale generations", async ({ page }) => {
  const meter = page.locator('[data-io-meters="input"] [data-io-meter-channel="0"]').first();
  await expect(meter).toHaveCount(1);
  await emitMockEvent(page, "io-meter-update", {
    kind: 18,
    code: 0,
    message: JSON.stringify({
      generation: 7,
      inputs: [{ channel: 0, peak: 0.25, rms: 0.1, clipped: false }],
      outputs: [{ channel: 0, peak: 1.1, rms: 0.4, clipped: true }],
    }),
  });
  await expect(meter).toHaveAttribute("data-peak", "0.2500");

  await emitMockEvent(page, "io-meter-update", {
    kind: 18,
    code: 0,
    message: JSON.stringify({ generation: 6, inputs: [{ channel: 0, peak: 0.9, rms: 0.8, clipped: false }], outputs: [] }),
  });
  await expect(meter).toHaveAttribute("data-peak", "0.2500");
});

test("an interrupted session clears retained meter levels", async ({ page }) => {
  const meter = page.locator('[data-io-meters="input"] [data-io-meter-channel="0"]').first();
  await emitMockEvent(page, "io-meter-update", {
    kind: 18,
    code: 0,
    message: JSON.stringify({
      generation: 7,
      inputs: [{ channel: 0, peak: 0.75, rms: 0.5, clipped: false }],
      outputs: [{ channel: 0, peak: 0.75, rms: 0.5, clipped: false }],
    }),
  });
  await expect(meter).toHaveAttribute("data-peak", "0.7500");

  // Meters are push-driven, so an interruption just stops delivering frames.
  // Without an explicit reset the last peaks stay lit and read as live audio.
  await emitMockEvent(page, "engine-event", {
    kind: 7,
    code: 1,
    message: JSON.stringify({
      status: "Disconnected",
      driver_name: "Voicemeeter Potato Insert Virtual ASIO",
      sample_rate: 0,
      buffer_size: 0,
      error_code: "V17",
      retry_delay_ms: null,
      error_message: "VoiceMeeter engine stopped.",
    }),
  });
  await expect(meter).toHaveAttribute("data-peak", "0.0000");
});

test("background activity state drops transient meter frames until the window resumes", async ({ page }) => {
  const meter = page.locator('[data-io-meters="input"] [data-io-meter-channel="0"]').first();
  const frame = (generation: number, peak: number) => ({
    kind: 18,
    code: 0,
    message: JSON.stringify({
      generation,
      inputs: [{ channel: 0, peak, rms: peak / 2, clipped: false }],
      outputs: [],
    }),
  });

  await emitMockEvent(page, "io-meter-update", frame(1, 0.25));
  await expect(meter).toHaveAttribute("data-peak", "0.2500");

  await emitMockEvent(page, "main-window-backgrounded", true);
  await emitMockEvent(page, "io-meter-update", frame(2, 0.9));
  await expect(meter).toHaveAttribute("data-peak", "0.2500");

  await emitMockEvent(page, "main-window-backgrounded", false);
  await emitMockEvent(page, "io-meter-update", frame(3, 0.75));
  await expect(meter).toHaveAttribute("data-peak", "0.7500");
});

test("the header tray button uses the native lifecycle command", async ({ page }) => {
  await page.locator('button[title="Minimize to Tray"]').click();
  await expect.poll(() => page.evaluate(() =>
    (window as any).__TAURI_MOCK_INVOKE_LOG__.some(
      (entry: { cmd: string }) => entry.cmd === "hide_main_to_tray",
    ),
  )).toBe(true);
});
