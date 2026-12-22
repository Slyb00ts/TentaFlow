// =============================================================================
// File: sdk-runtime/state-store-partitions.test.js
// Purpose: The client-owned `__ui` partition (defaults, persistence and its
// isolation, the kept values a panel open carries, survival across shells
// and server messages), optimistic ops of
// Both handlers and their revert, the change journal (a patch clones in
// proportion to its change, not to the state), and a property test: random
// server delays against local writes always end on the last intent.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { StateStore, UiState, cloneNodeCount } from './state-store.js';
import { UiFreshness } from './ui-freshness.js';

const k = (value) => ({ kind: 'key', value });
const P = (...keys) => keys.map((x) => (typeof x === 'number' ? { kind: 'index', value: x } : k(x)));
const TAB = { kind: 'enum', values: ['graph', 'search', 'list', 'mem', 'rows', 'modal', 'tree', 'late'] };
const INT = { kind: 'int', min: 0, max: 1_000_000 };
const ID = { kind: 'id' };
const NOTE = (n) => `note_${String(n).repeat(32)}`;

class MemoryStorage {
  constructor() { this.map = new Map(); }
  getItem(key) { return this.map.has(key) ? this.map.get(key) : null; }
  setItem(key, value) { this.map.set(key, String(value)); }
  removeItem(key) { this.map.delete(key); }
}

function newStore(ui, epoch = 1) {
  return new StateStore({ addon_id: 'notes', panel_id: 'main', panel_epoch: epoch, ui });
}

test('__ui is read through the store and untouched by snapshot, patch and reset', () => {
  const ui = new UiState({ storage: null });
  const s = newStore(ui);
  const warn = console.warn;
  console.warn = () => {};
  try {
    s.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'graph' });
    s.applySnapshot({
      entries: [{ path: P('title'), value: 'A' }, { path: P('__ui', 'tab'), value: 'server' }],
      state_revision: 1,
      truncated: false,
    });
    assert.equal(s.read(P('__ui', 'tab')), 'graph', 'a server write to __ui is dropped');
    assert.equal(s.read(P('title')), 'A');
    s.applyPatch({
      base_revision: 1, new_revision: 2,
      ops: [{ path: P('__ui', 'tab'), op: { kind: 'set', value: 'x' } }, { path: P('title'), op: { kind: 'set', value: 'B' } }],
    });
    assert.equal(s.read(P('__ui', 'tab')), 'graph');
    assert.equal(s.read(P('title')), 'B');
    s.applyReset({ panel_epoch: 1, new_revision: 3 });
    assert.equal(s.read(P('__ui', 'tab')), 'graph', 'StateReset leaves __ui');
    assert.equal(s.read(P('title')), undefined);
  } finally {
    console.warn = warn;
    s.destroy();
  }
});

test('__ui survives a new shell (new store) and defaults fill only absent paths', () => {
  const ui = new UiState({ storage: null });
  const first = newStore(ui, 1);
  ui.applyDefaults([{ path: P('__ui', 'tab'), value: 'list' }, { path: P('__ui', 'split'), value: 30 }]);
  first.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'graph' });
  first.destroy();
  const second = newStore(ui, 2);
  ui.applyDefaults([{ path: P('__ui', 'tab'), value: 'list' }, { path: P('__ui', 'zoom'), value: 1 }]);
  assert.equal(second.read(P('__ui', 'tab')), 'graph');
  assert.equal(second.read(P('__ui', 'split')), 30);
  assert.equal(second.read(P('__ui', 'zoom')), 1);
  second.destroy();
});

test('a __ui subscriber is notified; root notifications skip it', () => {
  const ui = new UiState({ storage: null });
  const s = newStore(ui);
  let uiHits = 0;
  s.subscribe(P('__ui', 'tab'), () => uiHits++);
  s.applySnapshot({ entries: [{ path: P('title'), value: 'A' }], state_revision: 1, truncated: false });
  assert.equal(uiHits, 0);
  s.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'graph' });
  assert.equal(uiHits, 1);
  assert.equal(s.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'graph' }), true);
  assert.equal(uiHits, 1);
  s.destroy();
});

