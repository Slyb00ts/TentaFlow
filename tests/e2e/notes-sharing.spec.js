// ============ File: notes-sharing.spec.js - Folder ACL inheritance, concurrent edits and revocation through the SDK ============

const { test, expect } = require('@playwright/test');
const { loginAsAdmin } = require('./helpers/auth');
const { binaryExists } = require('./helpers/spawn');
const {
  EDITOR, contentBox, ctxTab, dialogText, editRecipient, editorReady, expandFolder, folderMenu, folderNode,
  freshNotesNode, listRow, newNote, newRootFolder, openNotes, openShared, saveBody,
  selectFolder, setRecipient, setTitle, share, stopNode, text, tid, titleBox, waitSaved,
} = require('./helpers/notes-workspace');

const PORT = 18989;
const reader = { username: 'inherited', password: 'Inherited-B-pass-w0rd-1', displayName: 'Shared reader' };
const viewport = { width: 1440, height: 900 };

test.use({ locale: 'pl-PL', viewport });

// Duplicate toasts share a single element and increment a counter. Observe
// both delivery paths so that a second notification cannot go unnoticed.
async function watchShareNotices(page) {
  const message = await text(page, 'notes.share.received');
  await page.evaluate(expected => {
    window.shareNotices = [];
    const observer = new MutationObserver(records => {
      for (const change of records) {
        for (const node of change.addedNodes) {
          if (!node.matches?.('.toast, .toast-count')) continue;
          const toast = node.closest('.toast');
          if (toast?.textContent.includes(expected)) window.shareNotices.push(toast.firstChild.textContent);
        }
      }
    });
    observer.observe(document.body, { childList: true, subtree: true });
  }, message);
  return () => page.evaluate(() => window.shareNotices);
}

test('an inherited reader, a concurrent owner and a direct writer retain only their effective access', async ({ browser, page }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(240_000);
  const node = await freshNotesNode(browser, { port: PORT, label: 'notes-sharing', users: [reader] });
  let guest;
  let second;
  const parent = 'Journal';
  const child = 'October';
  try {
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const ownerNotices = await watchShareNotices(page);
    await newRootFolder(page);
    await dialogText(page, parent);
    await folderMenu(page, parent, 'new_child');
    await dialogText(page, child);
    await expandFolder(page, parent);
    await selectFolder(page, child);
    const create = async title => {
      const id = await newNote(page, title);
      await editorReady(page, id);
      await saveBody(page, 'Autumn ' + title);
      return id;
    };
    const first = await create('First');
    const secondId = await create('Second');
    const dialog = tid(page, 'share-modal');
    second = await browser.newPage({ ignoreHTTPSErrors: true, viewport });
    await loginAsAdmin(second, { port: PORT });
    await openNotes(second, node.addonId);
    await folderMenu(second, parent, 'share');
    await editRecipient(second, reader, 'write');
    const stale = tid(second, 'share-modal');
    const draft = await stale.locator('tf-modal').elementHandle();
    await folderMenu(page, parent, 'share');
    await expect(dialog).toHaveAttribute('open');
    await expect(dialog.locator('.tf-share-copy')).toHaveCount(0);
    await setRecipient(page, reader, 'read');

    // The other tab's stale draft must not upgrade the reader to writer.
    await tid(second, 'share-save').click();
    await expect.poll(() => draft.evaluate(el => el.isConnected)).toBe(false);
    await expect(stale.locator('.tf-share-row select')).toHaveValue('read');
    await second.keyboard.press('Escape');
    await expect(stale).not.toHaveAttribute('open');
    guest = await browser.newPage({ ignoreHTTPSErrors: true, viewport, locale: 'pl-PL' });
    await loginAsAdmin(guest, { port: PORT, ...reader });
    const notices = await watchShareNotices(guest);
    const message = await text(guest, 'notes.share.received');
    await openNotes(guest, node.addonId);
    await expect.poll(notices, { timeout: 15_000 }).toEqual([message]);
    await openShared(guest, secondId);
    await expect(listRow(guest, first)).toBeVisible();
    await expect(contentBox(guest)).toHaveAttribute('contenteditable', 'false');
    await expect(tid(guest, 'btn-share-open')).toHaveCount(0);

    // Keep the system clipboard untouched while observing the browser API.
    await page.evaluate(() => {
      window.copiedLinks = [];
      Object.defineProperty(navigator.clipboard, 'writeText', {
        configurable: true, value: async link => { window.copiedLinks.push(link); },
      });
    });
    await tid(page, 'btn-share-open').click();
    await expect(dialog).toHaveAttribute('open');
    const inherited = dialog.locator('.tf-share-row[data-subject=user]').filter({ hasText: reader.displayName });
    await expect(inherited).toHaveCount(1);
    await expect(inherited.locator('tf-select, .tf-share-remove')).toHaveCount(0);
    expect(await page.evaluate(() => window.copiedLinks)).toEqual([]);
    await dialog.locator('.tf-share-copy').click();
    const [url] = await page.evaluate(() => window.copiedLinks);
    const copied = new URL(url);
    expect(copied.origin).toBe(new URL(page.url()).origin);
    expect(copied.search).toBe('');
    expect(copied.hash).toBe('#/addon-app?' + new URLSearchParams({
      addonId: node.addonId, panelId: 'main', itemId: secondId,
    }));
    await setRecipient(page, reader, 'write');
    await expect(contentBox(guest)).toHaveAttribute('contenteditable', 'true', { timeout: 20_000 });
    await expect(tid(guest, 'btn-share-open')).toHaveCount(0);
    await saveBody(guest, 'A direct writer can edit');
    await expect(contentBox(page)).toContainText('A direct writer can edit');
    await setTitle(guest, 'Second revised');
    await waitSaved(guest);
    await expect(titleBox(page)).toHaveText('Second revised');

    // Removing the ancestor must revoke the sibling while keeping the
    // directly shared note writable, even in an already open room.
    const controls = await tid(guest, 'ws-meta').elementHandle();
    await folderMenu(page, parent, 'share');
    await setRecipient(page, reader, null);
    await expect(listRow(guest, first)).toHaveCount(0, { timeout: 20_000 });
    await expect(contentBox(guest)).toHaveAttribute('contenteditable', 'true');
    await share(page, reader, 'read');
    await expect(contentBox(guest)).toHaveAttribute('contenteditable', 'false', { timeout: 20_000 });
    await expect(tid(guest, 'ws-ed-readonly')).toBeVisible();
    expect(await controls.evaluate(el => el.isConnected)).toBe(true);
    await tid(page, 'btn-share-open').click();
    await setRecipient(page, reader, null);
    await expect(listRow(guest, secondId)).toHaveCount(0, { timeout: 20_000 });
    await expect(contentBox(guest).filter({ hasText: 'A direct writer can edit' })).toHaveCount(0, { timeout: 20_000 });
    expect(await notices(), 'edits and role changes must not repeat the folder notification').toEqual([message]);

    // The next fresh grant reaches the existing panel without a reload.
    await share(page, reader, 'read');
    await expect.poll(notices, { timeout: 20_000 }).toEqual([message, message]);
    await expect(listRow(guest, secondId)).toBeVisible({ timeout: 20_000 });
    expect(await ownerNotices()).toEqual([]);
  } finally {
    await second?.close();
    await guest?.close();
    await stopNode(node.proc);
  }
});

