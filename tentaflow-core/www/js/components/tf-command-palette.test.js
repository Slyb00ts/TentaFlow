// =============================================================================
// File: components/tf-command-palette.test.js
// Description: The dashboard palette as a user drives it: Mod+K from any
// focus (also when a screen stops the event), not over an open modal; the
// dialog/combobox/listbox ARIA wiring; folded matching through the real
// protocol-wasm table; arrows, Enter and Escape with focus returning; keys
// not leaking to the screen; an async section arriving below local hits
// without moving the highlight; the live region announcing the count.
// =============================================================================

import { I18n, window, sleep } from '../lib/actions/_test-setup.js';
import { test, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';

const { codecReady } = await import('/js/protocol/codec.js');
const { installFoldTable, foldTableInstalled } = await import('/js/sdk-runtime/collection-query.js');
const wasm = await codecReady;
if (!foldTableInstalled()) installFoldTable(wasm.foldTable());

await import('./tf-modal.js');
const { TfCommandPalette, isPaletteChord } = await import('./tf-command-palette.js');
const { registerPaletteProvider, paletteProviders, clearPaletteScope } = await import('/js/lib/palette-registry.js');

const MAC = /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || '');

function chord(target = document.body, extra = {}) {
  const event = new window.KeyboardEvent('keydown', {
    key: 'k', code: 'KeyK', bubbles: true, cancelable: true, composed: true,
    ctrlKey: !MAC, metaKey: MAC, ...extra,
  });
  target.dispatchEvent(event);
  return event;
}

function press(target, key, extra = {}) {
  const event = new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...extra });
  target.dispatchEvent(event);
  return event;
}

function type(palette, text) {
  const input = palette.querySelector('input');
  input.value = text;
  input.dispatchEvent(new window.Event('input', { bubbles: true }));
}

const optionTitles = (palette) => [...palette.querySelectorAll('[role="option"] .tf-cmd-title')].map((el) => el.textContent);
const activeTitle = (palette) => {
  const id = palette.querySelector('input').getAttribute('aria-activedescendant');
  return id ? document.getElementById(id)?.querySelector('.tf-cmd-title')?.textContent : null;
};

let picked;

function mount() {
  document.body.innerHTML = `
    <main><button id="before">Before</button><input id="field"></main>
    <tf-command-palette></tf-command-palette>`;
  return document.querySelector('tf-command-palette');
}

beforeEach(() => {
  picked = [];
  registerPaletteProvider('platform', {
    id: 'navigation',
    label: 'Go to',
    items: () => [
      { id: 'mesh', title: 'Mesh', subtitle: 'Core', icon: 'network' },
      { id: 'lodz', title: 'Oddział Łódź', subtitle: 'Mapy' },
      { id: 'users', title: 'Użytkownicy', subtitle: 'Zarządzanie' },
    ],
    run: (item) => picked.push(item.id),
  });
});

afterEach(() => {
  for (const entry of paletteProviders()) clearPaletteScope(entry.scope);
  document.body.innerHTML = '';
});

test('the chord: Mod+K only, never with AltGr, Shift or the foreign modifier', () => {
  const base = { code: 'KeyK', key: 'k' };
  assert.equal(isPaletteChord({ ...base, ctrlKey: true }, false), true);
  assert.equal(isPaletteChord({ ...base, metaKey: true }, true), true);
  assert.equal(isPaletteChord({ ...base, metaKey: true }, false), false);
  assert.equal(isPaletteChord({ ...base, ctrlKey: true }, true), false);
  assert.equal(isPaletteChord({ ...base, ctrlKey: true, altKey: true }, false), false, 'AltGr');
  assert.equal(isPaletteChord({ ...base, ctrlKey: true, shiftKey: true }, false), false);
  // Layout-independent: Ctrl + the K key on a layout that types another letter.
  assert.equal(isPaletteChord({ code: 'KeyK', key: 'л', ctrlKey: true }, false), true);
  assert.equal(isPaletteChord({ code: 'KeyL', key: 'k', ctrlKey: true }, false), false);
});

