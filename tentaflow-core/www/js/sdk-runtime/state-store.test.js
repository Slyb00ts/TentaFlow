// =============================================================================
// Plik: sdk-runtime/state-store.test.js
// Opis: Testy jednostkowe dla `StateStore` (Krok 3.1). Uruchamiane przez
// `sdk-runtime-test.html` w przeglądarce ALBO przez Node 22+ (
// `node tentaflow-core/www/js/sdk-runtime/state-store.test.js`).
// Zero zewnętrznych zależności.
// =============================================================================

import {
  StateStore,
  subscribeChildren,
  PATCH_REJECT_REASON,
  pathKey,
  isPrefixOf,
} from './state-store.js';

// ---- minimalny harness assertion ----

const results = [];
function test(name, fn) {
  try {
    fn();
    results.push({ name, ok: true });
  } catch (err) {
    results.push({ name, ok: false, err });
  }
}
function assertEq(actual, expected, msg) {
  const a = JSON.stringify(actual, bigintReplacer);
  const b = JSON.stringify(expected, bigintReplacer);
  if (a !== b) {
    throw new Error(`${msg || 'assertEq'}: expected ${b}, got ${a}`);
  }
}
function bigintReplacer(_k, v) {
  return typeof v === 'bigint' ? `${v}n` : v;
}
function assert(cond, msg) {
  if (!cond) throw new Error(msg || 'assert failed');
}
function assertThrows(fn, msg) {
  let threw = false;
  try {
    fn();
  } catch {
    threw = true;
  }
  if (!threw) throw new Error(msg || 'expected throw');
}

// ---- helpery ----

// Wire shape: StatePath jest CBOR-arrayem PathSegment-ów, więc helper
// zwraca array bezpośrednio (matchuje to co dispatcher poda store'owi po
// dekodzie CBOR-a w `tentaflow-sdk-spec/src/protocol/ui/bind.rs`).
const PATH = (...segs) =>
  segs.map((s) =>
    typeof s === 'number'
      ? { kind: 'index', value: s }
      : { kind: 'key', value: s }
  );

function newStore(epoch = 1n) {
  return new StateStore({ addon_id: 'test', panel_id: 'p', panel_epoch: epoch });
}

// ---- pathKey + isPrefixOf ----

test('pathKey: deterministic for equal paths', () => {
  const a = PATH('cameras', 5, 'status');
  const b = PATH('cameras', 5, 'status');
  assertEq(pathKey(a), pathKey(b));
});

test('pathKey: distinguishes key from index with same string', () => {
  const a = PATH('5');
  const b = PATH(5);
  assert(pathKey(a) !== pathKey(b));
});

test('isPrefixOf: equal paths', () => {
  assert(isPrefixOf(PATH('a'), PATH('a')));
});

test('isPrefixOf: strict prefix', () => {
  assert(isPrefixOf(PATH('a'), PATH('a', 'b')));
  assert(!isPrefixOf(PATH('a', 'b'), PATH('a')));
});

test('isPrefixOf: divergent rejected', () => {
  assert(!isPrefixOf(PATH('a', 'x'), PATH('a', 'y')));
});

// ---- constructor validation ----

test('ctor rejects empty addonId', () => {
  assertThrows(() => new StateStore({ addon_id: '', panel_id: 'p', panel_epoch: 1 }));
});

test('ctor accepts bigint and integer epoch', () => {
  const s1 = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 7 });
  const s2 = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 7n });
  assertEq(s1.panel_epoch, 7n);
  assertEq(s2.panel_epoch, 7n);
});

// ---- applySnapshot ----

test('snapshot single chunk replaces root', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [
      { path: PATH('user', 'name'), value: 'Ada' },
      { path: PATH('counters', 'visits'), value: 7 },
    ],
    state_revision: 5,
    truncated: false,
  });
  assertEq(s.read(PATH('user', 'name')), 'Ada');
  assertEq(s.read(PATH('counters', 'visits')), 7);
  assertEq(s.revision(), 5n);
});

test('snapshot chunked: commits only on final truncated=false', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('a'), value: 1 }],
    state_revision: 9,
    truncated: true,
  });
  // Mid-chunk: state still pristine
  assertEq(s.read(PATH('a')), undefined);
  assertEq(s.revision(), 0n);
  s.applySnapshot({
    entries: [{ path: PATH('b'), value: 2 }],
    state_revision: 9,
    truncated: false,
  });
  assertEq(s.read(PATH('a')), 1);
  assertEq(s.read(PATH('b')), 2);
  assertEq(s.revision(), 9n);
});

