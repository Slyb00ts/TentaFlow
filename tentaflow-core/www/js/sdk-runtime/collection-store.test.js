// =============================================================================
// File: sdk-runtime/collection-store.test.js
// Purpose: CollectionDelta application (reset, chunks, upserts / removes,
// max_items, a chunked reset staged until its final chunk), seq continuity
// and gap reporting, cursors for PanelOpen, and
// List queries: AND conditions, null-off, stable sort with the id
// tie-breaker, folded text search ("zolw" finds "Żółw") and the 30 ms budget
// for 10 000 items; folds made when an item arrives and a sort kept while
// only the filter changes (with a micro-benchmark of the N2 filters); the
// partition cache that keeps a closed panel's collections (LRU, item bound,
// owner change). N3: the overlapping-window continuity rule (out-of-order
// and already-held deltas), counts kept per delta, derived collections
// (array field values with counts) and sort presets.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { CollectionRegistry, CollectionPartitions, deltaContinuity, deltaCursorAfter } from './collection-store.js';
import { runCommit } from './apply-transaction.js';
import { installFoldTable, compileQuery, foldText } from './collection-query.js';

// The fold table the wasm codec serves, for the letters these tests use.
installFoldTable([
  ['Ż', 'z'], ['ż', 'z'], ['ó', 'o'], ['Ó', 'o'], ['ł', 'l'], ['Ł', 'l'], ['ą', 'a'], ['ę', 'e'],
  ['ś', 's'], ['ć', 'c'], ['ń', 'n'], ['ź', 'z'], ['é', 'e'], ['ü', 'u'],
]);

const bound = (...keys) => ({ kind: 'bound', path: keys.map((value) => ({ kind: 'key', value })) });
const literal = (value) => ({ kind: 'literal', value });

function delta(collectionId, baseSeq, seq, { upserts = [], removes = [], reset = false, finalChunk = true } = {}) {
  return { collectionId, baseSeq, seq, upserts, removes, reset, finalChunk };
}

function registry() {
  const gaps = [];
  const reg = new CollectionRegistry({ onGap: (id) => gaps.push(id) });
  return { reg, gaps };
}

test('a storage move cannot continue the previous clock, even across a staged reset', () => {
  const { reg } = registry();
  reg.declare([{ id: 'notes', maxItems: 10 }]);
  const c = reg.get('notes');
  reg.applyDelta({ ...delta('notes', 0, 50, { reset: true, upserts: [{ id: 'old' }] }), origin: 1 });
  assert.equal(reg.canApplyAll([{ ...delta('notes', 50, 51), origin: 2 }]), false);
  const first = { ...delta('notes', 0, 1, { reset: true, finalChunk: false, upserts: [{ id: 'new' }] }), origin: 2 };
  const last = { ...delta('notes', 1, 2), origin: 2 };
  assert.equal(reg.canApplyAll([first, last]), true);
  assert.equal(reg.applyDelta(first), 'applied');
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 50, origin: 1 }]);
  assert.equal(reg.applyDelta(last), 'applied');
  assert.equal(c.item('old'), undefined);
  assert.equal(c.item('new').id, 'new');
  assert.deepEqual(reg.reportCursors(), [{ collectionId: 'notes', seq: 2, origin: 2 }]);
});

test('a nested delta cannot replace the ids awaiting item notifications', () => {
  const { reg } = registry();
  reg.declare([{ id: 'notes', maxItems: 10 }]);
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a' }, { id: 'b' }] }));
  const heard = new Set();
  for (const id of ['a', 'b']) c.subscribeItem(id, ['title'], () => heard.add(id));
  const stop = c.subscribe(() => {
    stop();
    reg.applyDelta(delta('notes', 2, 3, { upserts: [{ id: 'b', title: 'Nested' }] }));
  });
  reg.applyDelta(delta('notes', 1, 2, { upserts: [{ id: 'a', title: 'First' }] }));
  assert.deepEqual(heard, new Set(['a', 'b']));
});

test('reset, upserts and removes with seq continuity; listeners hear each delta', () => {
  const { reg, gaps } = registry();
  reg.declare([{ id: 'notes', maxItems: 100 }]);
  const c = reg.get('notes');
  const heard = [];
  const off = c.subscribe((col) => heard.push(col.version));
  assert.equal(reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a', t: 1 }, { id: 'b', t: 2 }] })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 1, 2, { upserts: [{ id: 'a', t: 9 }, { id: 'c', t: 3 }], removes: ['b'] })), 'applied');
  assert.deepEqual(c.item('a'), { id: 'a', t: 9 });
  assert.equal(c.item('b'), undefined);
  assert.equal(c.size, 2);
  assert.deepEqual(heard, [1, 2]);
  off();
  reg.applyDelta(delta('notes', 2, 3, { upserts: [{ id: 'd' }] }));
  assert.deepEqual(heard, [1, 2]);
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 3 }]);
  assert.deepEqual(gaps, []);
});

test('chunks: loading until final_chunk', () => {
  const { reg } = registry();
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a' }], finalChunk: false }));
  assert.equal(c.loading, true);
  reg.applyDelta(delta('notes', 1, 2, { upserts: [{ id: 'b' }], finalChunk: true }));
  assert.equal(c.loading, false);
  assert.equal(c.size, 2);
});

test('a chunked reset keeps the cached rows until its final chunk, then swaps them at once', () => {
  const { reg, gaps } = registry();
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 3, { reset: true, upserts: [{ id: 'old1' }, { id: 'old2' }] }));
  const heard = [];
  c.subscribe(() => heard.push(c.size));
  assert.equal(reg.applyDelta(delta('notes', 0, 10, { reset: true, upserts: [{ id: 'new1' }], finalChunk: false })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['old1', 'old2'], 'the first chunk does not clear the list');
  assert.equal(c.loading, true);
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 3 }], 'a resync continues from the rows held');
  assert.equal(reg.canApplyAll([delta('notes', 10, 11, { upserts: [{ id: 'x' }], finalChunk: false })]), true,
    'the next chunk continues the staged reset');
  reg.applyDelta(delta('notes', 10, 11, { upserts: [{ id: 'new2' }, { id: 'gone' }], finalChunk: false }));
  reg.applyDelta(delta('notes', 11, 12, { removes: ['gone'], upserts: [{ id: 'new3' }], finalChunk: true }));
  assert.deepEqual(c.query({}, null).ids, ['new1', 'new2', 'new3']);
  assert.equal(c.loading, false);
  assert.deepEqual(heard, [3], 'listeners hear the swap once');
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 12 }]);
  assert.deepEqual(gaps, []);
});

test('a gap inside a chunked reset keeps the cached rows; the resync drops the staged ones', () => {
  const { reg, gaps } = registry();
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 3, { reset: true, upserts: [{ id: 'old' }] }));
  reg.applyDelta(delta('notes', 0, 10, { reset: true, upserts: [{ id: 'new1' }], finalChunk: false }));
  assert.equal(reg.applyDelta(delta('notes', 15, 16, { upserts: [{ id: 'x' }] })), 'gap');
  assert.deepEqual(gaps, ['notes']);
  assert.deepEqual(c.query({}, null).ids, ['old']);
  // The resync PanelOpen reports the committed cursor; the addon continues from it.
  assert.deepEqual(reg.reportCursors(), [{ collectionId: 'notes', seq: 3 }]);
  assert.equal(reg.applyDelta(delta('notes', 3, 4, { upserts: [{ id: 'more' }] })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['more', 'old'], 'id order');
});

