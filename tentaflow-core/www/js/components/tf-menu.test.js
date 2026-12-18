// =============================================================================
// File: components/tf-menu.test.js
// Description: tf-menu among the other overlays, driven by real pointer and key
// sequences on the real components: an SDK MenuButton opens in the top layer and
// a second trigger click closes it; the command palette ends an open menu; one
// Escape closes the menu but not the dialog or window it sits in; a removed
// menu no longer answers its trigger; keyboard navigation inside a shadow root.
// =============================================================================

import { window, sleep } from '../lib/actions/_test-setup.js';
import { topLayer } from '../sdk-runtime/_dom-test-harness.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { deepActiveElement } = await import('./overlay-stack.js');
await import('./tf-button.js');
await import('./tf-modal.js');
await import('./tf-window.js');
const { codecReady } = await import('/js/protocol/codec.js');
const { installFoldTable, foldTableInstalled } = await import('/js/sdk-runtime/collection-query.js');
const wasm = await codecReady;
if (!foldTableInstalled()) installFoldTable(wasm.foldTable());
await import('./tf-command-palette.js');
const { StateStore } = await import('/js/sdk-runtime/state-store.js');
const { ComponentRenderer } = await import('/js/sdk-runtime/component-renderer.js');
const { bootstrapSdkRuntime } = await import('/js/sdk-runtime/bootstrap.js');
const { MENU_BUTTON_TAG } = await import('/js/sdk-runtime/action-menu-renderer.js');
const { BUTTON_TAG } = await import('/js/sdk-runtime/action-button-renderer.js');
const { TABLE_TAG } = await import('/js/sdk-runtime/data-table-renderer.js');
const { TREE_TAG } = await import('/js/sdk-runtime/data-tree-empty-renderer.js');
await import('./tf-table.js');
await import('./tf-tree.js');
const { openActionMenu } = await import('/js/lib/actions/menu.js');
const { openConfirmWindow } = await import('/js/lib/actions/windows.js');

const MAC = /Mac|iPhone|iPad|iPod/i.test(navigator.platform || navigator.userAgent || '');
const FADE = 300;

afterEach(() => { document.body.innerHTML = ''; });

// What a pointer does on a control: pointerdown (focus moves), then click.
function pointer(el) {
  el.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true, composed: true }));
  el.focus?.();
  el.dispatchEvent(new window.MouseEvent('click', { bubbles: true, composed: true }));
}

function press(target, key, extra = {}) {
  const event = new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, composed: true, ...extra });
  target.dispatchEvent(event);
  return event;
}

function anchoredMenu(parent, labels = ['One', 'Two']) {
  const trigger = document.createElement('button');
  trigger.textContent = 'More';
  const menu = document.createElement('tf-menu');
  for (const [i, label] of labels.entries()) {
    const row = document.createElement('tf-menu-item');
    row.setAttribute('action', String(i));
    row.setAttribute('label', label);
    menu.appendChild(row);
  }
  parent.append(trigger, menu);
  menu.anchor = trigger;
  trigger.addEventListener('click', () => menu.toggle());
  return { trigger, menu, box: menu.shadowRoot.querySelector('.tf-menu') };
}

const rows = (menu) => [...menu.querySelectorAll('tf-menu-item > .tf-menu-item')];