test('snapshot mid-stream revision change drops buffer AND current chunk', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('x'), value: 1 }], state_revision: 3, truncated: true });
  // Sender bumped revision mid-stream → §6.4 nakazuje porzucić zarówno
  // bufor jak i bieżący chunk i czekać na świeży snapshot dla nowej
  // rewizji. State zostaje nienaruszone.
  const ok = s.applySnapshot({
    entries: [{ path: PATH('y'), value: 2 }],
    state_revision: 4,
    truncated: false,
  });
  assertEq(ok, false);
  assertEq(s.read(PATH('x')), undefined);
  assertEq(s.read(PATH('y')), undefined);
  assertEq(s.revision(), 0n);
});

// ---- subscribers ----

test('subscribeChildren coalesces keys of a committed patch including settled edits', () => {
  const s = newStore();
  const path = PATH('rows');
  s.applySnapshot({ entries: [{ path, value: { a: { x: 1 }, b: 2 } }], state_revision: 0 });
  const seen = [];
  let ordinary = 0;
  s.subscribe(path, () => ordinary++);
  subscribeChildren(s, path, keys => seen.push(keys ? [...keys].sort() : null));
  assert(s.setLocalEdit(PATH('rows', 'a', 'x'), 3, 5n));
  const ops = [
    { path, op: { kind: 'merge_map', value: { c: 4 } } },
    { path: PATH('rows', 'b'), op: { kind: 'delete' } },
    { path: PATH('rows', 'c'), op: { kind: 'set', value: 5 } },
  ];
  assert(!s.applyPatch({ base_revision: 0, new_revision: 1, ops: [
    ...ops, { path, op: { kind: 'append_array', value: 1 } },
  ] }));
  assertEq(seen, [['a']]);
  assert(s.applyPatch({ base_revision: 0, new_revision: 1, basis: 5n, ops }));
  assertEq(s.read(PATH('rows', 'a', 'x')), 1);
  assertEq(seen, [['a'], ['a', 'b', 'c']]);
  assertEq(ordinary, 4);
  assert(s.applyPatch({ base_revision: 1, new_revision: 2, ops: [
    { path, op: { kind: 'set', value: {} } }, ...ops,
  ] }));
  assertEq(seen, [['a'], ['a', 'b', 'c'], null]);
});

test('subscribe: exact path notified on Set', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 1, truncated: false });
  let hits = 0;
  s.subscribe(PATH('a'), () => hits++);
  s.applyPatch({
    base_revision: 1,
    new_revision: 2,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 2 } }],
  });
  assertEq(hits, 1);
});

test('a separator inside one key cannot notify a different path with the same spelling', () => {
  const s = newStore();
  const leaf = PATH('user', 'name');
  const unrelated = PATH('user\x1Fk:name');
  s.applySnapshot({
    entries: [{ path: leaf, value: 'Ada' }, { path: unrelated, value: 'Boris' }],
    state_revision: 1,
    truncated: false,
  });
  const seen = [];
  s.subscribe(leaf, () => seen.push('leaf'));
  s.subscribe(unrelated, () => seen.push('other'));
  s.subscribe(PATH('user'), () => seen.push('parent'));
  s.applyPatch({
    base_revision: 1,
    new_revision: 2,
    ops: [{ path: leaf, op: { kind: 'set', value: 'Chris' } }],
  });
  assertEq(seen, ['leaf', 'parent']);
});

test('subscribe: prefix subscriber notified on descendant change', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('user', 'name'), value: 'Ada' }],
    state_revision: 1,
    truncated: false,
  });
  let hits = 0;
  s.subscribe(PATH('user'), () => hits++);
  s.applyPatch({
    base_revision: 1,
    new_revision: 2,
    ops: [{ path: PATH('user', 'name'), op: { kind: 'set', value: 'Boris' } }],
  });
  assertEq(hits, 1);
});

test('subscribe: descendant subscriber notified on ancestor replace', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('user', 'name'), value: 'Ada' }],
    state_revision: 1,
    truncated: false,
  });
  let hits = 0;
  s.subscribe(PATH('user', 'name'), () => hits++);
  s.applyPatch({
    base_revision: 1,
    new_revision: 2,
    ops: [{ path: PATH('user'), op: { kind: 'set', value: { name: 'Boris' } } }],
  });
  assertEq(hits, 1);
});

test('subscribe: unrelated subscriber NOT notified', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  let hits = 0;
  s.subscribe(PATH('other'), () => hits++);
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 1 } }],
  });
  assertEq(hits, 0);
});

test('subscribe: unsubscribe stops notifications', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  let hits = 0;
  const off = s.subscribe(PATH('a'), () => hits++);
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 1 } }],
  });
  off();
  s.applyPatch({
    base_revision: 1,
    new_revision: 2,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 2 } }],
  });
  assertEq(hits, 1);
});

// ---- revision gate / PatchRejected ----

test('patch with stale baseRevision rejected, state unchanged', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 5, truncated: false });
  const rejections = [];
  s.onPatchRejected((evt) => rejections.push(evt));
  const ok = s.applyPatch({
    base_revision: 4,
    new_revision: 5,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 99 } }],
  });
  assertEq(ok, false);
  assertEq(s.read(PATH('a')), 1);
  assertEq(s.revision(), 5n);
  assertEq(rejections.length, 1);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.RevisionMismatch);
});

