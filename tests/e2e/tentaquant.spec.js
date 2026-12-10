// =============================================================================
// File: tests/e2e/tentaquant.spec.js
// Description: End-to-end suite for the TentaQuant screens Q01–Q08, the
//              devices (Q09), examples (Q10), course (Q11) and settings (Q12)
//              tabs plus the results pair Q15/Q16. Boots an
//              isolated tentaflow instance (own port, sqlite db and
//              TENTAFLOW_HOME) and drives the UI the way an administrator
//              would: the laboratory list with nothing installed, installing a
//              laboratory from the Addons catalog, entering it (the single-lab
//              route rule of plan §19.8), the dashboard counters, creating a
//              project and opening its share window. Every scenario is checked
//              at a desktop and at a 390 px viewport, where nothing may scroll
//              sideways. The Runy tab (Q08) is driven through a REAL T1 run:
//              the Studio places it on Core, the stream fills the histogram and
//              the run then has to be in the laboratory's listing with its
//              detail, its metrics and its artifacts.
//
//              TentaQuant is the first MULTI-INSTANCE native app, so the suite
//              installs its own instance instead of seeding one: the instance
//              row, its database and its permission matrix are created by the
//              same path a user takes, which is the only way the route's
//              `?instance=` contract is exercised end to end.
//
//              The notebook (Q06) and the circuit Studio (Q07) compute in the
//              BROWSER: they need `www/js/quantum/quantum_glue.{js,wasm}`, which
//              tentaflow-core/build.rs generates. Without them the screens say
//              so instead of computing, and the T0 assertions below fail - which
//              is the intent: a build that cannot run a circuit is a broken one.
// =============================================================================

const { test, expect } = require('@playwright/test');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { api } = require('./helpers/code-studio');

const PORT = 18311;
const WORK_DIR = path.join(os.tmpdir(), `tentaflow-e2e-tentaquant-${PORT}`);
const DB = path.join(WORK_DIR, 'tentaquant.db');
const HOME = path.join(WORK_DIR, 'home');
const WWW_DIR = path.join(__dirname, '../../tentaflow-core/www');

const LAB_NAME = 'Kwanty R&D';

let server = null;

test.beforeAll(async () => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  fs.mkdirSync(WORK_DIR, { recursive: true });
  server = startBinary({ port: PORT, db: DB, home: HOME, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT, 60000);
});

test.afterAll(async () => {
  if (!server) return;
  const exited = new Promise((resolve) => server.once('exit', resolve));
  stopBinary(server);
  await Promise.race([exited, new Promise((r) => setTimeout(r, 10000))]);
  server = null;
});

// ---------------------------------------------------------------------------
// Page helpers
// ---------------------------------------------------------------------------

// Collects console errors + uncaught exceptions; a test fails on any of them.
// The self-signed test certificate makes the service-worker script fetch log an
// SSL error that ignoreHTTPSErrors does not cover; it says nothing about the app.
const SERVICE_WORKER_TLS_NOISE = /An SSL certificate error occurred when fetching the script/;

function trackErrors(page) {
  const errors = [];
  page.on('console', (m) => {
    if (m.type() !== 'error' || SERVICE_WORKER_TLS_NOISE.test(m.text())) return;
    errors.push(`[console] ${m.text().slice(0, 400)}`);
  });
  page.on('pageerror', (e) => errors.push(`[pageerror] ${e.message.slice(0, 400)}`));
  return errors;
}

async function open(page) {
  // The frontend is served from disk and its asset hash differs from the build
  // embedded in the binary, which raises the "new version" overlay - irrelevant
  // here, so it is hidden before the app boots.
  await page.addInitScript(() => {
    document.addEventListener('DOMContentLoaded', () => {
      const st = document.createElement('style');
      st.textContent = '.update-overlay{display:none!important}';
      document.head.appendChild(st);
    });
  });
  await loginAsAdmin(page, { port: PORT });
}

async function gotoTentaQuant(page) {
  await page.goto(`https://127.0.0.1:${PORT}/#/tentaquant`);
  await expect(page.locator('#tq-root')).toBeVisible();
}

