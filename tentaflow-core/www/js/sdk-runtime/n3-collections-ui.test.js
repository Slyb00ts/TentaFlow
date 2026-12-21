// =============================================================================
// File: sdk-runtime/n3-collections-ui.test.js
// Description: Notes N3 browser features through the real renderer, store,
// local-action executor and collection registry: collection_count and
// collection_field binds (also as i18n arguments and in templates), a List
// over a derived collection, sort presets picked through `__ui`, and
// List.selected_path (highlight, arrows, Enter, click order, selection kept
// across filtering) with the 10 000-row budget of N2. Nothing here sends a
// frame to the addon.
// =============================================================================

import { window } from './_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.MutationObserver !== 'function') globalThis.MutationObserver = window.MutationObserver;
globalThis.Document = window.Document;

await import('../components/tf-list.js');
await import('../components/tf-tree.js');
const { COLLECTIONS_CONTEXT, subscribeBindRef } = await import('./bind-resolver.js');
const { StateStore, UiState } = await import('./state-store.js');
const { UiFreshness } = await import('./ui-freshness.js');
const { LocalActionExecutor } = await import('./local-actions.js');
const { CollectionRegistry } = await import('./collection-store.js');
const { installFoldTable } = await import('./collection-query.js');
installFoldTable([['ł', 'l'], ['ó', 'o'], ['Ż', 'z']]);
const { ComponentRenderer, _clearComponentRendererRegistry } = await import('./component-renderer.js');
const { bootstrapSdkRuntime } = await import('./bootstrap.js');
const { SlotManager } = await import('./slot-manager.js');
const { LIST_TAG } = await import('./data-list-renderer.js');
const { TREE_TAG } = await import('./data-tree-empty-renderer.js');
const { FLEX_TAG } = await import('./layout-containers-renderers.js');

const TEXT_TAG = 0x0201;
const P = (...segs) => segs.map((s) =>
  typeof s === 'number' ? { kind: 'index', value: s } : { kind: 'key', value: s });
const LIT = (value) => ({ kind: 'literal', value });
const BOUND = (...segs) => ({ kind: 'bound', path: P(...segs) });
const COND = (field, op, value) => ({ field, op, value });
const COUNT = (collectionId, conditions = []) => ({ kind: 'collection_count', collection_id: collectionId, conditions });
const FIELD = (collectionId, idPath, field) => ({ kind: 'collection_field', collection_id: collectionId, id_path: idPath, field });

function comp(tag, fields, extra = {}) {
  return {
    tag, id: extra.id ?? 'c1', fields,
    handlers: extra.handlers ?? null,
    bind: null, a11y: null, visibility: null, test_id: null,
  };
}
const text = (id, content) => comp(TEXT_TAG, [[0, content], [1, 'body']], { id });
const flex = (id, children) => comp(FLEX_TAG, [
  [0, 'column'], [1, 'md'], [2, 'start'], [3, 'stretch'], [4, 'no_wrap'], [5, children],
], { id });
const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));

function makePage({ templates = [], i18n = null, collections }) {
  _clearComponentRendererRegistry();
  bootstrapSdkRuntime();
  document.body.innerHTML = '';
  const ui = new UiState({ storage: null });
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1, ui });
  const freshness = new UiFreshness({ resync: () => {} });
  const sent = [];
  const host = {
    store, ui, freshness,
    recordLocalTouch: (touches) => freshness.recordLocalTouch(touches, []),
    sendAction(handler, detail) { sent.push({ handler, detail }); return 1n; },
    showSlot() {}, hideSlot() {}, isSlotShown: () => false,
    navigate() {}, findComponent: () => null,
    copy: async () => {}, confirm: async () => true,
    toast() {}, failureToast() {}, recordLocalTiming() {},
  };
  const exec = new LocalActionExecutor(host);
  const engine = new ComponentRenderer({
    store,
    eventDispatcher: { emit({ handler, dom_event }) { exec.run(handler, dom_event && dom_event.detail); } },
    locale: 'pl',
    runLocal: (handler, detail, opts) => exec.run(handler, detail, opts),
    collections,
    i18n,
    templates,
  });
  collections.bindValues(store);
  const slotEl = document.createElement('div');
  document.body.appendChild(slotEl);
  const sm = new SlotManager({ store, componentRenderer: engine });
  sm.registerSlot('main', slotEl);
  store.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const show = (fragment) => sm.handleSlotContent({ slot_id: 'main', fragment, state_overlay: null });
  return { store, ui, exec, sent, slotEl, show };
}