test('a gap is reported once and later deltas wait for the resync', () => {
  const { reg, gaps } = registry();
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a' }] }));
  assert.equal(reg.applyDelta(delta('notes', 3, 4, { upserts: [{ id: 'x' }] })), 'gap');
  assert.equal(reg.applyDelta(delta('notes', 4, 5, { upserts: [{ id: 'y' }] })), 'ignored');
  assert.deepEqual(gaps, ['notes']);
  assert.equal(reg.get('notes').item('x'), undefined);
  // The resync PanelOpen carries the cursor; the addon continues from it.
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 1 }]);
  assert.equal(reg.applyDelta(delta('notes', 1, 5, { upserts: [{ id: 'x' }, { id: 'y' }] })), 'applied');
  assert.equal(reg.get('notes').stalled, false);
  // Or answers with a reset.
  reg.applyDelta(delta('notes', 9, 10, {}));
  assert.equal(reg.applyDelta(delta('notes', 0, 11, { reset: true, upserts: [{ id: 'z' }] })), 'applied');
  assert.equal(reg.get('notes').size, 1);
  assert.deepEqual(gaps, ['notes', 'notes']);
});

test('a first delta that is not a reset is a gap; clearStalls re-arms the report', () => {
  const { reg, gaps } = registry();
  assert.equal(reg.applyDelta(delta('notes', 4, 5, {})), 'gap');
  assert.equal(reg.applyDelta(delta('notes', 5, 6, {})), 'ignored');
  reg.clearStalls();
  assert.equal(reg.applyDelta(delta('notes', 6, 7, {})), 'gap');
  assert.deepEqual(gaps, ['notes', 'notes']);
});

test('max_items over the limit starts the collection over', () => {
  const { reg, gaps } = registry();
  const warn = console.warn;
  console.warn = () => {};
  try {
    reg.declare([{ id: 'n', maxItems: 2 }]);
    reg.applyDelta(delta('n', 0, 1, { reset: true, upserts: [{ id: 'a' }, { id: 'b' }] }));
    assert.equal(reg.applyDelta(delta('n', 1, 2, { upserts: [{ id: 'c' }] })), 'gap');
    assert.deepEqual(gaps, ['n']);
    assert.deepEqual(reg.cursors(), []);
  } finally {
    console.warn = warn;
  }
});

test('BigInt seq values are accepted; malformed deltas ignored', () => {
  const { reg } = registry();
  assert.equal(reg.applyDelta(delta('n', 0n, 1n, { reset: true })), 'applied');
  assert.equal(reg.applyDelta(delta('n', 2, 2, {})), 'ignored');
  assert.equal(reg.applyDelta({ seq: 3 }), 'ignored');
});

function seeded() {
  const { reg } = registry();
  reg.applyDelta(delta('n', 0, 1, {
    reset: true,
    upserts: [
      { id: 'n3', title: 'Żółw w ogrodzie', tag: 'home', prio: 2, done: false },
      { id: 'n1', title: 'Zakupy', tag: 'home', prio: 1, done: true },
      { id: 'n2', title: 'Raport', tag: 'work', prio: 2, done: false },
      { id: 'n4', title: 'Café', tag: 'work', prio: 1, done: false },
      { id: 'n5', title: 'Bez priorytetu', tag: 'work', done: false },
    ],
  }));
  return reg.get('n');
}

test('query: AND conditions; a null value switches its condition off', () => {
  const c = seeded();
  const ui = { tag: 'work', done: null };
  const resolve = (ref) => ui[ref.path.at(-1).value];
  const q = {
    conditions: [
      { field: 'tag', op: 'eq', value: bound('__ui', 'tag') },
      { field: 'done', op: 'eq', value: bound('__ui', 'done') },
    ],
  };
  assert.deepEqual(c.query(q, resolve), { ids: ['n2', 'n4', 'n5'], total: 5 });
  ui.done = false;
  ui.tag = 'home';
  assert.deepEqual(c.query(q, resolve).ids, ['n3']);
  ui.tag = null;
  ui.done = null;
  assert.equal(c.query(q, resolve).ids.length, 5);
});

test('query: stable sort with id as the final tie-breaker, absent values last', () => {
  const c = seeded();
  const asc = c.query({ sort: [{ field: 'prio', direction: 'asc' }] }, null).ids;
  assert.deepEqual(asc, ['n1', 'n4', 'n2', 'n3', 'n5']);
  const desc = c.query({ sort: [{ field: 'prio', direction: 'desc' }] }, null).ids;
  assert.deepEqual(desc, ['n2', 'n3', 'n1', 'n4', 'n5']);
  const byTitle = c.query({ sort: [{ field: 'title', direction: 'asc' }] }, null).ids;
  assert.deepEqual(byTitle, ['n5', 'n4', 'n2', 'n1', 'n3']);
});

test('query: text search folds diacritics and case on both sides', () => {
  const c = seeded();
  assert.deepEqual(c.query({ text_fields: ['title'], text: literal('zolw') }, null).ids, ['n3']);
  assert.deepEqual(c.query({ text_fields: ['title'], text: literal('ŻÓŁW ogr') }, null).ids, ['n3']);
  assert.deepEqual(c.query({ text_fields: ['title'], text: literal('cafe') }, null).ids, ['n4']);
  assert.equal(c.query({ text_fields: ['title'], text: literal('') }, null).ids.length, 5);
  assert.equal(foldText('Żółw'), 'zolw');
});

test('query: the FieldMap form decoded from the wire', () => {
  const c = seeded();
  const wire = [
    [0, [[[0, 'tag'], [1, 'eq'], [2, literal('work')]]]],
    [1, [[[0, 'prio'], [1, 'desc']]]],
    [2, ['title']],
    [3, literal('ra')],
  ];
  const plan = compileQuery(wire, null);
  assert.equal(plan.conditions.length, 1);
  assert.deepEqual(c.query(wire, null).ids, ['n2']);
});

test('query: mixed deltas preserve previous results, folded filters and id tie breaks', () => {
  const { reg } = registry();
  const row = (id, rank, title = 'Żółw') => ({ id, rank, title });
  reg.applyDelta(delta('n', 0, 1, { reset: true, upserts: [
    row('a', 1), row('b', 2), row('c', 3), row('d', 4, 'kot'), row('e', 5), row('f', 2),
  ] }));
  const c = reg.get('n');
  const q = { sort: [{ field: 'rank', direction: 'desc' }], text_fields: ['title'], text: literal('zolw') };
  const first = c.query(q, null).ids;
  assert.equal(c.query(q, null).ids, first);
  reg.applyDelta(delta('n', 1, 2, {
    removes: ['c'], upserts: [row('a', 2), row('b', 5, 'kot'), row('d', 6, 'Żółw zielony'), row('g', null)],
  }));
  const narrow = (text) => c.query({ ...q, text: literal(text) }, null).ids;
  assert.deepEqual(narrow('zolw zi'), ['d'], 'a newly matching row can enter a narrower search');
  const next = c.query(q, null).ids;
  const read = c._items.get.bind(c._items);
  const visits = new Set();
  c._items.get = id => { visits.add(id); return read(id); };
  assert.deepEqual(narrow('Żółw ziel'), ['d']);
  assert.deepEqual([...visits], ['d'], 'typing more searches just the previous matches');
  delete c._items.get;
  assert.deepEqual(first, ['e', 'c', 'b', 'f', 'a']);
  assert.deepEqual(next, ['d', 'e', 'a', 'f', 'g']);
  reg.applyDelta(delta('n', 2, 3, { upserts: [row('a', 2, 'Żółw morski')] }));
  assert.equal(c.query(q, null).ids, next);
  const batch = Array.from({ length: 16 }, (_, i) => row(String(i), i, 'kot'));
  reg.applyDelta(delta('n', 3, 4, { upserts: batch }));
  reg.applyDelta(delta('n', 4, 5, { upserts: [{ ...row('a', 2), preview: 'A' }] }));
  assert.equal(c.query(q, null).ids, next, 'a batched update outside the result keeps its identity');
  reg.applyDelta(delta('n', 5, 6, { upserts: [row('b', 8), row('a', 3)] }));
  reg.applyDelta(delta('n', 6, 7, { removes: ['a', 'g'], upserts: [row('b', 2)] }));
  assert.deepEqual(c.query(q, null).ids, ['d', 'e', 'b', 'f']);
  assert.deepEqual(next, ['d', 'e', 'a', 'f', 'g']);
});

