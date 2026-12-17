// =============================================================================
// File: tests/e2e/notes-workspace.spec.js
// Description: The Notes N3 workspace across users and tabs (plan
//              docs/robocze/notatki-n3/plan-n3.md, section C): per-user
//              collections (C.2) - a note shared with B appears on B's list
//              live, a revoke and a move to the trash take it away, a title
//              change of A reaches A's second tab and B, 200 changes of notes B
//              cannot read reset nothing on B's tab, and a reopened panel gets
//              only the deltas it missed (frames counted); the platform
//              palette (C.9) on every screen with the Notes local hits first
//              (< 30 ms) and the word search after; a reload that restores the
//              active tab's note without a click; Mod+S flushing the room to
//              the store at once (one collab flush). Since N4 the editor is
//              tf-rich-editor on a Core room: a body reaches the database as
//              `note_view` (materialization), not as a saved textarea.
// Example: npx playwright test --project=notes-workspace
// =============================================================================

const { test, expect } = require('@playwright/test');
const { startBinary, stopBinary, waitForServer, binaryExists, baseUrl } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { installAddonInstance, collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const { installWireTap, wireMark, recvSince, uiPayloads, wireForget } = require('./helpers/n2-panel');
const {
  SHELL, WWW_DIR, NOTES_PERMISSIONS, saveBody, setTitle, waitSaved, trashOpenNote, noteView, text, tid, cid, contentBox, listRow, openNotes,
  waitNotes, listView, tabsView, editorView, addonDb, sqlite, stats,
} = require('./helpers/notes-workspace');

const BASE_PORT = 18861;
const USER_B = { username: 'notesb', password: 'Notes-B-pass-w0rd-1', displayName: 'Notes B' };
const TAG = { PANEL_RESET: 0x0106, COLLECTION_DELTA: 0x0124 };
// Plan C.9: the local hits of the palette within 30 ms of the keystroke.
const PALETTE_LOCAL_MS = 30;
const INVISIBLE_CHANGES = 200;

let PORT;
let DB;
let proc;
let addonId;

test.beforeAll(async ({ browser }, testInfo) => {
  test.skip(!binaryExists(), 'tentaflow binary not built (target_shared/{release-fast,release,debug})');
  test.setTimeout(180_000);
  PORT = BASE_PORT + testInfo.workerIndex * 2;
  DB = `/tmp/e2e-notes-workspace-${PORT}.db`;
  proc = startBinary({ port: PORT, db: DB, env: { TENTAFLOW_WWW_DIR: WWW_DIR } });
  await waitForServer(PORT);
  const page = await browser.newPage({ ignoreHTTPSErrors: true });
  await loginAsAdmin(page, { port: PORT });
  addonId = await installAddonInstance(page, { packageId: 'notes', displayName: 'Notatki N3 E2E', permissions: NOTES_PERMISSIONS });
  const created = await page.evaluate(async (u) => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    return ApiBinary.action('iamCreateUserRequest', {
      username: u.username, password: u.password, displayName: u.displayName, email: '', role: 'admin', groupIds: [],
    });
  }, USER_B);
  expect(created?.userId, `user B not created: ${JSON.stringify(created)}`).toBeTruthy();
  await page.close();
});

test.afterAll(() => stopBinary(proc));

// ----- the panel as a user drives it -----------------------------------------

// "Nowa notatka", a title (and body) typed; the room keeps every keystroke.
// Returns the id of the created note.
async function createNote(page, title, content) {
  await tid(page, 'ws-new-note').click();
  await expect.poll(async () => (await editorView(page)).title).toBe('');
  const id = (await tabsView(page)).active;
  expect(id, 'the new note has no tab').toMatch(/^note_/);
  await setTitle(page, title);
  if (content != null) await saveBody(page, content);
  else await waitSaved(page);
  await expect(listRow(page, id), `"${title}" never reached the list`).toBeVisible({ timeout: 10_000 });
  await expect(listRow(page, id).locator('[data-testid="ws-row-title"]')).toHaveText(title);
  return id;
}

