/**
 * Node-label interaction regression.
 *
 * The device-node header label doubles as the node's drag surface: the
 * display-state button is deliberately NOT `nodrag`, so press-and-move over
 * it must drag the node, while a double-click (or Enter/Space/F2 on the
 * focused button) swaps in a `nodrag` input for inline renaming. A global F2
 * handler opens editing only for the uniquely selected node (file-explorer
 * convention). Long labels must never widen the node; the display button
 * truncates and exposes the full value via title/accessible name instead.
 */

import { expect, test } from "../fixtures/browser.fixture";
import type { Locator } from "@playwright/test";

const LONG_LABEL = "Extremely Long Renamed Device Input Label That Must Overflow The Header";

const inputNode = (page: import("@playwright/test").Page) =>
  page.locator(".react-flow__node", { hasText: /device input/i }).first();
const renameButton = (page: import("@playwright/test").Page) =>
  page.getByRole("button", { name: "rename Device Input", exact: true });
const labelInput = (page: import("@playwright/test").Page) => page.getByLabel("node label");

/** Waits out the load-time fitView so bounding-box comparisons start settled. */
async function stableBox(locator: Locator) {
  let previous = await locator.boundingBox();
  for (let attempt = 0; attempt < 40; attempt += 1) {
    await locator.page().waitForTimeout(50);
    const current = await locator.boundingBox();
    if (
      previous &&
      current &&
      Math.abs(current.x - previous.x) < 0.5 &&
      Math.abs(current.y - previous.y) < 0.5 &&
      Math.abs(current.width - previous.width) < 0.5 &&
      Math.abs(current.height - previous.height) < 0.5
    ) {
      return current;
    }
    previous = current;
  }
  if (!previous) throw new Error("bounding box never appeared");
  return previous;
}

test("pressing and moving over the displayed label drags the node", async ({ page }) => {
  const button = renameButton(page);
  await button.waitFor({ state: "visible" });
  const node = inputNode(page);

  const before = await stableBox(node);
  // fitView has settled, so the label box can be read directly.
  const start = (await button.boundingBox())!;

  const dx = 90;
  const dy = 70;
  await page.mouse.move(start.x + start.width / 2, start.y + start.height / 2);
  await page.mouse.down();
  await page.mouse.move(start.x + start.width / 2 + dx, start.y + start.height / 2 + dy, { steps: 12 });
  await page.mouse.up();

  const after = await stableBox(node);
  const movedX = after.x - before.x;
  const movedY = after.y - before.y;

  // The node follows the pointer; comparing screen deltas is zoom-independent.
  expect(Math.hypot(movedX, movedY), "drag from the label must move the node").toBeGreaterThan(50);
  expect(Math.abs(movedX - dx)).toBeLessThanOrEqual(12);
  expect(Math.abs(movedY - dy)).toBeLessThanOrEqual(12);

  // The gesture ends in display mode, not editing.
  await expect(button).toBeVisible();
  await expect(labelInput(page)).toHaveCount(0);
});

test("double-click opens the rename input and Escape restores the label", async ({ page }) => {
  const button = renameButton(page);
  await button.waitFor({ state: "visible" });
  const input = labelInput(page);

  await button.dblclick();
  await expect(input).toBeVisible();
  await expect(input).toHaveValue("Device Input");

  await input.press("Escape");
  await expect(input).toHaveCount(0);
  await expect(button).toBeVisible();
  await expect(button).toHaveAccessibleName("rename Device Input");
});

test("F2 on a uniquely selected node commits a long label without widening the node", async ({ page }) => {
  const node = inputNode(page);
  await node.waitFor({ state: "visible" });
  const header = node.locator(".node-header");

  // Select exactly one node via its body, not the label button, so focus
  // stays off the button and F2 must come through the global handler.
  await node.click({ position: { x: 40, y: 80 } });
  await expect(page.locator(".react-flow__node.selected")).toHaveCount(1);

  const nodeBefore = await stableBox(node);
  const headerBefore = await stableBox(header);

  await page.keyboard.press("F2");
  const input = labelInput(page);
  await expect(input).toBeVisible();
  await input.fill(LONG_LABEL);
  await input.press("Enter");
  await expect(input).toHaveCount(0);

  // The full value stays reachable on the display button, verbatim.
  const display = page.getByRole("button", { name: `rename ${LONG_LABEL}`, exact: true });
  await expect(display).toBeVisible();
  await expect(display).toHaveAccessibleName(`rename ${LONG_LABEL}`);
  await expect(display).toHaveAttribute("title", `${LONG_LABEL} - double-click to rename`);

  // ...but neither the node nor its header may grow to fit it.
  const nodeAfter = (await node.boundingBox())!;
  const headerAfter = (await header.boundingBox())!;
  expect(Math.abs(nodeAfter.width - nodeBefore.width)).toBeLessThanOrEqual(1);
  expect(Math.abs(headerAfter.width - headerBefore.width)).toBeLessThanOrEqual(1);

  // And the visible text is genuinely overflow-clipped, not wrapped or shrunk.
  const clipping = await display.evaluate((el) => {
    const style = getComputedStyle(el);
    return {
      scrollWidth: el.scrollWidth,
      clientWidth: el.clientWidth,
      overflowX: style.overflowX,
      whiteSpace: style.whiteSpace,
      textOverflow: style.textOverflow,
    };
  });
  expect(clipping.scrollWidth).toBeGreaterThan(clipping.clientWidth);
  expect(clipping.overflowX).toBe("hidden");
  expect(clipping.whiteSpace).toBe("nowrap");
  expect(clipping.textOverflow).toBe("ellipsis");
});
