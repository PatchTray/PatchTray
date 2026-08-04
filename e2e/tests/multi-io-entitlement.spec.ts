import { expect, test } from "@playwright/test";

import { TAURI_MOCK_SCRIPT } from "../mocks/tauri-ipc";

test.beforeEach(async ({ page }) => {
  await page.addInitScript(TAURI_MOCK_SCRIPT);
  await page.addInitScript(() => {
    (window as any).__TAURI_MOCK_OVERRIDE__ ||= {};
    (window as any).__TAURI_MOCK_OVERRIDE__.get_license_info = () => ({
      edition: "PatchTray Free",
      is_pro: false,
    });
  });
  await page.goto("/");
  await page.locator("header").waitFor({ state: "visible", timeout: 15_000 });
});

async function openPaneMenu(page: import("@playwright/test").Page, x: number, y: number) {
  await page.locator(".react-flow__pane").click({ button: "right", position: { x, y } });
}

test("Free gates a second input and output node and opens the Pro license panel", async ({ page }) => {
  const inputNodes = page.locator(".react-flow__node").filter({ hasText: /device input/i });
  const outputNodes = page.locator(".react-flow__node").filter({ hasText: /device output/i });
  await expect(inputNodes).toHaveCount(1);
  await expect(outputNodes).toHaveCount(1);

  await openPaneMenu(page, 40, 40);
  // Anchored on the exact label prefix: the menu item's accessible name now
  // appends a platform-formatted shortcut hint after the [pro] suffix.
  await page.getByRole("button", { name: /^add device input \[pro\]/ }).click();
  let upsell = page.getByRole("dialog").filter({ hasText: "system // pro feature" });
  await expect(upsell).toContainText(
    "free tier includes 1 device input node and 1 device output node. unlock pro to add additional i/o nodes",
  );
  await upsell.getByRole("button", { name: /ok/i }).click();

  let settings = page.getByRole("dialog").filter({ hasText: "license management" });
  await expect(settings).toContainText("1 device input/output node per direction");
  await expect(inputNodes).toHaveCount(1);
  await settings.getByRole("button", { name: "close settings" }).click();

  await openPaneMenu(page, 500, 500);
  await page.getByRole("button", { name: /^add device output \[pro\]/ }).click();
  upsell = page.getByRole("dialog").filter({ hasText: "system // pro feature" });
  await expect(upsell).toBeVisible();
  await upsell.getByRole("button", { name: /ok/i }).click();

  settings = page.getByRole("dialog").filter({ hasText: "license management" });
  await expect(settings).toBeVisible();
  await expect(outputNodes).toHaveCount(1);
});
