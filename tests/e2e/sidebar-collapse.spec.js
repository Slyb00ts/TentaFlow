// =============================================================================
// File: tests/e2e/sidebar-collapse.spec.js
// Description: The menu around every screen (tentaflow-view/src/frame.rs) at a
//              real node: it is left with its pictures only and is wide again,
//              the choice survives a reload without a wide first paint, each
//              picture says its name, and a closed part opens beside it.
// Example: npx playwright test --project=sidebar-collapse
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { isSmall, menu, menuEntry, menuWidth, openFromMenu, toggleMenu } = require('./helpers/menu');

const BASE_PORT = 18651;
const STORAGE_KEY = 'tentaflow_sidebar_collapsed';
// tentaflow-view/style/frame.css: `.tv-program`.
const WIDE = 240;
const SMALL = 56;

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

const stored = (page) => page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY);
// Waits out the transition: the width is read once it is final.
const expectWidth = (page, width) => expect.poll(() => menuWidth(page), { timeout: 5_000 }).toBe(width);

test.use({ viewport: { width: 1280, height: 800 } });

test('the menu is as wide as it was left, from the first paint on', async ({ page }) => {
  // The widest and the narrowest the menu ever was since the page began.
  await page.addInitScript(() => {
    window.__widths = [];
    const look = () => {
      const width = document.querySelector('.app')?.shadowRoot?.querySelector('.tv-side')?.getBoundingClientRect().width;
      if (width) window.__widths.push(Math.round(width));
      requestAnimationFrame(look);
    };
    requestAnimationFrame(look);
  });
  await loginAsAdmin(page, { port: PORT });
  await expectWidth(page, WIDE);

  await toggleMenu(page);
  await expectWidth(page, SMALL);
  expect(await stored(page)).toBe('1');

  await page.reload();
  await expect(menu(page)).toBeVisible({ timeout: 30_000 });
  await expectWidth(page, SMALL);
  expect(await page.evaluate(() => Math.max(...window.__widths)), 'the menu was wide for a moment').toBe(SMALL);

  // Another screen does not change it.
  await openFromMenu(page, 'chat');
  await expect(page).toHaveURL(/chat/);
  expect(await isSmall(page)).toBe(true);

  await toggleMenu(page);
  await expectWidth(page, WIDE);
  expect(await stored(page)).toBe('0');
  await page.reload();
  await expect(menu(page)).toBeVisible({ timeout: 30_000 });
  await expectWidth(page, WIDE);
  expect(await page.evaluate(() => Math.min(...window.__widths)), 'the menu was narrow for a moment').toBe(WIDE);
});

test('with only its pictures shown every entry says its name and every part opens beside', async ({ page }) => {
  await loginAsAdmin(page, { port: PORT });
  if (!(await isSmall(page))) await toggleMenu(page);
  await expectWidth(page, SMALL);
  const entries = await menu(page).locator('.tv-side__one').evaluateAll((all) => all.map((own) => [own.getAttribute('aria-label'), own.querySelector('.tv-side__label').textContent]));
  expect(entries.length).toBeGreaterThan(5);
  expect(entries.filter(([said, name]) => !name || said !== name)).toEqual([]);

  // An entry of a closed part cannot be reached by the keyboard until it opens.
  await expect(menu(page).locator('.tv-side__fold', { has: menuEntry(page, 'services') })).toHaveAttribute('inert', '');
  await openFromMenu(page, 'services');
  await expect(page).toHaveURL(/services/);
  await expect(page.locator('.tv-pop--menu')).toHaveCount(0);
  await expect(menu(page).locator('.tv-side__part.is-on')).toHaveCount(1);
});
