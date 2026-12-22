// =============================================================================
// File: tests/e2e/notes-folders-trash.spec.js
// Description: Notes N3 folders, tags and trash (plan
//              docs/robocze/notatki-n3/plan-n3.md, C.3, C.4 and C.5): a folder tree
//              built, renamed and moved from the sidebar menu with the move
//              target list refusing the folder's own subtree, a note filed by
//              the context panel, a folder deleted to the trash by a job; tags
//              from #tag in the body and from the tag field, the local tag
//              filter, an unused tag disappearing, a tag renamed by a job whose
//              progress the panel shows and that rewrites `#tag` in every
//              body (through Core's room write, read from `note_view`); the
//              trash with
//              notes deleted BEFORE N3 (the addon database is rebuilt to
//              migrations 001-005, pre-N3 rows inserted, then 006 run), their
//              restore and purge, a move to the trash asking first, and an
//              emptied trash.
// Example: npx playwright test --project=notes-folders-trash
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, homeForPort, waitForServer, binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const { TAG, installWireTap, wireMark, sentSince, recvSince, uiPayloads, wireForget } = require('./helpers/n2-panel');
const {
  folderNode, folderMenu, newRootFolder, selectFolder, expandFolder, dialogText,
  SHELL, WWW_DIR, NOTES_PERMISSIONS, setTitle, waitSaved, trashOpenNote, ctxTab, text, tid, titleBox, contentBox, listRow, openNotes, listView, tabsView,
  editorView, stopNode, addonDb, sqlite, q, userId, seedNotes, rebuildBeforeN3, waitIndexed,
} = require('./helpers/notes-workspace');

const BASE_PORT = 18871;
// Migration 006: the 30 days of a note deleted before N3 count from the N3
// rollout (2026-12-10), not from its old deletion.
const N3_TRASH_FLOOR = 1796860800;
const TAGGED = 300;

let PORT;
let DB;
let proc;
let addonId;
let migration;

const PRE_DELETED = [0, 1, 2].map((i) => ({ id: `note_pre_del_${i}`, title: `Usunieta przed N3 ${i}`, deleted: 1767225600 + i * 86400 }));
const PRE_LIVE = [0, 1].map((i) => ({ id: `note_pre_live_${i}`, title: `Zywa przed N3 ${i}` }));

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(300_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  DB = `/tmp/e2e-notes-folders-trash-${PORT}.db`;
  proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, { packageId: 'notes', displayName: 'Notatki foldery E2E', permissions: NOTES_PERMISSIONS });
  await page.close();
  await stopNode(proc);

  const owner = userId(DB, 'admin');
  const db = addonDb(PORT, addonId);
  const base = 1767000000;
  migration = rebuildBeforeN3(db, [
    ...PRE_DELETED.map((n, i) => ({ ...n, owner, content: `Tresc ${n.title}.`, created: base + i, updated: base + i })),
    ...PRE_LIVE.map((n, i) => ({ ...n, owner, content: `Tresc ${n.title}.`, created: base + 10 + i, updated: base + 10 + i })),
  ]);
  // Notes carrying one tag, for the rename job.
  const tagged = [];
  for (let i = 0; i < TAGGED; i += 1) {
    tagged.push({
      id: `note_tag_${String(i).padStart(4, '0')}`, owner, title: `Raport tygodniowy ${i}`, content: `Tydzien ${i}. #raport`,
      created: 1790000000 + i, updated: 1790000000 + i, tags: ['raport'],
    });
  }
  seedNotes(db, tagged);

  proc = startBinary({ port: PORT, home: homeForPort(PORT), db: DB, keepDb: true, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT);
  await waitIndexed(db);
});

test.afterAll(() => stopNode(proc));

// ----- sidebar driving ----------------------------------------------------------

const confirmModal = (page) => page.locator('tf-modal[data-sdk-confirm]');
const dlg = (page, id) => page.locator(`[data-testid="${id}"]`).first();

async function menu(page, menuId, item) {
  await tid(page, menuId).locator('tf-button').first().click();
  const entry = tid(page, menuId).locator(`tf-menu-item[action="${item}"]`);
  await expect(entry).toBeVisible();
  await entry.click();
}

