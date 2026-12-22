// ===== File: lib/editor/collab-binding.test.js - editor actions bound to exact Yjs items =====
// Real Yjs and y-prosemirror. A paste sends the replaced selection as Yjs
// relative positions inside the text runs and empty blocks it starts and
// ends in (the places Core resolves on the room document), with the state
// vector the editor has seen. "Save in note"
// changes the image it began on, never another image with the same
// address, and nothing once that image is gone. A sync that reaches a
// mounted editor in several pieces is applied as one transaction: the
// editor never sees a quote whose paragraph is still on its way, so it
// never deletes the quote as a local edit (and with it someone else's text).
// The first update Core builds for a legacy note decodes in Yjs as written.
// Leaving an image caption without typing writes nothing over the title a
// collaborator set while it had the focus.

import '/js/sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import { buildSchema } from './schema.js';
import { markdownPastePlugin } from './paste.js';
import { nodeViews } from './node-views.js';
import { CollabClient } from '../collab/collab-client.js';
import { DocStore } from '../collab/doc-store.js';
import { RICHDOC_SCHEMA_VERSION } from '/js/generated/richdoc-schema.js';

const vendor = await import('/js/vendor/editor/editor-vendor.js');
const { Y, yPm, model, state, view } = vendor;
const schema = buildSchema(model);

const el = (name, children) => {
  const element = new Y.XmlElement(name);
  element.insert(0, children);
  return element;
};
const run = (chars) => {
  const text = new Y.XmlText();
  text.insert(0, chars);
  return text;
};
const p = (chars) => el('paragraph', [run(chars)]);

/// An editor bound to `blocks`, with `from`..`to` selected.
async function selected(blocks, from, to, plugins = []) {
  const doc = new Y.Doc();
  const body = doc.getXmlFragment('body');
  body.insert(0, blocks);
  const editor = new view.EditorView(document.createElement('div'), {
    state: state.EditorState.create({ schema, plugins: [yPm.ySyncPlugin(body), ...plugins] }),
  });
  await new Promise((resolve) => { setTimeout(resolve, 20); });
  editor.dispatch(editor.state.tr.setSelection(state.TextSelection.create(editor.state.doc, from, to)));
  return { doc, editor };
}

/// Where an encoded relative position points: [the type's text or element
/// name, index].
function where(doc, encoded) {
  const abs = Y.createAbsolutePositionFromRelativePosition(Y.decodeRelativePosition(encoded), doc);
  return [abs.type instanceof Y.XmlText ? abs.type.toString() : abs.type.nodeName, abs.index];
}

test('a paste sends its selection as positions in the text runs it starts and ends in', async () => {
  const pasted = [];
  const plugin = markdownPastePlugin(vendor, {
    editable: () => true,
    ready: () => true,
    insert: (...args) => pasted.push(args),
  });
  // From after "ab" to after "ij", across a whole paragraph and an empty one.
  const { doc, editor } = await selected(
    [p('abcd'), p('efgh'), el('paragraph', []), p('ijkl')],
    3,
    17,
    [plugin],
  );
  try {
    const event = { clipboardData: { types: ['text/plain'], getData: () => '- pasted' }, preventDefault() {} };
    assert.equal(plugin.props.handlePaste(editor, event), true);
    const [markdown, index, selection] = pasted[0];
    assert.equal(markdown, '- pasted');
    assert.equal(index, 1, 'between the start and the end block');
    assert.deepEqual(where(doc, selection.anchor), ['abcd', 2]);
    assert.deepEqual(where(doc, selection.head), ['ijkl', 2]);
    assert.deepEqual(selection.seen, Y.encodeStateVector(doc));
  } finally {
    editor.destroy();
  }
});

