import { test as base, expect, type Page } from '@playwright/test';
import { TAURI_MOCK_SCRIPT, emitMockEvent } from '../mocks/tauri-ipc';
import path from 'path';
import { fileURLToPath } from 'url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SCREENSHOT_DIR = path.join(__dirname, '..', 'screenshots');

/**
 * Custom fixture for updater/recovery E2E tests.
 *
 * The base browser fixture navigates to '/' immediately after injecting mocks,
 * leaving no window for tests to override `get_startup_status` / `check_for_update`
 * before the app's init effects fire. This fixture accepts a `mockOverrides` option
 * that is injected via `page.addInitScript` BEFORE navigation, so the override map
 * is populated when `invoke("get_startup_status")` runs on first paint.
 *
 * Usage (per-describe override):
 *   test.describe('my group', () => {
 *     test.use({ mockOverrides: { get_startup_status: { ... } } });
 *     test('my test', async ({ page }) => { ... });
 *   });
 */
const test = base.extend<{ mockOverrides: Record<string, any> }>({
  mockOverrides: async ({}, use) => {
    await use({});
  },
  page: async ({ page, mockOverrides }, use) => {
    page.on('console', (msg) => {
      console.log(`[Browser Console] ${msg.type()}: ${msg.text()}`);
    });
    page.on('pageerror', (err) => {
      console.error(`[Browser PageError] ${err.message}\nStack: ${err.stack}`);
    });

    // Inject the Tauri IPC mocks BEFORE the page loads.
    await page.addInitScript(TAURI_MOCK_SCRIPT);

    // Inject per-test overrides BEFORE the page loads, so they are in place
    // when the app's init effects call invoke("get_startup_status") etc.
    if (Object.keys(mockOverrides).length > 0) {
      await page.addInitScript((overrides) => {
        (window as any).__TAURI_MOCK_OVERRIDE__ = (window as any).__TAURI_MOCK_OVERRIDE__ || {};
        for (const [cmd, value] of Object.entries(overrides)) {
          (window as any).__TAURI_MOCK_OVERRIDE__[cmd] = value;
        }
      }, mockOverrides);
    }

    // Navigate to /
    await page.goto('/');

    // Wait for the page to be fully loaded
    await page.waitForLoadState('load');

    await use(page);
  },
});

// ---------------------------------------------------------------------------
// Shared constants
// ---------------------------------------------------------------------------

/** Update available response for check_for_update. */
const UPDATE_AVAILABLE = {
  available: true,
  current_version: '0.1.0',
  version: '0.2.0',
  notes: 'Bug fixes and ASIO stability improvements.',
};

/** Health-check-in-progress startup status (recovery_mode, not recovery_required). */
const RECOVERY_HEALTH_CHECK = {
  running_version: '0.2.0',
  recovery_mode: true,
  recovery_required: false,
  target_version: '0.2.0',
  attempt_count: 1,
  phase: 'booting_target',
  message: 'PatchTray 0.2.0 is completing a five-second post-update health check.',
};

