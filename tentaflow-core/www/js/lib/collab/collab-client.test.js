// ===== File: lib/collab/collab-client.test.js - collab client: Part reassembly, Resync, Join after reconnect =====
// Runs the real CollabClient + DocStore over real Yjs (the vendor bundle) with a
// fake transport. The codec is a stand-in for the wasm one (golden vectors pin
// the wire bytes); what is checked here is the client's behaviour: frames of a
// Part message reach the session once and whole (a loss that keeps coming
// back ends in a closed handle, not endless rejoins), a Resync re-sends exactly
// the unsaved local updates, and after a reconnect the new handle joins with
// every earlier client id whose updates are unsaved, so they are accepted.

import test from 'node:test';
import assert from 'node:assert/strict';

import { CollabClient } from './collab-client.js';
import { DocStore } from './doc-store.js';
import { RICHDOC_SCHEMA_VERSION } from '/js/generated/richdoc-schema.js';

const { Y, awareness: awarenessLib } = await import('/js/vendor/editor/editor-vendor.js');

// JSON with byte strings: enough to carry frames through Part splitting.
const codec = {
  bytes(frame) {
    const json = JSON.stringify(frame, (_k, v) => (v instanceof Uint8Array ? { $u8: Array.from(v) } : v));
    return new TextEncoder().encode(json);
  },
  decode(bytes) {
    return JSON.parse(new TextDecoder().decode(bytes), (_k, v) => (v && v.$u8 ? Uint8Array.from(v.$u8) : v));
  },
  encode(frame) {
    return [codec.bytes(frame)];
  },
};

function fakeTransport() {
  const t = {
    open: true,
    sent: [],
    frameCb: null,
    lifeCb: null,
    isOpen: () => t.open,
    send: (body) => t.sent.push(codec.decode(body)),
    onFrame: (cb) => { t.frameCb = cb; return () => {}; },
    onLifecycle: (cb) => { t.lifeCb = cb; return () => {}; },
    deliver: (frame) => t.frameCb(codec.bytes(frame)),
    // Presence and the version query ride beside the sync; these tests check the sync.
    take: () => t.sent.splice(0).filter((f) => f.kind !== 'presence' && f.kind !== 'list_versions'),
  };
  return t;
}

function setup() {
  const transport = fakeTransport();
  const client = new CollabClient({ codec, transport });
  const store = new DocStore({ client, Y, awarenessLib });
  return { transport, client, store };
}

function coreDoc() {
  const core = new Y.Doc();
  core.clientID = 1;
  core.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
  core.getText('title').insert(0, 'Note');
  return core;
}

const hello = (core, handle, clientId, withState = true) => ({
  kind: 'hello',
  handle,
  docId: 'n1',
  access: 'write',
  clientId,
  epoch: 0,
  stateVector: Y.encodeStateVector(core),
  ...(withState ? { state: Y.encodeStateAsUpdate(core) } : {}),
});

// A Hello too large for the state, then Core's answer to the Join it
// started (`sync`): only after that answer does the tab resend its edits.
function greetWithoutState(transport, core, handle, clientId) {
  transport.deliver(hello(core, handle, clientId, false));
  const [join, ...rest] = transport.take();
  assert.deepEqual(rest, [], 'nothing but the Join before Core answered it');
  const data = Y.encodeStateAsUpdate(core, join.stateVector);
  transport.deliver({ kind: 'remote_update', handle, epoch: 0, data, sync: true });
  return [join, ...transport.take()];
}

const insertedClients = (update) => new Set(Y.decodeUpdate(update).structs.map((s) => s.id.client));