test('saving a web image changes only the image it began on, and nothing once that one is gone', async () => {
  const URL_A = 'https://example.org/a.png';
  const local = new Y.Doc();
  const body = local.getXmlFragment('body');
  const images = [new Y.XmlElement('image'), new Y.XmlElement('image')];
  for (const image of images) image.setAttribute('src', URL_A);
  body.insert(0, images);
  const editor = new view.EditorView(document.createElement('div'), {
    state: state.EditorState.create({ schema, plugins: [yPm.ySyncPlugin(body)] }),
  });
  const views = nodeViews({ t: (key) => key, editable: () => true, media: null, ySync: yPm.ySyncPluginKey });
  const srcs = () => {
    const out = [];
    editor.state.doc.descendants((n) => { if (n.type.name === 'image') out.push(n.attrs.src); });
    return out;
  };
  try {
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    const second = views.image(editor.state.doc.child(1), editor, () => 1);
    const first = views.image(editor.state.doc.child(0), editor, () => 0);
    const secondElement = second.yElement();
    const firstElement = first.yElement();
    assert.equal(secondElement, images[1]);

    second.pointAt(secondElement, URL_A, 'att:f2');
    assert.deepEqual(srcs(), [URL_A, 'att:f2']);
    assert.equal(images[0].getAttribute('src'), URL_A);

    // The first image is deleted (by anyone) while its save runs.
    local.transact(() => body.delete(0, 1));
    first.pointAt(firstElement, URL_A, 'att:f1');
    assert.deepEqual(srcs(), ['att:f2']);
  } finally {
    editor.destroy();
  }
});

test('leaving an image caption without typing keeps the title a collaborator set meanwhile', () => {
  const image = schema.nodes.image.create({ src: 'https://example.com/a.png', title: 'A' });
  const editor = new view.EditorView(document.body.appendChild(document.createElement('div')), {
    state: state.EditorState.create({ doc: schema.nodes.doc.create(null, [image, schema.nodes.paragraph.create()]) }),
  });
  const views = nodeViews({ t: (key) => key, editable: () => true, media: null });
  const imageView = views.image(editor.state.doc.child(0), editor, () => 0);
  document.body.appendChild(imageView.dom);
  try {
    const caption = imageView.dom.querySelector('figcaption');
    caption.focus();
    // The collaborator's title arrives while the caption has the focus.
    editor.dispatch(editor.state.tr.setNodeMarkup(0, null, { ...image.attrs, title: 'B' }));
    imageView.update(editor.state.doc.child(0));
    caption.blur();
    assert.equal(editor.state.doc.child(0).attrs.title, 'B');
  } finally {
    imageView.destroy?.();
    imageView.dom.remove();
    editor.destroy();
  }
});

test('a sync in pieces reaches a mounted editor as one transaction and sends nothing back', async () => {
  const sent = [];
  let deliver = null;
  const transport = {
    isOpen: () => true,
    send: (frame) => sent.push(frame),
    onFrame: (cb) => { deliver = cb; return () => {}; },
    onLifecycle: () => () => {},
  };
  const client = new CollabClient({ codec: { decode: (f) => f, encode: (f) => [f] }, transport });
  const store = new DocStore({ client, Y, awarenessLib: vendor.awareness });

  const core = new Y.Doc();
  core.clientID = 1;
  core.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
  core.getXmlFragment('body').insert(0, [p('start')]);
  const entry = store.acquire('notes', 'n1', 5);
  deliver({
    kind: 'hello', handle: 5, docId: 'n1', access: 'write', clientId: 99, epoch: 0,
    stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
  });
  assert.equal(entry.ready, true);
  const editor = new view.EditorView(document.createElement('div'), {
    state: state.EditorState.create({ schema, plugins: [yPm.ySyncPlugin(entry.ydoc.getXmlFragment('body'))] }),
  });
  await new Promise((resolve) => { setTimeout(resolve, 20); });
  sent.length = 0;
  try {
    // Core cut the difference after a quote struct: its paragraph, written
    // by another client, is in the second piece.
    const before = Y.encodeStateVector(core);
    const quote = new Y.XmlElement('blockquote');
    core.getXmlFragment('body').insert(1, [quote]);
    const first = Y.encodeStateAsUpdate(core, before);
    const other = new Y.Doc();
    other.clientID = 2;
    Y.applyUpdate(other, Y.encodeStateAsUpdate(core));
    const mid = Y.encodeStateVector(other);
    other.getXmlFragment('body').get(1).insert(0, [p('REMOTE')]);
    const second = Y.encodeStateAsUpdate(other, mid);
    Y.applyUpdate(core, second);

    deliver({ kind: 'remote_update', epoch: 0, handle: 5, data: first, batch: 7, left: 1, total: 2 });
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    assert.equal(editor.state.doc.childCount, 1, 'half a batch is not applied');
    deliver({ kind: 'remote_update', epoch: 0, handle: 5, data: second, batch: 7, left: 0, total: 2 });
    await new Promise((resolve) => { setTimeout(resolve, 20); });

    assert.deepEqual(sent.filter((f) => f.kind === 'update'), [], 'the editor changed nothing');
    assert.equal(editor.state.doc.child(1).type.name, 'blockquote');
    assert.equal(editor.state.doc.child(1).textContent, 'REMOTE');
    assert.equal(entry.ydoc.getXmlFragment('body').toString(), core.getXmlFragment('body').toString());
  } finally {
    editor.destroy();
    store.drop(entry);
  }
});