test('patch with stale panel_epoch is dropped silently (no PatchRejected emitted)', () => {
  // Spec §6.4 nie definiuje EpochMismatch jako reason - filtrowanie po
  // epoch jest odpowiedzialnością dispatcher'a transport-level. Store
  // dropuje stale message bez emisji wire'owego eventu.
  const s = newStore(1n);
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 1, truncated: false });
  const rejections = [];
  s.onPatchRejected((evt) => rejections.push(evt));
  const ok = s.applyPatch({
    base_revision: 1,
    new_revision: 2,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 2 } }],
    panel_epoch: 99,
  });
  assertEq(ok, false);
  assertEq(s.read(PATH('a')), 1);
  assertEq(rejections.length, 0);
});

// ---- PatchOp variants ----

test('PatchOp.set creates intermediates with right container kind (sequential push)', () => {
  // Write sequencyjny: rows[0] tworzy array+intermediate map, rows[1]
  // pushuje kolejny. Bezpośrednie set na rows[2] przy pustej tablicy
  // odrzucamy (ArrayBounds) - sender musi użyć append_array lub
  // pisać sekwencyjnie po indexach ≤ length.
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [
      { path: PATH('rows', 0, 'name'), op: { kind: 'set', value: 'r0' } },
      { path: PATH('rows', 1, 'name'), op: { kind: 'set', value: 'r1' } },
    ],
  });
  assertEq(ok, true);
  assertEq(s.read(PATH('rows', 0, 'name')), 'r0');
  assertEq(s.read(PATH('rows', 1, 'name')), 'r1');
});

test('PatchOp.set with array index beyond length rejects ArrayBounds', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('rows', 5, 'name'), op: { kind: 'set', value: 'r5' } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.ArrayBounds);
});

test('PatchOp.delete removes map key', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('a', 'b'), value: 1 }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('a', 'b'), op: { kind: 'delete' } }],
  });
  assertEq(s.read(PATH('a', 'b')), undefined);
});

test('PatchOp.append_array / prepend_array / insert / remove', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('xs'), value: [10, 20, 30] }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [
      { path: PATH('xs'), op: { kind: 'append_array', value: 40 } },
      { path: PATH('xs'), op: { kind: 'prepend_array', value: 0 } },
      { path: PATH('xs'), op: { kind: 'insert_array', index: 2, value: 15 } },
      { path: PATH('xs'), op: { kind: 'remove_array', index: 0 } },
    ],
  });
  // start: [10,20,30]
  // append 40 → [10,20,30,40]
  // prepend 0 → [0,10,20,30,40]
  // insert@2 15 → [0,10,15,20,30,40]
  // remove@0 → [10,15,20,30,40]
  assertEq(s.read(PATH('xs')), [10, 15, 20, 30, 40]);
});

test('PatchOp.insert_array out-of-bounds rolls back atomically', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('xs'), value: [10, 20] }],
    state_revision: 0,
    truncated: false,
  });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [
      { path: PATH('xs'), op: { kind: 'append_array', value: 30 } },
      { path: PATH('xs'), op: { kind: 'insert_array', index: 99, value: 'bad' } },
    ],
  });
  assertEq(ok, false);
  // rollback - pierwsza operacja też nie powinna przejść
  assertEq(s.read(PATH('xs')), [10, 20]);
  assertEq(s.revision(), 0n);
  assertEq(rejections.length, 1);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.ArrayBounds);
});

test('PatchOp.merge_map shallow-merges keys', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('cfg'), value: { a: 1, b: 2 } }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('cfg'), op: { kind: 'merge_map', value: { b: 22, c: 3 } } }],
  });
  assertEq(s.read(PATH('cfg')), { a: 1, b: 22, c: 3 });
});

test('PatchOp.increment integer', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('n'), value: 10 }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('n'), op: { kind: 'increment', delta: 5 } }],
  });
  assertEq(s.read(PATH('n')), 15);
});

test('PatchOp.increment with unsafe Number delta rejects with TypeMismatch', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('n'), value: 0 }],
    state_revision: 0,
    truncated: false,
  });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    // delta = 2^53 + 1 is beyond Number.MAX_SAFE_INTEGER - sender powinien
    // użyć BigInt; Number-em rejecting.
    ops: [{ path: PATH('n'), op: { kind: 'increment', delta: 9007199254740993 } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.TypeMismatch);
});

test('PatchOp.increment with unsafe Number current rejects with TypeMismatch', () => {
  const s = newStore();
  // Wstrzykujemy unsafe Number do state przez snapshot - bypassujemy
  // walidację, którą dispatcher robi przy CBOR-decode.
  s.applySnapshot({
    entries: [{ path: PATH('n'), value: 1e20 }],
    state_revision: 0,
    truncated: false,
  });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('n'), op: { kind: 'increment', delta: 1 } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.TypeMismatch);
});

