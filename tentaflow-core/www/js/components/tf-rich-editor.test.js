// ===== File: components/tf-rich-editor.test.js - addon slots of the editor live outside ProseMirror =====
// The addon fills `aside_slot` and `meta_slot` through the slot manager, in
// the editor's light DOM next to two ProseMirror views. A slot host inside a
// view (or inside a host the editor empties on a note switch) would lose the
// addon's fragment on the next remote edit or note change, with no error.
// A cursor refresh y-prosemirror queued just before the body view was torn
// down (language switch, note switch) reaches no destroyed view.

import '/js/sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

import { StateStore } from '/js/sdk-runtime/state-store.js';
import { ComponentRenderer, _clearComponentRendererRegistry } from '/js/sdk-runtime/component-renderer.js';
import { registerLayoutContainersRenderers, BOX_TAG } from '/js/sdk-runtime/layout-containers-renderers.js';
import { SlotManager } from '/js/sdk-runtime/slot-manager.js';
import { DocEntry, DocStore, loadEditorVendor } from '/js/lib/collab/doc-store.js';
import './tf-rich-editor.js';

// The slot manager finds slot hosts the way the panel does, by observing.
globalThis.MutationObserver ??= window.MutationObserver;
// The toolbar's tf-menu adopts the shared stylesheet into its shadow root.
globalThis.Document ??= window.Document;
// There is no server under Node: the stylesheet it fetches is an empty one.
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, init) => (String(url).startsWith('/css/')
  ? Promise.resolve(new Response('', { headers: { 'Content-Type': 'text/css' } }))
  : hostFetch(url, init));

const vendor = await import('/js/vendor/editor/editor-vendor.js');
const { Y, awareness: awarenessLib } = vendor;