/// A tab of its own on a fake connection: `deliver` hands it Core's frames.
function tab() {
  const sent = [];
  let deliver = null;
  const transport = {
    isOpen: () => true,
    send: (frame) => sent.push(frame),
    onFrame: (cb) => { deliver = cb; return () => {}; },
    onLifecycle: () => () => {},
  };
  const client = new CollabClient({ codec: { decode: (f) => f, encode: (f) => [f] }, transport });
  const store = new DocStore({ client, Y, awarenessLib: vendor.awareness });
  return { sent, store, deliver: (frame) => deliver(frame) };
}

const hello = (handle, clientId, core, epoch = 0) => ({
  kind: 'hello', handle, docId: 'n1', access: 'write', clientId, epoch,
  stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
});

test('a deletion the store refused never comes back to any tab', () => {
  const stored = new Y.Doc();
  stored.clientID = 1;
  stored.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
  stored.getXmlFragment('body').insert(0, [p('Note')]);
  const a = tab();
  const b = tab();
  const c = tab();
  const entryA = a.store.acquire('notes', 'n1', 5);
  const entryB = b.store.acquire('notes', 'n1', 6);
  const entryC = c.store.acquire('notes', 'n1', 7);
  a.deliver(hello(5, 11, stored));
  b.deliver(hello(6, 12, stored));
  c.deliver(hello(7, 13, stored));
  const text = (doc) => doc.getXmlFragment('body').toString();
  try {
    // A deletes the paragraph; the room fans it out before the store
    // refuses A's batch.
    entryA.ydoc.getXmlFragment('body').delete(0, 1);
    const deletion = a.sent.filter((f) => f.kind === 'update').pop().data;
    b.deliver({ kind: 'remote_update', epoch: 0, handle: 6, data: deletion });
    c.deliver({ kind: 'remote_update', epoch: 0, handle: 7, data: deletion });
    assert.equal(entryB.ydoc.getXmlFragment('body').length, 0);

    // B: the Reset cuts a sync batch and a Part message short. Nothing is
    // joined or sent before the Hello, and the old difference coming late
    // is not applied.
    b.deliver({ kind: 'remote_update', epoch: 0, handle: 6, data: deletion, batch: 3, left: 1, total: 2 });
    b.deliver({ kind: 'part', msg: 4, index: 0, total: 2, data: Uint8Array.of(1) });
    b.sent.length = 0;
    a.deliver({ kind: 'reset', handle: 5 });
    b.deliver({ kind: 'reset', handle: 6 });
    b.deliver({ kind: 'resync', handle: 6 });
    b.deliver({ kind: 'remote_update', epoch: 0, handle: 6, data: deletion });
    assert.deepEqual(b.sent, [], 'B sent frames before the Hello');
    a.deliver(hello(5, 11, stored, 1));
    b.deliver(hello(6, 12, stored, 1));
    assert.equal(text(entryA.ydoc), text(stored));
    assert.equal(text(entryB.ydoc), text(stored));
    assert.equal(entryB.status, 'saved');
    assert.equal(b.sent.find((f) => f.kind === 'join').epoch, 1);
    // A difference Core read before the rebuild and sent after the new
    // Hello is not applied to the rebuilt copy.
    b.deliver({ kind: 'remote_update', epoch: 0, handle: 6, data: deletion });
    assert.equal(text(entryB.ydoc), text(stored));
    assert.equal(entryB.status, 'saved');

    // C missed the Reset (offline): the Hello of its next handle names a
    // new generation, so its copy is dropped, not merged.
    entryC.attach(8);
    c.deliver(hello(8, 14, stored, 1));
    assert.equal(text(entryC.ydoc), text(stored));
    assert.equal(c.sent.find((f) => f.kind === 'join' && f.handle === 8).epoch, 1);

    // A's refused edit is set aside, never merged, and stays offered after
    // Core closed the handle (a draft whose first write was refused).
    assert.equal(entryA.refusedReason, 'reset');
    assert.equal(entryA.syncRefused.getXmlFragment('body').length, 0);
    a.deliver({ kind: 'closed', handle: 5, reason: 'not_found' });
    assert.equal(entryA.status, 'sync_refused');
    assert.equal(entryA.editable, false);
  } finally {
    a.store.drop(entryA);
    b.store.drop(entryB);
    c.store.drop(entryC);
  }
});

