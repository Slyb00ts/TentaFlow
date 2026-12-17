// =============================================================================
// File: tests/e2e/sidebar-collapse.spec.js
// Description: Collapsible dashboard sidebar (stage N1 of docs/NOTATKI_PLAN.md,
//              section 4.6): the toggle collapses and expands it, the choice
//              survives a reload without a wide first paint, and a collapsed
//              sidebar names every entry in a tooltip (an expanded one shows
//              none, its labels are visible). Real node, real login.
// Example: npx playwright test --project=sidebar-collapse
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');

const BASE_PORT = 18651;
const STORAGE_KEY = 'tentaflow_sidebar_collapsed';
// css/style.css: 260 px expanded, 56 px collapsed (tablet and desktop).
const EXPANDED_WIDTH = 260;
const COLLAPSED_WIDTH = 56;

let PORT;
let proc;

test.beforeAll(async ({}, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  proc = startBinary({ port: PORT, db: `/tmp/e2e-sidebar-collapse-${PORT}.db` });
  await waitForServer(PORT);
});

test.afterAll(async () => {
  stopBinary(proc);
});

const app = (page) => page.locator('.app');
const sidebar = (page) => page.locator('#app-sidebar');
const toggle = (page) => page.locator('#sidebar-toggle');
// tf-button moves ARIA from its host onto the inner <button> (the host keeps
// only data-* mirrors), so the state a screen reader hears is read there.
const toggleButton = (page) => page.locator('#sidebar-toggle button');

async function sidebarWidth(page) {
  return Math.round((await sidebar(page).boundingBox()).width);
}

async function t(page, key) {
  return page.evaluate(async (k) => {
    const { I18n } = await import('/js/i18n.js');
    return I18n.t(k);
  }, key);
}

// Waits out the 0.2 s grid transition: the width is read once it is final.
async function expectWidth(page, width) {
  await expect.poll(() => sidebarWidth(page), { timeout: 5_000 }).toBe(width);
}

// The tooltip of a nav entry as the user sees it: the bubble of the
// tf-tooltip around it, with its text, computed display and opacity, and box.
async function bubbleOf(page, navItem) {
  return navItem.evaluate((el) => {
    const bubble = el.closest('tf-tooltip')?.querySelector('.tf-tooltip-bubble');
    if (!bubble) return null;
    const cs = getComputedStyle(bubble);
    const r = bubble.getBoundingClientRect();
    return {
      text: bubble.textContent.trim(),
      display: cs.display,
      opacity: Number(cs.opacity),
      left: r.left,
      right: r.right,
      top: r.top,
      bottom: r.bottom,
    };
  });
}

