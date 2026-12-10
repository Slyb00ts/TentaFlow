// =============================================================================
// File: tests/e2e/tentabus-ui.spec.js
// Description: TentaBus screen shell, Przegląd (PLAN-UI-20260923 U0) and
//              Topiki with the topic creator, delete and preview (U1) on a
//              real node seeded with the "Przychodnia Zdrowie" world
//              (`seed_clinic_data` in tentaflow-core/tests/bus_demo_seed.rs):
//              boot once to migrate, seed offline, boot again. Drives T01 at
//              1440x900 and 390x844, the six main tabs, the alerts' buttons,
//              reload of a tab and of a topic, and switching to the empty
//              instance (T11); then T02/T04: the topic list, its filters and
//              footer, the creator (validation, three steps, the new row),
//              the message preview, delete with the retyped name, the phone
//              layout, the empty instance's creator; then U2: a topic's page
//              (Stan, Ustawienia with its five windows and delete, Partycje
//              i kopie), Kopie i nody, the phone layout and a reader without
//              administration or read access; then U3: Odbiorcy (the list,
//              its filters, pause and resume), a consumer's page (Stan,
//              Miejsce czytania, Ustawienia), moving the reading place each
//              way with the counted consequence checked against the server,
//              the phone layout and a reader without rights; then U4:
//              Nieprzetworzone wiadomości (the tiles and the merged list of the
//              instance, a topic's section, Pokaż with the data-hiding rules
//              applied, Ponów / Odrzuć / Ponów wszystkie with every counter
//              following, the phone layout and a reader without rights); then
//              U5: Wzory wiadomości (the list, a pattern's page with the text
//              of a version, "Pobierz" and "Kopiuj", adding a pattern, a new
//              version refused in plain words and added after the
//              compatibility changed, withdrawing a version and the pattern,
//              deleting from the page and from the list, a used pattern the
//              server will not delete, the phone layout and a reader); then
//              U6: a topic's Dostęp (a group given reading, a person a write
//              ban, a change, the ban removed with its warning, an addon;
//              a key issued with reading and shown once, checked over the
//              records REST - it reads and cannot write - its rights changed
//              and the key revoked; the phone layout; no section without
//              administration); then U7: a topic's Ukrywanie danych (the empty
//              state, a group rule added and changed through its window, the
//              preview as the group with the audit entry and the fields the rules
//              hid, the preview narrowed by the administrator's own rule explained,
//              a writing rule, a rule for everyone, every rule deleted; an HL7
//              topic with the dictionary and a refused address; a binary topic
//              that cannot get a rule; the phone layout; no section without
//              administration); then F4 B7: "Zamaskuj" and "Zahaszuj" in a
//              topic's rules (JSON, HL7 and XML, the typed lists, the preview
//              marking the masked and the hashed value, the legend and the
//              phone layout) and "Zmień klucz haszowania" (the date and the
//              version of the key, the window with its consequence and the
//              retyped words, a changed hash after the rotation, a rotation
//              someone else made first, the audit entry); and, last because it
//              stops the node, the list kept under the connection notice (T12). Stateful: run the whole project, never `-g`.
//              The runtime lives under the repo's `.runtime/` - on macOS a
//              rig under /tmp (a symlink to /private/tmp) is not reliable.
// =============================================================================

