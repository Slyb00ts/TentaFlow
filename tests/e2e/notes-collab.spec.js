// =============================================================================
// File: tests/e2e/notes-collab.spec.js
// Description: Notes N4 co-editing on one node, driven as users in separate
//              browser contexts (plan docs/robocze/notatki-n4/plan-n4.md, C.2
//              and "Kolejność" item 6):
//              - C.2: A and B type 200 characters each at once into one
//                paragraph and converge; B sees A's keystroke within 200 ms
//                (p95); A's cursor and name show at B; undo at A takes back
//                only A's text; B's connection drops with an edit Core never
//                got: the note is read-only until the connection is back,
//                then the edit is sent and both sides merge; a reader
//                cannot write; a share revoked while B has the note open
//                takes the text off B's screen;
//              - two panes: copying between documents, independent presence,
//                transfer of a live handle and a revoke beside an active caret;
//              - version history: the owner marks, compares and restores a
//                version; a reader has no "Historia" tab and the room refuses
//                its history requests;
//              - the node goes away (N09): the thin top bar says so without
//                covering the app, the note is read-only meanwhile, and after
//                the restart the last words typed before it are saved and
//                typing works again;
//              B's connection loss goes through Playwright's WebSocket route,
//              which forwards every frame to the real node until it is cut.
// Example: npx playwright test --project=notes-collab --project=notes-collab-webkit --workers=1
// =============================================================================

const { test, expect } = require('@playwright/test');
const { binaryExists, waitForServer } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, EDITOR, contentBox, openNotes, saveState, waitSaved, writeMarkdown,
  noteView, sqlite, q, userId, stopNode, freshNotesNode, addonDb, stats, cuttableLink,
  newNote, share, unshare, editRecipient, editorReady, openShared, bodyText, caretAtEnd, peerLatency,
  tid, listRow, trashOpenNote, pasteImage, pngBytes, noteTiming, tabsView, DOC_END,
} = require('./helpers/notes-workspace');

const PORT = 18995;
const USER_B = { username: 'wspolb', password: 'Wspol-B-pass-w0rd-1', displayName: 'Beata Wspolna' };
const USER_C = { username: 'czytc', password: 'Czyt-C-pass-w0rd-1', displayName: 'Cezary Czytelnik' };
const COAUTHORS = [
  USER_B, USER_C,
  { username: 'piszed', password: 'Pisze-D-pass-w0rd-1', displayName: 'Dorota Nowak' },
  { username: 'piszee', password: 'Pisze-E-pass-w0rd-1', displayName: 'Emil Kowal' },
];
// Plan C.2: a change of the other person visible within 200 ms (p95).
const PEER_P95_MS = 200;
const TYPED = 200;

let node;
let proc;
let db;

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(240_000);
  node = await freshNotesNode(browser, { port: PORT, label: 'notes-collab', users: COAUTHORS });
  proc = node.proc;
  db = addonDb(PORT, node.addonId);
});

test.afterAll(async () => {
  await stopNode(proc);
});

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

// ----- users and their pages ------------------------------------------------------

