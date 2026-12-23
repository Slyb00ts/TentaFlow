// =============================================================================
// File: tests/e2e/notes-wikilinks-fts.spec.js
// Description: Notes N3 wiki-links and word search (plan
//              docs/robocze/notatki-n3/plan-n3.md, C.6 and C.7): `[[X]]` in
//              the outgoing links of the context panel, a click opening X in a
//              new tab, the incoming link at X, a link to a note the reader
//              may not read looking exactly like a link to no note, the old
//              title still resolving after a rename (D9 a), "Utwórz" making the
//              missing note; the word search folding "lodz" to "Łódź" and
//              "umow" to "umowa"/"umowy", leaving out notes the user may not
//              read and notes in the trash, and highlighting the hit in the
//              snippet.
// Example: npx playwright test --project=notes-wikilinks-fts
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, homeForPort, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, WWW_DIR, NOTES_PERMISSIONS, writeMarkdown, setTitle, waitSaved, trashOpenNote, text, tid, share, listRow, openNotes, tabsView, editorView,
  stopNode, addonDb, noteView,
} = require('./helpers/notes-workspace');

const BASE_PORT = 18881;
const USER_B = { username: 'czytelnikb', password: 'Czytelnik-B-pass-w0rd', displayName: 'Czytelnik B' };

let PORT;
let DB;
let proc;
let addonId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(180_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  DB = `/tmp/e2e-notes-wikilinks-fts-${PORT}.db`;
  proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, { packageId: 'notes', displayName: 'Notatki linki E2E', permissions: NOTES_PERMISSIONS });
  const created = await page.evaluate(async (u) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return ApiBinary.action('iamCreateUserRequest', {
      username: u.username, password: u.password, displayName: u.displayName, email: '', role: 'administrator', groupIds: [],
    });
  }, USER_B);
  expect(created?.userId, `user B not created: ${JSON.stringify(created)}`).toBeTruthy();
  await page.close();
});

test.afterAll(() => stopNode(proc));

async function createNote(page, title, content) {
  await tid(page, 'ws-new-note').click();
  await expect.poll(async () => (await editorView(page)).title).toBe('');
  const id = (await tabsView(page)).active;
  await setTitle(page, title);
  // The body is markdown (wiki-links, inline code): written in the source
  // mode, as a user pastes a prepared text.
  if (content != null) await writeMarkdown(page, content);
  else await waitSaved(page);
  await expect(listRow(page, id)).toBeVisible({ timeout: 10_000 });
  return id;
}

async function openFromList(page, id, title) {
  await listRow(page, id).click();
  await expect.poll(async () => (await editorView(page)).title).toBe(title);
}

// The context panel, opened when the layout hides it.
async function ctxPanel(page) {
  // The frame (tab strip) is there with no note open; the panel body only
  // with a note.
  if (!(await tid(page, 'ws-ctx-frame').isVisible())) await tid(page, 'ws-toggle-ctx').click();
  await expect(tid(page, 'ws-ctx-frame')).toBeVisible();
}

// A linked note is a card (its title), a missing one a "create" button;
// each row of the list holds both and shows one.
const outgoing = (page) => tid(page, 'ws-ctx-out').locator('[data-testid="ws-ctx-card-title"]:visible, tf-button:visible');
// Row `key` of the outgoing list: `o<link>-<target>` a note, `m<link>` a missing one.
const outRow = (page, key) => tid(page, 'ws-ctx-out').locator(`.tf-list-item[data-key="${key}"]`);
const incoming = (page) => tid(page, 'ws-ctx-in').locator('[data-testid="ws-ctx-card-title"]');
const labels = async (loc) => (await loc.allTextContents()).map((t) => t.trim());