test('moving an open note or folder changes inherited rights immediately, including a downgrade to direct read', async ({ browser, page }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(240_000);
  const node = await freshNotesNode(browser, { port: PORT, label: 'notes-moves', users: [reader] });
  let guest;
  try {
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    for (const name of ['Team', 'Private']) {
      await newRootFolder(page);
      await dialogText(page, name);
    }
    await folderMenu(page, 'Team', 'share');
    await setRecipient(page, reader, 'write');
    await folderMenu(page, 'Private', 'new_child');
    await dialogText(page, 'Branch');
    await expandFolder(page, 'Private');
    await selectFolder(page, 'Branch');
    const create = async title => {
      const id = await newNote(page, title);
      await editorReady(page, id);
      await saveBody(page, title);
      return id;
    };
    const inherited = await create('Only by inheritance');
    const direct = await create('Direct read remains');
    await share(page, reader, 'read');
    guest = await browser.newPage({ ignoreHTTPSErrors: true, viewport, locale: 'pl-PL' });
    await loginAsAdmin(guest, { port: PORT, ...reader });
    await openNotes(guest, node.addonId);
    await openShared(guest, direct);
    const role = async (id, expected) => {
      await expect.poll(() => guest.evaluate(({ sel, id }) => {
        const entry = document.querySelector(sel)?.entry;
        return entry?.docId === id && entry.joined && entry.handle !== null ? entry.access : null;
      }, { sel: EDITOR, id }), { timeout: 20_000 }).toBe(expected);
      await expect(contentBox(guest)).toHaveAttribute('contenteditable', String(expected === 'write'));
    };
    const moveTo = async name => {
      const modal = tid(page, 'ws-dialog-modal');
      await expect(modal).toHaveAttribute('open');
      await tid(page, 'ws-dlg-folders').locator('.tf-list-item').filter({ hasText: name }).click();
      await tid(page, 'ws-dlg-submit').click();
      await expect(modal).not.toHaveAttribute('open', { timeout: 20_000 });
    };
    await role(direct, 'read');
    await expect(tid(guest, 'ws-ed-readonly')).toBeVisible();
    const guestEditor = await guest.locator(EDITOR).elementHandle();
    const strip = tid(guest, 'ws-ctx-tabs');
    const infoTab = await strip.locator('[role=tab][data-tab-id=info]').elementHandle();
    const historyTab = strip.locator('[role=tab][data-tab-id=history]');
    await expect(historyTab).toHaveCount(0);
    await expect(listRow(guest, inherited)).toHaveCount(0);

    await folderMenu(page, 'Branch', 'move');
    await moveTo('Team');
    await role(direct, 'write');
    await expect(tid(guest, 'ws-ed-readonly')).toHaveCount(0);
    await expect(historyTab).toHaveCount(1);
    expect(await infoTab.evaluate(el => el.isConnected)).toBe(true);
    await ctxTab(guest, 'info');
    await expect(tid(guest, 'ws-ctx-tags')).toBeVisible();
    // A grant can stay unchanged while a second writer changes the
    // explicit tags. Preserve the guest's pending input and caret.
    await ctxTab(page, 'info');
    const remoteTags = tid(guest, 'ws-ctx-tags');
    const draft = remoteTags.locator('input');
    const originalField = await draft.elementHandle();
    await draft.fill('szkic');
    await draft.evaluate(el => el.setSelectionRange(1, 4));
    const total = tid(guest, 'ws-views-nav').locator('[data-item-id="all"] .tf-sidebar__badge');
    const counter = await total.evaluateHandle(el => el.firstChild);
    const ownerField = tid(page, 'ws-ctx-tags').locator('input');
    await ownerField.fill('pilne');
    await ownerField.press('Enter');
    const committed = remoteTags.locator('tf-chip[label="pilne"]');
    await expect(committed).toHaveCount(1, { timeout: 20_000 });
    expect(await draft.evaluate((el, original) => el === original, originalField)).toBe(true);
    await expect(draft).toBeFocused();
    await expect(draft).toHaveValue('szkic');
    await ownerField.press('Backspace');
    await expect(committed).toHaveCount(0, { timeout: 20_000 });
    await expect(draft).toHaveValue('szkic');
    expect(await draft.evaluate(el => [el.selectionStart, el.selectionEnd])).toEqual([1, 4]);
    expect(await total.evaluate((el, before) => el.firstChild === before, counter)).toBe(true);
    await draft.fill('');
    await ctxTab(guest, 'history');
    await expect(tid(guest, 'ws-ctx-history')).toBeVisible();
    expect(await guestEditor.evaluate(el => el.isConnected)).toBe(true);
    await expect(listRow(guest, inherited)).toBeVisible();
    await saveBody(guest, 'Edit through inherited write');
    await expect(contentBox(page)).toContainText('Edit through inherited write');

    await ctxTab(page, 'info');
    await tid(page, 'ws-ctx-folder-move').click();
    await moveTo('Private');
    await role(direct, 'read');
    await expect(tid(guest, 'ws-ed-readonly')).toBeVisible();
    await expect(historyTab).toHaveCount(0);
    expect(await infoTab.evaluate(el => el.isConnected)).toBe(true);
    await expect(tid(guest, 'ws-ctx-history')).toHaveCount(0);
    await expect(tid(guest, 'ws-ctx-tags')).toHaveCount(0);
    expect(await guestEditor.evaluate(el => el.isConnected)).toBe(true);
    await expect(contentBox(guest)).toContainText('Edit through inherited write');
    await openShared(guest, inherited);
    await role(inherited, 'write');

    await expandFolder(page, 'Team');
    await folderMenu(page, 'Branch', 'move');
    await moveTo('Private');
    await expect(listRow(guest, inherited)).toHaveCount(0, { timeout: 20_000 });
    await expect(contentBox(guest).filter({ hasText: 'Only by inheritance' })).toHaveCount(0);
    await openShared(guest, direct);
    await role(direct, 'read');

    // A folder job commits in batches. Direct readers must also lose the
    // trashed document as soon as their batch completes.
    await folderMenu(page, 'Private', 'delete');
    await tid(page, 'ws-dlg-submit').click();
    await expect(folderNode(page, 'Private')).toHaveCount(0, { timeout: 30_000 });
    await expect(listRow(guest, direct)).toHaveCount(0, { timeout: 20_000 });
    await expect(contentBox(guest).filter({ hasText: 'Edit through inherited write' })).toHaveCount(0);
  } finally {
    await guest?.close();
    await stopNode(node.proc);
  }
});