test('persisted __ui: only declared paths, isolated per key, saved after a debounce', async () => {
  const storage = new MemoryStorage();
  storage.setItem('k|server|alice|notes|main', JSON.stringify({ '__ui.tab': 'graph', '__ui.secret': 'x' }));
  storage.setItem('k|server|bob|notes|main', JSON.stringify({ '__ui.tab': 'search' }));

  const alice = new UiState({ storage });
  alice.attachPersistence('k|server|alice|notes|main', [P('__ui', 'tab'), P('__ui', 'big')], [TAB, INT]);
  assert.equal(alice.read(P('tab')), 'graph');
  assert.equal(alice.read(P('secret')), undefined, 'an undeclared stored path is not loaded');

  const bob = new UiState({ storage });
  bob.attachPersistence('k|server|bob|notes|main', [P('__ui', 'tab')], [TAB]);
  assert.equal(bob.read(P('tab')), 'search');

  alice.write(P('__ui', 'tab'), 'list');
  alice.write(P('__ui', 'big'), 42n);
  alice.write(P('__ui', 'other'), 'not persisted');
  assert.equal(JSON.parse(storage.getItem('k|server|alice|notes|main'))['__ui.tab'], 'graph', 'not saved yet');
  await new Promise((r) => setTimeout(r, 300));
  const saved = JSON.parse(storage.getItem('k|server|alice|notes|main'));
  assert.equal(saved['__ui.tab'], 'list');
  assert.equal(saved['__ui.other'], undefined);
  assert.equal(JSON.parse(storage.getItem('k|server|bob|notes|main'))['__ui.tab'], 'search', 'bob untouched');

  // A reload restores the integer.
  const again = new UiState({ storage });
  again.attachPersistence('k|server|alice|notes|main', [P('__ui', 'tab'), P('__ui', 'big')], [TAB, INT]);
  assert.equal(Number(again.read(P('big'))), 42);

  // Re-attaching the same key (a new shell) does not reload over memory.
  alice.write(P('__ui', 'tab'), 'mem');
  alice.attachPersistence('k|server|alice|notes|main', [P('__ui', 'tab')], [TAB]);
  assert.equal(alice.read(P('tab')), 'mem');
  alice.flush();
  assert.equal(JSON.parse(storage.getItem('k|server|alice|notes|main'))['__ui.tab'], 'mem');
});

test('keptValues: storage before the first shell, memory after it, within the caps', () => {
  const storage = new MemoryStorage();
  const key = 'k|server|alice|notes|main';
  storage.setItem(key, JSON.stringify({
    '__ui.active_tab': NOTE(1),
    '__ui.tabs': [{ id: NOTE(1), kind: 'note' }],
    'data.x': 'not __ui',
  }));
  const ui = new UiState({ storage });
  // First open of the page: no shell yet, so the stored values travel.
  assert.deepEqual(ui.keptValues(key), {
    '__ui.active_tab': NOTE(1),
    '__ui.tabs': [{ id: NOTE(1), kind: 'note' }],
  });
  assert.equal(ui.read(P('active_tab')), undefined, 'reading for the open loads nothing');
  assert.deepEqual(ui.keptValues('k|server|alice|notes|other'), {});

  // After the shell, memory is newer than storage; only persisted paths go.
  ui.attachPersistence(key, [P('__ui', 'active_tab'), P('__ui', 'big'), P('__ui', 'huge')], [ID, INT, INT]);
  ui.write(P('__ui', 'active_tab'), NOTE(2));
  ui.write(P('__ui', 'scratch'), 'not persisted');
  ui.write(P('__ui', 'big'), 42n);
  ui.write(P('__ui', 'huge'), 12345678901234567890n);
  assert.deepEqual(ui.keptValues(key), { '__ui.active_tab': NOTE(2), '__ui.big': 42 });

  // A value past the byte cap is left out, the rest still travels.
  const many = new UiState({ storage: null });
  const paths = [P('__ui', 'a'), P('__ui', 'long'), P('__ui', 'b')];
  many.attachPersistence('m', paths, [INT, { kind: 'list', maxLen: 4096, element: INT }, INT]);
  many.write(P('__ui', 'a'), 1);
  many.write(P('__ui', 'long'), Array.from({ length: 4000 }, (_, i) => i + 100000));
  many.write(P('__ui', 'b'), 2);
  assert.deepEqual(many.keptValues('m'), { '__ui.a': 1, '__ui.b': 2 });
});