test('PatchOp.increment promotes to BigInt on Number overflow', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('n'), value: Number.MAX_SAFE_INTEGER }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('n'), op: { kind: 'increment', delta: 10 } }],
  });
  // Number.MAX_SAFE_INTEGER + 10 wykracza poza safe range → store promotuje
  // do BigInt zamiast tracić precyzję.
  const got = s.read(PATH('n'));
  assertEq(typeof got, 'bigint');
  assertEq(got, BigInt(Number.MAX_SAFE_INTEGER) + 10n);
});

test('PatchOp.increment bigint', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('n'), value: 100n }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('n'), op: { kind: 'increment', delta: 7n } }],
  });
  assertEq(s.read(PATH('n')), 107n);
});

test('PatchOp.increment on non-integer rejects with TypeMismatch', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('s'), value: 'abc' }],
    state_revision: 0,
    truncated: false,
  });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('s'), op: { kind: 'increment', delta: 1 } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.TypeMismatch);
  assertEq(s.read(PATH('s')), 'abc');
});

test('PatchOp unknown kind rejects with StructuralLimit', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('a'), op: { kind: 'magic', value: 1 } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.StructuralLimit);
});

test('PatchRejected payload carries rejected_msg_id and current_revision', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 5, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  s.applyPatch({
    base_revision: 4,
    new_revision: 5,
    msg_id: 12345,
    ops: [{ path: PATH('a'), op: { kind: 'set', value: 99 } }],
  });
  // Wire shape: snake_case zgodne z `PatchRejected` (0x0123).
  assertEq(rejections[0].rejected_msg_id, 12345n);
  assertEq(rejections[0].current_revision, 5n);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.RevisionMismatch);
  assertEq(rejections[0].addon_id, 'test');
  assertEq(rejections[0].panel_id, 'p');
  assertEq(rejections[0].panel_epoch, 1n);
});

test('applyPatch with reserved root key rejects with PathOutOfNamespace', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('__system', 'evil'), op: { kind: 'set', value: 1 } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.PathOutOfNamespace);
});

test('PatchRejected for non-revision reject carries current_revision: null', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('a'), op: { kind: 'magic' } }],
  });
  assertEq(rejections[0].current_revision, null);
});

test('applyPatch with path > 32 segments rejects with DepthExceeded', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const tooDeep = Array.from({ length: 33 }, (_, i) => ({ kind: 'index', value: i }));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: tooDeep, op: { kind: 'set', value: 1 } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.DepthExceeded);
});

test('applyReset accepts new_revision per §6.4', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 5, truncated: false });
  s.applyReset({ new_revision: 9 });
  assertEq(s.read(PATH('a')), undefined);
  assertEq(s.revision(), 9n);
  // Next patch must use base = 9 (the reset-anchored revision).
  const ok = s.applyPatch({
    base_revision: 9,
    new_revision: 10,
    ops: [{ path: PATH('b'), op: { kind: 'set', value: 'x' } }],
  });
  assertEq(ok, true);
  assertEq(s.read(PATH('b')), 'x');
});

test('PatchOp.merge_map with __proto__ key rejects with TypeMismatch', () => {
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('cfg'), value: {} }],
    state_revision: 0,
    truncated: false,
  });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  // `{__proto__: ...}` w literalu ustawia prototype zamiast tworzyć
  // własność - żeby przetestować attack vector przez JSON-decode,
  // konstruujemy obiekt z faktyczną własnością `__proto__` przez
  // JSON.parse (parser traktuje to jako zwykłą string-key).
  const overlay = JSON.parse('{"__proto__": {"polluted": true}}');
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('cfg'), op: { kind: 'merge_map', value: overlay } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.TypeMismatch);
  // Sanity check: Object.prototype nigdy nie zostało dotknięte.
  assert(!('polluted' in {}), 'Object.prototype was polluted by merge_map');
});

test('PatchOp.set with nested __proto__ inside value rejects with TypeMismatch', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  // Wartość skonstruowana przez JSON-parser ma `__proto__` jako własność,
  // nie metadata prototypu. Normalize MUSI to wykryć i odrzucić.
  const evil = JSON.parse('{"deep": {"__proto__": {"polluted": true}}}');
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('cfg'), op: { kind: 'set', value: evil } }],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.TypeMismatch);
  assert(!('polluted' in {}), 'Object.prototype polluted');
});

test('PatchOp.set normalizes plain object to null-prototype map', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [{ path: PATH('cfg'), op: { kind: 'set', value: { a: 1, nested: { b: 2 } } } }],
  });
  const cfg = s.read(PATH('cfg'));
  assertEq(Object.getPrototypeOf(cfg), null);
  assertEq(Object.getPrototypeOf(cfg.nested), null);
});

