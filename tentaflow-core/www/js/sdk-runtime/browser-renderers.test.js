// =============================================================================
// File: sdk-runtime/browser-renderers.test.js
// Description: Notes 2.0 browser renderers: keyed reconciliation that never
// moves the focused node, in-place update() of the Notes component set,
// templates with `__item`, BindSpec list / two_way, i18n BindRefs with
// plurals, the virtual collection List (row budget, one-row upsert), the new
// ColumnRender values, and Tabs / Tree / Split state kept in `__ui` through
// the real LocalActionExecutor without a single message to the server.
// =============================================================================

import { window } from './_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.MutationObserver !== 'function') globalThis.MutationObserver = window.MutationObserver;
// tf-table adopts controls.css at connect time through the bare `Document`
// global and a fetch; neither matters here.
globalThis.Document = window.Document;
if (window.ResizeObserver && !globalThis.ResizeObserver) globalThis.ResizeObserver = window.ResizeObserver;

await import('../components/tf-input.js');
await import('../components/tf-list.js');
await import('../components/tf-table.js');
await import('../components/tf-tree.js');
await import('../components/tf-tabs.js');
const { StateStore, UiState } = await import('./state-store.js');
const { UiFreshness } = await import('./ui-freshness.js');
const { LocalActionExecutor } = await import('./local-actions.js');
const { CollectionRegistry } = await import('./collection-store.js');
const { installFoldTable } = await import('./collection-query.js');
// protocol-wasm serves the fold table in the browser; these tests fold ASCII only.
installFoldTable([['ł', 'l']]);
const { ComponentRenderer, _clearComponentRendererRegistry } = await import('./component-renderer.js');
const { bootstrapSdkRuntime } = await import('./bootstrap.js');
const { SlotManager } = await import('./slot-manager.js');
const { LIST_TAG } = await import('./data-list-renderer.js');
const { FLEX_TAG, STACK_TAG } = await import('./layout-containers-renderers.js');
const { SIDEBAR_TAG, TABS_TAG } = await import('./layout-sidebar-tabs-renderer.js');
const { INPUT_TAG, TEXTAREA_TAG } = await import('./form-text-renderer.js');
const { BUTTON_TAG } = await import('./action-button-renderer.js');

const TEXT_TAG = 0x0201;
const P = (...segs) => segs.map((s) =>
  typeof s === 'number' ? { kind: 'index', value: s } : { kind: 'key', value: s });
const LIT = (value) => ({ kind: 'literal', value });
const BOUND = (...segs) => ({ kind: 'bound', path: P(...segs) });

function comp(tag, fields, extra = {}) {
  return {
    tag, id: extra.id ?? 'c1', fields,
    handlers: extra.handlers ?? null,
    bind: extra.bind ?? null,
    a11y: null, visibility: null, test_id: null,
  };
}
const text = (id, content) => comp(TEXT_TAG, [[0, content], [1, 'body']], { id });
const input = (id, path, placeholder = 'Type') =>
  comp(INPUT_TAG, [[0, 'text'], [1, path], [2, LIT(placeholder)], [3, LIT('Field')], [9, []], [18, 'md']], { id });
const flex = (id, children, gap = 'md') => comp(FLEX_TAG, [
  [0, 'column'], [1, gap], [2, 'start'], [3, 'stretch'], [4, 'no_wrap'], [5, children],
], { id });

const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

/// A page: real store with a `__ui` partition, the real local-action executor
/// over a host whose `sendAction` records what would go to the server, and a
/// renderer wired exactly like addon-app.js wires it.
function makePage({ templates = [], i18n = null, collections = null } = {}) {
  _clearComponentRendererRegistry();
  bootstrapSdkRuntime();
  document.body.innerHTML = '';
  const ui = new UiState({ storage: null });
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1, ui });
  const freshness = new UiFreshness({ resync: () => {} });
  const sent = [];
  const emitted = [];
  const host = {
    store,
    ui,
    freshness,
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
    eventDispatcher: {
      emit({ handler, dom_event }) {
        emitted.push(handler);
        exec.run(handler, dom_event && dom_event.detail);
      },
    },
    locale: 'pl',
    runLocal: (handler, detail) => exec.run(handler, detail),
    collections,
    i18n,
    templates,
  });
  const slotEl = document.createElement('div');
  document.body.appendChild(slotEl);
  const sm = new SlotManager({ store, componentRenderer: engine });
  sm.registerSlot('main', slotEl);
  const show = (fragment) => sm.handleSlotContent({ slot_id: 'main', fragment, state_overlay: null });
  return { store, engine, exec, sent, emitted, sm, slotEl, show };
}

