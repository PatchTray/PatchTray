/**
 * Preset branching — the [ save ▾ ] split control.
 *
 * The body of the control overwrites the selected preset, or asks for a name
 * when none is selected; the caret opens a menu whose "save as…" item writes
 * the current graph to a new preset and switches to it. Save-as reuses the
 * ordinary save path, so these cases cover the parts unique to branching: the
 * caret's open/close behaviour, the suggested name, and the fact that the new
 * preset becomes the selection.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

/** Mock a preset store that actually grows, so new names become options. */
async function trackSavedPresets(page: Page) {
  await page.evaluate(() => {
    (window as any).__SAVED__ = [];
    const names = ["Default", "Vocal Chain", "Guitar Rig"];
    (window as any).__TAURI_MOCK_OVERRIDE__.list_presets = () => [...names];
    (window as any).__TAURI_MOCK_OVERRIDE__.load_preset = () => ({
      graph: JSON.stringify({ nodes: [], connections: [] }),
      apply_error: null,
    });
    (window as any).__TAURI_MOCK_OVERRIDE__.save_preset = (args: any) => {
      (window as any).__SAVED__.push(args.name);
      if (!names.includes(args.name)) names.push(args.name);
      setTimeout(() => {
        (window as any).__TAURI_MOCK_EMIT__("preset-saved", { ok: true, name: args.name });
      }, 0);
      return null;
    };
  });
}

const savedNames = (page: Page) => page.evaluate(() => (window as any).__SAVED__);

test.beforeEach(async ({ page }) => {
  await page.locator("header").waitFor({ state: "visible" });
});

test("the caret toggles the save menu shut rather than reopening it", async ({ page }) => {
  const caret = page.getByRole("button", { name: "more save options" });
  await expect(caret).toHaveAttribute("aria-expanded", "false");

  await caret.click();
  await expect(caret).toHaveAttribute("aria-expanded", "true");
  await expect(page.getByRole("button", { name: "save as…" })).toBeVisible();

  // ContextMenu dismisses on document pointerdown, which lands before click —
  // a naive click toggle would close and immediately reopen here.
  await caret.click();
  await expect(caret).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByRole("button", { name: "save as…" })).toHaveCount(0);

  await caret.click();
  await page.keyboard.press("Escape");
  await expect(caret).toHaveAttribute("aria-expanded", "false");
});

test("saving without a selected preset adds one beside the others", async ({ page }) => {
  await trackSavedPresets(page);
  const presets = page.locator("header select");
  await expect(presets).toHaveValue("");

  await page.getByRole("button", { name: "[ save ]" }).click();
  const prompt = page.getByRole("dialog");
  await prompt.locator('input[type="text"]').fill("Live Set");
  await prompt.getByRole("button", { name: "[ save ]" }).click();

  await expect.poll(() => savedNames(page)).toEqual(["Live Set"]);
  await expect(presets).toHaveValue("Live Set");
  await expect(presets.locator("option")).toHaveText([
    "no preset",
    "default",
    "vocal chain",
    "guitar rig",
    "live set",
  ]);
});

test("save as branches the current graph into a new preset and selects it", async ({ page }) => {
  await trackSavedPresets(page);
  await page.locator("header select").selectOption("Vocal Chain");

  await page.getByRole("button", { name: "more save options" }).click();
  // The in-place item names its target so the two writes cannot be confused.
  await expect(page.getByRole("button", { name: "save to vocal chain" })).toBeVisible();
  await page.getByRole("button", { name: "save as…" }).click();

  const input = page.locator('div[role="dialog"] input[type="text"]');
  await expect(input).toHaveValue("Vocal Chain 2");
  await page.getByRole("button", { name: "[ save as ]" }).click();

  await expect.poll(() => savedNames(page)).toEqual(["Vocal Chain 2"]);
  // Selection follows the branch, so the next plain save targets the variant.
  await expect(page.locator("header select")).toHaveValue("Vocal Chain 2");
});

test("the suggested name skips names already taken", async ({ page }) => {
  await trackSavedPresets(page);

  // Branch twice so "Vocal Chain 2" and "Vocal Chain 3" both exist. The second
  // suggestion also covers bumping a name that already ends in a number.
  await page.locator("header select").selectOption("Vocal Chain");
  const prompt = page.locator('div[role="dialog"] input[type="text"]');
  for (const expected of ["Vocal Chain 2", "Vocal Chain 3"]) {
    await page.getByRole("button", { name: "more save options" }).click();
    await page.getByRole("button", { name: "save as…" }).click();
    await expect(prompt).toHaveValue(expected);
    await page.getByRole("button", { name: "[ save as ]" }).click();
    await expect(page.locator("header select")).toHaveValue(expected);
  }

  // Back at the root name, 2 and 3 are taken, so the suggestion lands on 4.
  await page.locator("header select").selectOption("Vocal Chain");
  await page.getByRole("button", { name: "more save options" }).click();
  await page.getByRole("button", { name: "save as…" }).click();
  await expect(prompt).toHaveValue("Vocal Chain 4");
});

test("save as warns before overwriting an existing preset", async ({ page }) => {
  await trackSavedPresets(page);
  await page.locator("header select").selectOption("Vocal Chain");

  await page.getByRole("button", { name: "more save options" }).click();
  await page.getByRole("button", { name: "save as…" }).click();

  const input = page.locator('div[role="dialog"] input[type="text"]');
  await input.fill("Guitar Rig");
  await page.getByRole("button", { name: "[ save as ]" }).click();

  await expect(page.getByText(/a preset named guitar rig already exists/)).toBeVisible();
  await page.getByRole("button", { name: "[ cancel ]" }).click();
  await expect.poll(() => savedNames(page)).toEqual([]);
});
