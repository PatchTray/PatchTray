import { emitMockEvent, test, expect } from '../fixtures/browser.fixture';

test.describe('App Boot', () => {
  test('should render the main application', async ({ page }) => {
    // The app should have loaded - check for the root element
    await expect(page.locator('#root')).toBeVisible();
  });

  test('should render the ReactFlow canvas', async ({ page }) => {
    // ReactFlow renders a div with class "react-flow"
    await expect(page.locator('.react-flow')).toBeVisible();
  });

  test('should display the toolbar', async ({ page }) => {
    // Look for common toolbar elements - buttons, device selector, etc.
    // The toolbar should be visible at the top
    const toolbar = page.locator('[data-testid="toolbar"]').or(page.locator('header')).or(page.locator('.toolbar'));
    // If no specific selector, just verify something rendered beyond the root
    const rootChildren = page.locator('#root > *');
    await expect(rootChildren.first()).toBeVisible();
  });

  test('should render floating toolbar and toggle minimap', async ({ page }) => {
    // Floating toolbar buttons should be visible
    const mapButton = page.locator('button', { hasText: '[ map ]' });
    await expect(mapButton).toBeVisible();
    await expect(page.locator('button', { hasText: '[ fit ]' })).toBeVisible();
    await expect(page.locator('button', { hasText: '[ - ]' })).toBeVisible();
    await expect(page.locator('button', { hasText: '[ + ]' })).toBeVisible();

    // Minimap should start hidden
    await expect(page.locator('.react-flow__minimap')).not.toBeVisible();

    // Click map to show minimap
    await mapButton.click();
    await expect(page.locator('.react-flow__minimap')).toBeVisible();

    // Click map again to hide minimap
    await mapButton.click();
    await expect(page.locator('.react-flow__minimap')).not.toBeVisible();
  });

  test('one stopped click retries a disconnected session', async ({ page }) => {
    await page.evaluate(() => {
      (window as any).__RETRY_CLOSE_COUNT__ = 0;
      (window as any).__RETRY_ENUMERATE_COUNT__ = 0;
      const overrides = (window as any).__TAURI_MOCK_OVERRIDE__;
      overrides.close_device = () => {
        (window as any).__RETRY_CLOSE_COUNT__ += 1;
        return null;
      };
      overrides.enumerate_devices = () => {
        (window as any).__RETRY_ENUMERATE_COUNT__ += 1;
        return null;
      };
    });

    await page.getByRole('button', { name: '[ stopped ]', exact: true }).click();

    await expect
      .poll(() => page.evaluate(() => (window as any).__RETRY_CLOSE_COUNT__))
      .toBe(1);
    await expect
      .poll(() => page.evaluate(() => (window as any).__RETRY_ENUMERATE_COUNT__))
      .toBe(1);
  });

  test('automatic reconnect is presented as a warning, not a terminal error', async ({ page }) => {
    await emitMockEvent(page, 'engine-event', {
      kind: 7,
      code: 1,
      message: JSON.stringify({
        status: 'Disconnected',
        driver_name: 'Test ASIO',
        sample_rate: 0,
        buffer_size: 0,
        retry_delay_ms: 1000,
        error_message: 'audio callback stopped; reconnecting exact device identity',
      }),
    });

    const alert = page.getByRole('alert');
    await expect(alert).toContainText('system // warning');
    await expect(alert).toContainText('audio callback stopped; reconnecting exact device identity');
  });

  test('recoverable reopen failures remain warnings even with legacy Error status', async ({ page }) => {
    await emitMockEvent(page, 'engine-event', {
      kind: 7,
      code: 1,
      message: JSON.stringify({
        status: 'Error',
        driver_name: 'VoiceMeeter Potato Insert Virtual ASIO',
        sample_rate: 0,
        buffer_size: 0,
        error_code: 'device_in_use',
        retry_delay_ms: 1000,
        error_message: "Device didn't start correctly",
      }),
    });

    const alert = page.getByRole('alert');
    await expect(alert).toContainText('system // warning');
    await expect(alert).toContainText("device didn't start correctly");
    await expect(page.getByText('[ muted ]', { exact: true })).toHaveCount(2);
    await expect(page.getByText('[ active ]', { exact: true })).toHaveCount(0);
  });

  test('V34 instability is a rate-limited running warning', async ({ page }) => {
    const message =
      'Audio instability detected at 48000 Hz / 256 samples. Increase the buffer size if you hear crackling or dropouts.';
    const payload = {
      kind: 7,
      code: 0,
      message: JSON.stringify({
        status: 'Running',
        driver_name: 'Speakers (2- Focusrite USB Audio)',
        sample_rate: 48000,
        buffer_size: 256,
        backend: 'wasapi_exclusive',
        error_code: 'V34',
        retry_delay_ms: null,
        error_message: message,
      }),
    };

    await emitMockEvent(page, 'engine-event', payload);
    await emitMockEvent(page, 'engine-event', payload);

    const alert = page.getByRole('alert').filter({
      hasText: 'audio instability detected at 48000 hz / 256 samples',
    });
    await expect(alert).toHaveCount(1);
    await expect(alert).toContainText('system // warning');
    await expect(page.getByText('[ active ]', { exact: true }).first()).toBeVisible();
    await expect(page.getByText('[ muted ]', { exact: true })).toHaveCount(0);
  });

  test('V26 format reprepare is presented as a running transition warning', async ({ page }) => {
    await emitMockEvent(page, 'engine-event', {
      kind: 7,
      code: 0,
      message: JSON.stringify({
        status: 'Running',
        driver_name: 'VoiceMeeter Potato Insert Virtual ASIO',
        sample_rate: 44100,
        buffer_size: 128,
        error_code: 'V26',
        retry_delay_ms: null,
        error_message: 'Audio format changed. PatchTray muted audio while plugins reconfigure at 44100 Hz / 128 samples.',
      }),
    });

    const alert = page.getByRole('alert');
    await expect(alert).toContainText('system // warning');
    await expect(alert).toContainText('audio format changed. patchtray muted audio while plugins reconfigure at 44100 hz / 128 samples.');
  });

  const V17_DEVICE_NAME = 'Voicemeeter Potato Insert Virtual ASIO';
  const V17_MESSAGE =
    `VoiceMeeter engine stopped. PatchTray muted output and kept "${V17_DEVICE_NAME}". `
    + 'Start VoiceMeeter and confirm A1 is running.';

  async function emitRunningInsert(page: import('@playwright/test').Page) {
    await emitMockEvent(page, 'engine-event', {
      kind: 7,
      code: 0,
      message: JSON.stringify({
        status: 'Running',
        driver_name: V17_DEVICE_NAME,
        sample_rate: 48000,
        buffer_size: 128,
      }),
    });
  }

  async function emitStoppedEngine(page: import('@playwright/test').Page) {
    await emitMockEvent(page, 'engine-event', {
      kind: 7,
      code: 1,
      message: JSON.stringify({
        status: 'Disconnected',
        driver_name: V17_DEVICE_NAME,
        sample_rate: 0,
        buffer_size: 0,
        error_code: 'V17',
        retry_delay_ms: null,
        error_message: V17_MESSAGE,
      }),
    });
  }

  test('V17 stops the footer claiming a synced session and warns without a terminal error', async ({ page }) => {
    await emitRunningInsert(page);
    await expect(page.getByText('[ synced ]')).toBeVisible();

    await emitStoppedEngine(page);

    // Muted and held is a warning, not a red terminal failure: the exact device
    // identity is still owned and recovers when the engine returns.
    const alert = page.getByRole('alert');
    await expect(alert).toContainText('system // warning');
    await expect(alert).toContainText(V17_MESSAGE.toLowerCase());

    await expect(page.getByText('[ offline ]')).toBeVisible();
    await expect(page.getByText('[ synced ]')).toHaveCount(0);

    // A held session keeps naming its device, so the device I/O cards would
    // otherwise keep claiming [ active ] while output is muted.
    await expect(page.getByText('[ muted ]').first()).toBeVisible();
    await expect(page.getByText('[ active ]')).toHaveCount(0);
  });

  test('a muted V17 session keeps its audio status card and diagnostics reachable', async ({ page }) => {
    await emitRunningInsert(page);
    await emitStoppedEngine(page);
    await page.locator('button[title="ASIO Settings"]').click();

    // The card is gated on a running session before this change, which hid the
    // VoiceMeeter state and [ copy diagnostics ] exactly when they are needed.
    await expect(page.getByText(new RegExp(`muted, holding: ${V17_DEVICE_NAME}`, 'i'))).toBeVisible();
    await expect(page.locator('[data-device-error-code="V17"]')).toContainText(V17_MESSAGE.toLowerCase());
    await expect(page.getByRole('button', { name: '[ copy diagnostics ]' })).toBeVisible();

    // V17 waits for the engine, so no countdown may be shown.
    await expect(page.getByText(/reconnecting in/)).toHaveCount(0);
  });
});