async function openFromList(page, id, title) {
  await listRow(page, id).click();
  await expect.poll(async () => (await editorView(page)).title, { message: `note ${id} did not open` }).toBe(title);
}

// Share dialog of the open note: add user B with read access, save.
async function shareWithB(page) {
  // The share button sits in the meta row under the title.
  await expect(tid(page, 'btn-share-open'), 'the meta row of the open note (with "Udostepnij") is missing').toBeVisible({ timeout: 15_000 });
  await tid(page, 'btn-share-open').click();
  await expect(tid(page, 'share-modal')).toHaveAttribute('open');
  // A user is found by the name the directory shows.
  await page.locator(`${SHELL} [data-component-id="share-search"] input`).fill(USER_B.displayName);
  const suggestion = cid(page, 'sug-0');
  await expect(suggestion).toBeVisible({ timeout: 10_000 });
  await expect(suggestion).toContainText(USER_B.displayName);
  await suggestion.click();
  await expect(cid(page, 'shr-user-0')).toBeVisible({ timeout: 10_000 });
  await tid(page, 'share-save').click();
  await expect(tid(page, 'share-modal')).not.toHaveAttribute('open', { timeout: 10_000 });
}

async function unshareB(page) {
  await tid(page, 'btn-share-open').click();
  await expect(tid(page, 'share-modal')).toHaveAttribute('open');
  await cid(page, 'shr-user-0-rm').click();
  await tid(page, 'share-save').click();
  await expect(tid(page, 'share-modal')).not.toHaveAttribute('open', { timeout: 10_000 });
}

// Records the wall-clock moment the list row of `id` first shows `title`
// (`title` null = the row is gone), on this page.
async function watchRow(page, id, title) {
  await page.evaluate(({ list, id, title }) => {
    const rowTitle = () => {
      const el = document.querySelector(`${list} .tf-list-item[data-key="${id}"] [data-testid="ws-row-title"]`);
      return el ? el.textContent.trim() : null;
    };
    const hit = () => (title == null ? rowTitle() == null : rowTitle() === title);
    window.__rowSeen = null;
    const check = () => {
      if (window.__rowSeen == null && hit()) {
        window.__rowSeen = Date.now();
        obs.disconnect();
        clearInterval(timer);
      }
    };
    const obs = new MutationObserver(check);
    obs.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
    const timer = setInterval(check, 5);
    check();
  }, { list: `${SHELL} [data-testid="ws-note-list"]`, id, title });
}

async function rowSeenAt(page, timeoutMs = 30_000) {
  await page.waitForFunction(() => window.__rowSeen != null, null, { timeout: timeoutMs });
  return page.evaluate(() => window.__rowSeen);
}

// Collection deltas of `notes` received since `mark`.
async function notesDeltas(page, mark) {
  return uiPayloads(await recvSince(page, mark))
    .filter((p) => p.tag === TAG.COLLECTION_DELTA && p.collectionId === 'notes');
}

async function resets(page, mark) {
  return uiPayloads(await recvSince(page, mark)).filter((p) => p.tag === TAG.PANEL_RESET);
}

// ----- tests -------------------------------------------------------------------