const box = (id) => ({ tag: BOX_TAG, id, fields: [], handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
const settle = () => new Promise((resolve) => { setTimeout(resolve, 0); });

test('a title replacement reaches the other writer without splitting an emoji', async (t) => {
  const el = document.createElement('tf-rich-editor');
  document.body.append(el);
  const ydoc = new Y.Doc();
  const remote = new Y.Doc();
  const awareness = new awarenessLib.Awareness(ydoc);
  t.after(() => {
    el.remove();
    awareness.destroy();
    remote.destroy();
    ydoc.destroy();
  });
  const title = remote.getText('title');
  title.insert(0, 'Plan 😀');
  Y.applyUpdate(ydoc, Y.encodeStateAsUpdate(remote));
  el.vendor = vendor;
  el.entry = { ydoc, presence: { awareness }, editable: true, writable: true, flush() {} };
  el.mount();
  const view = el.titleView;
  view.dispatch(view.state.tr.insertText('😄', 5, 7));
  Y.applyUpdate(remote, Y.encodeStateAsUpdate(ydoc, Y.encodeStateVector(remote)));
  assert.equal(title.toString(), 'Plan 😄');
});

test('slot fragments survive remote edits and a note switch', async (t) => {
  _clearComponentRendererRegistry();
  registerLayoutContainersRenderers();
  document.body.innerHTML = '';
  const store = new StateStore({ addon_id: 'notes', panel_id: 'p', panel_epoch: 1n });
  const engine = new ComponentRenderer({ store, eventDispatcher: { emit() {} }, locale: 'en-US' });
  const slots = new SlotManager({ store, componentRenderer: engine });
  t.after(() => slots.destroy());
  slots.observe(document.body);

  const el = document.createElement('tf-rich-editor');
  el.setSlots({ aside: 'pin', meta: 'meta' });
  document.body.append(el);
  await settle();
  slots.handleSlotContent({ slot_id: 'pin', fragment: box('pin-root'), state_overlay: null });
  slots.handleSlotContent({ slot_id: 'meta', fragment: box('meta-root'), state_overlay: null });
  const pin = el.querySelector('[data-slot-id="pin"]').firstChild;
  const meta = el.querySelector('[data-slot-id="meta"]').firstChild;
  assert.ok(pin && meta, 'both slots are filled');

  // The editor mounts on a joined room document, as the doc store hands it.
  const ydoc = new Y.Doc();
  const awareness = new awarenessLib.Awareness(ydoc);
  // Its outdated-state timer would keep the process alive after a failure.
  t.after(() => awareness.destroy());
  el.vendor = vendor;
  el.entry = { ydoc, presence: { awareness }, editable: true, writable: true, flush() {} };
  el.mount();
  const remote = new Y.Doc();
  Y.applyUpdate(remote, Y.encodeStateAsUpdate(ydoc));
  remote.getText('title').insert(0, 'Plan');
  const para = new Y.XmlElement('paragraph');
  para.insert(0, [new Y.XmlText('remote text')]);
  remote.getXmlFragment('body').insert(0, [para]);
  Y.applyUpdate(ydoc, Y.encodeStateAsUpdate(remote, Y.encodeStateVector(ydoc)));
  await settle();
  assert.equal(el.view.dom.textContent, 'remote text');
  assert.equal(el.titleView.dom.textContent, 'Plan');

  for (const node of [pin, meta]) {
    assert.ok(node.isConnected, 'slot content stays in the document');
    assert.equal(node.closest('.ProseMirror'), null, 'slot content is outside every view');
  }
  let editing = false;
  el.configure({ onFocus: (value) => { editing = value; } });
  el.view.dom.focus();
  assert.ok(editing);
  el.destroyViews();
  assert.equal(editing, false, 'a removed pane must not keep the phone keyboard toolbar active');
  assert.ok(pin.isConnected && meta.isConnected, 'a note switch keeps the slot content');
  assert.ok(slots.hasSlot('pin') && slots.hasSlot('meta'));
});

test('a presence change right before teardown reaches no destroyed view', async (t) => {
  document.body.innerHTML = '';
  const el = document.createElement('tf-rich-editor');
  document.body.append(el);
  await settle();
  const ydoc = new Y.Doc();
  const awareness = new awarenessLib.Awareness(ydoc);
  t.after(() => awareness.destroy());
  el.vendor = vendor;
  el.entry = { ydoc, presence: { awareness }, editable: true, writable: true, flush() {} };
  el.mount();
  await settle();
  const errors = [];
  const onError = (e) => errors.push(e);
  process.on('uncaughtException', onError);
  t.after(() => process.off('uncaughtException', onError));
  // The cursor plugin defers its refresh to a timeout; the views go first.
  awareness.setLocalStateField('user', { name: 'B' });
  el.destroyViews();
  await settle();
  await settle();
  assert.deepEqual(errors.map((e) => e.message), []);
});

test('a document ready during import cannot resurrect an editor detached or cancelled by its status', async (t) => {
  const el = document.createElement('tf-rich-editor');
  document.body.append(el);
  const entry = new DocEntry(new DocStore({ Y, awarenessLib }), 'key', 'notes', 'a');
  t.after(() => {
    el.remove();
    entry.destroy();
  });
  el.showView({ doc: 'a', entry, pendingTitle: 'Opening' });
  const remote = new Y.Doc();
  remote.getText('title').insert(0, 'Loaded');
  entry.ensurePresence();
  entry.remoteUpdate({ data: Y.encodeStateAsUpdate(remote), sync: true });
  assert.equal(entry.pending.length, 0);
  el.remove();
  await loadEditorVendor();
  assert.equal(entry.listeners.size, 0);
  assert.equal(el.view, null);
  document.body.append(el);
  await settle();
  assert.equal(el.titleView.dom.textContent, 'Loaded');
  el.configure({ onStatus: () => el.showView(null) });
  entry.notify();
  assert.equal(entry.listeners.size, 0);
  assert.equal(el.view, null);
  assert.equal(el.titleHost.textContent, '');
});

test('a late source read cannot restore a hidden draft or put its controls on the next document', async (t) => {
  const el = document.createElement('tf-rich-editor');
  document.body.append(el);
  el.vendor = await loadEditorVendor();
  el.configure({ onMode: () => assert.fail('the new document must keep its mode') });
  const store = new DocStore({ Y, awarenessLib });
  const entry = new DocEntry(store, 'key', 'notes', 'a');
  t.after(() => {
    el.remove();
    entry.destroy();
  });
  entry.access = 'write';
  entry.sourceDraft = { text: 'unsaved', base: new Uint8Array(32), state: 'refused', outcome: 'stale' };
  for (const kind of ['resync', 'source']) {
    let reply;
    entry.request = () => new Promise(resolve => { reply = resolve; });
    el.showView({ doc: 'a', entry, phase: 'live' });
    el.noticeHost.querySelector('tf-button').click();
    el.showView({ doc: 'b', entry: null, phase: 'loading' });
    reply({ kind, text: 'changed', sha256: new Uint8Array(32).fill(1) });
    await settle();
    assert.equal(el.notice, 'rich_editor_loading');
    assert.equal(entry.sourceDraft.state, 'refused');
  }
});

test('late title and file events cannot edit a closed document or its successor', async (t) => {
  const el = document.createElement('tf-rich-editor');
  document.body.append(el);
  await settle();
  el.vendor = vendor;
  t.after(() => el.remove());
  const open = (doc) => {
    const ydoc = new Y.Doc();
    const awareness = new awarenessLib.Awareness(ydoc);
    t.after(() => awareness.destroy());
    el.docView = { doc };
    el.entry = { ydoc, presence: { awareness }, editable: true, writable: true, flush() {} };
    el.mount();
  };
  open('a');
  const previous = el.toolbar.buttons.image;
  previous.open();
  const oldTitle = el.titleView;
  const late = oldTitle.state.tr.insertText('late');
  el.unbind();
  open('b');
  oldTitle.dispatch(late);
  assert.equal(el.titleView.dom.textContent, '');
  const inserted = [];
  el.toolbar.images.insertFiles = (_view, files) => inserted.push(...files);
  const choose = (picker, name) => picker.dispatchEvent(new window.CustomEvent('change', { detail: { files: [name] } }));
  choose(previous, 'for-a');
  choose(el.toolbar.buttons.image, 'for-b');
  assert.deepEqual(inserted, ['for-b']);
  const settled = el.toolbar.buttons.image;
  settled.open();
  settled.querySelector('input').dispatchEvent(new window.Event('cancel'));
  el.unbind();
  open('c');
  assert.ok(el.toolbar.buttons.image === settled, 'a completed picker survives a switch');
});

// Regression (round 18 #2): a row menu closed with Escape and reopened from its
// handle with ArrowDown opened without the row it acts on, so Enter on an item
// did nothing. The handle's own activation opens the menu again.
// An editor holding a header row and one body row, with the caret in that
// row so its handles are drawn.
async function tableEditor(t) {
  // The handles tell a table node by its DOM class, which the harness does not export.
  globalThis.HTMLTableElement ??= window.HTMLTableElement;
  document.body.innerHTML = '';
  const ydoc = new Y.Doc();
  const awareness = new awarenessLib.Awareness(ydoc);
  t.after(() => awareness.destroy());
  const cell = (tag, text) => {
    const node = new Y.XmlElement(tag);
    const para = new Y.XmlElement('paragraph');
    para.insert(0, [new Y.XmlText(text)]);
    node.insert(0, [para]);
    return node;
  };
  const row = (tag, texts) => {
    const node = new Y.XmlElement('table_row');
    node.insert(0, texts.map((text) => cell(tag, text)));
    return node;
  };
  const table = new Y.XmlElement('table');
  table.insert(0, [row('table_header', ['H']), row('table_cell', ['a'])]);
  ydoc.getXmlFragment('body').insert(0, [table]);

  const el = document.createElement('tf-rich-editor');
  document.body.append(el);
  el.vendor = vendor;
  el.entry = { ydoc, presence: { awareness }, editable: true, writable: true, flush() {} };
  el.mount();
  t.after(() => el.destroyViews());
  let inCell = 0;
  el.view.state.doc.descendants((node, pos) => {
    if (!inCell && node.isTextblock && node.textContent === 'a') inCell = pos + 1;
  });
  el.view.dispatch(el.view.state.tr.setSelection(vendor.state.TextSelection.create(el.view.state.doc, inCell)));
  await new Promise((resolve) => { setTimeout(resolve, 50); });
  return el;
}

const keyDown = (target, name) => target.dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, composed: true }));