test('PatchOp.set with __proto__ path segment rejects with TypeMismatch', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [
      { path: PATH('cfg', '__proto__'), op: { kind: 'set', value: 'pwn' } },
    ],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.TypeMismatch);
});

test('applyPatch rollback preserves null-prototype on rolled-back root', () => {
  // Sanity check: po nieudanym patchu mapy w root muszą nadal mieć
  // null-prototype, inaczej rollback przeciekałby Object.prototype.
  const s = newStore();
  s.applySnapshot({
    entries: [{ path: PATH('cfg'), value: { a: 1 } }],
    state_revision: 0,
    truncated: false,
  });
  s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [
      { path: PATH('cfg'), op: { kind: 'merge_map', value: { b: 2 } } },
      // Drugi op intencjonalnie zły - wymusza rollback.
      { path: PATH('cfg'), op: { kind: 'merge_map', value: 'not-a-map' } },
    ],
  });
  const cfg = s.read(PATH('cfg'));
  assertEq(Object.getPrototypeOf(cfg), null);
});

test('applyReset throws if new_revision missing', () => {
  const s = newStore();
  s.applySnapshot({ entries: [], state_revision: 0, truncated: false });
  assertThrows(() => s.applyReset({}));
});

test('array grow beyond MAX_ARRAY_LEN rejects with StructuralLimit', () => {
  // Sztuczny test: budujemy tablicę 65535 elementów przez snapshot, a potem
  // próbujemy dopchnąć 2 elementy patchem → drugi przekracza limit.
  const s = newStore();
  const big = new Array(65535).fill(0);
  s.applySnapshot({
    entries: [{ path: PATH('xs'), value: big }],
    state_revision: 0,
    truncated: false,
  });
  const rejections = [];
  s.onPatchRejected((e) => rejections.push(e));
  const ok = s.applyPatch({
    base_revision: 0,
    new_revision: 1,
    ops: [
      { path: PATH('xs'), op: { kind: 'append_array', value: 1 } },
      { path: PATH('xs'), op: { kind: 'append_array', value: 2 } },
    ],
  });
  assertEq(ok, false);
  assertEq(rejections[0].reason, PATCH_REJECT_REASON.StructuralLimit);
});

// ---- applyReset ----

test('applyReset clears state and updates revision', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 5, truncated: false });
  let hits = 0;
  s.subscribe(PATH('a'), () => hits++);
  s.applyReset({ new_revision: 7 });
  assertEq(s.read(PATH('a')), undefined);
  assertEq(s.revision(), 7n);
  assertEq(hits, 1);
});

// ---- applyOverlay ----

test('applyOverlay writes entries atomically without revision bump', () => {
  const s = newStore();
  s.applySnapshot({ entries: [{ path: PATH('a'), value: 1 }], state_revision: 3, truncated: false });
  s.applyOverlay([
    { path: PATH('b'), value: 2 },
    { path: PATH('c'), value: 3 },
  ]);
  assertEq(s.read(PATH('a')), 1);
  assertEq(s.read(PATH('b')), 2);
  assertEq(s.read(PATH('c')), 3);
  assertEq(s.revision(), 3n);
});

// ---- StatePath limits ----

test('subscribe rejects path > 32 segments', () => {
  const s = newStore();
  const tooLong = Array.from({ length: 33 }, (_, i) => ({ kind: 'index', value: i }));
  assertThrows(() => s.subscribe(tooLong, () => {}));
});

// ---- destroy ----

test('destroy makes further calls throw', () => {
  const s = newStore();
  s.destroy();
  assertThrows(() => s.read(PATH('a')));
});

// ---- pending user edits (optimistic bound controls) ----

function snap(s, rev, entries, basis) {
  s.applySnapshot({ entries, state_revision: rev, truncated: false, panel_epoch: 1n, basis });
}
function patch(s, base, ops, basis) {
  return s.applyPatch({ base_revision: BigInt(base), new_revision: BigInt(base + 1), panel_epoch: 1n, ops, basis });
}
const SET = (path, value) => ({ path, op: { kind: 'set', value } });

// A manual clock standing in for setTimeout / Date.now, so a test can let
// seconds pass and prove that nothing fires on its own.
function withFakeClock(fn) {
  const realSetTimeout = globalThis.setTimeout;
  const realClearTimeout = globalThis.clearTimeout;
  const realNow = Date.now;
  let now = 0;
  let nextId = 1;
  const timers = new Map();
  globalThis.setTimeout = (cb, ms = 0) => {
    const id = nextId++;
    timers.set(id, { at: now + ms, cb });
    return id;
  };
  globalThis.clearTimeout = (id) => timers.delete(id);
  Date.now = () => now;
  const advance = (ms) => {
    const end = now + ms;
    for (;;) {
      const due = [...timers.entries()].filter(([, t]) => t.at <= end).sort((x, y) => x[1].at - y[1].at)[0];
      if (!due) break;
      timers.delete(due[0]);
      now = due[1].at;
      due[1].cb();
    }
    now = end;
  };
  try {
    fn(advance);
  } finally {
    globalThis.setTimeout = realSetTimeout;
    globalThis.clearTimeout = realClearTimeout;
    Date.now = realNow;
  }
}

