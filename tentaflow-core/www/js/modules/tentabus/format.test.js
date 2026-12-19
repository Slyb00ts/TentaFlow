// =============================================================================
// File: modules/tentabus/format.test.js
// Description: what a failed read of the instance is called on the screen.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { loadErrorKind } = await import('./format.js');

test('a refusal the binary client reports only in its message is a refusal, not a lost connection', () => {
  // Regression (TB-08): a user whose organization was deleted read "the connection was interrupted, try again".
  assert.equal(loadErrorKind(new Error('protocol error AuthRequired: org context required')), 'denied');
  assert.equal(loadErrorKind(new Error('protocol error PolicyDenied: bus.read permission required')), 'denied');
  assert.equal(loadErrorKind(Object.assign(new Error('x'), { code: 'AuthRequired' })), 'denied');
  assert.equal(loadErrorKind(new Error('request busTopicListRequest timed out after 30000ms')), 'timeout');
  assert.equal(loadErrorKind(new Error('WebSocket closed')), 'lost');
});
