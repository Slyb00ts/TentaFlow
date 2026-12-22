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

// Regression (round 24 #4): every window listened for Escape itself. After A
// was raised over B by a click, A's listener closed A and made it inert, and
// B's listener then saw itself on top and closed too.
test('one Escape closes only the window raised by a click', () => {
  const a = document.createElement('tf-window');
  const b = document.createElement('tf-window');
  document.body.append(a, b);
  a.shadowRoot.querySelector('.tf-window').dispatchEvent(new window.Event('pointerdown'));
  const e = press('Escape');
  assert.equal(a._closing, true);
  assert.equal(b._closing, undefined, 'the key was used up by the window on top');
  assert.equal(e.defaultPrevented, true);
});

// Regression (round 24 #5): a closed modal window gave focus back when it
// left the page, 240 ms later, and took it from a dialog opened meanwhile.
test('a window fading out leaves focus with a dialog opened meanwhile', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const w = modalWindow('w5-field');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('w5-field'));
  w.close();
  await Promise.resolve();
  assert.ok(document.activeElement === opener, 'focus goes back once the close is accepted');
  const d = dialog('d5-field');
  d.setAttribute('open', '');
  await Promise.resolve();
  t.mock.timers.tick(240);
  assert.equal(w.isConnected, false, 'the closing animation ended');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('d5-field'));
});

// The overlay the browser paints on top: the highest layer, an equal one by
// page order.
function paintedTop(list) {
  return list.reduce((top, o) => (layer(o) > layer(top)
    || (layer(o) === layer(top) && (top.compareDocumentPosition(o) & window.Node.DOCUMENT_POSITION_FOLLOWING)) ? o : top));
}

// Regression (round 24 #6): the 8th and 9th dialogs both reached the 9997
// ceiling. Moved to the end of the page, the 8th painted over the 9th, while
// Escape still went to the 9th.
test('dialogs at the layer ceiling take keys in the order they paint', async () => {
  const pile = Array.from({ length: 9 }, (_, i) => dialog(`ceil-${i}`));
  for (const m of pile) m.setAttribute('open', '');
  await Promise.resolve();
  assert.equal(layer(pile[7]), layer(pile[8]), 'both stand at the ceiling');
  document.body.appendChild(pile[7]);
  await Promise.resolve();
  const top = paintedTop(pile);
  assert.ok(top === pile[7], 'the one moved last in the page paints on top');
  press('Escape');
  assert.equal(pile[7].hasAttribute('open'), false, 'and Escape closes it');
  assert.equal(pile[8].hasAttribute('open'), true);
});

// Regression (round 24 #7): with A open, B beside it and C opened inside A,
// B painted over A and everything in it, yet Escape closed C; a parent opened
// after the dialog nested in it kept focus under that dialog; and the paint
// order visited every nested dialog again for each one around it.
test('a dialog opened inside another rises with it, takes focus and the keys', async () => {
  const a = dialog('na-field');
  const b = dialog('nb-field');
  const c = document.createElement('tf-modal');
  c.innerHTML = '<div slot="body"><input id="nc-field"></div>';
  a.querySelector('.tf-modal-body > div').appendChild(c);
  a.setAttribute('open', '');
  b.setAttribute('open', '');
  await Promise.resolve();
  c.setAttribute('open', '');
  await Promise.resolve();
  assert.ok(layer(a) > layer(b), 'A rose above B with the dialog inside it');
  assert.ok(document.activeElement === document.getElementById('nc-field'));
  for (const expected of [c, a, b]) {
    press('Escape');
    assert.equal(expected.hasAttribute('open'), false);
  }
  await Promise.resolve();

  // The nested one opened first, while its parent was closed.
  c.setAttribute('open', '');
  await Promise.resolve();
  a.setAttribute('open', '');
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('nc-field'), 'focus goes to the nested dialog on top');
});

test('deeply nested dialogs are ordered in one pass', { timeout: 20_000 }, async () => {
  let holder = document.body;
  const chain = [];
  for (let i = 0; i < 40; i += 1) {
    const m = document.createElement('tf-modal');
    m.innerHTML = `<div slot="body"><input id="deep-${i}"></div>`;
    holder.appendChild(m);
    m.setAttribute('open', '');
    chain.push(m);
    holder = m.querySelector('.tf-modal-body > div');
  }
  await Promise.resolve();
  assert.ok(document.activeElement === document.getElementById('deep-39'));
  press('Escape');
  assert.equal(chain[39].hasAttribute('open'), false);
  assert.equal(chain[38].hasAttribute('open'), true);
});

// Regression (round 25 #3): an open popup menu takes Tab itself and closes, but
// the dialog under it saw the key first; from the menu's last item it moved
// focus to its first control, and the menu, left without focus, stayed open.
test('Tab from a popup menu in a dialog closes the menu, the dialog leaves the key alone', async () => {
  await import('./tf-menu.js');
  const d = dialog('d-menu-field');
  const body = document.getElementById('d-menu-field').parentElement;
  const trigger = document.createElement('button');
  const menu = document.createElement('tf-menu');
  for (const name of ['a', 'b']) {
    const item = document.createElement('tf-menu-item');
    item.setAttribute('action', name);
    item.setAttribute('label', name);
    menu.appendChild(item);
  }
  body.append(trigger, menu);
  d.setAttribute('open', '');
  await Promise.resolve();
  menu.anchor = trigger;
  menu.open();
  const rows = menu.querySelectorAll('.tf-menu-item');
  rows[rows.length - 1].focus();
  const e = press('Tab');
  assert.equal(menu.hasAttribute('open'), false, 'the menu closed');
  assert.equal(e.defaultPrevented, false, 'the dialog did not move focus');
  assert.ok(d.hasAttribute('open'));
});
