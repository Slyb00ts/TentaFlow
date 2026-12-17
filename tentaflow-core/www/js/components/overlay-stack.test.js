// ===== File: components/overlay-stack.test.js - windows and dialogs share one order =====
// Regression (round 23 #3): a window opened from a dialog painted under the
// dialog's backdrop (layer 1002 against 9991), yet took focus; Escape closed
// the dialog and Tab pulled focus back into it. A window opened in the same
// task as a dialog took focus from it a frame later.

import { window, sleep, closed } from '../lib/actions/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

await import('./tf-window.js');
await import('./tf-modal.js');

afterEach(async () => {
  document.body.innerHTML = '';
  await Promise.resolve();
});

const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
const press = (key) => {
  const e = new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
  (document.activeElement ?? document.body).dispatchEvent(e);
  return e;
};

function dialog(id) {
  const modal = document.createElement('tf-modal');
  const body = document.createElement('div');
  body.slot = 'body';
  body.innerHTML = `<input id="${id}">`;
  modal.appendChild(body);
  document.body.appendChild(modal);
  return modal;
}

function modalWindow(id) {
  const win = document.createElement('tf-window');
  win.setAttribute('modal', '');
  const body = document.createElement('div');
  body.slot = 'body';
  body.innerHTML = `<input id="${id}">`;
  win.appendChild(body);
  document.body.appendChild(win);
  return win;
}

const layer = (el) => Number(el.shadowRoot?.querySelector('.tf-window')?.style.zIndex
  ?? el.querySelector('.tf-modal-backdrop').style.zIndex);

test('a window opened from a dialog paints above it and owns Escape and Tab until it goes', async () => {
  const d = dialog('d-field');
  d.setAttribute('open', '');
  await Promise.resolve();
  const w = modalWindow('w-field');
  await frame();
  assert.ok(layer(w) > layer(d), 'the window paints above the dialog');
  assert.ok(Number(w.previousElementSibling.style.zIndex) > layer(d), 'and so does its backdrop');
  assert.ok(document.activeElement === document.getElementById('w-field'));
  assert.equal(press('Tab').defaultPrevented, true);
  assert.ok(w.contains(document.activeElement) || document.activeElement === w, 'Tab stays in the window');
  press('Escape');
  assert.equal(d.hasAttribute('open'), true, 'Escape closes the window, not the dialog');
  // The window is fading: it takes no more keys, the dialog under it does.
  press('Escape');
  assert.equal(d.hasAttribute('open'), false);
  await closed();
});

test('a dialog opened in the same task as a window keeps focus', async () => {
  modalWindow('w2-field');
  const d = dialog('d2-field');
  d.setAttribute('open', '');
  await frame();
  await frame();
  await sleep(0);
  assert.ok(document.activeElement === document.getElementById('d2-field'));
  press('Escape');
  assert.equal(d.hasAttribute('open'), false);
  assert.equal(document.querySelector('tf-window')._closing, undefined, 'one Escape closes only the dialog on top');
});

test('a field removed from a window over a dialog sends focus back into the window, not the dialog under it', async () => {
  dialog('d3-field').setAttribute('open', '');
  await Promise.resolve();
  const w = modalWindow('w3-field');
  w.querySelector('[slot="body"]').insertAdjacentHTML('beforeend', '<input id="w3-other">');
  await frame();
  const e = dialog('e3-field');
  e.setAttribute('open', '');
  await Promise.resolve();
  document.getElementById('w3-field').remove();
  e.removeAttribute('open');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('w3-other'));
});

test('raising windows in turn keeps their layers where they were', async () => {
  const a = modalWindow('wa');
  const b = document.createElement('tf-window');
  document.body.appendChild(b);
  const before = [layer(a), layer(b)].sort();
  for (let i = 0; i < 6; i += 1) {
    for (const w of [b, a]) w.shadowRoot.querySelector('.tf-window').dispatchEvent(new window.Event('pointerdown'));
  }
  assert.deepEqual([layer(a), layer(b)].sort(), before);
  assert.ok(layer(a) > layer(b), 'the one raised last paints on top');
  a.remove();
  b.remove();
  const c = document.createElement('tf-window');
  document.body.appendChild(c);
  assert.equal(layer(c), 1001, 'a window that left gives its layer up');
});

test('a confirmation asked from a dialog sits above it, and its backdrop answers no', async () => {
  const { TfWindow } = await import('./tf-window.js');
  const d = dialog('d4-field');
  d.setAttribute('open', '');
  await Promise.resolve();
  const asked = TfWindow.confirm({ message: 'Delete?' });
  const w = document.querySelector('tf-window');
  const backdrop = w.previousElementSibling;
  assert.ok(backdrop.classList.contains('tf-window-backdrop'));
  assert.ok(Number(backdrop.style.zIndex) > layer(d));
  backdrop.click();
  assert.equal(await asked, false);
  assert.equal(d.hasAttribute('open'), true);
});