/// Fails when `update` inserts a (client, clock) pair Core already holds:
/// Core would take it for a duplicate and drop the edit.
function assertFresh(core, update) {
  const held = Y.decodeStateVector(Y.encodeStateVector(core));
  for (const s of Y.decodeUpdate(update).structs) {
    assert.ok(s.id.clock >= (held.get(s.id.client) ?? 0), `(${s.id.client}, ${s.id.clock}) is already in Core`);
  }
}

function noteDoc() {
  const core = new Y.Doc();
  core.clientID = 1;
  core.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
  core.getXmlFragment('body').insert(0, [p('Note')]);
  return core;
}

const clientsOf = (update) => [...new Set(Y.decodeUpdate(update).structs.map((s) => s.id.client))];

test('after a Reset the tab writes only under the new id of the next Hello, ready once Core answered its Join', () => {
  const core = noteDoc();
  const t = tab();
  const entry = t.store.acquire('notes', 'n1', 5);
  t.deliver(hello(5, 11, core));
  const updates = () => t.sent.filter((f) => f.kind === 'update');
  const early = Y.encodeStateAsUpdate(core);
  try {
    entry.ydoc.getXmlFragment('body').insert(1, [p('mine')]);
    const own = updates().pop().data;
    assertFresh(core, own);
    Y.applyUpdate(core, own);
    t.deliver({ kind: 'saved', handle: 5, uptoSeq: entry.seq });
    t.deliver({ kind: 'reset', handle: 5 });
    // The rebuilt note is past the Hello limit: its state follows the Join.
    t.deliver({ ...hello(5, 12, core, 1), state: undefined });
    assert.equal(entry.ydoc.clientID, 12);
    assert.equal(t.sent.filter((f) => f.kind === 'join').pop().epoch, 1);
    // Another tab's deletion comes before the answer: it does not make the
    // copy ready.
    const other = new Y.Doc();
    other.clientID = 2;
    Y.applyUpdate(other, Y.encodeStateAsUpdate(core));
    const seen = Y.encodeStateVector(core);
    other.getXmlFragment('body').delete(0, 1);
    const deletion = Y.encodeStateAsUpdate(other, seen);
    Y.applyUpdate(core, deletion);
    t.deliver({ kind: 'remote_update', epoch: 1, handle: 5, data: deletion, sync: false });
    assert.equal(entry.ready, false);
    assert.equal(entry.editable, false);
    // The answer, the tab's own earlier structs included, in two pieces.
    const rest = Y.encodeStateAsUpdate(core, Y.encodeStateVectorFromUpdate(early));
    t.deliver({ kind: 'remote_update', epoch: 1, handle: 5, data: early, batch: 2, left: 1, total: 2, sync: true });
    assert.equal(entry.ready, false, 'half a batch is not applied');
    t.deliver({ kind: 'remote_update', epoch: 1, handle: 5, data: rest, batch: 2, left: 0, total: 2, sync: true });
    assert.equal(entry.editable, true);
    assert.equal(entry.ydoc.clientID, 12);
    t.sent.length = 0;
    entry.ydoc.getXmlFragment('body').insert(0, [p('po')]);
    const next = updates().pop().data;
    assert.deepEqual(clientsOf(next), [12]);
    assertFresh(core, next);
    Y.applyUpdate(core, next);
    assert.equal(entry.ydoc.getXmlFragment('body').toString(), core.getXmlFragment('body').toString());
  } finally {
    t.store.drop(entry);
  }
});

