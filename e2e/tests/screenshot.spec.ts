import { test, expect } from '../fixtures/browser.fixture';
import { test as baseTest } from '@playwright/test';
import { emitMockEvent } from '../mocks/tauri-ipc';
import path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

test.describe('Visual Capture', () => {
  baseTest('Visual Capture - Lemon Squeezy product image', async ({ page }) => {
    const htmlPath = path.resolve(__dirname, '../../assets/lemonsqueezy-product-image.html');
    await page.goto(`file://${htmlPath}`);
    await page.setViewportSize({ width: 1600, height: 1200 });
    await page.waitForLoadState('networkidle');
    await page.waitForTimeout(1000);
    await page.screenshot({
      path: path.resolve(__dirname, '../../assets/lemonsqueezy-product-1600x1200.png'),
      fullPage: false,
    });
  });

  baseTest('Visual Capture - repository banner', async ({ page }) => {
    const htmlPath = path.resolve(__dirname, '../../assets/repository-banner.html');
    await page.goto(`file://${htmlPath}`);
    await page.setViewportSize({ width: 3200, height: 1120 });
    await page.waitForLoadState('networkidle');
    await page.screenshot({
      path: path.resolve(__dirname, '../../assets/repository-banner-3200x1120.png'),
      fullPage: false,
    });
  });

  test('capture full application screenshot', async ({ page }) => {
    // Wait for React to finish rendering
    await page.waitForTimeout(1000);
    
    // Capture full page
    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'app-full.png'),
      fullPage: true,
    });
  });

  test('capture with simulated device list', async ({ page }) => {
    // Simulate the engine emitting a device list
    await emitMockEvent(page, 'engine-event', {
      kind: 6,
      code: 0,
      message: JSON.stringify(["Voicemeeter Virtual ASIO", "Focusrite USB ASIO", "ASIO4ALL v2"]),
    });
    
    await page.waitForTimeout(500);
    
    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'app-with-devices.png'),
      fullPage: true,
    });
  });

  test('capture with simulated telemetry', async ({ page }) => {
    // Simulate telemetry data
    await emitMockEvent(page, 'engine-event', {
      kind: 3,
      code: 0,
      message: JSON.stringify({
        cpu_load: 0.15,
        headroom_us: 800,
        peak_load: 0.22,
        xrun_count: 0,
        in_peak_l: 0.75,
        in_peak_r: 0.72,
        in_rms_l: 0.45,
        in_rms_r: 0.43,
        out_peak_l: 0.68,
        out_peak_r: 0.65,
        out_rms_l: 0.40,
        out_rms_r: 0.38,
      }),
    });
    
    await page.waitForTimeout(500);
    
    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'app-with-telemetry.png'),
      fullPage: true,
    });
  });
});