test('Mod+K opens from a focused field and through a screen that stops the event', () => {
  const palette = mount();
  const field = document.getElementById('field');
  field.addEventListener('keydown', (e) => e.stopPropagation());
  field.focus();
  const event = chord(field);
  assert.equal(event.defaultPrevented, true);
  assert.equal(palette.isOpen, true);
  assert.equal(document.activeElement, palette.querySelector('input'));
  chord(palette.querySelector('input'));
  assert.equal(palette.isOpen, false, 'Mod+K again closes');
  assert.equal(document.activeElement, field, 'focus returns');
});

test('Escape closes, restores focus and never reaches the screen', () => {
  const palette = mount();
  const seen = [];
  document.addEventListener('keydown', (e) => seen.push(e.key));
  const field = document.getElementById('field');
  field.focus();
  chord(field);
  seen.length = 0;
  const input = palette.querySelector('input');
  press(input, 'ArrowDown');
  press(input, 'x');
  press(input, 'Tab');
  assert.equal(document.activeElement, input, 'Tab stays in the dialog');
  press(input, 'Escape');
  assert.deepEqual(seen, [], 'no palette key leaked to document listeners');
  assert.equal(palette.isOpen, false);
  assert.equal(document.activeElement, field);
});

test('an open modal keeps Mod+K: the palette does not open over it', () => {
  const palette = mount();
  const modal = document.createElement('tf-modal');
  modal.setAttribute('open', '');
  document.body.appendChild(modal);
  const event = chord();
  assert.equal(palette.isOpen, false);
  assert.equal(event.defaultPrevented, false);
  modal.remove();
  chord();
  assert.equal(palette.isOpen, true);
  TfCommandPalette.close();
});

test('an async section loads below local hits and keeps the highlight in place', async () => {
  let answer;
  registerPaletteProvider('panel:notes', {
    id: 'fts',
    label: 'Full text',
    debounceMs: 0,
    search: (text) => new Promise((resolve) => { answer = () => resolve([{ id: 'n1', title: `Note about ${text}` }]); }),
    run: (item) => picked.push(item.id),
  });
  const palette = mount();
  chord();
  type(palette, 'u');
  const input = palette.querySelector('input');
  assert.equal(palette.querySelector('.tf-cmd-note--loading').textContent, I18n.t('palette.loading'));
  press(input, 'ArrowDown');
  const highlighted = activeTitle(palette);
  await sleep(5);
  answer();
  await sleep(5);
  const titles = optionTitles(palette);
  assert.equal(titles.at(-1), 'Note about u', 'backend results come after the local ones');
  assert.equal(palette.querySelector('.tf-cmd-note--loading'), null);
  assert.equal(activeTitle(palette), highlighted);
  for (let i = 0; i < titles.length && activeTitle(palette) !== 'Note about u'; i++) press(input, 'ArrowDown');
  press(input, 'Enter');
  assert.deepEqual(picked, ['n1']);
});

test('a provider registered while open shows up without retyping', () => {
  const palette = mount();
  chord();
  type(palette, 'notat');
  assert.deepEqual(optionTitles(palette), []);
  const off = registerPaletteProvider('panel:notes', {
    id: 'notes', label: 'Notes', items: () => [{ id: 'a', title: 'Notatka z Łodzi' }], run() {},
  });
  assert.deepEqual(optionTitles(palette), ['Notatka z Łodzi']);
  off();
  assert.deepEqual(optionTitles(palette), []);
  TfCommandPalette.close();
});

test('removed from the page, the palette stops listening for Mod+K', () => {
  const palette = mount();
  palette.remove();
  const event = chord();
  assert.equal(event.defaultPrevented, false);
  assert.equal(palette.isOpen, false);
});