function notesRegistry(derived = false) {
  const collections = new CollectionRegistry({ onGap: () => {} });
  collections.declare([
    { id: 'notes', maxItems: 10000, derive: null },
    ...(derived ? [{ id: 'tags', maxItems: 500, derive: { source: 'notes', field: 'tags', conditions: [COND('trashed', 'eq', LIT(false))] } }] : []),
  ]);
  return collections;
}

let seq = 0;
function load(collections, items) {
  seq = 1;
  collections.applyDelta({ collectionId: 'notes', baseSeq: 0, seq: 1, reset: true, upserts: items, removes: [], finalChunk: true });
}
function change(collections, { upserts = [], removes = [] }) {
  collections.applyDelta({ collectionId: 'notes', baseSeq: seq, seq: seq + 1, reset: false, upserts, removes, finalChunk: true });
  seq += 1;
}

// ----- S2 / S7 binds -----

test('collection_count: live counters, an i18n plural over a count, null until the rows arrive', async () => {
  const collections = notesRegistry();
  const page = makePage({
    collections,
    i18n: { locale: 'pl', texts: { trash: 'Kosz {count} {count|notatka|notatki|notatek}' } },
  });
  page.show(flex('root', [
    text('all', COUNT('notes', [COND('trashed', 'eq', LIT(false))])),
    text('folder', COUNT('notes', [COND('folder_id', 'eq', BOUND('__ui', 'folder'))])),
    text('trash', { kind: 'i18n', key: 'trash', args: [{ name: 'count', value: COUNT('notes', [COND('trashed', 'eq', LIT(true))]) }] }),
  ]));
  const t = (id) => page.slotEl.querySelector(`[data-component-id="${id}"]`).textContent;
  assert.equal(t('all'), '', 'loading: no partial number');
  load(collections, [
    { id: 'a', trashed: false, folder_id: 'f1' },
    { id: 'b', trashed: true, folder_id: 'f1' },
    { id: 'c', trashed: false, folder_id: 'f2' },
  ]);
  assert.equal(t('all'), '2');
  assert.equal(t('folder'), '3', 'no folder chosen: the condition is off');
  assert.equal(t('trash'), 'Kosz 1 notatka');
  let refreshed = 0;
  const unsubscribe = subscribeBindRef(COUNT('notes', [COND('trashed', 'eq', LIT(true))]),
    { [COLLECTIONS_CONTEXT]: collections }, () => { refreshed++; });
  change(collections, { upserts: [{ id: 'a', trashed: false, folder_id: 'f1', tags: ['pilne'] }] });
  assert.equal(refreshed, 0, 'a tag edit refreshed an unchanged count');
  await page.exec.run({ kind: 'local', action: { kind: 'set_state', path: P('__ui', 'folder'), value: 'f1' } });
  assert.equal(t('folder'), '2');
  change(collections, { upserts: [{ id: 'a', trashed: true, folder_id: 'f1' }, { id: 'd', trashed: true, folder_id: 'f9' }] });
  assert.equal(t('all'), '1');
  assert.equal(t('trash'), 'Kosz 3 notatki');
  assert.equal(refreshed, 1, 'a count changed by two rows must be published once');
  unsubscribe();
  change(collections, { removes: ['a', 'b', 'd'] });
  assert.equal(t('trash'), 'Kosz 0 notatek');
  assert.equal(page.sent.length, 0);
});