// Regression: an SDK MenuButton (Notes sort, tags, note actions) never set the
// anchor, so its panel stayed out of the top layer under the panes beside it, and
// a second trigger click closed the menu on pointerdown and reopened it on click.
test('a MenuButton opens in the top layer and its second trigger click closes it', async () => {
  bootstrapSdkRuntime();
  const engine = new ComponentRenderer({
    store: new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n }),
    eventDispatcher: { emit() {} },
    locale: 'en-US',
  });
  const item = (id, label) => [[0, id], [1, { kind: 'literal', value: label }], [5, false], [7, false]];
  const el = engine.render({
    tag: MENU_BUTTON_TAG, id: 'sort',
    fields: [[0, { kind: 'literal', value: 'Sort' }], [2, 'ghost'], [3, [item('a', 'A'), item('b', 'B')]], [4, 'bottom_end']],
    handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  });
  document.body.appendChild(el);
  const button = el.querySelector('tf-button button');
  const menu = el.querySelector('tf-menu');
  const box = menu.shadowRoot.querySelector('.tf-menu');
  // A key pressed earlier does not make a pointer opening move focus.
  press(document.body, 'Shift');
  pointer(button);
  assert.equal(menu.hasAttribute('open'), true);
  assert.equal(topLayer.has(box), true);
  assert.ok(document.activeElement === button, 'a pointer opening leaves focus on the trigger');
  pointer(button);
  assert.equal(menu.hasAttribute('open'), false, 'the second click closes the menu');
  await sleep(FADE);
  assert.equal(topLayer.has(box), false);
  pointer(button);
  assert.equal(topLayer.has(box), true);
});

// Regression: Mod+K over an open menu focused the palette while the menu stayed
// in the top layer above it and still took a pick.
test('the command palette taking focus ends an open menu', async () => {
  const palette = document.createElement('tf-command-palette');
  document.body.appendChild(palette);
  const { trigger, menu, box } = anchoredMenu(document.body);
  pointer(trigger);
  assert.equal(menu.hasAttribute('open'), true);
  press(document.body, 'k', { code: 'KeyK', ctrlKey: !MAC, metaKey: MAC });
  assert.equal(palette.isOpen, true);
  assert.equal(menu.hasAttribute('open'), false);
  assert.equal(box.inert, true, 'a closed panel takes no pick');
  await sleep(FADE);
  assert.equal(topLayer.has(box), false);
  palette.close({ restoreFocus: false });
  // An action menu gives focus back to its trigger when it closes, but not
  // focus the palette has just taken.
  const anchor = document.createElement('button');
  document.body.appendChild(anchor);
  const actions = openActionMenu(anchor, [{ label: 'Rename', run() {} }], 'Note');
  press(rows(actions)[0], 'k', { code: 'KeyK', ctrlKey: !MAC, metaKey: MAC });
  assert.equal(actions.isConnected, false);
  assert.ok(document.activeElement === palette.querySelector('input'));
  // Round 18 #4: the item the palette was opened from is gone with its menu,
  // so closing the palette returns focus to the menu's trigger.
  press(palette.querySelector('input'), 'Escape');
  assert.equal(palette.isOpen, false);
  assert.ok(document.activeElement === anchor, 'focus returns to the trigger');
  // Focus on nothing (no item could take it) still goes back to the trigger.
  const idle = openActionMenu(anchor, [{ label: 'Locked', disabled: true, reason: 'No', run() {} }], 'Note');
  document.activeElement.blur?.();
  press(document.body, 'Escape');
  assert.equal(idle.isConnected, false);
  assert.ok(document.activeElement === anchor);
});

