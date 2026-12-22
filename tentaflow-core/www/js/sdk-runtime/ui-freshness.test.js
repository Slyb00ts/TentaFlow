// =============================================================================
// File: sdk-runtime/ui-freshness.test.js
// Description: The ordering and freshness gate for addon UI messages: a gap in
// the connection's msg_id asks for a resync, a message based on an intent
// older than the last touch of its slot or state path is dropped, a StatePatch
// loses only its stale ops while the store's revision chain still advances,
// and a background message is dropped only where a newer intent touched.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { UiFreshness, toSeq } from './ui-freshness.js';
import { StateStore } from './state-store.js';

const PATH = (...segs) =>
  segs.map((s) => (typeof s === 'number' ? { kind: 'index', value: s } : { kind: 'key', value: s }));

function gate() {
  const calls = { resync: 0 };
  const g = new UiFreshness({ resync: () => { calls.resync += 1; } });
  return { g, calls };
}

test('a continuous msg_id passes; a gap asks for one resync and the sequence carries on', () => {
  const { g, calls } = gate();
  assert.equal(g.checkSequence(5), true, 'the first id seen sets the sequence');
  assert.equal(g.checkSequence(6), true);
  assert.equal(g.checkSequence(8), false, 'id 7 was lost');
  assert.equal(calls.resync, 1);
  assert.equal(g.checkSequence(9), true, 'no resync storm after the gap');
  assert.equal(g.checkSequence(9), false, 'a duplicate is dropped');
  assert.equal(calls.resync, 1);
});

test('a new connection starts the msg_id sequence over', () => {
  const { g, calls } = gate();
  g.checkSequence(1);
  g.checkSequence(2);
  g.beginConnection();
  assert.equal(g.checkSequence(1), true);
  assert.equal(calls.resync, 0);
});

test('msg_id and basis accept Number and BigInt alike', () => {
  const { g, calls } = gate();
  assert.equal(g.checkSequence(2n ** 53n), true);
  assert.equal(g.checkSequence(2n ** 53n + 1n), true);
  assert.equal(calls.resync, 0);
  assert.equal(toSeq(7), 7n);
  assert.equal(toSeq(null), null);
  assert.throws(() => toSeq(-1));
});

test('a slot message based on an intent older than the slot touch is dropped', () => {
  const { g } = gate();
  g.recordIntent(11n, { slots: ['editor'] });
  assert.equal(g.admitSlot('editor', 10), false, 'computed before the click');
  assert.equal(g.admitSlot('sidebar', 10), true, 'another slot is unaffected');
  assert.equal(g.admitSlot('editor', 11), true, 'the action answers its own slot');
  assert.equal(g.admitSlot('editor', null), true, 'unstamped messages are not judged');
});

test('an admitted message raises the slot, so an older one cannot undo it later', () => {
  const { g } = gate();
  assert.equal(g.admitSlot('list', 12), true);
  assert.equal(g.admitSlot('list', 11), false);
  assert.equal(g.admitSlot('list', 12), true);
});

test('overlay entries are filtered per path, including ancestors and descendants', () => {
  const { g } = gate();
  g.recordIntent(20, { paths: [PATH('note', 'title')] });
  const kept = g.filterEntries([
    { path: PATH('note', 'title'), value: 'old' },
    { path: PATH('note'), value: { title: 'old', body: 'b' } },
    { path: PATH('note', 'title', 'x'), value: 1 },
    { path: PATH('note', 'body'), value: 'b2' },
    { path: PATH('list'), value: [] },
  ], 19);
  assert.deepEqual(kept.map((e) => e.path.map((s) => s.value).join('.')), ['note.body', 'list']);
});

test('a stale op is filtered out of a StatePatch while the revision still advances', () => {
  const { g } = gate();
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
  store.applySnapshot({
    entries: [{ path: PATH('title'), value: 'Mine' }, { path: PATH('count'), value: 1 }],
    state_revision: 4, truncated: false,
  });
  g.recordIntent(30, { paths: [PATH('title')] });
  const ops = g.filterOps([
    { path: PATH('title'), op: { kind: 'set', value: 'Old' } },
    { path: PATH('count'), op: { kind: 'set', value: 2 } },
  ], 29);
  assert.equal(ops.length, 1);
  assert.equal(store.applyPatch({ base_revision: 4, new_revision: 5, ops, basis: 29 }), true);
  assert.equal(store.revision(), 5n, 'revision chain advanced');
  assert.equal(store.read(PATH('title')), 'Mine', 'the stale write was dropped');
  assert.equal(store.read(PATH('count')), 2, 'the fresh write landed');
  // The next host revision applies on top without a mismatch.
  assert.equal(store.applyPatch({ base_revision: 5, new_revision: 6, ops: [], basis: 30 }), true);
  store.destroy();
});

