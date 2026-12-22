// ============ File: notes-vault.spec.js - Markdown vault round trip through both WASM modules and a live node ============

const { buffer } = require('node:stream/consumers');
const { test, expect } = require('@playwright/test');
const { binaryExists } = require('./helpers/spawn');
const { loginAsAdmin } = require('./helpers/auth');
const { collectConsoleErrors, diagnostics } = require('./helpers/addon-setup');
const {
  EDITOR, addonDb, contentBox, dialogText, editorView, folderMenu, freshNotesNode, listRow, newRootFolder,
  digest, zip, unpack, noteTool, noteTiming, openNotes, pasteImage, pngBytes, saveBody, seedNotes, setMode, setRecipient, setTitle, sqlite,
  stopNode, tabsView, text, tid, titleBox, waitSaved,
} = require('./helpers/notes-workspace');

const PORT = 18763;
const reader = { username: 'other', password: 'Wspol-B-pass-w0rd-1', displayName: 'Drugi autor' };
const image = pngBytes(16, 10);
const binary = Buffer.alloc(610_000, 0x7d);
let node;
let db;

// Python's standard library is independent of the node's ZIP implementation.
// Store the larger blob without compression to cross upload and read boundaries.
function fixture() {
  const files = {
    'Sejf/Projekty/Start.md': [
      '---', 'tags: [Praca, Dom/Rodzina]', 'status: open', '---',
      '[[../Plan#Cel|Zobacz plan]] #pilne', '', '![[obraz test.png|120]]',
      '', '[Zasób](../Media/plik.bin)', '', '[Stary plik](att:retired-file)', '', '`![[kod.png]]`',
    ].join('\n'),
    'Sejf/Plan.md': '---\ntitle: Plan działań\naliases: [Harmonogram]\n---\n# Cel\n\n[[Projekty/Start]]',
    'Sejf/.obsidian/cache.md': 'Private settings',
    '__MACOSX/._Plan.md': 'System metadata',
    'Sejf/Media/obraz test.png': image,
    'Sejf/Media/plik.bin': binary,
  };
  return zip(files);
}

test.beforeAll(async ({ browser }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(240_000);
  node = await freshNotesNode(browser, {
    port: PORT,
    label: 'notes-vault',
    users: [reader],
    seed: (path, users) => {
      const now = Math.floor(Date.now() / 1000);
      seedNotes(path, [
        { id: 'note_shared', owner: users.other, title: 'Shared', content: 'FORBIDDEN [Plik](att:retired-file)', created: now, updated: now, shares: [{ type: 'user', id: users.admin }] },
        { id: 'note_hidden', owner: users.other, title: 'Private item', content: 'FORBIDDEN', created: now, updated: now },
        { id: 'note_deleted', owner: users.admin, title: 'Deleted', content: 'FORBIDDEN', created: now, updated: now, deleted: now },
      ]);
    },
  });
  db = addonDb(PORT, node.addonId);
});

test.afterAll(async () => stopNode(node?.proc));
test.use({ locale: 'pl-PL', timezoneId: 'Pacific/Kiritimati', viewport: { width: 1440, height: 900 } });

