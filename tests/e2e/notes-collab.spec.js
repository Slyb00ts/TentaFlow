// =============================================================================
// File: tests/e2e/notes-collab.spec.js
// Description: Notes N4 co-editing on one node, driven as users in separate
//              browser contexts (plan docs/robocze/notatki-n4/plan-n4.md, C.2
//              and "Kolejność" item 6):
//              - C.2: A and B type 200 characters each at once into one
//                paragraph and converge; B sees A's keystroke within 200 ms
//                (p95); A's cursor and name show at B; undo at A takes back
//                only A's text; B's connection drops with unsent edits
//                ("offline"), comes back and both sides merge; a reader
//                cannot write; a share revoked while B has the note open
//                ends B's editing;
//              - version history: the owner marks, compares and restores a
//                version; a reader has no "Historia" tab and the room refuses
//                its history requests;
//              - offline with the thin top bar (N09): the node goes away, the
//                bar says so without covering the app, typing goes on, the
//                node comes back and the text is saved;
//              B's connection loss goes through Playwright's WebSocket route,
//              which forwards every frame to the real node until it is cut.
// Example: npx playwright test --project=notes-collab --project=notes-collab-webkit
// =============================================================================

const { test, expect } = require('@playwright/test');
const { binaryExists, baseUrl, waitForServer } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  SHELL, EDITOR, text, tid, cid, titleBox, contentBox, listRow, openNotes, tabsView, editorView, saveState, waitSaved, writeMarkdown,
  noteView, sqlite, q, userId, stopNode, freshNotesNode, addonDb, stats,
  DOC_END,
} = require('./helpers/notes-workspace');

const PORT = 18995;
const USER_B = { username: 'wspolb', password: 'Wspol-B-pass-w0rd-1', displayName: 'Beata Wspolna' };
const USER_C = { username: 'czytc', password: 'Czyt-C-pass-w0rd-1', displayName: 'Cezary Czytelnik' };
// Plan C.2: a change of the other person visible within 200 ms (p95).
const PEER_P95_MS = 200;
const PEER_ROUNDS = 20;
const TYPED = 200;

let node;
let proc;
let db;

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(240_000);
  node = await freshNotesNode(browser, { port: PORT, label: 'notes-collab', users: [USER_B, USER_C] });
  proc = node.proc;
  db = addonDb(PORT, node.addonId);
});

test.afterAll(async () => {
  await stopNode(proc);
});

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

// ----- users and their pages ------------------------------------------------------

