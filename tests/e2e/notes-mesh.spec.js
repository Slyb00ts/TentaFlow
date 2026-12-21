// ============ File: notes-mesh.spec.js - Co-edit one document on two isolated mesh nodes. ============
const { test, expect } = require('@playwright/test');
const fs = require('node:fs');
const { buffer } = require('node:stream/consumers');
const path = require('node:path');
const { loginAsAdmin } = require('./helpers/auth');
const { api, ensureNativeApp } = require('./helpers/code-studio');
const { installAddonInstance } = require('./helpers/addon-setup');
const { homeForPort, renderConfig, startBinary, waitForServer } = require('./helpers/spawn');
const { HOST_IP, meshDriver } = require('./helpers/mesh-driver');
const {
  EDITOR, addonDb, noteView, listRow, tid, userId, createNotesUser, NOTES_PERMISSIONS, stopNode, sqlite, q, newNote, share, unshare, editorReady, openNotes,
  openShared, bodyText, caretAtEnd, peerLatency, stats, waitSaved, pasteImage, pngBytes,
  digest, zip, unpack, noteTool, text,
  folderNode, newRootFolder, dialogText, chooseProject, projectTab, savedAnswers, setTitle,
} = require('./helpers/notes-workspace');

const guest = { username: 'meshguest', password: 'Test-mesh-guest-2049!', displayName: 'Mesh Guest' };
function configurePeers(node, ids, authority) {
  sqlite(node.db, `.timeout 5000
    BEGIN IMMEDIATE;
    ${Object.values(ids).map(id => `INSERT INTO sync_nodes(node_id,public_key,trust_status,sync_profile)
      VALUES(${q(id)},${q(id)},'trusted','authority')
      ON CONFLICT(node_id) DO UPDATE SET trust_status='trusted',sync_profile='authority';`).join('\n')}
    ${authority ? `UPDATE sync_nodes SET sync_profile='standard' WHERE node_id=${q(ids.B)};` : ''}
    COMMIT;`);
}

function configureStorage(node, ids, authority) {
  sqlite(node.db, `.timeout 5000
    INSERT INTO sync_policies(policy_id,org_id,addon_id,mode,authority_node_id)
      VALUES('notes-mesh','org-default',${q(node.addonId)},
        ${q(authority ? 'authority_write' : 'replicated_by_permission')}, ${q(authority ? ids.A : null)});`);
}

function allowRemoteEditor(a, ids) {
  const user = userId(a.db, guest.username);
  const schema = sqlite(addonDb(a.port, a.addonId), `
    SELECT name FROM sqlite_schema WHERE type IN ('table','view')
      AND name NOT GLOB '__tentaflow_*' AND name NOT GLOB 'sqlite_*';`, { json: true });
  const targets = new Set(schema.map(row => row.name));
  sqlite(a.db, `.timeout 5000
    BEGIN IMMEDIATE;
    INSERT OR IGNORE INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
      VALUES ('org-default',${q(user)},'role-org-viewer',datetime('now'),'system');
    INSERT OR REPLACE INTO node_user_assignments(node_id,user_id,assignment_mode)
      VALUES (${q(ids.B)},${q(user)},'allowed');
    ${[...targets].flatMap(table => ['read', 'write'].map(action => `
      INSERT OR REPLACE INTO sync_explicit_shares(org_id,addon_id,resource_type,resource_id,subject_type,subject_id,action)
        VALUES ('org-default',${q(a.addonId)},${q(table)},'','node',${q(ids.B)},${q(action)});`)).join('\n')}
    COMMIT;`);
}

