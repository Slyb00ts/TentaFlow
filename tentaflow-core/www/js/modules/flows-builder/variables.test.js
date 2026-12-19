// ===== File: modules/flows-builder/variables.test.js - the variables editor is a modal window =====
// Regression (round 24 #9): the editor had a backdrop of its own and listened
// only for its close button. Escape closed the window, left the backdrop over
// the builder and never settled the editor's answer.

import { key } from '../../lib/actions/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { openVariablesEditor } = await import('./variables.js');

test('Escape cancels the variables editor and takes its backdrop with it', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  let answer = 'pending';
  openVariablesEditor([{ name: 'city', type: 'text' }]).then((value) => { answer = value; });
  await Promise.resolve();
  key(document.body, 'Escape');
  await Promise.resolve();
  assert.equal(answer, null, 'leaving without a save answers null');
  t.mock.timers.tick(240);
  assert.ok(!document.querySelector('tf-window, .tf-window-backdrop'), 'no window or backdrop is left');
});