test('persisted __ui is written at once when the page hides, before the debounce', () => {
  const storage = new MemoryStorage();
  const win = new EventTarget();
  const doc = new EventTarget();
  doc.visibilityState = 'visible';
  const key = 'k|server|alice|notes|n2';
  const ui = new UiState({ storage, page: { win, doc } });
  ui.attachPersistence(key, [P('__ui', 'tab')], [TAB]);
  const saved = () => JSON.parse(storage.getItem(key) ?? '{}')['__ui.tab'];

  // Reload within the debounce: pagehide writes the pending tab.
  ui.write(P('__ui', 'tab'), 'rows');
  assert.equal(saved(), undefined, 'not saved yet');
  win.dispatchEvent(new Event('pagehide'));
  assert.equal(saved(), 'rows');

  // A tab switch to a visible page writes nothing; hiding it does.
  ui.write(P('__ui', 'tab'), 'modal');
  doc.dispatchEvent(new Event('visibilitychange'));
  assert.equal(saved(), 'rows');
  doc.visibilityState = 'hidden';
  doc.dispatchEvent(new Event('visibilitychange'));
  assert.equal(saved(), 'modal');

  // After the session ends the page events no longer reach this UiState.
  ui.write(P('__ui', 'tab'), 'tree');
  ui.dispose();
  assert.equal(saved(), 'tree', 'dispose flushes');
  storage.setItem(key, JSON.stringify({ '__ui.tab': 'other tab wrote this' }));
  ui.write(P('__ui', 'tab'), 'late');
  win.dispatchEvent(new Event('pagehide'));
  assert.equal(saved(), 'other tab wrote this', 'the listener was removed');
});

test('an indexed delete moves bindings without moving a pending edit to a different row', () => {
  const s = newStore(new UiState({ storage: null }));
  const rows = P('rows');
  const label = P('rows', 1, 'title');
  s.applySnapshot({
    entries: [{ path: rows, value: [{ title: 'A' }, { title: 'B' }, { title: 'C' }] }],
    state_revision: 0, truncated: false,
  });
  const seen = [];
  s.subscribe(label, () => seen.push(s.read(label)));
  assert(s.setLocalEdit(label, 'draft B', 1n));
  const remove = { path: P('rows', 0), op: { kind: 'delete' } };
  assert(s.applyPatch({ base_revision: 0, new_revision: 1, ops: [remove] }));
  assert.deepEqual(seen, ['draft B', 'C']);
  s.rejectLocalEdits(1n);
  s.applyOptimistic([remove], 2n);
  assert.deepEqual(s.read(rows).map(r => r.title), ['C']);
  s.rejectLocalEdits(2n);
  assert.deepEqual(s.read(rows).map(r => r.title), ['B', 'C']);
});

test('Both: optimistic set / delete / merge_map revert to the server value on failure', () => {
  const s = newStore(new UiState({ storage: null }));
  s.applySnapshot({
    entries: [
      { path: P('note', 'title'), value: 'Old' },
      { path: P('note', 'tags'), value: { a: 1 } },
      { path: P('note', 'pinned'), value: true },
    ],
    state_revision: 1,
    truncated: false,
  });
  const ops = [
    { 0: P('note', 'title'), 1: { kind: 'set', value: 'New' } },
    { path: P('note', 'tags'), op: { kind: 'merge_map', value: { b: 2 } } },
    { path: P('note', 'pinned'), op: { kind: 'delete' } },
    { path: P('__ui', 'x'), op: { kind: 'set', value: 1 } },
  ];
  const written = s.applyOptimistic(ops, 10n);
  assert.equal(written.length, 3, '__ui is not an optimistic target');
  assert.equal(s.read(P('note', 'title')), 'New');
  assert.deepEqual({ ...s.read(P('note', 'tags')) }, { a: 1, b: 2 });
  assert.equal(s.read(P('note', 'pinned')), undefined);
  s.rejectLocalEdits(10n);
  assert.equal(s.read(P('note', 'title')), 'Old');
  assert.deepEqual({ ...s.read(P('note', 'tags')) }, { a: 1 });
  assert.equal(s.read(P('note', 'pinned')), true);
  s.destroy();
});

