// =============================================================================
// File: modules/tentabus/topic-creator.test.js
// Description: what the creator says about the copies a new topic gets.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { copiesPlan, copiesReason } = await import('./topic-creator.js');
const { T } = await import('./format.js');

test('the copies are explained by the nodes running now, and a lone copy is said to stay', () => {
  // Regression (TB-08): with one of two nodes switched off the creator said "this instance has one node",
  // and the topic kept its single copy for good.
  const one = copiesPlan({ defaultReplicationFactor: 1, nodeCount: 1 });
  assert.equal(copiesReason(one), 'bo w tej instancji działa teraz jeden węzeł');
  assert.match(T('topics.creator.copies_tail_single'), /nie da się później zmienić.*włącz go przed utworzeniem topiku/);
  assert.equal(copiesReason(copiesPlan({ defaultReplicationFactor: 2, nodeCount: 2 })), 'bo w tej instancji działają teraz 2 węzły');
});