test('performance: filtering 10 000 items fits in 30 ms', () => {
  const { reg } = registry();
  const words = ['Żółw', 'notatka', 'spotkanie', 'raport', 'zakupy', 'kot', 'pies', 'łódź'];
  const upserts = [];
  for (let i = 0; i < 10000; i++) {
    upserts.push({
      id: `n${String(i).padStart(5, '0')}`,
      title: `${words[i % 8]} ${words[(i * 7) % 8]} ${i}`,
      tag: i % 3 === 0 ? 'work' : 'home',
      prio: i % 5,
    });
  }
  reg.declare([{ id: 'n', maxItems: 10000 }]);
  reg.applyDelta(delta('n', 0, 1, { reset: true, upserts }));
  const c = reg.get('n');
  const q = (text) => ({
    conditions: [{ field: 'tag', op: 'eq', value: literal('work') }],
    sort: [{ field: 'prio', direction: 'desc' }, { field: 'title', direction: 'asc' }],
    text_fields: ['title'],
    text: literal(text),
  });
  c.query(q('warm'), null); // builds the per-item fold cache once
  let worst = 0;
  for (const text of ['zolw', 'lodz not', 'kot', 'spot']) {
    const t0 = performance.now();
    const r = c.query(q(text), null);
    worst = Math.max(worst, performance.now() - t0);
    assert.ok(r.ids.length > 0, text);
  }
  assert.ok(worst < 30, `worst query took ${worst.toFixed(1)} ms`);
});

test('an upsert refolds its item; a remove and a reset drop the folds', () => {
  const { reg } = registry();
  reg.applyDelta(delta('n', 0, 1, { reset: true, upserts: [{ id: 'a', title: 'Kot' }, { id: 'b', title: 'Pies' }] }));
  const c = reg.get('n');
  const q = (text) => ({ conditions: [{ field: 'title', op: 'contains', value: literal(text) }] });
  assert.deepEqual(c.query(q('kot'), null).ids, ['a']);
  reg.applyDelta(delta('n', 1, 2, { upserts: [{ id: 'a', title: 'Żółw' }] }));
  assert.deepEqual(c.query(q('kot'), null).ids, []);
  assert.deepEqual(c.query(q('zolw'), null).ids, ['a']);
  reg.applyDelta(delta('n', 2, 3, { removes: ['b'] }));
  assert.equal(c._folded.has('b'), false);
  reg.applyDelta(delta('n', 3, 4, { reset: true, upserts: [{ id: 'c', title: 'Kot' }] }));
  assert.deepEqual([...c._folded.keys()], ['c']);
  assert.deepEqual(c.query(q('zolw'), null).ids, []);
});

// ----- kept partitions and forgotten cursors -----

test('declare drops a held collection the shell no longer declares', () => {
  const { reg } = registry();
  reg.declare([{ id: 'a', maxItems: 10 }, { id: 'b', maxItems: 10 }]);
  reg.applyDelta(delta('a', 0, 1, { reset: true, upserts: [{ id: 'x' }] }));
  reg.applyDelta(delta('b', 0, 1, { reset: true, upserts: [{ id: 'y' }] }));
  reg.declare([{ id: 'a', maxItems: 10 }]);
  assert.deepEqual(reg.cursors(), [{ collectionId: 'a', seq: 1 }]);
  assert.equal(reg.itemCount(), 1);
});

function fillTo(reg, id, n) {
  const upserts = Array.from({ length: n }, (_, i) => ({ id: `${id}-${i}` }));
  reg.declare([{ id, maxItems: 10000 }]);
  reg.applyDelta(delta(id, 0, 1, { reset: true, upserts }));
}

test('partitions: a released panel is kept with its rows; the session takes over gap reports', () => {
  const parts = new CollectionPartitions();
  const gapsA = [];
  const key = { owner: 'srv|alice', panel: 'notes|main' };
  const reg = parts.acquire(key, (id) => gapsA.push(id));
  fillTo(reg, 'c', 3);
  let heard = 0;
  reg.get('c').subscribe(() => { heard += 1; });
  parts.release(reg);
  const gapsB = [];
  const again = parts.acquire(key, (id) => gapsB.push(id));
  assert.equal(again, reg);
  assert.deepEqual(again.cursors(), [{ collectionId: 'c', seq: 1 }]);
  again.applyDelta(delta('c', 5, 6, { upserts: [{ id: 'q' }] }));
  assert.deepEqual(gapsA, []);
  assert.deepEqual(gapsB, ['c']);
  assert.equal(heard, 0, 'listeners of the closed session were dropped');
});

test('partitions: LRU by panel count and by items; the panel in use is never evicted', () => {
  const parts = new CollectionPartitions({ maxPartitions: 2, maxItems: 100 });
  const owner = 'srv|alice';
  const open = (panel, n) => {
    const reg = parts.acquire({ owner, panel }, () => {});
    fillTo(reg, 'c', n);
    return reg;
  };
  const a = open('a', 10);
  parts.release(a);
  const b = open('b', 10);
  parts.release(b);
  const c = open('c', 10);
  parts.release(c);
  assert.equal(parts.size, 2);
  assert.notEqual(parts.acquire({ owner, panel: 'a' }, () => {}), a, 'the oldest panel was evicted');
  parts.clear();
  const big = open('big', 90);
  const small = open('small', 20);
  assert.equal(parts.size, 2, 'both in use: nothing evicted over the item bound');
  parts.release(small);
  assert.equal(parts.size, 1, 'released and over the item bound: evicted');
  assert.equal(parts.acquire({ owner, panel: 'big' }, () => {}), big);
});

test('partitions: another owner drops every kept partition', () => {
  const parts = new CollectionPartitions();
  const reg = parts.acquire({ owner: 'srv|alice', panel: 'notes|main' }, () => {});
  fillTo(reg, 'c', 2);
  parts.release(reg);
  const bob = parts.acquire({ owner: 'srv|bob', panel: 'notes|main' }, () => {});
  assert.notEqual(bob, reg);
  assert.equal(parts.size, 1);
  assert.deepEqual(bob.cursors(), []);
  parts.release(bob);
  assert.notEqual(parts.acquire({ owner: 'srv|alice', panel: 'notes|main' }, () => {}), reg);
});


// ----- N3 S1: continuity of overlapping windows -----

const at = (seq) => ({ seq, resetting: false, reported: false });
const reportedAt = (seq) => ({ seq, resetting: false, reported: true });
const win = (baseSeq, seq, reset = false, finalChunk = true) => ({ baseSeq, seq, reset, finalChunk });