// A chip of the tag cloud by its exact name; its count is a text of its own.
const tagRow = (page, name) => tid(page, 'ws-tag-list').locator('[data-testid="ws-tag-row"]').filter({
  has: page.locator('[data-testid="ws-tag-row-text"]', { hasText: new RegExp(`^${name}$`) }),
});
const tagCount = (page, name) => tagRow(page, name).locator('[data-testid="ws-tag-row-count"]');

// Live folders; a deleted folder stays as a row in the trash (D7: restorable).
const folderRows = (db) => sqlite(db, 'SELECT id, name, parent_id FROM folders WHERE deleted_at IS NULL ORDER BY name;', { json: true });
const byName = (rows, name) => rows.find((r) => r.name === name);

// Ids of the notes the list shows: all of them for a short list (the
// virtual list renders more rows than these tests hold).
async function listedKeys(page) {
  const v = await listView(page);
  expect(v.rows.length, 'the list renders fewer rows than it counts').toBe(v.rowcount);
  return v.rows.map((r) => r.key).sort();
}

// Views are rows of the `ws-views-nav` sidebar, keyed by view name.
async function view(page, id) {
  await tid(page, 'ws-views-nav').locator(`[data-item-id="${id.replace('ws-view-', '')}"]`).click();
}

async function createNote(page, title) {
  await tid(page, 'ws-new-note').click();
  await expect.poll(async () => (await editorView(page)).title).toBe('');
  const id = (await tabsView(page)).active;
  await setTitle(page, title);
  await waitSaved(page);
  await expect(listRow(page, id)).toBeVisible({ timeout: 10_000 });
  return id;
}

async function openFromList(page, id) {
  await listRow(page, id).click();
  await expect.poll(async () => (await tabsView(page)).active).toBe(id);
  await expect(titleBox(page)).toBeVisible();
}

// ----- tests --------------------------------------------------------------------