test('Part frames are reassembled into one frame; a broken message resyncs claimed handles', () => {
  const { transport, client, store } = setup();
  const core = coreDoc();
  core.getText('title').insert(4, ' with a body long enough to need several parts'.repeat(20));
  const whole = codec.bytes(hello(core, 9, 101));
  const size = Math.ceil(whole.length / 3);
  const parts = [0, 1, 2].map((index) => ({
    kind: 'part', msg: 5, index, total: 3, data: whole.slice(index * size, (index + 1) * size),
  }));
  // Delivered before the editor claims the handle: buffered, then replayed.
  for (const p of parts) transport.deliver(p);
  const entry = store.acquire('notes', 'n1', 9);
  const sent = transport.take();
  assert.deepEqual(sent.map((f) => f.kind), ['join'], 'opening sends the Join and no update');
  assert.equal(entry.ydoc.getText('title').toString(), core.getText('title').toString());
  assert.equal(entry.ready, true);

  // A piece out of order loses the frame: the session joins again.
  transport.deliver({ ...parts[0], msg: 6 });
  transport.deliver({ ...parts[2], msg: 6 });
  assert.deepEqual(transport.take().map((f) => [f.kind, f.handle]), [['join', 9]]);
  assert.equal(client.partial, null);
  // A message whose first part never came is lost too.
  transport.deliver({ ...parts[1], msg: 7 });
  assert.deepEqual(transport.take().map((f) => f.kind), ['join']);
  // So is one whose tail was dropped: the next frame is not its part. The
  // loss came back a third time with no update between: the session stops
  // joining and gives the handle up instead of looping.
  transport.deliver({ ...parts[0], msg: 8 });
  transport.deliver({ kind: 'saved', handle: 9, uptoSeq: 0 });
  assert.deepEqual(transport.take().map((f) => f.kind), ['leave']);
  assert.equal(client.partial, null);
  assert.equal(entry.status, 'closed');
  assert.equal(entry.handle, null);
  store.drop(entry);
});

test('a batch with a piece missing is dropped whole; a source batch must match its hash', async () => {
  const { transport, store } = setup();
  const core = coreDoc();
  const entry = store.acquire('notes', 'n1', 4);
  transport.deliver(hello(core, 4, 101));
  transport.take();
  const before = entry.ydoc.getText('title').toString();
  const pieces = ['A', 'B', 'C'].map((t, i) => {
    core.getText('title').insert(4 + i, t);
    return Y.encodeStateAsUpdate(core, Y.encodeStateVector(entry.ydoc));
  });
  // left=3, 1, 0 of four pieces: the second was lost. Nothing is applied and
  // the session joins again; the batch's last piece is not taken for a new
  // batch and does not end the run of losses.
  const take = () => transport.take().map((f) => f.kind);
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[0], batch: 3, left: 3, total: 4 });
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[1], batch: 3, left: 1, total: 4 });
  assert.deepEqual(take(), ['join']);
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[2], batch: 3, left: 0, total: 4 });
  assert.equal(entry.ydoc.getText('title').toString(), before);
  assert.deepEqual(take(), []);
  assert.equal(entry.lostRejoins, 1);
  // The first piece was lost: the rest is no batch of its own either.
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[1], batch: 8, left: 1, total: 3 });
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[2], batch: 8, left: 0, total: 3 });
  assert.equal(entry.ydoc.getText('title').toString(), before);
  assert.deepEqual(take(), ['join']);
  assert.equal(entry.lostRejoins, 2);
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[0], batch: 4, left: 1, total: 2 });
  assert.equal(entry.lostRejoins, 2);
  transport.deliver({ kind: 'remote_update', epoch: 0, handle: 4, data: pieces[2], batch: 4, left: 0, total: 2 });
  assert.equal(entry.ydoc.getText('title').toString(), core.getText('title').toString());
  assert.equal(entry.lostRejoins, 0);

  const text = 'first|middle|last';
  const sha256 = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text)));
  const read = () => entry.request({ kind: 'get_source' }, (f) => f.kind === 'source' || f.kind === 'resync');
  // The middle piece is missing: the request hears `resync`, not a text.
  let reply = read();
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'first|', sha256, batch: 5, left: 2, total: 3 });
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'last', sha256, batch: 5, left: 0, total: 3 });
  assert.equal((await reply).kind, 'resync');
  // Pieces that count down but do not make the hashed text: `resync` too.
  reply = read();
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'first|', sha256, batch: 6, left: 1, total: 2 });
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'last', sha256, batch: 6, left: 0, total: 2 });
  assert.equal((await reply).kind, 'resync');
  reply = read();
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'first|', sha256, batch: 7, left: 2, total: 3 });
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'middle|', sha256, batch: 7, left: 1, total: 3 });
  transport.deliver({ kind: 'source', epoch: 0, handle: 4, text: 'last', sha256, batch: 7, left: 0, total: 3 });
  const whole = await reply;
  assert.equal(whole.kind, 'source');
  assert.equal(whole.text, text);
  store.drop(entry);
});

