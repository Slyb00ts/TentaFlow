// =============================================================================
// File: modules/tentabus/node-label.test.js
// Description: one name on screen never means two nodes.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { nodeLabel, nodeNameOnly, rememberNodes } = await import('./node-label.js');

test('a label two nodes share gets the short id beside it, a label of its own does not', () => {
  const a = { nodeId: 'aaaaaaaa1111', label: 'mac' };
  const b = { nodeId: 'bbbbbbbb2222', label: 'mac' };
  const c = { nodeId: 'cccccccc3333', label: 'rig' };
  rememberNodes([a, b, c]);
  assert.equal(nodeLabel(a), 'mac (aaaaaaaa)');
  assert.equal(nodeLabel(b), 'mac (bbbbbbbb)');
  assert.equal(nodeLabel(c), 'rig');
  assert.equal(nodeLabel({ nodeId: 'dddddddd4444' }), 'dddddddd');
  // A node without mesh answers as `local`: the same machine, not a second one.
  assert.equal(nodeLabel({ nodeId: 'local', label: 'rig' }), 'rig');
  assert.equal(nodeLabel(c), 'rig');
  // A list that must hold no id at all: the name alone, or nothing to be worded by the caller.
  assert.equal(nodeNameOnly(a), 'mac');
  assert.equal(nodeNameOnly({ nodeId: 'dddddddd4444', label: 'dddddddd4444' }), '');
});