test.describe('Notes N3 workspace', () => {
  test.use({ viewport: { width: 1440, height: 1000 } });

  test('per-user collections: share, rename, revoke and trash reach B live; invisible changes reset nothing; reopen gets only the missed deltas', async ({ browser }) => {
    test.setTimeout(600_000);
    const ctxA = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
    const ctxB = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 1000 } });
    const pageA = await ctxA.newPage();
    const pageB = await ctxB.newPage();
    const errorsA = collectConsoleErrors(pageA);
    const errorsB = collectConsoleErrors(pageB);
    await pageB.addInitScript(installWireTap);
    await loginAsAdmin(pageA, { port: PORT });
    await openNotes(pageA, addonId);
    await loginAsAdmin(pageB, { port: PORT, username: USER_B.username, password: USER_B.password });
    await openNotes(pageB, addonId);
    await expect.poll(async () => (await listView(pageB)).rowcount).toBe(0);

    const tag = Date.now().toString(36);
    const shared = [];
    for (const k of [1, 2, 3]) {
      const title = `Wspolna ${tag} ${k}`;
      shared.push({ id: await createNote(pageA, title, `Tresc wspolnej ${k}.`), title });
    }
    const priv = { title: `Prywatna A ${tag}` };
    priv.id = await createNote(pageA, priv.title, 'Tresc prywatna.');
    // B's list is still empty: nothing of A's is readable by B yet.
    expect((await listView(pageB)).rowcount).toBe(0);

    // ----- share: each note appears on B's open list -----
    const peer = { share_ms: [], rename_ms: [], rename_second_tab_ms: [], revoke_ms: null, trash_ms: null };
    for (const s of shared) {
      await openFromList(pageA, s.id, s.title);
      await watchRow(pageB, s.id, s.title);
      const t0 = Date.now();
      await shareWithB(pageA);
      peer.share_ms.push((await rowSeenAt(pageB)) - t0);
    }
    expect((await listView(pageB)).rowcount).toBe(3);

    // ----- rename by A: A's second tab and B see it -----
    const pageA2 = await ctxA.newPage();
    await pageA2.goto(`${baseUrl(PORT)}/`);
    await openNotes(pageA2, addonId);
    const s1 = shared[0];
    await openFromList(pageA, s1.id, s1.title);
    for (let k = 1; k <= 3; k += 1) {
      const renamed = `${s1.title} v${k}`;
      await watchRow(pageB, s1.id, renamed);
      await watchRow(pageA2, s1.id, renamed);
      const t0 = Date.now();
      await setTitle(pageA, renamed);
      peer.rename_ms.push((await rowSeenAt(pageB)) - t0);
      peer.rename_second_tab_ms.push((await rowSeenAt(pageA2)) - t0);
      s1.title = renamed;
    }

    // ----- 200 changes of a note B cannot read: no reset on B's tab -----
    const listBefore = await listView(pageB);
    await wireForget(pageB);
    const quietMark = await wireMark(pageB);
    await openFromList(pageA, priv.id, priv.title);
    for (let k = 0; k < INVISIBLE_CHANGES; k += 1) {
      await saveBody(pageA, `Wersja prywatna ${k}.`);
    }
    const db = addonDb(PORT, addonId);
    await expect.poll(() => noteView(db, priv.id)?.content?.trim(), {
      timeout: 60_000, message: 'the last private change never reached the materialization',
    }).toBe(`Wersja prywatna ${INVISIBLE_CHANGES - 1}.`);
    // Every change has been fanned out by the service tick once its mark
    // reaches the clock; one more tick of margin after that.
    await expect.poll(() => {
      const [r] = sqlite(db, "SELECT (SELECT seq FROM note_feed_clock WHERE id = 1) AS c, (SELECT seq FROM note_feed_marks WHERE name = 'fanout') AS f;", { json: true });
      return r.f >= r.c;
    }, { timeout: 120_000, message: 'the fan-out never caught up' }).toBe(true);
    await pageB.waitForTimeout(3000);
    const quietResets = await resets(pageB, quietMark);
    const quietDeltas = await notesDeltas(pageB, quietMark);
    const listAfter = await listView(pageB);

    // ----- reopen: only the missed deltas -----
    // B leaves the app for another screen; A changes two of the three shared
    // notes meanwhile; B comes back to the panel kept for the page lifetime.
    await pageB.locator('.sidebar .nav-item[data-view="flows"]').click();
    await expect(pageB).toHaveURL(/flows/);
    const s2 = shared[1];
    const s3 = shared[2];
    for (const s of [s2, s3]) {
      await openFromList(pageA, s.id, s.title);
      s.title = `${s.title} zmieniona`;
      await setTitle(pageA, s.title);
      await expect(listRow(pageA, s.id).locator('[data-testid="ws-row-title"]')).toHaveText(s.title);
    }
    await expect.poll(() => {
      const [r] = sqlite(db, "SELECT (SELECT seq FROM note_feed_clock WHERE id = 1) AS c, (SELECT seq FROM note_feed_marks WHERE name = 'fanout') AS f;", { json: true });
      return r.f >= r.c;
    }, { timeout: 60_000 }).toBe(true);
    await wireForget(pageB);
    const reopenMark = await wireMark(pageB);
    await openNotes(pageB, addonId);
    for (const s of [s2, s3]) {
      await expect(listRow(pageB, s.id).locator('[data-testid="ws-row-title"]')).toHaveText(s.title, { timeout: 15_000 });
    }
    await pageB.waitForTimeout(1500);
    const reopenDeltas = await notesDeltas(pageB, reopenMark);
    const reopenResets = await resets(pageB, reopenMark);

    // ----- revoke and trash take the note away from B -----
    await openFromList(pageA, s1.id, s1.title);
    await watchRow(pageB, s1.id, null);
    let t0 = Date.now();
    await unshareB(pageA);
    peer.revoke_ms = (await rowSeenAt(pageB)) - t0;
    await openFromList(pageA, s2.id, s2.title);
    await watchRow(pageB, s2.id, null);
    const confirmTrash = await trashOpenNote(pageA);
    t0 = Date.now();
    await confirmTrash.click();
    peer.trash_ms = (await rowSeenAt(pageB)) - t0;
    const finalB = await listView(pageB);

    const report = {
      peer_change_ms: {
        share: stats(peer.share_ms), rename_other_user: stats(peer.rename_ms), rename_second_tab: stats(peer.rename_second_tab_ms),
        revoke: peer.revoke_ms, trash: peer.trash_ms,
        samples: peer,
      },
      invisible_changes: {
        changes: INVISIBLE_CHANGES,
        resets_on_b: quietResets.length,
        notes_deltas_on_b: quietDeltas.length,
        notes_delta_upserts_on_b: quietDeltas.reduce((n, d) => n + (d.upserts ?? 0), 0),
        notes_delta_resets_on_b: quietDeltas.filter((d) => d.reset).length,
      },
      reopen: {
        deltas: reopenDeltas.map((d) => ({ reset: d.reset, base: d.baseSeq, seq: d.seq, upserts: d.upsertIds, removes: d.removes, bytes: d.frameSize })),
        resets: reopenResets.length,
      },
    };
    console.log(`[notes-workspace] collections ${JSON.stringify(report)}`);

    expect(quietResets, 'B got a PanelReset for changes it cannot see').toEqual([]);
    expect(quietDeltas.filter((d) => d.reset), 'B got a collection reset for changes it cannot see').toEqual([]);
    expect(quietDeltas.flatMap((d) => d.upsertIds ?? []), 'a note B cannot read reached B').not.toContain(priv.id);
    expect(listAfter, 'B list changed because of invisible changes').toEqual(listBefore);
    expect(reopenResets, 'reopen reset the panel').toEqual([]);
    expect(reopenDeltas.filter((d) => d.reset), 'reopen sent the whole collection again').toEqual([]);
    expect(new Set(reopenDeltas.flatMap((d) => d.upsertIds ?? [])), 'reopen sent other notes than the two missed changes')
      .toEqual(new Set([s2.id, s3.id]));
    expect(finalB.rows.map((r) => r.key), 'after revoke and trash B keeps only the third note').toEqual([s3.id]);
    expect(errorsA, diagnostics(errorsA, proc)).toEqual([]);
    expect(errorsB, diagnostics(errorsB, proc)).toEqual([]);
    await ctxA.close();
    await ctxB.close();
  });

  test('reload restores the active tab without a click; Mod+S flushes the room at once', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, addonId);
    const tag = Date.now().toString(36);
    const a = { title: `Przeladowanie ${tag} A`, content: `Tresc A ${tag}.` };
    const b = { title: `Przeladowanie ${tag} B`, content: `Tresc B ${tag}.` };
    a.id = await createNote(page, a.title, a.content);
    b.id = await createNote(page, b.title, b.content);
    await openFromList(page, a.id, a.title);
    const before = await tabsView(page);
    expect(before.active).toBe(a.id);
    // The persisted __ui reaches storage after a short coalescing delay.
    await page.waitForTimeout(600);

    await page.reload();
    await waitNotes(page, addonId);
    await expect.poll(() => editorView(page), { message: 'the active tab was not restored with its note' })
      .toEqual({ title: a.title, content: a.content });
    const after = await tabsView(page);
    expect(after.active).toBe(a.id);
    expect(after.keys).toEqual(before.keys);

    // Mod+S: the room writes the edit to the store at once (collab flush,
    // instead of its 300 ms batch), the browser's own "save page" is blocked,
    // and the note is materialized after the room's idle delay.
    const db = addonDb(PORT, addonId);
    await expect.poll(() => noteView(db, a.id)?.content?.trim(), { timeout: 15_000 }).toBe(a.content);
    await page.evaluate(async () => {
      window.__modS = [];
      window.addEventListener('keydown', (e) => {
        if ((e.key === 's' || e.key === 'S') && (e.metaKey || e.ctrlKey)) window.__modS.push({ t: performance.now(), prevented: e.defaultPrevented });
      });
      const store = await (await import('/js/lib/collab/doc-store.js')).docStore();
      const send = store.client.send.bind(store.client);
      window.__flushes = [];
      store.client.send = (f) => {
        if (f.kind === 'flush') window.__flushes.push(performance.now());
        return send(f);
      };
    });
    await contentBox(page).click();
    await page.keyboard.press(process.platform === 'darwin' ? 'Meta+ArrowRight' : 'End');
    await page.keyboard.type(' dopisek', { delay: 10 });
    const t0 = Date.now();
    await page.keyboard.press('ControlOrMeta+s');
    await expect.poll(() => noteView(db, a.id)?.content?.trim(), { timeout: 10_000, intervals: [50] }).toBe(`${a.content} dopisek`);
    const materializedMs = Date.now() - t0;
    const modS = await page.evaluate(() => window.__modS);
    const flushes = await page.evaluate(() => window.__flushes);
    console.log(`[notes-workspace] reload+mod-s ${JSON.stringify({ mod_s: modS, flush_after_mod_s_ms: flushes.length && modS.length ? Math.round(flushes[0] - modS[0].t) : null, materialized_after_mod_s_ms: materializedMs })}`);
    expect(modS.length, 'Mod+S keydown not seen').toBe(1);
    expect(modS[0].prevented, 'Mod+S left the browser save dialog').toBe(true);
    expect(flushes.length, 'Mod+S sent other than one flush').toBe(1);
    expect(flushes[0] - modS[0].t, 'the flush did not go out on the chord').toBeLessThan(100);
    await waitSaved(page);
    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });

  test('palette: Mod+K on every screen; in Notes the local hits come first, the word search after', async ({ page }) => {
    test.setTimeout(180_000);
    const errors = collectConsoleErrors(page);
    await loginAsAdmin(page, { port: PORT });
    const palette = page.locator('tf-command-palette .tf-cmd-backdrop');
    const paletteInput = page.locator('tf-command-palette .tf-cmd-search input');
    const openPalette = async () => {
      await page.keyboard.press('ControlOrMeta+k');
      await expect(palette).toBeVisible();
      await expect(paletteInput).toBeFocused();
    };
    const closePalette = async () => {
      await page.keyboard.press('Escape');
      await expect(palette).toBeHidden();
    };
    // Dashboard screens other than the addon.
    for (const view of ['flows', 'services']) {
      await page.locator(`.sidebar .nav-item[data-view="${view}"]`).click();
      await expect(page).toHaveURL(new RegExp(view));
      await openPalette();
      await expect(page.locator('tf-command-palette .tf-cmd-item').first()).toBeVisible();
      await closePalette();
    }

    await openNotes(page, addonId);
    const tag = Date.now().toString(36);
    const note = { title: `Paleta Żuraw ${tag}`, content: `W treści tylko słowo kolibrowy${tag} i nic więcej.` };
    note.id = await createNote(page, note.title, note.content);
    const other = { title: `Inna ${tag}` };
    other.id = await createNote(page, other.title, 'Inna treść.');
    // Focus inside the panel, as a user typing in the editor.
    await contentBox(page).click();

    const notesLabel = await text(page, 'notes.palette.notes');
    const ftsLabel = await text(page, 'notes.palette.fulltext');
    // Times from the input event to a section `label` listing `title`.
    const timeSection = async (query, label, title) => {
      await page.evaluate(({ label, title }) => {
        const root = document.querySelector('tf-command-palette');
        const has = () => [...root.querySelectorAll('.tf-cmd-section')].some((s) => s.querySelector('.tf-cmd-group')?.textContent.trim() === label
          && [...s.querySelectorAll('.tf-cmd-title')].some((t) => t.textContent.trim() === title));
        const probe = { t0: null, t1: null };
        window.__pal = probe;
        const check = () => {
          if (probe.t0 != null && probe.t1 == null && has()) {
            probe.t1 = performance.now();
            obs.disconnect();
            clearInterval(timer);
          }
        };
        window.addEventListener('input', () => { if (probe.t0 == null) probe.t0 = performance.now(); check(); }, { capture: true, once: true });
        const obs = new MutationObserver(check);
        obs.observe(root, { subtree: true, childList: true, characterData: true });
        const timer = setInterval(check, 2);
      }, { label, title });
      await paletteInput.fill(query);
      await page.waitForFunction(() => window.__pal.t1 != null, null, { timeout: 10_000 });
      return page.evaluate(() => window.__pal.t1 - window.__pal.t0);
    };

    const local = [];
    const fts = [];
    for (let k = 0; k < 5; k += 1) {
      await openPalette();
      local.push(await timeSection('zuraw', notesLabel, note.title));
      await closePalette();
      await openPalette();
      fts.push(await timeSection(`kolibrowy${tag}`, ftsLabel, note.title));
      // The word is in the body only: the local title source has no hit.
      const localHit = await page.locator('tf-command-palette .tf-cmd-section').filter({ hasText: notesLabel })
        .locator('.tf-cmd-title').filter({ hasText: note.title }).count();
      expect(localHit, 'the local notes source matched body text').toBe(0);
      await closePalette();
    }
    const report = { local_ms: stats(local), fulltext_ms: stats(fts), samples: { local, fts } };
    console.log(`[notes-workspace] palette ${JSON.stringify(report)}`);
    expect.soft(report.local_ms.p95, 'palette local hits over 30 ms').toBeLessThan(PALETTE_LOCAL_MS);

    // Choosing the full-text hit opens the note in a tab.
    await openNote(page, other);
    await openPalette();
    await timeSection(`kolibrowy${tag}`, ftsLabel, note.title);
    await page.locator('tf-command-palette .tf-cmd-section').filter({ hasText: ftsLabel })
      .locator('.tf-cmd-item').filter({ hasText: note.title }).click();
    await expect(palette).toBeHidden();
    await expect.poll(async () => (await editorView(page)).title).toBe(note.title);
    expect((await tabsView(page)).active).toBe(note.id);

    expect(errors, diagnostics(errors, proc)).toEqual([]);
  });
});

async function openNote(page, note) {
  await openFromList(page, note.id, note.title);
}