test('after a note-full refusal the tab writes only under the new id of the next Hello', () => {
  const core = noteDoc();
  const t = tab();
  const entry = t.store.acquire('notes', 'n1', 5);
  t.deliver(hello(5, 11, core));
  const updates = () => t.sent.filter((f) => f.kind === 'update');
  try {
    entry.ydoc.getXmlFragment('body').insert(1, [p('saved')]);
    const own = updates().pop().data;
    Y.applyUpdate(core, own);
    t.deliver({ kind: 'saved', handle: 5, uptoSeq: entry.seq });
    // Core refuses the next one: the note is full.
    entry.ydoc.getXmlFragment('body').insert(2, [p('too much')]);
    t.deliver({ kind: 'refused', handle: 5, seq: entry.seq, error: 'note_full' });
    assert.equal(entry.refusedReason, 'note_full');
    const join = t.sent.filter((f) => f.kind === 'join').pop();
    // Nothing before the Hello with the new id makes the new copy ready,
    // not even Core's whole state.
    t.deliver({ kind: 'remote_update', epoch: 0, handle: 5, data: Y.encodeStateAsUpdate(core, join.stateVector), sync: true });
    assert.equal(entry.ready, false);
    assert.equal(entry.editable, false);
    t.deliver(hello(5, 12, core));
    entry.discardShelved();
    assert.equal(entry.editable, true);
    assert.equal(entry.ydoc.clientID, 12);
    t.sent.length = 0;
    entry.ydoc.getXmlFragment('body').insert(0, [p('after')]);
    const next = updates().pop().data;
    assert.deepEqual(clientsOf(next), [12]);
    assertFresh(core, next);
    Y.applyUpdate(core, next);
    assert.equal(entry.ydoc.getXmlFragment('body').toString(), core.getXmlFragment('body').toString());
  } finally {
    t.store.drop(entry);
  }
});

test('the first update Core builds (a link with a title, maps in key order) reads in Yjs as written', () => {
  const golden = new URL('../../../../../tentaflow-richdoc/tests/golden/link-title.bin', import.meta.url);
  const doc = new Y.Doc();
  Y.applyUpdate(doc, new Uint8Array(readFileSync(golden)));
  assert.equal(doc.getText('title').toString(), 'Link');
  const paragraph = doc.getXmlFragment('body').get(0);
  assert.equal(paragraph.nodeName, 'paragraph');
  assert.deepEqual(paragraph.get(0).toDelta(), [
    { insert: 'strona', attributes: { link: { href: 'https://example.com', title: 'Tytuł' } } },
    { insert: ' i ' },
    { insert: 'bez', attributes: { link: { href: 'https://example.com/b' } } },
  ]);
});

test('a Hello behind a Closed of the same handle greets nothing', () => {
  const t = tab();
  const core = new Y.Doc();
  t.deliver({ kind: 'closed', handle: 9, reason: 'revoked' });
  t.deliver(hello(9, 15, core));
  const entry = t.store.acquire('notes', 'n1', 9);
  try {
    assert.equal(entry.status, 'closed');
    assert.equal(entry.closedReason, 'revoked');
    assert.equal(entry.handle, null);
  } finally {
    t.store.drop(entry);
  }
});