test('deltaContinuity matches CollectionDelta::continuity', () => {
  // The cases of the spec's tests (collection.rs).
  assert.equal(deltaContinuity(win(4, 5), at(4)), 'apply');
  assert.equal(deltaContinuity(win(4, 5), at(3)), 'gap');
  assert.equal(deltaContinuity(win(4, 5), at(5)), 'held');
  assert.equal(deltaContinuity(win(4, 5), at(9)), 'held');
  assert.equal(deltaContinuity(win(4, 5), reportedAt(3)), 'gap');
  assert.equal(deltaContinuity(win(4, 5), reportedAt(5)), 'held');
  assert.equal(deltaContinuity(win(4, 5, true), at(0)), 'apply');
  assert.equal(deltaContinuity(win(4, 5, true), at(4)), 'apply');
  // A late, older reset of another sender is held, but the first answer
  // to the PanelOpen that reported the cursor may restart lower.
  assert.equal(deltaContinuity(win(4, 5, true), at(5)), 'held');
  assert.equal(deltaContinuity(win(4, 5, true), at(99)), 'held');
  assert.equal(deltaContinuity(win(4, 5, true), reportedAt(99)), 'apply');
  let cursor = at(5);
  for (const [base, seq, expected] of [
    [5, 7, 'apply'], [5, 6, 'held'], [5, 8, 'apply'], [6, 8, 'held'], [9, 10, 'gap'], [2, 10, 'apply'],
  ]) {
    assert.equal(deltaContinuity(win(base, seq), cursor), expected, `${base}..${seq} at ${cursor.seq}`);
    if (expected === 'apply') cursor = deltaCursorAfter(win(base, seq), cursor);
  }
  assert.deepEqual(cursor, at(10));
  // The browser has no rows to continue: anything but a reset is a gap.
  assert.equal(deltaContinuity(win(0, 1), null), 'gap');
  assert.equal(deltaContinuity(win(0, 1, true), null), 'apply');
});

// Runs `steps` ([delta, expected]) through the rule, applying what applies.
function runContinuity(cursor, steps) {
  for (const [d, expected] of steps) {
    const got = deltaContinuity(d, cursor);
    assert.equal(got, expected, `${d.baseSeq}..${d.seq} reset=${d.reset}`);
    if (got === 'apply') cursor = deltaCursorAfter(d, cursor);
  }
  return cursor;
}

test('deltaContinuity: a chunked reset admits only its next chunk (spec cases)', () => {
  // A reset in chunks 349..=352 and a tick's window (320, 352].
  assert.deepEqual(runContinuity(at(300), [
    [win(348, 349, true, false), 'apply'],
    [win(349, 350, false, false), 'apply'],
    [win(320, 352, false, true), 'gap'],
    [win(350, 351, false, false), 'apply'],
    [win(351, 352, false, true), 'apply'],
  ]), at(352));
  assert.equal(deltaContinuity(win(320, 352), at(352)), 'held', 'after the final chunk the window is held');
  const mid = deltaCursorAfter(win(348, 349, true, false), at(300));
  assert.deepEqual(mid, { seq: 349, resetting: true, reported: false });
  assert.equal(deltaContinuity(win(349, 350, false, false), mid), 'apply');
  assert.equal(deltaContinuity(win(300, 360), mid), 'gap');
  assert.equal(deltaContinuity(win(350, 360), mid), 'gap');
  assert.equal(deltaContinuity(win(347, 348, true, false), mid), 'held');
  assert.equal(deltaContinuity(win(348, 349, true, false), mid), 'held');
  assert.equal(deltaContinuity(win(340, 349), mid), 'held');
  const newer = win(359, 360, true, false);
  assert.equal(deltaContinuity(newer, mid), 'apply');
  assert.equal(deltaCursorAfter(newer, mid).resetting, true);
  assert.equal(deltaCursorAfter(win(359, 360, true, true), mid).resetting, false);
  assert.equal(deltaCursorAfter(win(300, 360, false, false), at(300)).resetting, false);
  // Two senders repeating one reset interleave; a late older reset is held.
  assert.deepEqual(runContinuity(at(300), [
    [win(348, 349, true, false), 'apply'],
    [win(349, 350, false, false), 'apply'],
    [win(348, 349, true, false), 'held'],
    [win(349, 350, false, false), 'held'],
    [win(350, 351, false, false), 'apply'],
    [win(350, 351, false, false), 'held'],
    [win(351, 352, false, true), 'apply'],
    [win(351, 352, false, true), 'held'],
    [win(339, 340, true, true), 'held'],
  ]), at(352));
});

// Committed rows at seq 300, then the first two chunks of a reset 349..=352.
function midReset() {
  const { reg, gaps } = registry();
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 300, { reset: true, upserts: [{ id: 'old', t: 300 }] }));
  const heard = [];
  c.subscribe(() => heard.push(c.size));
  assert.equal(reg.applyDelta(delta('notes', 348, 349, { reset: true, upserts: [{ id: 'r1' }], finalChunk: false })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 349, 350, { upserts: [{ id: 'r2' }], finalChunk: false })), 'applied');
  return { reg, gaps, c, heard };
}

test('a chunked reset is a transaction: another sender\'s final window never commits the staged copy', () => {
  const { reg, gaps, c, heard } = midReset();
  assert.equal(reg.canApplyAll([delta('notes', 320, 352, { upserts: [{ id: 'tick' }] })]), false);
  // Spec sequence: reset 349 (not final), 350, a fan-out window (320, 352]
  // is a gap, then 351 and 352 continue the reset. The window carries only
  // what changed; the reset's chunks 351 and 352 still hold items it does not.
  assert.equal(reg.applyDelta(delta('notes', 320, 352, { upserts: [{ id: 'tick' }], finalChunk: true })), 'gap');
  assert.deepEqual(gaps, ['notes']);
  assert.deepEqual(c.query({}, null).ids, ['old'], 'the committed rows stay');
  assert.deepEqual(heard, [], 'nothing was committed');
  assert.equal(c.loading, true, 'the staged reset is kept: a gap does not move the cursor');
  assert.equal(reg.applyDelta(delta('notes', 350, 351, { upserts: [{ id: 'r3' }], finalChunk: false })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 351, 352, { upserts: [{ id: 'r4' }], finalChunk: true })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['r1', 'r2', 'r3', 'r4']);
  assert.deepEqual(heard, [4], 'one swap');
  assert.equal(c.loading, false);
  // A late, older reset after the final chunk is already held.
  assert.equal(reg.applyDelta(delta('notes', 339, 340, { reset: true, upserts: [{ id: 'stale' }] })), 'held');
  assert.deepEqual(c.query({}, null).ids, ['r1', 'r2', 'r3', 'r4']);
  // The resync started by the gap reports the cursor the reset reached.
  assert.deepEqual(reg.reportCursors(), [{ collectionId: 'notes', seq: 352 }]);
  assert.equal(reg.applyDelta(delta('notes', 352, 353, { upserts: [{ id: 'tick' }] })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['r1', 'r2', 'r3', 'r4', 'tick']);
  assert.deepEqual(gaps, ['notes']);
});

test('a chunked reset completes when the other sender\'s window is dropped before it (as Core does)', () => {
  const { reg, gaps, c, heard } = midReset();
  assert.equal(reg.applyDelta(delta('notes', 350, 351, { upserts: [{ id: 'r3' }], finalChunk: false })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 351, 352, { upserts: [{ id: 'r4' }], finalChunk: true })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['r1', 'r2', 'r3', 'r4']);
  assert.deepEqual(heard, [4], 'one swap');
  // The tick's window arriving after the final chunk is held.
  assert.equal(reg.applyDelta(delta('notes', 320, 352, { upserts: [{ id: 'tick' }] })), 'held');
  // A late, older reset never replaces the rows.
  assert.equal(reg.applyDelta(delta('notes', 339, 340, { reset: true, upserts: [{ id: 'stale' }] })), 'held');
  assert.equal(reg.applyDelta(delta('notes', 351, 352, { reset: true, upserts: [{ id: 'stale' }] })), 'held');
  assert.deepEqual(c.query({}, null).ids, ['r1', 'r2', 'r3', 'r4']);
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 352 }]);
  assert.deepEqual(gaps, []);
});