function snapshot(store, entries) {
  store.applySnapshot({
    entries: Object.entries(entries).map(([k, value]) => ({ path: P(k), value })),
    state_revision: 0, truncated: false,
  });
}

// =============================================================================
// Keyed reconciliation
// =============================================================================

test('a keyed reorder keeps the focused tf-input element, its focus and caret', () => {
  const page = makePage();
  snapshot(page.store, { a: 'alpha', b: 'bravo', c: 'charlie' });
  page.show(flex('root', [input('a', P('a')), input('b', P('b')), input('c', P('c'))]));

  const root = page.slotEl.firstChild;
  const tfB = root.querySelector('[data-component-id="b"]');
  const inner = tfB.querySelector('input');
  assert.ok(inner, 'tf-input renders its native input');
  inner.focus();
  inner.value = 'bravo!';
  inner.setSelectionRange(3, 3);
  assert.equal(document.activeElement, inner);

  // b moves to the end, a new placeholder arrives for it.
  page.show(flex('root', [input('c', P('c')), input('a', P('a')), input('b', P('b'), 'Changed')]));

  assert.equal(page.slotEl.firstChild, root, 'the Flex wrapper is reused');
  const order = [...root.children].map((el) => el.getAttribute('data-component-id'));
  assert.deepEqual(order, ['c', 'a', 'b']);
  assert.equal(root.querySelector('[data-component-id="b"]'), tfB, 'same tf-input element');
  assert.equal(tfB.querySelector('input'), inner, 'same native input');
  assert.equal(document.activeElement, inner, 'focus survives');
  assert.equal(inner.selectionStart, 3, 'caret survives');
  assert.equal(inner.value, 'bravo!', 'typed text survives');
  assert.equal(tfB.getAttribute('placeholder'), 'Changed', 'the update reached the element');
});

// =============================================================================
// update() in place for the editor inputs (element identity keeps focus and caret)
// =============================================================================

const NOTES_SET = [
  ['Input',
    () => input('x', P('a'), 'First'),
    () => input('x', P('a'), 'Second'),
    (el) => el.getAttribute('placeholder') === 'Second'],
  ['Textarea',
    () => comp(TEXTAREA_TAG, [[0, P('a')], [1, LIT('First')], [2, LIT('Body')], [4, []], [10, 'md'], [12, false], [14, false]], { id: 'x' }),
    () => comp(TEXTAREA_TAG, [[0, P('a')], [1, LIT('Second')], [2, LIT('Body')], [4, []], [10, 'md'], [12, false], [14, true]], { id: 'x' }),
    (el) => el.getAttribute('placeholder') === 'Second'],
];

for (const [name, before, after, check] of NOTES_SET) {
  test(`${name} is updated in place, not rebuilt`, () => {
    const page = makePage({
      templates: [{ id: 'row', root: text('r', BOUND('__item', 'title')) }],
    });
    snapshot(page.store, { a: 'v', items: [{ id: 'i1', title: 'One' }], nodes: [{ id: 'n1', label: 'N' }] });
    page.show(before());
    const el = page.slotEl.firstChild;
    page.show(after());
    assert.equal(page.slotEl.firstChild, el, `${name} element identity`);
    assert.ok(check(el), `${name} shows the new fields`);
  });
}

// =============================================================================
// Templates, BindSpec list / two_way
// =============================================================================