async function remoteVault(page, master, addonId) {
  // A refused sibling file must leave the authority's other partial upload alive.
  const interrupted = await page.evaluate(async addonId => {
    const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
    const uploadId = crypto.randomUUID();
    const send = (id, seq) => ApiBinary.one('addonDocumentUploadChunkRequest', {
      addonId, uploadId: id, fileStore: 'attachments', filename: 'partial.md',
      mime: 'text/markdown', totalChunks: 2, seq, bytes: new Uint8Array([65]),
    });
    await send(uploadId, 0);
    const rejected = await send(crypto.randomUUID(), 1).then(() => false, () => true);
    const { released } = await ApiBinary.one('addonDocumentUploadAbortRequest', { addonId, uploadId });
    return { rejected, released };
  }, addonId);
  expect(interrupted).toEqual({ rejected: true, released: true });
  await tid(page, 'ws-start-import').click();
  const file = Buffer.alloc(610_000, 0x7d);
  const bytes = zip({ 'Manifest.md': '# Cargo {{title}}\n\n[Freight](Freight.bin)', 'Freight.bin': file });
  const control = id => page.locator(`[data-testid="${id}"]`).first();
  await control('ws-vault-input').locator('input[type="file"]').setInputFiles({
    name: 'cargo.zip', mimeType: 'application/zip', buffer: bytes,
  });
  await expect(control('ws-vault-status')).toHaveText(`${await text(page, 'notes.vault.imported')} 1 / 1`, { timeout: 45_000 });
  const attachment = title => sqlite(master, `.timeout 5000
    SELECT a.id, a.sha256, a.note_id FROM attachments a JOIN note_view v ON v.note_id=a.note_id
    WHERE a.deleted_at IS NULL AND v.title=${q(title)};`, { json: true })[0];
  await expect.poll(() => attachment('Manifest')?.sha256, { timeout: 20_000 }).toBe(digest(file));
  const source = attachment('Manifest');
  const event = page.waitForEvent('download', { timeout: 45_000 });
  await control('ws-vault-export').click();
  const files = unpack(await buffer(await (await event).createReadStream()));
  expect(files[`_attachments/${source.note_id}/Freight.bin`]).toBe(source.sha256);
  expect(files['Manifest.md']).toContain(`_attachments/${source.note_id}/Freight.bin`);
  await page.keyboard.press('Escape');
  await expect(control('ws-vault-modal')).not.toHaveAttribute('open');

  await listRow(page, source.note_id).click();
  await editorReady(page, source.note_id);
  await tid(page, 'ws-properties').click();
  await control('ws-prop-template').locator('tf-toggle').click();
  await control('ws-prop-save').click();
  await expect(control('ws-prop-save')).not.toBeVisible();
  await noteTool(page, 'templates');
  await control('ws-tpl-title').locator('input').fill('Departure');
  await control('ws-tpl-option-0').click();
  await expect.poll(() => attachment('Departure')?.sha256, { timeout: 30_000 }).toBe(source.sha256);
  const copy = attachment('Departure');
  expect(copy.id).not.toBe(source.id);
  await expect.poll(() => noteView(master, copy.note_id)?.content, { timeout: 30_000 }).toContain(`att:${copy.id}`);
}

