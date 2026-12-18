// =============================================================================
// File: components/tf-kanban.test.js
// Description: the card menu of tf-kanban from the keyboard: the menu exists
// only while open, so the first key on a kebab has to open it and take focus to
// its items the way any menu button does.
// =============================================================================

import { window } from '../lib/actions/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { deepActiveElement } from './overlay-stack.js';

await import('./tf-kanban.js');

afterEach(() => { document.body.innerHTML = ''; });

function press(target, key) {
  target.dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, composed: true }));
}

function board() {
  const el = document.createElement('tf-kanban');
  document.body.append(el);
  el.columns = [{ id: 'todo', label: 'To do' }];
  el.cards = [{ id: 'C-1', column: 'todo', title: 'Card', menu: [{ id: 'edit', label: 'Edit' }, { id: 'drop', label: 'Delete' }] }];
  const picks = [];
  el.addEventListener('card-menu', (e) => picks.push(e.detail.actionId));
  return { el, picks, kebab: el.shadowRoot.querySelector('.card-menu-btn') };
}

test('the first key on a card kebab opens its menu with focus on an item', () => {
  const { el, picks, kebab } = board();
  kebab.focus();
  press(kebab, 'ArrowUp');
  const menu = el.shadowRoot.querySelector('tf-menu');
  assert.equal(menu?.hasAttribute('open'), true, 'ArrowUp opened the menu');
  assert.equal(deepActiveElement()?.textContent.trim(), 'Delete', 'ArrowUp starts at the last item');
  press(deepActiveElement(), 'Enter');
  assert.deepEqual(picks, ['drop']);
  // Enter: the key, then the button's own activation.
  kebab.focus();
  press(kebab, 'Enter');
  kebab.click();
  assert.equal(deepActiveElement()?.textContent.trim(), 'Edit', 'Enter starts at the first item');
});