// The whole point of the responsive pass: no screen may scroll sideways.
async function expectNoHorizontalOverflow(page) {
  const overflow = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    main: (() => {
      const m = document.getElementById('main');
      return m ? m.scrollWidth - m.clientWidth : 0;
    })(),
  }));
  // Name the boxes that stick out, so a failure points at the element and not
  // only at a number. Anything inside a box that scrolls on its own is skipped.
  const culprits = overflow.doc > 1 || overflow.main > 1
    ? await page.evaluate(() => {
      const width = document.documentElement.clientWidth;
      const clipped = (el) => {
        for (let n = el.assignedSlot || el.parentNode || el.host; n; n = n.assignedSlot || n.parentNode || n.host) {
          if (!(n instanceof Element)) continue;
          if (n.id === 'main') return false;
          const style = getComputedStyle(n);
          if (style.overflowX !== 'visible' && n.getBoundingClientRect().right <= width + 1) return true;
        }
        return false;
      };
      const out = [];
      const walk = (root) => {
        for (const el of root.querySelectorAll('*')) {
          const r = el.getBoundingClientRect();
          if (r.width > 0 && r.right > width + 1 && getComputedStyle(el).visibility === 'visible' && !clipped(el)) {
            out.push(`<${el.localName}${el.id ? `#${el.id}` : ''} class="${String(el.getAttribute('class') || '').slice(0, 40)}"> right=${Math.round(r.right)}`);
          }
          if (el.shadowRoot) walk(el.shadowRoot);
        }
      };
      walk(document);
      return out.slice(0, 12);
    })
    : [];
  const where = culprits.length ? ` (wider than the viewport: ${culprits.join('; ')})` : '';
  expect(overflow.doc, `document does not scroll sideways${where}`).toBeLessThanOrEqual(1);
  expect(overflow.main, `#main does not scroll sideways${where}`).toBeLessThanOrEqual(1);
}

// Installs one TentaQuant instance through Addons → Katalog, which is exactly
// what the "+ Nowe laboratorium" tile points at.
async function installLaboratory(page, name) {
  await page.goto(`https://127.0.0.1:${PORT}/#/addons`);
  await page.locator('.addons-view-switch [data-view="catalog"]').click();
  const card = page.locator('[data-catalog-card="tentaquant"]');
  await expect(card).toBeVisible({ timeout: 30000 });
  await card.locator('[data-act="install"]').click();

  const win = page.locator('tf-window').last();
  await expect(win).toBeVisible();
  await win.locator('#inst-name input').fill(name);
  await win.locator('[data-action="confirm"]').click();
  // The package declares install steps (the Bell test), so the install is
  // followed by the steps window; the laboratory exists already, finishing the
  // window only dismisses the checklist.
  const steps = page.locator('tf-window').filter({ has: page.locator('[data-role="finish"]') });
  await steps.locator('[data-role="finish"]').click({ timeout: 60000 });
  await expect(page.locator('tf-window')).toHaveCount(0, { timeout: 60000 });

  // A native app instance is installed switched off; the route only opens the
  // laboratory once an administrator enables it on its Addons card.
  await page.locator('.addons-view-switch [data-view="installed"]').click();
  const lab = page.locator('[data-addon-card]').filter({ hasText: name });
  await lab.locator('tf-toggle[data-role="enabled"]').click();
  await expect.poll(async () => {
    const body = await api(page, 'addonsListRequest');
    return (body?.addons ?? []).find((a) => a.displayName === name)?.isEnabled ?? false;
  }, { timeout: 30000, message: 'the laboratory was never enabled' }).toBe(true);
}

// ---------------------------------------------------------------------------
// Q01 - the laboratory list
// ---------------------------------------------------------------------------