test('two senders repeating one chunked reset interleave without a gap', () => {
  const { reg, gaps, c } = midReset();
  assert.equal(reg.applyDelta(delta('notes', 348, 349, { reset: true, upserts: [{ id: 'r1' }], finalChunk: false })), 'held');
  assert.equal(reg.applyDelta(delta('notes', 349, 350, { upserts: [{ id: 'r2' }], finalChunk: false })), 'held');
  assert.equal(reg.applyDelta(delta('notes', 350, 351, { upserts: [{ id: 'r3' }], finalChunk: false })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 350, 351, { upserts: [{ id: 'r3' }], finalChunk: false })), 'held');
  assert.equal(reg.applyDelta(delta('notes', 351, 352, { upserts: [{ id: 'r4' }], finalChunk: true })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 351, 352, { upserts: [{ id: 'r4' }], finalChunk: true })), 'held');
  assert.deepEqual(c.query({}, null).ids, ['r1', 'r2', 'r3', 'r4']);
  assert.deepEqual(gaps, []);
});

test('a newer reset during a chunked reset starts over; the older one\'s chunks are held', () => {
  const { reg, gaps, c, heard } = midReset();
  assert.equal(reg.applyDelta(delta('notes', 359, 360, { reset: true, upserts: [{ id: 'n1' }], finalChunk: false })), 'applied');
  assert.equal(reg.applyDelta(delta('notes', 350, 351, { upserts: [{ id: 'r3' }], finalChunk: false })), 'held');
  assert.equal(reg.applyDelta(delta('notes', 360, 361, { upserts: [{ id: 'n2' }], finalChunk: true })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['n1', 'n2'], 'nothing of the older reset is left');
  assert.deepEqual(heard, [2]);
  assert.deepEqual(gaps, []);
});

test('a resync in the middle of a chunked reset reports the committed cursor and drops the staged copy', () => {
  const { reg, gaps, c } = midReset();
  assert.equal(c.loading, true);
  assert.deepEqual(reg.reportCursors(), [{ collectionId: 'notes', seq: 300 }]);
  assert.equal(c.loading, false, 'the committed rows are complete');
  assert.equal(c.count([], null), 1);
  // Before the fix the staged cursor (350) was compared: the addon's
  // continuation from 300 looked held and the staged copy stayed.
  assert.equal(reg.applyDelta(delta('notes', 300, 360, { upserts: [{ id: 'new' }] })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['new', 'old']);
  assert.deepEqual(gaps, []);
});

test('the answer to a PanelOpen may restart from a lower seq; a later lower reset is held', () => {
  const { reg, c } = midReset();
  reg.reportCursors();
  // The addon could not continue 300 and restarts its counter lower.
  assert.equal(reg.applyDelta(delta('notes', 4, 5, { reset: true, upserts: [{ id: 'again' }] })), 'applied');
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 5 }]);
  // Only the first answer: the next lower reset is a late one.
  assert.equal(reg.applyDelta(delta('notes', 2, 3, { reset: true, upserts: [{ id: 'late' }] })), 'held');
  assert.deepEqual(c.query({}, null).ids, ['again']);
  // Without a report a lower reset is held.
  const { reg: other } = registry();
  other.applyDelta(delta('notes', 0, 300, { reset: true, upserts: [{ id: 'x' }] }));
  assert.equal(other.applyDelta(delta('notes', 4, 5, { reset: true, upserts: [{ id: 'y' }] })), 'held');
});

test('two senders: an overlapping window applies, an older one is skipped without overwriting', () => {
  const { reg, gaps } = registry();
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 5, { reset: true, upserts: [{ id: 'a', t: 'a5' }, { id: 'b', t: 'b5' }] }));
  const heard = [];
  c.subscribe(() => heard.push(c.version));
  // The action's window (5, 7] arrives first.
  assert.equal(reg.applyDelta(delta('notes', 5, 7, { upserts: [{ id: 'a', t: 'a7' }] })), 'applied');
  // Background work computed (5, 6] earlier: already held, must not bring back a6.
  assert.equal(reg.applyDelta(delta('notes', 5, 6, { upserts: [{ id: 'a', t: 'a6' }] })), 'held');
  assert.equal(c.item('a').t, 'a7');
  // Its later window (5, 8] reaches back to the cursor: applies, removes are idempotent.
  assert.equal(reg.applyDelta(delta('notes', 5, 8, {
    upserts: [{ id: 'a', t: 'a8' }], removes: ['b', 'never-held'],
  })), 'applied');
  assert.equal(c.item('a').t, 'a8');
  assert.equal(c.item('b'), undefined);
  // An out-of-order window inside the cursor, then a gap.
  assert.equal(reg.applyDelta(delta('notes', 6, 8, { upserts: [{ id: 'a', t: 'stale' }] })), 'held');
  assert.equal(c.item('a').t, 'a8');
  assert.deepEqual(gaps, []);
  assert.deepEqual(heard.length, 2, 'a held delta notifies nobody');
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 8 }]);
  assert.equal(reg.applyDelta(delta('notes', 9, 10, { upserts: [{ id: 'z' }] })), 'gap');
  assert.deepEqual(gaps, ['notes']);
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 8 }]);
  // The resync answer from the cursor overlaps what the stalled delta carried.
  assert.equal(reg.applyDelta(delta('notes', 8, 10, { upserts: [{ id: 'z' }] })), 'applied');
  assert.equal(c.stalled, false);
});

test('an older delta arriving while a chunked reset is staged is skipped, not a gap', () => {
  const { reg, gaps } = registry();
  const c = reg.get('notes');
  reg.applyDelta(delta('notes', 0, 3, { reset: true, upserts: [{ id: 'old' }] }));
  reg.applyDelta(delta('notes', 0, 10, { reset: true, upserts: [{ id: 'n1' }], finalChunk: false }));
  assert.equal(reg.applyDelta(delta('notes', 3, 9, { upserts: [{ id: 'late' }] })), 'held');
  assert.equal(reg.applyDelta(delta('notes', 10, 11, { upserts: [{ id: 'n2' }] })), 'applied');
  assert.deepEqual(c.query({}, null).ids, ['n1', 'n2']);
  assert.deepEqual(gaps, []);
});

test('canApplyAll: held deltas are skipped, overlapping windows fit, a gap rejects the batch', () => {
  const { reg } = registry();
  reg.applyDelta(delta('notes', 0, 5, { reset: true, upserts: [{ id: 'a' }] }));
  assert.equal(reg.canApplyAll([
    delta('notes', 4, 5, { upserts: [{ id: 'a' }] }),
    delta('notes', 3, 7, { upserts: [{ id: 'b' }] }),
    delta('notes', 6, 7, { upserts: [{ id: 'c' }] }),
  ]), true);
  assert.equal(reg.canApplyAll([delta('notes', 5, 6, {}), delta('notes', 8, 9, {})]), false);
  // max_items counts distinct ids: an upsert of a held id adds none, a
  // remove of an unknown one frees none.
  reg.declare([{ id: 'notes', maxItems: 2 }]);
  reg.applyDelta(delta('notes', 5, 6, { upserts: [{ id: 'b' }] }));
  assert.equal(reg.canApplyAll([delta('notes', 6, 7, { upserts: [{ id: 'a' }, { id: 'b' }] })]), true);
  assert.equal(reg.canApplyAll([delta('notes', 6, 7, { removes: ['x'], upserts: [{ id: 'c' }] })]), false);
  assert.equal(reg.canApplyAll([delta('notes', 6, 7, { removes: ['a'], upserts: [{ id: 'c' }] }), delta('notes', 7, 8, { upserts: [{ id: 'a' }] })]), false);
});