test.describe('Dashboard sidebar - collapse', () => {
  test.use({ viewport: { width: 1280, height: 800 } });

  test('toggle collapses and expands, choice persists across reload, tooltips only when collapsed', async ({ page }) => {
    // Records whether the very first `.app` the page ever painted was already
    // collapsed: a stored choice must not flash a wide sidebar first.
    await page.addInitScript(() => {
      window.__firstAppCollapsed = null;
      const check = () => {
        const el = document.querySelector('.app');
        if (el && window.__firstAppCollapsed === null) {
          window.__firstAppCollapsed = el.classList.contains('sidebar-collapsed');
        }
      };
      new MutationObserver(check).observe(document, { subtree: true, childList: true });
    });

    await loginAsAdmin(page, { port: PORT });
    await expect(sidebar(page)).toBeVisible();
    const labelCollapse = await t(page, 'nav.sidebar_collapse');
    const labelExpand = await t(page, 'nav.sidebar_expand');

    // A fresh profile starts expanded: labels visible, no tooltip on hover.
    await expect(app(page)).not.toHaveClass(/sidebar-collapsed/);
    await expect(toggleButton(page)).toHaveAttribute('aria-expanded', 'true');
    await expect(toggleButton(page)).toHaveAttribute('aria-label', labelCollapse);
    await expectWidth(page, EXPANDED_WIDTH);
    const flows = page.locator('.sidebar .nav-item[data-view="flows"]');
    const flowsLabel = (await flows.locator('span').first().textContent()).trim();
    expect(flowsLabel.length).toBeGreaterThan(0);
    await expect(flows.locator('span').first()).toBeVisible();
    await flows.hover();
    await expect.poll(async () => (await bubbleOf(page, flows)).display).toBe('none');

    // Collapse.
    await toggle(page).click();
    await expect(app(page)).toHaveClass(/sidebar-collapsed/);
    await expect(toggleButton(page)).toHaveAttribute('aria-expanded', 'false');
    await expect(toggleButton(page)).toHaveAttribute('aria-label', labelExpand);
    await expectWidth(page, COLLAPSED_WIDTH);
    expect(await page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY)).toBe('1');
    await expect(flows.locator('span').first()).toBeHidden();

    // Every entry carries its own name as the tooltip text.
    const entries = await page.locator('.sidebar .nav-item[data-view]').evaluateAll((els) => els.map((el) => ({
      view: el.dataset.view,
      label: (el.querySelector('span:not(.nav-count)')?.textContent ?? '').trim(),
      tip: el.closest('tf-tooltip')?.getAttribute('text') ?? null,
    })));
    expect(entries.length).toBeGreaterThan(5);
    expect(entries.filter((e) => e.tip !== e.label), 'nav entries without a matching tooltip').toEqual([]);

    // Hovering shows the bubble beside the narrow sidebar, fully on screen.
    const sideBox = await sidebar(page).boundingBox();
    for (const view of ['flows', entries[entries.length - 1].view]) {
      const item = page.locator(`.sidebar .nav-item[data-view="${view}"]`);
      await item.hover();
      await expect.poll(async () => (await bubbleOf(page, item)).opacity, {
        message: `tooltip of ${view} never became visible`,
      }).toBe(1);
      const b = await bubbleOf(page, item);
      expect(b.display).not.toBe('none');
      expect(b.text).toBe(entries.find((e) => e.view === view).label);
      expect(b.left, `${view} tooltip overlaps the sidebar`).toBeGreaterThanOrEqual(sideBox.x + sideBox.width - 1);
      expect(b.right).toBeLessThanOrEqual(1280);
      expect(b.top).toBeGreaterThanOrEqual(0);
      expect(b.bottom).toBeLessThanOrEqual(800);
    }
    // Leaving the entry hides the bubble again.
    await page.mouse.move(900, 400);
    await expect.poll(async () => (await bubbleOf(page, flows)).opacity).toBe(0);

    // A reload keeps the collapsed sidebar from the very first paint.
    await page.reload();
    await expect(sidebar(page)).toBeVisible({ timeout: 30_000 });
    expect(await page.evaluate(() => window.__firstAppCollapsed), 'first paint after reload was expanded').toBe(true);
    await expect(app(page)).toHaveClass(/sidebar-collapsed/);
    await expect(toggleButton(page)).toHaveAttribute('aria-expanded', 'false');
    await expectWidth(page, COLLAPSED_WIDTH);

    // A screen switch with the sidebar collapsed keeps it collapsed.
    await flows.click();
    await expect(page).toHaveURL(/flows/);
    await expect(app(page)).toHaveClass(/sidebar-collapsed/);

    // Expand again: labels back, no tooltip, the choice is stored.
    await toggle(page).click();
    await expect(app(page)).not.toHaveClass(/sidebar-collapsed/);
    await expectWidth(page, EXPANDED_WIDTH);
    expect(await page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY)).toBe('0');
    await expect(flows.locator('span').first()).toBeVisible();
    await flows.hover();
    await expect.poll(async () => (await bubbleOf(page, flows)).display).toBe('none');

    await page.reload();
    await expect(sidebar(page)).toBeVisible({ timeout: 30_000 });
    expect(await page.evaluate(() => window.__firstAppCollapsed)).toBe(false);
    await expect(app(page)).not.toHaveClass(/sidebar-collapsed/);
    await expectWidth(page, EXPANDED_WIDTH);
  });
});
