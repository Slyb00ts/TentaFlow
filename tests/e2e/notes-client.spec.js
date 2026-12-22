// =============================================================================
// File: tests/e2e/notes-client.spec.js
// Description: Notes on its client module (SPEC addon-client-server §2.10, §9),
//              against a real node:
//              - drafts and tabs: two drafts in a row stay two notes, a draft
//                closed untouched leaves nothing, one closed right after typing
//                is saved; quick switching between tabs with unsaved edits
//                saves every edit and lets go of every document but the shown
//                one; the history tab follows the shown note;
//              - a draft whose first words never left the tab survives a lost
//                connection;
//              - dialogs: a dialog opens and cancels without a request, a
//                refused name is shown in it, a mutation runs once even when
//                its answer is lost, a connection lost with a dialog open
//                leaves a working panel;
//              - a note is moved by the filtered folder list of an account at
//                the folder cap: neither the tick nor the dialog runs out of
//                fuel;
//              - a note past the cap of the collection, so absent from the
//                browser's list, opens by a link and keeps its edits;
//              - a page that cannot run the module still reads and writes
//                notes and says what is missing on the first use.
// Example: npx playwright test --project=notes-client --project=notes-client-webkit
// =============================================================================

const { test, expect } = require('@playwright/test');
const { binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const { installWireTap, wireMark, sentSince } = require('./helpers/n2-panel');
const {
  SHELL, EDITOR, text, tid, titleBox, contentBox, listRow, openNotes, listView, tabsView, editorView, saveState, waitSaved, ctxTab,
  noteView, sqlite, q, stopNode, freshNotesNode, seedNotes, addonDb, cuttableLink, waitIndexed, syntheticNotes,
  syntheticNoteId, DOC_END,
} = require('./helpers/notes-workspace');

const PORT = 18999;
const ARCHIVIST = { username: 'archiwista', password: 'Notatki-Archiwum-2026!', displayName: 'Archiwista' };
const FOLDER_CAP = 2_000;
const NOTES_CAP = 10_000;
const folderId = (i) => `folder_${String(i).padStart(32, '0')}`;
let node;
let db;

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(240_000);
  node = await freshNotesNode(browser, {
    port: PORT,
    label: 'notes-client',
    users: [ARCHIVIST],
    // Every tenth folder is a root with nine children.
    seed: (file, ids) => seedNotes(file, syntheticNotes({ owner: ids[ARCHIVIST.username], count: NOTES_CAP + 5, prefix: 'e' }), Array.from({ length: FOLDER_CAP }, (_, i) => ({
      id: folderId(i), owner: ids[ARCHIVIST.username], parent: i % 10 ? folderId(i - (i % 10)) : null, name: `Klient ${i} umowy`, position: String(i), created: 1_796_000_000_000,
    }))),
  });
  db = addonDb(PORT, node.addonId);
  await waitIndexed(db);
});

test.afterAll(async () => {
  if (node) await stopNode(node.proc);
});

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

const tag = () => Date.now().toString(36);
const tabOf = (page, id) => page.locator(`${SHELL} [data-testid="ws-tab-strip"] .tf-list-item[data-key="${id}"]`);
const dialogOpen = (page) => page.locator('[data-testid="ws-dialog-modal"][open]');
const toast = (page, message) => page.locator('.toast').filter({ hasText: message }).first();
const hostText = (page, key) => page.evaluate(async (k) => (await import('/js/i18n.js')).I18n.t(`addon.${k}`), key);
const foldersNamed = (name) => sqlite(db, `SELECT count(*) AS n FROM folders WHERE name = ${q(name)} AND deleted_at IS NULL;`, { json: true })[0].n;

async function open(page, { link = false, user = {} } = {}) {
  const errors = collectConsoleErrors(page);
  const wire = link ? await cuttableLink(page) : null;
  await page.addInitScript(installWireTap);
  await loginAsAdmin(page, { port: PORT, ...user });
  await openNotes(page, node.addonId);
  return { errors, link: wire };
}

async function clientReady(page) {
  await page.waitForFunction(() => window.__tfAddonPerf?.snapshot().recentClient.some((s) => s.name === 'show_ctx'), null, { timeout: 30_000 });
}

// "Nowa notatka": the id of the fresh draft once its empty editor is ready.
async function newDraft(page) {
  const before = (await tabsView(page)).active;
  await tid(page, 'ws-new-note').click();
  await expect.poll(async () => (await tabsView(page)).active).not.toBe(before);
  const id = (await tabsView(page)).active;
  await page.waitForFunction(({ sel, id }) => {
    const el = document.querySelector(sel);
    return el?.entry?.docId === id && el.entry.ready && el.entry.editable && !!el.view;
  }, { sel: EDITOR, id }, { timeout: 20_000 });
  return id;
}