test('collection_field: tab titles from __ui ids in a template, following the item', () => {
  const collections = notesRegistry();
  load(collections, [{ id: 'n1', title: 'Pierwsza' }, { id: 'n2', title: 'Druga' }]);
  const page = makePage({
    collections,
    templates: [{ id: 'tab', root: text('t', FIELD('notes', P('__item'), 'title')) }],
  });
  page.ui.write(P('__ui', 'tabs'), ['n1', 'n2', 'gone']);
  page.ui.write(P('__ui', 'active'), 'n2');
  page.show(flex('root', [
    text('head', FIELD('notes', P('__ui', 'active'), 'title')),
    comp(LIST_TAG, [[0, P('__ui', 'tabs')], [1, 'tab'], [2, false], [3, 'default'], [4, false]], { id: 'tabs' }),
  ]));
  const titles = () => [...page.slotEl.querySelectorAll('[data-component-id="t"]')].map((e) => e.textContent);
  const head = () => page.slotEl.querySelector('[data-component-id="head"]').textContent;
  assert.deepEqual(titles(), ['Pierwsza', 'Druga', ''], 'an id not held reads null');
  assert.equal(head(), 'Druga');
  const notes = collections.get('notes');
  const read = notes.item.bind(notes);
  const visits = new Set();
  notes.item = id => { visits.add(id); return read(id); };
  change(collections, { upserts: [{ id: 'n2', title: 'Druga (zmieniona)' }] });
  assert.deepEqual([...visits], ['n2'], 'one edit must not read the fields of every other tab');
  assert.equal(head(), 'Druga (zmieniona)');
  assert.deepEqual(titles(), ['Pierwsza', 'Druga (zmieniona)', '']);
  page.ui.write(P('__ui', 'active'), 'n1');
  assert.equal(head(), 'Pierwsza');
  change(collections, { upserts: [{ id: 'n1', title: 'Nowa' }, { id: 'gone', title: 'Przywrócona' }] });
  assert.equal(head(), 'Nowa');
  assert.deepEqual(titles(), ['Nowa', 'Druga (zmieniona)', 'Przywrócona']);
});

// ----- S3 / S4 lists -----

const notesQuery = (filter) => [
  [0, [[[0, 'trashed'], [1, 'eq'], [2, LIT(false)]], [[0, 'tags'], [1, 'contains'], [2, BOUND('__ui', 'tag')]]]],
  [1, [[[0, 'updated_at'], [1, 'desc']]]],
  [2, ['title']],
  [3, filter],
];

function notesList(filter = BOUND('__ui', 'filter'), selected = true) {
  return comp(LIST_TAG, [
    [0, []], [1, 'row'], [2, false], [3, 'default'], [4, true],
    [7, 'notes'], [8, notesQuery(filter)], [9, 32],
    ...(selected ? [[10, P('__ui', 'list_selected')]] : []),
  ], {
    id: 'notes-list',
    handlers: [['item_click', {
      kind: 'local',
      action: {
        kind: 'list_add', path: P('__ui', 'tabs'), value: BOUND('__ui', 'list_selected'),
        max_len: 8, select_path: P('__ui', 'active_tab'),
      },
    }]],
  });
}

const rowTemplate = { id: 'row', root: text('r', BOUND('__item', 'title')) };
const tagTemplate = { id: 'tag', root: flex('tr', [text('tn', BOUND('__item', 'id')), text('tc', BOUND('__item', 'count'))]) };

function rowDrag(element, type, transfer) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'dataTransfer', { value: transfer });
  element.dispatchEvent(event);
  return event.defaultPrevented;
}

