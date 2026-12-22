// =============================================================================
// File: tests/e2e/addon-workspace.spec.js
// Description: Full-screen addon apps (stage N2 of docs/NOTATKI_PLAN.md, plan
//              section C.3): sdk-showcase and Notatki declare
//              `[application] layout = "workspace"`, so at 1280x800, 1920x1080
//              and 390x844 `.main` has no padding, the addon shell fills
//              `.main` exactly, the page itself never scrolls and the shell's
//              bottom padding is the safe-area inset. Focus mode of the
//              showcase "n2" demo (its button and Mod+Shift+E) collapses the
//              sidebar without touching the user's stored choice and gives the
//              user's own choice back afterwards - for both stored choices.
// Example: npx playwright test --project=addon-workspace
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const { SHELL, N2_PERMISSIONS, openShowcase, openN2, waitN2, byTid } = require('./helpers/n2-panel');

const BASE_PORT = 18741;
const NOTES_PERMISSIONS = ['ui', 'sql.read', 'sql.write', 'state.read', 'state.write', 'directory.read', 'user_info'];
const VIEWPORTS = [
  { width: 1280, height: 800 },
  { width: 1920, height: 1080 },
  { width: 390, height: 844 },
];
const STORAGE_KEY = 'tentaflow_sidebar_collapsed';
// css/style.css: 260 px expanded, 56 px collapsed (tablet and desktop).
const EXPANDED_WIDTH = 260;
const COLLAPSED_WIDTH = 56;

let PORT;
let proc;
let showcaseId;
let notesId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(180_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  proc = startBinary({ port: PORT, db: `/tmp/e2e-addon-workspace-${PORT}.db` });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  showcaseId = await installAddonInstance(page, {
    packageId: 'sdk-showcase', displayName: 'Showcase Workspace E2E', permissions: N2_PERMISSIONS,
  });
  notesId = await installAddonInstance(page, {
    packageId: 'notes', displayName: 'Notatki Workspace E2E', permissions: NOTES_PERMISSIONS,
  });
  await page.close();
});

test.afterAll(() => stopBinary(proc));

// Geometry of the page as the user sees it, once the dashboard's entry
// animation (`#app-root.is-emerging`, a scale-in after a page load) is over.
async function geometry(page) {
  await expect(page.locator('#app-root')).not.toHaveClass(/is-emerging/, { timeout: 10_000 });
  return page.evaluate((shellSel) => {
    const main = document.querySelector('#main');
    const shell = document.querySelector(shellSel);
    const rect = (el) => {
      const r = el.getBoundingClientRect();
      return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) };
    };
    const mcs = getComputedStyle(main);
    const scs = getComputedStyle(shell);
    // What env(safe-area-inset-bottom) resolves to in this browser.
    const probe = document.createElement('div');
    probe.style.cssText = 'position:fixed;visibility:hidden;padding-bottom:env(safe-area-inset-bottom)';
    document.body.appendChild(probe);
    const safeArea = getComputedStyle(probe).paddingBottom;
    probe.remove();
    const se = document.scrollingElement;
    return {
      layout: shell.dataset.layout ?? null,
      inScreen: !!shell.closest('tf-screen.addon-workspace'),
      mainPadding: [mcs.paddingTop, mcs.paddingRight, mcs.paddingBottom, mcs.paddingLeft],
      main: rect(main),
      shell: rect(shell),
      shellPaddingBottom: scs.paddingBottom,
      safeArea,
      pageScroll: { sh: se.scrollHeight, ch: se.clientHeight, sw: se.scrollWidth, cw: se.clientWidth },
      mainScroll: { sh: main.scrollHeight, ch: main.clientHeight },
    };
  }, SHELL);
}

function expectFullScreen(g, label, vp) {
  // .main is the whole viewport beside the sidebar (desktop) or below the
  // top bar (phone); a shell that matches a collapsed .main proves nothing.
  expect(g.main.w, `${label}: .main width`).toBeGreaterThanOrEqual(vp.width - EXPANDED_WIDTH - 1);
  expect(g.main.h, `${label}: .main height`).toBeGreaterThanOrEqual(vp.height - 80);
  expect(g.layout, `${label}: shell layout`).toBe('workspace');
  expect(g.inScreen, `${label}: shell inside tf-screen.addon-workspace`).toBe(true);
  expect(g.mainPadding, `${label}: .main padding`).toEqual(['0px', '0px', '0px', '0px']);
  for (const k of ['x', 'y', 'w', 'h']) {
    expect(Math.abs(g.shell[k] - g.main[k]), `${label}: shell ${k} ${g.shell[k]} vs .main ${g.main[k]}`).toBeLessThanOrEqual(1);
  }
  expect(g.pageScroll.sh, `${label}: page scrolls vertically`).toBeLessThanOrEqual(g.pageScroll.ch);
  expect(g.pageScroll.sw, `${label}: page scrolls horizontally`).toBeLessThanOrEqual(g.pageScroll.cw);
  expect(g.mainScroll.sh, `${label}: .main scrolls`).toBeLessThanOrEqual(g.mainScroll.ch);
  expect(g.shellPaddingBottom, `${label}: shell bottom padding = safe-area inset`).toBe(g.safeArea);
}

const app = (page) => page.locator('.app');
const sidebarWidth = async (page) => Math.round((await page.locator('#app-sidebar').boundingBox()).width);

