// =============================================================================
// File: modules/tentabus/topic-journal.test.js
// Description: what a topic's journal card sends about message content - it
// decides whether personal data is written to the journal.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { modeAllowed, modeOffered, contentStopped, journalRoute, storedForm } = await import('./topic-journal.js');

test('masked content needs a concealing rule; full content needs no rule and the topic name typed exactly', () => {
  assert.equal(modeAllowed('content_masked', 'ok', '', 'orders'), true);
  for (const rule of ['needs_rule', 'conceals_nothing', 'key_refused', 'binary']) {
    assert.equal(modeAllowed('content_masked', rule, 'orders', 'orders'), false, rule);
  }
  for (const rule of ['needs_rule', 'conceals_nothing']) {
    assert.equal(modeAllowed('content_full', rule, 'order', 'orders'), false);
    assert.equal(modeAllowed('content_full', rule, 'orders', 'orders'), true);
  }
  for (const rule of ['ok', 'key_refused', 'binary']) assert.equal(modeOffered('content_full', rule), false, rule);
  assert.equal(modeAllowed('metadata', 'binary', '', 'orders'), true);
});

test('only the full mode confirms full content in the route', () => {
  const form = { mode: 'content_full', maxKb: '2', confirmName: 'orders' };
  assert.deepEqual(journalRoute(form, null, 'orders').external,
    { content_mode: 'content_masked', max_payload_bytes: 2048, store_full_content_topic: 'orders' });
  assert.deepEqual(journalRoute({ ...form, mode: 'content_masked' }, null, 'orders').external,
    { content_mode: 'content_masked', max_payload_bytes: 2048 });
  assert.deepEqual(journalRoute({ ...form, mode: 'metadata' }, null, 'orders').external,
    { content_mode: 'metadata' });
});

test('a stored route keeps its mode when the rule no longer lets it run', () => {
  const route = (external) => ({ externalJson: JSON.stringify(external) });
  assert.equal(storedForm(route({ content_mode: 'content_masked' }), 'orders').mode, 'content_masked');
  assert.equal(storedForm(route({ content_mode: 'content_masked', store_full_content_topic: 'orders' }), 'orders').mode, 'content_full');
  assert.equal(storedForm(route({ content_mode: 'metadata' }), 'orders').mode, 'metadata');
  assert.equal(contentStopped('content_masked', 'key_refused'), true);
  assert.equal(contentStopped('content_full', 'key_refused'), true);
  assert.equal(contentStopped('content_full', 'needs_rule'), false);
  assert.equal(contentStopped('metadata', 'key_refused'), false);
});