// ----- N3 S2: counts -----

function notesRegistry(items) {
  const { reg, gaps } = registry();
  reg.declare([{ id: 'notes', maxItems: 10000 }]);
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: items }));
  return { reg, gaps, c: reg.get('notes') };
}

const cond = (fieldName, op, value) => ({ field: fieldName, op, value });

test('count: conditions as in a query, null while loading, a null value switches a condition off', () => {
  const { reg, c } = notesRegistry([
    { id: 'a', trashed: false, folder_id: 'f1', tags: ['x'] },
    { id: 'b', trashed: true, folder_id: 'f1', tags: [] },
    { id: 'c', trashed: false, folder_id: 'f2', tags: ['x', 'y'] },
  ]);
  const ui = { folder: 'f1' };
  const resolve = (ref) => ui[ref.path.at(-1).value];
  assert.equal(c.count([], resolve), 3);
  assert.equal(c.count([cond('trashed', 'eq', literal(true))], resolve), 1);
  const inFolder = [cond('trashed', 'eq', literal(false)), cond('folder_id', 'eq', bound('__ui', 'folder'))];
  assert.equal(c.count(inFolder, resolve), 1);
  ui.folder = null;
  assert.equal(c.count(inFolder, resolve), 2, 'the folder condition is off');
  assert.equal(c.count([cond('tags', 'contains', literal('x'))], resolve), 2);
  // A chunked reset: the count waits for its final chunk.
  reg.applyDelta(delta('notes', 1, 5, { reset: true, upserts: [{ id: 'z', trashed: true }], finalChunk: false }));
  assert.equal(c.count([], resolve), 3, 'the staged rows are not on screen yet');
  reg.applyDelta(delta('notes', 5, 6, { upserts: [{ id: 'y', trashed: true }], finalChunk: true }));
  assert.equal(c.count([cond('trashed', 'eq', literal(true))], resolve), 2);
  const fresh = registry().reg.get('notes');
  assert.equal(fresh.count([], resolve), null, 'nothing received yet');
});

test('count: moved by each delta, matching the replaced element by its old value', () => {
  const { reg, c } = notesRegistry([
    { id: 'a', title: 'Żółw', trashed: false },
    { id: 'b', title: 'Kot', trashed: false },
  ]);
  const trash = [cond('trashed', 'eq', literal(true))];
  const turtles = [cond('title', 'contains', literal('zolw'))];
  assert.equal(c.count(trash, null), 0);
  assert.equal(c.count(turtles, null), 1);
  reg.applyDelta(delta('notes', 1, 2, { upserts: [{ id: 'a', title: 'Pies', trashed: true }, { id: 'c', title: 'żółwik', trashed: true }] }));
  assert.equal(c.count(trash, null), 2);
  assert.equal(c.count(turtles, null), 1, 'a left, c came');
  reg.applyDelta(delta('notes', 2, 3, { removes: ['c', 'unknown'] }));
  assert.equal(c.count(trash, null), 1);
  assert.equal(c.count(turtles, null), 0);
  // Same answers as a recount from scratch.
  const recount = (conds) => c.query({ conditions: conds }, null).ids.length;
  assert.equal(c.count(trash, null), recount(trash));
  assert.equal(c.count(turtles, null), recount(turtles));
});

test('count: 64 counts follow random deltas exactly as a recount', () => {
  const items = Array.from({ length: 2000 }, (_, i) => ({
    id: `n${i}`, title: i % 3 ? `Żółw ${i}` : `Kot ${i}`, folder_id: `F${i % 64}`, trashed: i % 9 === 0, tags: [`t${i % 5}`],
  }));
  const { reg, c } = notesRegistry(items);
  const sets = [
    ...Array.from({ length: 60 }, (_, f) => [cond('trashed', 'eq', literal(false)), cond('folder_id', 'eq', literal(`f${f}`))]),
    [cond('trashed', 'eq', literal(true))],
    [cond('title', 'contains', literal('zolw'))],
    [cond('tags', 'contains', literal('t2'))],
    [],
  ];
  for (const conds of sets) c.count(conds, null);
  let seed = 7;
  const rand = (n) => {
    seed = (seed * 1103515245 + 12345) % 2147483648;
    return seed % n;
  };
  for (let round = 0; round < 30; round++) {
    const upserts = [];
    const removes = [];
    const ids = new Set();
    for (let k = 0; k < 50; k++) {
      const i = rand(2400);
      const id = `n${i}`;
      if (ids.has(id)) continue;
      ids.add(id);
      if (rand(10) === 0) removes.push(id);
      else {
        upserts.push({
          id,
          title: rand(2) ? `ŻÓŁW ${round}` : `Pies ${round}`,
          folder_id: rand(4) ? `f${rand(64)}` : `F${rand(64)}`,
          trashed: rand(5) === 0,
          tags: rand(2) ? [`t${rand(5)}`] : [`t${rand(5)}`, 't2'],
          updated_at: round,
        });
      }
    }
    reg.applyDelta(delta('notes', 1 + round, 2 + round, { upserts, removes }));
    for (const conds of sets) {
      assert.equal(c.count(conds, null), c.query({ conditions: conds }, null).ids.length, JSON.stringify(conds));
    }
  }
});

// ----- N3 S3: derived collections -----

function tagsRegistry(conditions = [], maxItems = 100) {
  const { reg, gaps } = registry();
  reg.declare([
    { id: 'notes', maxItems: 10000, derive: null },
    { id: 'tags', maxItems, derive: { source: 'notes', field: 'tags', conditions } },
  ]);
  return { reg, gaps, notes: reg.get('notes'), tags: reg.get('tags') };
}

