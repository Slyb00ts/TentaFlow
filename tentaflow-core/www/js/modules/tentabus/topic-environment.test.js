// ===== File: modules/tentabus/topic-environment.test.js - a topic of another environment is told apart from a topic without rights and without traffic =====
//
// The node refuses every message of such a topic. The list used to show it like
// any other, with zeros for its numbers, and its page said the reader had no
// right to read it.

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { topicRows } = await import('./topics.js');
const { accessHere, sectionOpen } = await import('./topic-detail.js');
const { loadErrorKind } = await import('./format.js');

test('only a topic known to be of another environment is marked, and it loses reading but not administration', () => {
  const topics = [{ name: 'wyniki', environment: 'prod' }, { name: 'proba', environment: 'test' }];
  const marked = (nodeEnvironment) => topicRows({ topics, stats: null, nodeEnvironment }).map((row) => row.elsewhere);
  assert.deepEqual(marked('test'), ['Produkcyjne', '']);
  assert.deepEqual(marked('prod'), ['', 'Testowe']);
  assert.deepEqual(marked(''), ['', '']);

  const access = { canRead: true, canWrite: true, canAdmin: true };
  const here = accessHere({ topic: topics[0], access }, 'test');
  assert.deepEqual(here, { canRead: false, canWrite: false, canAdmin: true });
  assert.equal(sectionOpen('state', here), false);
  assert.ok(['settings', 'access', 'hiding'].every((section) => sectionOpen(section, here)));
  assert.deepEqual(accessHere({ topic: topics[1], access }, 'test'), access);
});

test('a refusal for the environment is not told as a missing right', () => {
  assert.equal(loadErrorKind(new Error('protocol error PolicyDenied: bus.environment_mismatch: topic=prod node=test')), 'environment');
  assert.equal(loadErrorKind(new Error('protocol error PolicyDenied: bus.read permission required')), 'denied');
});
