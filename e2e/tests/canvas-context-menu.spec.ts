/**
 * Right-click accessibility on the canvas.
 *
 * Panning lives on the right mouse button (panOnDrag: [2]). React Flow only
 * emits its own pane context menu when the viewport transform never changed
 * during the gesture, so a single pixel of hand tremor swallowed the menu
 * entirely. App owns the `contextmenu` event instead and applies a real
 * distance threshold (PANE_DRAG_THRESHOLD_PX, 8px).
 *
 * These cases pin the threshold from both sides: small jitter must still open
 * the menu, and a deliberate drag must still be a pan and nothing else.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Page } from "@playwright/test";

async function rightPressDragRelease(page: Page, x: number, y: number, dx: number, dy: number) {
  await page.mouse.move(x, y);
  await page.mouse.down({ button: "right" });
  if (dx || dy) await page.mouse.move(x + dx, y + dy, { steps: 4 });
  await page.mouse.up({ button: "right" });
}

async function panePoint(page: Page) {
  const pane = page.locator(".react-flow__pane");
  await pane.waitFor({ state: "visible" });
  const box = (await pane.boundingBox())!;
  return { x: Math.round(box.x + box.width * 0.6), y: Math.round(box.y + box.height * 0.55) };
}

const paneMenu = (page: Page) => page.getByRole("button", { name: "clear routing graph" });
const nodeMenu = (page: Page) => page.getByRole("button", { name: "configure channels" });

test("hand tremor within the threshold still opens the pane menu", async ({ page }) => {
  const { x, y } = await panePoint(page);

  // 0px is what React Flow allowed on its own; the rest previously failed.
  for (const [dx, dy] of [[0, 0], [1, 1], [3, 2], [5, 4]] as const) {
    await rightPressDragRelease(page, x, y, dx, dy);
    await expect(
      paneMenu(page),
      `${Math.hypot(dx, dy).toFixed(1)}px of jitter should still open the menu`,
    ).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(paneMenu(page)).toHaveCount(0);
  }
});

test("the canvas does not drift inside the dead zone", async ({ page }) => {
  const { x, y } = await panePoint(page);
  const transform = () =>
    page.locator(".react-flow__viewport").evaluate((el) => getComputedStyle(el).transform);

  // Many small steps is both the realistic tremor shape and the worst case for
  // a per-event check: every intermediate move must be withheld from d3-zoom.
  for (const [dx, dy] of [[1, 1], [3, 2], [5, 4], [7, 0]] as const) {
    const before = await transform();
    await page.mouse.move(x, y);
    await page.mouse.down({ button: "right" });
    await page.mouse.move(x + dx, y + dy, { steps: 10 });
    await page.mouse.up({ button: "right" });
    expect(
      await transform(),
      `${Math.hypot(dx, dy).toFixed(1)}px of tremor must not move the viewport`,
    ).toBe(before);
    await page.keyboard.press("Escape");
  }
});

test("a deliberate right-drag pans without opening the pane menu", async ({ page }) => {
  const { x, y } = await panePoint(page);
  const transform = () =>
    page.locator(".react-flow__viewport").evaluate((el) => getComputedStyle(el).transform);

  const before = await transform();
  await rightPressDragRelease(page, x, y, 40, 30);
  await expect(paneMenu(page)).toHaveCount(0);
  expect(await transform()).not.toBe(before);
});

test("node and pane menus stay distinct", async ({ page }) => {
  const node = page.locator(".react-flow__node", { hasText: /device input/i }).first();
  await node.waitFor({ state: "visible" });
  const nb = (await node.boundingBox())!;

  // Nodes have their own handler and are unaffected by the pane threshold.
  await rightPressDragRelease(page, Math.round(nb.x + nb.width / 2), Math.round(nb.y + 10), 3, 2);
  await expect(nodeMenu(page)).toBeVisible();
  await expect(paneMenu(page)).toHaveCount(0);
  await page.keyboard.press("Escape");

  // And the pane menu must not pick up node actions.
  const { x, y } = await panePoint(page);
  await rightPressDragRelease(page, x, y, 0, 0);
  await expect(paneMenu(page)).toBeVisible();
  await expect(nodeMenu(page)).toHaveCount(0);
});