// Round 19 #4: a tree row's more button shows only while its menu is open or
// the row is hovered, focused or selected. The palette opened from that menu
// gave focus back to the button, hidden by then, so focus fell to the body.
test('closing the palette opened from a tree row menu returns focus to the row', () => {
  const css = readFileSync(new URL('../../css/controls.css', import.meta.url), 'utf8');
  const style = document.createElement('style');
  style.textContent = css.slice(css.indexOf('.tf-tree__more { display: none'), css.indexOf('@media (hover: none)', css.indexOf('.tf-tree__more { display: none')));
  document.head.appendChild(style);
  try {
    bootstrapSdkRuntime();
    const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
    const key = (value) => [{ kind: 'key', value }];
    store.applySnapshot({
      entries: [{ path: key('nodes'), value: [{ id: 'f1', label: 'Folder' }, { id: 'f2', label: 'Other' }] }, { path: key('exp'), value: [] }],
      state_revision: 0, truncated: false,
    });
    const engine = new ComponentRenderer({ store, eventDispatcher: { emit() {} }, locale: 'en-US' });
    const item = [[0, 'rename'], [1, { kind: 'literal', value: 'Rename' }], [5, false], [7, false]];
    const el = engine.render({
      tag: TREE_TAG, id: 'folders',
      fields: [[0, key('nodes')], [1, { kind: 'bound', path: key('exp') }], [3, 'default'], [4, false], [5, [item]]],
      handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    });
    const palette = document.createElement('tf-command-palette');
    document.body.append(el, palette);
    const row = el.querySelector('.tf-tree__row');
    row.focus();
    press(row, 'F10', { shiftKey: true });
    const menu = el.querySelector('tf-menu');
    assert.equal(menu.hasAttribute('open'), true);
    assert.ok(menu.contains(document.activeElement), 'the keyboard opening focuses the first item');
    press(document.activeElement, 'k', { code: 'KeyK', ctrlKey: !MAC, metaKey: MAC });
    assert.equal(palette.isOpen, true);
    assert.equal(menu.hasAttribute('open'), false);
    press(palette.querySelector('input'), 'Escape');
    assert.equal(palette.isOpen, false);
    assert.ok(document.activeElement === row, 'focus is back on the row');
    // The stand-in takes focus: a shown wrapper that cannot is passed over.
    const holder = document.createElement('div');
    holder.tabIndex = -1;
    const wrap = document.createElement('span');
    holder.appendChild(wrap);
    document.body.appendChild(holder);
    const { trigger, menu: other } = anchoredMenu(wrap);
    pointer(trigger);
    rows(other)[0].focus();
    press(rows(other)[0], 'k', { code: 'KeyK', ctrlKey: !MAC, metaKey: MAC });
    trigger.style.display = 'none';
    press(palette.querySelector('input'), 'Escape');
    assert.ok(document.activeElement === holder);
  } finally {
    style.remove();
  }
});

// Regression (round 24 #3): the same path into a dialog. "Rename" from the
// menu of a folder that is not selected opened the addon's dialog with focus
// on the row's more button, which the stylesheet hides once focus leaves the
// row; Escape left focus on the body.
test('a dialog opened from a tree row menu returns focus to the row', async () => {
  const css = readFileSync(new URL('../../css/controls.css', import.meta.url), 'utf8');
  const style = document.createElement('style');
  style.textContent = css.slice(css.indexOf('.tf-tree__more { display: none'), css.indexOf('@media (hover: none)', css.indexOf('.tf-tree__more { display: none')));
  document.head.appendChild(style);
  try {
    bootstrapSdkRuntime();
    const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
    const key = (value) => [{ kind: 'key', value }];
    store.applySnapshot({
      entries: [{ path: key('nodes'), value: [{ id: 'f1', label: 'Folder' }, { id: 'f2', label: 'Other' }] }, { path: key('exp'), value: [] }],
      state_revision: 0, truncated: false,
    });
    const engine = new ComponentRenderer({ store, eventDispatcher: { emit() {} }, locale: 'en-US' });
    const item = [[0, 'rename'], [1, { kind: 'literal', value: 'Rename' }], [5, false], [7, false]];
    const el = engine.render({
      tag: TREE_TAG, id: 'folders',
      fields: [[0, key('nodes')], [1, { kind: 'bound', path: key('exp') }], [3, 'default'], [4, false], [5, [item]]],
      handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    });
    const dialog = document.createElement('tf-modal');
    dialog.innerHTML = '<div slot="body"><input id="rename-field"></div>';
    // The addon answers the pick with its dialog after a round trip.
    el.addEventListener('contextmenu', () => setTimeout(() => dialog.setAttribute('open', ''), 0));
    document.body.append(el, dialog);
    const row = el.querySelectorAll('.tf-tree__row')[1];
    row.focus();
    press(row, 'F10', { shiftKey: true });
    press(document.activeElement, 'Enter');
    await sleep(0);
    await Promise.resolve();
    assert.ok(document.activeElement === document.getElementById('rename-field'), 'the dialog took focus');
    press(document.activeElement, 'Escape');
    await Promise.resolve();
    assert.ok(document.activeElement === row, 'focus is back on the row');
  } finally {
    style.remove();
  }
});

