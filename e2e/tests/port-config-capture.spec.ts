import { test, expect } from '../fixtures/browser.fixture';
import path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

test.describe('Port Config Dialog Capture', () => {
  test('should open port config dialog on right-clicking Device Input node and capture screenshot', async ({ page }) => {
    // Wait for the app to be fully rendered
    await page.waitForTimeout(1000);

    // Locate the backend-neutral Device Input node.
    const deviceInputNode = page.locator('.react-flow__node', { hasText: 'Device Input' }).first();
    await expect(deviceInputNode).toBeVisible();

    // Right-click to trigger the context menu
    await deviceInputNode.click({ button: 'right' });

    // Click "configure channels" in the context menu
    const configureButton = page.locator('button', { hasText: 'configure channels' });
    await expect(configureButton).toBeVisible({ timeout: 5000 });
    await configureButton.click();

    // Wait for the dialog to appear (modal overlay with z-[130])
    const dialogOverlay = page.locator('[data-tour="port-config-dialog"]');
    await expect(dialogOverlay).toBeVisible({ timeout: 5000 });

    // Wait a brief moment for transition animations to complete
    await page.waitForTimeout(500);

    // Take screenshot and save it
    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'port-config-dialog.png'),
    });
  });
});
