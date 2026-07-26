import { defineConfig } from '@playwright/test';

const port = Number(process.env.PATCHTRAY_E2E_PORT ?? 4173);

export default defineConfig({
  testDir: './e2e/tests',
  timeout: 30000,
  retries: 0,
  reporter: 'html',
  outputDir: './e2e/results',
  use: {
    screenshot: 'only-on-failure',
    trace: 'retain-on-failure',
  },
  projects: [
    {
      name: 'browser',
      use: {
        browserName: 'chromium',
        baseURL: `http://localhost:${port}`,
      },
    },
    // The "cdp" project connects over CDP for native Tauri E2E (Windows only)
    // Commented out by default because it requires a compiled .exe
    /*
    {
      name: 'cdp',
      use: {
        // cdp specific options
      },
    },
    */
  ],
  webServer: {
    command: `npm run preview -- --port ${port}`,
    port,
    reuseExistingServer: true,
  },
});