test('Resync re-sends the unsaved local updates and nothing that was saved', () => {
  const { transport, store } = setup();
  const core = coreDoc();
  const entry = store.acquire('notes', 'n1', 7);
  transport.deliver(hello(core, 7, 101));
  transport.take();

  const title = entry.ydoc.getText('title');
  title.insert(4, ' A');
  const [first] = transport.take();
  assert.equal(first.kind, 'update');
  assert.equal(first.seq, 1);
  Y.applyUpdate(core, first.data);
  transport.deliver({ kind: 'saved', handle: 7, uptoSeq: 1 });
  assert.equal(entry.status, 'saved');

  title.insert(6, ' B');
  const [second] = transport.take();
  assert.equal(second.seq, 2);
  assert.equal(entry.status, 'saving');

  transport.deliver({ kind: 'resync', handle: 7 });
  const sent = transport.take();
  assert.deepEqual(sent.map((f) => f.kind), ['join', 'update']);
  assert.equal(sent[0].schema, RICHDOC_SCHEMA_VERSION);
  assert.equal(sent[0].priorClientId, undefined);
  assert.equal(sent[1].seq, 2);
  assert.deepEqual([...insertedClients(sent[1].data)], [101]);
  Y.applyUpdate(core, sent[1].data);
  assert.equal(core.getText('title').toString(), 'Note A B');
  store.drop(entry);
});

test('after a reconnect the new handle joins with prior_client_id and re-sends offline edits', () => {
  const { transport, store } = setup();
  const core = coreDoc();
  const entry = store.acquire('notes', 'n1', 7);
  transport.deliver(hello(core, 7, 101));
  transport.take();

  const title = entry.ydoc.getText('title');
  title.insert(4, ' X');
  const [sentX] = transport.take();
  Y.applyUpdate(core, sentX.data); // reached the room, never confirmed

  transport.open = false;
  transport.lifeCb('closed');
  assert.equal(entry.status, 'offline');
  title.insert(6, ' Y');
  assert.deepEqual(transport.take(), [], 'nothing is sent while offline');

  transport.open = true;
  transport.lifeCb('open');
  // The addon reopened the note on the new connection: a new handle and id.
  assert.equal(store.acquire('notes', 'n1', 8), entry);
  store.release(entry);
  const sent = greetWithoutState(transport, core, 8, 202);
  assert.deepEqual(sent.map((f) => f.kind), ['join', 'update']);
  assert.equal(sent[0].handle, 8);
  assert.equal(sent[0].priorClientId, 101);
  assert.equal(sent[1].handle, 8);
  assert.deepEqual([...insertedClients(sent[1].data)], [101]);
  Y.applyUpdate(core, sent[1].data);
  assert.equal(core.getText('title').toString(), 'Note X Y');

  // New edits go out under the id Core issued for the new handle.
  assert.equal(entry.ydoc.clientID, 202);
  title.insert(0, '!');
  const [next] = transport.take();
  assert.deepEqual([...insertedClients(next.data)], [202]);
  assert.ok(next.seq > sent[1].seq);

  // The connection drops again before any `Saved`: the third handle must
  // name both earlier ids, or Core refuses the structs of 101.
  transport.open = false;
  transport.lifeCb('closed');
  transport.open = true;
  transport.lifeCb('open');
  store.acquire('notes', 'n1', 9);
  store.release(entry);
  const third = greetWithoutState(transport, core, 9, 303);
  assert.deepEqual(third.map((f) => f.kind), ['join', 'update']);
  assert.equal(third[0].priorClientId, 202);
  assert.deepEqual(third[0].priorClientIds, [101]);
  assert.deepEqual([...insertedClients(third[1].data)].sort(), [101, 202]);

  transport.deliver({ kind: 'saved', handle: 9, uptoSeq: third[1].seq });
  assert.equal(entry.status, 'saved');
  title.insert(0, '?');
  transport.take();
  transport.deliver({ kind: 'resync', handle: 9 });
  const [rejoin] = transport.take();
  assert.equal(rejoin.priorClientId, undefined, 'saved ids are not named again');
  store.drop(entry);
});