test('Both: a failed older action does not revert a newer edit of the same path', () => {
  const s = newStore(new UiState({ storage: null }));
  s.applySnapshot({ entries: [{ path: P('title'), value: 'S' }], state_revision: 1, truncated: false });
  s.applyOptimistic([{ path: P('title'), op: { kind: 'set', value: 'A' } }], 10n);
  s.applyOptimistic([{ path: P('title'), op: { kind: 'set', value: 'B' } }], 11n);
  s.rejectLocalEdits(10n);
  assert.equal(s.read(P('title')), 'B');
  s.settleLocalEdits(11n);
  assert.equal(s.read(P('title')), 'B');
  s.destroy();
});

test('journal: a patch and an overlay on a 10 000-entry root clone only what they write', () => {
  const s = newStore(new UiState({ storage: null }));
  const items = {};
  for (let i = 0; i < 10000; i++) items[`k${i}`] = { title: `n${i}`, n: i };
  s.applySnapshot({ entries: [{ path: P('items'), value: items }], state_revision: 1, truncated: false });

  const before = cloneNodeCount();
  s.applyPatch({
    base_revision: 1, new_revision: 2,
    ops: [{ path: P('items', 'k5', 'title'), op: { kind: 'set', value: 'changed' } }],
  });
  const afterPatch = cloneNodeCount();
  assert.ok(afterPatch - before < 20, `patch cloned ${afterPatch - before} nodes`);
  assert.equal(s.read(P('items', 'k5', 'title')), 'changed');

  s.applyOverlay([{ path: P('items', 'k6', 'title'), value: 'overlay' }], null);
  const afterOverlay = cloneNodeCount();
  assert.ok(afterOverlay - afterPatch < 20, `overlay cloned ${afterOverlay - afterPatch} nodes`);
  assert.equal(s.read(P('items', 'k6', 'title')), 'overlay');

  // A rejected patch leaves the root exactly as it was (the journal undoes it).
  const rejected = [];
  s.onPatchRejected((r) => rejected.push(r));
  s.applyPatch({
    base_revision: 2, new_revision: 3,
    ops: [
      { path: P('items', 'k7', 'title'), op: { kind: 'set', value: 'half' } },
      { path: P('items', 'k8', 'title', 'deep'), op: { kind: 'set', value: 1 } },
    ],
  });
  assert.equal(rejected.length, 1);
  assert.equal(s.read(P('items', 'k7', 'title')), 'n7');
  assert.ok(cloneNodeCount() - afterOverlay < 20);
  s.destroy();
});

