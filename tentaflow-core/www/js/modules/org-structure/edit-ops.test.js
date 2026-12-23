// =============================================================================
// File: modules/org-structure/edit-ops.test.js
// Description: What the editor's draft must never get wrong, because the server
//   runs its operations one after another: an operation taken out takes along
//   everything that used what it made, an edit is folded only where it means
//   the same, a row of a file keeps its own later day, a pasted list becomes a
//   tree, and going back to an earlier day frees people before seating them.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { addOp, closePositions, withDay, withoutOp } from './edit-ops.js';
import { outlineOps, parseOutline } from './outline.js';
import { restoreOps } from './restore.js';
import { Structure } from './structure.js';

const unit = (unitId, parentUnitId, extra = {}) => ({ unitId, name: unitId, code: unitId, parentUnitId, deputyHeadPositionIds: [], validFrom: '2026-01-01', ...extra });
const position = (positionId, unitId, extra = {}) => ({ positionId, unitId, name: positionId, functionalParentPositionIds: [], validFrom: '2026-01-01', ...extra });
const seat = (id, positionId, user, extra = {}) => ({
  id, positionId, subject: { kind: 'user', id: user }, displayName: user, assignmentType: 'permanent', share: 1, isPrimary: true, validFrom: '2026-01-01', ...extra,
});
const structure = (units, positions, assignments = []) => new Structure({ at: '2026-10-01', units, positions, assignments });

test('an operation taken out takes along everything built on what it made', () => {
  const ops = [
    { kind: 'unitCreate', tempId: 'tmp:u', name: 'A' },
    { kind: 'positionCreate', tempId: 'tmp:p', unitId: 'tmp:u', name: 'P' },
    { kind: 'unitCreate', tempId: 'tmp:v', name: 'B' },
    { kind: 'assign', tempId: 'tmp:a', positionId: 'tmp:p', subject: { kind: 'user', id: 'x' } },
  ];
  assert.deepEqual(withoutOp(ops, 0).map((x) => x.tempId), ['tmp:v']);
});

test('an edit is folded only where it means the same', () => {
  const made = [{ kind: 'unitCreate', tempId: 'tmp:u', name: 'A', code: 'A' }];
  assert.deepEqual(addOp(made, { kind: 'unitUpdate', unitId: 'tmp:u', name: 'B', clear: [] }), [{ kind: 'unitCreate', tempId: 'tmp:u', name: 'B', code: 'A' }]);
  const file = [{ ...made[0], validFrom: '2024-01-01', confirmBackdated: true }];
  assert.deepEqual(addOp(file, { kind: 'unitUpdate', unitId: 'tmp:u', name: 'B', clear: [], from: '2026-10-01', confirmBackdated: false }), [{ ...file[0], name: 'B' }]);
  // The code may have been given away in between, so its change stays where it was made.
  assert.equal(addOp(made, { kind: 'unitUpdate', unitId: 'tmp:u', code: 'B', clear: [] }).length, 2);
  // A type created after the unit does not exist yet where the unit is made.
  const typed = [...made, { kind: 'unitTypeCreate', tempId: 'tmp:t', name: 'T' }];
  assert.equal(addOp(typed, { kind: 'unitUpdate', unitId: 'tmp:u', typeId: 'tmp:t', clear: [] }).length, 3);
  assert.deepEqual(addOp(made, { kind: 'unitEnd', unitId: 'tmp:u' }), []);
});

test('an operation of a file keeps its own day, any other follows the day of the draft', () => {
  const base = '2026-10-01';
  assert.equal(withDay({ kind: 'unitEnd', unitId: 'u', from: base }, '2026-12-01', { base }).from, '2026-12-01');
  assert.equal(withDay({ kind: 'assign', validFrom: '2027-01-01' }, '2026-12-01', { base }).validFrom, '2027-01-01');
  const early = { kind: 'assign', validFrom: '2024-01-01', ownDay: '2024-01-01' };
  const now = withDay(early, base, { past: true });
  assert.deepEqual([now.validFrom, now.confirmBackdated], ['2024-01-01', true]);
  // A plan writes nothing before its day, and saving on another day than the draft's moves everything there.
  assert.deepEqual([withDay(early, base).validFrom, withDay(now, base).confirmBackdated], [base, false]);
  assert.equal(withDay(now, '2026-12-01', { base, past: true }).validFrom, '2026-12-01');
  assert.deepEqual(withDay({ kind: 'orderSet', ids: [] }, base), { kind: 'orderSet', ids: [] });
});