test('a template instance reads __item from its item and the rest from the store', () => {
  const page = makePage({
    templates: [{
      id: 'card',
      root: flex('card', [text('t', BOUND('__item', 'title')), text('s', BOUND('suffix'))]),
    }],
  });
  snapshot(page.store, { suffix: '!' });
  const inst = page.engine.renderTemplate('card', { title: 'Hello' });
  assert.equal(inst.element.textContent, 'Hello!');
  inst.setItem({ title: 'Bye' });
  assert.equal(inst.element.textContent, 'Bye!');
  page.store.applyPatch({ base_revision: 0, new_revision: 1, ops: [{ path: P('suffix'), op: { kind: 'set', value: '?' } }] });
  assert.equal(inst.element.textContent, 'Bye?');
  inst.destroy();
  page.store.applyPatch({ base_revision: 1, new_revision: 2, ops: [{ path: P('suffix'), op: { kind: 'set', value: '#' } }] });
  assert.equal(inst.element.textContent, 'Bye?', 'a destroyed instance is unsubscribed');
});

test('BindSpec list keeps keyed instances and reorders them', () => {
  const page = makePage({ templates: [{ id: 'chip', root: text('c', BOUND('__item', 'name')) }] });
  snapshot(page.store, { tags: [{ id: 'x', name: 'X' }, { id: 'y', name: 'Y' }] });
  page.show(comp(STACK_TAG, [[2, []]], {
    id: 's', bind: { kind: 'list', path: P('tags'), item_template_id: 'chip', key_field: 'id' },
  }));
  const host = page.slotEl.firstChild;
  const [x, y] = host.children;
  assert.equal(host.textContent, 'XY');
  page.store.applyPatch({ base_revision: 0, new_revision: 1, ops: [{ path: P('tags'), op: { kind: 'set', value: [
    { id: 'y', name: 'Y2' }, { id: 'z', name: 'Z' }, { id: 'x', name: 'X' },
  ] } }] });
  assert.equal(host.textContent, 'Y2ZX');
  assert.equal(host.children[0], y, 'y reused');
  assert.equal(host.children[2], x, 'x reused');
});

test('BindSpec two_way on a __ui path writes locally and follows the store', async () => {
  const page = makePage();
  snapshot(page.store, {});
  page.show(comp(INPUT_TAG, [[0, 'text'], [1, P('__draft', 'unused')], [3, LIT('Filter')], [9, []], [18, 'md']], {
    id: 'q', bind: { kind: 'two_way', path: P('__ui', 'filter') },
  }));
  const el = page.slotEl.firstChild;
  el.value = 'abc';
  el.dispatchEvent(new CustomEvent('input', { detail: { value: 'abc' } }));
  await settle();
  assert.equal(page.store.read(P('__ui', 'filter')), 'abc');
  assert.equal(page.sent.length, 0, 'nothing sent');
  await page.exec.run({ kind: 'local', action: { kind: 'set_state', path: P('__ui', 'filter'), value: 'xyz' } });
  assert.equal(el.value, 'xyz', 'a store write reaches the control');
});

// =============================================================================
// i18n
// =============================================================================

test('i18n BindRef resolves args and Polish plurals, follows its bound arg', () => {
  const page = makePage({ i18n: { locale: 'pl', texts: { 'notes.count': '{count} {count|notatka|notatki|notatek}' } } });
  snapshot(page.store, { n: 1 });
  page.show(text('t', { kind: 'i18n', key: 'notes.count', args: [{ name: 'count', value: BOUND('n') }] }));
  const el = page.slotEl.firstChild;
  assert.equal(el.textContent, '1 notatka');
  const seen = [];
  for (const [rev, n] of [[1, 3], [2, 5], [3, 22], [4, 12]]) {
    page.store.applyPatch({ base_revision: rev - 1, new_revision: rev, ops: [{ path: P('n'), op: { kind: 'set', value: n } }] });
    seen.push(el.textContent);
  }
  assert.deepEqual(seen, ['3 notatki', '5 notatek', '22 notatki', '12 notatek']);
});

// =============================================================================
// Virtual collection List
// =============================================================================