test('a virtual list drag carries no data and drops once, only inside its panel lifetime', async () => {
  const action = action_id => ({ kind: 'backend', action_id, params: {} });
  const tree = comp(TREE_TAG, [
    [0, P('tree')], [1, LIT([])], [3, 'default'], [4, false],
  ], { id: 'tree', handlers: [['drop', action('move')]] });
  const foreign = makePage({ collections: notesRegistry() });
  const nodes = { folder: { position: 'A', label: 'Destination' } };
  foreign.store.applySnapshot({ entries: [{ path: P('tree'), value: nodes }], state_revision: 0 });
  foreign.show(tree);
  const collections = notesRegistry();
  load(collections, Array.from({ length: 2000 }, (_, i) => ({
    id: 'record-' + i, title: 'Private text', updated_at: 2000 - i, trashed: false,
  })));
  const page = makePage({ collections, templates: [rowTemplate] });
  // Same addon_id, panel_id and epoch strings, different renderer lifetime.
  document.body.appendChild(foreign.slotEl);
  page.store.applySnapshot({ entries: [{ path: P('tree'), value: nodes }], state_revision: 0 });
  const list = notesList();
  list.handlers.push(['drag_start', action('start')], ['drag_end', action('end')]);
  page.show(flex('main', [list, tree]));
  const tfList = page.slotEl.querySelector('tf-list');
  const source = tfList.querySelector('.tf-list-item');
  const target = page.slotEl.querySelector('.tf-tree__row');
  const other = foreign.slotEl.querySelector('.tf-tree__row');
  const data = new window.DataTransfer();
  data.setData('text/plain', 'Private text');
  assert.equal(source.draggable, true);
  rowDrag(source, 'dragstart', data);
  assert.deepEqual([...data.types], ['application/x-tf-sdk-row']);
  assert.match(data.getData(data.types[0]), /^\d+-\d+-\d+-\d+$/);
  tfList.querySelector('.tf-list').scrollTop = 32000;
  tfList.refresh();
  assert.ok(source.isConnected && tfList.renderedRowCount <= 120);
  assert.equal(rowDrag(other, 'dragover', data), false);
  rowDrag(other, 'drop', data);
  assert.equal(foreign.sent.length, 0);
  assert.equal(rowDrag(target, 'dragover', data), true);
  assert.ok(target.classList.contains('tf-tree__row--drop-target'));
  const forged = new window.DataTransfer();
  forged.setData(data.types[0], 'another drag');
  rowDrag(target, 'drop', forged);
  assert.equal(page.sent.length, 1);
  assert.equal(rowDrag(target, 'drop', data), true);
  rowDrag(target, 'drop', data);
  rowDrag(source, 'dragend', data);
  await frame();
  assert.ok(!source.isConnected && !target.classList.contains('tf-tree__row--drop-target'));
  assert.equal(page.store.read(P('__ui', 'list_selected')), undefined);
  assert.deepEqual(page.sent.map(e => e.detail), [
    { source_id: 'record-0', data: null },
    { source_id: 'record-0', target_id: 'folder', position: 'inside' },
    { source_id: 'record-0', destination_id: 'folder' },
  ]);
});

test('row drops reject duplicate list destinations and removed sources before repaint', () => {
  const collections = notesRegistry();
  load(collections, [{ id: 'record', title: 'Private', trashed: false }]);
  const page = makePage({ collections, templates: [rowTemplate] });
  const source = notesList();
  source.handlers.push(['drag_start', { kind: 'local', action: { kind: 'noop' } }]);
  const target = comp(LIST_TAG, [
    [0, P('projects')], [1, 'default'], [2, false], [3, 'default'], [4, false],
  ], { id: 'projects', handlers: [['drop', { kind: 'backend', action_id: 'assign' }]] });
  page.store.applySnapshot({ entries: [{ path: P('projects'), value: [
    { id: 'p' }, { id: 'dup' }, { id: 'dup' },
  ] }], state_revision: 0 });
  page.show(flex('main', [source, target]));
  const [from, to, duplicate] = page.slotEl.querySelectorAll('.tf-list-item');
  const data = new window.DataTransfer();
  rowDrag(from, 'dragstart', data);
  assert.equal(rowDrag(duplicate, 'dragover', data), false);
  assert.equal(rowDrag(to, 'dragover', data), true);
  assert.equal(rowDrag(to, 'drop', data), true);
  rowDrag(from, 'dragstart', data);
  rowDrag(to, 'dragover', data);
  change(collections, { removes: ['record'] });
  assert.ok(from.isConnected);
  assert.equal(rowDrag(to, 'drop', data), false);
  assert.deepEqual(page.sent.map(e => e.detail), [
    { source_id: 'record', target_id: 'p', position: 'inside' },
  ]);
});