test('derived: distinct array values with counts, following the source delta by delta', () => {
  const { reg, tags } = tagsRegistry([cond('trashed', 'eq', literal(false))]);
  assert.equal(tags.derived, true);
  assert.equal(tags.loading, true, 'loading while the source is');
  reg.applyDelta(delta('notes', 0, 1, { reset: true, finalChunk: true, upserts: [
    { id: 'a', tags: ['praca', 'pilne', 'praca'], trashed: false },
    { id: 'b', tags: ['praca'], trashed: false },
    { id: 'c', tags: ['dom'], trashed: true },
    { id: 'd', tags: 'pojedynczy', trashed: false },
    { id: 'e', tags: [3, '', 'x'.repeat(129), { k: 1 }, 'ą'.repeat(64)], trashed: false },
  ] }));
  assert.equal(tags.loading, false);
  const snapshot = () => Object.fromEntries(tags.query({}, null).ids.map((id) => [id, tags.item(id).count]));
  assert.deepEqual(snapshot(), { praca: 2, pilne: 1, pojedynczy: 1, ['ą'.repeat(64)]: 1 },
    'trashed, non-text, empty and over-128-byte values are skipped; 64 x ą is exactly 128 bytes');
  const praca = tags.item('praca');
  reg.applyDelta(delta('notes', 1, 2, { upserts: [
    { id: 'b', tags: ['dom'], trashed: false },
    { id: 'c', tags: ['dom'], trashed: false },
  ] }));
  assert.deepEqual(snapshot(), { praca: 1, pilne: 1, dom: 2, pojedynczy: 1, ['ą'.repeat(64)]: 1 });
  assert.notEqual(tags.item('praca'), praca, 'a changed count is a new item');
  const pilne = tags.item('pilne');
  reg.applyDelta(delta('notes', 2, 3, { removes: ['a'] }));
  assert.equal(tags.item('praca'), undefined, 'a value without items is gone');
  assert.equal(tags.item('pilne'), undefined);
  reg.applyDelta(delta('notes', 3, 4, { upserts: [{ id: 'f', tags: ['pilne'], trashed: false }] }));
  assert.notEqual(tags.item('pilne'), pilne);
  assert.equal(tags.count([], null), 4, 'a derived collection is counted like any other');
  // Lists query it like any collection: by count, then id.
  assert.deepEqual(tags.query({ sort: [{ field: 'count', direction: 'desc' }] }, null).ids,
    ['dom', 'pilne', 'pojedynczy', 'ą'.repeat(64)]);
});

// Round 11 B7: a rolled-back commit put the derived items back but kept the
// counts it had built (and the conditions it had compiled): the same delta
// applied again counted the rolled-back row twice.
test('derived: a rolled-back commit puts its counts and conditions back with its items', () => {
  const ui = new Map([['folder', 'f1']]);
  const subs = new Map();
  const values = {
    read: (path) => ui.get(path.at(-1).value),
    subscribe: (path, fn) => {
      subs.set(path.at(-1).value, fn);
      return () => subs.delete(path.at(-1).value);
    },
  };
  const { reg, tags } = tagsRegistry([cond('folder_id', 'eq', bound('__ui', 'folder'))]);
  reg.bindValues(values);
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [
    { id: 'a', folder_id: 'f1', tags: ['t1'] }, { id: 'b', folder_id: 'f2', tags: ['t2'] },
  ] }));
  const counts = () => Object.fromEntries(tags.query({}, null).ids.map((id) => [id, tags.item(id).count]));
  const rolledBack = (fn) => {
    const tx = runCommit(fn);
    assert.equal(tx.error, null);
    tx.rollback();
  };
  const second = delta('notes', 1, 2, { upserts: [{ id: 'c', folder_id: 'f1', tags: ['t1'] }] });
  rolledBack(() => reg.applyDelta(second));
  assert.deepEqual(counts(), { t1: 1 });
  reg.applyDelta(second);
  assert.deepEqual(counts(), { t1: 2 }, 'the delta applied again counts its row once');
  rolledBack(() => {
    ui.set('folder', 'f2');
    subs.get('folder')();
  });
  ui.set('folder', 'f1');
  assert.deepEqual(counts(), { t1: 2 });
  reg.applyDelta(delta('notes', 2, 3, { upserts: [{ id: 'd', folder_id: 'f1', tags: ['t1'] }, { id: 'e', folder_id: 'f2', tags: ['t2'] }] }));
  assert.deepEqual(counts(), { t1: 3 }, 'a delta after it counts with the conditions in force');
  ui.set('folder', 'f2');
  subs.get('folder')();
  assert.deepEqual(counts(), { t2: 2 }, 'the condition the rolled-back commit compiled is not taken for the current one');
});

// A commit saves what it changes, not the collections it changes, and the
// Batch check before it simulates the delta over the ids held: a one-row
// delta costs the same whatever the source and its derived collection hold,
// and its rollback still puts all of it back.
test('derived: a delta in a commit costs its own size, and its rollback restores it', () => {
  const work = (rows) => {
    const { reg, tags, notes } = tagsRegistry([], 10000);
    reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: Array.from({ length: rows }, (_, i) => ({ id: `n${i}`, tags: [`t${i}`] })) }));
    const realSet = Map.prototype.set;
    const realAdd = Set.prototype.add;
    let sets = 0;
    Map.prototype.set = function counted(...args) {
      sets += 1;
      return realSet.apply(this, args);
    };
    Set.prototype.add = function counted(...args) {
      sets += 1;
      return realAdd.apply(this, args);
    };
    const change = delta('notes', 1, 2, { upserts: [{ id: 'n0', tags: ['t1', 'new'] }], removes: ['n2'] });
    let tx;
    try {
      // The Batch check first, then the commit: both cost the delta's size.
      assert.equal(reg.canApplyAll([change]), true);
      tx = runCommit(() => reg.applyDelta(change));
    } finally {
      Map.prototype.set = realSet;
      Set.prototype.add = realAdd;
    }
    assert.equal(tx.error, null);
    tx.rollback();
    assert.equal(tags.item('new') ?? null, null, 'the rollback removes the value the delta made');
    assert.deepEqual([tags.item('t0')?.count, tags.item('t1')?.count, tags.item('t2')?.count], [1, 1, 1]);
    assert.equal(tags.query({}, null).ids.length, rows);
    // A reset rolled back leaves every row it replaced.
    const reset = runCommit(() => reg.applyDelta(delta('notes', 1, 2, { reset: true, upserts: [{ id: 'x', tags: ['t0'] }] })));
    assert.equal(reset.error, null);
    reset.rollback();
    assert.deepEqual([notes.query({}, null).ids.length, tags.query({}, null).ids.length], [rows, rows]);
    // The counts came back too: one more t0 makes two.
    reg.applyDelta(delta('notes', 1, 2, { upserts: [{ id: 'y', tags: ['t0'] }] }));
    assert.equal(tags.item('t0').count, 2);
    return sets;
  };
  const small = work(500);
  const large = work(4000);
  assert.ok(large <= small + 8, `map and set writes ${small} at 500 rows, ${large} at 4000`);
});

// Round 12 B4: a rolled-back final chunk left the derived collection
// believing it had told the end of loading, so the real final chunk after it
// told nothing and a view kept showing the loading state.
test('derived: the final chunk applied after a rolled-back one tells its subscribers', () => {
  const { reg, tags } = tagsRegistry();
  const seen = [];
  tags.subscribe(() => seen.push(tags.loading ? null : tags.item('t1')?.count));
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a', tags: ['t1'] }] }));
  reg.applyDelta(delta('notes', 1, 2, { finalChunk: false, upserts: [{ id: 'b', tags: ['t1'] }] }));
  assert.equal(tags.loading, true);
  const last = delta('notes', 2, 3, { finalChunk: true });
  const tx = runCommit(() => reg.applyDelta(last));
  assert.equal(tx.error, null);
  tx.rollback();
  assert.equal(tags.loading, true, 'the source loads again');
  seen.length = 0;
  assert.equal(reg.applyDelta(last), 'applied');
  assert.deepEqual(seen.at(-1), 2, 'the subscriber shows the count, not the loading state');
});

test('derived: a rolled-back commit keeps the cut of a collection over its max_items', () => {
  const { reg, tags } = tagsRegistry([], 1);
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [
    { id: 'a', tags: ['t1'] }, { id: 'b', tags: ['t2'] }, { id: 'c', tags: ['t2'] },
  ] }));
  const counts = () => Object.fromEntries(tags.query({}, null).ids.map((id) => [id, tags.item(id).count]));
  assert.deepEqual(counts(), { t2: 2 }, 'cut to the highest count');
  const both = delta('notes', 1, 2, { removes: ['b', 'c'] });
  const tx = runCommit(() => reg.applyDelta(both));
  tx.rollback();
  reg.applyDelta(both);
  assert.deepEqual(counts(), { t1: 1 }, 'the value the cut left out shows once it fits');
});