test('setLocalEdit writes at once, notifies, and reports it was recorded', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }]);
  const seen = [];
  s.subscribe(PATH('on'), () => seen.push(s.read(PATH('on'))));
  assertEq(s.setLocalEdit(PATH('on'), true, 10), true);
  assertEq(s.read(PATH('on')), true);
  assertEq(seen, [true]);
  s.destroy();
});

test('pending edit survives an older snapshot, overlay and patch', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }, { path: PATH('other'), value: 1 }]);
  s.setLocalEdit(PATH('on'), true, 10);
  const seen = [];
  s.subscribe(PATH('on'), () => seen.push(s.read(PATH('on'))));
  snap(s, 2, [{ path: PATH('on'), value: false }, { path: PATH('other'), value: 2 }], 9);
  assertEq(s.read(PATH('on')), true, 'snapshot');
  assertEq(s.read(PATH('other')), 2, 'unrelated snapshot value applied');
  s.applyOverlay([{ path: PATH('on'), value: false }], 9);
  assertEq(s.read(PATH('on')), true, 'overlay');
  patch(s, 2, [SET(PATH('on'), false)], 9);
  assertEq(s.read(PATH('on')), true, 'patch');
  s.applyOverlay([{ path: PATH('on'), value: false }]);
  assertEq(s.read(PATH('on')), true, 'unstamped overlay');
  assert(seen.every((v) => v === true), `subscriber never saw the old value: ${seen}`);
  s.destroy();
});

test('an older value is not an answer even when it equals the edit', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }]);
  s.setLocalEdit(PATH('on'), true, 10);
  s.applyOverlay([{ path: PATH('on'), value: true }], 9);
  assertEq(s._pending.size, 1);
  s.applyOverlay([{ path: PATH('on'), value: false }], 9);
  assertEq(s.read(PATH('on')), true);
  s.destroy();
});

test('an unrelated patch or overlay of the same intent leaves the edit pending', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }, { path: PATH('x'), value: 0 }]);
  s.setLocalEdit(PATH('on'), true, 10);
  patch(s, 1, [SET(PATH('x'), 1)], 10);
  s.applyOverlay([{ path: PATH('y'), value: 'z' }], 10);
  assertEq(s._pending.size, 1);
  snap(s, 3, [{ path: PATH('on'), value: false }, { path: PATH('x'), value: 1 }], 9);
  assertEq(s.read(PATH('on')), true);
  s.destroy();
});

test('a value based on the edit\'s intent settles it at once, even when it differs', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('n'), value: 5 }]);
  s.setLocalEdit(PATH('n'), 500, 10);
  s.applyOverlay([{ path: PATH('n'), value: 100 }], 10); // clamped by the addon
  assertEq(s._pending.size, 0);
  assertEq(s.read(PATH('n')), 100);
  s.applyOverlay([{ path: PATH('n'), value: 7 }], 9);
  assertEq(s.read(PATH('n')), 7, 'after settling the store holds whatever the server sends');
  s.destroy();
});

test('a value based on a later intent settles the edit (snapshot and patch alike)', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('a'), value: 'x' }, { path: PATH('b'), value: 'x' }]);
  s.setLocalEdit(PATH('a'), 'y', 10);
  s.setLocalEdit(PATH('b'), 'y', 10);
  patch(s, 1, [SET(PATH('a'), 'p')], 11);
  assertEq(s.read(PATH('a')), 'p');
  snap(s, 3, [{ path: PATH('a'), value: 'p' }, { path: PATH('b'), value: 's' }], 12);
  assertEq(s.read(PATH('b')), 's');
  assertEq(s._pending.size, 0);
  s.destroy();
});

test('edit title (intent 10), switch note (intent 11): the new title shows at once and the old never returns', () => {
  withFakeClock((advance) => {
    const s = newStore();
    const TITLE = PATH('note', 'title');
    snap(s, 1, [{ path: PATH('note'), value: { id: 'n1', title: 'Old' } }], 1);
    const seen = [];
    s.subscribe(TITLE, () => seen.push(s.read(TITLE)));

    s.setLocalEdit(TITLE, 'Old edited', 10);
    // The edit action's own echo arrives, then its ack.
    s.applyOverlay([{ path: TITLE, value: 'Old edited' }], 10);
    s.settleLocalEdits(10);
    // The user switches the note: the switch action's slot overlay carries
    // the other note, stamped with the switch's intent.
    s.applyOverlay([{ path: PATH('note'), value: { id: 'n2', title: 'Second' } }], 11);
    assertEq(s.read(TITLE), 'Second', 'new title immediately');

    advance(5000);
    assertEq(s.read(TITLE), 'Second', 'nothing rolls back while the clock runs');
    s.rejectLocalEdits(10); // a late failure of the old edit has nothing to undo
    assertEq(s.read(TITLE), 'Second');
    assert(!seen.includes('Old'), `the pre-edit title never painted: ${seen}`);
    const fromSecond = seen.slice(seen.indexOf('Second'));
    assert(fromSecond.length > 0 && fromSecond.every((v) => v === 'Second'), `no title after the switch but Second: ${seen}`);
    assertEq(s._pending.size, 0);
    s.destroy();
  });
});