test.describe('Notes N3 folders, tags and trash', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('notes deleted before N3 are in the trash; restore, purge, trash with confirmation, empty trash', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    const db = addonDb(PORT, addonId);
    const stored = sqlite(db, `SELECT id, deleted_at FROM notes WHERE id LIKE 'note_pre_%' ORDER BY id;`, { json: true });
    console.log(`[notes-folders-trash] migration ${JSON.stringify({ ...migration, stored })}`);
    for (const n of PRE_DELETED) {
      expect(stored.find((r) => r.id === n.id)?.deleted_at, `${n.id} lost its trash floor`).toBe(N3_TRASH_FLOOR);
    }
    for (const n of PRE_LIVE) expect(stored.find((r) => r.id === n.id)?.deleted_at).toBeNull();

    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    await view(page, 'ws-view-all');
    await expect.poll(async () => (await listView(page)).rowcount).toBe(TAGGED + PRE_LIVE.length);
    await view(page, 'ws-view-trash');
    await expect(tid(page, 'ws-trash-bar')).toBeVisible();
    await expect.poll(() => listedKeys(page)).toEqual(PRE_DELETED.map((n) => n.id).sort());

    // Restore: the note leaves the trash and is back among all notes.
    await openFromList(page, PRE_DELETED[0].id);
    await expect(tid(page, 'ws-ed-trashed')).toBeVisible();
    await tid(page, 'ws-ed-restore').click();
    await expect(listRow(page, PRE_DELETED[0].id)).toHaveCount(0);
    expect(sqlite(db, `SELECT deleted_at FROM notes WHERE id = ${q(PRE_DELETED[0].id)};`, { json: true })[0].deleted_at).toBeNull();

    // Purge asks first; cancel keeps the note, confirm removes it for good.
    await openFromList(page, PRE_DELETED[1].id);
    await tid(page, 'ws-ed-purge').click();
    await expect(confirmModal(page)).toHaveCount(1);
    await confirmModal(page).locator('tf-button[data-action="cancel"]').click();
    await expect(confirmModal(page)).toHaveCount(0);
    expect(sqlite(db, `SELECT purged_at FROM notes WHERE id = ${q(PRE_DELETED[1].id)};`, { json: true })).toEqual([{ purged_at: null }]);
    await tid(page, 'ws-ed-purge').click();
    await confirmModal(page).locator('tf-button[data-action="confirm"]').click();
    await expect(listRow(page, PRE_DELETED[1].id)).toHaveCount(0);
    // A purge leaves a tombstone (it must win over late replicated writes):
    // no text, no properties, purged_at set.
    expect(sqlite(db, `SELECT title, content, props_json, purged_at IS NOT NULL AS purged FROM notes WHERE id = ${q(PRE_DELETED[1].id)};`, { json: true }))
      .toEqual([{ title: '', content: '', props_json: '{}', purged: 1 }]);

    // Moving a note to the trash asks for confirmation (plan C.5).
    // Among 300 newer notes it is found through the list filter.
    await view(page, 'ws-view-all');
    const filter = page.locator(`${SHELL} [data-testid="ws-filter"] input`);
    // Two independent virtual lists used to lose the scroll position on a
    // layout switch and apply every filter change twice, even while hidden.
    await filter.fill('Raport tygodniowy');
    const list = tid(page, 'ws-note-list');
    await expect(list).toHaveAttribute('aria-rowcount', String(TAGGED));
    const viewport = await list.locator('.tf-list').elementHandle();
    await viewport.evaluate(el => { el.scrollTop = 1200; });
    for (const direction of ['row', 'column']) {
      await tid(page, 'ws-side-layout').click();
      await expect(tid(page, 'ws-sidebar')).toHaveCSS('flex-direction', direction);
      await expect(list).toBeVisible();
      await expect(filter).toHaveValue('Raport tygodniowy');
      expect(await viewport.evaluate(el => el.isConnected && el.scrollTop)).toBe(1200);
    }
    await filter.fill(PRE_LIVE[0].title);
    await openFromList(page, PRE_LIVE[0].id);
    await filter.fill('');
    await (await trashOpenNote(page)).click();
    await expect(listRow(page, PRE_LIVE[0].id)).toHaveCount(0);
    await view(page, 'ws-view-trash');
    await expect.poll(() => listedKeys(page)).toEqual([PRE_DELETED[2].id, PRE_LIVE[0].id].sort());

    // Empty trash: a confirmed job; no text of the trash stays in the database.
    await tid(page, 'ws-empty-trash').click();
    await expect(confirmModal(page)).toHaveCount(1);
    await confirmModal(page).locator('tf-button[data-action="confirm"]').click();
    await expect.poll(async () => (await listView(page)).rowcount, { timeout: 30_000 }).toBe(0);
    await expect.poll(() => sqlite(db, "SELECT count(*) AS n FROM notes WHERE deleted_at IS NOT NULL AND (purged_at IS NULL OR title <> '' OR content <> '');", { json: true })[0].n).toBe(0);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  test('folder tree: create, nest, rename, move without cycles, file a note, delete to the trash', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    const db = addonDb(PORT, addonId);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    const tag = Date.now().toString(36);
    const top = `Projekty ${tag}`;
    const mid = `Klient ${tag}`;
    const low = `Umowy ${tag}`;
    const other = `Archiwum ${tag}`;

    await newRootFolder(page);
    await dialogText(page, top);
    await expect(folderNode(page, top)).toHaveCount(1);
    await newRootFolder(page);
    await dialogText(page, other);
    const sibling = await folderNode(page, other).locator(':scope > .tf-tree__row').elementHandle();
    await folderMenu(page, top, 'new_child');
    await dialogText(page, mid);
    await expandFolder(page, top);
    await folderMenu(page, mid, 'new_child');
    await dialogText(page, low);
    await expandFolder(page, mid);
    await expect(folderNode(page, low)).toHaveAttribute('data-depth', '2');
    let rows = folderRows(db);
    expect(byName(rows, mid).parent_id).toBe(byName(rows, top).id);
    expect(byName(rows, low).parent_id).toBe(byName(rows, mid).id);

    // An empty name is refused inside the dialog.
    await folderMenu(page, low, 'rename');
    await dlg(page, 'ws-dlg-input').locator('input').fill('   ');
    await dlg(page, 'ws-dlg-submit').click();
    await expect(dlg(page, 'ws-dlg-error')).toBeVisible();
    await expect(dlg(page, 'ws-dialog-modal'), 'a refused name closed the dialog').toHaveAttribute('open');
    await expect(dlg(page, 'ws-dlg-error')).toContainText(await text(page, 'notes.errors.folder_name_empty'));
    const renamed = `Umowy 2026 ${tag}`;
    await dlg(page, 'ws-dlg-input').locator('input').fill(renamed);
    // Let the preceding inserts reach all tabs before isolating the leaf rename.
    await waitIndexed(db);
    await wireForget(page);
    const leafChange = await wireMark(page);
    await dlg(page, 'ws-dlg-submit').click();
    await expect(dlg(page, 'ws-dialog-modal')).not.toHaveAttribute('open');
    await expect(folderNode(page, renamed)).toHaveCount(1);
    await expect.poll(async () => {
      const received = uiPayloads(await recvSince(page, leafChange));
      const deltas = received.filter((p) => p.tag === TAG.COLLECTION_DELTA && p.collectionId === 'folders');
      return deltas.length > 0 && deltas.every((p) => !p.reset && p.upserts === 1
        && p.upsertIds[0] === byName(rows, low).id && !p.removes);
    }, { message: 'A leaf rename must send only its folder, including on the acting tab' }).toBe(true);

    expect(await folderNode(page, other).locator(':scope > .tf-tree__row').evaluate(
      (row, original) => row === original, sibling,
    ), 'adding, expanding and renaming another branch replaced the sibling').toBe(true);
    await sibling.dispose();

    // Move: the folder itself and its subtree are no target.
    await folderMenu(page, top, 'move');
    const targets = dlg(page, 'ws-dlg-folders').locator('.tf-list-item');
    await expect(targets.filter({ hasText: other })).toBeVisible();
    for (const name of [top, mid, renamed]) await expect(targets.filter({ hasText: name }), `${name} offered as its own parent`).toHaveCount(0);
    await dlg(page, 'ws-dlg-cancel').click();
    await expect(dlg(page, 'ws-dialog-modal')).not.toHaveAttribute('open');
    // The deepest folder moves under another root folder.
    await folderMenu(page, renamed, 'move');
    await targets.filter({ hasText: other }).click();
    await expect(dlg(page, 'ws-dlg-target')).toHaveText(other);
    await dlg(page, 'ws-dlg-submit').click();
    await expect(dlg(page, 'ws-dialog-modal')).not.toHaveAttribute('open');
    rows = folderRows(db);
    expect(byName(rows, renamed).parent_id).toBe(byName(rows, other).id);

    // A new note made with the folder selected is filed there; another note
    // is moved in by the context panel; the folder view lists both.
    await selectFolder(page, mid);
    const inFolder = await createNote(page, `W folderze ${tag}`);
    await expect.poll(() => sqlite(db, `SELECT folder_id FROM notes WHERE id = ${q(inFolder)};`, { json: true })[0]?.folder_id)
      .toBe(byName(rows, mid).id);
    await view(page, 'ws-view-all');
    const moved = await createNote(page, `Przeniesiona ${tag}`);
    const mountedEditor = await contentBox(page).elementHandle();
    const target = folderNode(page, other).locator(':scope > .tf-tree__row');
    await listRow(page, moved).dragTo(target);
    await expect.poll(() => sqlite(db, `SELECT folder_id FROM notes WHERE id = ${q(moved)};`, { json: true })[0]?.folder_id)
      .toBe(byName(rows, other).id);
    await expect(target.locator('.tf-tree__count')).toHaveText('1');
    expect(await contentBox(page).evaluate((el, original) => el === original, mountedEditor)).toBe(true);
    await ctxTab(page, 'info');
    await tid(page, 'ws-ctx-folder-move').click();
    await targets.filter({ hasText: mid }).click();
    await expect(dlg(page, 'ws-dlg-target')).toHaveText(`${top} / ${mid}`);
    await dlg(page, 'ws-dlg-submit').click();
    await expect(dlg(page, 'ws-dialog-modal')).not.toHaveAttribute('open');
    await expect.poll(() => sqlite(db, `SELECT folder_id FROM notes WHERE id = ${q(moved)};`, { json: true })[0]?.folder_id)
      .toBe(byName(rows, mid).id);
    await expect(tid(page, 'ws-ctx-folder')).toHaveText(`${top} / ${mid}`);
    await selectFolder(page, mid);
    await expect.poll(() => listedKeys(page)).toEqual([inFolder, moved].sort());
    // The tree's count is the list's count.
    await expect(folderNode(page, mid).locator(':scope > .tf-tree__row > .tf-tree__count')).toHaveText('2');
    // A parent lists its whole subtree, so its count is its list's too.
    await selectFolder(page, top);
    await expect.poll(() => listedKeys(page)).toEqual([inFolder, moved].sort());
    await expect(folderNode(page, top).locator(':scope > .tf-tree__row > .tf-tree__count')).toHaveText('2');

    // Deleting the top folder (a job) takes its subtree and its notes to the trash.
    await folderMenu(page, top, 'delete');
    await expect(dlg(page, 'ws-dialog-modal')).toHaveAttribute('open');
    await dlg(page, 'ws-dlg-submit').click();
    await expect(folderNode(page, top)).toHaveCount(0, { timeout: 30_000 });
    await expect(folderNode(page, mid)).toHaveCount(0);
    await expect(folderNode(page, other)).toHaveCount(1);
    rows = folderRows(db);
    expect(rows.map((r) => r.name).sort()).toEqual([other, renamed].sort());
    // D7: the folder and its subfolder went to the trash with the notes.
    const trashedFolders = sqlite(db, 'SELECT name FROM folders WHERE deleted_at IS NOT NULL;', { json: true });
    expect(trashedFolders.map((r) => r.name).sort()).toEqual([top, mid].sort());
    const trashed = sqlite(db, `SELECT id FROM notes WHERE id IN (${q(inFolder)}, ${q(moved)}) AND deleted_at IS NOT NULL;`, { json: true });
    expect(trashed.map((r) => r.id).sort()).toEqual([inFolder, moved].sort());
    await view(page, 'ws-view-trash');
    await expect.poll(async () => (await listedKeys(page)).filter((k) => k === inFolder || k === moved)).toEqual([inFolder, moved].sort());
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  test('tags: #tag in the body and the tag field create tags, the tag filter is local, an unused tag disappears', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    const tag = Date.now().toString(36);
    const inBody = `pilne${tag}`;
    const explicit = `klient${tag}`;
    const a = await createNote(page, `Tag w tresci ${tag}`);
    // Typed key by key: the editor turns `#tag` and its space into a tag
    // (pasted text keeps a literal `#`).
    await contentBox(page).click();
    await page.keyboard.type(`Do zrobienia #${inBody} jutro.`, { delay: 10 });
    await waitSaved(page);
    await expect(tagCount(page, inBody), '#tag in the body made no tag').toHaveText(`1`, { timeout: 15_000 });
    const b = await createNote(page, `Tag jawny ${tag}`);
    await tid(page, 'ws-tag-add').click();
    const tagField = tid(page, 'ws-ctx-tags').locator('input');
    await expect(tagField).toBeFocused();
    const field = await tagField.elementHandle();
    const menu = await tid(page, 'ws-meta-menu').elementHandle();
    // A numeric label is refused. It used to poison every subsequent save.
    await tagField.fill('123');
    await tagField.press('Enter');
    await tagField.fill(explicit);
    await tagField.press('Enter');
    await expect(tagCount(page, explicit), 'the tag field made no tag').toHaveText(`1`, { timeout: 15_000 });
    // The first tag refresh used to replace the draft's panel, taking
    // focus away from the next tag and closing the note menu.
    await expect(page.locator('[data-component-id="ws-ctx-tags-ro"]')).toContainText(explicit);
    await expect(tid(page, 'ws-ctx-tags').locator('tf-chip[label="123"]')).toHaveCount(0);
    expect(await field.evaluate(el => el === document.activeElement)).toBe(true);
    expect(await menu.evaluate(el => el.isConnected)).toBe(true);
    // Leaving the tag field is its own (editor) event; only the filter clicks
    // below are measured.
    await tagField.blur();
    const chip = tid(page, 'ws-meta-tags').locator('[data-component-id="ws-meta-tag-0"]');
    await expect(chip).toContainText(explicit);
    const original = await chip.elementHandle();
    await openFromList(page, a);
    await expect(chip).toContainText(inBody);
    expect(await original.evaluate((el) => el.isConnected), 'changing the label replaced the tag control').toBe(true);
    await page.waitForTimeout(500);

    // Choosing a tag filters the list in the browser: no addon frame goes out.
    await wireForget(page);
    const mark = await wireMark(page);
    if (!await chip.isVisible()) await tid(page, 'ws-meta-tags').locator('.tf-collapse-chip').click();
    await chip.click();
    await expect.poll(() => listedKeys(page)).toEqual([a]);
    await tagRow(page, explicit).click();
    await expect.poll(() => listedKeys(page)).toEqual([b]);
    await page.waitForTimeout(500);
    const sent = (await sentSince(page, mark)).filter((f) => f.variant === 'UiChannelCbor');
    expect(sent.length, `the tag filter sent addon frames: ${JSON.stringify(sent.map((f) => ({ size: f.size, ui: f.ui })))}`).toBe(0);

    // The last note loses the tag: the tag is gone from the list of tags.
    await view(page, 'ws-view-all');
    await openFromList(page, b);
    await expect(tid(page, 'ws-ctx-tags').locator('tf-chip')).toHaveCount(1);
    await tagField.focus();
    await tagField.press('Backspace');
    await expect(tagRow(page, explicit), 'a tag without notes stayed').toHaveCount(0, { timeout: 15_000 });
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  test('tag rename runs as a job with progress and reaches every note of the tag', async ({ page }) => {
    test.setTimeout(240_000);
    const errors = collectConsoleErrors(page);
    const db = addonDb(PORT, addonId);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    await expect(tagCount(page, 'raport')).toHaveText(`${TAGGED}`);
    await tagRow(page, 'raport').click();
    await expect.poll(async () => (await listView(page)).rowcount).toBe(TAGGED);

    // Every text the progress line shows, in order.
    await page.evaluate((shell) => {
      window.__progress = [];
      const read = () => {
        const el = document.querySelector(`${shell} [data-testid="ws-job-progress"]`);
        const txt = el && el.getClientRects().length > 0 ? el.textContent.trim() : null;
        if (txt && window.__progress[window.__progress.length - 1] !== txt) window.__progress.push(txt);
      };
      new MutationObserver(read).observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
    }, SHELL);
    await menu(page, 'ws-tag-menu', 'rename');
    const t0 = Date.now();
    await dialogText(page, 'sprawozdanie');
    await expect(tagCount(page, 'sprawozdanie')).toHaveText(`${TAGGED}`, { timeout: 120_000 });
    const tookMs = Date.now() - t0;
    await expect(tagRow(page, 'raport')).toHaveCount(0);
    await expect(tid(page, 'ws-job-progress')).toBeHidden();
    const progress = await page.evaluate(() => window.__progress);
    const rows = sqlite(db, "SELECT count(*) AS n FROM notes WHERE id LIKE 'note_tag_%' AND props_json LIKE '%\"sprawozdanie\"%' AND props_json NOT LIKE '%\"raport\"%';", { json: true });
    console.log(`[notes-folders-trash] tag-rename ${JSON.stringify({ took_ms: tookMs, progress })}`);
    expect(rows[0].n).toBe(TAGGED);
    // The rename rewrites the #tag in every body: the room write reaches the
    // materialized text of all of them.
    await expect.poll(() => sqlite(db, "SELECT count(*) AS n FROM note_view WHERE note_id LIKE 'note_tag_%' AND content LIKE '%#sprawozdanie%' AND content NOT LIKE '%#raport%';", { json: true })[0].n, {
      timeout: 120_000, message: 'the bodies still carry #raport',
    }).toBe(TAGGED);
    const shape = await text(page, 'notes.jobs.progress', { done: '\u0000', total: TAGGED });
    const [head, tail] = shape.split('\u0000');
    const steps = progress.filter((p) => p.startsWith(head) && p.endsWith(tail));
    expect(steps.length, `no "${shape}" progress shown: ${JSON.stringify(progress)}`).toBeGreaterThan(0);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });
});