test('derived: never takes deltas, never reports a cursor', () => {
  const { reg, tags } = tagsRegistry();
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a', tags: ['x'] }] }));
  assert.equal(reg.applyDelta(delta('tags', 0, 1, { reset: true, upserts: [{ id: 'y', count: 9 }] })), 'ignored');
  assert.deepEqual(reg.cursors(), [{ collectionId: 'notes', seq: 1 }]);
  assert.deepEqual(tags.query({}, null).ids, ['x']);
});

test('derived: beyond max_items the highest counts stay, ties by id; trimming follows changes', () => {
  const { reg } = registry();
  reg.declare([
    { id: 'notes', maxItems: 100 },
    { id: 'top', maxItems: 2, derive: { source: 'notes', field: 'tags', conditions: [] } },
  ]);
  const top = reg.get('top');
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [
    { id: 'a', tags: ['k', 'm'] }, { id: 'b', tags: ['k', 'z'] }, { id: 'c', tags: ['b', 'm'] },
  ] }));
  assert.deepEqual(top.query({}, null).ids, ['k', 'm']);
  reg.applyDelta(delta('notes', 1, 2, { upserts: [{ id: 'a', tags: ['z'] }, { id: 'c', tags: ['b'] }] }));
  // k:1 b:1 z:2 m:0 -> z, then b before k by id.
  assert.deepEqual(top.query({}, null).ids, ['b', 'z']);
  reg.applyDelta(delta('notes', 2, 3, { removes: ['b'] }));
  assert.deepEqual(top.query({}, null).ids, ['b', 'z']);
  assert.deepEqual([top.item('b').count, top.item('z').count], [1, 1]);
});

test('derived: bound conditions read the bound values and recompute when they change', () => {
  const ui = new Map([['folder', 'f1']]);
  const subs = new Map();
  const values = {
    read: (path) => ui.get(path.at(-1).value),
    subscribe: (path, fn) => {
      const key = path.at(-1).value;
      subs.set(key, fn);
      return () => subs.delete(key);
    },
  };
  const { reg, tags } = tagsRegistry([cond('folder_id', 'eq', bound('__ui', 'folder'))]);
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [
    { id: 'a', folder_id: 'f1', tags: ['x'] }, { id: 'b', folder_id: 'f2', tags: ['y'] },
  ] }));
  assert.deepEqual(tags.query({}, null).ids, ['x', 'y'], 'no values bound yet: the condition is off');
  reg.bindValues(values);
  assert.deepEqual(tags.query({}, null).ids, ['x']);
  ui.set('folder', 'f2');
  subs.get('folder')();
  assert.deepEqual(tags.query({}, null).ids, ['y']);
  reg.detachListeners();
  assert.equal(subs.size, 0, 'the session ended: no subscription to its store remains');
  assert.deepEqual(tags.query({}, null).ids, ['y'], 'rows stay for the next session');
});

test('derived: In collection_field follows the referenced collection; ids match across BigInt, over 2048 match nothing', () => {
  const values = {
    read: () => 'f1',
    subscribe: () => () => {},
  };
  const { reg } = registry();
  const subtree = { kind: 'collection_field', collection_id: 'folders', id_path: bound('__ui', 'folder').path, field: 'subtree' };
  reg.declare([
    { id: 'folders', maxItems: 100 },
    { id: 'notes', maxItems: 100 },
    { id: 'tags', maxItems: 100, derive: { source: 'notes', field: 'tags', conditions: [cond('folder_id', 'in', subtree)] } },
  ]);
  const tags = reg.get('tags');
  reg.bindValues(values);
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [
    { id: 'a', folder_id: 'f1', tags: ['x'] }, { id: 'b', folder_id: 'f2', tags: ['y'] }, { id: 'c', folder_id: 7, tags: ['z'] },
  ] }));
  reg.applyDelta(delta('folders', 0, 1, { reset: true, upserts: [{ id: 'f1', subtree: ['f1', 7n] }] }));
  assert.deepEqual(tags.query({}, null).ids, ['x', 'z'], 'a folders delta recounts with __ui.folder unchanged; 7n matches 7');
  reg.applyDelta(delta('folders', 1, 2, { upserts: [{ id: 'f1', subtree: ['f1', '7n'] }] }));
  assert.deepEqual(tags.query({}, null).ids, ['x'], 'an id read as text must not retain a numeric filter');
  reg.applyDelta(delta('folders', 2, 3, { upserts: [{ id: 'f1', subtree: ['f1', 'f2'] }] }));
  assert.deepEqual(tags.query({}, null).ids, ['x', 'y']);
  const huge = Array.from({ length: 2049 }, (_, i) => `f${i}`);
  reg.applyDelta(delta('folders', 3, 4, { upserts: [{ id: 'f1', subtree: huge }] }));
  assert.deepEqual(tags.query({}, null).ids, [], 'an In list over QUERY_MAX_IN_VALUES matches nothing');
});

test('derived: a changed declaration computes again; the source keeps its rows', () => {
  const { reg, notes } = tagsRegistry();
  reg.applyDelta(delta('notes', 0, 1, { reset: true, upserts: [{ id: 'a', tags: ['x'], owner: 'o1' }] }));
  reg.declare([
    { id: 'notes', maxItems: 10000 },
    { id: 'tags', maxItems: 100, derive: { source: 'notes', field: 'owner', conditions: [] } },
  ]);
  assert.equal(reg.get('notes'), notes);
  assert.deepEqual(reg.get('tags').query({}, null).ids, ['o1']);
});

// ----- N3 S4: sort presets -----

test('sort presets: the preset named at sort_preset_path replaces sort; otherwise sort applies', () => {
  const c = seeded();
  const ui = { sort: null };
  const resolve = (ref) => ui[ref.path.at(-1).value];
  const q = {
    sort: [{ field: 'title', direction: 'asc' }],
    sort_presets: [
      { id: 'prio', sort: [{ field: 'prio', direction: 'desc' }] },
      { id: 'tag', sort: [{ field: 'tag', direction: 'asc' }, { field: 'prio', direction: 'asc' }] },
    ],
    sort_preset_path: bound('__ui', 'sort').path,
  };
  assert.deepEqual(c.query(q, resolve).ids, ['n5', 'n4', 'n2', 'n1', 'n3']);
  ui.sort = 'prio';
  assert.deepEqual(c.query(q, resolve).ids, ['n2', 'n3', 'n1', 'n4', 'n5']);
  ui.sort = 'tag';
  assert.deepEqual(c.query(q, resolve).ids, ['n1', 'n3', 'n4', 'n2', 'n5']);
  ui.sort = 'unknown';
  assert.deepEqual(c.query(q, resolve).ids, ['n5', 'n4', 'n2', 'n1', 'n3']);
  // The FieldMap form of the wire (keys 4 and 5).
  ui.sort = 'prio';
  const wire = [
    [1, [[[0, 'title'], [1, 'asc']]]],
    [4, [[[0, 'prio'], [1, [[[0, 'prio'], [1, 'desc']]]]]]],
    [5, bound('__ui', 'sort').path],
  ];
  assert.deepEqual(c.query(wire, resolve).ids, ['n2', 'n3', 'n1', 'n4', 'n5']);
  const plan = compileQuery(q, resolve);
  assert.ok(plan.fields.includes('tag'), 'every preset field is folded ahead');
});
