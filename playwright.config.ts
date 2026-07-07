import { defineConfig } from '@playwright/test';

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
        baseURL: 'http://localhost:4173',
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
    command: 'npm run preview',
    port: 4173,
    reuseExistingServer: true,
  },
});