test('a rejoin with Read access sets the unsaved edits aside and shows Core\'s document', () => {
  const { transport, store } = setup();
  const core = coreDoc();
  const entry = store.acquire('notes', 'n1', 7);
  transport.deliver(hello(core, 7, 101));
  transport.take();

  transport.open = false;
  transport.lifeCb('closed');
  entry.ydoc.getText('title').insert(4, ' offline');
  assert.equal(entry.pending.length, 1);

  transport.open = true;
  transport.lifeCb('open');
  store.acquire('notes', 'n1', 8);
  store.release(entry);
  transport.deliver({ ...hello(core, 8, 202), access: 'read' });
  const sent = transport.take();
  assert.deepEqual(sent.map((f) => f.kind), ['join'], 'nothing the handle cannot write goes out');
  assert.equal(entry.status, 'sync_refused');
  assert.equal(entry.editable, false);
  assert.equal(entry.ydoc.getText('title').toString(), 'Note', 'the view shows Core\'s document');
  assert.equal(entry.syncRefused.getText('title').toString(), 'Note offline', 'the user\'s text is kept');
  assert.equal(store.hasUnsaved(), true);

  // Write access comes back: editing stays off until the user decided, so
  // a later refusal can never replace the kept version.
  const kept = entry.syncRefused;
  transport.deliver({ kind: 'resync', handle: 8 });
  store.acquire('notes', 'n1', 9);
  store.release(entry);
  transport.deliver(hello(core, 9, 303));
  transport.take();
  assert.equal(entry.editable, false);
  assert.equal(entry.syncRefused, kept);

  entry.discardShelved();
  assert.equal(entry.status, 'saved');
  assert.equal(entry.editable, true);
  assert.equal(store.hasUnsaved(), false);

  // Source text cannot be written through a Read handle either: it is kept
  // as refused, for copy or discard.
  entry.editSourceDraft('# Note\n\nmine\n', new Uint8Array(32), '# Note\n');
  store.acquire('notes', 'n1', 10);
  store.release(entry);
  transport.deliver({ ...hello(core, 10, 404), access: 'read' });
  assert.equal(entry.sourceDraft.state, 'refused');
  assert.equal(entry.sourceDraft.outcome, 'read_only');
  entry.discardSourceDraft();
  assert.equal(store.hasUnsaved(), false);
  store.drop(entry);
});

test('more drops before Saved than one Join can name set the edits aside instead of resending them forever', () => {
  const { transport, store } = setup();
  const core = coreDoc();
  const entry = store.acquire('notes', 'n1', 1);
  transport.deliver(hello(core, 1, 100));
  transport.take();
  for (let i = 2; i <= 5; i += 1) {
    transport.open = false;
    transport.lifeCb('closed');
    entry.ydoc.getText('title').insert(0, String(i));
    transport.open = true;
    transport.lifeCb('open');
    store.acquire('notes', 'n1', i);
    store.release(entry);
    if (i < 5) {
      const sent = greetWithoutState(transport, core, i, i * 100);
      assert.deepEqual(sent.map((f) => f.kind), ['join', 'update']);
    } else {
      transport.deliver(hello(core, i, i * 100, false));
      const sent = transport.take();
      // 100..400 hold unsaved structures: one Join names at most three.
      assert.deepEqual(sent.map((f) => f.kind), ['join'], 'nothing Core would refuse goes out');
      assert.equal(sent[0].priorClientId, undefined);
    }
  }
  assert.equal(entry.status, 'sync_refused');
  assert.equal(entry.refusedReason, 'reconnects');
  assert.equal(entry.editable, false);
  assert.ok(entry.syncRefused.getText('title').toString().startsWith('5432'));
  entry.discardShelved();
  // Editing comes back once Core's answer to the Join reached the new
  // document; another update before it does not count.
  assert.equal(entry.editable, false);
  transport.deliver({ kind: 'remote_update', handle: 5, epoch: 0, data: Y.encodeStateAsUpdate(core), sync: false });
  assert.equal(entry.editable, false);
  transport.deliver({ kind: 'remote_update', handle: 5, epoch: 0, data: Y.encodeStateAsUpdate(core), sync: true });
  assert.equal(entry.editable, true);
  store.drop(entry);
});

test('a change of the signed-in user drops every document of the previous one; nothing of it is sent later', () => {
  const { transport, store } = setup();
  const core = coreDoc();
  const entry = store.acquire('notes', 'n1', 7);
  transport.deliver(hello(core, 7, 101));
  transport.take();
  transport.open = false;
  transport.lifeCb('closed');
  entry.ydoc.getText('title').insert(4, ' private');
  assert.equal(store.hasUnsaved(), true);

  store.endSession();
  assert.equal(store.entries.size, 0);
  assert.equal(store.hasUnsaved(), false);
  assert.equal(entry.syncRefused, null);
  // The editor of the old session lets go of it afterwards.
  store.release(entry);
  transport.open = true;
  transport.lifeCb('open');
  const next = store.acquire('notes', 'n1', 8);
  assert.notEqual(next, entry, 'the next user starts from Core');
  transport.deliver(hello(core, 8, 202));
  assert.deepEqual(transport.take().map((f) => f.kind), ['join'], 'no update of the previous user');
  assert.equal(next.ydoc.getText('title').toString(), 'Note');
  store.drop(next);
});
