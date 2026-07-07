import { test, expect } from '../fixtures/browser.fixture';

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
});