test('the switch overlay arriving before the edit\'s ack still wins and the ack does not undo it', () => {
  withFakeClock((advance) => {
    const s = newStore();
    const TITLE = PATH('note', 'title');
    snap(s, 1, [{ path: PATH('note'), value: { id: 'n1', title: 'Old' } }], 1);
    s.setLocalEdit(TITLE, 'Old edited', 10);
    s.applyOverlay([{ path: PATH('note'), value: { id: 'n2', title: 'Second' } }], 11);
    assertEq(s.read(TITLE), 'Second');
    s.settleLocalEdits(10);
    advance(5000);
    assertEq(s.read(TITLE), 'Second');
    s.destroy();
  });
});

test('echo equality of a later value treats BigInt and integral Number alike', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('n'), value: 1n }]);
  s.setLocalEdit(PATH('n'), 3, 10);
  s.applyOverlay([{ path: PATH('n'), value: 3n }], 10n);
  assertEq(s._pending.size, 0);
  assertEq(Number(s.read(PATH('n'))), 3);
  s.destroy();
});

test('server removing the row/key drops the edit without ghost entries', () => {
  const s = newStore();
  snap(s, 1, [
    { path: PATH('items'), value: [{ on: false }, { on: false }] },
    { path: PATH('cfg', 'a'), value: false },
  ]);
  s.setLocalEdit(PATH('items', 1, 'on'), true, 10);
  s.setLocalEdit(PATH('cfg', 'a'), true, 10);
  snap(s, 2, [{ path: PATH('items'), value: [{ on: false }] }, { path: PATH('other'), value: 1 }], 9);
  assertEq(s.read(PATH('items')).length, 1, 'no ghost row');
  assertEq(s.read(PATH('cfg')), undefined, 'no ghost map');
  assertEq(s._pending.size, 0);
  s.destroy();
});

test('delete op on the edited key drops the edit', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('cfg', 'a'), value: false }]);
  s.setLocalEdit(PATH('cfg', 'a'), true, 10);
  patch(s, 1, [{ path: PATH('cfg', 'a'), op: { kind: 'delete' } }], 9);
  assertEq(s.read(PATH('cfg', 'a')), undefined);
  assertEq(s._pending.size, 0);
  s.destroy();
});

test('an edit under a missing parent is not recorded and creates nothing', () => {
  const s = newStore();
  snap(s, 1, []);
  assertEq(s.setLocalEdit(PATH('a', 'b'), true, 10), false);
  assertEq(s.read(PATH('a')), undefined);
  assertEq(s._pending.size, 0);
  s.destroy();
});

test('reject of an edit on a key the server never had deletes only the key', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('cfg', 'x'), value: 1 }]);
  s.setLocalEdit(PATH('cfg', 'fresh'), true, 10);
  s.rejectLocalEdits(10);
  assertEq(s.read(PATH('cfg', 'fresh')), undefined);
  assertEq(s.read(PATH('cfg', 'x')), 1);
  s.destroy();
});

test('a late failure of an older action keeps the newer edit', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }]);
  s.setLocalEdit(PATH('on'), true, 10);
  s.setLocalEdit(PATH('on'), false, 11);
  s.setLocalEdit(PATH('on'), true, 12);
  s.rejectLocalEdits(10);
  assertEq(s.read(PATH('on')), true, 'older failure ignored');
  assertEq(s._pending.size, 1);
  s.rejectLocalEdits(12n);
  assertEq(s.read(PATH('on')), false, 'own failure restores the server value');
  s.destroy();
});

test('reject restores the latest server value, not the pre-edit one', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('a'), value: 'x' }]);
  s.setLocalEdit(PATH('a'), 'y', 10);
  snap(s, 2, [{ path: PATH('a'), value: 'z' }], 9);
  const seen = [];
  s.subscribe(PATH('a'), () => seen.push(s.read(PATH('a'))));
  s.rejectLocalEdits(10);
  assertEq(s.read(PATH('a')), 'z');
  assertEq(seen, ['z']);
  s.destroy();
});