/** Normal startup status — no recovery, no update pending. */
const NORMAL_STARTUP = {
  running_version: '0.1.0',
  recovery_mode: false,
  recovery_required: false,
  attempt_count: 0,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/**
 * Wait for the boot shield to disappear. The boot shield is a full-screen
 * `fixed inset-0 z-[190]` div that covers the app until startup status is
 * resolved and setup is decided. In normal boot it disappears quickly.
 *
 * In recovery mode the header never mounts (the recovery screen is portaled
 * to body), so we wait for the recovery dialog instead.
 */
async function waitForBootShieldGone(page: Page) {
  await page.locator('header').waitFor({ state: 'visible', timeout: 15000 });
}

/**
 * Wait for the recovery screen to appear (portaled to body, z-[300]).
 */
async function waitForRecoveryScreen(page: Page) {
  await page
    .locator('[role="alertdialog"], [role="dialog"]')
    .filter({ hasText: 'system //' })
    .first()
    .waitFor({ state: 'visible', timeout: 15000 });
}

/**
 * Wait for the update notice panel to appear (bottom-right aside).
 * When check_for_update returns available:true, the background check during
 * init automatically opens this panel — no need to click the chip.
 */
async function waitForUpdatePanel(page: Page) {
  const panel = page.locator('aside[aria-label="update status"]');
  await expect(panel).toBeVisible({ timeout: 15000 });
  return panel;
}

/**
 * Verify update availability is card-first, then dismiss the card to reveal
 * the persistent status-bar action.
 */
async function dismissAvailableUpdateCard(page: Page) {
  const updatePanel = page.locator('aside[aria-label="update status"]');
  const statusButton = page.getByRole('button', { name: 'update 0.2.0 available' });

  await expect(updatePanel).toBeVisible({ timeout: 15000 });
  await expect(statusButton).not.toBeVisible();
  await updatePanel.getByRole('button', { name: 'dismiss' }).click();
  await expect(updatePanel).not.toBeVisible();
  await expect(statusButton).toBeVisible();
}

/** Click the revealed update action and return the About settings panel. */
async function openAvailableUpdateSettings(page: Page) {
  const statusButton = page.getByRole('button', { name: 'update 0.2.0 available' });
  await statusButton.click();

  const updatesPanel = page.locator('#settings-panel-about');
  await expect(updatesPanel).toBeVisible();
  return updatesPanel;
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// (a) Normal boot — no update available
test.describe('Updater / Recovery UI', () => {
  test('normal boot — no update available', async ({ page }) => {
    await waitForBootShieldGone(page);

    // No update notice panel should be visible (the aside with "system // update").
    const updatePanel = page.locator('aside[aria-label="update status"]');
    await expect(updatePanel).not.toBeVisible();

    // Update checks no longer occupy the canvas.
    const checkButton = page.getByRole('button', { name: 'check for updates' });
    await expect(checkButton).not.toBeVisible();

    // Manual checks live in the dedicated Settings tab.
    await page.locator('button[title="ASIO Settings"]').click();
    await page.getByRole('tab', { name: 'about' }).click();
    await expect(checkButton).toBeVisible();
    await expect(page.locator('#settings-panel-about')).toContainText('patchtray 0.1.0');
  });

  test('manual check from settings reports an available update', async ({ page }) => {
    await waitForBootShieldGone(page);

    await page.locator('button[title="ASIO Settings"]').click();
    await page.getByRole('tab', { name: 'about' }).click();

    // Change the mock after the quiet startup check so this click exercises the
    // user-initiated Settings path rather than the automatic boot probe.
    await page.evaluate((availableUpdate) => {
      (window as any).__TAURI_MOCK_OVERRIDE__ = (window as any).__TAURI_MOCK_OVERRIDE__ || {};
      (window as any).__TAURI_MOCK_OVERRIDE__['check_for_update'] = availableUpdate;
    }, UPDATE_AVAILABLE);

    await page.getByRole('button', { name: 'check for updates' }).click();

    const updatesPanel = page.locator('#settings-panel-about');
    await expect(updatesPanel).toContainText('update available');
    await expect(updatesPanel).toContainText('patchtray 0.2.0');
    await dismissAvailableUpdateCard(page);

    // A user-initiated recheck re-arms the card-first experience, even after
    // the previous availability card was dismissed.
    await page.getByRole('button', { name: 'check for updates' }).click();
    await dismissAvailableUpdateCard(page);
  });
});

// (b) Update available — status bar opens update settings
test.describe('Update available', () => {
  test.use({ mockOverrides: { check_for_update: UPDATE_AVAILABLE } });

  test('status bar action opens update settings', async ({ page }) => {
    await waitForBootShieldGone(page);

    await dismissAvailableUpdateCard(page);

    const updatesPanel = await openAvailableUpdateSettings(page);

    // Verify Settings opens directly on About.
    await expect(page.getByRole('tab', { name: 'about' })).toHaveAttribute('aria-selected', 'true');

    // Verify version 0.2.0 is shown.
    await expect(updatesPanel.locator('text=0.2.0')).toBeVisible();

    // Verify the release notes are shown.
    await expect(
      updatesPanel.locator('text=Bug fixes and ASIO stability improvements.')
    ).toBeVisible();

    // Verify installation remains an explicit confirmation inside Settings.
    await expect(updatesPanel.locator('button', { hasText: 'install update' })).toBeVisible();
    await expect(updatesPanel.locator('button', { hasText: 'check for updates' })).toBeVisible();

    // Opening Settings does not consume the persistent status action.
    await expect(page.getByRole('button', { name: 'update 0.2.0 available' })).toBeVisible();

    await page.screenshot({ path: path.join(SCREENSHOT_DIR, 'update-available.png') });
  });
});

// (c) Update install — progress and installing state
test.describe('Update install', () => {
  test.use({ mockOverrides: { check_for_update: UPDATE_AVAILABLE } });

  test('progress and installing state', async ({ page }) => {
    await waitForBootShieldGone(page);

    await dismissAvailableUpdateCard(page);
    const updatesPanel = await openAvailableUpdateSettings(page);

    const statusButton = page.getByRole('button', { name: 'update 0.2.0 available' });
    await expect(statusButton).toBeVisible();

    const installButton = updatesPanel.locator('button', { hasText: 'install update' });
    await expect(installButton).toBeVisible();
    await installButton.click();

    // Installation owns the update UI from this point onward.
    await expect(statusButton).not.toBeVisible();

    // Installation progress remains a high-visibility system notice.
    const updatePanel = await waitForUpdatePanel(page);

    // Emit download progress events — 50%.
    await emitMockEvent(page, 'update-status', {
      phase: 'downloading',
      version: '0.2.0',
      downloaded_bytes: 500000,
      total_bytes: 1000000,
    });

    // Verify progress bar is visible and shows 50%.
    const progressbar = page.locator('[role="progressbar"]');
    await expect(progressbar).toBeVisible();
    await expect(progressbar).toHaveAttribute('aria-valuenow', '50');

    // Verify status text shows downloading.
    await expect(page.locator('text=downloading update')).toBeVisible();

    // Complete the download — 100%.
    await emitMockEvent(page, 'update-status', {
      phase: 'downloading',
      version: '0.2.0',
      downloaded_bytes: 1000000,
      total_bytes: 1000000,
    });

    // Verify progress shows 100%.
    await expect(progressbar).toHaveAttribute('aria-valuenow', '100');

    // Verifying phase.
    await emitMockEvent(page, 'update-status', {
      phase: 'verifying',
      version: '0.2.0',
    });
    await expect(page.locator('text=verifying download')).toBeVisible();

    // Preparing phase.
    await emitMockEvent(page, 'update-status', {
      phase: 'preparing',
      version: '0.2.0',
    });
    await expect(page.locator('text=preparing safe shutdown')).toBeVisible();

    // Installing phase.
    await emitMockEvent(page, 'update-status', {
      phase: 'installing',
      version: '0.2.0',
    });
    await expect(page.locator('text=starting installer')).toBeVisible();

    await page.screenshot({ path: path.join(SCREENSHOT_DIR, 'update-installing.png') });
  });
});

// (d) Update error — error panel shows
test.describe('Update error', () => {
  test.use({ mockOverrides: { check_for_update: UPDATE_AVAILABLE } });

  test('error panel shows', async ({ page }) => {
    await waitForBootShieldGone(page);

    await dismissAvailableUpdateCard(page);
    const updatesPanel = await openAvailableUpdateSettings(page);

    const installButton = updatesPanel.locator('button', { hasText: 'install update' });
    await expect(installButton).toBeVisible();
    await installButton.click();

    const updatePanel = await waitForUpdatePanel(page);

    // Emit error event.
    await emitMockEvent(page, 'update-status', {
      phase: 'error',
      error: 'download failed: network timeout',
    });

    // Verify error panel appears with the error message.
    await expect(updatePanel.locator('text=update could not finish')).toBeVisible();
    await expect(updatePanel.locator('text=download failed: network timeout')).toBeVisible();

    // Verify [ check again ] button is present.
    await expect(updatePanel.locator('button', { hasText: 'check again' })).toBeVisible();

    await page.screenshot({ path: path.join(SCREENSHOT_DIR, 'update-error.png') });
  });
});

// (e) Recovery mode — health check in progress
test.describe('Recovery — health check', () => {
  test.use({ mockOverrides: { get_startup_status: RECOVERY_HEALTH_CHECK } });

  test('health check in progress', async ({ page }) => {
    await waitForRecoveryScreen(page);

    // Verify health-check-in-progress state (not the retry button).
    await expect(page.locator('text=confirming this build is healthy')).toBeVisible();

    // The progressbar has aria-label="health check in progress" (not visible text).
    await expect(page.locator('[role="progressbar"][aria-label="health check in progress"]')).toBeVisible();

    // The retry button should NOT be present (recovery_required is false).
    await expect(page.locator('button', { hasText: 'retry normal startup' })).not.toBeVisible();

    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'update-recovery-health-check.png'),
    });
  });
});

