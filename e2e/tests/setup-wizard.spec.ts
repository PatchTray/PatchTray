/**
 * First-run setup, from the audio step to the canvas. The device picker that
 * fills step 1 has its own cases in device-picker.spec.ts; these cover the
 * steps around it: their order, going back and forth, keyboard use, and what
 * is saved at the end.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";
import { getMockLastUpdate, getMockUpdateLog, seedMockSettings } from "../mocks/tauri-ipc";

const wizard = (page: Page) => page.getByRole("dialog");
const button = (page: Page, label: string) =>
  wizard(page).getByRole("button", { name: `[ ${label} ]`, exact: true });

async function expectStep(page: Page, step: number, title: string) {
  await expect(wizard(page).getByText(`setup · ${step} / 4`)).toBeVisible();
  await expect(wizard(page).getByRole("heading")).toHaveText(`0${step}. ${title}`);
}

test.beforeEach(async ({ page }) => {
  await seedMockSettings(page, {
    setup: { completed: false, completed_at: null, skipped: false },
  });
  await page.reload();
  await page.getByRole("button", { name: "[ start configuration ]", exact: true }).click();
  await expectStep(page, 1, "audio device");
});

test("the steps lead to a receipt of the choices, which are saved on finish", async ({ page }) => {
  await expect(button(page, "back")).toHaveCount(0);
  await button(page, "skip").click();

  await expectStep(page, 2, "ui scale");
  await wizard(page).getByRole("button", { name: /scale: 125%/ }).click();
  await button(page, "next").click();

  await expectStep(page, 3, "window behaviour");
  await wizard(page).getByRole("switch", { name: "start with windows" }).click();
  await button(page, "next").click();

  await expectStep(page, 4, "finish");
  await expect(button(page, "next")).toHaveCount(0);
  await expect(wizard(page).getByText("ui scale:").locator("..")).toContainText("125%");

  // Going back keeps the choices, and coming forward again shows the change.
  await button(page, "back").click();
  await expectStep(page, 3, "window behaviour");
  await expect(wizard(page).getByRole("switch", { name: "start with windows" })).toBeChecked();
  await wizard(page).getByRole("switch", { name: "minimize to system tray" }).click();
  await button(page, "next").click();

  await expectStep(page, 4, "finish");
  await expect(wizard(page).getByText(/^(audio device|ui scale|start with windows|minimize to tray|animated signal flow):$/).locator(".."))
    .toHaveText([
      "audio device:(none — set later)",
      "ui scale:125%",
      "start with windows:on",
      "minimize to tray:off",
      "animated signal flow:on",
    ]);

  await button(page, "open blank canvas").click();
  await expect(wizard(page)).toHaveCount(0);
  await expect(page.getByRole("region", { name: /tutorial step/ })).toHaveCount(0);

  await expect.poll(() => getMockUpdateLog(page)).toHaveLength(1);
  const saved = await getMockLastUpdate(page);
  expect(saved.setup).toMatchObject({ completed: true, skipped: true });
  expect(saved.preferences).toMatchObject({
    ui_scale: 125,
    start_with_windows: true,
    minimize_to_system_tray: false,
    hardware_acceleration: true,
  });
});

test("setup can be finished with the keyboard alone", async ({ page }) => {
  // Each step puts focus on its first control. Escape skips the step.
  await page.keyboard.press("Escape");
  await expectStep(page, 2, "ui scale");
  await expect(wizard(page).getByRole("button", { name: /scale: 90%/ })).toBeFocused();
  await page.keyboard.press("Escape");
  await expectStep(page, 3, "window behaviour");
  await expect(wizard(page).getByRole("switch", { name: "start with windows" })).toBeFocused();

  // Tab stays inside the dialog: back from the first control is the last one.
  await page.keyboard.press("Shift+Tab");
  await expect(button(page, "next")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(wizard(page).getByRole("switch", { name: "start with windows" })).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Enter");

  await expectStep(page, 4, "finish");
  await expect(button(page, "skip")).toBeFocused();
  for (const label of ["back", "open blank canvas", "start interactive guide"]) {
    await page.keyboard.press("Tab");
    await expect(button(page, label)).toBeFocused();
  }
  await page.keyboard.press("Tab");
  await expect(button(page, "skip")).toBeFocused();
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.press("Enter");

  await expect(wizard(page)).toHaveCount(0);
  await expect(page.getByRole("region", { name: /tutorial step 1/ })).toBeVisible();
});