// A signed-in page of `user` (null = admin) with Notes open; `cuttable` puts
// its connection behind `cuttableLink`.
async function userPage(browser, user, { cuttable = false } = {}) {
  const context = await browser.newContext({ ignoreHTTPSErrors: true, locale: 'pl-PL', viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const errors = collectConsoleErrors(page);
  const link = cuttable ? await cuttableLink(page) : null;
  await loginAsAdmin(page, user ? { port: PORT, username: user.username, password: user.password } : { port: PORT });
  await openNotes(page, node.addonId);
  return { context, page, errors, link };
}

// A text of the editor itself, in the page's language.
const uiText = (page, key) => page.evaluate(async (k) => (await import('/js/i18n.js')).I18n.t(`sdk_runtime.${k}`), key);
const noticeOf = (page) => page.locator(`${EDITOR} .tf-rich-editor__notice`);
const editable = (page) => page.evaluate((sel) => document.querySelector(`${sel} .tf-rich-editor__content`)?.getAttribute('contenteditable'), EDITOR);

// ----- tests -------------------------------------------------------------------------

test.describe('Notes N4 co-editing', () => {
  test('C.2 two people in one paragraph: convergence, peer latency, cursor, own undo, offline merge, reader, revoke', async ({ browser }) => {
    test.setTimeout(420_000);
    const A = await userPage(browser, null);
    const B = await userPage(browser, USER_B, { cuttable: true });
    const C = await userPage(browser, USER_C);
    const id = await newNote(A.page, `Wspolna notatka ${Date.now().toString(36)}`);
    await editorReady(A.page, id);
    await A.page.keyboard.type('Start:');
    await waitSaved(A.page);
    await share(A.page, USER_B, 'write');
    await share(A.page, USER_C, 'read');
    await openShared(B.page, id);
    await openShared(C.page, id);
    await expect.poll(() => bodyText(B.page)).toBe('Start:');

    // A's cursor and display name at B (presence).
    await caretAtEnd(A.page);
    await A.page.keyboard.type(' ');
    const cursor = B.page.locator(`${EDITOR} .ProseMirror-yjs-cursor`);
    await expect(cursor.first(), 'A\'s cursor is not shown at B').toBeVisible({ timeout: 10_000 });
    const cursorLabel = await cursor.first().textContent();

    // 200 characters each, at the same time, into the same paragraph.
    await caretAtEnd(B.page);
    const aText = 'a'.repeat(TYPED);
    const bText = 'b'.repeat(TYPED);
    await Promise.all([A.page.keyboard.type(aText, { delay: 5 }), B.page.keyboard.type(bText, { delay: 5 })]);
    await Promise.all([waitSaved(A.page), waitSaved(B.page)]);
    await expect.poll(async () => (await bodyText(A.page)) === (await bodyText(B.page)), { timeout: 15_000, message: 'A and B did not converge' }).toBe(true);
    const merged = await bodyText(A.page);
    expect(merged.match(/a/g)?.length, 'A\'s characters lost in the merge').toBe(TYPED + 1);
    expect(merged.match(/b/g)?.length, 'B\'s characters lost in the merge').toBe(TYPED);
    expect(await A.page.evaluate((sel) => document.querySelector(`${sel} .tf-rich-editor__content`).children.length, EDITOR)).toBe(1);

    const peer = await peerLatency(A.page, B.page);
    const peerStats = stats(peer);

    // Undo at A takes back A's words only.
    await waitSaved(A.page);
    await caretAtEnd(A.page);
    await A.page.keyboard.type(' slowoA');
    await A.page.waitForTimeout(700);
    await caretAtEnd(B.page);
    await B.page.keyboard.type(' slowoB');
    await expect.poll(() => bodyText(A.page)).toContain('slowoB');
    await contentBox(A.page).click();
    await A.page.keyboard.press('ControlOrMeta+z');
    await expect.poll(() => bodyText(B.page), { message: 'undo at A did not reach B' }).not.toContain('slowoA');
    expect(await bodyText(B.page), 'undo at A removed B\'s text').toContain('slowoB');
    expect(await bodyText(A.page)).toContain('slowoB');

    // B types while the network is already gone, then the connection drops:
    // the words wait in the tab, the note is read-only until it is back, and
    // then both texts meet on both sides.
    await waitSaved(B.page);
    await caretAtEnd(B.page);
    B.link.stall('out');
    await B.page.keyboard.type(' bezsieci');
    await expect.poll(() => saveState(B.page)).toBe('saving');
    B.link.cut();
    await expect.poll(() => saveState(B.page), { timeout: 20_000, message: 'B does not say offline' }).toBe('offline');
    await expect.poll(() => editable(B.page), { message: 'B edits a note without a connection' }).toBe('false');
    await expect(noticeOf(B.page)).toContainText(await uiText(B.page, 'rich_editor_updating'));
    expect(await bodyText(B.page), 'the unsaved words left B\'s screen').toContain('bezsieci');
    const offlineText = await B.page.locator(`${EDITOR} .tf-rich-editor__save-state`).textContent();
    await caretAtEnd(A.page);
    await A.page.keyboard.type(' wtrakcie');
    await waitSaved(A.page);
    expect(await bodyText(A.page), 'B\'s unsent text reached A while B was cut off').not.toContain('bezsieci');
    B.link.restore();
    await expect.poll(() => saveState(B.page), { timeout: 60_000, message: 'B never saved after reconnecting' }).toBe('saved');
    await expect.poll(() => bodyText(A.page), { timeout: 15_000 }).toContain('bezsieci');
    await expect.poll(() => bodyText(B.page), { timeout: 15_000 }).toContain('wtrakcie');
    expect(await bodyText(A.page)).toBe(await bodyText(B.page));
    await expect.poll(() => noteView(db, id)?.content ?? '', { timeout: 20_000 }).toContain('bezsieci');

    // The reader sees the text and cannot write.
    await expect.poll(() => bodyText(C.page)).toBe(await bodyText(A.page));
    expect(await editable(C.page), 'the reader\'s editor is editable').toBe('false');
    const readerBefore = await bodyText(C.page);
    await contentBox(C.page).click();
    await C.page.keyboard.type('czytelnik pisze');
    await C.page.waitForTimeout(1500);
    expect(await bodyText(A.page), 'the reader\'s keystrokes reached the note').toBe(readerBefore);

    console.log(`[notes-collab] ${JSON.stringify({ peer_ms: { ...peerStats, samples: peer.map((v) => Math.round(v)) }, cursor_label: cursorLabel, offline_text: offlineText })}`);

    // A revokes B while B has the note open: B's editing ends.
    await unshare(A.page, USER_B);
    const bId = userId(node.db, USER_B.username);
    // A share is a last-writer-wins row: a revoke leaves it as a tombstone.
    await expect.poll(() => sqlite(db, `SELECT count(*) AS n FROM note_shares WHERE note_id = ${q(id)} AND subject_id = ${q(bId)} AND revoked = 0;`, { json: true })[0].n,
      { timeout: 10_000, message: 'B\'s share is still live after the revoke' }).toBe(0);
    await expect.poll(() => editable(B.page), { timeout: 20_000, message: 'B can still edit after the revoke' }).not.toBe('true');
    await expect.poll(async () => (await bodyText(B.page)) ?? '', { message: 'the revoked note stayed on B\'s screen' }).not.toContain('bezsieci');
    const afterRevoke = await bodyText(A.page);
    if (await contentBox(B.page).isVisible()) {
      await contentBox(B.page).click().catch(() => {});
      await B.page.keyboard.type('po odebraniu');
    }
    await B.page.waitForTimeout(1500);
    expect(await bodyText(A.page), 'B wrote after the revoke').toBe(afterRevoke);

    expect(cursorLabel ?? '', 'the cursor does not carry A\'s name').toMatch(/\S/);
    expect(peerStats.p95, 'B sees A\'s keystroke later than the budget').toBeLessThan(PEER_P95_MS);
    for (const u of [A, B, C]) {
      expect(u.errors, diagnostics(u.errors, proc)).toEqual([]);
      await u.context.close();
    }
  });

  test('five writers converge when one joins while the others are editing the same paragraph', async ({ browser }) => {
    test.setTimeout(240_000);
    const clients = await Promise.all([null, ...COAUTHORS].map((u) => userPage(browser, u)));
    try {
      const pages = clients.map(({ page }) => page);
      const owner = pages[0];
      const id = await newNote(owner, `Konsultacje ${Date.now().toString(36)}`);
      await editorReady(owner, id);
      await owner.keyboard.type('5:');
      await waitSaved(owner);
      await tid(owner, 'btn-share-open').click();
      for (const user of COAUTHORS) await editRecipient(owner, user, 'write');
      await tid(owner, 'share-save').click();
      await expect(tid(owner, 'share-modal')).not.toHaveAttribute('open', { timeout: 15_000 });
      await Promise.all(pages.slice(1, 4).map(page => openShared(page, id)));
      const type = (page, i) => page.keyboard.type('ABCDE'[i].repeat(40), { delay: 10 });
      const first = pages.slice(0, 4);
      await Promise.all(first.map(caretAtEnd));
      await Promise.all([openShared(pages[4], id), ...first.map(type)]);
      await Promise.all(pages.map(caretAtEnd));
      await Promise.all(pages.map(type));
      await Promise.all(pages.map(page => waitSaved(page)));
      await expect.poll(async () => {
        const texts = await Promise.all(pages.map(bodyText));
        return new Set([...texts, noteView(db, id)?.content?.trim()]).size;
      }, { timeout: 30_000, message: 'the five editors and stored markdown did not converge' }).toBe(1);
      const merged = await bodyText(owner);
      expect([...merged].sort().join('')).toBe('5:' + [...'ABCDE'].map(c => c.repeat(c === 'E' ? 40 : 80)).join(''));
      for (const { errors } of clients) expect(errors, diagnostics(errors, node.proc)).toEqual([]);
    } finally {
      await Promise.all(clients.map(({ context }) => context.close()));
    }
  });

  test('split notes preserve both rooms, focus and clipboard routing through a peer edit and revocation', async ({ browser }) => {
    test.setTimeout(180_000);
    const A = await userPage(browser, null);
    const B = await userPage(browser, USER_B);
    try {
      const shared = await newNote(A.page, 'Dwie karty');
      await A.page.keyboard.type('Shared text');
      await waitSaved(A.page);
      await share(A.page, USER_B, 'write');
      const p = B.page;
      const own = await newNote(p, 'Osobista');
      await p.keyboard.type('From left');
      await waitSaved(p);
      const left = tid(p, 'note-editor');
      const right = tid(p, 'note-editor-right');
      const body = (editor) => editor.locator('.tf-rich-editor__content');
      const room = (editor) => editor.evaluate((el) => el.entry?.handle);
      const original = await body(left).elementHandle();
      const firstHandle = await room(left);
      await tid(p, 'ws-split-note').click();
      await expect(tid(p, 'ws-ed-empty-right')).toBeVisible();
      await listRow(p, shared).click();
      await expect(body(right)).toContainText('Shared text');
      await expect(right.locator('[data-testid="ws-meta"]')).toBeVisible();
      expect(await tabsView(p)).toMatchObject({ active: shared, keys: [own, shared] });
      const secondHandle = await room(right);
      expect(secondHandle).not.toBe(firstHandle);
      const peerView = await body(right).elementHandle();
      await body(left).click();
      await expect(left.locator('[data-testid="ws-meta"]')).toBeVisible();
      expect((await tabsView(p)).active).toBe(own);
      await p.keyboard.press('ControlOrMeta+a');
      // Exercise ProseMirror's actual copy and paste handlers without
      // reading or changing the machine's system clipboard.
      const clipboard = await body(left).evaluateHandle((el) => {
        const copy = new ClipboardEvent('copy', { clipboardData: new DataTransfer(), bubbles: true, cancelable: true });
        el.dispatchEvent(copy);
        return copy.clipboardData;
      });
      expect(await clipboard.evaluate((data) => data.getData('text/plain'))).toContain('From left');
      await body(right).click();
      await p.keyboard.press(DOC_END);
      await body(right).evaluate((el, clipboardData) => {
        const paste = new ClipboardEvent('paste', { clipboardData: new DataTransfer(), bubbles: true, cancelable: true });
        for (const type of clipboardData.types) paste.clipboardData.setData(type, clipboardData.getData(type));
        el.dispatchEvent(paste);
      }, clipboard);
      await clipboard.dispose();
      await expect.poll(() => bodyText(A.page)).toContain('From left');
      await caretAtEnd(A.page);
      await A.page.keyboard.type(' via peer');
      await expect(body(right)).toContainText('via peer');
      await expect(right.locator('.ProseMirror-yjs-cursor').first()).toBeVisible();
      expect(await bodyText(p)).toBe('From left');
      expect(await original.evaluate((el) => el.isConnected)).toBe(true);
      expect(await peerView.evaluate((el) => el.isConnected)).toBe(true);
      expect(await room(left)).toBe(firstHandle);
      expect(await room(right)).toBe(secondHandle);
      await p.setViewportSize({ width: 390, height: 844 });
      await expect(body(right)).toBeVisible();
      await expect(body(left)).toBeHidden();
      await expect(tid(p, 'ws-unsplit')).toBeHidden();
      await p.setViewportSize({ width: 1440, height: 900 });
      await tid(p, 'ws-unsplit').click();
      await editorReady(p, shared);
      await expect(right).toBeHidden();
      expect(await room(left)).toBe(secondHandle);

      await tid(p, 'ws-split-note').click();
      await expect(body(right)).toHaveText('From left');
      await body(right).click();
      await p.keyboard.press(DOC_END);
      await expect(right.locator('[data-testid="ws-meta"]')).toBeVisible();
      const live = await body(right).elementHandle();
      await unshare(A.page, USER_B);
      await expect(left).not.toContainText('Shared text', { timeout: 20_000 });
      await expect(left).not.toContainText('via peer');
      await expect(body(right)).toBeFocused();
      expect(await live.evaluate((el) => el.isConnected)).toBe(true);
      await p.keyboard.type(' still mine');
      await expect.poll(() => noteView(db, own)?.content ?? '').toContain('From left still mine');
      expect(await bodyText(A.page)).not.toContain('still mine');
      for (const u of [A, B]) expect(u.errors, diagnostics(u.errors, proc)).toEqual([]);
    } finally {
      await Promise.all([A.context.close(), B.context.close()]);
    }
  });

  test('history: a concurrent edit blocks stale restore, a fresh restore recovers attachments, purge erases versions', async ({ browser }) => {
    test.setTimeout(300_000);
    const A = await userPage(browser, null);
    const id = await newNote(A.page, `Historia ${Date.now().toString(36)}`);
    await editorReady(A.page, id);
    await A.page.keyboard.type('x');
    const v1 = ['Pierwsza wersja notatki.', '', '- punkt jeden', '- punkt dwa', ''].join('\n');
    await writeMarkdown(A.page, v1);
    await caretAtEnd(A.page);
    await pasteImage(A.page, pngBytes(80, 40), 'historia.png');
    const image = (page) => page.locator(`${EDITOR} .tf-rich-editor__content .tf-rich-editor__image-img`).first();
    await expect(image(A.page)).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
    await waitSaved(A.page);
    await expect.poll(() => noteView(db, id)?.content, { timeout: 20_000 }).toMatch(/att:[0-9a-f]{64}/);
    const v1Markdown = noteView(db, id).content;
    const v1Text = await bodyText(A.page);
    const historyTab = A.page.locator(`${SHELL} [data-testid="ws-ctx-tabs"]`).getByText('Historia', { exact: true });
    await historyTab.click();
    await expect(A.page.locator('.tf-doc-history').first()).toBeVisible({ timeout: 10_000 });
    const mark = async (name) => {
      await A.page.locator('.tf-doc-history__tools tf-button').first().click();
      const input = A.page.locator('tf-window tf-input input').last();
      await input.waitFor({ timeout: 5_000 });
      await input.fill(name);
      await A.page.keyboard.press('Enter');
      await expect.poll(async () => A.page.locator('.tf-doc-history__ver').filter({ hasText: name }).count(), { timeout: 15_000 }).toBe(1);
    };
    await mark('Pierwszy szkic');
    await writeMarkdown(A.page, ['Druga wersja notatki, poprawiona.', '', '- punkt jeden', '- punkt trzy', '', 'Nowy akapit.', ''].join('\n'));
    await mark('Po przeglądzie');
    await expect(image(A.page)).toHaveCount(0);
    await share(A.page, USER_B, 'write');
    const B = await userPage(browser, USER_B);
    await openShared(B.page, id);
    await expect.poll(() => bodyText(B.page)).toContain('Druga wersja notatki');
    await historyTab.click();
    const versions = await A.page.locator('.tf-doc-history__ver').allTextContents();

    // The attachment is now reachable only through history.
    const firstDraft = A.page.locator('.tf-doc-history__ver').filter({ hasText: 'Pierwszy szkic' });
    const retained = await firstDraft.elementHandle();
    const compared = await noteTiming(A.page, 'version-compare', { selector: '.tf-version-diff__row' });
    await firstDraft.click();
    await expect(A.page.locator('.tf-version-compare .tf-version-diff').first()).toBeVisible({ timeout: 20_000 });
    await compared();
    await expect(firstDraft).toHaveAttribute('aria-selected', 'true');
    expect(await retained.evaluate((el) => el.isConnected && el.parentNode.getAttribute('aria-activedescendant') === el.id),
      'choosing a version detached the selected timeline row').toBe(true);
    const summary = await A.page.locator('.tf-version-compare__sum').first().textContent();
    const diffRows = await A.page.evaluate(() => [...document.querySelectorAll('.tf-version-diff__row')].map((r) => r.dataset.type));
    await expect(A.page.locator('.tf-version-diff .tf-rich-editor__image-img').first())
      .toHaveAttribute('src', /^blob:/, { timeout: 20_000 });
    expect(diffRows.some((t) => t && t !== 'same'), `the comparison shows no change: ${JSON.stringify(diffRows)}`).toBe(true);
    const restore = A.page.locator('.tf-version-compare__bar tf-button[variant="primary"]').first();
    const confirm = A.page.locator('tf-window [data-action="confirm"]').last();
    const stale = await uiText(A.page, 'version_restore_stale');
    await restore.click();
    await expect(confirm).toBeVisible();
    // The confirmation names the snapshot A saw before B's edit. A delayed
    // click must leave that edit intact until A reviews the refreshed diff.
    const extra = 'DopisekWspoledytora';
    await caretAtEnd(B.page);
    await B.page.keyboard.insertText(extra);
    await waitSaved(B.page);
    await expect.poll(() => noteView(db, id)?.content, { timeout: 20_000 }).toContain(extra);
    await confirm.click();
    await expect(A.page.locator('.tf-toast-title').filter({ hasText: stale }).first()).toBeVisible({ timeout: 15_000 });
    await expect(A.page.locator('.tf-version-compare__page').first()).toContainText(extra);
    expect(noteView(db, id).content).toContain(extra);
    await restore.click();
    const restored = await noteTiming(A.page, 'version-restore', {
      selector: `${EDITOR} .tf-rich-editor__body .tf-rich-editor__image-img[src^="blob:"]`,
    });
    await confirm.click();
    for (const { page } of [A, B]) {
      await expect.poll(() => bodyText(page), { timeout: 20_000 }).toBe(v1Text);
      await expect(image(page)).toHaveAttribute('src', /^blob:/, { timeout: 20_000 });
      await expect.poll(() => image(page).evaluate((el) => el.naturalWidth)).toBe(80);
      await waitSaved(page);
    }
    await restored();
    await image(A.page).click();
    await expect(A.page.locator(`${EDITOR} .tf-rich-editor__image--selected .tf-rich-editor__image-badge`).first())
      .toContainText('80');
    await expect.poll(() => noteView(db, id)?.content, { timeout: 20_000 }).toBe(v1Markdown);
    await expect.poll(async () => A.page.locator('.tf-doc-history__ver').count(), { timeout: 15_000 }).toBeGreaterThan(versions.length);
    const versionId = await A.page.evaluate((sel) => document.querySelector(sel).entry.versions?.[0]?.id ?? null, EDITOR);
    expect(versionId, 'the owner\'s room listed no versions').toBeTruthy();

    // The reader: no Historia tab, no list, and the room refuses a mark and
    // a version read.
    await share(A.page, USER_C, 'read');
    const C = await userPage(browser, USER_C);
    await openShared(C.page, id);
    const readerTabs = C.page.locator(`${SHELL} [data-testid="ws-ctx-tabs"]`);
    await expect(readerTabs).toBeVisible({ timeout: 10_000 });
    await C.page.waitForFunction((sel) => {
      const entry = document.querySelector(sel)?.entry;
      return !!entry && entry.ready === true && entry.joined === true && entry.handle !== null;
    }, EDITOR, { timeout: 20_000 });
    const refused = await C.page.evaluate(async ({ sel, versionId }) => {
      const entry = document.querySelector(sel).entry;
      const { getVersion } = await import('/js/lib/collab/doc-tasks.js');
      const read = await getVersion(entry, versionId).then(() => 'read', (e) => e.message);
      // The mark goes to Core as it is: the room must refuse it, not the page.
      // A write frame through a Read handle closes that handle.
      const seq = entry.nextTaskSeq();
      const marked = await entry.request({ kind: 'mark_version', name: 'Czytelnik', seq }, (f) => f.kind === 'written' && f.seq === seq)
        .then((r) => r.error || 'written', (e) => `request:${e?.message}`);
      return { access: entry.access, head: entry.versionHead, listed: (entry.versions ?? []).length, marked, read, closed: entry.closedReason ?? null };
    }, { sel: EDITOR, versionId });
    console.log(`[notes-collab] history ${JSON.stringify({ versions, diff_rows: diffRows.length, summary: summary?.replace(/\s+/g, ' ').trim(), reader_tabs: await readerTabs.locator('[role=tab]').allTextContents(), refused })}`);
    await expect(readerTabs.locator('[role=tab][data-tab-id=history]')).toHaveCount(0);
    expect(refused.access).toBe('read');
    expect(refused.listed, 'the reader got the version list').toBe(0);
    expect(refused.marked, 'the reader marked a version').toBe('request:closed');
    expect(refused.closed, 'the room did not close the reader\'s handle on a write frame').toBe('invalid');
    expect(refused.read, 'the reader read a version').toBe('denied');

    const persistence = () => sqlite(db, `SELECT
      (SELECT count(*) FROM note_versions WHERE note_id=${q(id)}) AS versions,
      (SELECT count(*) FROM note_updates WHERE note_id=${q(id)}) AS updates,
      (SELECT count(*) FROM note_view WHERE note_id=${q(id)}) AS views,
      (SELECT count(*) FROM attachments WHERE note_id=${q(id)} AND deleted_at IS NULL) AS files,
      purged_at IS NOT NULL AS purged FROM notes WHERE id=${q(id)}`, { json: true })[0];
    const openTrashed = async () => {
      await (await trashOpenNote(A.page)).click();
      await tid(A.page, 'ws-views-nav').locator('[data-item-id="trash"]').click();
      await listRow(A.page, id).click();
      await expect(tid(A.page, 'ws-ed-trashed')).toBeVisible();
    };
    await openTrashed();
    await expect.poll(() => editable(B.page), { timeout: 20_000 }).not.toBe('true');
    await expect.poll(() => bodyText(B.page), { timeout: 20_000 }).not.toBe(v1Text);
    expect(persistence().versions).toBeGreaterThanOrEqual(3);
    expect(persistence().files).toBe(1);
    await tid(A.page, 'ws-ed-restore').click();
    await expect(listRow(A.page, id)).toHaveCount(0);
    await tid(A.page, 'ws-views-nav').locator('[data-item-id="all"]').click();
    await listRow(A.page, id).click();
    await editorReady(A.page, id);
    await expect(image(A.page)).toHaveAttribute('src', /^blob:/, { timeout: 20_000 });
    await historyTab.click();
    await expect(A.page.locator('.tf-doc-history__ver').filter({ hasText: 'Pierwszy szkic' })).toHaveCount(1, { timeout: 15_000 });
    await openTrashed();
    await tid(A.page, 'ws-ed-purge').click();
    await A.page.locator('tf-modal[data-sdk-confirm] tf-button[data-action="confirm"]').click();
    await expect.poll(persistence, { timeout: 20_000 }).toEqual({ versions: 0, updates: 0, views: 0, files: 0, purged: 1 });

    for (const u of [A, B, C]) {
      expect(u.errors, diagnostics(u.errors, proc)).toEqual([]);
      await u.context.close();
    }
  });

  test('node restart: the top bar says so, the note is read-only meanwhile, the last words typed are saved', async ({ browser }) => {
    test.setTimeout(300_000);
    const A = await userPage(browser, null);
    const id = await newNote(A.page, `Bez polaczenia ${Date.now().toString(36)}`);
    await editorReady(A.page, id);
    await A.page.keyboard.type('Przed awarią.');
    await waitSaved(A.page);
    // Not waited for: Core may or may not have confirmed it when it stops.
    await A.page.keyboard.type(' Ostatnie słowa.');

    const exited = new Promise((resolve) => proc.once('exit', resolve));
    proc.kill('SIGTERM');
    await exited;
    const bar = A.page.locator('.conn-bar');
    await expect(bar, 'no offline bar').toBeVisible({ timeout: 30_000 });
    const geo = await A.page.evaluate(() => {
      const b = document.querySelector('.conn-bar');
      return {
        role: b.getAttribute('role'), height: Math.round(b.getBoundingClientRect().height), text: b.innerText.replace(/\s+/g, ' ').trim(),
        blurred: !!document.querySelector('.app-blurred'), overlay: !!document.querySelector('.conn-overlay.visible'),
      };
    });
    await expect.poll(() => saveState(A.page)).toBe('offline');
    expect(await editable(A.page), 'the note is editable without the node').toBe('false');
    await expect(noticeOf(A.page)).toContainText(await uiText(A.page, 'rich_editor_updating'));
    expect(await bodyText(A.page), 'the last words left the screen').toBe('Przed awarią. Ostatnie słowa.');

    proc = node.restart();
    await waitForServer(PORT, 90_000);
    await expect(bar, 'the offline bar stayed after the node came back').toBeHidden({ timeout: 90_000 });
    await expect.poll(() => editable(A.page), { timeout: 60_000, message: 'the note stayed read-only after the node came back' }).toBe('true');
    await caretAtEnd(A.page);
    await A.page.keyboard.type(' Po powrocie.');
    await waitSaved(A.page);
    await expect.poll(() => noteView(db, id)?.content ?? '', { timeout: 30_000 }).toContain('Przed awarią. Ostatnie słowa. Po powrocie.');
    console.log(`[notes-collab] offline ${JSON.stringify(geo)}`);
    expect(geo.role).toBe('status');
    expect(geo.blurred, 'the offline bar blurs the app').toBe(false);
    expect(geo.overlay, 'the old full-screen overlay is shown').toBe(false);
    expect(geo.height, 'the bar is not a thin bar').toBeLessThan(80);

    // The page lost its socket on purpose; only errors other than the
    // connection's own count.
    const unexpected = A.errors.filter((e) => !/WebSocket|ERR_CONNECTION|net::|Failed to load resource|connection/i.test(e));
    expect(unexpected, diagnostics(A.errors, proc)).toEqual([]);
    await A.context.close();
  });
});
