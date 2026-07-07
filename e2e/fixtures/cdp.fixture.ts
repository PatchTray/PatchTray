import { test as base, expect, BrowserContext, Page, chromium } from '@playwright/test';
import { spawn, ChildProcess } from 'child_process';
import * as path from 'path';
import * as fs from 'fs';
import * as os from 'os';

/**
 * JSDoc:
 * This fixture is Windows-only and requires a pre-built debug binary.
 * It launches the compiled PatchTray.exe and connects to its WebView2
 * via Chrome DevTools Protocol (CDP).
 */
const TAURI_EXE_PATH = path.join(__dirname, '../../src-tauri/target/debug/patchtray.exe');

export const test = base.extend<{}>({
  browser: async ({}, use, testInfo) => {
    // Assign a unique CDP port per worker: 9000 + testInfo.workerIndex
    const cdpPort = 9000 + testInfo.workerIndex;

    // Create a unique user data dir in os.tmpdir() per worker
    const userDataDir = path.join(os.tmpdir(), `patchtray-test-profile-${testInfo.workerIndex}`);

    if (fs.existsSync(userDataDir)) {
      try {
        fs.rmSync(userDataDir, { recursive: true, force: true });
      } catch (err) {
        // Ignore errors during initial cleanup
      }
    }
    fs.mkdirSync(userDataDir, { recursive: true });

    // Spawn the Tauri exe with the required environment variables:
    // - WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: --remote-debugging-port=${cdpPort}
    // - WEBVIEW2_USER_DATA_FOLDER: the unique user data dir
    const child: ChildProcess = spawn(TAURI_EXE_PATH, [], {
      env: {
        ...process.env,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${cdpPort}`,
        WEBVIEW2_USER_DATA_FOLDER: userDataDir,
      },
      stdio: 'ignore',
    });

    let browser;
    let connected = false;

    // Poll up to 20 times (500ms each) to connect via playwright.chromium.connectOverCDP()
    for (let i = 0; i < 20; i++) {
      try {
        browser = await chromium.connectOverCDP(`http://127.0.0.1:${cdpPort}`);
        connected = true;
        break;
      } catch (err) {
        if (child.exitCode !== null) {
          throw new Error(`Tauri process exited early with code ${child.exitCode}`);
        }
        await new Promise((resolve) => setTimeout(resolve, 500));
      }
    }

    if (!connected || !browser) {
      if (child.pid) {
        try {
          child.kill();
        } catch (err) {
          // Ignore
        }
      }
      try {
        fs.rmSync(userDataDir, { recursive: true, force: true });
      } catch (err) {
        // Ignore
      }
      throw new Error(`Failed to connect to WebView2 via CDP on port ${cdpPort}`);
    }

    // Provide browser to tests
    await use(browser);

    // On teardown: close browser, kill process, clean up user data dir
    try {
      await browser.close();
    } catch (err) {
      // Ignore
    }

    if (child.pid) {
      try {
        child.kill();
      } catch (err) {
        // Ignore
      }
    }

    // Give a short delay to ensure files are released before deleting user data dir
    await new Promise((resolve) => setTimeout(resolve, 1000));
    try {
      fs.rmSync(userDataDir, { recursive: true, force: true });
    } catch (err) {
      console.warn(`Failed to clean up user data directory ${userDataDir}:`, err);
    }
  },

  context: async ({ browser }, use) => {
    // Override context: grabs browser.contexts()[0]
    const contexts = browser.contexts();
    if (contexts.length === 0) {
      throw new Error('No browser contexts found in the WebView2 instance.');
    }
    await use(contexts[0]);
  },

  page: async ({ context }, use) => {
    // Override page: grabs context.pages()[0]
    let page = context.pages()[0];
    if (!page) {
      // Poll to get the first page if it's not immediately available
      for (let i = 0; i < 20; i++) {
        const pages = context.pages();
        if (pages.length > 0) {
          page = pages[0];
          break;
        }
        await new Promise((resolve) => setTimeout(resolve, 200));
      }
    }
    if (!page) {
      throw new Error('No pages found in the browser context.');
    }
    await use(page);
  },
});

export { expect };