test.describe.serial('TentaQuant', () => {
  // The assertions below read the Polish catalog; the UI follows the browser language.
  test.use({ locale: 'pl-PL' });

  // -------------------------------------------------------------------------
  // Q02 - one laboratory is entered directly (plan §19.8)
  // -------------------------------------------------------------------------

  test('installing one laboratory makes the route open it instead of the list', async ({ page }) => {
    const errors = trackErrors(page);
    await open(page);
    await installLaboratory(page, LAB_NAME);
    await gotoTentaQuant(page);

    // With exactly one laboratory there is no choice to make: the screen goes
    // straight in and the route names the instance it opened.
    await expect(page.locator('.tf-detail-header .d-name')).toContainText(LAB_NAME);
    await expect(page).toHaveURL(/#\/tentaquant\?instance=tentaquant-/);
    await expect(page.locator('.tf-detail-header .d-sub')).toContainText('tentaquant · instancja');

    // Only the tiers with a backend are claimed.
    await expect(page.locator('.tf-detail-header .tier')).toHaveCount(2);
    await expect(page.locator('.tf-detail-header .tier.t0')).toContainText('T0');
    await expect(page.locator('.tf-detail-header .tier.t1')).toContainText('T1');

    // Only the tabs whose screens exist; the administrator who installed the
    // laboratory also gets Ustawienia, which a plain user does not.
    await expect(page.locator('#tq-tabs tf-tab')).toHaveCount(7);
    for (const id of ['dashboard', 'projects', 'runs', 'devices', 'examples', 'course', 'settings']) {
      await expect(page.locator(`#tq-tabs tf-tab#${id}`)).toBeVisible();
    }

    // Four KPI cards, all of them numbers LabOverview returns.
    await expect(page.locator('.tq-kpi tf-stat-card')).toHaveCount(4);
    await expect(page.locator('.tq-kpi tf-stat-card').first()).toHaveAttribute('value', '0');
    // "Zacznij od" offers exactly the one action that exists today.
    await expect(page.locator('.start-card')).toHaveCount(1);

    expect(errors, errors.join('\n')).toEqual([]);
  });

  // -------------------------------------------------------------------------
  // Q03 + Q04 - projects and the new-project window
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q05 - sharing
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q06 + Q07 - one project: notebook, circuit Studio and files
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q08 - Runy
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q16 - the project results gallery, and Q15 - the full-screen run result
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q11 - the course: graded in Core, one group at a time
  // -------------------------------------------------------------------------

  test('Q11 grades an answer in Core, pays the kata once and opens the next one', async ({ page }) => {
    const errors = trackErrors(page);
    await open(page);
    await gotoTentaQuant(page);
    await page.locator('#tq-tabs tf-tab#course').click();

    // The course as shipped: ten katas in two groups, the second one closed.
    await expect(page.locator('.kata-row')).toHaveCount(10, { timeout: 30000 });
    await expect(page.locator('.kata-group')).toHaveCount(2);
    await expect(page.locator('.kata-row.locked')).toHaveCount(4);
    await expect(page.locator('.kata-row.cur-row')).toHaveAttribute('data-kata', '01-superposition-h');

    // An untouched skeleton is a verdict, not a pass.
    await page.locator('[data-act="check"]').click();
    await expect(page.locator('.check-result.warn')).toBeVisible({ timeout: 30000 });

    // The reference answer pays the kata, and only once.
    const solve = async () => {
      await page.evaluate(() => {
        document.querySelector('#tq-kata-source').value =
          'OPENQASM 3.0;\ninclude "stdgates.inc";\nqubit[1] q;\nh q[0];\n';
      });
      await page.locator('[data-act="check"]').click();
    };
    await solve();
    await expect(page.locator('.check-result.ok .cr-title')).toContainText('+60', { timeout: 30000 });
    await expect(page.locator('.kata-row[data-kata="01-superposition-h"] .pts.got')).toHaveText('+60');
    await solve();
    await expect(page.locator('.check-result.ok .cr-title')).not.toContainText('+60', { timeout: 30000 });
    await expect(page.locator('tf-stat-card').nth(1)).toHaveAttribute('value', '60');

    // The ranking lists the caller by name.
    await expect(page.locator('.leader-row.hl')).toHaveCount(1);

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  // -------------------------------------------------------------------------
  // Q09 - devices: only the tiers Core lists, and the `auto` rule asked live
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q10 - examples: shipped circuits, forked into a project
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // Q12 - settings: what Core stores and applies
  // -------------------------------------------------------------------------

  // -------------------------------------------------------------------------
  // A second laboratory brings the list back (plan §19.8, the other branch)
  // -------------------------------------------------------------------------

});