test('imports privately past a shared folder and exports only live owned notes with usable local links', async ({ page }) => {
  test.setTimeout(150_000);
  const errors = collectConsoleErrors(page);
  await loginAsAdmin(page, { port: PORT });
  await openNotes(page, node.addonId);
  await newRootFolder(page);
  await dialogText(page, 'Sejf');
  await folderMenu(page, 'Sejf', 'share');
  await setRecipient(page, reader, 'read');
  await tid(page, 'ws-start-import').click();
  const status = page.locator('[data-testid="ws-vault-status"]').first();
  const picker = page.locator('[data-testid="ws-vault-input"] input[type="file"]').first();
  const imported = await noteTiming(page, 'import-two', {
    event: 'change', selector: '[data-testid="ws-vault-status"]', contains: '2 / 2',
  });
  await picker.setInputFiles({ name: 'sejf.zip', mimeType: 'application/zip', buffer: fixture() });
  await expect(status).toHaveText(`${await text(page, 'notes.vault.imported')} 2 / 2`, { timeout: 45_000 });

  await imported();
  const rows = (sql) => sqlite(db, sql, { json: true });
  const start = () => rows(`
    SELECT n.id, v.content, f.name AS folder, p.name AS parent
    FROM notes n JOIN note_view v ON v.note_id=n.id
    JOIN folders f ON n.folder_id=f.id JOIN folders p ON p.id=f.parent_id
    WHERE v.title='Start' AND v.content_state IS NOT NULL AND n.deleted_at IS NULL
  `)[0];
  await expect.poll(start, { timeout: 30_000 }).toMatchObject({ folder: 'Projekty', parent: 'Sejf (2)' });
  expect(rows(`
    SELECT f.name, count(s.note_id) AS grants FROM note_view v JOIN notes n ON n.id=v.note_id
    JOIN folders f ON f.id=n.folder_id LEFT JOIN effective_note_shares s ON s.note_id=n.id AND s.revoked=0
    WHERE v.title IN ('Start','Plan działań') GROUP BY n.id ORDER BY v.title
  `)).toEqual([{ name: 'Sejf (2)', grants: 0 }, { name: 'Projekty', grants: 0 }]);
  await expect.poll(() => rows('SELECT count(*) AS n FROM note_import_paths')).toEqual([{ n: 0 }]);
  const { id, content } = start();
  expect(content).toContain('[[Sejf/Plan#Cel|Zobacz plan]]');
  expect(content).toMatch(/!\[obraz test\.png\]\(att:[0-9a-f]{64}\)/);
  expect(content).toMatch(/\[Zasób\]\(att:[0-9a-f]{64}\)/);
  expect(rows(`SELECT name FROM attachments WHERE note_id='${id}' AND deleted_at IS NULL ORDER BY name`))
    .toEqual([{ name: 'obraz test.png' }, { name: 'plik.bin' }]);
  await expect.poll(() => rows(`SELECT tag FROM note_tags WHERE note_id='${id}' ORDER BY tag`).map((r) => r.tag))
    .toEqual(['dom/rodzina', 'pilne', 'praca']);
  await expect.poll(() => rows(`
    SELECT v.title FROM note_wikilinks w JOIN note_title_aliases a ON a.title_norm=w.target_norm
    JOIN note_view v ON v.note_id=a.note_id WHERE w.src_note_id='${id}'
  `)).toEqual([{ title: 'Plan działań' }]);

  const packed = await noteTiming(page, 'export-two', { file: 'notes.zip' });
  const event = page.waitForEvent('download', { timeout: 45_000 });
  await page.locator('[data-testid="ws-vault-export"]').first().click();
  const download = await event;
  expect(download.suggestedFilename()).toBe('notes.zip');
  await packed();
  const files = unpack(await buffer(await download.createReadStream()));
  const destination = `_attachments/${id}/`;
  expect(Object.keys(files).sort()).toEqual([
    'Sejf (2)/Plan.md', 'Sejf (2)/Projekty/Start.md', `${destination}obraz test.png`, `${destination}plik.bin`,
  ].sort());
  expect(files[`${destination}obraz test.png`]).toBe(digest(image));
  expect(files[`${destination}plik.bin`]).toBe(digest(binary));
  expect(files['Sejf (2)/Plan.md']).toContain('title: Plan działań');
  expect(files['Sejf (2)/Plan.md']).toContain('Harmonogram');
  expect(files['Sejf (2)/Plan.md']).toContain('[[Sejf (2)/Projekty/Start]]');
  const body = files['Sejf (2)/Projekty/Start.md'];
  expect(body).toContain(`../../${destination}obraz%20test.png`);
  expect(body).toContain(`../../${destination}plik.bin`);
  expect(body).toContain('[[Sejf (2)/Plan#Cel|Zobacz plan]]');
  expect(body).toContain('dom/rodzina');
  expect(body).toContain('status: open');
  expect(body).toContain('Stary plik');
  expect(body).not.toContain('att:');

  await page.keyboard.press('Escape');
  await expect(tid(page, 'ws-vault-modal')).not.toHaveAttribute('open');
  await listRow(page, id).click();
  await expect.poll(async () => (await editorView(page)).title).toBe('Start');
  await setMode(page, 'reading');
  const file = contentBox(page).locator('a[data-attachment]').filter({ hasText: 'Zasób' });
  await expect(file).toBeVisible();
  expect(await file.getAttribute('href')).toBeNull();
  const clicked = await noteTiming(page, 'attachment-610000', { file: 'plik.bin' });
  const request = page.waitForEvent('download', { timeout: 30_000 });
  await file.click();
  const asset = await request;
  await clicked();
  expect(asset.suggestedFilename()).toBe('plik.bin');
  expect(digest(await buffer(await asset.createReadStream()))).toBe(digest(binary));
  await contentBox(page).locator('.tf-rich-editor__wikilink').filter({ hasText: 'Zobacz plan' }).click();
  await tid(page, 'ws-status-open-link').click();
  await expect.poll(async () => (await editorView(page)).title, { timeout: 20_000 }).toBe('Plan działań');
  expect(errors, diagnostics(errors, node.proc)).toEqual([]);
});

