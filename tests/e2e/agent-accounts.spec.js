// =============================================================================
// File: tests/e2e/agent-accounts.spec.js
// Description: End-to-end suite for the agent-account screens
//              (mockups/agent-accounts-20260917: A01 list, A02 sign-in wizard,
//              A03/A04 account window, N01 node matrix, U01 "Moje konta",
//              G01 agent runtime).
//              Boots an isolated tentaflow instance and drives the dashboard
//              the way an administrator and a plain user would.
//
//              What is under test is the EFFECT, not the paint: after every
//              action the suite reads the node's own SQLite database (the
//              instance writes it right here on disk) and re-reads the same
//              object through the binary protocol after a FULL page reload. A
//              screen that congratulates the operator on a write the node never
//              made - the class of defect that shipped in `key-clear` - fails
//              here even though every pixel looks right.
// =============================================================================

const { test, expect } = require('@playwright/test');
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');

const PORT = 18311;
// NOT under os.tmpdir(): /tmp is a RAM tmpfs on the dev machines and a booting
// instance unpacks container bundles into TENTAFLOW_HOME.
const WORK_DIR = path.join(__dirname, '../../.runtime/e2e-agent-accounts');
const DB = path.join(WORK_DIR, 'accounts.db');
const HOME = path.join(WORK_DIR, 'home');
const WWW_DIR = path.join(__dirname, '../../tentaflow-core/www');

const ACCOUNT_NAME = 'Claude Code - firma E2E';
const RENAMED = `${ACCOUNT_NAME} v2`;
const MEMBER_USERNAME = 'anna-e2e';
const MEMBER_DISPLAY = 'Anna Kowalska';
const MEMBER_INITIAL_PASSWORD = 'anna12345';
const MEMBER_PASSWORD = 'anna-e2e-2026';
const MEMBER_ACCOUNT_NAME = 'Codex - Anna';
const GROUP_NAME = 'QA E2E';
const FIRST_KEY = 'sk-ant-e2e-0000';
// A fresh node forces every account off its initial password before it lets
// anyone in, so the suite walks that screen once per account and then keeps
// using the rotated password.
const ADMIN_PASSWORD = 'admin-e2e-2026';
let adminPassword = 'admin';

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

// =============================================================================
// The node's own state - read from the database the instance is writing
// =============================================================================

// A reader alongside the running instance: SQLite in WAL mode admits readers
// while the server writes, and a busy timeout covers the moment of a commit.
function sql(query) {
  const out = execFileSync('/usr/bin/sqlite3', ['-json', '-cmd', '.timeout 5000', DB, query], {
    encoding: 'utf8',
  }).trim();
  return out ? JSON.parse(out) : [];
}

function quote(value) {
  return `'${String(value).replace(/'/g, "''")}'`;
}

function dbAccount(accountId) {
  return sql(`SELECT * FROM provider_accounts WHERE account_id = ${quote(accountId)}`)[0] ?? null;
}

function dbAccountByName(displayName) {
  return sql(`SELECT * FROM provider_accounts WHERE display_name = ${quote(displayName)}`)[0] ?? null;
}

function dbCredential(accountId) {
  return sql(
    `SELECT revision, material_sha256, material_enc FROM provider_account_credentials
     WHERE account_id = ${quote(accountId)}`,
  )[0] ?? null;
}

function dbGrants(accountId) {
  return sql(
    `SELECT subject_type, subject_id FROM provider_account_grants
     WHERE account_id = ${quote(accountId)} ORDER BY subject_type, subject_id`,
  );
}

// =============================================================================
// Browser
// =============================================================================

// Two init-time fixes, both applied before the app boots:
//   - `TENTAFLOW_WWW_DIR` hashes the frontend per request, so the instance
//     announces a "new version" modal that would swallow every click;
//   - a fresh instance defaults to English, while every string asserted here is
//     the Polish copy the mockups are written in.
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

// The node refuses more than ten logins a minute for one username, and this
// suite has more tests than that. A signed-in session is carried over the way a
// returning operator's browser carries it: the JWT the first login produced.
const sessions = new Map();