test('a table handle menu reopened from the keyboard still acts on its row', async (t) => {
  const el = await tableEditor(t);
  const handle = el.querySelectorAll('.tf-table-handles__bar[data-kind="row"]')[1];
  const control = handle.querySelector('button');
  const menu = el.querySelector('.tf-table-handles__menu');
  control.dispatchEvent(new window.PointerEvent('pointerdown', { bubbles: true, composed: true, button: 0 }));
  control.click();
  assert.equal(menu.hasAttribute('open'), true);
  keyDown(control, 'Escape');
  assert.equal(menu.hasAttribute('open'), false);
  control.focus();
  keyDown(control, 'ArrowDown');
  assert.equal(menu.hasAttribute('open'), true);
  const focused = document.activeElement;
  keyDown(focused, 'Enter');
  assert.equal(el.view.dom.querySelectorAll('tr').length, 3, 'the item acted on the row');
});

test('an open table menu cannot delete a row inserted by another writer at the same index', async (t) => {
  const el = await tableEditor(t);
  const control = el.querySelectorAll('.tf-table-handles__bar[data-kind="row"]')[1].querySelector('button');
  const menu = el.querySelector('.tf-table-handles__menu');
  control.click();
  assert.ok(menu.hasAttribute('open'));
  const peer = new Y.Doc();
  t.after(() => peer.destroy());
  Y.applyUpdate(peer, Y.encodeStateAsUpdate(el.entry.ydoc));
  const body = peer.getXmlFragment('body');
  const table = body.get(0);
  body.insert(0, [new Y.XmlElement('paragraph')]);
  Y.applyUpdate(el.entry.ydoc, Y.encodeStateAsUpdate(peer));
  assert.ok(menu.hasAttribute('open'), 'an unrelated edit keeps the table menu open');
  const row = table.get(1).clone();
  table.insert(1, [row]);
  row.get(0).get(0).get(0).insert(0, 'peer ');
  Y.applyUpdate(el.entry.ydoc, Y.encodeStateAsUpdate(peer));
  const rows = () => [...el.view.dom.querySelectorAll('tr')].map((tr) => tr.textContent);
  assert.deepEqual(rows(), ['H', 'peer a', 'a']);
  menu.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'row-delete' } }));
  assert.deepEqual(rows(), ['H', 'peer a', 'a']);
  assert.ok(!menu.hasAttribute('open'));
});

