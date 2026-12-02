// =============================================================================
// File: modules/flows-builder/agent-tool.test.js
// Purpose: The declaration a flow is saved with as an agent tool.
// =============================================================================

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { readDeclaration, sameDeclaration, withDeclaration, declarationOf, isToolNameClash } = await import('./agent-tool.js');

test('a flow that is not offered carries no declaration', () => {
  assert.deepEqual(readDeclaration({ enabled: false, name: 'x', description: 'y', target: 'knowledge' }), { value: null });
});

test('an offered flow keeps its name, description and target', () => {
  assert.deepEqual(
    readDeclaration({ enabled: true, name: ' knowledge_ask ', description: ' Answers. ', target: 'knowledge' }),
    { value: { name: 'knowledge_ask', description: 'Answers.', target: 'knowledge' } },
  );
  assert.equal(readDeclaration({ enabled: true, name: 'ask', description: 'Asks.', target: 'else' }).value.target, 'none');
  // The retired target is not offered any more: a form still holding it saves `none`.
  assert.equal(readDeclaration({ enabled: true, name: 'ask', description: 'Asks.', target: 'project' }).value.target, 'none');
});

test('a name a model could not type, or a missing description, is refused', () => {
  assert.equal(readDeclaration({ enabled: true, name: 'Knowledge Ask', description: 'd', target: 'none' }).problem, 'name');
  assert.equal(readDeclaration({ enabled: true, name: 'a.b', description: 'd', target: 'none' }).problem, 'name');
  assert.equal(readDeclaration({ enabled: true, name: 'ask', description: '  ', target: 'none' }).problem, 'description');
});

test('the declaration is written into the stored flow and read back from it', () => {
  const stored = '{"nodes":[{"id":"t"}],"edges":[]}';
  const tool = { name: 'ask', description: 'Asks.', target: 'knowledge' };
  const declared = withDeclaration(stored, tool);
  assert.deepEqual(declarationOf(declared), tool);
  assert.deepEqual(JSON.parse(declared).nodes, [{ id: 't' }]);
  assert.equal(withDeclaration(declared, null), stored);
  assert.equal(declarationOf(stored), null);
  assert.ok(sameDeclaration(tool, { ...tool }));
  assert.ok(sameDeclaration(null, null));
  assert.ok(!sameDeclaration(tool, null));
  assert.ok(!sameDeclaration(tool, { ...tool, target: 'none' }));
});

test('only the refusal of a taken tool name is read as one', () => {
  assert.ok(isToolNameClash({ message: "agent tool name 'ask' is already used by flow 'Other'" }));
  assert.ok(!isToolNameClash({ message: "flow publish name 'x' is already used by flow 'Other'" }));
});