const { test, expect } = require('@playwright/test');
const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const { startBinary, stopBinary, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');

// "Anuluj" asks once before it drops a changed draft, like the close button
// and Escape: a second click is the answer.
async function cancelOut(win) {
  await win.locator('[data-act="cancel"]').click();
  const discard = win.locator('[data-role="discard"]');
  if (await discard.count() && await discard.isVisible()) await win.locator('[data-act="cancel"]').click();
}

const PORT = 18323;
const REPO_ROOT = path.join(__dirname, '../..');
const WORK_DIR = path.join(REPO_ROOT, '.runtime', `e2e-tentabus-ui-${PORT}`);
const DB = path.join(WORK_DIR, 'tentabus-ui.db');
const HOME = path.join(WORK_DIR, 'home');
const WWW_DIR = path.join(REPO_ROOT, 'tentaflow-core/www');
const SHOTS = path.join(WORK_DIR, 'shots');

const DESKTOP = { width: 1440, height: 900 };

let server = null;
let staleBinaryReason = null;

function migrationHead(dbPath) {
  return Number(execFileSync('/usr/bin/sqlite3', [dbPath, 'SELECT MAX(version) FROM _migrations;'], { encoding: 'utf8' }).trim());
}

async function stopAndWait(proc) {
  if (!proc) return;
  const exited = new Promise((resolve) => proc.once('exit', resolve));
  stopBinary(proc);
  await Promise.race([exited, new Promise((r) => setTimeout(r, 10000))]);
}

test.describe.configure({ mode: 'serial' });
// The mockups and every assertion below are Polish.
test.use({ locale: 'pl-PL' });

test.beforeAll(async () => {
  // Two boots plus the seeder, which cargo may have to compile first.
  test.setTimeout(900000);
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  fs.mkdirSync(SHOTS, { recursive: true });

  const first = startBinary({ port: PORT, db: DB, home: HOME, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT, 60000);
  await stopAndWait(first);
  const binaryHead = migrationHead(DB);

  execFileSync('cargo', ['test', '-p', 'tentaflow-core', '--test', 'bus_demo_seed', '--', '--ignored', 'seed_clinic_data', '--nocapture'], {
    cwd: REPO_ROOT,
    env: { ...process.env, TENTABUS_SEED_DB: DB, TENTABUS_SEED_HOME: HOME },
    stdio: 'inherit',
    timeout: 900000,
  });
  const seederHead = migrationHead(DB);
  if (seederHead > binaryHead) {
    staleBinaryReason = `tentaflow binary migrates to ${binaryHead}, the seeder to ${seederHead}; rebuild the binary from this tree.`;
    return;
  }

  const bootAt = Date.now();
  server = startBinary({ port: PORT, db: DB, home: HOME, env: { TENTAFLOW_WWW_DIR: WWW_DIR }, keepDb: true });
  await waitForServer(PORT, 60000);
  // The screen is checked only after the server's own sampler has added a
  // live sample to the seeded lag history: the "nie nadąża" alert must hold
  // on what the node measures, not only on what was seeded.
  await waitForLiveLagSample(bootAt, 180000);
});

function laggedSampleDbs() {
  const root = path.join(HOME, 'orgs');
  const out = [];
  for (const org of fs.readdirSync(root)) {
    const addons = path.join(root, org, 'addons');
    if (!fs.existsSync(addons)) continue;
    for (const a of fs.readdirSync(addons)) {
      const db = path.join(addons, a, 'tentabus.db');
      if (fs.existsSync(db)) out.push(db);
    }
  }
  return out;
}

async function waitForLiveLagSample(sinceMs, maxWaitMs) {
  const deadline = Date.now() + maxWaitMs;
  while (Date.now() < deadline) {
    for (const db of laggedSampleDbs()) {
      const newest = Number(execFileSync('/usr/bin/sqlite3', [db, "SELECT COALESCE(MAX(sampled_at_ms), 0) FROM bus_lag_samples WHERE group_id = 'aplikacja-lekarza';"], { encoding: 'utf8' }).trim());
      if (newest > sinceMs) return;
    }
    await new Promise((r) => setTimeout(r, 2000));
  }
  throw new Error('the server took no lag sample of its own');
}

test.beforeEach(() => {
  test.skip(staleBinaryReason !== null, staleBinaryReason ?? '');
});

test.afterAll(async () => {
  await stopAndWait(server);
  server = null;
});

// The service worker cannot register over the test node's self-signed
// certificate; that is the rig, not the screen.
const RIG_NOISE = /An SSL certificate error occurred when fetching the script/;

function trackErrors(page) {
  const errors = [];
  page.on('console', (m) => { if (m.type() === 'error' && !RIG_NOISE.test(m.text())) errors.push(`[console] ${m.text().slice(0, 300)}`); });
  page.on('pageerror', (e) => errors.push(`[pageerror] ${e.message.slice(0, 300)}`));
  return errors;
}

async function login(page) {
  await page.addInitScript(() => {
    localStorage.setItem('tentaflow_lang', 'pl');
    document.addEventListener('DOMContentLoaded', () => {
      const st = document.createElement('style');
      st.textContent = '.update-overlay{display:none!important}';
      document.head.appendChild(st);
    });
  });
  await loginAsAdmin(page, { port: PORT });
}

// Enters an instance through the gate and returns its id from the address.
async function openInstance(page, name) {
  await page.goto(`https://127.0.0.1:${PORT}/#/tentabus`);
  await page.locator('.tb-instance-row', { hasText: name }).click();
  await expect(page.locator('#tb-tabs')).toBeVisible();
  await expect(page).toHaveURL(/instance=tentabus-/);
  return new URL(page.url()).hash.match(/instance=([^&]+)/)[1];
}

const tab = (page, id) => page.locator(`#tb-tabs tf-tab#${id} > button`);
const overview = (page) => page.locator('#tb-panel > [data-tb-view-slot="overview"]');
const hashParams = (page) => Object.fromEntries(new URLSearchParams(new URL(page.url()).hash.split('?')[1] || ''));

async function assertNoBannedWords(page) {
  const text = await page.locator('#tb-root').innerText();
  expect(text).not.toMatch(/\bDLQ\b/);
  expect(text).not.toMatch(/węz(eł|ła|le|ły|łów)/i);
  expect(text).not.toMatch(/\bNOWE\b|wkrótce/);
}

// ----------------------------------------------------------------------------
// U1 - Topiki (T02), the topic creator (T04), delete and the message preview.
// ----------------------------------------------------------------------------

const creator = (page) => page.locator('tf-window.tb-creator');

// One binary-protocol call from the page, as the screen itself makes it. The
// answer is `BusEnvelope { instanceId, payload: BusPayload }` with the payload
// externally tagged, so the reply's fields sit under its variant name and a
// field-less reply is the bare variant string.
async function busCall(page, kind, payload) {
  const body = await page.evaluate(async ([k, p]) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return k.endsWith('ListRequest') ? ApiBinary.one(k, p) : ApiBinary.action(k, p);
  }, [kind, payload]);
  const variant = kind.slice('bus'.length).replace(/Request$/, 'Response');
  if (body.payload === variant) return {};
  const reply = body.payload?.[variant];
  if (reply === undefined) throw new Error(`unexpected bus reply to ${kind}: ${JSON.stringify(body).slice(0, 200)}`);
  return reply;
}

// ----------------------------------------------------------------------------
// U2 - a topic's page (Stan / Ustawienia / Partycje i kopie), its four
// "Zmień" windows and delete, and the Kopie i nody tab (T10).
// ----------------------------------------------------------------------------

const detailSlot = (page) => page.locator('#tb-panel > [data-tb-view-slot="detail"]');
const section = (page, id) => detailSlot(page).locator(`[data-section="${id}"]`);

// ----------------------------------------------------------------------------
// U3 - Odbiorcy (T05) and a consumer's page (Stan, Miejsce czytania,
// Ustawienia). What the screen says is checked against the server itself: the
// consumer's row in the instance database and its reading places over the
// wire.
// ----------------------------------------------------------------------------

// ----------------------------------------------------------------------------
// U4 - Nieprzetworzone wiadomości (T06) and a topic's section. The seed leaves
// 14 messages aplikacja-lekarza gave up on in wyniki-badan (HL7) and three in
// wizyty (JSON): two rejestracja-online gave up on and one the pattern
// rejected at write. What the screen says after each change is checked
// against the server: the topic's own messages, the audit log, the counters.
// ----------------------------------------------------------------------------

const unpSlot = (page) => page.locator('#tb-panel > [data-tb-view-slot="dlq"]');
const unpTile = (page, topic) => unpSlot(page).locator(`.tb-unp-tile[data-topic="${topic}"]`);
const unpWindow = (page, cls) => page.locator(`tf-window.${cls}`);

// How many messages of `topic` the server lists (every page) and the next
// number of the topic itself - where a retried message lands.
async function serverUnprocessed(page, instanceId, topic) {
  const r = await busCall(page, 'busDlqListRequest', { instanceId, sourceTopic: topic, limit: 100, newestFirst: true });
  return r.result?.records || [];
}

test('U4 without rights: counts and the messages to read, no retry or discard, who can; the server refuses them too', async ({ page, browser }) => {
  const errors = trackErrors(page);
  await page.setViewportSize(DESKTOP);
  await login(page);
  const instanceId = await openInstance(page, 'Produkcja');
  const context = await browser.newContext({ ignoreHTTPSErrors: true, locale: 'pl-PL', viewport: DESKTOP });
  const rp = await context.newPage();
  const readerErrors = trackErrors(rp);
  try {
    await rp.addInitScript(() => {
      localStorage.setItem('tentaflow_lang', 'pl');
      document.addEventListener('DOMContentLoaded', () => {
        const st = document.createElement('style');
        st.textContent = '.update-overlay{display:none!important}';
        document.head.appendChild(st);
      });
    });
    await loginAsAdmin(rp, { port: PORT, username: 'tomasz', password: 'Tomasz-czyta-1' });
    await rp.goto(`https://127.0.0.1:${PORT}/#/tentabus?instance=${instanceId}&tab=dlq`);
    await expect(unpSlot(rp).locator('.tb-unp-tile')).toHaveCount(2, { timeout: 20000 });
    await expect(unpSlot(rp).locator('[data-role="table"] tbody tr')).toHaveCount(10, { timeout: 15000 });
    await expect(unpSlot(rp).locator('[data-role="retry-all"]:visible')).toHaveCount(0);
    await expect(unpSlot(rp).locator('[data-role="list-hint"]')).toHaveText('Kliknij wiersz, aby przejść do nieprzetworzonych wiadomości jego topiku.');
    await expect(unpTile(rp, 'wyniki-badan').locator('[data-role="who"]')).toContainText('Ponawiać i odrzucać wiadomości może administrator topiku (', { timeout: 15000 });
    await rp.screenshot({ path: path.join(SHOTS, 't06-bez-uprawnien.png'), fullPage: true });

    await unpTile(rp, 'wyniki-badan').click();
    const d = rp.locator('#tb-panel > [data-tb-view-slot="detail"]');
    const s = d.locator('[data-section="dlq"]');
    await expect(s.locator('tf-table tbody tr')).toHaveCount(10, { timeout: 15000 });
    await expect(s.locator('[data-go="unp-retry-all"]')).toHaveCount(0);
    const acts = await s.locator('tf-table tf-button').evaluateAll((els) => [...new Set(els.map((b) => b.dataset.act))]);
    expect(acts).toEqual(['view']);
    await expect(s.locator('.tb-who-can')).toContainText('Ponawiać i odrzucać wiadomości może administrator topiku (');
    await s.locator('tf-table tf-button[data-act="view"]').first().click();
    const win = unpWindow(rp, 'tb-unp-view');
    await expect(win).toHaveCount(1);
    await expect(win.locator('[data-act="retry"], [data-act="discard"]')).toHaveCount(0);
    await win.locator('[data-act="close"]').click();
    await assertNoBannedWords(rp);
    await rp.screenshot({ path: path.join(SHOTS, 'tp-bu-nieprzetworzone.png'), fullPage: true });

    // The server refuses the reader the same changes the screen does not offer.
    const [record] = await serverUnprocessed(page, instanceId, 'wyniki-badan');
    const refused = await rp.evaluate(async ([iid, p, o]) => {
      const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
      const out = [];
      for (const [kind, payload] of [
        ['busDlqRetryRequest', { instanceId: iid, sourceTopic: 'wyniki-badan', partition: p, offset: o }],
        ['busDlqDiscardRequest', { instanceId: iid, sourceTopic: 'wyniki-badan', partition: p, offset: o }],
        ['busDlqRetryAllRequest', { instanceId: iid, sourceTopic: 'wyniki-badan', maxRecords: 500 }],
      ]) {
        try { await ApiBinary.action(kind, payload); out.push('accepted'); } catch (e) { out.push(String(e?.message || e)); }
      }
      return out;
    }, [instanceId, record.partition, record.offset]);
    for (const r of refused) expect(r).toMatch(/permission_denied|PolicyDenied/);
    expect((await serverUnprocessed(page, instanceId, 'wyniki-badan')).length).toBe(14);
    expect(readerErrors.filter((e) => !/PolicyDenied|permission_denied|protocol error/i.test(e)), readerErrors.join('\n')).toEqual([]);
  } finally {
    await context.close();
  }
  expect(errors, errors.join('\n')).toEqual([]);
});

// ----------------------------------------------------------------------------
// U5 - Wzory wiadomości (T08): the list, a pattern's page, and the windows
// (add, new version accepted and refused, compatibility, withdraw a version
// and the pattern, delete), each ending on the new state on screen and on
// the server.
// ----------------------------------------------------------------------------

const schemasSlot = (page) => page.locator('#tb-panel > [data-tb-view-slot="schemas"]');
const schemaWindow = (page) => page.locator('tf-window.tb-schema-window');
const schemaTable = (page) => schemasSlot(page).locator('[data-role="table"]');
const schemaRow = (page, name) => schemaTable(page).locator('tbody tr').filter({ has: page.locator('.tf-table__cell-title', { hasText: new RegExp(`^${name}$`) }) });

async function openSchemas(page) {
  await openInstance(page, 'Produkcja');
  await tab(page, 'schemas').click();
  await expect(schemaTable(page).locator('tbody tr').first()).toBeVisible({ timeout: 20000 });
}

// ----------------------------------------------------------------------------
// U6 - a topic's Dostęp (T09): the entries of people, groups and addons, and
// the keys of outside systems. What the screen writes is checked against the
// server's own list of entries and, for a key, against the records REST the
// key is for.
// ----------------------------------------------------------------------------

// Names made in these tests carry the run, so a rerun against the same node
// never meets the previous run's group or key.
const RUN = Date.now().toString(36).slice(-5);

test('Trojan Source: a pattern text with a hidden or direction-changing character is refused in plain words with its line and column, in two formats, and the clean text is added', async ({ page }) => {
  const errors = trackErrors(page);
  await page.setViewportSize(DESKTOP);
  await login(page);
  await openSchemas(page);
  const instance = hashParams(page).instance;
  const win = schemaWindow(page);
  const name = `ukryty-znak-${RUN}`;
  const error = win.locator('[data-role="error"]');
  const openAdd = async (format) => {
    await schemasSlot(page).locator('[data-go="add"]').first().click();
    await expect(win.locator('[slot="body"]')).toBeVisible();
    await win.locator(`tf-choice-card[value="${format}"]`).click();
    await win.locator('[data-role="name"] input').fill(name);
  };
  try {
    // U+202E inside a string of a JSON Schema: line 1, column 19.
    await openAdd('json_schema');
    await win.locator('[data-role="text"] textarea').fill('{"description": "a\u202Eb"}');
    await win.locator('[data-act="save"]').click();
    await expect(error).toContainText('Wzór zawiera niewidoczny znak albo znak zmieniający kierunek tekstu: U+202E (wymuszenie kierunku od prawej do lewej (RLO)).', { timeout: 15000 });
    await expect(error).toContainText('W wierszu 1, w kolumnie 19.');
    await expect(error).not.toContainText('Rejestr nie przyjął');
    await expect(error.locator('tf-disclosure pre')).toContainText('the schema contains an invisible or direction-controlling character U+202E (RIGHT-TO-LEFT OVERRIDE) at line 1, column 19');
    await page.screenshot({ path: path.join(SHOTS, 'trojan-source-json.png') });
    // The lines that hold it are shown with the character as a marker, so it can be found.
    await expect(error.locator('.tb-hidden-line-text')).toHaveText('{"description": "a\u27E6U+202E\u27E7b"}');
    await expect(error.locator('.tb-hidden-line-no')).toHaveText('wiersz 1');
    // The same character written as an escape sequence is refused too, and said to be one.
    await win.locator('[data-role="text"] textarea').fill('{"description": "a\\u202Eb"}');
    await win.locator('[data-act="save"]').click();
    await expect(error).toContainText('jako sekwencję specjalną', { timeout: 15000 });
    await expect(error.locator('.tb-hidden-line-text')).toHaveText('{"description": "a\\u202Eb"}');
    await expect(error.locator('.tb-hidden-line-text mark')).toHaveText('\\u202E');
    await expect(error).toContainText('(np. \\u202E)');
    await expect(error.locator('tf-disclosure pre')).toContainText('(written as an escape sequence)');
    // The refusal belongs to the text that was refused; cancelling leaves no pattern.
    await win.locator('[data-role="text"] textarea').fill('{"description": "ab"}');
    await expect(error).toBeHidden();
    await cancelOut(win);
    await expect(win).toHaveCount(0);
    await expect(schemaRow(page, name)).toHaveCount(0);

    // A zero-width space in an XML comment of an XSD: line 2, column 13.
    await openAdd('xsd');
    await win.locator('[data-role="text"] textarea').fill('<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">\n  <!-- uwaga\u200B -->\n  <xs:element name="a" type="xs:string"/>\n</xs:schema>');
    await win.locator('[data-act="save"]').click();
    await expect(error).toContainText('U+200B (spacja o zerowej szerokości)', { timeout: 15000 });
    await expect(error).toContainText('często pochodzi z tekstu wklejonego z Worda lub strony WWW');
    await expect(error).toContainText('W wierszu 2, w kolumnie 13.');
    // The box names the place live, and one button takes the character out and says so.
    await expect(win.locator('[data-role="hidden-places"]')).toContainText('U+200B (spacja o zerowej szerokości) w wierszu 2, w kolumnie 13');
    await expect(win.locator('[data-role="impact"]')).toBeHidden();
    await win.locator('[data-role="strip-hidden"]').click();
    await expect(win.locator('[data-role="hidden-done"]')).toContainText('Usunięto 1 niewidoczny znak: U+200B (spacja o zerowej szerokości) w wierszu 2, w kolumnie 13.');
    await expect(error).toBeHidden();
    await expect(win.locator('[data-role="text"] textarea')).not.toHaveValue(/\u200B/);
    await win.locator('[data-role="text"] textarea').fill('<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">\n  <!-- uwaga\u200B -->\n  <xs:element name="a" type="xs:string"/>\n</xs:schema>');
    await win.locator('[data-act="save"]').click();
    await expect(error).toContainText('U+200B (spacja o zerowej szerokości)', { timeout: 15000 });

    // Polish letters and emoji in the same comment are accepted.
    await win.locator('[data-role="text"] textarea').fill('<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">\n  <!-- uwaga: zażółć gęślą jaźń 😀 -->\n  <xs:element name="a" type="xs:string"/>\n</xs:schema>');
    await expect(error).toBeHidden();
    await win.locator('[data-act="save"]').click();
    await expect(win).toHaveCount(0, { timeout: 15000 });
    await expect(schemaRow(page, name)).toHaveCount(1);
  } finally {
    await busCall(page, 'busSchemaDeleteRequest', { instanceId: instance, subject: name, deprecateOnly: false }).catch(() => {});
  }
  expect(errors.filter((e) => !/schema_incompatible|BadRequest|invalid_argument/.test(e)), errors.join('\n')).toEqual([]);
});

// ----------------------------------------------------------------------------
// U7 - a topic's Ukrywanie danych (T07): the rules of what each person, group
// or addon sees or may write. What the screen writes is checked against the
// server's own list of rules, and the preview against the record the server
// really projects (and the audit entry it leaves).
// ----------------------------------------------------------------------------

// ----------------------------------------------------------------------------
// F4 B7 - "Zamaskuj" and "Zahaszuj" in a reading rule, and the organization's
// hash key. What the screen writes is checked against the server's own list of
// rules, and what the preview shows against the values the server really made.
// ----------------------------------------------------------------------------

// ----------------------------------------------------------------------------
// F4 B6 - rules on topics of Avro, Protobuf and Thrift messages. The records are
// the golden documents of the registry (tentaflow-core/tests/fixtures/
// bus_schema_registry), published over REST by a key that may send; what the
// screen shows is checked against the bytes the server really returns.
// ----------------------------------------------------------------------------

for (const kind of ['avro', 'protobuf', 'thrift']) {
}