test('editing metadata leaves the editor mounted, template files get a fresh scope and today is opened once', async ({ page }) => {
  test.setTimeout(150_000);
  const errors = collectConsoleErrors(page);
  await loginAsAdmin(page, { port: PORT });
  await openNotes(page, node.addonId);
  const rows = (sql) => sqlite(db, sql, { json: true });
  const control = (id) => page.locator(`[data-testid="${id}"]`).first();
  const day = await page.evaluate(() => {
    const d = new Date();
    return [d.getFullYear(), String(d.getMonth() + 1).padStart(2, '0'), String(d.getDate()).padStart(2, '0')].join('-');
  });

  await tid(page, 'ws-new-note').click();
  await expect.poll(async () => (await editorView(page)).title).toBe('');
  const source = (await tabsView(page)).active;
  await setTitle(page, 'Brief');
  await saveBody(page, 'Spotkanie {{title}} na {{date}}');
  await page.keyboard.press('Enter');
  await pasteImage(page, image, 'logo.png');
  const img = page.locator(`${EDITOR} .tf-rich-editor__image-img`).first();
  await expect(img).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });
  await waitSaved(page);
  const attachment = (id) => rows(`SELECT id,sha256 FROM attachments WHERE note_id='${id}' AND deleted_at IS NULL`)[0];
  const sourceFile = attachment(source);
  const body = (id) => rows(`SELECT content FROM note_view WHERE note_id='${id}'`)[0]?.content;
  await expect.poll(() => body(source), { timeout: 30_000 }).toContain(`att:${sourceFile.id}`);
  const editor = await page.locator(EDITOR).first().elementHandle();
  await tid(page, 'ws-ed-pin').click();
  await expect(tid(page, 'ws-ed-unpin')).toBeVisible();
  await tid(page, 'ws-properties').click();
  await control('ws-prop-icon').locator('input').fill('📓');
  await control('ws-prop-status').locator('input').fill('Aktywna');
  const dayCell = control('ws-prop-date').locator(`[data-date="${day}"]`);
  await dayCell.click();
  await control('ws-prop-clear-date').click();
  await expect(control('ws-prop-clear-date')).toBeHidden();
  await dayCell.click();
  await control('ws-prop-template').locator('tf-toggle').click();
  await control('ws-prop-add').click();
  await control('ws-prop-key-0').locator('input').fill('Zespół');
  await control('ws-prop-value-0').locator('input').fill('Finanse');
  await control('ws-prop-save').click();
  await expect(control('ws-prop-save')).not.toBeVisible();
  const props = (id) => JSON.parse(rows(`SELECT props_json FROM notes WHERE id='${id}'`)[0].props_json);
  const fields = { icon: '📓', status: 'Aktywna', date: day, properties: { Zespół: 'Finanse' } };
  expect(props(source)).toMatchObject({ ...fields, template: true });
  await expect(listRow(page, source).locator('[data-testid="ws-row-icon"]')).toHaveText('📓');
  expect(await editor.evaluate((e) => e.isConnected)).toBe(true);

  await noteTool(page, 'templates');
  await control('ws-tpl-title').locator('input').fill('Budżet');
  await control('ws-tpl-option-0').click();
  await expect.poll(async () => (await editorView(page)).title, { timeout: 30_000 }).toBe('Budżet');
  const copy = (await tabsView(page)).active;
  expect(copy).not.toBe(source);
  expect(props(copy)).toMatchObject(fields);
  expect(props(copy)).not.toHaveProperty('template');
  const newFile = attachment(copy);
  expect(newFile.sha256).toBe(sourceFile.sha256);
  expect(newFile.id).not.toBe(sourceFile.id);
  await expect.poll(() => body(copy), { timeout: 30_000 }).toContain(`att:${newFile.id}`);
  expect(body(copy)).toContain(`Spotkanie Budżet na ${day}`);
  expect(body(copy)).not.toContain(sourceFile.id);
  await expect(img).toHaveAttribute('src', /^blob:/, { timeout: 30_000 });

  await noteTool(page, 'daily');
  await expect.poll(async () => (await editorView(page)).title, { timeout: 30_000 }).toBe(day);
  const daily = (await tabsView(page)).active;
  await saveBody(page, 'Dzisiejsze ustalenia');
  await listRow(page, source).click();
  await expect.poll(async () => (await editorView(page)).title).toBe('Brief');
  await noteTool(page, 'daily');
  await expect.poll(async () => (await tabsView(page)).active).toBe(daily);
  expect(rows(`SELECT id FROM notes WHERE json_extract(props_json,'$.daily')='${day}'`)).toEqual([{ id: daily }]);
  await expect.poll(() => body(daily), { timeout: 30_000 }).toContain('Dzisiejsze ustalenia');
  expect(errors, diagnostics(errors, node.proc)).toEqual([]);
});

