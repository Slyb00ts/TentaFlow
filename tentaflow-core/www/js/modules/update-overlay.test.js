// ===== File: modules/update-overlay.test.js - the update prompt over menus, windows, dialogs and the palette =====

import { window, key } from '../lib/actions/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { codecReady } = await import('/js/protocol/codec.js');
const { installFoldTable, foldTableInstalled } = await import('/js/sdk-runtime/collection-query.js');
const wasm = await codecReady;
if (!foldTableInstalled()) installFoldTable(wasm.foldTable());

await import('/js/components/tf-button.js');
await import('/js/components/tf-menu.js');
await import('/js/components/tf-modal.js');
await import('/js/components/tf-command-palette.js');
const { deepActiveElement } = await import('/js/components/overlay-stack.js');
const UpdateOverlay = await import('./update-overlay.js');

const MAC = /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || '');

function paletteChord(target) {
  const e = new window.KeyboardEvent('keydown', {
    key: 'k', code: 'KeyK', bubbles: true, cancelable: true, composed: true, ctrlKey: !MAC, metaKey: MAC,
  });
  target.dispatchEvent(e);
}

function announceRequired() {
  window.dispatchEvent(new window.CustomEvent('tf:update-available', { detail: { required: true, server: 'b', current: 'a' } }));
}

// Regression (round 24 #8): an anchored menu sits in the top layer, which no
// z-index covers. Open when a required update was announced, it stayed above
// the prompt, kept focus, and Enter ran its item.
test('a required update takes the keyboard from a menu open under it', async () => {
  UpdateOverlay.init();
  const trigger = document.createElement('button');
  const menu = document.createElement('tf-menu');
  const item = document.createElement('tf-menu-item');
  item.setAttribute('action', 'delete');
  item.setAttribute('label', 'Delete');
  menu.appendChild(item);
  document.body.append(trigger, menu);
  menu.anchor = trigger;
  let picked = false;
  menu.addEventListener('action', () => { picked = true; });
  menu.open();
  menu.focusFirst();
  assert.ok(menu.contains(deepActiveElement()), 'the menu holds focus');

  window.dispatchEvent(new window.CustomEvent('tf:update-available', { detail: { required: true, server: 'b', current: 'a' } }));
  await Promise.resolve();
  const prompt = document.querySelector('.update-overlay');
  assert.ok(prompt.contains(document.activeElement), 'the prompt took focus');
  assert.equal(menu.hasAttribute('open'), false, 'the menu above it closed');
  key(document.activeElement, 'Enter');
  key(document.activeElement, 'Tab');
  assert.ok(prompt.contains(document.activeElement), 'Tab stays in the prompt');
  assert.equal(picked, false, 'no menu item ran');
  UpdateOverlay.destroy();
});

// Regression (round 25 #1): the palette asked for open dialogs by selector, so
// Mod+K opened it over the required update prompt; open when the prompt came,
// it stayed drawn above it, and closing it put focus back on the page.
test('the palette neither opens over a required update nor outlives one', async () => {
  UpdateOverlay.init();
  const page = document.createElement('button');
  const palette = document.createElement('tf-command-palette');
  document.body.append(page, palette);
  try {
    page.focus();
    paletteChord(page);
    assert.ok(palette.isOpen, 'Mod+K opens the palette');
    announceRequired();
    await Promise.resolve();
    const prompt = document.querySelector('.update-overlay');
    assert.ok(prompt.contains(document.activeElement), 'the prompt took focus');
    assert.ok(document.activeElement.closest('[autofocus]'), 'on the reload button');
    assert.equal(palette.isOpen, false, 'the palette closed when focus left it');
    assert.ok(prompt.contains(document.activeElement), 'and left focus in the prompt');
    paletteChord(document.activeElement);
    assert.equal(palette.isOpen, false, 'Mod+K does not open it over the prompt');
  } finally {
    UpdateOverlay.destroy();
    page.remove();
    palette.remove();
  }
});

// Regression (round 25 #1): the palette closed in the task that opened a
// dialog gave focus back to its opener, under that dialog.
test('the palette closed under a dialog that just opened leaves focus to the dialog', async () => {
  const page = document.createElement('button');
  const palette = document.createElement('tf-command-palette');
  const dialog = document.createElement('tf-modal');
  dialog.innerHTML = '<button>OK</button>';
  document.body.append(page, palette, dialog);
  try {
    page.focus();
    paletteChord(page);
    assert.ok(palette.isOpen);
    dialog.setAttribute('open', '');
    palette.close();
    assert.ok(document.activeElement !== page, 'focus did not go under the dialog');
    assert.ok(dialog.contains(document.activeElement), 'the dialog has it');
  } finally {
    dialog.remove();
    page.remove();
    palette.remove();
    await Promise.resolve();
  }
});

// Regression (round 25 #4): the prompt is a tf-modal on the system layer, so a
// window opened after it (a background job, a late reply) still paints under
// it and does not take the keyboard.
test('a modal window opened after a required update stays under the prompt', async () => {
  globalThis.Document ??= window.Document;
  const { TfWindow } = await import('/js/components/tf-window.js');
  UpdateOverlay.init();
  try {
    announceRequired();
    await Promise.resolve();
    const prompt = document.querySelector('.update-overlay');
    TfWindow.open({ title: 'Late', body: '<input id="late-field">', modal: true });
    const win = document.querySelector('tf-window[modal]');
    await Promise.resolve();
    const z = (el) => Number(el.style.zIndex || el.shadowRoot?.querySelector('.tf-window')?.style.zIndex);
    assert.ok(z(prompt.querySelector('.tf-modal-backdrop')) > z(win), 'the prompt paints above the window');
    assert.ok(prompt.contains(document.activeElement), 'and keeps focus');
    win.remove();
  } finally {
    UpdateOverlay.destroy();
    await Promise.resolve();
  }
});
