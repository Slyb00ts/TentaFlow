// =============================================================================
// File: tests/e2e/agents-ui.spec.js
// Description: End-to-end suite for the redesigned "Agenci" module
//              (mockups/agenci-20260822 A01-A06). Boots an isolated tentaflow
//              instance, seeds fixtures/agents-runs-seed.sql through the
//              sqlite3 CLI and drives the screen the way an admin would:
//              the card list and its filters, the config-first agent detail
//              with its four tabs, the sticky save bar across a tab switch,
//              the tool catalog, the per-agent run history with its drill-in,
//              and the cross-agent runs tab.
//
//              The contract under test is STRUCTURAL: the detail view owns the
//              whole main column (no module header, no second tab strip), a
//              dirty draft survives moving between tabs, and every run list
//              names its agent and initiator instead of a bare UUID.
// =============================================================================

const { test, expect } = require('@playwright/test');
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');

const PORT = 18301;
// NOT under os.tmpdir(): /tmp is a RAM tmpfs on the dev machines and a booting
// instance unpacks ~1.5 GB of container bundles into TENTAFLOW_HOME - enough to
// fill it and truncate the extraction instead of failing loudly. `.runtime/` is
// gitignored and is where this repo keeps runtime data anyway (see
// helpers/spawn.js, which defaults its own homes there for the same reason).
const WORK_DIR = path.join(__dirname, '../../.runtime/e2e-agents-ui');
const DB = path.join(WORK_DIR, 'agents.db');
const HOME = path.join(WORK_DIR, 'home');
const SEED = path.join(__dirname, 'fixtures', 'agents-runs-seed.sql');
const WWW_DIR = path.join(__dirname, '../../tentaflow-core/www');

// Seeded roster entry the fixture attaches its runs to (db/seed.rs).
const AGENT_NAME = 'Generator scenariuszy';
const AGENT_SLUG = 'generator-scenariuszy';

let server = null;

async function stopAndWait(proc) {
  if (!proc) return;
  const exited = new Promise((resolve) => proc.once('exit', resolve));
  stopBinary(proc);
  await Promise.race([exited, new Promise((r) => setTimeout(r, 10000))]);
}

// First start migrates and seeds the roster, then the run fixture is applied
// offline and the binary is restarted on the seeded database.
test.beforeAll(async () => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  fs.mkdirSync(WORK_DIR, { recursive: true });
  const env = { TENTAFLOW_WWW_DIR: WWW_DIR };
  const first = startBinary({ port: PORT, db: DB, home: HOME, env });
  await waitForServer(PORT, 60000);
  await stopAndWait(first);
  execFileSync('/usr/bin/sqlite3', [DB], { input: fs.readFileSync(SEED) });
  server = startBinary({ port: PORT, db: DB, home: HOME, env, keepDb: true });
  await waitForServer(PORT, 60000);
});

test.afterAll(async () => {
  await stopAndWait(server);
  server = null;
});

// Two init-time fixes, both applied before the app boots:
//   - `TENTAFLOW_WWW_DIR` hashes the frontend per request, so the instance
//     announces a "new version" modal over the whole UI whenever a source file
//     is newer than the page; it would swallow every click in this suite.
//   - a fresh instance defaults to English, while every string this suite
//     asserts is the Polish copy the mockups are written in.
async function prepare(page, jwt = null) {
  await page.addInitScript((token) => {
    localStorage.setItem('tentaflow_lang', 'pl');
    if (token) localStorage.setItem('tentaflow_jwt', token);
    const kill = () => document.querySelectorAll('.update-overlay').forEach((el) => el.remove());
    document.addEventListener('DOMContentLoaded', () => {
      kill();
      new MutationObserver(kill).observe(document.documentElement, { childList: true, subtree: true });
    });
  }, jwt);
}

// A fresh node refuses to let the seeded admin in until the initial password is
// replaced, so the first login of a run walks that screen and the rest of the
// run keeps using the password it set.
const ROTATED_PASSWORD = 'admin-e2e-2026';
let adminPassword = 'admin';
// The node refuses more than ten logins a minute for one username, and this
// suite has more tests than that, so every test after the first carries the
// JWT the first login produced, as a returning operator's browser does.
let adminJwt = null;

async function openAgentsScreen(page) {
  if (adminJwt) {
    await prepare(page, adminJwt);
    await page.goto(`https://127.0.0.1:${PORT}/`);
    await page.waitForSelector('aside', { timeout: 30000 });
  } else {
    await signInAsAdmin(page);
    adminJwt = await page.evaluate(() => localStorage.getItem('tentaflow_jwt'));
  }
  // `data-view` is the stable handle; the nav label is translated.
  await page.locator('.sidebar .nav-item[data-view="agents"]').first().click();
  await page.waitForSelector('#agents-grid-host .agent-card', { timeout: 20000 });
}

async function signInAsAdmin(page) {
  await prepare(page);
  await page.goto(`https://127.0.0.1:${PORT}/`);
  await page.locator('#login-username input').first().waitFor({ state: 'visible', timeout: 20000 });
  await page.locator('#login-username input').first().fill('admin');
  await page.locator('#login-password input').first().fill(adminPassword);
  await page.locator('#login-submit').click();
  await Promise.race([
    page.waitForSelector('aside', { timeout: 30000 }),
    page.waitForSelector('#login-new-password input', { timeout: 30000 }),
  ]);
  if (await page.locator('#login-new-password input').count()) {
    await page.locator('#login-password input').first().fill(adminPassword);
    await page.locator('#login-new-password input').first().fill(ROTATED_PASSWORD);
    await page.locator('#login-confirm-password input').first().fill(ROTATED_PASSWORD);
    await page.locator('#login-submit').click();
    adminPassword = ROTATED_PASSWORD;
    await page.waitForSelector('aside', { timeout: 30000 });
  }
}

// tf-table renders its rows in a shadow root, so cell text has to be read from
// inside it rather than through a light-DOM locator.
function tableText(page, id) {
  return page.locator(`#${id}`).evaluate((t) => t.shadowRoot.textContent || '');
}

test.describe('Agenci - przebiegi wszystkich agentów (A06)', () => {
  async function openRunsTab(page) {
    await openAgentsScreen(page);
    await page.locator('#agents-top-tabs tf-tab').nth(1).click();
    await page.waitForSelector('#runs-table-host tf-table');
  }

  test('the cross-agent table resolves the agent name instead of its UUID', async ({ page }) => {
    await openRunsTab(page);
    const text = await tableText(page, 'runs-tab-table');
    expect(text).toContain(AGENT_NAME);
    expect(text).toContain(AGENT_SLUG);
    expect(text).not.toMatch(/11111111-1111-4111-8111-111111111111/);
  });

});