// Seeded PRNG (mulberry32) so a failure reproduces.
function prng(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6D2B79F5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

test('property: local writes against randomly delayed server echoes end on the last intent', () => {
  const path = P('__draft', 'x');
  for (let seed = 1; seed <= 200; seed++) {
    const rand = prng(seed);
    const s = newStore(new UiState({ storage: null }));
    const freshness = new UiFreshness({ resync: () => assert.fail('no gap expected') });
    s.applySnapshot({ entries: [{ path, value: 'v0' }], state_revision: 1, truncated: false });
    let revision = 1;
    let intent = 0n;
    let last = 'v0';
    // The server answers each action in order; a slow answer arrives after
    // newer local writes, carrying the value of the intent it was based on.
    const inbox = [];
    const steps = 20 + Math.floor(rand() * 30);
    for (let i = 0; i < steps || inbox.length > 0; i++) {
      const doLocal = i < steps && (inbox.length === 0 || rand() < 0.5);
      if (doLocal) {
        intent += 1n;
        last = `v${intent}`;
        freshness.recordIntent(intent, { paths: [path] });
        assert.equal(s.applyLocal(path, { kind: 'set', value: last }), true);
        inbox.push({ basis: intent, value: last });
      } else {
        const msg = inbox.shift();
        const ops = freshness.filterOps([{ path, op: { kind: 'set', value: msg.value } }], msg.basis);
        assert.equal(s.applyPatch({ base_revision: revision, new_revision: revision + 1, ops, basis: msg.basis }), true);
        revision += 1;
      }
      if (intent > 0n && inbox.length === 0) assert.equal(s.read(path), last, `seed ${seed} step ${i}`);
    }
    assert.equal(s.read(path), last, `seed ${seed}`);
    s.destroy();
  }
});

test('a __ui path whose key holds "." is neither persisted nor sent: two paths never share one dotted key', () => {
  const storage = new MemoryStorage();
  storage.setItem('k', JSON.stringify({ '__ui.a.b': true }));
  const ui = new UiState({ storage });
  const warn = console.warn;
  console.warn = () => {};
  try {
    ui.attachPersistence('k', [P('__ui', 'a.b'), P('__ui', 'a', 'b')], [{ kind: 'bool' }, { kind: 'bool' }]);
    assert.equal(ui.read(P('a.b')), undefined, 'the dotted key is not loaded');
    assert.equal(ui.read(P('a', 'b')), true, 'the two-segment path owns the key');
    ui.write(P('__ui', 'a.b'), false);
    assert.deepEqual(ui.valuesFor([P('__ui', 'a.b'), P('__ui', 'a', 'b')]), { '__ui.a.b': true });
    ui.flush();
    assert.deepEqual(JSON.parse(storage.getItem('k')), { '__ui.a.b': true });
  } finally {
    console.warn = warn;
  }
  // The whole partition may still be named.
  assert.deepEqual(Object.keys(ui.valuesFor([P('__ui')])), ['__ui']);
});

test('a pending edit under another pending edit keeps the server value, not the user one', () => {
  const s = newStore(new UiState({ storage: null }));
  s.applySnapshot({
    entries: [{ path: P('note'), value: { title: 'T', body: 'B' } }],
    state_revision: 1, truncated: false,
  });
  s.applyOptimistic([{ path: P('note'), op: { kind: 'set', value: { title: 'X', body: 'Y' } } }], 10);
  s.setLocalEdit(P('note', 'title'), 'mine', 11);
  assert.equal(s.read(P('note', 'title')), 'mine');
  // An older server write lands on the server values under both edits.
  s.applyPatch({ base_revision: 1, new_revision: 2, ops: [{ path: P('note', 'body'), op: { kind: 'set', value: 'B2' } }], basis: 5 });
  s.rejectLocalEdits(11);
  s.rejectLocalEdits(10);
  assert.equal(s.read(P('note', 'title')), 'T', 'the user value never became the server copy');
  assert.equal(s.read(P('note', 'body')), 'B2');
  s.destroy();
});

test('canApplyAll checks a SlotContent overlay and every snapshot path like the real apply', () => {
  const s = newStore(new UiState({ storage: null }));
  s.applySnapshot({ entries: [{ path: P('title'), value: 'Old' }], state_revision: 1, truncated: false });
  assert.equal(s.canApplyAll([{ kind: 'overlay', entries: [{ path: P('title', 'deep'), value: 1 }] }]), false);
  assert.equal(s.canApplyAll([{ kind: 'overlay', entries: [{ path: P('fresh', 'x'), value: 1 }] }]), true);
  assert.equal(s.read(P('fresh')), undefined, 'a dry run changes nothing');
  // An overlay after a patch is tried on the state that patch leaves.
  assert.equal(s.canApplyAll([
    { kind: 'patch', base_revision: 1, new_revision: 2, ops: [{ path: P('title'), op: { kind: 'set', value: { deep: 0 } } }] },
    { kind: 'overlay', entries: [{ path: P('title', 'deep'), value: 1 }] },
  ]), true);
  assert.equal(s.read(P('title')), 'Old');
  assert.equal(s.canApplyAll([{
    kind: 'snapshot', state_revision: 2, truncated: false,
    entries: [{ path: P('__system', 'x'), value: 1 }],
  }]), false, 'a reserved root fails the preflight as it fails applySnapshot');
  s.destroy();
});

test('persisted __ui holds only values of their declared shape: a title in an id path is neither loaded nor written', () => {
  const storage = new MemoryStorage();
  const key = 'k|server|alice|notes|main';
  storage.setItem(key, JSON.stringify({ '__ui.active': 'Meeting with the bank', '__ui.tabs': [NOTE(1), NOTE(1)] }));
  const ui = new UiState({ storage });
  const warn = console.warn;
  const warned = [];
  console.warn = (...args) => warned.push(args.join(' '));
  try {
    ui.attachPersistence(key, [P('__ui', 'active'), P('__ui', 'tabs')], [ID, { kind: 'list', maxLen: 8, element: ID }]);
    assert.equal(ui.read(P('active')), undefined, 'text is not an id');
    assert.equal(ui.read(P('tabs')), undefined, 'a list with a repeated id is off its shape');
    assert.equal(storage.getItem(key), null, 'storage rewritten without them');
    ui.write(P('__ui', 'active'), 'Another private title');
    ui.write(P('__ui', 'tabs'), [NOTE(1), NOTE(2)]);
    ui.flush();
    assert.deepEqual(JSON.parse(storage.getItem(key)), { '__ui.tabs': [NOTE(1), NOTE(2)] });
    assert.equal(ui.read(P('active')), 'Another private title', 'memory keeps what storage may not');
    assert.ok(warned.every((line) => !line.includes('private title') && !line.includes('bank')), 'logs carry no content');
  } finally {
    console.warn = warn;
  }
});

test('a persisted record survives load, keptValues and flush: state maps have a null prototype', () => {
  const storage = new MemoryStorage();
  const key = 'k|server|alice|notes|main';
  const PH = { kind: 'record', fields: [{ key: 'w', shape: INT }, { key: 'tab', shape: TAB, optional: true }] };
  storage.setItem(key, JSON.stringify({ '__ui.ph': { w: 320, tab: 'list' } }));
  const ui = new UiState({ storage });
  ui.attachPersistence(key, [P('__ui', 'ph')], [PH]);
  assert.deepEqual({ ...ui.read(P('ph')) }, { w: 320, tab: 'list' });
  assert.deepEqual(ui.keptValues(key), { '__ui.ph': { w: 320, tab: 'list' } });
  ui.write(P('__ui', 'ph', 'w'), 400);
  ui.flush();
  assert.deepEqual(JSON.parse(storage.getItem(key)), { '__ui.ph': { w: 400, tab: 'list' } });
});

test('the 16 KiB persistence cap counts UTF-8 bytes, not UTF-16 units', () => {
  const storage = new MemoryStorage();
  const key = 'k|server|alice|notes|main';
  // 9000 UTF-16 units, 18000 UTF-8 bytes: past the cap.
  const wide = 'ż'.repeat(3000) + '🔥'.repeat(3000);
  const ui = new UiState({ storage });
  const warn = console.warn;
  console.warn = () => {};
  try {
    ui.attachPersistence(key, [P('__ui', 'wide'), P('__ui', 'tab')], [{ kind: 'enum', values: [wide] }, TAB]);
    ui.write(P('__ui', 'wide'), wide);
    ui.write(P('__ui', 'tab'), 'list');
    ui.flush();
  } finally {
    console.warn = warn;
  }
  const text = storage.getItem(key);
  assert.ok(new TextEncoder().encode(text).length <= 16384);
  assert.deepEqual(Object.keys(JSON.parse(text)), ['__ui.tab']);
});

test('both 16 KiB caps count a key as JSON writes it: escapes take their bytes', () => {
  const storage = new MemoryStorage();
  const key = 'k|server|alice|notes|main';
  // 2000 control characters: 2000 raw bytes, 12000 once JSON escapes them.
  const escaped = '\u0001'.repeat(2000);
  const long = 'x'.repeat(5000);
  const ui = new UiState({ storage });
  const warn = console.warn;
  console.warn = () => {};
  try {
    ui.attachPersistence(key, [P('__ui', escaped), P('__ui', 'long')], [TAB, { kind: 'enum', values: [long] }]);
    ui.write(P('__ui', escaped), 'list');
    ui.write(P('__ui', 'long'), long);
    ui.flush();
  } finally {
    console.warn = warn;
  }
  const text = storage.getItem(key);
  assert.ok(new TextEncoder().encode(text).length <= 16384);
  assert.equal(Object.keys(JSON.parse(text)).length, 1);
  const kept = JSON.stringify(ui.keptValues(key));
  assert.ok(new TextEncoder().encode(kept).length <= 16384);
  assert.equal(Object.keys(JSON.parse(kept)).length, 1);
});