async function remoteSession({ a, b, A, B, doc, session }) {
  const master = addonDb(a.port, a.addonId);
  const gateway = addonDb(b.port, b.addonId);
  function noLocalCopy() {
    expect(sqlite(gateway, `.timeout 5000
      SELECT (SELECT count(*) FROM notes)
        + (SELECT count(*) FROM folders)
        + (SELECT count(*) FROM note_updates)
        + (SELECT count(*) FROM note_versions)
        + (SELECT count(*) FROM attachments)
        + (SELECT count(*) FROM __tentaflow_collab_receipts)
        + (SELECT count(*) FROM note_view)
        + (SELECT count(*) FROM __tentaflow_collab_pending)
        + (SELECT count(*) FROM __tentaflow_collab_state)
        + (SELECT count(*) FROM __tentaflow_collab_clients);`).trim(), 'no note data on gateway').toBe('0');
    const root = path.dirname(gateway);
    for (const dir of ['blobs', 'staging']) {
      const storage = path.join(root, 'files', dir);
      if (!fs.existsSync(storage)) continue;
      expect(fs.readdirSync(storage, { recursive: true, withFileTypes: true })
        .some(entry => entry.isFile()), 'the gateway must not retain an attachment or upload').toBe(false);
    }
    const knowledge = path.join(root, 'knowledge', 'notes');
    if (fs.existsSync(knowledge)) {
      for (const file of fs.readdirSync(knowledge, { recursive: true })) {
        if (path.basename(file) !== 'knowledge.db') continue;
        const index = path.join(knowledge, file);
        if (sqlite(index, ".timeout 5000\nSELECT count(*) FROM sqlite_schema WHERE name='kn_text_documents';").trim() !== '1') continue;
        expect(sqlite(index, '.timeout 5000\nSELECT count(*) FROM kn_text_documents;').trim(),
          'a local index must not retain note bodies from a remote store').toBe('0');
      }
    }
  }
  noLocalCopy();
  await Promise.all([caretAtEnd(A), caretAtEnd(B)]);
  await expect(A.locator(`${EDITOR} .ProseMirror-yjs-cursor`).first()).toContainText(guest.displayName, { timeout: 20000 });
  await B.keyboard.insertText(' saved on A');
  await waitSaved(B);
  await expect.poll(() => bodyText(A)).toBe('Start saved on A');
  await expect.poll(() => noteView(master, doc)?.content.trimEnd()).toBe('Start saved on A');
  await expect(listRow(B, doc)).toContainText('Start saved on A', { timeout: 15000 });
  noLocalCopy();
  const handle = () => B.evaluate(sel => document.querySelector(sel)?.entry?.handle ?? null, EDITOR);
  const old = await handle();
  expect(old).toBeGreaterThan(0);
  // Interrupt a second save while the gateway and its dashboard stay live.
  await caretAtEnd(B);
  await B.keyboard.insertText(' across restart');
  const exited = new Promise(resolve => a.proc.once('exit', (_code, signal) => resolve(signal)));
  expect(a.proc.kill('SIGKILL')).toBe(true);
  expect(await exited).toBe('SIGKILL');
  a.proc = null;
  await expect.poll(handle, { timeout: 30000 }).toBeNull();
  noLocalCopy();
  a.proc = startBinary({ port: a.port, db: a.db, keepDb: true, configFile: a.configFile });
  await waitForServer(a.port, 90000);
  await expect.poll(async () => {
    const current = await handle();
    return !!current && current !== old;
  }, { timeout: 70000, message: 'same panel must re-open over the new mesh connection' }).toBe(true);
  await waitSaved(B);
  await expect.poll(() => noteView(master, doc)?.content.trimEnd(), { timeout: 20000 }).toBe('Start saved on A across restart');
  await B.evaluate(({ sel, old }) => document.querySelector(sel).entry.store.client.send({ kind: 'leave', handle: old }), { sel: EDITOR, old });
  await caretAtEnd(B);
  await B.keyboard.insertText(' after stale leave');
  await waitSaved(B);
  await expect.poll(() => noteView(master, doc)?.content.trimEnd(), { timeout: 20000 }).toBe('Start saved on A across restart after stale leave');
  await pasteImage(B, pngBytes(160, 90), 'mesh.png');
  const image = B.locator(`${EDITOR} .tf-rich-editor__image-img`).first();
  await expect(image).toHaveAttribute('src', /^blob:/, { timeout: 30000 });
  await waitSaved(B);
  await expect.poll(() => noteView(master, doc)?.content, { timeout: 20000 }).toMatch(/\]\(att:[0-9a-f]{64}\)/);
  expect(sqlite(master, `SELECT count(*) FROM attachments WHERE note_id=${q(doc)} AND deleted_at IS NULL;`).trim()).toBe('1');
  // A new connection cannot reuse the original upload or its read grant.
  await B.reload();
  await editorReady(B, doc);
  await expect(image).toHaveAttribute('src', /^blob:/, { timeout: 30000 });
  await expect.poll(() => image.evaluate(el => [el.naturalWidth, el.naturalHeight])).toEqual([160, 90]);
  noLocalCopy();
  await A.close();
  const owner = await session();
  await loginAsAdmin(owner, { port: a.port });
  await openNotes(owner, a.addonId);
  await listRow(owner, doc).click();
  await editorReady(owner, doc);
  const search = await session();
  await loginAsAdmin(search, { port: b.port, ...guest });
  await openNotes(search, b.addonId);
  await tid(search, 'ws-tab-search').click();
  await tid(search, 'ws-search-words').click();
  const draft = await test.step('a blocked shared index does not hide private results through a gateway', async () => {
    const shared = path.join(path.dirname(master), 'knowledge', 'notes', 'shared', 'knowledge.db');
    const postings = () => sqlite(shared, ".timeout 5000\nSELECT count(*) FROM kn_text WHERE kn_text MATCH 'remote';").trim();
    await expect.poll(postings, { timeout: 20_000 }).toBe('1');
    sqlite(shared, `.timeout 5000
      CREATE TRIGGER hold_posting BEFORE DELETE ON kn_text_documents WHEN OLD.doc_id=${q(doc)}
      BEGIN SELECT RAISE(ABORT,'index write refused'); END;`);
    try {
      await unshare(owner, guest);
      await expect.poll(async () => (await bodyText(B)) ?? '', { timeout: 15000 }).not.toContain('Start');
      await expect(listRow(B, doc)).toHaveCount(0, { timeout: 15000 });
      await tid(B, 'ws-views-nav').locator('[data-item-id="all"]').click();
      const draft = await newNote(B, 'Remote draft');
      await editorReady(B, draft);
      await B.keyboard.insertText('First save');
      await waitSaved(B);
      await expect.poll(() => noteView(master, draft)?.content.trimEnd(), { timeout: 20000 }).toBe('First save');
      await expect(listRow(B, draft)).toContainText('Remote draft', { timeout: 15000 });
      await expect(listRow(B, draft)).toContainText('First save', { timeout: 15000 });
      await tid(search, 'ws-fts-box').locator('input').fill('"Remote"');
      await expect(tid(search, 'ws-fts-list').locator('[data-component-id="ws-fts-title"]'))
        .toHaveText(['Remote draft'], { timeout: 15_000 });
      expect(postings()).toBe('1');
      noLocalCopy();
      return draft;
    } finally {
      sqlite(shared, '.timeout 5000\nDROP TRIGGER hold_posting;');
    }
  });
  await test.step('a folder delta from a second panel preserves the active editor and row', async () => {
    // Only the second panel writes. Its owner must see the folder in the
    // first panel without replacing that panel's note row or editor.
    const other = await session();
    await loginAsAdmin(other, { port: b.port, ...guest });
    await openNotes(other, b.addonId);
    const row = await listRow(B, draft).elementHandle();
    const editor = await B.locator(EDITOR).elementHandle();
    await newRootFolder(other);
    await dialogText(other, 'Remote folder');
    await expect(folderNode(B, 'Remote folder')).toHaveCount(1, { timeout: 15000 });
    expect(await row.evaluate(el => el.isConnected)).toBe(true);
    expect(await editor.evaluate(el => el.isConnected)).toBe(true);
    await other.close();
  });
  await tid(B, 'btn-share-open').click();
  await expect(tid(B, 'share-modal')).toHaveAttribute('open');
  // This account has no project grant. Saving a draft must not enable one.
  await expect(tid(B, 'ws-note-project')).not.toBeVisible();
  await B.keyboard.press('Escape');
  await expect(tid(B, 'share-modal')).not.toHaveAttribute('open');
  await test.step('project pages track the authority while the gateway keeps no document bodies', async () => {
    const studio = await session();
    await loginAsAdmin(studio, { port: b.port, ...guest });
    const name = 'Remote Atlas';
    const { projectId } = await api(studio, 'projectStudioProjectCreateRequest', {
      name, keyPrefix: 'RMT', template: 'custom', modules: ['knowledge', 'chat'], members: [],
    });
    expect(projectId).toBeTruthy();
    await expect(tid(B, 'ws-note-project')).toBeVisible({ timeout: 15_000 });
    const editor = await B.locator(EDITOR).elementHandle();
    await chooseProject(B, 'ws-note-project', name);
    await expect(tid(B, 'ws-note-project')).toContainText(name);
    expect(await editor.evaluate(el => el.isConnected)).toBe(true);
    await projectTab(studio, projectId);
    const row = studio.locator('#ps-notes-table tbody tr[data-idx]');
    await expect(row).toContainText('Remote draft', { timeout: 20_000 });
    const saved = await savedAnswers(studio, b, projectId, draft, 'Remote draft', 'First save');
    await expect.poll(() => saved.history(studio), { timeout: 20_000 })
      .toEqual(['Cited answer', 'Uncited answer']);
    await expect.poll(saved.preview).toBe('Uncited answer');
    const mounted = await studio.locator('#ps-notes-filter input').elementHandle();
    await setTitle(B, 'Renamed at the authority');
    await waitSaved(B);
    await expect(row).toContainText('Renamed at the authority', { timeout: 20_000 });
    const menu = tid(B, 'ws-meta-menu');
    await menu.locator('tf-button').first().click();
    await menu.locator('tf-menu-item[action="unlink"]').click();
    await tid(B, 'ws-dlg-submit').click();
    await expect(row).toHaveCount(0, { timeout: 20_000 });
    await expect.poll(() => saved.history(studio), { timeout: 20_000 }).toEqual([]);
    await expect.poll(saved.preview).toBe('');
    expect(await mounted.evaluate(el => el.isConnected)).toBe(true);
    noLocalCopy();
    await studio.close();
  });
  await tid(search, 'ws-fts-box').locator('input').fill('"First save"');
  await expect(tid(search, 'ws-fts-list').locator('[data-component-id="ws-fts-title"]'))
    .toHaveText(['Renamed at the authority'], { timeout: 20_000 });
  await tid(search, 'ws-search-meaning').click();
  await tid(search, 'ws-find-query').locator('input').fill('First');
  await tid(search, 'ws-find-run').click();
  const result = tid(search, 'ws-sem-results').locator('.tf-knowledge-source');
  await expect(result).toContainText('Renamed at the authority', { timeout: 20_000 });
  const mountedResult = await result.elementHandle();
  const map = await session();
  await loginAsAdmin(map, { port: b.port, ...guest });
  await openNotes(map, b.addonId);
  await tid(map, 'ws-tab-graph').click();
  const graph = tid(map, 'ws-graph-view').locator('tf-relation-graph');
  await expect(graph).toBeVisible({ timeout: 20_000 });
  const title = () => graph.evaluate((el, id) => el.nodes.find(n => n.docId === id)?.label, draft);
  await expect.poll(title).toBe('Renamed at the authority');
  const mountedGraph = await graph.locator('.tf-graph-overlay').elementHandle();
  const indexing = tid(map, 'ws-graph-index').getByRole('switch');
  await expect(indexing).toHaveAttribute('aria-checked', 'true');
  await indexing.click();
  const settings = node => sqlite(node.db, ".timeout 5000\nSELECT value FROM settings WHERE key LIKE 'knowledge.graph.%';").trim();
  await expect.poll(() => settings(a)).toBe('0');
  expect(settings(b)).toBe('');
  await setTitle(B, 'Remote search follows edits');
  await waitSaved(B);
  await expect(result).toContainText('Remote search follows edits', { timeout: 20_000 });
  await expect.poll(title, { timeout: 20_000 }).toBe('Remote search follows edits');
  expect(await mountedGraph.evaluate(el => el.isConnected)).toBe(true);
  expect(await mountedResult.evaluate(el => el.isConnected)).toBe(true);
  await tid(search, 'ws-find-ask').click();
  const noModel = await search.evaluate(async () => (await import('/js/i18n.js')).I18n.t('knowledgeView.no_model'));
  await expect(tid(search, 'ws-sem-results').locator('.tf-knowledge-status'))
    .toHaveText(noModel, { timeout: 20_000 });
  await expect(result).toContainText('Remote search follows edits');
  await test.step('the authority imports, exports and copies attachments without staging them on the gateway', async () => {
    const vault = await session();
    await loginAsAdmin(vault, { port: b.port, ...guest });
    await openNotes(vault, b.addonId);
    await remoteVault(vault, master, b.addonId);
    noLocalCopy();
    await vault.close();
  });
  noLocalCopy();
  await tid(B, 'btn-share-open').click();
  await expect(tid(B, 'share-modal')).toHaveAttribute('open');
  // Revoking the node assignment closes the whole remote panel, including
  // its list and the draft it now owns. No further edit has to wake it.
  sqlite(a.db, `.timeout 5000
    UPDATE node_user_assignments SET valid_until=datetime('now')
    WHERE user_id=${q(userId(a.db, guest.username))} AND valid_until IS NULL;`);
  await expect(tid(B, 'ws-new-note')).toHaveCount(0, { timeout: 15000 });
  await expect(listRow(B, draft)).toHaveCount(0);
  await expect(tid(B, 'share-modal')).toHaveCount(0);
  await expect(B.locator(EDITOR)).toHaveCount(0);
  await expect(result).toHaveCount(0, { timeout: 15_000 });
  await expect(graph).toHaveCount(0, { timeout: 15_000 });
  await map.close();
  await search.close();
  noLocalCopy();
}

