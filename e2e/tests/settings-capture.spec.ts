import { test, expect } from '../fixtures/browser.fixture';
import path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

test.describe('Settings Dialog Capture', () => {
  test('should open settings dialog and capture screenshot', async ({ page }) => {
    // Wait for the app to be fully rendered
    await page.waitForTimeout(1000);

    // Locate the settings/gear icon button in header
    const settingsButton = page.locator('button[title="ASIO Settings"]');
    await expect(settingsButton).toBeVisible();

    // Click to open Settings dialog
    await settingsButton.click();

    // Wait for the dialog to appear
    // The settings dialog contains the text "Settings" in its header
    const dialogHeader = page.locator('span:has-text("Settings")');
    await expect(dialogHeader).toBeVisible({ timeout: 5000 });

    // Wait a brief moment for transition animations to complete
    await page.waitForTimeout(500);

    // Take screenshot and save it
    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'settings-dialog.png'),
    });
  });
});