test.describe('Addon apps on the full screen (N2, C.3)', () => {
  for (const vp of VIEWPORTS) {
    test(`sdk-showcase (catalog and n2) and Notatki fill .main at ${vp.width}x${vp.height}`, async ({ page }) => {
      test.setTimeout(120_000);
      const errors = collectConsoleErrors(page);
      await page.setViewportSize(vp);
      await loginAsAdmin(page, { port: PORT });
      // On a phone the nav sits in a drawer; the app is reached by its route.
      const label = `${vp.width}x${vp.height}`;
      const report = {};
      if (vp.width < 768) {
        await page.goto(`https://127.0.0.1:${PORT}/#/addon-app?addonId=${encodeURIComponent(showcaseId)}&panelId=main`);
        await expect(byTid(page, 'open-n2-demo')).toBeVisible({ timeout: 15_000 });
      } else {
        await openShowcase(page, showcaseId);
      }
      let g = await geometry(page);
      report.showcase_main = g;
      expectFullScreen(g, `${label} showcase catalog`, vp);

      await byTid(page, 'open-n2-demo').click();
      await waitN2(page);
      g = await geometry(page);
      report.showcase_n2 = g;
      expectFullScreen(g, `${label} showcase n2`, vp);

      if (vp.width < 768) {
        await page.goto(`https://127.0.0.1:${PORT}/#/addon-app?addonId=${encodeURIComponent(notesId)}&panelId=main`);
      } else {
        const nav = page.locator(`.addon-app-nav-item[data-addon-id="${notesId}"]`);
        await nav.click();
      }
      // The phone layout has its own list head with its own button.
      const newNote = vp.width < 768 ? 'ws-phone-new' : 'ws-new-note';
      await expect(page.locator(`${SHELL}[data-addon="${notesId}"] [data-testid="${newNote}"]`)).toBeVisible({ timeout: 15_000 });
      g = await geometry(page);
      report.notes = g;
      expectFullScreen(g, `${label} notes`, vp);
      console.log(`[addon-workspace] ${label} ${JSON.stringify(Object.fromEntries(Object.entries(report).map(([k, v]) => [k, {
        main: v.main, shell: v.shell, mainPadding: v.mainPadding, pb: v.shellPaddingBottom, safe: v.safeArea, page: v.pageScroll,
      }])))}`);
      expect(errors, diagnostics(errors, proc)).toEqual([]);
    });
  }

  for (const stored of ['expanded', 'collapsed']) {
    test(`focus mode (button and Mod+Shift+E) restores a ${stored} sidebar and never stores a choice`, async ({ page }) => {
      test.setTimeout(120_000);
      const errors = collectConsoleErrors(page);
      await page.setViewportSize({ width: 1280, height: 800 });
      await loginAsAdmin(page, { port: PORT });
      const wantCollapsed = stored === 'collapsed';
      // The user's own choice, made the way a user makes it.
      const isCollapsed = async () => (await app(page).getAttribute('class')).includes('sidebar-collapsed');
      const pref = wantCollapsed ? '1' : '0';
      // A fresh profile has no stored choice; the user makes one explicitly.
      for (let k = 0; k < 2 && (await page.evaluate((key) => localStorage.getItem(key), STORAGE_KEY)) !== pref; k += 1) {
        await page.locator('#sidebar-toggle').click();
      }
      await expect.poll(isCollapsed).toBe(wantCollapsed);
      expect(await page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY)).toBe(pref);
      const ownWidth = wantCollapsed ? COLLAPSED_WIDTH : EXPANDED_WIDTH;

      await openN2(page, showcaseId);
      await expect.poll(() => sidebarWidth(page)).toBe(ownWidth);

      const focusOn = async (how) => {
        if (how === 'button') await byTid(page, 'n2-btn-focus').click();
        else {
          // The chord counts with focus inside the panel.
          await page.locator(`${SHELL} [data-component-id="n2-title"]`).click();
          await page.keyboard.press('ControlOrMeta+Shift+E');
        }
      };

      for (const how of ['button', 'shortcut']) {
        await focusOn(how);
        await expect(app(page), `${how}: focus mode collapses the sidebar`).toHaveClass(/sidebar-collapsed/);
        await expect.poll(() => sidebarWidth(page)).toBe(COLLAPSED_WIDTH);
        expect(await page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY), `${how}: focus wrote the stored choice`).toBe(pref);
        // Same control again ends focus: the user's own state comes back.
        await focusOn(how);
        await expect.poll(isCollapsed, { message: `${how}: own choice not restored` }).toBe(wantCollapsed);
        await expect.poll(() => sidebarWidth(page)).toBe(ownWidth);
        expect(await page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY)).toBe(pref);
      }

      // Leaving the app while focus is on gives the user's choice back too.
      await focusOn('button');
      await expect(app(page)).toHaveClass(/sidebar-collapsed/);
      await byTid(page, 'n2-btn-back').click();
      await expect(byTid(page, 'open-n2-demo')).toBeVisible({ timeout: 15_000 });
      await expect.poll(isCollapsed, { message: 'leaving the panel kept focus mode' }).toBe(wantCollapsed);
      await byTid(page, 'open-n2-demo').click();
      await waitN2(page);
      await byTid(page, 'n2-btn-focus').click();
      await expect(app(page)).toHaveClass(/sidebar-collapsed/);
      await page.locator('.sidebar .nav-item[data-view="flows"]').click();
      await expect(page).toHaveURL(/flows/);
      await expect.poll(isCollapsed, { message: 'another screen kept focus mode' }).toBe(wantCollapsed);
      expect(await page.evaluate((k) => localStorage.getItem(k), STORAGE_KEY)).toBe(pref);
      // A reload knows nothing about the old focus mode.
      await page.reload();
      await expect(page.locator('#app-sidebar')).toBeVisible({ timeout: 30_000 });
      await expect.poll(isCollapsed).toBe(wantCollapsed);
      expect(errors, diagnostics(errors, proc)).toEqual([]);
    });
  }
});
