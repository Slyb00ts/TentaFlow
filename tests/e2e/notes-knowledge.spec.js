// ============ File: notes-knowledge.spec.js - Verify private search membership across edits and access changes. ============
const { test, expect } = require('@playwright/test');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { loginAsAdmin } = require('./helpers/auth');
const { binaryExists } = require('./helpers/spawn');
const {
  addonDb, editorReady, freshNotesNode, newNote, openNotes, q, saveBody, share, sqlite,
  SHELL, tid, stopNode, trashOpenNote, unshare, userId,
} = require('./helpers/notes-workspace');

const PORT = 18985;
const reader = { username: 'n5reader', displayName: 'Index Reader', password: 'Reader-Notes-N5-test-1' };

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

test('private FTS follows edits, sharing, revocation and trash', async ({ browser, page }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(240_000);
  const node = await freshNotesNode(browser, { port: PORT, label: 'notes-knowledge', users: [reader] });
  let guest;
  try {
    const root = path.dirname(addonDb(PORT, node.addonId));
    const privateDb = (username) => {
      const owner = createHash('sha256').update(userId(node.db, username)).digest('hex');
      return path.join(root, 'knowledge', 'notes', 'u', owner, 'knowledge.db');
    };
    const db = privateDb('admin');
    const guestDb = privateDb(reader.username);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const id = await newNote(page, 'Private index');
    await editorReady(page, id);
    await saveBody(page, 'amberneedle');

    // sqlite3 would create an empty file itself if the worker has not run yet.
    await expect.poll(() => fs.existsSync(db) && sqlite(db, `.timeout 5000
      SELECT count(*) FROM sqlite_master WHERE name='kn_text';`).trim(), { timeout: 30_000 }).toBe('1');
    const indexed = (catalog, amber, violet) => expect.poll(() => {
      return sqlite(db, `.timeout 5000
        SELECT (SELECT count(*) FROM kn_text_documents WHERE doc_id=${q(id)}) AS catalog,
               (SELECT count(*) FROM kn_text WHERE kn_text MATCH 'amberneedle') AS amber,
               (SELECT count(*) FROM kn_text WHERE kn_text MATCH 'violetneedle') AS violet;`, { json: true })[0];
    }, { timeout: 30_000, message: 'private catalog and FTS postings must agree' }).toEqual({ catalog, amber, violet });
    await indexed(1, 1, 0);
    await saveBody(page, 'violetneedle parcel violetneedle');
    await indexed(1, 0, 1);
    const sharedDb = path.join(root, 'knowledge', 'notes', 'shared', 'knowledge.db');
    const principal = 'user:' + userId(node.db, reader.username);
    // The share action must commit the shared index before closing the dialog.
    const shared = (count) => {
      expect(sqlite(sharedDb, `.timeout 5000
        SELECT (SELECT count(*) FROM kn_text_documents WHERE doc_id=${q(id)}) AS catalog,
               (SELECT count(*) FROM kn_text_readers WHERE principal=${q(principal)}) AS readers,
               (SELECT count(*) FROM kn_text WHERE kn_text MATCH 'violetneedle') AS hits;`, { json: true })[0])
        .toEqual({ catalog: count, readers: count, hits: count });
    };
    // Keep stale postings on disk while both kinds of search observe a
    // withdrawal. A failed index write cannot extend the reader's grant.
    const revokeDuringIndexFailure = async check => {
      sqlite(sharedDb, `.timeout 5000
        CREATE TRIGGER hold_posting BEFORE DELETE ON kn_text_documents WHEN OLD.doc_id=${q(id)}
        BEGIN SELECT RAISE(ABORT,'index write refused'); END;`);
      try {
        await unshare(page, reader);
        await check();
        shared(1);
      } finally {
        sqlite(sharedDb, '.timeout 5000\nDROP TRIGGER hold_posting;');
      }
      await expect.poll(() => sqlite(sharedDb, `.timeout 5000
        SELECT count(*) FROM kn_text_documents WHERE doc_id=${q(id)};`).trim(), { timeout: 30_000 }).toBe('0');
      shared(0);
    };
    await share(page, reader, 'read');
    shared(1);
    await indexed(0, 0, 0);
    expect(fs.existsSync(guestDb), 'the reader has not opened Notes yet').toBe(false);
    guest = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    await loginAsAdmin(guest, { port: PORT, ...reader });
    await openNotes(guest, node.addonId);
    const own = await newNote(guest, 'Reader copy');
    await editorReady(guest, own);
    await saveBody(guest, 'violetneedle parcel');
    await expect.poll(() => fs.existsSync(guestDb) && sqlite(guestDb, `.timeout 5000
      SELECT count(*) FROM kn_text_documents WHERE doc_id=${q(own)};`).trim(),
    { timeout: 30_000 }).toBe('1');
    await expect.poll(() => sqlite(guestDb, `.timeout 5000
      SELECT count(*) FROM kn_text WHERE kn_text MATCH 'violetneedle';`).trim(),
    { timeout: 30_000 }).toBe('1');
    await tid(guest, 'ws-tab-search').click();
    await tid(guest, 'ws-search-words').click();
    const box = guest.locator(`${SHELL} [data-testid="ws-fts-box"] input`);
    const original = await box.elementHandle();
    const titles = guest.locator(`${SHELL} [data-testid="ws-fts-list"] [data-component-id="ws-fts-title"]`);
    await box.fill('"parcel violetneedle"');
    await expect(titles).toHaveText(['Private index'], { timeout: 15_000 });
    // Materialization follows the save. An empty query result must still
    // pick up another writer's changes without the reader retyping it.
    for (const [needle, body] of [
      ['newarrival', 'violetneedle parcel violetneedle newarrival'],
      ['"new arrival"', 'violetneedle parcel violetneedle new arrival'],
    ]) {
      await box.fill(needle);
      await expect(titles).toHaveCount(0);
      await saveBody(page, body);
      await expect(titles).toHaveText(['Private index'], { timeout: 15_000 });
      expect(await original.evaluate(el => el.isConnected && document.activeElement === el)).toBe(true);
    }
    // An index marked ready can still hold an older document revision.
    // No new edit will wake it. The read itself must schedule the repair.
    const revision = () => sqlite(guestDb, `.timeout 5000
      SELECT version FROM kn_metadata WHERE id=(SELECT id FROM kn_text_documents WHERE doc_id=${q(own)});`).trim();
    const before = revision();
    expect(Number(before)).toBeGreaterThan(0);
    sqlite(guestDb, `.timeout 5000
      UPDATE kn_metadata SET version=-1 WHERE id=(SELECT id FROM kn_text_documents WHERE doc_id=${q(own)});`);
    await box.fill('"violetneedle parcel"');
    await expect(titles).toHaveText(['Reader copy', 'Private index'], { timeout: 15_000 });
    expect(revision()).toBe(before);
    const retained = await titles.first().elementHandle();
    await revokeDuringIndexFailure(async () => {
      await expect(titles).toHaveText(['Reader copy'], { timeout: 10_000 });
      expect(await original.evaluate(el => el.isConnected)).toBe(true);
      expect(await retained.evaluate(el => el.isConnected)).toBe(true);
      await expect(box).toHaveValue('"violetneedle parcel"');
      // A new query must still reach the private index. Retaining only a
      // previous hit would conceal a blocked shared-index refresh.
      await box.fill('"parcel violetneedle"');
      await expect(titles).toHaveCount(0, { timeout: 10_000 });
      await box.fill('"violetneedle parcel"');
      await expect(titles).toHaveText(['Reader copy'], { timeout: 10_000 });
    });
    await indexed(1, 0, 1);

    // Keep a single Core search open through a new grant and revocation.
    // Only the shared result can disappear. The local one keeps its native
    // action and focus even if it has changed position in the ranking.
    await tid(guest, 'ws-search-meaning').click();
    const query = tid(guest, 'ws-find-query').locator('input');
    await query.fill('violetneedle');
    await tid(guest, 'ws-find-run').click();
    const results = tid(guest, 'ws-sem-results');
    const rows = results.locator('.tf-knowledge-source');
    const ownRow = rows.filter({ has: guest.getByText('Reader copy', { exact: true }) });
    const granted = rows.filter({ has: guest.getByText('Private index', { exact: true }) });
    const open = ownRow.locator('.tf-knowledge-open button');
    await expect(open).toBeVisible({ timeout: 20_000 });
    await open.focus();
    const focused = await open.elementHandle();
    await share(page, reader, 'read');
    await expect(granted).toBeVisible({ timeout: 20_000 });
    const stale = await granted.locator('.tf-knowledge-open').elementHandle();
    await expect(rows).toHaveCount(2);
    expect(await focused.evaluate(el => el.isConnected && document.activeElement === el)).toBe(true);
    await revokeDuringIndexFailure(async () => {
      await expect(rows).toHaveCount(1, { timeout: 10_000 });
      await expect(results.locator('.tf-knowledge-title')).toHaveText('Reader copy');
      expect(await focused.evaluate(el => el.isConnected && document.activeElement === el)).toBe(true);
      expect(await stale.evaluate(el => el.isConnected)).toBe(false);
    });
    await stale.evaluate(el => el.click());
    await expect(query).toBeVisible();
    await expect(query).toHaveValue('violetneedle');
    await (await trashOpenNote(page)).click();
    await indexed(0, 0, 0);
  } finally {
    await guest?.close();
    await stopNode(node.proc);
  }
});
