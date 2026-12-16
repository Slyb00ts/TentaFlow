// =============================================================================
// File: modules/tentabus/topic-journal.test.js
// Description: what a topic's journal card sends about message content - it
// decides whether personal data is written to the journal.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { contentAllowed, journalRoute } = await import('./topic-journal.js');

test('content without a concealing rule needs the topic name typed exactly', () => {
  assert.equal(contentAllowed('ok', '', 'orders'), true);
  for (const rule of ['needs_rule', 'conceals_nothing']) {
    assert.equal(contentAllowed(rule, 'order', 'orders'), false);
    assert.equal(contentAllowed(rule, 'orders', 'orders'), true);
  }
  for (const rule of ['key_refused', 'binary']) assert.equal(contentAllowed(rule, 'orders', 'orders'), false);
});

test('the route confirms full content only in content mode and only without a rule', () => {
  const form = { mode: 'content_masked', maxKb: '2', confirmName: 'orders' };
  assert.deepEqual(journalRoute(form, null, 'orders', 'needs_rule').external,
    { content_mode: 'content_masked', max_payload_bytes: 2048, store_full_content_topic: 'orders' });
  assert.deepEqual(journalRoute(form, null, 'orders', 'ok').external,
    { content_mode: 'content_masked', max_payload_bytes: 2048 });
  assert.deepEqual(journalRoute({ ...form, mode: 'metadata' }, null, 'orders', 'needs_rule').external,
    { content_mode: 'metadata' });
});