async function newNote(page, title, body) {
  const id = await newDraft(page);
  await titleBox(page).click();
  await page.keyboard.type(title);
  await page.keyboard.press('Enter');
  await page.keyboard.type(body);
  return id;
}

const stored = (id) => noteView(db, id)?.content ?? '';

// Connection errors are the point of these tests; any other error counts.
const unexpected = (errors) => errors.filter((e) => !/WebSocket|ERR_CONNECTION|net::|Failed to load resource|connection/i.test(e));

test.describe('Notes on its client module', () => {
  test('drafts, quick tab switching with unsaved edits, and the history of the shown note', async ({ page }) => {
    test.setTimeout(240_000);
    const { errors } = await open(page);
    const t = tag();

    // Two drafts in a row, neither waited for.
    const first = await newNote(page, `Pierwszy ${t}`, 'Tresc pierwszego szkicu.');
    const second = await newNote(page, `Drugi ${t}`, 'Tresc drugiego szkicu.');
    expect(second, 'the second draft reused the first one').not.toBe(first);
    const untouched = await newDraft(page);
    await tabOf(page, untouched).locator('[data-testid="ws-tab-close"]').click();
    await expect(tabOf(page, untouched)).toHaveCount(0);
    const closed = await newNote(page, `Zamkniety ${t}`, 'Ostatnie slowa przed zamknieciem.');
    await tabOf(page, closed).locator('[data-testid="ws-tab-close"]').click();
    await expect(tabOf(page, closed)).toHaveCount(0);
    for (const [id, title, body] of [
      [first, `Pierwszy ${t}`, 'Tresc pierwszego szkicu.'],
      [second, `Drugi ${t}`, 'Tresc drugiego szkicu.'],
      [closed, `Zamkniety ${t}`, 'Ostatnie slowa przed zamknieciem.'],
    ]) {
      await expect.poll(() => noteView(db, id)?.title, { timeout: 20_000, message: `${title} was not saved` }).toBe(title);
      await expect.poll(() => stored(id).trim(), { timeout: 20_000 }).toBe(body);
      await expect(listRow(page, id)).toBeVisible({ timeout: 10_000 });
    }
    expect(noteView(db, untouched), 'a draft closed untouched became a note').toBeNull();

    // Type and leave at once, round and round.
    const third = await newNote(page, `Trzeci ${t}`, 'Tresc trzeciego szkicu.');
    const notes = [first, second, third];
    for (let round = 1; round <= 3; round += 1) {
      for (const [i, id] of notes.entries()) {
        await tabOf(page, id).locator('[data-testid="ws-tab-label"]').click();
        await page.waitForFunction(({ sel, id }) => {
          const el = document.querySelector(sel);
          return el?.entry?.docId === id && el.entry.editable && !!el.view;
        }, { sel: EDITOR, id }, { timeout: 20_000 });
        await contentBox(page).click();
        await page.keyboard.press(DOC_END);
        await page.keyboard.type(` r${round}n${i}`);
      }
    }
    for (const [i, id] of notes.entries()) {
      await expect.poll(() => stored(id), { timeout: 20_000, message: `an edit of note ${i} was lost` }).toContain(`r1n${i} r2n${i} r3n${i}`);
    }
    await expect.poll(() => page.evaluate(async () => {
      const store = await (await import('/js/lib/collab/doc-store.js')).docStore();
      return [...store.entries.values()].map((e) => e.docId);
    }), { timeout: 10_000, message: 'a hidden, saved document was kept' }).toEqual([third]);

    // A version marked on one note; the history of the next note has none of
    // it, and it is there again on the way back.
    const marked = `Wersja ${t}`;
    const versions = page.locator('.tf-doc-history__ver').filter({ visible: true });
    await page.locator(`${SHELL} [data-testid="ws-ctx-tabs"]`).getByText('Historia', { exact: true }).click();
    // The automatic version comes only when the edit session ends, so the
    // list may still be empty here.
    await page.locator('.tf-doc-history__tools tf-button').first().click();
    await page.locator('tf-window tf-input input').last().fill(marked);
    await page.keyboard.press('Enter');
    await expect(versions.filter({ hasText: marked })).toHaveCount(1, { timeout: 15_000 });
    const meta = tid(page, 'ws-meta');
    await expect(meta).toBeVisible();
    const originalMeta = await meta.elementHandle();
    await tabOf(page, first).locator('[data-testid="ws-tab-label"]').click();
    await page.waitForFunction(({ sel, id }) => document.querySelector(sel)?.entry?.docId === id, { sel: EDITOR, id: first }, { timeout: 20_000 });
    await expect(page.locator('.tf-doc-history__tools').filter({ visible: true })).toHaveCount(1);
    await expect(versions.filter({ hasText: marked })).toHaveCount(0);
    await expect(meta).toBeVisible();
    expect(await originalMeta.evaluate(el => el.isConnected)).toBe(true);
    await tabOf(page, third).locator('[data-testid="ws-tab-label"]').click();
    await expect(versions.filter({ hasText: marked })).toHaveCount(1, { timeout: 15_000 });
    await ctxTab(page, 'links');
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('a draft whose first words never left the tab is saved after the connection is back', async ({ page }) => {
    test.setTimeout(180_000);
    const { errors, link } = await open(page, { link: true });
    const title = `Szkic bez sieci ${tag()}`;
    const id = await newDraft(page);
    link.stall('out');
    await titleBox(page).click();
    await page.keyboard.type(title);
    await page.keyboard.press('Enter');
    await page.keyboard.type('Napisane, zanim karta zauwazyla brak sieci.');
    await expect.poll(() => saveState(page)).toBe('saving');
    link.cut();
    await expect.poll(() => saveState(page), { timeout: 20_000 }).toBe('offline');
    expect(noteView(db, id), 'the node already had the note').toBeNull();
    link.restore();
    await waitSaved(page);
    expect(await editorView(page)).toEqual({ title, content: 'Napisane, zanim karta zauwazyla brak sieci.' });
    await expect.poll(() => noteView(db, id)?.title, { timeout: 20_000 }).toBe(title);
    await expect.poll(() => stored(id).trim(), { timeout: 20_000 }).toBe('Napisane, zanim karta zauwazyla brak sieci.');
    expect(unexpected(errors), diagnostics(errors, node.proc)).toEqual([]);
  });

  test('dialogs: local open and cancel, a refused name, a lost answer runs once, a lost connection leaves a working panel', async ({ page }) => {
    test.setTimeout(240_000);
    const { errors, link } = await open(page, { link: true });
    await newNote(page, `Okna ${tag()}`, 'Notatka otwarta pod oknami.');
    await waitSaved(page);
    await clientReady(page);
    const input = tid(page, 'ws-dlg-input').locator('input');
    const submit = tid(page, 'ws-dlg-submit');
    const openFolderDialog = async () => {
      await tid(page, 'ws-folder-new').click();
      await expect(dialogOpen(page)).toHaveCount(1);
      await expect(input).toBeFocused();
    };

    // Open and cancel: nothing goes to the addon.
    const mark = await wireMark(page);
    await openFolderDialog();
    await tid(page, 'ws-dlg-cancel').click();
    await expect(dialogOpen(page)).toHaveCount(0);
    const calls = (await sentSince(page, mark)).filter((f) => f.ui?.tag === 0x0130 || f.ui?.tag === 0x0132);
    expect(calls, 'opening a dialog asked the addon').toEqual([]);

    // A refused name stays in the dialog, the corrected one goes through.
    const name = `Folder ${tag()}`;
    await openFolderDialog();
    await input.fill('   ');
    await submit.click();
    await expect(tid(page, 'ws-dlg-error')).toContainText(await text(page, 'notes.errors.folder_name_empty'));
    await input.fill(name);
    await submit.click();
    await expect(dialogOpen(page)).toHaveCount(0, { timeout: 10_000 });
    await expect.poll(() => foldersNamed(name)).toBe(1);

    // The node ran the mutation, its answer was lost with the connection: the
    // user is told the result is not known, and the panel that comes back
    // shows the folder - created once.
    const unsure = `${name} niepewny`;
    await openFolderDialog();
    await input.fill(unsure);
    link.stall('in');
    await submit.click();
    await expect.poll(() => foldersNamed(unsure), { timeout: 10_000 }).toBe(1);
    link.cut();
    await expect(toast(page, await hostText(page, 'client_uncertain'))).toBeVisible({ timeout: 20_000 });
    link.restore();
    await expect(tid(page, 'ws-folder-tree')).toContainText(unsure, { timeout: 60_000 });
    await expect(dialogOpen(page), 'a dialog of the old panel stayed open').toHaveCount(0);
    expect(foldersNamed(unsure), 'the mutation ran twice').toBe(1);

    // The connection goes while the user types in a dialog: nothing is sent,
    // and after it is back the same dialog does its work.
    const later = `${name} pozniej`;
    await clientReady(page);
    await openFolderDialog();
    await input.fill(later);
    link.cut();
    await expect(page.locator('.conn-bar')).toBeVisible({ timeout: 30_000 });
    link.restore();
    await expect(page.locator('.conn-bar')).toBeHidden({ timeout: 60_000 });
    await expect(dialogOpen(page), 'a dialog without its module stayed open').toHaveCount(0, { timeout: 20_000 });
    expect(foldersNamed(later)).toBe(0);
    await expect(async () => openFolderDialog()).toPass({ timeout: 20_000 });
    await input.fill(later);
    await submit.click();
    await expect(dialogOpen(page)).toHaveCount(0, { timeout: 10_000 });
    await expect.poll(() => foldersNamed(later)).toBe(1);
    expect(unexpected(errors), diagnostics(errors, node.proc)).toEqual([]);
  });

  test('a note is moved in an account with as many folders as the collection holds', async ({ page }) => {
    test.setTimeout(120_000);
    const { errors } = await open(page, { user: { username: ARCHIVIST.username, password: ARCHIVIST.password } });
    const id = await newNote(page, `Przenoszona ${tag()}`, 'Trafi do folderu spoza widoku listy.');
    await waitSaved(page);
    await clientReady(page);
    const menu = tid(page, 'ws-meta-menu');
    await menu.locator('tf-button').first().click();
    await menu.locator('tf-menu-item[action="move"]').click();
    await expect(dialogOpen(page)).toHaveCount(1);
    const rows = page.locator('[data-testid="ws-dlg-folders"] .tf-list-item');
    await expect(rows.first()).toBeVisible();
    await tid(page, 'ws-dlg-filter').locator('input').fill('Klient 1507');
    await expect(rows).toHaveCount(1);
    await rows.first().click();
    await expect(tid(page, 'ws-dlg-target')).toContainText('Klient 1500 umowy / Klient 1507 umowy');
    await tid(page, 'ws-dlg-submit').click();
    await expect(dialogOpen(page)).toHaveCount(0, { timeout: 10_000 });
    await expect.poll(() => sqlite(db, `SELECT folder_id FROM notes WHERE id = ${q(id)};`, { json: true })[0]?.folder_id).toBe(folderId(1507));
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('a note the browser does not list opens by a link and is edited', async ({ page }) => {
    test.setTimeout(120_000);
    const { errors } = await open(page, { user: { username: ARCHIVIST.username, password: ARCHIVIST.password } });
    // The oldest note nobody pinned is the first one the cap leaves out.
    const old = syntheticNoteId('e', 1);
    const { title } = noteView(db, old);
    const filter = tid(page, 'ws-filter').locator('input');
    await filter.fill(title);
    await expect.poll(async () => (await listView(page)).rowcount).toBeLessThan(NOTES_CAP / 2);
    await expect(listRow(page, old), 'the cap no longer leaves this note out').toHaveCount(0);
    await filter.fill('');
    await newNote(page, `Odsylacz ${tag()}`, `Patrz [[${title}]] dalej`);
    await waitSaved(page);
    const card = page.locator(`${SHELL} [data-testid="ws-ctx-out"] [data-testid="ws-out-card"]`).first();
    await expect(card).toContainText(title, { timeout: 20_000 });
    await card.click();
    await expect.poll(async () => (await tabsView(page)).active, { timeout: 20_000 }).toBe(old);
    await page.waitForFunction(({ sel, id }) => {
      const el = document.querySelector(sel);
      return el?.entry?.docId === id && el.entry.editable && !!el.view;
    }, { sel: EDITOR, id: old }, { timeout: 20_000 });
    await contentBox(page).click();
    await page.keyboard.press(DOC_END);
    await page.keyboard.type(' dopisane');
    await expect.poll(() => stored(old), { timeout: 20_000 }).toContain(' dopisane');
    expect(errors, diagnostics(errors, node.proc)).toEqual([]);
  });

  test('a page that cannot run the module reads and writes notes and says what is missing', async ({ page }) => {
    test.setTimeout(180_000);
    // As a browser that refuses to compile WebAssembly of an addon: the
    // dashboard's own modules are left alone.
    await page.addInitScript(() => {
      const compile = WebAssembly.compile.bind(WebAssembly);
      WebAssembly.compile = async (bytes) => {
        const module = await compile(bytes);
        if (WebAssembly.Module.imports(module).some((i) => i.module === 'tentaflow_client')) throw new WebAssembly.CompileError('refused by the test');
        return module;
      };
    });
    await open(page);
    const title = `Bez modulu ${tag()}`;
    const id = await newNote(page, title, 'Zapisane bez kodu klienta.');
    await waitSaved(page);
    await expect.poll(() => stored(id).trim(), { timeout: 20_000 }).toBe('Zapisane bez kodu klienta.');
    await expect(listRow(page, id)).toBeVisible({ timeout: 10_000 });
    await tid(page, 'ws-folder-new').click();
    await expect(toast(page, await hostText(page, 'client_unavailable'))).toBeVisible({ timeout: 5_000 });
    await expect(dialogOpen(page)).toHaveCount(0);
  });
});
