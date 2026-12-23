// ===== File: modules/pair-window.test.js - Escape on the windows of pairing leaves the page usable =====

import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { window } from './tentabus/_test-setup.js';

for (const name of ['Document', 'CSSStyleSheet', 'CSS', 'MouseEvent', 'KeyboardEvent', 'navigator', 'location', 'history']) {
  if (window[name] !== undefined) Object.defineProperty(globalThis, name, { value: window[name], configurable: true, writable: true });
}
const { ApiBinary } = await import('../protocol/api-binary-shim.js');
ApiBinary.one = ApiBinary.action = ApiBinary.list = async () => { throw new Error('nothing answers here'); };
const { default: MeshScreen } = await import('./mesh.js');
const { runPairProgress } = await import('../lib/pair-progress.js');

// Longer than a window takes to fade away.
const settled = () => new Promise((resolve) => { setTimeout(resolve, 400); });
const left = () => [...document.querySelectorAll('tf-window, .tf-window-backdrop')].map((n) => n.className || n.localName);
const escape = async () => {
  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  await settled();
};
afterEach(() => { MeshScreen.unmount(); document.body.innerHTML = ''; });

test('Escape on "Paruj" takes the dark layer over the page away with the window', async () => {
  document.body.innerHTML = MeshScreen.render();
  MeshScreen.mount().catch(() => {});
  document.getElementById('btn-pair-new').click();
  await settled();
  assert.equal(left().length, 2);
  await escape();
  assert.deepEqual(left(), []);
});

test('Escape while a pairing goes on answers that it was given up', async () => {
  const said = runPairProgress({ target: { hostname: 'serwer-2', nodeId: 'ab' }, submit: () => new Promise(() => {}) });
  await settled();
  await escape();
  assert.deepEqual(left(), []);
  assert.equal((await Promise.race([said, settled()]))?.outcome, 'cancelled');
});
