import { test as base, expect } from '@playwright/test';
import { TAURI_MOCK_SCRIPT, emitMockEvent } from '../mocks/tauri-ipc';

export const test = base.extend({
  page: async ({ page }, use) => {
    // Log console and error messages
    page.on('console', msg => {
      console.log(`[Browser Console] ${msg.type()}: ${msg.text()}`);
    });
    page.on('pageerror', err => {
      console.error(`[Browser PageError] ${err.message}\nStack: ${err.stack}`);
    });

    // Inject the Tauri IPC mocks BEFORE the page loads
    await page.addInitScript(TAURI_MOCK_SCRIPT);

    // Navigate to /
    await page.goto('/');

    // Wait for the page to be fully loaded
    await page.waitForLoadState('load');

    // Wait for the React application to mount by waiting for the header to be visible (up to 15s for Vite dev server compilation)
    await page.locator('header').waitFor({ state: 'visible', timeout: 15000 });

    await use(page);
  },
});

export { expect, emitMockEvent };