function makeCollectionPage(count) {
  const collections = new CollectionRegistry({ onGap: () => {} });
  collections.declare([{ id: 'notes', maxItems: 10000 }]);
  const upserts = [];
  for (let i = 0; i < count; i++) upserts.push({ id: `n${i}`, title: `Note ${i}`, folder: i % 2 ? 'odd' : 'even' });
  assert.equal(collections.applyDelta({
    collectionId: 'notes', baseSeq: 0, seq: 1, reset: true, upserts, removes: [], finalChunk: true,
  }), 'applied');
  const page = makePage({
    collections,
    templates: [{ id: 'note_row', root: text('r', BOUND('__item', 'title')) }],
  });
  snapshot(page.store, {});
  const query = [
    [0, [[[0, 'folder'], [1, 'eq'], [2, BOUND('__ui', 'folder')]]]],
    [1, [[[0, 'title'], [1, 'asc']]]],
  ];
  page.show(comp(LIST_TAG, [
    [0, []], [1, 'note_row'], [2, false], [3, 'default'], [4, true],
    [7, 'notes'], [8, query], [9, 32],
  ], { id: 'notes-list' }));
  return { ...page, collections, tfList: page.slotEl.querySelector('tf-list') };
}

test('a virtual list over 10 000 items holds at most 120 rows, also after scrolling', async () => {
  const page = makeCollectionPage(10000);
  const tfList = page.tfList;
  assert.ok(tfList.hasAttribute('virtual'));
  const rows = () => tfList.querySelectorAll('.tf-list-item');
  assert.ok(rows().length > 0 && rows().length <= 120, `rows in DOM: ${rows().length}`);
  assert.equal(tfList.querySelector('.tf-list__spacer').style.height, `${10000 * 32}px`);

  const scroller = tfList.querySelector('.tf-list');
  scroller.scrollTop = 5000 * 32;
  scroller.dispatchEvent(new Event('scroll'));
  await frame();
  const after = [...rows()];
  assert.ok(after.length <= 120, `rows after scroll: ${after.length}`);
  const indices = after.map((r) => Number(r.dataset.index));
  assert.ok(indices.includes(5000), 'the row at the scroll position is rendered');
  assert.equal(after.find((r) => r.dataset.index === '5000').style.transform, `translateY(${5000 * 32}px)`);
});

test('a __ui filter re-queries the collection locally', async () => {
  const page = makeCollectionPage(10000);
  await page.exec.run({ kind: 'local', action: { kind: 'set_state', path: P('__ui', 'folder'), value: 'odd' } });
  await frame();
  assert.equal(page.tfList.querySelector('.tf-list__spacer').style.height, `${5000 * 32}px`);
  assert.ok([...page.tfList.querySelectorAll('.tf-list-item')].every((r) => {
    const n = Number(r.dataset.key.slice(1));
    return n % 2 === 1;
  }), 'only odd notes shown');
  assert.equal(page.sent.length, 0);
});

test('a __ui filter reaches the DOM before the next frame; filter writes of one handler refresh once', async () => {
  const page = makeCollectionPage(10000);
  const spacer = () => page.tfList.querySelector('.tf-list__spacer').style.height;
  const coll = page.collections.get('notes');
  let queries = 0;
  const realQuery = coll.query.bind(coll);
  coll.query = (...args) => { queries += 1; return realQuery(...args); };
  // Two writes in one handler: one refresh, in a microtask (no frame wait).
  page.store.ui.write(P('__ui', 'folder'), 'even');
  page.store.ui.write(P('__ui', 'folder'), 'odd');
  assert.equal(queries, 0, 'nothing runs inside the write');
  await Promise.resolve();
  assert.equal(queries, 1);
  assert.equal(spacer(), `${5000 * 32}px`);
  // A delta still waiting for its frame is folded into the filter refresh.
  page.collections.applyDelta({
    collectionId: 'notes', baseSeq: 1, seq: 2, reset: false,
    upserts: [], removes: ['n0'], finalChunk: true,
  });
  page.store.ui.write(P('__ui', 'folder'), 'odd');
  page.store.ui.write(P('__ui', 'folder'), null);
  await Promise.resolve();
  assert.equal(spacer(), `${9999 * 32}px`);
  const before = queries;
  await frame();
  assert.equal(queries, before, 'the cancelled frame refresh does not run again');
});