test('stopping an import discards accepted uploads from the same selection and permits a fresh pick', async ({ page }) => {
  test.setTimeout(90_000);
  const errors = collectConsoleErrors(page);
  await loginAsAdmin(page, { port: PORT });
  await openNotes(page, node.addonId);
  await tid(page, 'ws-start-import').click();
  const status = tid(page, 'ws-vault-status');
  const picker = tid(page, 'ws-vault-input').locator('input[type="file"]');
  const markdown = (name) => ({ name: name + '.md', mimeType: 'text/markdown', buffer: Buffer.from(name) });
  const files = Object.fromEntries(Array.from({ length: 60 }, (_, i) => [`Stop-${i}.md`, 'Test']));
  // Exercise an already completed upload waiting behind the first ZIP.
  await page.evaluate(() => {
    document.addEventListener('upload_complete', (event) => {
      if (event.detail.filename === 'Queued.md') document.body.dataset.queued = 'yes';
    }, true);
  });
  await picker.setInputFiles([
    { name: 'Stop.zip', mimeType: 'application/zip', buffer: zip(files) },
    markdown('Queued'),
  ]);
  await expect(page.locator('body')).toHaveAttribute('data-queued', 'yes', { timeout: 20_000 });
  await expect(status).toHaveText(/[1-9]\d* \/ 60$/, { timeout: 30_000 });
  await tid(page, 'ws-vault-cancel').click();
  await expect(status).toHaveText(await text(page, 'notes.vault.stopped'));
  await picker.setInputFiles(markdown('Fresh'));
  await expect(status).toHaveText(`${await text(page, 'notes.vault.imported')} 1 / 1`, { timeout: 30_000 });
  const imported = () => sqlite(db, "SELECT title FROM note_view WHERE title IN ('Queued', 'Fresh')", { json: true });
  await expect.poll(imported).toEqual([{ title: 'Fresh' }]);
  const [{ n }] = sqlite(db, "SELECT count(*) AS n FROM note_view WHERE title LIKE 'Stop-%'", { json: true });
  expect(n).toBeGreaterThan(0);
  expect(n).toBeLessThan(60);
  expect(errors, diagnostics(errors, node.proc)).toEqual([]);
});