test.describe('Notes N3 wiki-links and word search', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('wiki-links: outgoing, new tab, incoming, unreadable = nonexistent, rename keeps the link, create the missing note', async ({ page, browser }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    await ctxPanel(page);
    const tag = Date.now().toString(36);
    const target = { title: `Cel ${tag}` };
    const priv = { title: `Prywatna ${tag}` };
    const missing = `Nieistniejaca ${tag}`;
    target.id = await createNote(page, target.title, 'Notatka docelowa.');
    priv.id = await createNote(page, priv.title, 'Tylko dla autora.');
    const source = { title: `Zrodlo ${tag}` };
    source.id = await createNote(page, source.title,
      `Patrz [[${target.title}]], potem [[${priv.title}|prywatna]] i [[${missing}]].\n\n\`[[W kodzie ${tag}]]\` to nie link.`);
    const createText = await text(page, 'notes.links.create', { title: '\u0000' });
    const createLabel = (t) => createText.replace('\u0000', t);

    // The author reads all three links: two notes and one missing.
    await expect.poll(() => labels(outgoing(page)), { timeout: 15_000 })
      .toEqual([target.title, priv.title, createLabel(missing)]);

    // A click opens the target in a NEW tab, the source tab stays.
    const tabsBefore = (await tabsView(page)).keys;
    // The pending read used to flash "details unavailable" between two
    // accessible notes. The context strip and its idle state stay mounted.
    const checkContext = await tid(page, 'ws-ctx-empty').evaluateHandle(empty => {
      let exposed = false;
      const observer = new MutationObserver(() => { exposed ||= !empty.hidden; });
      observer.observe(empty, { attributes: true, attributeFilter: ['hidden'] });
      return () => {
        observer.disconnect();
        return empty.isConnected && !exposed;
      };
    });
    await outRow(page, 'o0-0').locator('[data-testid="ws-out-card"]').click();
    await expect.poll(async () => (await editorView(page)).title).toBe(target.title);
    const tabsAfter = await tabsView(page);
    expect(tabsAfter.active).toBe(target.id);
    expect(tabsAfter.keys).toEqual(expect.arrayContaining(tabsBefore));
    expect(tabsAfter.keys).toContain(source.id);
    // The target lists the source among incoming links.
    await expect.poll(() => labels(incoming(page)), { timeout: 15_000 }).toEqual([source.title]);

    expect(await checkContext.evaluate(check => check())).toBe(true);
    await checkContext.dispose();

    // Reader B gets the source and the target, not the private note: the
    // link to it looks like a link to no note at all.
    await openFromList(page, source.id, source.title);
    await share(page, USER_B, 'read');
    await openFromList(page, target.id, target.title);
    await share(page, USER_B, 'read');
    const ctxB = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
    const pageB = await ctxB.newPage();
    await loginAsAdmin(pageB, { port: PORT, username: USER_B.username, password: USER_B.password });
    await openNotes(pageB, addonId);
    await ctxPanel(pageB);
    await expect(listRow(pageB, source.id)).toBeVisible({ timeout: 15_000 });
    await openFromList(pageB, source.id, source.title);
    await expect.poll(() => labels(outgoing(pageB)), { timeout: 15_000 })
      .toEqual([target.title, createLabel(priv.title), createLabel(missing)]);
    const bothMissing = await pageB.evaluate(() => {
      const one = (key) => {
        const el = document.querySelector(`.addon-app-shell [data-testid="ws-ctx-out"] .tf-list-item[data-key="${key}"] tf-button`);
        return el ? { variant: el.getAttribute('variant'), tone: el.getAttribute('tone'), icon: el.getAttribute('icon') } : null;
      };
      return [one('m1'), one('m2')];
    });
    expect(bothMissing[0], 'the unreadable note is not shown as missing').not.toBeNull();
    expect(bothMissing[0], 'an unreadable note looks different from a missing one').toEqual(bothMissing[1]);

    // D9 a: after the target is renamed the old title still resolves, for the
    // author and for B, under the new title.
    const renamed = `Cel po zmianie ${tag}`;
    await openFromList(page, target.id, target.title);
    await setTitle(page, renamed);
    await expect(listRow(page, target.id).locator('[data-testid="ws-row-title"]')).toHaveText(renamed);
    await openFromList(page, source.id, source.title);
    await expect.poll(() => labels(outgoing(page)), { timeout: 15_000 })
      .toEqual([renamed, priv.title, createLabel(missing)]);
    await expect(listRow(pageB, target.id).locator('[data-testid="ws-row-title"]')).toHaveText(renamed, { timeout: 15_000 });
    await openFromList(pageB, target.id, renamed);
    await openFromList(pageB, source.id, source.title);
    await expect.poll(() => labels(outgoing(pageB)), { timeout: 15_000 })
      .toEqual([renamed, createLabel(priv.title), createLabel(missing)]);

    // "Utwórz" opens a new tab with the note made under the link's title.
    await outRow(page, 'm2').locator('tf-button').click();
    await expect.poll(async () => (await editorView(page)).title, { timeout: 10_000 }).toBe(missing);
    const made = (await tabsView(page)).active;
    expect(made).not.toBe(source.id);
    await expect(listRow(page, made)).toBeVisible({ timeout: 10_000 });
    await expect.poll(() => labels(incoming(page)), { timeout: 15_000 }).toEqual([source.title]);
    await ctxB.close();
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  test('word search: folded and prefix matches, no unreadable or trashed notes, highlighted snippet', async ({ page, browser }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    const tag = Date.now().toString(36);
    // B's own note with the same words, never shared with A.
    const ctxB = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
    const pageB = await ctxB.newPage();
    await loginAsAdmin(pageB, { port: PORT, username: USER_B.username, password: USER_B.password });
    await openNotes(pageB, addonId);
    const foreign = `Umowa B ${tag}`;
    await createNote(pageB, foreign, `Umowa najmu w Łódź, notatka B ${tag}.`);
    await ctxB.close();

    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    const city = `Delegacja ${tag}`;
    const one = `Umowa najmu ${tag}`;
    const many = `Wzory ${tag}`;
    const trashed = `Stara umowa ${tag}`;
    const bodies = new Map();
    const create = async (title, body) => bodies.set(await createNote(page, title, body), body);
    await create(city, `Wyjazd do Łódź w poniedziałek, kod ${tag}.`);
    await create(one, `Treść: umowa podpisana, kod ${tag}.`);
    await create(many, `Dwie umowy do przejrzenia, kod ${tag}.`);
    const trashedId = await createNote(page, trashed, `Ta umowa jest nieaktualna, kod ${tag}.`);
    await openFromList(page, trashedId, trashed);
    await (await trashOpenNote(page)).click();
    await expect(listRow(page, trashedId)).toHaveCount(0, { timeout: 10_000 });

    // Isolate ranking, highlighting and the trash filter from the
    // asynchronous materialization exercised in notes-knowledge.
    const db = addonDb(PORT, addonId);
    for (const [id, body] of bodies) {
      await expect.poll(() => noteView(db, id)?.content ?? '', { timeout: 20_000, message: 'the body was never stored' }).toContain(body);
    }

    await tid(page, 'ws-tab-search').click();
    await tid(page, 'ws-search-words').click();
    const box = page.locator(`${SHELL} [data-testid="ws-fts-box"] input`);
    const hits = async () => page.evaluate((shell) => [...document.querySelectorAll(`${shell} [data-testid="ws-fts-list"] .tf-list-item[data-key]`)]
      .map((el) => ({
        title: el.querySelector('[data-component-id="ws-fts-title"]')?.textContent.trim(),
        strong: [...el.querySelectorAll('[data-component-id="ws-fts-snippet"] strong')].map((s) => s.textContent.trim()),
      })), SHELL);
    const search = async (query) => {
      await box.fill(query);
      await box.press('Enter');
    };

    await search(`lodz ${tag}`);
    await expect.poll(async () => (await hits()).map((h) => h.title), { timeout: 10_000 }).toEqual([city]);
    expect((await hits())[0].strong, '"lodz" is not highlighted as "Łódź"').toContain('Łódź');

    await search(`umow ${tag}`);
    await expect.poll(async () => (await hits()).map((h) => h.title).sort(), { timeout: 10_000 }).toEqual([one, many].sort());
    const umow = await hits();
    expect(umow.find((h) => h.title === one).strong.map((s) => s.toLowerCase())).toContain('umowa');
    expect(umow.find((h) => h.title === many).strong.map((s) => s.toLowerCase())).toContain('umowy');
    const titles = umow.map((h) => h.title);
    expect(titles, 'a trashed note in the results').not.toContain(trashed);
    expect(titles, 'a note of another user in the results').not.toContain(foreign);

    // A hit opens its note.
    await page.locator(`${SHELL} [data-testid="ws-fts-list"] .tf-list-item[data-key]`).filter({ hasText: many }).click();
    await expect.poll(async () => (await editorView(page)).title).toBe(many);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });
});