test('a table menu cannot apply a stale command to the cell after a remote deletion', async (t) => {
  const el = await tableEditor(t);
  const peer = new Y.Doc();
  t.after(() => peer.destroy());
  Y.applyUpdate(peer, Y.encodeStateAsUpdate(el.entry.ydoc));
  const body = peer.getXmlFragment('body');
  const table = body.get(0);
  const row = table.get(1).clone();
  table.insert(2, [row]);
  row.get(0).get(0).get(0).insert(0, 'next ');
  Y.applyUpdate(el.entry.ydoc, Y.encodeStateAsUpdate(peer));
  el.toolbar.buttons.table.click();
  const menu = el.toolbar.menus.find((item) => item.hasAttribute('open'));
  assert.ok(menu?.querySelector('[action="row-delete"]'));
  body.insert(0, [new Y.XmlElement('paragraph')]);
  Y.applyUpdate(el.entry.ydoc, Y.encodeStateAsUpdate(peer));
  assert.ok(menu.hasAttribute('open'), 'an unrelated edit keeps the table menu open');
  table.delete(1, 1);
  Y.applyUpdate(el.entry.ydoc, Y.encodeStateAsUpdate(peer));
  menu.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'row-delete' } }));
  assert.deepEqual([...el.view.dom.querySelectorAll('tr')].map(tr => tr.textContent), ['H', 'next a']);
  assert.ok(!menu.hasAttribute('open'));
});

test('a table handle menu opened from the keyboard first takes focus to its items', async (t) => {
  const el = await tableEditor(t);
  const control = el.querySelectorAll('.tf-table-handles__bar[data-kind="row"]')[1].querySelector('button');
  const menu = el.querySelector('.tf-table-handles__menu');
  // Enter: the key, then the button's own activation.
  control.focus();
  keyDown(control, 'Enter');
  control.click();
  assert.equal(menu.hasAttribute('open'), true);
  assert.ok(menu.contains(document.activeElement), 'Enter took focus into the menu');
  keyDown(document.activeElement, 'Escape');
  assert.equal(menu.hasAttribute('open'), false);
  assert.ok(document.activeElement === control);
  // A fresh editor: the arrow is the very first thing done to a handle.
  const fresh = await tableEditor(t);
  const first = fresh.querySelectorAll('.tf-table-handles__bar[data-kind="row"]')[1].querySelector('button');
  const freshMenu = fresh.querySelector('.tf-table-handles__menu');
  first.focus();
  keyDown(first, 'ArrowDown');
  assert.equal(freshMenu.hasAttribute('open'), true, 'ArrowDown opened the menu before any click');
  keyDown(document.activeElement, 'Enter');
  assert.equal(fresh.view.dom.querySelectorAll('tr').length, 3, 'the first item acted on the row');
});

test('a link dialog and its delayed confirmation lose edit access with the editor', async (t) => {
  const el = await tableEditor(t);
  el.refreshEditable();
  el.toolbar.editLink();
  const dialog = el.toolbar.linkDialog;
  dialog.querySelector('tf-input').value = 'https://example.org/';
  const confirm = dialog.querySelector('tf-button[variant="primary"]');
  const before = Y.encodeStateAsUpdate(el.entry.ydoc);
  el.entry.editable = false;
  el.refreshEditable();
  confirm.click();
  assert.deepEqual(Y.encodeStateAsUpdate(el.entry.ydoc), before);
  assert.ok(!dialog.isConnected);
});

test('a prompt cannot start dictation programmatically or after losing edit access', async (t) => {
  const el = await tableEditor(t);
  el.entry.docId = 'record_1';
  el.setAttribute('dictation', '');
  el.options.dictationPrompt = 'record_1';
  el.refreshEditable();
  const button = el.querySelector('.tf-rich-editor__dictation-prompt tf-button');
  assert.ok(button);
  button.click();
  assert.equal(el.dictationState, 'ended');
  assert.ok(!el.dictation);
  el.entry.editable = false;
  el.refreshEditable();
  assert.equal(button.isConnected, false);
  assert.ok(!el.dictation);
});
