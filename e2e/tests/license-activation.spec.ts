import { expect, test, type Page } from "@playwright/test";

import { TAURI_MOCK_SCRIPT } from "../mocks/tauri-ipc";

const FREE_LICENSE = {
  edition: "PatchTray Free",
  is_pro: false,
};

const PRO_LICENSE = {
  edition: "PatchTray Pro",
  is_pro: true,
  management_mode: "customer",
  customer_email: "t***@example.com",
  product_name: "PatchTray Pro",
  provider: "patchtray",
  status: "active",
  max_activations: 3,
  valid_until: 1_788_000_000,
};

const EXPIRED_ADMIN_LICENSE = {
  edition: "PatchTray Pro",
  is_pro: false,
  management_mode: "admin",
  customer_email: "admin-issued@example.com",
  product_name: "PatchTray Pro",
  provider: "patchtray",
  status: "expired",
  max_activations: 3,
  valid_until: 1_788_000_000,
};

const ACTIVE_ADMIN_LICENSE = {
  ...EXPIRED_ADMIN_LICENSE,
  is_pro: true,
  status: "active",
  valid_until: 1_888_000_000,
};

async function openLicenseSettings(page: Page, licenseKey?: string) {
  await page.goto("/");
  await page.locator("header").waitFor({ state: "visible", timeout: 15_000 });
  await page.locator('button[title="ASIO Settings"]').click();
  await page.getByRole("tab", { name: "license & pro tiers" }).click();
  if (licenseKey) {
    await page.getByLabel("patchtray license key").fill(licenseKey);
  }
}

test.beforeEach(async ({ page }) => {
  await page.addInitScript(TAURI_MOCK_SCRIPT);
});

test("does not show a failure while successful activation is pending", async ({ page }) => {
  await page.addInitScript(({ freeLicense, proLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => freeLicense;
    overrides.activate_license = () =>
      new Promise((resolve) => window.setTimeout(() => resolve(proLicense), 500));
  }, { freeLicense: FREE_LICENSE, proLicense: PRO_LICENSE });

  await openLicenseSettings(page, "PT-TEST-TEST-TEST-TEST");
  await page.getByRole("button", { name: "activate license" }).click();

  await expect(page.getByRole("button", { name: "activate license" })).toContainText("activating");
  await expect(page.getByText("activation failed", { exact: false })).toHaveCount(0);
  await expect(page.getByLabel("pro edition active")).toBeVisible();
  await expect(page.getByText("activation failed", { exact: false })).toHaveCount(0);
});

test("shows a failure only after activation rejects", async ({ page }) => {
  await page.addInitScript(({ freeLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => freeLicense;
    overrides.activate_license = () =>
      new Promise((_, reject) => window.setTimeout(() => reject(new Error("invalid license")), 250));
  }, { freeLicense: FREE_LICENSE });

  await openLicenseSettings(page, "PT-TEST-TEST-TEST-TEST");
  await page.getByRole("button", { name: "activate license" }).click();

  await expect(page.getByRole("button", { name: "activate license" })).toContainText("activating");
  await expect(page.getByText("activation failed", { exact: false })).toHaveCount(0);
  await expect(page.getByText("activation failed", { exact: false })).toBeVisible();
  await expect(page.getByRole("button", { name: "activate license" })).toContainText("activate");
});

test("keeps an expired admin-managed credential and refreshes it after an admin renewal", async ({ page }) => {
  await page.addInitScript(({ expiredAdminLicense, activeAdminLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => expiredAdminLicense;
    overrides.refresh_license = () => {
      (window as any).__REFRESH_LICENSE_CALLS__ =
        ((window as any).__REFRESH_LICENSE_CALLS__ ?? 0) + 1;
      return new Promise((resolve) => window.setTimeout(() => resolve(activeAdminLicense), 300));
    };
  }, { expiredAdminLicense: EXPIRED_ADMIN_LICENSE, activeAdminLicense: ACTIVE_ADMIN_LICENSE });

  await openLicenseSettings(page);

  await expect(page.getByText("renewal can only be completed by a patchtray administrator", { exact: false })).toBeVisible();
  await expect(page.getByText("protected key remains on this device", { exact: false })).toBeVisible();
  await expect(page.getByLabel("patchtray license key")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "recover lost license" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "rotate or recover license" })).toHaveCount(0);

  const refreshButton = page.getByRole("button", { name: "check license renewal" });
  await refreshButton.click();
  await expect(refreshButton).toContainText("checking");
  await expect(page.getByLabel("pro edition active")).toBeVisible();
  await expect(page.getByText("admin managed", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "rotate or recover license" })).toHaveCount(0);
  await expect.poll(() => page.evaluate(() => (window as any).__REFRESH_LICENSE_CALLS__ ?? 0)).toBe(1);
});

test("keeps self-service recovery available for customer-managed licenses", async ({ page }) => {
  await page.addInitScript(({ proLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => proLicense;
  }, { proLicense: PRO_LICENSE });

  await openLicenseSettings(page);

  await expect(page.getByText("customer managed", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "rotate or recover license" })).toBeVisible();
  await expect(page.getByRole("button", { name: "check license renewal" })).toHaveCount(0);
});