test('a background message with an old basis is dropped only where a newer intent touched', () => {
  const { g } = gate();
  // A tick started when intent 40 was the last completed one; meanwhile the
  // user edited the title (41) and the action answered on its own paths.
  g.recordIntent(41, { slots: ['editor'], paths: [PATH('title')] });
  assert.deepEqual(
    g.filterEntries([{ path: PATH('stats', 'words'), value: 9 }, { path: PATH('title'), value: 'Old' }], 40)
      .map((e) => e.path[0].value),
    ['stats'],
  );
  assert.equal(g.admitSlot('status_bar', 40), true);
  assert.equal(g.admitSlot('editor', 40), false);
  // A tick that started after 41 completed carries basis 41 and passes.
  assert.equal(g.filterEntries([{ path: PATH('title'), value: 'Server' }], 41).length, 1);
});

test('a snapshot keeps the store server value under a fresher touch and applies the rest', () => {
  const { g } = gate();
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
  store.applySnapshot({
    entries: [{ path: PATH('note'), value: { title: 'Server', body: 'B' } }, { path: PATH('n'), value: 1 }],
    state_revision: 1, truncated: false,
  });
  store.setLocalEdit(PATH('note', 'title'), 'Typing', 51);
  g.recordIntent(51, { paths: [PATH('note', 'title')] });
  const entries = g.mergeSnapshot(
    [{ path: PATH('note'), value: { title: 'Stale', body: 'B2' } }, { path: PATH('n'), value: 2 }],
    50,
    (p) => store.serverValue(p),
  );
  store.applySnapshot({ entries, state_revision: 2, truncated: false, basis: 50 });
  assert.equal(store.read(PATH('note', 'title')), 'Typing', 'the user still sees their edit');
  assert.equal(store.read(PATH('note', 'body')), 'B2');
  assert.equal(store.read(PATH('n')), 2);
  store.rejectLocalEdits(51);
  assert.equal(store.read(PATH('note', 'title')), 'Server', 'the stale title never became the server value');
  // The snapshot now stands for the whole state at its basis.
  assert.equal(g.filterEntries([{ path: PATH('n'), value: 0 }], 49).length, 0);
  store.destroy();
});

test('reset forgets every touch (a new PanelShell starts over)', () => {
  const { g } = gate();
  g.recordIntent(60, { slots: ['s'], paths: [PATH('a')] });
  g.reset();
  assert.equal(g.admitSlot('s', 1), true);
  assert.equal(g.filterEntries([{ path: PATH('a'), value: 1 }], 1).length, 1);
});

test('a local touch takes no intent number: it waits only for the actions in flight when it happened', () => {
  const { g } = gate();
  g.recordLocalTouch({ slots: ['share'], paths: [PATH('__draft', 'title')] }, [70n, 72n]);
  const op = [{ path: PATH('__draft', 'title'), op: { kind: 'set', value: 'old' } }];
  assert.equal(g.admitSlotVisibility('share', 72), false, 'a late SlotShow of an action in flight');
  assert.equal(g.admitSlotVisibility('share', 71), false, 'background work that may predate the touch');
  assert.equal(g.admitSlot('share', 71), true, 'content is never held back');
  assert.deepEqual(g.filterOps(op, 70), []);
  // An ancestor and a descendant overlap the same bytes of state.
  assert.equal(g.filterEntries([{ path: PATH('__draft'), value: {} }], 70).length, 0);
  assert.equal(g.admitSlotVisibility('share', 73), true, 'an action sent after the touch');
  g.intentSettled(70n);
  assert.deepEqual(g.filterOps(op, 72), [], 'still waiting for 72');
  g.intentSettled(72n);
  assert.deepEqual(g.filterOps(op, 72), op, 'nothing older can arrive after both acks');
});

test('a local touch with nothing in flight records nothing; a snapshot keeps a touched local value', () => {
  const { g } = gate();
  g.recordLocalTouch({ slots: ['share'], paths: [PATH('__draft', 'a')] }, []);
  assert.equal(g.admitSlotVisibility('share', 1), true);
  assert.equal(g.filterEntries([{ path: PATH('__draft', 'a'), value: 1 }], 1).length, 1);

  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
  store.applySnapshot({ entries: [{ path: PATH('__draft'), value: { a: 'server' } }], state_revision: 1, truncated: false });
  store.applyLocal(PATH('__draft', 'a'), { kind: 'set', value: 'mine' });
  g.recordLocalTouch({ paths: [PATH('__draft', 'a')] }, [80n]);
  const entries = g.mergeSnapshot([{ path: PATH('__draft'), value: { a: 'stale', b: 2 } }], 80, (p) => store.serverValue(p));
  store.applySnapshot({ entries, state_revision: 2, truncated: false, basis: 80 });
  assert.equal(store.read(PATH('__draft', 'a')), 'mine');
  store.destroy();
});