// (f) Recovery mode — recovery required (3+ failed boots)
test.describe('Recovery — required', () => {
  test.use({
    mockOverrides: {
      get_startup_status: {
        running_version: '0.2.0',
        recovery_mode: true,
        recovery_required: true,
        target_version: '0.2.0',
        attempt_count: 4,
        phase: 'booting_target',
        message:
          'PatchTray 0.2.0 failed to complete startup 4 times. Recovery mode remains active until you retry normal mode.',
      },
    },
  });

  test('recovery required (3+ failed boots)', async ({ page }) => {
    await waitForRecoveryScreen(page);

    // Verify recovery-required state.
    await expect(page.locator('text=normal audio startup is paused')).toBeVisible();

    // Verify the [ retry normal startup ] button is present.
    const retryButton = page.locator('button', { hasText: 'retry normal startup' });
    await expect(retryButton).toBeVisible();

    // Verify attempt count is shown.
    await expect(page.locator('text=startup attempts: 4')).toBeVisible();

    await page.screenshot({
      path: path.join(SCREENSHOT_DIR, 'update-recovery-required.png'),
    });
  });
});

// (g) Recovery complete — auto-resume
test.describe('Recovery — complete', () => {
  test.use({ mockOverrides: { get_startup_status: RECOVERY_HEALTH_CHECK } });

  test('auto-resume after recovery complete', async ({ page }) => {
    await waitForRecoveryScreen(page);

    // Verify we are in health-check state.
    await expect(page.locator('text=confirming this build is healthy')).toBeVisible();

    // After the recovery-complete event fires, the app clears recovery locally and
    // re-runs initApp (bootAttempt increments), which calls get_startup_status again.
    // Switch the mock to normal status so the second call boots the app normally.
    await page.evaluate((normalStatus) => {
      (window as any).__TAURI_MOCK_OVERRIDE__ = (window as any).__TAURI_MOCK_OVERRIDE__ || {};
      (window as any).__TAURI_MOCK_OVERRIDE__['get_startup_status'] = normalStatus;
    }, NORMAL_STARTUP);

    // Emit the recovery-complete event — the app should clear recovery and boot normally.
    await emitMockEvent(page, 'update-recovery-complete', {});

    // The recovery screen should disappear and the normal app should boot.
    // The boot shield reappears briefly while initApp re-runs, then clears.
    await waitForBootShieldGone(page);

    // Verify the recovery screen is gone.
    await expect(page.locator('text=confirming this build is healthy')).not.toBeVisible();

    // Double-check the recovery dialog is gone.
    await expect(
      page
        .locator('[role="alertdialog"], [role="dialog"]')
        .filter({ hasText: 'system // post-update health check' })
    ).not.toBeVisible();
  });
});

// (h) Interrupted update message
test.describe('Interrupted update', () => {
  test.use({
    mockOverrides: {
      get_startup_status: {
        running_version: '0.1.0',
        recovery_mode: false,
        recovery_required: false,
        source_version: '0.1.0',
        target_version: '0.2.0',
        phase: 'interrupted',
        attempt_count: 0,
        message: 'The update from 0.1.0 to 0.2.0 was interrupted.',
      },
    },
  });

  test('interrupted update message', async ({ page }) => {
    await waitForBootShieldGone(page);

    // The interrupted update notice should appear (not the recovery screen).
    const updatePanel = page.locator('aside[aria-label="update status"]');
    await expect(updatePanel).toBeVisible({ timeout: 10000 });

    // Verify interrupted message is shown.
    await expect(updatePanel.locator('text=update was interrupted')).toBeVisible();
    await expect(
      updatePanel.locator('text=the update from 0.1.0 to 0.2.0 was interrupted.')
    ).toBeVisible();

    // Verify [ check again ] button is present.
    await expect(updatePanel.locator('button', { hasText: 'check again' })).toBeVisible();

    await page.screenshot({ path: path.join(SCREENSHOT_DIR, 'update-interrupted.png') });
  });
});