async function signIn(page, username, password, rotateTo) {
  const jwt = sessions.get(username);
  if (jwt) {
    await prepare(page, jwt);
    await page.goto(`https://127.0.0.1:${PORT}/`);
    await page.waitForSelector('aside', { timeout: 30000 });
    return false;
  }
  const rotated = await login(page, username, password, rotateTo);
  sessions.set(username, await page.evaluate(() => localStorage.getItem('tentaflow_jwt')));
  return rotated;
}

// Returns true when the initial password had to be rotated, so the caller can
// keep using the new one for the rest of the run.
async function login(page, username, password, rotateTo) {
  await prepare(page);
  await page.goto(`https://127.0.0.1:${PORT}/`);
  await page.locator('#login-username input').first().waitFor({ state: 'visible', timeout: 20000 });
  await page.locator('#login-username input').first().fill(username);
  await page.locator('#login-password input').first().fill(password);
  await page.locator('#login-submit').click();
  await Promise.race([
    page.waitForSelector('aside', { timeout: 30000 }),
    page.waitForSelector('#login-new-password input', { timeout: 30000 }),
  ]);
  if (await page.locator('#login-new-password input').count() === 0) return false;
  await page.locator('#login-password input').first().fill(password);
  await page.locator('#login-new-password input').first().fill(rotateTo);
  await page.locator('#login-confirm-password input').first().fill(rotateTo);
  await page.locator('#login-submit').click();
  await page.waitForSelector('aside', { timeout: 30000 });
  return true;
}

async function loginAsAdmin(page) {
  if (await signIn(page, 'admin', adminPassword, ADMIN_PASSWORD)) adminPassword = ADMIN_PASSWORD;
}