test('settle keeps the user value when no message answered for the path', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }]);
  s.setLocalEdit(PATH('on'), true, 10);
  snap(s, 2, [{ path: PATH('on'), value: false }], 9);
  s.settleLocalEdits(10);
  assertEq(s.read(PATH('on')), true);
  assertEq(s._pending.size, 0);
  s.destroy();
});

test('an op on the array under an index edit drops the edit', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('rows'), value: [{ on: false }, { on: false }] }]);
  s.setLocalEdit(PATH('rows', 0, 'on'), true, 10);
  patch(s, 1, [{ path: PATH('rows'), op: { kind: 'prepend_array', value: { on: false } } }], 9);
  assertEq(s._pending.size, 0);
  assertEq(s.read(PATH('rows', 0, 'on')), false, 'new row 0 is not the edited one');
  assertEq(s.read(PATH('rows', 1, 'on')), false, 'server value of the old row');
  s.destroy();
});

test('a write inside another row keeps the index edit', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('rows'), value: [{ on: false }, { on: false }] }]);
  s.setLocalEdit(PATH('rows', 0, 'on'), true, 10);
  patch(s, 1, [SET(PATH('rows', 1, 'on'), true)], 10);
  assertEq(s._pending.size, 1);
  assertEq(s.read(PATH('rows', 0, 'on')), true);
  s.destroy();
});

test('a snapshot with a different array length drops the index edit', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('rows'), value: [{ on: false }, { on: false }] }]);
  s.setLocalEdit(PATH('rows', 1, 'on'), true, 10);
  snap(s, 2, [{ path: PATH('rows'), value: [{ on: false }, { on: false }, { on: false }] }], 9);
  assertEq(s._pending.size, 0);
  assertEq(s.read(PATH('rows', 1, 'on')), false);
  s.destroy();
});

test('an increment applies to the server value, not the user value', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('n'), value: 5 }]);
  s.setLocalEdit(PATH('n'), 9, 10);
  patch(s, 1, [{ path: PATH('n'), op: { kind: 'increment', delta: 1n } }], 9);
  assertEq(s.read(PATH('n')), 9, 'user value shown');
  s.rejectLocalEdits(10);
  assertEq(Number(s.read(PATH('n'))), 6, 'server counted from its own 5');
  s.destroy();
});

test('a failing patch leaves pending edits and the root untouched', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('on'), value: false }, { path: PATH('s'), value: 'x' }]);
  s.setLocalEdit(PATH('on'), true, 10);
  const ok = patch(s, 1, [SET(PATH('on'), false), { path: PATH('s'), op: { kind: 'append_array', value: 1 } }], 10);
  assertEq(ok, false);
  assertEq(s.read(PATH('on')), true);
  assertEq(s._pending.size, 1);
  s.destroy();
});

test('StateReset drops pending edits', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('mode'), value: 'a' }]);
  s.setLocalEdit(PATH('mode'), 'b', 10);
  s.applyReset({ panel_epoch: 1n, new_revision: 5n });
  assertEq(s.read(PATH('mode')), undefined);
  assertEq(s._pending.size, 0);
  s.destroy();
});

test('serverValue reads under, at and above pending edits without the user values', () => {
  const s = newStore();
  snap(s, 1, [{ path: PATH('note'), value: { title: 'T', body: 'B' } }, { path: PATH('x'), value: 1 }]);
  s.setLocalEdit(PATH('note', 'title'), 'mine', 10);
  assertEq(s.read(PATH('note', 'title')), 'mine');
  assertEq(s.serverValue(PATH('note', 'title')), 'T', 'at the edit');
  assertEq({ ...s.serverValue(PATH('note')) }, { title: 'T', body: 'B' }, 'above the edit');
  assertEq(s.serverValue(PATH('x')), 1, 'elsewhere');
  assertEq(s.read(PATH('note', 'title')), 'mine', 'the root is not touched');
  s.destroy();
});

// ---- report ----

function reportResults(target) {
  let pass = 0;
  let fail = 0;
  const lines = [];
  for (const r of results) {
    if (r.ok) {
      pass++;
      lines.push(`✓ ${r.name}`);
    } else {
      fail++;
      lines.push(`✗ ${r.name}\n    ${r.err && r.err.stack ? r.err.stack : r.err}`);
    }
  }
  lines.push('');
  lines.push(`${pass}/${pass + fail} tests passed${fail ? ` - ${fail} FAILED` : ''}`);
  const text = lines.join('\n');
  if (target) {
    target.textContent = text;
    target.dataset.status = fail === 0 ? 'pass' : 'fail';
  }
  return { pass, fail, text };
}

// Node entry point: when imported via `node`, fire reportResults to stdout
// and exit non-zero on failure.
if (typeof window === 'undefined' && typeof process !== 'undefined') {
  const r = reportResults(null);
  // eslint-disable-next-line no-console
  console.log(r.text);
  if (r.fail > 0) process.exit(1);
}

export { reportResults };