test("does not claim recovery failed while the email request is pending", async ({ page }) => {
  await page.addInitScript(({ freeLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => freeLicense;
    overrides.request_license_recovery = () =>
      new Promise((resolve) => window.setTimeout(() => resolve({
        message: "If that address has a PatchTray Pro license, a recovery code has been sent.",
        expires_in_seconds: 900,
      }), 350));
  }, { freeLicense: FREE_LICENSE });

  await openLicenseSettings(page);
  await page.getByRole("button", { name: "recover lost license" }).click();
  await page.getByLabel("purchase email").fill("test@example.com");
  await page.getByRole("button", { name: "send recovery code" }).click();

  await expect(page.getByRole("button", { name: "send recovery code" })).toContainText("sending");
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(page.getByLabel("recovery code")).toBeVisible();
  await expect(page.getByText("expires in 15 minutes", { exact: false })).toBeVisible();
});

test("confirms recovery, activates this device, and only sends email and code from the UI", async ({ page }) => {
  await page.addInitScript(({ freeLicense, proLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => freeLicense;
    overrides.confirm_license_recovery = (args: unknown) => {
      (window as any).__RECOVERY_CONFIRM_ARGS__ = args;
      return new Promise((resolve) => window.setTimeout(() => resolve(proLicense), 350));
    };
  }, { freeLicense: FREE_LICENSE, proLicense: PRO_LICENSE });

  await openLicenseSettings(page);
  await page.getByRole("button", { name: "recover lost license" }).click();
  await page.getByLabel("purchase email").fill("test@example.com");
  await page.getByRole("button", { name: "send recovery code" }).click();
  await page.getByLabel("recovery code").fill("ABCDE-12345");
  await expect(page.getByText("signs out all other devices", { exact: false })).toBeVisible();
  await page.getByRole("button", { name: "confirm license recovery" }).click();

  await expect(page.getByRole("button", { name: "confirm license recovery" })).toContainText("replacing");
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(page.getByLabel("pro edition active")).toBeVisible();
  const confirmArgs = await page.evaluate(() => (window as any).__RECOVERY_CONFIRM_ARGS__);
  expect(confirmArgs).toEqual({ email: "test@example.com", code: "ABCDE12345" });
});

test("keeps the recovery form open after an invalid or expired code", async ({ page }) => {
  await page.addInitScript(({ freeLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => freeLicense;
    overrides.confirm_license_recovery = () =>
      new Promise((_, reject) => window.setTimeout(() => reject(new Error("invalid code")), 200));
  }, { freeLicense: FREE_LICENSE });

  await openLicenseSettings(page);
  await page.getByRole("button", { name: "recover lost license" }).click();
  await page.getByLabel("purchase email").fill("test@example.com");
  await page.getByRole("button", { name: "send recovery code" }).click();
  await page.getByLabel("recovery code").fill("ABCDE-12345");
  await page.getByRole("button", { name: "confirm license recovery" }).click();

  await expect(page.getByRole("alert")).toContainText("invalid or expired");
  await expect(page.getByLabel("recovery code")).toBeVisible();
  await expect(page.getByLabel("free edition")).toBeVisible();
});

test("offers free-tier users a purchase link that opens the pricing page in a browser", async ({ page }) => {
  await page.addInitScript(({ freeLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => freeLicense;
  }, { freeLicense: FREE_LICENSE });

  await openLicenseSettings(page);

  const buyButton = page.getByRole("button", { name: /buy patchtray pro/ });
  await expect(buyButton).toBeVisible();
  await buyButton.click();

  await expect
    .poll(() => page.evaluate(() =>
      ((window as any).__TAURI_MOCK_INVOKE_LOG__ as { cmd: string; args: any }[])
        .filter((entry) => entry.cmd === "plugin:opener|open_url")
        .map((entry) => entry.args?.url)))
    .toEqual(["https://patchtray.io/pricing"]);
  await expect(page.getByRole("alert")).toHaveCount(0);
});

test("hides the purchase link once pro is active", async ({ page }) => {
  await page.addInitScript(({ proLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => proLicense;
  }, { proLicense: PRO_LICENSE });

  await openLicenseSettings(page);

  await expect(page.getByLabel("pro edition active")).toBeVisible();
  await expect(page.getByRole("button", { name: /buy patchtray pro/ })).toHaveCount(0);
});

test("hides the purchase link for admin-managed licenses", async ({ page }) => {
  await page.addInitScript(({ expiredAdminLicense }) => {
    const overrides = ((window as any).__TAURI_MOCK_OVERRIDE__ ||= {});
    overrides.get_license_info = () => expiredAdminLicense;
  }, { expiredAdminLicense: EXPIRED_ADMIN_LICENSE });

  await openLicenseSettings(page);

  await expect(page.getByRole("button", { name: "check license renewal" })).toBeVisible();
  await expect(page.getByRole("button", { name: /patchtray pro/ })).toHaveCount(0);
});