// A signed-in page of `user` (null = admin) with Notes open. With `cuttable`
// the page's WebSocket goes through a route that forwards to the node until
// `cut()`; while cut, every reconnect is refused; `restore()` lets the next
// one through.
async function userPage(browser, user, { cuttable = false } = {}) {
  const context = await browser.newContext({ ignoreHTTPSErrors: true, locale: 'pl-PL', viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  const errors = collectConsoleErrors(page);
  const link = { down: false, live: [] };
  if (cuttable) {
    await page.routeWebSocket(/\/ws\/api/, (ws) => {
      if (link.down) {
        ws.close({ code: 1006, reason: 'network down' });
        return;
      }
      ws.connectToServer();
      link.live.push(ws);
    });
  }
  await loginAsAdmin(page, user ? { port: PORT, username: user.username, password: user.password } : { port: PORT });
  await openNotes(page, node.addonId);
  return {
    context,
    page,
    errors,
    cut: () => {
      link.down = true;
      for (const ws of link.live.splice(0)) ws.close({ code: 1006, reason: 'network down' });
    },
    restore: () => { link.down = false; },
  };
}

async function newNote(page, title) {
  await tid(page, 'ws-new-note').click();
  await expect(titleBox(page)).toBeVisible({ timeout: 20_000 });
  await titleBox(page).click();
  await page.keyboard.type(title);
  await page.keyboard.press('Enter');
  const id = (await tabsView(page)).active;
  expect(id).toMatch(/^note_/);
  return id;
}

async function editorReady(page, id) {
  await page.waitForFunction(({ sel, id }) => {
    const el = document.querySelector(sel);
    return !!el?.entry && el.entry.docId === id && el.entry.ready === true && !!el.view;
  }, { sel: EDITOR, id }, { timeout: 30_000 });
}

// Share dialog of the open note: `user` added with `access`, saved.
async function share(page, user, access) {
  await tid(page, 'btn-share-open').click();
  await expect(tid(page, 'share-modal')).toHaveAttribute('open');
  await page.locator(`${SHELL} [data-component-id="share-search"] input`).fill(user.displayName);
  await expect(cid(page, 'sug-0')).toContainText(user.displayName, { timeout: 10_000 });
  await cid(page, 'sug-0').click();
  const rows = page.locator(`${SHELL} [data-component-id^="shr-user-"][data-component-id$="-name"]`);
  const idx = await expect.poll(async () => (await rows.allTextContents()).findIndex((t) => t.includes(user.displayName)), { timeout: 10_000 })
    .toBeGreaterThanOrEqual(0).then(async () => (await rows.allTextContents()).findIndex((t) => t.includes(user.displayName)));
  if (access === 'write') await cid(page, `shr-user-${idx}-acc`).locator('select').selectOption({ label: await text(page, 'notes.share.write') });
  await tid(page, 'share-save').click();
  await expect(tid(page, 'share-modal')).not.toHaveAttribute('open', { timeout: 10_000 });
}

async function unshare(page, user) {
  await tid(page, 'btn-share-open').click();
  await expect(tid(page, 'share-modal')).toHaveAttribute('open');
  const rows = page.locator(`${SHELL} [data-component-id^="shr-user-"][data-component-id$="-name"]`);
  await expect(rows.first()).toBeVisible({ timeout: 10_000 });
  const idx = (await rows.allTextContents()).findIndex((t) => t.includes(user.displayName));
  expect(idx, `${user.displayName} is not among the shares`).toBeGreaterThanOrEqual(0);
  await cid(page, `shr-user-${idx}-rm`).click();
  await tid(page, 'share-save').click();
  await expect(tid(page, 'share-modal')).not.toHaveAttribute('open', { timeout: 10_000 });
}

// Opens note `id` from the list ("Udostępnione" for a recipient).
async function openShared(page, id) {
  const row = listRow(page, id);
  if (!(await row.isVisible().catch(() => false))) {
    await tid(page, 'ws-views-nav').locator('[data-item-id="shared"]').click().catch(() => {});
  }
  await expect(row).toBeVisible({ timeout: 20_000 });
  await row.click();
  await editorReady(page, id);
}

// The text of the body without the other people's cursors (their name
// labels are widgets inside the paragraph).
const bodyText = (page) => page.evaluate((sel) => {
  const body = document.querySelector(`${sel} .tf-rich-editor__content`);
  if (!body) return null;
  const copy = body.cloneNode(true);
  for (const c of copy.querySelectorAll('.ProseMirror-yjs-cursor')) c.remove();
  return copy.textContent;
}, EDITOR);
const editable = (page) => page.evaluate((sel) => document.querySelector(`${sel} .tf-rich-editor__content`)?.getAttribute('contenteditable'), EDITOR);

async function caretAtEnd(page) {
  await contentBox(page).click();
  await page.keyboard.press(DOC_END);
}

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

    // Peer latency: A's keystroke (keydown at A) to the character shown at B.
    await caretAtEnd(A.page);
    const peer = [];
    for (let k = 0; k < PEER_ROUNDS; k += 1) {
      const ch = String.fromCharCode(0x41 + (k % 26));
      const marker = `${ch}${k}`;
      await B.page.evaluate(({ sel, marker }) => {
        window.__seen = null;
        const body = document.querySelector(`${sel} .tf-rich-editor__content`);
        const count = (body.textContent.match(new RegExp(marker, 'g')) || []).length;
        const check = () => {
          if (window.__seen == null && (body.textContent.match(new RegExp(marker, 'g')) || []).length > count) {
            window.__seen = performance.timeOrigin + performance.now();
            obs.disconnect();
          }
        };
        const obs = new MutationObserver(check);
        obs.observe(body, { subtree: true, childList: true, characterData: true });
      }, { sel: EDITOR, marker });
      await A.page.keyboard.type(marker.slice(0, -1));
      await A.page.evaluate(() => {
        window.addEventListener('keydown', () => { window.__sent = performance.timeOrigin + performance.now(); }, { capture: true, once: true });
      });
      await A.page.keyboard.type(marker.slice(-1));
      await B.page.waitForFunction(() => window.__seen != null, null, { timeout: 10_000 });
      const sent = await A.page.evaluate(() => window.__sent);
      const seen = await B.page.evaluate(() => window.__seen);
      peer.push(seen - sent);
      await A.page.waitForTimeout(150);
    }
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

    // B's connection drops: B goes on typing ("offline", edits wait), A types
    // too; back online both texts meet on both sides.
    await waitSaved(B.page);
    B.cut();
    await expect.poll(() => saveState(B.page), { timeout: 20_000, message: 'B does not say offline' }).toBe('offline');
    await caretAtEnd(B.page);
    await B.page.keyboard.type(' bezsieci');
    await expect.poll(() => saveState(B.page)).toBe('offline');
    const offlineText = await B.page.locator(`${EDITOR} .tf-rich-editor__save-state`).textContent();
    await caretAtEnd(A.page);
    await A.page.keyboard.type(' wtrakcie');
    await waitSaved(A.page);
    expect(await bodyText(A.page), 'B\'s offline text reached A while B was cut off').not.toContain('bezsieci');
    B.restore();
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
    await expect.poll(() => editable(B.page), { timeout: 20_000, message: 'B can still edit after the revoke' }).not.toBe('true');
    expect(await B.page.evaluate((sel) => document.querySelector(sel)?.entry?.closedReason ?? null, EDITOR), 'B\'s handle was not closed as revoked').toBe('revoked');
    const bId = userId(node.db, USER_B.username);
    // A share is a last-writer-wins row: a revoke leaves it as a tombstone.
    await expect.poll(() => sqlite(db, `SELECT count(*) AS n FROM note_shares WHERE note_id = ${q(id)} AND subject_id = ${q(bId)} AND revoked = 0;`, { json: true })[0].n,
      { timeout: 10_000, message: 'B\'s share is still live after the revoke' }).toBe(0);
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

  test('history: the owner marks, compares and restores; a reader has no Historia tab and is refused', async ({ browser }) => {
    test.setTimeout(300_000);
    const A = await userPage(browser, null);
    const id = await newNote(A.page, `Historia ${Date.now().toString(36)}`);
    await editorReady(A.page, id);
    await A.page.keyboard.type('x');
    const v1 = ['Pierwsza wersja notatki.', '', '- punkt jeden', '- punkt dwa', ''].join('\n');
    await writeMarkdown(A.page, v1);
    const v1Text = (await editorView(A.page)).content;
    const historyTab = A.page.locator(`${SHELL} [data-testid="ws-ctx-tabs"]`).getByText('Historia', { exact: true });
    await historyTab.click();
    await expect(A.page.locator('.tf-doc-history').first()).toBeVisible({ timeout: 10_000 });
    const mark = async (name) => {
      const count = await A.page.locator('.tf-doc-history__ver').count();
      await A.page.locator('.tf-doc-history__tools tf-button').first().click();
      const input = A.page.locator('tf-window tf-input input').last();
      await input.waitFor({ timeout: 5_000 });
      await input.fill(name);
      await A.page.keyboard.press('Enter');
      await expect.poll(async () => A.page.locator('.tf-doc-history__ver').filter({ hasText: name }).count(), { timeout: 15_000 }).toBe(1);
      return count;
    };
    await mark('Pierwszy szkic');
    await writeMarkdown(A.page, ['Druga wersja notatki, poprawiona.', '', '- punkt jeden', '- punkt trzy', '', 'Nowy akapit.', ''].join('\n'));
    await mark('Po przeglądzie');
    const versions = await A.page.locator('.tf-doc-history__ver').allTextContents();

    // Compare with the first version, then restore it.
    await A.page.locator('.tf-doc-history__ver').filter({ hasText: 'Pierwszy szkic' }).click();
    await expect(A.page.locator('.tf-version-compare .tf-version-diff').first()).toBeVisible({ timeout: 20_000 });
    const diffRows = await A.page.evaluate(() => [...document.querySelectorAll('.tf-version-diff__row')].map((r) => r.dataset.type));
    const summary = await A.page.locator('.tf-version-compare__sum').first().textContent();
    expect(diffRows.some((t) => t && t !== 'same'), `the comparison shows no change: ${JSON.stringify(diffRows)}`).toBe(true);
    await A.page.locator('.tf-version-compare__bar tf-button[variant="primary"]').first().click();
    await A.page.locator('tf-window [data-action="confirm"]').last().click();
    await expect.poll(async () => (await editorView(A.page)).content, { timeout: 20_000, message: 'the restore did not bring the first version back' }).toBe(v1Text);
    await waitSaved(A.page);
    await expect.poll(() => noteView(db, id)?.content.trimEnd(), { timeout: 20_000 }).toBe(v1.trimEnd());
    await expect.poll(async () => A.page.locator('.tf-doc-history__ver').count(), { timeout: 15_000 }).toBeGreaterThan(versions.length);
    const versionId = await A.page.evaluate((sel) => document.querySelector(sel).entry.versions?.[0]?.id ?? null, EDITOR);
    expect(versionId, 'the owner\'s room listed no versions').toBeTruthy();

    // The reader: no Historia tab, no list, and the room refuses a mark and
    // a version read.
    await share(A.page, USER_C, 'read');
    const C = await userPage(browser, USER_C);
    await openShared(C.page, id);
    await expect(C.page.locator(`${SHELL} [data-testid="ws-ctx-tabs-read"], ${SHELL} [data-testid="ws-ctx-tabs"]`).filter({ visible: true }).first()).toBeVisible({ timeout: 10_000 });
    const readerTabs = await C.page.evaluate((shell) => [...document.querySelectorAll(`${shell} [data-testid="ws-ctx-tabs"], ${shell} [data-testid="ws-ctx-tabs-read"]`)]
      .filter((el) => el.getClientRects().length > 0).map((el) => el.textContent.replace(/\s+/g, ' ').trim()), SHELL);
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
    console.log(`[notes-collab] history ${JSON.stringify({ versions, diff_rows: diffRows.length, summary: summary?.replace(/\s+/g, ' ').trim(), reader_tabs: readerTabs, refused })}`);
    expect(readerTabs.join(' '), 'the reader has a Historia tab').not.toContain('Historia');
    expect(refused.access).toBe('read');
    expect(refused.listed, 'the reader got the version list').toBe(0);
    expect(refused.marked, 'the reader marked a version').toBe('request:closed');
    expect(refused.closed, 'the room did not close the reader\'s handle on a write frame').toBe('invalid');
    expect(refused.read, 'the reader read a version').toBe('denied');

    for (const u of [A, C]) {
      expect(u.errors, diagnostics(u.errors, proc)).toEqual([]);
      await u.context.close();
    }
  });

  test('offline with the top bar: typing goes on while the node is down, the text is saved when it is back', async ({ browser }) => {
    test.setTimeout(300_000);
    const A = await userPage(browser, null);
    const id = await newNote(A.page, `Bez polaczenia ${Date.now().toString(36)}`);
    await editorReady(A.page, id);
    await A.page.keyboard.type('Przed awarią.');
    await waitSaved(A.page);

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
    await caretAtEnd(A.page);
    await A.page.keyboard.type(' Tekst wpisany bez węzła.');
    await expect.poll(() => saveState(A.page)).toBe('offline');
    expect(await bodyText(A.page)).toContain('Tekst wpisany bez węzła.');

    proc = node.restart();
    await waitForServer(PORT, 90_000);
    await expect(bar, 'the offline bar stayed after the node came back').toBeHidden({ timeout: 90_000 });
    await expect.poll(() => saveState(A.page), { timeout: 60_000, message: 'the offline text was never saved' }).toBe('saved');
    await expect.poll(() => noteView(db, id)?.content ?? '', { timeout: 30_000 }).toContain('Tekst wpisany bez węzła.');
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
