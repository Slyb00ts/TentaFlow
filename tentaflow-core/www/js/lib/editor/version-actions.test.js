// ===== File: lib/editor/version-actions.test.js - the version dialogs end however they are left =====
// Regression (round 22 #1): Escape in "Mark version" or in the restore
// confirmation removed the window but left its backdrop over the page, and the
// flow never resolved. The dialogs are modal windows that settle as cancelled
// on every way out that is not their own choice.

import { window, sleep } from '../actions/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

await import('/js/components/tf-window.js');
await import('/js/components/tf-input.js');
await import('/js/components/tf-button.js');
const { markVersionFlow, restoreVersionFlow } = await import('./version-actions.js');

afterEach(() => { document.body.innerHTML = ''; });

const t = (key) => key;
const escape = () => document.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
// tf-window removes itself after its closing animation.
const closed = () => sleep(300);

test('Escape in the version dialogs cancels them and leaves no backdrop', async () => {
  const marking = markVersionFlow({}, t);
  const win = document.querySelector('tf-window');
  assert.equal(win.hasAttribute('modal'), true, 'a modal window: Tab stays inside, the palette stays shut');
  escape();
  assert.equal(await marking, null);
  await closed();
  assert.equal(document.querySelector('tf-window, .tf-window-backdrop'), null);

  const restoring = restoreVersionFlow({}, { number: 2, createdMs: 0 }, 1, t);
  escape();
  assert.equal(await restoring, null);
  await closed();
  assert.equal(document.querySelector('tf-window, .tf-window-backdrop'), null);

  // A click on the backdrop cancels and takes the window with it.
  const clicked = restoreVersionFlow({}, { number: 2, createdMs: 0 }, 1, t);
  document.querySelector('.tf-window-backdrop').click();
  assert.equal(await clicked, null);
  await closed();
  assert.equal(document.querySelector('tf-window, .tf-window-backdrop'), null);
});

// Regression (round 23 #2): Escape settled only when the window left the page,
// 240 ms later, so an Enter in that time still named the version.
test('an Enter after Escape, while the window fades, does not name the version', async () => {
  const marking = markVersionFlow({}, t);
  const input = document.querySelector('tf-input');
  input.value = 'Release';
  input.dispatchEvent(new window.Event('input'));
  escape();
  await sleep(50);
  input.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  assert.equal(await marking, null);
  await closed();
});
