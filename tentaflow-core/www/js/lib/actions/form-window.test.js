// ===== File: lib/actions/form-window.test.js - where focus goes when a form window closes =====
// Regression (round 25 #2): the form window focused its anchor itself on
// `closed`, after the fade, and took focus from a dialog opened meanwhile.
// Focus goes back through the overlay stack, the anchor first.

import { window } from './_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

await import('/js/components/tf-button.js');
await import('/js/components/tf-modal.js');
const { openFormWindow } = await import('./form-window.js');

afterEach(async () => {
  document.body.innerHTML = '';
  await Promise.resolve();
});

function formWindow(anchor) {
  return openFormWindow({
    title: 'Edit', icon: 'edit', subject: 'row', submitLabel: 'Save',
    collect: () => ({}), onSubmit: async () => ({}), anchor,
  });
}

const escape = () => document.activeElement.dispatchEvent(
  new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }),
);

test('a form window gives focus to its anchor, not to a control focused elsewhere', async () => {
  const anchor = document.createElement('button');
  const elsewhere = document.createElement('button');
  document.body.append(anchor, elsewhere);
  elsewhere.focus();
  const win = formWindow(anchor);
  await Promise.resolve();
  assert.ok(win.contains(document.activeElement), 'the window took focus');
  escape();
  await Promise.resolve();
  assert.ok(document.activeElement === anchor);
});

test('a form window fading out leaves focus with a dialog opened meanwhile', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const anchor = document.createElement('button');
  document.body.appendChild(anchor);
  anchor.focus();
  const win = formWindow(anchor);
  await Promise.resolve();
  escape();
  await Promise.resolve();
  assert.ok(document.activeElement === anchor, 'focus goes back once the close is accepted');
  const dialog = document.createElement('tf-modal');
  dialog.innerHTML = '<div slot="body"><input id="fw-dialog-field"></div>';
  document.body.appendChild(dialog);
  dialog.setAttribute('open', '');
  await Promise.resolve();
  t.mock.timers.tick(240);
  assert.equal(win.isConnected, false, 'the closing animation ended');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('fw-dialog-field'));
});
