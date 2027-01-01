/**
 * Adding plugins from the library: a click on a sidebar row, the row's own
 * menu, the canvas menu, and drag and drop. Each of them adds one more
 * instance, however many the graph already holds.
 */

import { expect, test } from "../fixtures/browser.fixture";

test("every way of adding a plugin keeps working as the graph fills up", async ({ page }) => {
  const row = page.locator(".plugin-row").filter({ hasText: "reaeq" });
  const pane = page.locator(".react-flow__pane");
  const plugins = page.locator('.react-flow__node[data-id^="plugin-"]');
  await expect(plugins).toHaveCount(0);

  for (let count = 1; count <= 4; count += 1) {
    await row.click();
    await expect(plugins).toHaveCount(count);
  }

  await row.click({ button: "right" });
  await page.getByRole("button", { name: "add instance to graph" }).click();
  await expect(plugins).toHaveCount(5);

  // The canvas corners stay clear of the nodes added so far.
  await pane.click({ button: "right", position: { x: 60, y: 60 } });
  await page.getByRole("button", { name: "add plugin" }).hover();
  await page.getByRole("button", { name: "reacomp (cockos)" }).click();
  await expect(plugins).toHaveCount(6);

  await row.dragTo(pane, { targetPosition: { x: 860, y: 80 } });
  await expect(plugins).toHaveCount(7);
  await expect(page.getByRole("dialog")).toHaveCount(0);
});