// The same binary protocol the screens use - for seeding a directory entry and
// for re-reading an object the way the next page load would.
async function api(page, action, payload) {
  return page.evaluate(async ([a, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return p === null ? ApiBinary.one(a) : ApiBinary.action(a, p);
  }, [action, payload === undefined ? null : payload]);
}

/** Re-reads one account through the protocol on a FRESH page load. */
async function accountAfterReload(page, accountId) {
  await page.reload();
  await page.waitForSelector('aside', { timeout: 30000 });
  const response = await api(page, 'providerAccountGetRequest', { accountId });
  return response.account;
}

async function openAccountsTab(page) {
  await page.locator('.sidebar .nav-item[data-view="services"]').first().click();
  await page.waitForSelector('#svc-tabs tf-tab', { timeout: 20000 });
  await page.locator('#svc-tabs tf-tab#accounts').click();
  await page.waitForSelector('#aa-accounts-table', { timeout: 20000 });
}

/** Opens the account window from the list (a global account is row-clickable). */
async function openAccountWindow(page, name) {
  await page.locator('#aa-accounts-table').evaluate((table, wanted) => {
    const row = [...table.shadowRoot.querySelectorAll('tbody tr')]
      .find((tr) => tr.textContent.includes(wanted));
    if (!row) throw new Error(`row not found: ${wanted}`);
    row.click();
  }, name);
  const win = page.locator('tf-window').filter({ has: page.locator('.aa-detail') }).last();
  await win.locator('.aa-detail').waitFor({ state: 'visible', timeout: 15000 });
  return win;
}

/**
 * Creates an account through the A01 window, the way an administrator does.
 * Without a `key` the account is created for the provider's own sign-in, which
 * is the kind A02 exists for.
 */
async function createAccountThroughUi(page, { engine, name, key = null }) {
  await page.locator('#svc-tab-body tf-button[data-act="create"]').click();
  const win = page.locator('tf-window').filter({ has: page.locator('.aa-form') }).last();
  await win.locator('[data-field="engine"]').waitFor({ state: 'visible', timeout: 10000 });
  await win.locator('[data-field="engine"] select').selectOption(engine);
  await win.locator('[data-field="name"] input').fill(name);
  if (key === null) {
    await win.locator('[data-field="kind"] .tf-seg-opt[data-value="provider_login"]').click();
  } else {
    await win.locator('[data-field="kind"] .tf-seg-opt[data-value="api_key"]').click();
    await win.locator('[data-field="key"] input').fill(key);
  }
  await win.locator('tf-button[data-act="create"]').click();
  await page.locator('tf-window .aa-detail').waitFor({ state: 'visible', timeout: 15000 });
  await page.keyboard.press('Escape');
}

/** The node the browser is talking to, as the matrix reports it. */
async function localRuntimeNode(page) {
  const runtime = await api(page, 'providerAccountRuntimeListRequest', {});
  return runtime.nodes[0];
}

async function setReceivesAccounts(page, nodeId, enabled) {
  await api(page, 'providerAccountRuntimeSetReceivesAccountsRequest', { nodeId, enabled });
}

// tf-table renders its rows in a shadow root, so cell text has to be read from
// inside it rather than through a light-DOM locator.
function tableText(page, selector) {
  return page.locator(selector).evaluate((t) => t.shadowRoot?.textContent || '');
}

test.describe.configure({ mode: 'serial' });

test.describe('Konta agentów - administrator (A01, A03, A04)', () => {
  test('creating an account writes the account and its key, and both come back after a reload', async ({ page }) => {
    test.setTimeout(120_000);
    await loginAsAdmin(page);
    await openAccountsTab(page);
    // The node's own decision about holding agent accounts comes first, and the
    // row starts absent - which reads as NO, because a missing decision must not
    // be a way past the gate. A pasted key is stored on THIS node, so the paste
    // passes the same gate the sign-in does; the refusal names exactly this
    // remedy. The operator's step is taken here through the same call the
    // switch on the N01 tab sends.
    const local = await localRuntimeNode(page);
    expect(local, 'the node does not report its own row').toBeTruthy();
    await setReceivesAccounts(page, local.nodeId, true);
    await createAccountThroughUi(page, { engine: 'claude-code', name: ACCOUNT_NAME, key: FIRST_KEY });

    await expect.poll(() => tableText(page, '#aa-accounts-table')).toContain(ACCOUNT_NAME);
    expect(await tableText(page, '#aa-accounts-table')).toContain('Globalne');
    expect(await tableText(page, '#aa-accounts-table')).toContain('Klucz API');
    await expect(page.locator('#aa-accounts-foot')).toContainText('1 konto');

    // The node's own row, not the one the screen is showing.
    const row = dbAccountByName(ACCOUNT_NAME);
    expect(row, 'provider_accounts row').toBeTruthy();
    expect(row.scope).toBe('global');
    expect(row.engine_id).toBe('claude-code');
    expect(row.credential_kind).toBe('api_key');
    expect(row.owner_user_id).toBeNull();
    const credential = dbCredential(row.account_id);
    expect(credential, 'the key was stored').toBeTruthy();
    expect(credential.revision).toBe(1);
    expect(credential.material_enc).not.toContain(FIRST_KEY);

    const reloaded = await accountAfterReload(page, row.account_id);
    expect(reloaded.displayName).toBe(ACCOUNT_NAME);
    expect(reloaded.credentialRevision).toBe(1);
  });

  test('granting a user and a group, then the whole organisation, replaces the stored grants', async ({ page }) => {
    test.setTimeout(180_000);
    await loginAsAdmin(page);
    await api(page, 'iamCreateUserRequest', {
      username: MEMBER_USERNAME, password: MEMBER_INITIAL_PASSWORD, displayName: MEMBER_DISPLAY,
      email: 'anna@e2e.local', role: 'user', groupIds: [],
    });
    await api(page, 'iamCreateGroupRequest', { name: GROUP_NAME, description: 'e2e' });
    const accountId = dbAccountByName(RENAMED).account_id;

    await openAccountsTab(page);
    const win = await openAccountWindow(page, RENAMED);
    await win.locator('tf-tab#access').click();
    await win.locator('[data-table="grants"]').waitFor({ state: 'visible', timeout: 10000 });
    for (const label of [MEMBER_DISPLAY, GROUP_NAME]) {
      const picker = win.locator('[data-field="subject"]');
      await picker.locator('.tf-combobox-input').click();
      await picker.locator('.tf-combobox-input').fill(label);
      await picker.locator('.tf-combobox-option', { hasText: label }).first().click();
    }
    await win.locator('tf-button[data-act="save-access"]').click();
    await expect.poll(() => dbGrants(accountId).map((g) => g.subject_type)).toEqual(['group', 'user']);

    // Re-read through the protocol on a fresh load, then widen to the whole org.
    await page.reload();
    await page.waitForSelector('aside', { timeout: 30000 });
    const fromWire = await api(page, 'providerAccountGetRequest', { accountId });
    expect(fromWire.grants.map((g) => g.subjectType).sort()).toEqual(['group', 'user']);

    await openAccountsTab(page);
    const reopened = await openAccountWindow(page, RENAMED);
    await reopened.locator('tf-tab#access').click();
    await reopened.locator('[data-field="mode"] .tf-seg-opt[data-value="org"]').click();
    await reopened.locator('tf-button[data-act="save-access"]').click();
    // A full replace: the user and the group are gone, one org row is left.
    await expect.poll(() => dbGrants(accountId)).toEqual([
      { subject_type: 'org', subject_id: expect.anything() },
    ]);
    await expect(reopened.locator('tf-tab#access')).toHaveAttribute('count', '1');
  });

});

// =============================================================================
// A02 - the provider sign-in
//
// The flow runs a vendor CLI ON THE NODE, so what can be proved here is
// everything up to the moment that process would talk to a provider: the two
// refusals the node itself decides (a node excluded from accounts, an
// environment that cannot run the CLI), the wizard's own wiring, and that
// nothing is written behind a sign-in that never succeeded. A completed
// sign-in needs a browser at the provider and is out of reach of this suite.
// =============================================================================

// =============================================================================
// A02 on a node that can actually run the CLI
//
// Two things only a real terminal proves, and both were defects: the browser
// used to abandon a start after the shim's 30 s while the node was still
// inside its own 45 s wait for the address, and "Anuluj" was disabled for
// exactly that window, so a person who gave up left `claude setup-token`
// holding a PTY. This needs the vendor CLI installed on the node; where it
// cannot be installed (no egress), the test says so instead of pretending.
//
// WHAT THE TEST BELOW DOES NOT COVER, and why the green count must not be read
// as "sign-in works". The wizard has two outcomes and this machine always takes
// the SAME one: with no route to the vendor's sign-in and no vendor account to
// sign into, the CLI answers with an error, so `outcome.error` is what fills in
// and the SUCCESS branch - the "Otwórz link logowania" band, its copy/open
// buttons, the verification-code field and step 4 - never renders in a browser
// against a real node. The assertions below cover the start that outlives the
// old 30 s deadline, the live "Anuluj", and that closing the wizard leaves no
// vendor CLI behind; they say nothing about whether a COMPLETED sign-in adopts
// a credential, and nothing here would notice if that path broke.
//
// There IS source-cut coverage of the success path's flow and templates
// (`tentaflow-core/www/js/modules/agent-accounts-login.test.js`: the address, the
// instruction, the code submitted once, polling following the node to the
// outcome), but it drives a fake transport against the module, not the running
// app - a broken wire contract between them would keep it green. Closing the gap
// in e2e needs a real vendor sign-in on the node, which cannot be stubbed or
// automated away: a stub would prove the stub.
// =============================================================================

test.describe('Moje konta - użytkownik (U01)', () => {
  test('a non-admin sees their own and granted accounts and no administration tab', async ({ page }) => {
    test.setTimeout(120_000);
    await signIn(page, MEMBER_USERNAME, MEMBER_INITIAL_PASSWORD, MEMBER_PASSWORD);

    // Serwisy is not in a plain user's sidebar at all, so the route is typed by
    // hand - which is exactly the case the tab removal in services.js covers.
    await expect(page.locator('.sidebar .nav-item[data-view="services"]')).toHaveCount(0);
    await page.goto(`https://127.0.0.1:${PORT}/#/services`);
    await page.waitForTimeout(3000);
    await expect(page.locator('#svc-tabs tf-tab#accounts')).toHaveCount(0);

    // Her own screen, reached the way the mockup points at it: the account
    // block of the sidebar. Typing the hash would hide a missing entry point.
    const myAccounts = page.locator('.sidebar .nav-item[data-view="my-accounts"]');
    await expect(myAccounts).toContainText('Moje konta');
    await myAccounts.click();
    await page.waitForSelector('#myacc-apps .myapp-card', { timeout: 20000 });
    // The org-wide grant from the access test reaches her as a company account.
    await expect(page.locator('#myacc-apps')).toContainText('konto firmowe');
    await expect(page.locator('#myacc-apps [data-role="app-connect"]').first()).toBeVisible();

    const card = page.locator('#myacc-apps .myapp-card[data-engine="codex"]');
    await card.locator('[data-role="app-connect"]').click();
    const win = page.locator('tf-window').filter({ has: page.locator('.aa-form') }).last();
    await win.locator('[data-field="name"] input').fill(MEMBER_ACCOUNT_NAME);
    await win.locator('[data-field="kind"] .tf-seg-opt[data-value="api_key"]').click();
    await win.locator('[data-field="key"] input').fill('sk-e2e-anna');
    await win.locator('tf-button[data-act="create"]').click();

    // Hers, owned by her, with her key - read from the node, not from the card.
    await expect.poll(() => dbAccountByName(MEMBER_ACCOUNT_NAME)?.scope).toBe('user');
    const own = dbAccountByName(MEMBER_ACCOUNT_NAME);
    expect(own.owner_user_id).toBeTruthy();
    expect(dbCredential(own.account_id).revision).toBe(1);
    // The card leads with the account's NAME (mockup u01), not with the subtitle.
    await expect(card.locator('.linked-email')).toHaveText(MEMBER_ACCOUNT_NAME);
    await expect.poll(async () => card.textContent()).toContain('Odłącz');

    await page.reload();
    await page.waitForSelector('#myacc-apps .myapp-card', { timeout: 20000 });
    await expect(page.locator('#myacc-apps .myapp-card[data-engine="codex"]')).toContainText('Odłącz');
    const mine = await api(page, 'providerAccountMyListRequest', { engineId: null });
    expect(mine.accounts.some((a) => a.accountId === own.account_id)).toBe(true);
  });

});

test.describe('Odmowa serwera (A03)', () => {
  test('an administrator renaming somebody else\'s personal account is refused, and the screen says so', async ({ page }) => {
    test.setTimeout(120_000);
    await loginAsAdmin(page);
    const personal = dbAccountByName(MEMBER_ACCOUNT_NAME);
    expect(personal.scope).toBe('user');

    // A personal account is not row-clickable in A01 (the list says "tylko
    // właściciel"), so the window is opened the way its own module exports it.
    await page.evaluate(async (accountId) => {
      const [{ openAccountWindow }, { AgentAccounts }] = await Promise.all([
        import('/js/modules/agent-accounts-window.js'),
        import('/js/modules/agent-accounts.js'),
      ]);
      const list = await AgentAccounts.list({});
      await openAccountWindow(accountId, { engines: list.engines ?? [], isAdmin: true });
    }, personal.account_id);
    const win = page.locator('tf-window').filter({ has: page.locator('.aa-detail') }).last();
    await win.locator('.aa-detail').waitFor({ state: 'visible', timeout: 15000 });

    await win.locator('[data-field="name"] input').fill('Przejęte przez admina');
    const rename = win.locator('tf-button[data-act="rename"]');
    await rename.click();

    // The refusal has to be visible AND the button usable again - a stuck
    // disabled button is how a failed write looks like a hung screen.
    await expect(win.locator('[data-error]')).toBeVisible();
    await expect(page.locator('.toast.toast-error').last()).toBeVisible();
    await expect.poll(async () => rename.getAttribute('disabled')).toBeNull();
    expect(dbAccount(personal.account_id).display_name).toBe(MEMBER_ACCOUNT_NAME);
    await page.keyboard.press('Escape');
  });

});