test('phone links check access before opening a note, and the toolbar follows the visible viewport', async ({ page }) => {
  test.setTimeout(120_000);
  const errors = collectConsoleErrors(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await loginAsAdmin(page, { port: PORT });
  const base = `https://127.0.0.1:${PORT}/#/addon-app?addonId=${encodeURIComponent(node.addonId)}&panelId=main`;
  const missing = await text(page, 'notes.errors.not_found');
  const message = page.locator('.toast').filter({ hasText: missing });
  for (const id of ['note_hidden', 'note_missing']) {
    await page.goto(`${base}&itemId=${id}`);
    await expect(message).toHaveText(missing, { timeout: 20_000 });
    await expect(tid(page, 'ws-phone-new')).toBeVisible();
    await expect(tid(page, 'ws-phone-properties')).toBeHidden();
    await expect(titleBox(page)).toBeHidden();
    await expect(page.getByText('Private item', { exact: true })).toHaveCount(0);
    await expect(message).toHaveCount(0, { timeout: 10_000 });
  }

  await page.goto(`${base}&itemId=note_shared`);
  await expect.poll(async () => (await editorView(page)).title, { timeout: 30_000 }).toBe('Shared');
  await expect(tid(page, 'ws-phone-new')).toBeHidden();
  const destination = await tid(page, 'ws-phone-ed-title').innerText();
  expect(destination).not.toContain('Shared');
  await tid(page, 'ws-phone-properties').click();
  const properties = tid(page, 'ws-dialog-modal');
  await expect(properties).toHaveAttribute('open');
  await expect(properties.locator('[data-testid="ws-prop-save"]')).toHaveCount(0);
  await properties.locator('[data-testid="ws-dlg-cancel"]').click();
  await expect(properties).not.toHaveAttribute('open');
  const attachment = contentBox(page).locator('a[data-attachment]');
  await attachment.focus();
  await expect(attachment).toBeFocused();
  await expect(tid(page, 'ws-modebar')).toBeVisible();
  await expect(page.locator(`${EDITOR}.tf-rich-editor--docked`)).toHaveCount(0);
  await tid(page, 'ws-phone-back').click();
  await expect(tid(page, 'ws-phone-new')).toBeVisible();
  const scope = (await tid(page, 'ws-phone-title').innerText()).trim();
  expect(scope).toBeTruthy();
  expect(destination).toContain(scope);
  await expect(titleBox(page)).toBeHidden();

  await tid(page, 'ws-mode-new').click();
  await expect(titleBox(page)).toHaveText('', { timeout: 20_000 });
  await expect(contentBox(page)).toHaveAttribute('contenteditable', 'true');
  await contentBox(page).click();
  const toolbar = page.locator(`${EDITOR} .tf-rich-editor__toolbar-host`).first();
  await expect(toolbar).toBeVisible();
  await expect(tid(page, 'ws-modebar')).toBeHidden();
  const docked = await noteTiming(page, 'phone-toolbar', {
    event: 'resize', selector: `${EDITOR} .tf-rich-editor__toolbar-host`,
  });
  await page.setViewportSize({ width: 390, height: 510 });
  await expect.poll(() => toolbar.evaluate((el) => Math.abs(
    el.getBoundingClientRect().bottom - visualViewport.offsetTop - visualViewport.height,
  ))).toBeLessThan(2);
  await docked();
  await titleBox(page).click();
  await expect(toolbar).toBeHidden();
  await expect(tid(page, 'ws-modebar')).toBeVisible();
  expect(errors, diagnostics(errors, node.proc)).toEqual([]);
});