test('a filtered-out drag target cannot be highlighted again before repaint', () => {
  const collections = notesRegistry();
  const target = { id: 'b', title: 'Destination', trashed: false, updated_at: 1 };
  load(collections, [{ ...target, id: 'a', title: 'Source', updated_at: 2 }, target]);
  const page = makePage({ collections, templates: [rowTemplate] });
  const list = notesList();
  list.handlers.push(['drag_start', { kind: 'local', action: { kind: 'noop' } }],
    ['drop', { kind: 'backend', action_id: 'move' }]);
  page.show(list);
  const [from, to] = page.slotEl.querySelectorAll('.tf-list-item');
  const data = new window.DataTransfer();
  rowDrag(from, 'dragstart', data);
  assert.equal(rowDrag(to, 'dragover', data), true);
  assert.ok(to.classList.contains('tf-list-item--drop-target'));
  change(collections, { upserts: [{ ...target, trashed: true }] });
  assert.ok(to.isConnected && !to.classList.contains('tf-list-item--drop-target'));
  assert.equal(rowDrag(to, 'dragover', data), false);
  assert.equal(rowDrag(to, 'drop', data), false);
  assert.equal(page.sent.length, 0);
});

test('an unrelated collection update keeps the scroll position of a bound filter', async () => {
  const collections = notesRegistry();
  const row = { id: 'a', title: 'Żółw', trashed: false, filter: 'zolw' };
  load(collections, [row, ...Array.from({ length: 60 }, (_, i) => ({ ...row, id: 'b' + i }))]);
  const page = makePage({ collections, templates: [rowTemplate] });
  page.ui.write(P('__ui', 'active'), 'a');
  page.show(notesList(FIELD('notes', P('__ui', 'active'), 'filter'), false));
  const viewport = page.slotEl.querySelector('.tf-list');
  viewport.scrollTop = 32;
  const notes = collections.get('notes');
  const read = notes.item.bind(notes);
  const visits = new Set();
  notes.item = id => { visits.add(id); return read(id); };
  change(collections, { upserts: [{ ...row, title: 'Żółw morski' }] });
  change(collections, { upserts: [{ ...row, id: 'b0', title: 'Żółw błotny' }] });
  await frame();
  assert.equal(viewport.scrollTop, 32);
  assert.equal(page.slotEl.querySelectorAll('.tf-list-item')[1].textContent, 'Żółw błotny');
  assert.deepEqual([...visits].sort(), ['a', 'b0']);
  assert.equal(page.slotEl.querySelector('.tf-list-item').textContent, 'Żółw morski');
  change(collections, { upserts: [{ ...row, filter: 'kot' }] });
  await frame();
  assert.equal(viewport.scrollTop, 0);
  assert.equal(page.slotEl.querySelector('.tf-list-item'), null);
});

test('a List renders a derived collection (tags with counts) and follows note changes', async () => {
  const collections = notesRegistry(true);
  load(collections, [
    { id: 'a', title: 'A', tags: ['praca', 'pilne'], trashed: false },
    { id: 'b', title: 'B', tags: ['praca'], trashed: false },
    { id: 'c', title: 'C', tags: ['dom'], trashed: true },
  ]);
  const page = makePage({ collections, templates: [tagTemplate] });
  page.show(comp(LIST_TAG, [
    [0, []], [1, 'tag'], [2, false], [3, 'default'], [4, true],
    [7, 'tags'], [8, [[1, [[[0, 'count'], [1, 'desc']]]]]], [9, 28], [10, P('__ui', 'tag')],
  ], { id: 'tags' }));
  const rows = () => [...page.slotEl.querySelectorAll('.tf-list-item')]
    .sort((x, y) => Number(x.dataset.index) - Number(y.dataset.index))
    .map((r) => r.textContent);
  assert.deepEqual(rows(), ['praca2', 'pilne1']);
  change(collections, { upserts: [{ id: 'c', title: 'C', tags: ['dom', 'praca'], trashed: false }] });
  await frame();
  assert.deepEqual(rows(), ['praca3', 'dom1', 'pilne1']);
  // Picking a tag writes __ui.tag, the filter of the notes list.
  page.slotEl.querySelector('.tf-list-item[data-key="dom"]').click();
  assert.equal(page.store.read(P('__ui', 'tag')), 'dom');
  assert.equal(page.sent.length, 0);
});

// ----- S5 selected_path -----

function keydown(el, key) {
  el.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
}

