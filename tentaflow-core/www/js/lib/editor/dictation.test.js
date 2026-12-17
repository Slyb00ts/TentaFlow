// ===== File: lib/editor/dictation.test.js - dictated text lands once, in spoken order =====
// Core answers utterances in any order (a short one overtakes a long one),
// and a reply may arrive twice. The note must get every utterance exactly
// once and in the order it was spoken (NOTATKI_PLAN C.5). A reply belongs to
// the session that asked, also when a new session numbers its utterances
// from 1 again on the same handle. A command answered after Pause keeps the
// session paused. "Undo sentence" removes only the range it inserted, never
// the same words typed by someone else. A late answer of a session never
// lands in another note the editor shows by then.

import '/js/sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

import { DictationSession } from '/js/lib/editor/dictation.js';
import { buildSchema } from './schema.js';
import { editorCommands } from './commands.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';

const vendor = await import('/js/vendor/editor/editor-vendor.js');

test('finals answered out of order are inserted once, in spoken order', () => {
  const session = new DictationSession({ vendor: null, view: () => null, entry: null, addonId: 'notes', commands: null, t: (key) => key });
  const written = [];
  session.commit = (text) => written.push(text);
  session.seq = 3;

  session.settle(3, 'trzecie');
  session.settle(2, 'drugie');
  assert.deepEqual(written, [], 'nothing goes in before the first utterance');
  session.settle(1, 'pierwsze');
  assert.deepEqual(written, ['pierwsze', 'drugie', 'trzecie']);

  // A repeated answer and an utterance with no text change nothing.
  session.settle(2, 'drugie');
  session.seq = 5;
  session.settle(5, 'piąte');
  session.settle(4, null);
  assert.deepEqual(written, ['pierwsze', 'drugie', 'trzecie', 'piąte']);
  assert.equal(session.pending(), 0);
});

test('a reply answers the session that asked, not a newer one with the same utterance number', async () => {
  const waiting = new Set();
  const sent = [];
  let taskSeq = 0;
  const entry = {
    writable: true,
    handle: 7,
    nextTaskSeq: () => { taskSeq += 1; return taskSeq; },
    request(frame, match) {
      sent.push(frame);
      return new Promise((resolve) => { waiting.add({ match, resolve }); });
    },
  };
  const answer = (frame) => {
    for (const w of [...waiting]) if (w.match(frame)) { waiting.delete(w); w.resolve(frame); }
  };
  const one = ApiBinary.one;
  ApiBinary.one = async () => ({ docRef: 'rec' });
  try {
    const make = () => new DictationSession({ vendor: null, view: () => null, entry, addonId: 'notes', commands: null, t: (key) => key });
    // The stopped session and the new one both wait for their utterance 1.
    const old = make().transcribe(new Uint8Array(4), true);
    const fresh = make().transcribe(new Uint8Array(4), true);
    while (sent.length < 2) await new Promise((resolve) => { setTimeout(resolve, 1); });
    assert.notEqual(sent[0].seq, sent[1].seq);
    answer({ kind: 'transcript', handle: 7, seq: sent[0].seq, final: true, text: 'stare' });
    answer({ kind: 'transcript', handle: 7, seq: sent[1].seq, final: true, text: 'nowe' });
    assert.deepEqual(await Promise.all([old, fresh]), ['stare', 'nowe']);
  } finally {
    ApiBinary.one = one;
  }
});

test('a voice command answered after Pause leaves the session paused', () => {
  const session = new DictationSession({ vendor: null, view: () => null, entry: null, addonId: 'notes', commands: { hardBreak: () => false }, t: (key) => key });
  session.state = 'paused';
  session.runCommand({ state: null }, 'newline');
  assert.equal(session.state, 'paused');
});

const { Y, yPm, model, state, view } = vendor;
const schema = buildSchema(model);

/// An editor on a new Yjs document holding one paragraph of `text`.
function noteEditor(text) {
  const doc = new Y.Doc();
  const body = doc.getXmlFragment('body');
  const para = new Y.XmlElement('paragraph');
  const run = new Y.XmlText();
  run.insert(0, text);
  para.insert(0, [run]);
  body.insert(0, [para]);
  const editor = new view.EditorView(document.createElement('div'), {
    state: state.EditorState.create({ schema, plugins: [yPm.ySyncPlugin(body)] }),
  });
  return { doc, editor };
}

test('a late final of a session started on another note writes nothing into the note shown now', async () => {
  const first = noteEditor('Pierwsza notatka.');
  const second = noteEditor('Druga notatka.');
  let shown = first.editor;
  let session = null;
  try {
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    session = new DictationSession({
      vendor, view: () => shown, entry: { ydoc: first.doc }, addonId: 'notes', commands: editorCommands(vendor, schema), t: (key) => key,
    });
    session.setMarkAt(first.editor.state, first.editor.state.doc.content.size - 1);
    session.seq = 1;
    // The editor switched notes before the answer came back.
    shown = second.editor;
    session.settle(1, 'Spóźnione zdanie.');
    assert.equal(second.editor.state.doc.textContent, 'Druga notatka.');
  } finally {
    session?.dispose();
    first.editor.destroy();
    second.editor.destroy();
  }
});

test('undo sentence removes nothing once the dictated range was edited', async () => {
  const { editor } = noteEditor('Ala ma kota.');
  let session = null;
  try {
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    session = new DictationSession({
      vendor, view: () => editor, entry: null, addonId: 'notes', commands: editorCommands(vendor, schema), t: (key) => key,
    });
    session.setMarkAt(editor.state, editor.state.doc.content.size - 1);
    session.insertText(editor, 'Ala ma kota.');
    assert.equal(editor.state.doc.textContent, 'Ala ma kota. Ala ma kota.');
    // The dictated sentence is changed; the collaborator's identical one stays.
    const end = editor.state.doc.content.size - 1;
    editor.dispatch(editor.state.tr.insertText('psa', end - 5, end - 1));
    assert.equal(session.undoSentence(), false);
    assert.equal(editor.state.doc.textContent, 'Ala ma kota. Ala ma psa.');
  } finally {
    session?.dispose();
    editor.destroy();
  }
});

test('sentences dictated before an existing space stay in spoken order', async () => {
  const { editor } = noteEditor('Test X');
  let session = null;
  try {
    await new Promise((resolve) => { setTimeout(resolve, 20); });
    session = new DictationSession({
      vendor, view: () => editor, entry: null, addonId: 'notes', commands: editorCommands(vendor, schema), t: (key) => key,
    });
    session.setMarkAt(editor.state, 5);
    session.insertText(editor, 'Ala.');
    session.insertText(editor, 'Kot.');
    assert.equal(editor.state.doc.textContent, 'Test Ala. Kot. X');
    assert.equal(session.undoSentence(), true);
    assert.equal(session.undoSentence(), true);
    assert.equal(editor.state.doc.textContent, 'Test X');
  } finally {
    session?.dispose();
    editor.destroy();
  }
});