// Round 19 #6: an item that opens a window at once made the window remember
// the item, removed with its menu, so closing the window left focus nowhere.
test('a window opened by an action menu item gives focus back to the menu trigger', async () => {
  const anchor = document.createElement('button');
  document.body.appendChild(anchor);
  anchor.focus();
  const menu = openActionMenu(anchor, [{
    label: 'Delete',
    run: () => openConfirmWindow({ kind: 'delete', subject: 'Note', consequence: 'Gone.', onSubmit() {} }),
  }], 'Note');
  press(rows(menu)[0], 'Enter');
  const win = document.querySelector('tf-window');
  assert.ok(win, 'the item opened its window');
  await sleep(50);
  assert.ok(win.contains(deepActiveElement()), 'the window took focus');
  win.remove();
  await Promise.resolve();
  assert.ok(document.activeElement === anchor, 'focus is back on the trigger');
});

// Regression: tf-menu and the dialog both listened for keydown on the document,
// so one Escape closed the menu and the dialog (or window) under it.
test('one Escape closes the menu, not the dialog or the window it sits in', () => {
  const modal = document.createElement('tf-modal');
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  const inModal = anchoredMenu(modal);
  pointer(inModal.trigger);
  rows(inModal.menu)[0].focus();
  press(rows(inModal.menu)[0], 'Escape');
  assert.equal(inModal.menu.hasAttribute('open'), false);
  assert.equal(modal.hasAttribute('open'), true, 'the dialog stays');

  const win = document.createElement('tf-window');
  document.body.appendChild(win);
  const inWindow = anchoredMenu(win);
  pointer(inWindow.trigger);
  rows(inWindow.menu)[0].focus();
  press(rows(inWindow.menu)[0], 'Escape');
  assert.equal(inWindow.menu.hasAttribute('open'), false);
  assert.equal(win._closing, undefined, 'the window stays');
});

// Round 22 #4: a window and a dialog opened above it both took one Escape.
test('one Escape closes the dialog above a window, and only the next one the window', () => {
  const win = document.createElement('tf-window');
  document.body.appendChild(win);
  const modal = document.createElement('tf-modal');
  document.body.appendChild(modal);
  modal.setAttribute('open', '');
  press(document.body, 'Escape');
  assert.equal(modal.hasAttribute('open'), false);
  assert.equal(win._closing, undefined, 'the window stays');
  press(document.body, 'Escape');
  assert.equal(win._closing, true);
});

// Round 22 #3: a dialog left open in a hidden tab blocked the palette.
test('the palette opens over a dialog nobody sees, not over a shown one', () => {
  const ua = document.createElement('style');
  ua.textContent = '[hidden] { display: none; }';
  document.head.appendChild(ua);
  try {
    const palette = document.createElement('tf-command-palette');
    const tab = document.createElement('div');
    const modal = document.createElement('tf-modal');
    tab.appendChild(modal);
    document.body.append(palette, tab);
    modal.setAttribute('open', '');
    const chord = () => press(document.body, 'k', { code: 'KeyK', ctrlKey: !MAC, metaKey: MAC });
    chord();
    assert.equal(palette.isOpen, false, 'a shown dialog keeps the palette shut');
    tab.hidden = true;
    chord();
    assert.equal(palette.isOpen, true);
    palette.close({ restoreFocus: false });
  } finally {
    ua.remove();
  }
});

