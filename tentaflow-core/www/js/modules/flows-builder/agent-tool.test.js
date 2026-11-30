// =============================================================================
// File: modules/flows-builder/agent-tool.test.js
// Purpose: The declaration a flow is saved with as an agent tool.
// =============================================================================

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { readDeclaration } = await import('./agent-tool.js');

test('a flow that is not offered carries no declaration', () => {
  assert.deepEqual(readDeclaration({ enabled: false, name: 'x', description: 'y', target: 'project' }), { value: null });
});

test('an offered flow keeps its name, description and target', () => {
  assert.deepEqual(
    readDeclaration({ enabled: true, name: ' project_knowledge ', description: ' Answers. ', target: 'project' }),
    { value: { name: 'project_knowledge', description: 'Answers.', target: 'project' } },
  );
  assert.equal(readDeclaration({ enabled: true, name: 'ask', description: 'Asks.', target: 'else' }).value.target, 'none');
});

test('a name a model could not type, or a missing description, is refused', () => {
  assert.ok(readDeclaration({ enabled: true, name: 'Project Knowledge', description: 'd', target: 'none' }).error);
  assert.ok(readDeclaration({ enabled: true, name: 'a.b', description: 'd', target: 'none' }).error);
  assert.ok(readDeclaration({ enabled: true, name: 'ask', description: '  ', target: 'none' }).error);
});