test('selected_path: arrows write the id, Enter and click run item_click after the write', async () => {
  const collections = notesRegistry();
  load(collections, ['Żółw', 'Kot', 'Łoś', 'Pies'].map((title, i) => ({
    id: `n${i}`, title, updated_at: 10 - i, trashed: false, tags: i % 2 ? ['parz'] : [],
  })));
  const page = makePage({ collections, templates: [rowTemplate] });
  page.show(notesList());
  const box = page.slotEl.querySelector('tf-list .tf-list');
  const sel = () => page.store.read(P('__ui', 'list_selected'));
  const tabs = () => page.store.read(P('__ui', 'tabs'));
  assert.equal(box.getAttribute('role'), 'listbox');
  keydown(box, 'ArrowDown');
  keydown(box, 'ArrowDown');
  assert.equal(sel(), 'n1');
  const row = page.slotEl.querySelector('.tf-list-item[data-key="n1"]');
  assert.ok(row.classList.contains('selected'));
  assert.equal(box.getAttribute('aria-activedescendant'), row.id);
  keydown(box, 'Enter');
  await Promise.resolve();
  assert.deepEqual(tabs(), ['n1'], 'Enter = item_click of the selected row');
  // The click writes the path first: the handler adds the clicked id.
  page.slotEl.querySelector('.tf-list-item[data-key="n3"]').click();
  await Promise.resolve();
  assert.equal(sel(), 'n3');
  assert.deepEqual(tabs(), ['n1', 'n3']);
  assert.equal(page.store.read(P('__ui', 'active_tab')), 'n3');
  // Filtering keeps a visible selection; a hidden one highlights nothing and comes back.
  page.ui.write(P('__ui', 'tag'), 'parz');
  await Promise.resolve();
  assert.ok(page.slotEl.querySelector('.tf-list-item[data-key="n3"]').classList.contains('selected'));
  page.ui.write(P('__ui', 'filter'), 'kot');
  await Promise.resolve();
  assert.equal(page.slotEl.querySelectorAll('.tf-list-item.selected').length, 0);
  assert.equal(sel(), 'n3', 'the id stays');
  page.ui.write(P('__ui', 'filter'), null);
  await Promise.resolve();
  assert.ok(page.slotEl.querySelector('.tf-list-item[data-key="n3"]').classList.contains('selected'));
  keydown(box, 'ArrowUp');
  assert.equal(sel(), 'n1', 'arrows follow the filtered order');
  assert.equal(page.sent.length, 0);
});

test('a horizontal tab list activates on selection: the arrows load the highlighted tab', async () => {
  const collections = notesRegistry();
  const page = makePage({ collections, templates: [{ id: 'plain', root: text('x', BOUND('__item')) }] });
  page.ui.write(P('__ui', 'tabs'), ['a', 'b', 'c']);
  page.ui.write(P('__ui', 'active_tab'), 'a');
  page.show(comp(LIST_TAG, [
    [0, P('__ui', 'tabs')], [1, 'plain'], [2, false], [3, 'compact'], [4, false],
    [10, P('__ui', 'active_tab')], [11, 'horizontal'],
  ], { id: 'strip' }));
  // What the item_click handler (the addon's "load the active tab") sees.
  const loads = [];
  page.slotEl.querySelector('[data-component-id="strip"]').addEventListener('item_click', (e) => {
    loads.push([e.detail.id, page.store.read(P('__ui', 'active_tab'))]);
  });
  const box = page.slotEl.querySelector('tf-list .tf-list');
  assert.equal(box.getAttribute('role'), 'tablist');
  keydown(box, 'ArrowRight');
  assert.deepEqual(loads, [['b', 'b']], 'the pane follows the highlighted tab, path written first');
  keydown(box, 'End');
  assert.deepEqual(loads, [['b', 'b'], ['c', 'c']]);
  // Enter on the active tab activates nothing more; an arrow at the end moves nothing.
  keydown(box, 'Enter');
  keydown(box, 'End');
  assert.deepEqual(loads, [['b', 'b'], ['c', 'c']]);
  page.slotEl.querySelector('.tf-list-item[aria-posinset="1"]').click();
  assert.deepEqual(loads.at(-1), ['a', 'a']);
  assert.equal(page.sent.length, 0);
});