// Regression: after an action menu closed with Escape and left the page, the
// trigger's ArrowDown still opened the removed menu and showed a detached panel.
test('a removed menu no longer opens from its trigger and never shows detached', () => {
  const anchor = document.createElement('button');
  document.body.appendChild(anchor);
  const menu = openActionMenu(anchor, [{ label: 'Rename', run() {} }], 'Note');
  press(rows(menu)[0], 'Escape');
  assert.equal(menu.isConnected, false);
  anchor.focus();
  press(anchor, 'ArrowDown');
  assert.equal(menu.hasAttribute('open'), false);
  // Round 18 #5: given its trigger again while out of the page, it still does not answer it.
  menu.anchor = anchor;
  press(anchor, 'ArrowDown');
  assert.equal(menu.hasAttribute('open'), false);
  assert.doesNotThrow(() => menu.open());
  // A menu opened and anchored before it was ever connected opens once it is.
  const fresh = document.createElement('tf-menu');
  fresh.open();
  assert.doesNotThrow(() => { fresh.anchor = anchor; });
  document.body.appendChild(fresh);
  assert.equal(topLayer.has(fresh.shadowRoot.querySelector('.tf-menu')), true);
});

// Regression: a menu moved during its fade kept the popover attribute, and a
// later opening without an anchor showed nothing (a closed popover is hidden).
test('a menu moved during its fade opens without an anchor as a plain panel', () => {
  const { trigger, menu, box } = anchoredMenu(document.body);
  pointer(trigger);
  menu.close();
  menu.remove();
  document.body.appendChild(menu);
  menu.anchor = null;
  menu.open();
  assert.equal(box.hasAttribute('popover'), false);
});

// Regression: the SDK Table's row actions menu had no anchor (a second click
// left it open, it stayed out of the top layer, ArrowDown on the trigger focused
// nothing), and inside tf-table's shadow root document.activeElement is the
// table, so the arrows and Enter of the open menu did nothing.
test('a Table row actions menu: top layer, second click closes, keyboard inside tf-table', async () => {
  bootstrapSdkRuntime();
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
  store.applySnapshot({ entries: [{ path: [{ kind: 'key', value: 'rows' }], value: [{ id: 'r1', name: 'A' }] }], state_revision: 0, truncated: false });
  const emitted = [];
  const engine = new ComponentRenderer({ store, eventDispatcher: { emit: (e) => emitted.push(e.source_id) }, locale: 'en-US' });
  const action = (id) => ({
    tag: BUTTON_TAG, id,
    fields: [[0, 'secondary'], [1, 'neutral'], [2, { kind: 'literal', value: id }], [5, 'sm'], [6, false], [9, 'default']],
    handlers: [['click', { kind: 'backend', action_id: id, params: {} }]],
    bind: null, a11y: null, visibility: null, test_id: null,
  });
  const column = [[0, 'name'], [1, { kind: 'literal', value: 'Name' }], [2, [{ kind: 'key', value: 'name' }]], [3, { kind: 'auto' }], [4, 'text'], [7, false], [8, false], [9, false]];
  const el = engine.render({
    tag: TABLE_TAG, id: 't',
    fields: [[0, [column]], [1, [{ kind: 'key', value: 'rows' }]], [2, 'id'], [3, 'default'], [4, 'default'], [5, false], [7, 'none'], [9, false], [10, 0], [13, [action('edit'), action('drop')]], [14, []], [15, false], [16, false]],
    handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  });
  document.body.appendChild(el);
  const root = el.querySelector('tf-table').shadowRoot;
  const trigger = root.querySelector('[data-row-actions]');
  const button = trigger.querySelector('button');
  const menu = trigger.parentElement.querySelector('tf-menu');
  const box = menu.shadowRoot.querySelector('.tf-menu');
  pointer(button);
  assert.equal(topLayer.has(box), true);
  pointer(button);
  assert.equal(menu.hasAttribute('open'), false, 'the second click closes the menu');
  button.focus();
  press(button, 'ArrowDown');
  // assert.ok: a failed equal would print the whole happy-dom node graph.
  assert.ok(root.activeElement === rows(menu)[0], 'ArrowDown on the trigger focuses the first item');
  press(rows(menu)[0], 'ArrowDown');
  assert.ok(root.activeElement === rows(menu)[1]);
  press(rows(menu)[1], 'Enter');
  assert.deepEqual(emitted, ['drop']);
});