test('closing a manager frees who reports to them and the unit they lead before the position ends', () => {
  const s = structure([unit('u', null, { headPositionId: 'boss' })], [
    position('boss', 'u', { isHead: true }),
    position('own', 'u', { primaryParentPositionId: 'boss', parentIsDefault: false }),
    position('plain', 'u', { primaryParentPositionId: 'boss', parentIsDefault: true }),
  ]);
  const kinds = closePositions(s, ['boss']).map((x) => [x.kind, x.positionId ?? x.unitId]);
  assert.equal(kinds.at(-1)[0], 'positionEnd');
  assert.ok(kinds.findIndex((x) => x[0] === 'headSet') < kinds.length - 1);
  assert.deepEqual(kinds.filter((x) => x[0] === 'positionMove').map((x) => x[1]), ['own']);
});

test('a pasted list becomes units, positions, heads and people', () => {
  const people = [{ key: 'user:ann', name: 'Ann Lee', login: 'ann' }];
  const types = [{ id: 't1', name: 'Company' }, { id: 't2', name: 'Department' }];
  const entries = parseOutline('Company North\n  Director: Ann Lee\n  Department Sales\n    Manager\n    Seller\n', { types, people });
  assert.deepEqual(entries.map((x) => [x.kind, x.name, x.parent?.name ?? null]), [
    ['unit', 'Company North', null], ['position', 'Director', 'Company North'], ['unit', 'Department Sales', 'Company North'],
    ['position', 'Manager', 'Department Sales'], ['position', 'Seller', 'Department Sales'],
  ]);
  const s = new Structure({ at: '2026-10-01' }, { unitTypes: types });
  const { ops } = outlineOps(s, entries, { t: (x) => x });
  const count = (kind) => ops.filter((x) => x.kind === kind).length;
  assert.deepEqual([count('unitCreate'), count('positionCreate'), count('headSet'), count('assign')], [2, 3, 2, 1]);
  // Whatever an operation uses was made by one before it.
  const made = new Set();
  for (const op of ops) {
    for (const [key, value] of Object.entries(op)) if (key !== 'tempId' && String(value).startsWith('tmp:')) assert.ok(made.has(value), `${op.kind}.${key}`);
    if (op.tempId) made.add(op.tempId);
  }
  assert.equal(parseOutline('Alone: Ann Lee', { types, people })[0].problem, 'no_unit');
});

test('going back to an earlier day frees people before seating them and ends what came since', () => {
  const then = structure([unit('u', null), unit('v', 'u')], [position('p', 'u'), position('q', 'v')], [seat('a1', 'p', 'ann'), seat('a2', 'q', 'bob')]);
  const now = structure([unit('u', null), unit('w', 'u')], [position('p', 'u'), position('n', 'w')], [seat('a3', 'p', 'bob'), seat('a4', 'n', 'ann')]);
  const ops = restoreOps(now, then);
  const at = (test_) => ops.findIndex(test_);
  const lastFreed = ops.findLastIndex((x) => x.kind === 'assignmentEnd' || x.kind === 'positionEnd');
  assert.ok(at((x) => x.kind === 'assign') > lastFreed);
  assert.ok(ops.some((x) => x.kind === 'unitEnd' && x.unitId === 'w'));
  const unitMade = ops.find((x) => x.kind === 'unitCreate');
  assert.equal(unitMade.name, 'v');
  assert.ok(at((x) => x.kind === 'positionCreate' && x.unitId === unitMade.tempId) > ops.indexOf(unitMade));
  assert.deepEqual(restoreOps(then, then), []);
});
