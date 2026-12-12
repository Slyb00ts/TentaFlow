// =============================================================================
// File: components/tf-modal.test.js
// Description: tf-modal open/close classes. The backdrop blur (a full-viewport
// backdrop-filter pass) joins two frames after the modal opens, so the frame
// answering the click is drawn without it; it stays through the fade-out and
// is dropped again on the next open. An attribute change on an open modal
// leaves the card's classes alone. Dialog semantics: labelled by its heading,
// focus in on open, Tab kept inside the topmost modal, focus back on close,
// Escape closing only the topmost one.
// =============================================================================

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.MutationObserver !== 'function') {
  globalThis.MutationObserver = window.MutationObserver;
}
await import('./tf-modal.js');

const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));

function mount(attrs = {}) {
  const modal = document.createElement('tf-modal');
  for (const [k, v] of Object.entries(attrs)) modal.setAttribute(k, v);
  document.body.appendChild(modal);
  return {
    modal,
    backdrop: modal.querySelector('.tf-modal-backdrop'),
    card: modal.querySelector('.tf-modal-card'),
  };
}

test('closing or removing the modal before the blur frame never adds it', async () => {
  const closed = mount();
  closed.modal.setAttribute('open', '');
  closed.modal.removeAttribute('open');
  const removed = mount();
  removed.modal.setAttribute('open', '');
  removed.modal.remove();
  await frame();
  await frame();
  await frame();
  assert.equal(closed.backdrop.classList.contains('tf-modal-backdrop--blur'), false);
  assert.equal(removed.backdrop.classList.contains('tf-modal-backdrop--blur'), false);
  closed.modal.remove();
});

// The browser restyles the card for every class that leaves and comes back,
// so no intermediate value of its class attribute may lack a kept class.
test('an attribute change on an open modal never takes a kept class off the card', () => {
  const { modal, card } = mount({ variant: 'modal', size: 'md' });
  modal.setAttribute('open', '');
  const kept = ['tf-modal-card--modal', 'tf-modal--size-md', 'tf-modal-card--open'];
  const before = card.className;
  const observer = new MutationObserver(() => {});
  observer.observe(card, { attributes: true, attributeFilter: ['class'], attributeOldValue: true });
  modal.setAttribute('title', 'Renamed');
  const states = [...observer.takeRecords().map((r) => r.oldValue), card.className];
  observer.disconnect();
  for (const value of states) {
    const classes = value.split(/\s+/);
    for (const c of kept) assert.ok(classes.includes(c), `"${value}" lacks ${c}`);
  }
  assert.equal(card.className, before);
  assert.equal(modal.querySelector('.tf-modal-title').textContent, 'Renamed');
  modal.remove();
});

// ----- dialog semantics -----

function tab(shift = false) {
  const e = new window.KeyboardEvent('keydown', { key: 'Tab', shiftKey: shift, bubbles: true, cancelable: true });
  (document.activeElement ?? document.body).dispatchEvent(e);
  return e;
}

function withBody(html) {
  const modal = document.createElement('tf-modal');
  modal.setAttribute('title', 'Usuń notatkę');
  const body = document.createElement('div');
  body.setAttribute('slot', 'body');
  body.innerHTML = html;
  modal.appendChild(body);
  document.body.appendChild(modal);
  return modal;
}

test('focus moves in, Tab stays inside, focus returns to the opener on close', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const modal = withBody('<input id="m-a"><button id="m-b">OK</button>');
  modal.setAttribute('open', '');
  await Promise.resolve();
  const a = document.getElementById('m-a');
  const b = document.getElementById('m-b');
  const close = modal.querySelector('.tf-modal-close');
  assert.equal(document.activeElement, a, 'the first control of the body, not the close button');
  b.focus();
  assert.equal(tab().defaultPrevented, true);
  assert.equal(document.activeElement, close, 'wraps to the first control of the card');
  assert.equal(tab(true).defaultPrevented, true);
  assert.equal(document.activeElement, b, 'Shift+Tab wraps to the last');
  // Focus that escaped (a click outside) is brought back.
  opener.focus();
  tab();
  assert.equal(document.activeElement, close);
  modal.removeAttribute('open');
  assert.equal(document.activeElement, opener);
  document.body.innerHTML = '';
});

test('a card without controls takes focus itself; Escape closes only the topmost modal', async () => {
  const opener = document.createElement('button');
  document.body.appendChild(opener);
  opener.focus();
  const lower = withBody('<button id="lower-ok">OK</button>');
  lower.setAttribute('open', '');
  await Promise.resolve();
  const upper = withBody('<p>Tekst</p>');
  upper.setAttribute('no-close', '');
  upper.setAttribute('open', '');
  await Promise.resolve();
  const upperCard = upper.querySelector('.tf-modal-card');
  assert.equal(document.activeElement, upperCard);
  assert.equal(tab().defaultPrevented, true);
  assert.equal(document.activeElement, upperCard);
  const esc = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  document.body.dispatchEvent(esc);
  assert.equal(esc.defaultPrevented, true);
  assert.equal(upper.hasAttribute('open'), false);
  assert.equal(lower.hasAttribute('open'), true, 'the lower modal stays');
  assert.equal(document.activeElement, document.getElementById('lower-ok'), 'focus back where the upper one found it');
  // An Escape an inner control already handled closes nothing.
  const handled = new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
  handled.preventDefault();
  document.body.dispatchEvent(handled);
  assert.equal(lower.hasAttribute('open'), true);
  document.body.dispatchEvent(new window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  assert.equal(lower.hasAttribute('open'), false);
  assert.equal(document.activeElement, opener);
  document.body.innerHTML = '';
});
