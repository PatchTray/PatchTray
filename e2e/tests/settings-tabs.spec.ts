/**
 * The settings dialog's section list: every section opens by click, and the
 * list is one tab stop that the arrow, Home and End keys move through.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

const SECTIONS = [
  ["audio", "audio device"],
  ["preferences", "preferences"],
  ["keyboard", "keyboard"],
  ["midi", "midi control"],
  ["plugins", "plugins"],
  ["about", "about"],
] as const;

const tab = (page: Page, id: string) => page.locator(`#settings-tab-${id}`);

/** Exactly this section is selected, focusable, and shown. */
async function expectOpen(page: Page, id: string) {
  await expect(tab(page, id)).toHaveAttribute("aria-selected", "true");
  await expect(page.getByRole("tab", { selected: true })).toHaveCount(1);
  await expect(page.locator('[role="tab"][tabindex="0"]')).toHaveCount(1);
  await expect(page.getByRole("tabpanel")).toHaveId(`settings-panel-${id}`);
}

test.beforeEach(async ({ page }) => {
  await page.getByRole("button", { name: "[ settings ]" }).click();
  await expect(page.getByRole("dialog")).toBeVisible();
});

test("each section opens its own panel", async ({ page }) => {
  await expect(page.getByRole("tab")).toHaveCount(SECTIONS.length);
  for (const [id, label] of SECTIONS) {
    await expect(tab(page, id)).toHaveAccessibleName(label);
    await tab(page, id).click();
    await expectOpen(page, id);
  }
});

test("the arrow, Home and End keys move through the sections and wrap around", async ({ page }) => {
  await expect(tab(page, "audio")).toBeFocused();

  for (const [id] of [...SECTIONS.slice(1), SECTIONS[0]]) {
    await page.keyboard.press("ArrowDown");
    await expect(tab(page, id)).toBeFocused();
    await expectOpen(page, id);
  }

  for (const [key, id] of [["ArrowUp", "about"], ["Home", "audio"], ["End", "about"]]) {
    await page.keyboard.press(key);
    await expect(tab(page, id)).toBeFocused();
    await expectOpen(page, id);
  }
});
