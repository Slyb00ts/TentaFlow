// =============================================================================
// File: modules/org-structure/history-model.test.js
// Description: The pure model of the Historia tab: the days of the date jumper,
//   how an audit entry and a difference read, what the chart marks for a diff,
//   who may approve a reorganization and how the operations a change set stores
//   come back in the shape the edit mode builds them in.
// =============================================================================

import '../../lib/actions/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { changeSetFlags } from './history-model.js';

const set = (over) => ({ id: 'cs', state: 'pending', authorUserId: '11111111-2222-3333-4444-555555555555', effectiveDate: '2026-11-01', ...over });

test('only somebody other than the author may approve, and the author is told why the button is off', () => {
  const author = '11111111222233334444555555555555';
  const own = changeSetFlags(set(), { me: author, today: '2026-09-30' });
  assert.equal(own.canApprove, false);
  assert.equal(own.approveBlockedByAuthor, true);
  assert.equal(own.canEdit && own.canWithdraw, true);

  const sole = changeSetFlags(set(), { me: author, today: '2026-09-30', soleAdmin: true });
  assert.deepEqual([sole.canApprove, sole.approveBlockedByAuthor, sole.selfApproval], [true, false, true], 'the only administrator approves their own');

  const other = changeSetFlags(set(), { me: 'aaaaaaaabbbbccccddddeeeeeeeeeeee', today: '2026-09-30' });
  assert.equal(other.canApprove, true);
  assert.equal(other.approveBlockedByAuthor, false);
  assert.equal(other.days, 32);

  const draft = changeSetFlags(set({ state: 'draft' }), { me: 'x', today: '2026-09-30' });
  assert.deepEqual([draft.canSubmit, draft.canApprove, draft.isDraft], [true, false, true]);

  const applied = changeSetFlags(set({ state: 'applied' }), { me: 'x', today: '2026-09-30' });
  assert.deepEqual([applied.canApprove, applied.canEdit, applied.canWithdraw, applied.isApplied], [false, false, true, true], 'an approved one is withdrawable until its day');
  assert.equal(changeSetFlags(set({ state: 'applied', effectiveDate: '2026-09-30' }), { me: 'x', today: '2026-09-30' }).canWithdraw, false, 'not on the day itself');
  assert.equal(changeSetFlags(set({ effectiveDate: '2026-09-01' }), { me: 'x', today: '2026-09-30' }).datePassed, true);
});
