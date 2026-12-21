// ============ File: notes-graph.spec.js - Exercise real knowledge views, local graph traversal and document navigation ============

const { test, expect } = require('@playwright/test');
const { loginAsAdmin } = require('./helpers/auth');
const { binaryExists } = require('./helpers/spawn');
const { installWireTap, sentSince, wireForget, wireMark } = require('./helpers/n2-panel');
const {
  addonDb, ctxTab, editorReady, freshNotesNode, listRow, newNote, openNotes, seedNotes,
  sqlite, stopNode, tabsView, tid, waitIndexed, waitKnowledgeMatches, writeMarkdown,
} = require('./helpers/notes-workspace');

const PORT = 18987;

test.use({ locale: 'pl-PL', viewport: { width: 1440, height: 1000 } });

test('linked notes and tags, local depth, filtered answers and keyboard navigation through the SDK', async ({ browser, page }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(180_000);
  const node = await freshNotesNode(browser, { port: PORT, label: 'notes-graph' });
  try {
    await page.addInitScript(installWireTap);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    const create = async (title, markdown) => {
      const id = await newNote(page, title);
      await editorReady(page, id);
      await writeMarkdown(page, markdown);
      return id;
    };
    const target = await create('Blueprint', 'galleryneedle destination');
    const source = await create('Gallery', 'galleryneedle [[Blueprint]] #atelier');
    await waitKnowledgeMatches(PORT, node.addonId, node.db, 'galleryneedle', 2);

    if (!await tid(page, 'ws-ctx-frame').isVisible()) await tid(page, 'ws-toggle-ctx').click();
    await ctxTab(page, 'graph');
    const local = tid(page, 'ws-ctx-graph').locator('tf-relation-graph');
    await expect(local).toBeVisible({ timeout: 20_000 });
    const depth = local.locator('.tf-graph-compact select');
    await expect(depth).toHaveValue('1');
    const savedLocal = await local.elementHandle();
    await depth.selectOption('3');
    await expect(depth).toHaveValue('3');
    expect(await savedLocal.evaluate(el => el.isConnected)).toBe(true);
    await tid(page, 'ws-tab-graph').click();
    const graph = tid(page, 'ws-graph-view').locator('tf-relation-graph');
    await expect(graph).toBeVisible({ timeout: 20_000 });
    // The local view used to keep the previous document's subscription alive.
    await expect(local).toHaveCount(0);
    expect(await savedLocal.evaluate(el => el.isConnected)).toBe(false);
    const linked = () => graph.evaluate((el, ids) => {
      const note = id => el.nodes.find(n => n.nodeType === 'note' && n.docId === id);
      const a = note(ids.source);
      const b = note(ids.target);
      const tag = el.nodes.find(n => n.nodeType === 'tag' && n.label.replace(/^#/, '') === 'atelier');
      const has = (u, v, type) => u && v && el.edges.some(e =>
        (!type || e.edgeType === type) && [e.sourceId, e.targetId].includes(u.id)
        && [e.sourceId, e.targetId].includes(v.id));
      return !!(has(a, b, 'wiki-link') && has(a, tag));
    }, { source, target });
    await expect.poll(linked, { timeout: 15_000 }).toBe(true);
    const canvas = await graph.locator('.tf-graph-overlay').elementHandle();
    const lookup = graph.locator('tf-searchbox input');
    const originalLookup = await lookup.elementHandle();
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(tid(page, 'ws-mode-graph')).toBeVisible();
    await expect(graph).toBeVisible();
    await wireForget(page);
    const localStart = await wireMark(page);
    await lookup.fill('blueprint');
    await expect(graph.locator('.tf-graph-row:visible')).toHaveCount(1);
    await lookup.press('Enter');
    await expect(graph.locator('.tf-graph-detail .tf-graph-title')).toHaveText('Blueprint');
    await graph.locator('tf-button[icon=filter]').click();
    const panel = graph.locator('.tf-graph-filters');
    await expect(panel).toBeInViewport();
    await panel.locator('tf-button[icon=close]').click();
    const sent = await sentSince(page, localStart);
    expect(sent.filter(f => /^(UiChannel|Knowledge)/.test(f.variant))).toEqual([]);
    await page.setViewportSize({ width: 1440, height: 1000 });
    await expect(tid(page, 'ws-tab-graph')).toBeVisible();
    expect(await originalLookup.evaluate(el => el.isConnected)).toBe(true);
    await expect(lookup).toHaveValue('blueprint');
    expect(await canvas.evaluate(el => el.isConnected)).toBe(true);
    await lookup.press('Enter');
    await page.keyboard.press('Enter');
    await editorReady(page, target);
    expect((await tabsView(page)).active).toBe(target);

    await tid(page, 'ws-tab-search').click();
    await tid(page, 'ws-search-meaning').click();
    const question = tid(page, 'ws-find-query').locator('input');
    const original = await question.elementHandle();
    const results = tid(page, 'ws-sem-results');
    const titles = results.locator('.tf-knowledge-title');
    await question.fill('galleryneedle');
    await tid(page, 'ws-find-run').click();
    await expect(titles).toHaveCount(2, { timeout: 20_000 });
    await tid(page, 'ws-find-toggle').click();
    const tag = tid(page, 'ws-find-tags').locator('input');
    await tag.fill('atelier');
    await tag.press('Enter');
    await tid(page, 'ws-find-run').click();
    await expect(titles).toHaveText(['Gallery'], { timeout: 20_000 });
    const sourceRow = await results.locator('.tf-knowledge-source').elementHandle();
    await tid(page, 'ws-find-image').getByRole('switch').click();
    await tid(page, 'ws-find-run').click();
    const messages = await page.evaluate(async () => {
      const { I18n } = await import('/js/i18n.js');
      return { empty: I18n.t('knowledgeView.empty'), noModel: I18n.t('knowledgeView.no_model') };
    });
    await expect(results.locator('.tf-knowledge-status')).toHaveText(messages.empty, { timeout: 20_000 });
    expect(await sourceRow.evaluate(el => el.isConnected)).toBe(false);
    await tid(page, 'ws-find-reset').click();
    await tid(page, 'ws-find-ask').click();
    // A clean instance has no generation model. It must still give the
    // reader usable, numbered sources with authors and navigation.
    await expect(results.locator('.tf-knowledge-status')).toHaveText(messages.noModel, { timeout: 20_000 });
    await expect(titles).toHaveCount(2);
    const gallery = results.locator('.tf-knowledge-source').filter({
      has: page.locator('.tf-knowledge-title', { hasText: /^Gallery$/ }),
    });
    await expect(gallery.locator('.tf-knowledge-number')).toHaveText(/\[\d+\]/);
    await expect(gallery.locator('.tf-knowledge-author')).not.toBeEmpty();
    expect(await original.evaluate(el => el.isConnected)).toBe(true);
    await gallery.locator('tf-button.tf-knowledge-open').click();
    await editorReady(page, source);
    expect((await tabsView(page)).active).toBe(source);
    await expect(titles).toHaveCount(0);
  } finally {
    await stopNode(node.proc);
  }
});

// A fully linked note used to exceed the panel's tree limit. The outline
// alone is also larger than the maximum server function reply.
test('a document with 200 backlinks and a long outline still opens its sources', async ({ browser, page }) => {
  test.skip(!binaryExists(), 'tentaflow binary not built');
  test.setTimeout(180_000);
  const node = await freshNotesNode(browser, {
    port: PORT, label: 'notes-backlinks',
    seed(db, { admin }) {
      const row = (id, title, content, i) => ({
        id, title, content, owner: admin, created: 1797000000, updated: 1797000000 + i,
      });
      const headings = Array.from({ length: 64 }, (_, i) => `## ${'Łódź '.repeat(185)}koniec${i}`);
      seedNotes(db, [
        row('note_main', 'Teleskop', headings.join('\n\n'), 200),
        ...Array.from({ length: 200 }, (_, i) => row(`note_row_${i}`, `Odnośnik ${i}`, 'Zobacz [[Teleskop]]', i)),
      ]);
    },
  });
  try {
    const db = addonDb(PORT, node.addonId);
    await expect.poll(() => sqlite(db, 'SELECT count(*) AS n FROM note_wikilinks', { json: true })[0].n,
      { timeout: 100_000, intervals: [500, 1000, 2000] }).toBe(200);
    await waitIndexed(db);
    await loginAsAdmin(page, { port: PORT });
    await openNotes(page, node.addonId);
    await listRow(page, 'note_main').click();
    await editorReady(page, 'note_main');
    if (!await tid(page, 'ws-ctx-frame').isVisible()) await tid(page, 'ws-toggle-ctx').click();
    await ctxTab(page, 'toc');
    await expect(tid(page, 'ws-ctx-toc')).toContainText('koniec63');
    await ctxTab(page, 'links');
    const cards = tid(page, 'ws-ctx-in').locator('[data-testid="ws-ctx-card-title"]');
    await expect(cards).toHaveCount(200);
    await expect(tid(page, 'ws-ctx-in').locator('mark').first()).toContainText('Teleskop');
    await expect(cards.last()).toHaveText('Odnośnik 0');
    await cards.last().click();
    await editorReady(page, 'note_row_0');
    await expect(tid(page, 'ws-ctx-out')).toContainText('Teleskop');
    await expect(cards).toHaveCount(0);
  } finally {
    await stopNode(node.proc);
  }
});
