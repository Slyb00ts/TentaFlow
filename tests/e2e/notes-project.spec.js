// ============ File: notes-project.spec.js - Project membership and document access must both hold before a link is visible ============

const { test, expect } = require('@playwright/test');
const { loginAsAdmin } = require('./helpers/auth');
const { api, ensureNativeApp } = require('./helpers/code-studio');
const { binaryExists } = require('./helpers/spawn');
const {
  chooseProject, projectTab, savedAnswers, addonDb, bodyText, EDITOR, editorReady, freshNotesNode, listRow, listView, newNote, NOTES_PERMISSIONS, openNotes, openShared,
  q, saveBody, setTitle, share, sqlite, stopNode, tid, unshare, userId, waitSaved,
} = require('./helpers/notes-workspace');

const PORT = 19016;
const reader = { username: 'linkreader', password: 'Project-Notes-N7-test-1', displayName: 'Linked Reader' };
const name = 'Atlas N7';

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 900 } });

test('linked notes need both grants and an app admin cannot inspect links after membership removal', async ({ browser, page }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(240_000);
  const permissions = [...new Set([...NOTES_PERMISSIONS, 'projects.read', 'knowledge.federate'])];
  const node = await freshNotesNode(browser, { port: PORT, label: 'notes-project', permissions, users: [{ ...reader, role: 'administrator' }] });
  let guest;
  let watching;
  let editing;
  try {
    await loginAsAdmin(page, { port: PORT });
    await ensureNativeApp(page, 'projekty');
    const member = userId(node.db, reader.username);
    const { projectId } = await api(page, 'projectStudioProjectCreateRequest', {
      name, keyPrefix: 'ATL', template: 'custom', modules: ['knowledge', 'chat'],
      members: [{ userId: member, functions: ['observer'] }],
    });
    expect(projectId).toBeTruthy();
    guest = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    await loginAsAdmin(guest, { port: PORT, ...reader });
    const linked = async (viewer) => {
      const result = await api(viewer, 'projectStudioNotesListRequest', { projectId });
      return result.notes.map(({ addonId, docId }) => [addonId, docId]);
    };

    await openNotes(page, node.addonId);
    const id = await newNote(page, 'Orion check');
    await editorReady(page, id);
    await saveBody(page, 'Confidential parcel');
    await chooseProject(page, 'ws-note-project', name);
    await expect(tid(page, 'ws-note-project')).toContainText(name);
    const rows = [[node.addonId, id]];
    await expect.poll(() => linked(page), { timeout: 30_000 }).toEqual(rows);
    expect(await linked(guest), 'a link must not grant access to the project members').toEqual([]);

    const saved = await savedAnswers(guest, node, projectId, id, 'Orion check', 'Confidential parcel');
    await expect(saved.history(page)).rejects.toThrow(/chat not found/i);
    expect(await saved.history(guest)).toEqual([]);
    expect(await saved.preview()).toBe('');
    await share(page, reader, 'read');
    await expect.poll(() => saved.history(guest), { timeout: 30_000 }).toEqual(['Cited answer', 'Uncited answer']);
    expect(await saved.preview()).toBe('Uncited answer');
    await projectTab(guest, projectId, 'chat');
    await guest.locator(`#ps-chat-convs [data-conv="${saved.chatId}"]`).click();
    await guest.locator('#ps-chat-msgs [data-cite]').click();
    await expect(guest.locator('.ps-cite-frag-text')).toHaveText('Confidential parcel');
    await guest.locator('[data-action="open-document"]').click();
    await editorReady(guest, id);

    // Keep a second reader in Studio throughout edits and revocations. Its
    // filter, table and corresponding live subscription must survive updates.
    watching = await browser.newPage({ ignoreHTTPSErrors: true });
    await loginAsAdmin(watching, { port: PORT, ...reader });
    await projectTab(watching, projectId);
    const liveInput = watching.locator('#ps-notes-filter input');
    const liveRow = watching.locator('#ps-notes-table tbody tr[data-idx]');
    await expect(liveRow).toContainText('Orion check', { timeout: 20_000 });
    const mounted = await liveInput.elementHandle();
    await setTitle(page, 'Orion revised');
    await waitSaved(page);
    await expect(liveRow).toContainText('Orion revised', { timeout: 20_000 });
    await test.step('an idle chat loses its answer, uncited preview and open citation on revoke', async () => {
      await projectTab(guest, projectId, 'chat');
      const thread = guest.locator('#ps-chat-convs [data-conv]').filter({ hasText: 'Private thread' });
      await expect(thread).toContainText('Uncited answer');
      await thread.click();
      const messages = guest.locator('#ps-chat-msgs');
      await expect(messages).toContainText('Uncited answer');
      await messages.locator('[data-cite]').click();
      await expect(guest.locator('.ps-cite-frag-text')).toHaveText('Confidential parcel');
      const shell = await messages.elementHandle();
      await unshare(page, reader);
      await expect(guest.locator('.ps-cite-frag-text')).toHaveCount(0, { timeout: 20_000 });
      await expect(messages).not.toContainText(/Cited answer|Uncited answer/);
      await expect(thread).toContainText('Private thread');
      await expect(thread).not.toContainText('Uncited answer');
      expect(await shell.evaluate(el => el.isConnected)).toBe(true);
    });
    await expect(liveRow).toHaveCount(0, { timeout: 20_000 });
    expect(await mounted.evaluate(el => el.isConnected)).toBe(true);
    await setTitle(page, 'Orion check');
    await waitSaved(page);
    await expect.poll(() => saved.history(guest), { timeout: 30_000 }).toEqual([]);
    expect(await saved.preview()).toBe('');

    await chooseProject(page, 'btn-share-open', name);
    await expect(liveRow).toContainText('Orion check', { timeout: 20_000 });
    expect(await mounted.evaluate(el => el.isConnected)).toBe(true);
    await expect.poll(() => linked(guest), { timeout: 30_000 }).toEqual(rows);
    await api(page, 'projectStudioProjectArchiveRequest', { projectId, archived: true });
    expect(await linked(guest), 'the archived project stays readable').toEqual(rows);
    await api(page, 'projectStudioProjectArchiveRequest', { projectId, archived: false });

    await projectTab(guest, projectId);
    const input = guest.locator('#ps-notes-filter input');
    const original = await input.elementHandle();
    const row = guest.locator('#ps-notes-table tbody tr[data-idx]');
    await expect(row).toContainText('Orion check');
    await input.fill('missing');
    await expect(row).toHaveCount(0);
    await input.fill('orion');
    await expect(row).toContainText('Orion check');
    expect(await original.evaluate(el => el.isConnected)).toBe(true);
    await row.getByText('Orion check', { exact: true }).click();
    await editorReady(guest, id);
    await expect(tid(guest, 'ws-note-project')).toContainText(name);
    const openEditor = await guest.locator(EDITOR).elementHandle();
    const unlink = tid(page, 'ws-meta-menu');
    await unlink.locator('tf-button').first().click();
    await unlink.locator('tf-menu-item[action="unlink"]').click();
    await tid(page, 'ws-dlg-submit').click();
    await expect(tid(guest, 'ws-note-project')).toHaveCount(0, { timeout: 20_000 });
    await expect(liveRow).toHaveCount(0, { timeout: 20_000 });
    await chooseProject(page, 'ws-note-project', name);
    await expect(tid(guest, 'ws-note-project')).toContainText(name, { timeout: 20_000 });
    await expect(liveRow).toContainText('Orion check', { timeout: 20_000 });
    expect(await openEditor.evaluate(el => el.isConnected)).toBe(true);
    expect(await mounted.evaluate(el => el.isConnected)).toBe(true);

    await tid(guest, 'ws-tab-search').click();
    await tid(guest, 'ws-search-meaning').click();
    await tid(guest, 'ws-find-toggle').click();
    const mine = tid(guest, 'ws-find-mine').getByRole('switch');
    const federation = tid(guest, 'ws-find-projects').getByRole('switch');
    await mine.click();
    await expect(mine).toHaveAttribute('aria-checked', 'true');
    await federation.click();
    await expect(mine).toHaveAttribute('aria-checked', 'false');
    await expect(federation).toHaveAttribute('aria-checked', 'true');
    await tid(guest, 'ws-find-project').click();
    await tid(guest, 'ws-find-options').getByText(name, { exact: true }).click();
    await expect(tid(guest, 'ws-find-project')).toContainText(name);
    await tid(guest, 'ws-find-query').locator('input').fill('parcel');
    await tid(guest, 'ws-find-run').click();
    await expect(tid(guest, 'ws-sem-results').locator('.tf-knowledge-title'))
      .toHaveText(['Orion check'], { timeout: 20_000 });

    const graph = tid(guest, 'ws-graph-view').locator('tf-relation-graph');
    const visibleLink = () => graph.evaluate((el, { projectId, name, id }) => {
      const note = el.nodes.find(n => n.docId === id);
      const project = el.nodes.find(n => n.nodeType === 'project' && n.projectId === projectId && n.label === name);
      return {
        note: !!note,
        metadata: el.nodes.some(n => n.projectId === projectId || n.label === name || n.project === name),
        connected: !!(project && note && el.edges.some(e => e.edgeType === 'project-link'
          && [e.sourceId, e.targetId].includes(project.id) && [e.sourceId, e.targetId].includes(note.id))),
      };
    }, { projectId, name, id });
    const withProject = { note: true, metadata: true, connected: true };
    const noteOnly = { note: true, metadata: false, connected: false };
    await tid(guest, 'ws-tab-graph').click();
    await expect.poll(visibleLink, { timeout: 20_000 }).toEqual(withProject);
    const lookup = graph.locator('tf-searchbox input');
    await lookup.fill(name);
    await expect(graph.locator('.tf-graph-row:visible')).toHaveCount(1);
    await lookup.press('Enter');
    await expect(graph.locator('.tf-graph-detail .tf-graph-title')).toHaveText(name);
    await graph.locator('.tf-graph-detail tf-button[icon=arrow-right]').click();
    await expect(guest.locator('#ps-kb-view')).toBeVisible({ timeout: 20_000 });

    // Keep an independent grant so the content survives membership removal.
    await share(page, reader, 'read');
    await openNotes(guest, node.addonId);
    await openShared(guest, id);
    await tid(guest, 'ws-tab-graph').click();
    await expect.poll(visibleLink, { timeout: 20_000 }).toEqual(withProject);
    const canvas = await graph.locator('.tf-graph-overlay').elementHandle();

    // The guest owns this note and can keep editing it. The attachment
    // dialog and the project name are governed by a separate permission.
    editing = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    await loginAsAdmin(editing, { port: PORT, ...reader });
    await openNotes(editing, node.addonId);
    const privateId = await newNote(editing, 'Personal checklist');
    await editorReady(editing, privateId);
    await saveBody(editing, 'My private checklist');
    const projectEntry = tid(editing, 'ws-project-list').locator(`.tf-list-item[data-key="${projectId}"]`);
    await expect(projectEntry).toContainText(name);
    await projectEntry.click();
    await expect.poll(async () => (await listView(editing)).rows.map(r => r.key)).toEqual([id]);
    await tid(editing, 'ws-views-nav').locator('[data-item-id="all"]').click();
    await listRow(editing, privateId).dragTo(projectEntry);
    await expect(tid(editing, 'ws-note-project')).toContainText(name);
    await projectEntry.click();
    await expect.poll(async () => (await listView(editing)).rows.map(r => r.key).sort()).toEqual([id, privateId].sort());
    expect(await linked(page), 'dropping a note on a project must not grant access').toEqual(rows);
    await tid(editing, 'ws-note-project').click();
    const dialog = tid(editing, 'share-modal');
    await expect(dialog).toHaveAttribute('open');
    await expect(dialog.locator('.tf-share-row')).toContainText(name);

    const ownedControls = await tid(editing, 'ws-meta').elementHandle();
    const removed = await api(page, 'projectStudioMemberRemoveRequest', { projectId, userId: member });
    expect(removed.ok).toBe(true);
    await expect(dialog).not.toHaveAttribute('open', { timeout: 15_000 });
    await expect(dialog).not.toContainText(name);
    await expect(projectEntry).toHaveCount(0, { timeout: 15_000 });
    await expect(tid(editing, 'ws-projects')).not.toBeVisible();
    await expect(tid(editing, 'ws-note-project')).not.toBeVisible({ timeout: 15_000 });
    await expect(tid(editing, 'ws-note-project').filter({ hasText: name })).toHaveCount(0);
    await editorReady(editing, privateId);
    expect(await bodyText(editing)).toContain('My private checklist');
    expect(await ownedControls.evaluate(el => el.isConnected)).toBe(true);
    const menu = tid(editing, 'ws-meta-menu');
    await menu.locator('tf-button').first().click();
    await menu.locator('tf-menu-item[action="unlink"]').click();
    await expect(tid(editing, 'ws-dialog-modal')).not.toContainText(name);
    await tid(editing, 'ws-dlg-submit').click();
    await expect.poll(() => sqlite(addonDb(PORT, node.addonId),
      `SELECT project_id FROM notes WHERE id=${q(privateId)}`, { json: true })).toEqual([{ project_id: null }]);
    await editorReady(editing, privateId);
    await expect(watching.locator('#ps-notes-table')).toHaveCount(0, { timeout: 20_000 });
    await expect(watching.locator('#ps-project-tabs tf-tab#notes')).toHaveCount(0);
    await expect.poll(visibleLink, { timeout: 20_000 }).toEqual(noteOnly);
    expect(await canvas.evaluate(el => el.isConnected)).toBe(true);
    await expect(graph).not.toContainText(name);
    await expect(linked(guest)).rejects.toThrow(/project not found/i);
    await projectTab(guest, projectId);
    await expect(guest.locator('#ps-project-tabs tf-tab#notes')).toHaveCount(0);
    await expect(guest.locator('#ps-notes-table')).toHaveCount(0);
    await openNotes(guest, node.addonId);
    await openShared(guest, id);
    expect(await bodyText(guest)).toContain('Confidential parcel');
    await expect(tid(guest, 'ws-note-project')).toHaveCount(0);
    await tid(guest, 'ws-tab-graph').click();
    await expect.poll(visibleLink, { timeout: 20_000 }).toEqual(noteOnly);
    await expect(tid(guest, 'ws-graph-projects')).not.toBeVisible();
  } finally {
    await editing?.close();
    await watching?.close();
    await guest?.close();
    await stopNode(node.proc);
  }
});