test('a one-row upsert mutates only that row subtree', async () => {
  const page = makeCollectionPage(200);
  const tfList = page.tfList;
  const target = tfList.querySelector('.tf-list-item[data-key="n1"]');
  assert.ok(target, 'row n1 is rendered');
  const records = [];
  const observer = new MutationObserver((list) => records.push(...list));
  observer.observe(tfList, { subtree: true, childList: true, attributes: true, characterData: true });

  page.collections.applyDelta({
    collectionId: 'notes', baseSeq: 1, seq: 2, reset: false,
    upserts: [{ id: 'n1', title: 'Note 1', folder: 'odd', pinned: true }], removes: [], finalChunk: true,
  });
  page.collections.applyDelta({
    collectionId: 'notes', baseSeq: 2, seq: 3, reset: false,
    upserts: [{ id: 'n1', title: 'Note 1 edited', folder: 'odd' }], removes: [], finalChunk: true,
  });
  await frame();
  await settle();
  observer.disconnect();

  assert.equal(target.textContent, 'Note 1 edited');
  assert.ok(records.length > 0, 'the row changed');
  const touchedRows = new Set(records.map((r) => {
    const node = r.target.nodeType === 1 ? r.target : r.target.parentNode;
    return node.closest('.tf-list-item');
  }));
  assert.equal(touchedRows.size, 1, 'one row subtree');
  assert.equal([...touchedRows][0], target);
});

test('a virtual list without a template refreshes a row whose item changed under the same key', () => {
  const page = makePage();
  snapshot(page.store, { items: [{ id: 'a', title: 'Alpha' }, { id: 'b', title: 'Bravo', sub: 'old' }] });
  page.show(comp(LIST_TAG, [
    [0, P('items')], [1, 'plain_row'], [2, false], [3, 'default'], [4, true], [9, 32],
  ], { id: 'plain' }));
  const row = () => page.slotEl.querySelector('.tf-list-item[data-key="b"]');
  const before = row();
  assert.equal(before.querySelector('.tf-list-item-title').textContent, 'Bravo');
  page.store.applyPatch({ base_revision: 0, new_revision: 1, ops: [
    { path: P('items', 1), op: { kind: 'set', value: { id: 'b', title: 'Bravo 2' } } },
  ] });
  assert.equal(row(), before, 'the row element is kept');
  assert.equal(row().querySelector('.tf-list-item-title').textContent, 'Bravo 2');
  assert.equal(row().querySelector('.tf-list-item-sub'), null, 'a field the item lost is gone');
});

test('a List update compares a query holding a BigInt literal without throwing', () => {
  const page = makeCollectionPage(10);
  const el = page.slotEl.firstChild;
  const list = (n) => comp(LIST_TAG, [
    [0, []], [1, 'note_row'], [2, false], [3, 'default'], [4, true],
    [7, 'notes'], [8, [[0, [[[0, 'rank'], [1, 'gt'], [2, LIT(n)]]]]]], [9, 32],
  ], { id: 'notes-list' });
  const prev = list(9007199254740993n);
  assert.doesNotThrow(() => page.engine.update(prev, list(9007199254740995n), el));
});

// =============================================================================
// Local Tabs / Tree / Split: state in __ui, nothing on the wire
// =============================================================================

test('Tabs select writes the active tab to __ui and sends nothing', async () => {
  const page = makePage();
  snapshot(page.store, {});
  page.show(comp(TABS_TAG, [
    [0, 'underlined'],
    [1, [[[0, 't1'], [1, LIT('One')], [4, false]], [[0, 't2'], [1, LIT('Two')], [4, false]]]],
    [2, BOUND('__ui', 'tab')], [3, 'tc'], [4, 'default'],
  ], { id: 'tabs' }));
  page.slotEl.querySelectorAll('button.tf-tab')[1].click();
  await settle();
  assert.equal(page.store.read(P('__ui', 'tab')), 't2');
  assert.equal(page.sent.length, 0);
  assert.equal(page.emitted.length, 0);
  assert.equal(page.slotEl.querySelector('tf-tabs').getAttribute('value'), 't2');
});