test('two nodes exchange cursors and durable edits within 500 ms p95', async ({ browser }) => {
  await runMesh(browser, { A: { port: 18983 }, B: { port: 18984 } }, false);
});

test('a remote authority persists edits through a restart, rejects a stale handle and revokes access without a local copy', async ({ browser }) => {
  await runMesh(browser, { A: { port: 19014 }, B: { port: 19015 } }, true);
});

async function runMesh(browser, configs, authority) {
  test.skip(!HOST_IP, 'no routable IPv4 address on this host');
  expect(process.env.TENTAFLOW_HOME, 'mesh requires isolated node homes').toBeUndefined();
  test.setTimeout(300_000);
  const pages = {};
  const ids = {};
  const sessions = [];
  async function session() {
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    sessions.push(page);
    return page;
  }
  const nodes = [];
  const { callOk, pairNodes, waitForTrust } = meshDriver(pages, configs);
  try {
    for (const [name, { port }] of Object.entries(configs)) {
      fs.rmSync(homeForPort(port), { recursive: true, force: true });
      const db = `/tmp/e2e-notes-mesh-${port}.db`;
      const node = { name, port, db };
      nodes.push(node);
      const configFile = renderConfig(`/tmp/notes-mesh-${port}.toml`, port);
      fs.writeFileSync(configFile, fs.readFileSync(configFile, 'utf8')
        .replace('[mesh]\nenabled = false', '[mesh]\nenabled = true'));
      node.configFile = configFile;
      node.proc = startBinary({ port, db, configFile });
      await waitForServer(port, 90000);
      pages[name] = await session();
      await loginAsAdmin(pages[name], { port });
      ids[name] = (await callOk(name, 'meshIdentityRequest', {}, { one: true })).nodeId;
    }
    expect(ids.A).not.toBe(ids.B);
    // The first install predates pairing and must survive the joiner's
    // inbox reset. The second travels as a live change after adoption.
    const permissions = authority ? [...NOTES_PERMISSIONS, 'projects.read', 'knowledge.federate'] : NOTES_PERMISSIONS;
    const install = () => installAddonInstance(pages.A, {
      packageId: 'notes', displayName: 'Notatki notes-mesh', permissions,
    });
    let addonId;
    if (!authority) addonId = await install();
    expect(await pairNodes('A', 'B', ids)).toBe(true);
    expect(await waitForTrust('A', ids.B)).toBe(true);
    expect(await waitForTrust('B', ids.A)).toBe(true);
    const [a, b] = nodes;
    // Live replication can deliver the addon even when the initial import failed.
    await expect.poll(() => sqlite(b.db, `.timeout 5000
      SELECT json_extract(value, '$.phase') FROM settings
      WHERE key='baseline_adopt_state' AND json_extract(value, '$.peer')=${q(ids.A)};`).trim(), {
      timeout: 30000, message: 'B must complete the baseline import from A',
    }).toBe('Completed');
    for (const node of nodes) configurePeers(node, ids, authority);
    if (authority) addonId = await install();
    for (const node of nodes) {
      node.addonId = addonId;
      configureStorage(node, ids, authority);
    }
    await createNotesUser(pages.B, guest);
    await expect.poll(() => sqlite(a.db, `SELECT count(*) FROM user_accounts WHERE username=${q(guest.username)};`).trim(), { timeout: 30000 }).toBe('1');
    // The local administrator must approve executable code on each node.
    const version = sqlite(a.db, `SELECT package_version FROM addons WHERE addon_id=${q(a.addonId)};`).trim();
    await expect.poll(() => sqlite(b.db, `.timeout 5000
      SELECT package_version FROM addons WHERE addon_id=${q(b.addonId)}
        AND (SELECT count(*) FROM addon_permission_defaults WHERE addon_id=${q(b.addonId)}
          AND grant_mode='allow' AND permission_id IN (${permissions.map(q).join(',')}))=${permissions.length};`).trim(),
      { timeout: 30000, message: 'B must receive the installed instance and its permission defaults' }).toBe(version);
    const approval = await callOk('B', 'addonInstanceUpdateRequest', { addonId: b.addonId, targetVersion: version });
    expect(approval.ok, approval.error).toBe(true);
    if (authority) {
      allowRemoteEditor(a, ids);
      await ensureNativeApp(pages.B, 'projekty');
      await api(pages.B, 'projectStudioCreatorGrantSetRequest', {
        userId: userId(b.db, guest.username), granted: true,
      });
    }
    // The setup page loaded the launcher before the package was installed.
    const A = await session();
    await loginAsAdmin(A, { port: a.port });
    let B = await session();
    await loginAsAdmin(B, { port: b.port, ...guest });
    await openNotes(A, a.addonId);
    const doc = await newNote(A, authority ? 'Remote outline' : 'Mesh');
    await editorReady(A, doc);
    await A.keyboard.type('Start');
    await waitSaved(A);
    if (authority) {
      // The gateway panel has no room, document handle or local replica.
      // Only a targeted authority signal can make the new grant visible.
      await openNotes(B, a.addonId);
      await expect(listRow(B, doc)).toHaveCount(0);
    }
    await share(A, guest, 'write');
    if (authority) await expect(listRow(B, doc)).toBeVisible({ timeout: 20000 });
    else await openNotes(B, a.addonId);
    await openShared(B, doc);
    await expect.poll(() => bodyText(B)).toBe('Start');
    if (authority) return await remoteSession({ a, b, A, B, doc, session });
    const sharedDb = path.join(path.dirname(addonDb(b.port, b.addonId)), 'knowledge', 'notes', 'shared', 'knowledge.db');
    const sharedOnB = (count) => expect.poll(() => {
      if (!fs.existsSync(sharedDb)) return null;
      return sqlite(sharedDb, `.timeout 5000
        SELECT count(*) FROM kn_text_documents d
        JOIN kn_text_readers r ON r.id=d.id WHERE d.doc_id=${q(doc)};`).trim();
    }, { timeout: 30000, message: 'B must apply the signed share from A and its revocation' }).toBe(String(count));
    await sharedOnB(1);
    await caretAtEnd(A);
    await caretAtEnd(B);
    await expect(A.locator(`${EDITOR} .ProseMirror-yjs-cursor`).first()).toContainText(guest.displayName, { timeout: 20000 });
    const timings = stats(await peerLatency(A, B));
    console.log('[notes-mesh]', timings);
    await Promise.all([caretAtEnd(A), caretAtEnd(B)]);
    await Promise.all([A.keyboard.insertText(' left'), B.keyboard.insertText(' right')]);
    await Promise.all([waitSaved(A), waitSaved(B)]);
    await expect.poll(async () => {
      const [x, y] = await Promise.all([bodyText(A), bodyText(B)]);
      return x === y && x.includes('left') && x.includes('right');
    }, { timeout: 15000 }).toBe(true);
    const merged = await bodyText(A);
    async function persisted(node, expected) {
      const db = addonDb(node.port, node.addonId);
      await expect.poll(() => noteView(db, doc)?.content.trimEnd(), { timeout: 20000 }).toBe(expected);
    }
    await Promise.all(nodes.map(node => persisted(node, merged)));
    // Restart the second node in isolation so both ledgers diverge without
    // cutting either editor off from its own local database.
    await pages.B.close();
    async function restartGuest(configFile) {
      await B.close();
      await stopNode(b.proc);
      b.proc = startBinary({ port: b.port, db: b.db, keepDb: true, configFile });
      await waitForServer(b.port, 90000);
      B = await session();
      await loginAsAdmin(B, { port: b.port, ...guest });
      await openNotes(B, b.addonId);
      await openShared(B, doc);
    }
    await restartGuest(renderConfig(`/tmp/notes-isolated-${b.port}.toml`, b.port));
    await expect.poll(() => bodyText(B)).toBe(merged);
    await Promise.all([caretAtEnd(A), caretAtEnd(B)]);
    await Promise.all([A.keyboard.insertText(' alpha'), B.keyboard.insertText(' beta')]);
    await Promise.all([waitSaved(A), waitSaved(B)]);
    await Promise.all([persisted(a, merged + ' alpha'), persisted(b, merged + ' beta')]);
    await restartGuest(b.configFile);
    await expect.poll(async () => {
      const [x, y] = await Promise.all([bodyText(A), bodyText(B)]);
      return x === y && [merged + ' alpha beta', merged + ' beta alpha'].includes(x);
    }, { timeout: 45000 }).toBe(true);
    const restored = await bodyText(A);
    await Promise.all(nodes.map(node => persisted(node, restored)));
    await unshare(A, guest);
    await expect.poll(async () => (await bodyText(B)) ?? '', { timeout: 15000 }).not.toContain('Start');
    await sharedOnB(0);
    // A replayed parent INSERT can conflict even when both Yjs views converge.
    for (const node of nodes) {
      const db = addonDb(node.port, node.addonId);
      expect(sqlite(db, "SELECT count(*) FROM __tentaflow_sync_conflicts WHERE status='open';").trim(), node.name).toBe('0');
    }
    expect(timings.p95).toBeLessThan(500);
  } finally {
    await Promise.allSettled(sessions.map(page => page.close()));
    await Promise.all(nodes.map(n => stopNode(n.proc)));
    // A remote panel can still be waiting on a query during SIGTERM.
    // The test runner otherwise treats a panic on shutdown as success.
    for (const { proc, name } of nodes) {
      if (proc) expect.soft(proc.exitCode, name + ' exited with ' + proc.signalCode).toBe(0);
    }
  }
}
