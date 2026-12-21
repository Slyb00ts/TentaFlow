// ===== File: lib/collab/doc-panel.test.js - documents a panel opens itself (RichEditor.doc_id, SPEC §2.4-§2.6) =====
// The real CollabClient, DocStore and PanelDocs over real Yjs with a fake
// transport and a fake panel host: which documents get a handle (`Open` for
// the collection, `reissue` for the rest), when they are left, how unsaved
// changes of a hidden document survive a reconnect, and how the answers of
// the addon's map are bound to the attempt that asked.

// The DOM first: the logout dialog test loads custom elements.
import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import { CollabClient } from './collab-client.js';
import {
  DocStore, PENDING_EDIT_MAX_BYTES, PENDING_RESUME_BYTES,
} from './doc-store.js';
import { PanelDocs, OPENS_IN_FLIGHT_MAX, REISSUE_BATCH_MAX } from './doc-panel.js';
import { RICHDOC_SCHEMA_VERSION } from '/js/generated/richdoc-schema.js';

const { Y, awareness: awarenessLib } = await import('/js/vendor/editor/editor-vendor.js');
// The logout dialog is a tf-window: it adopts the shared stylesheet.
globalThis.Document ??= window.Document;
const pageFetch = globalThis.fetch;
globalThis.fetch = (url, init) => (String(url).startsWith('/css/')
  ? Promise.resolve(new Response('', { headers: { 'Content-Type': 'text/css' } }))
  : pageFetch(url, init));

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

const tick = () => new Promise((resolve) => { setTimeout(resolve, 0); });

function coreDoc() {
  const core = new Y.Doc();
  core.clientID = 1;
  core.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
  core.getText('title').insert(0, 'Note');
  return core;
}

/// A panel with one doc-mode editor. `collection` maps a document id to its
/// item (`{writable}`), absent = not in the panel's collection.
const open = new Set();
test.afterEach(() => {
  for (const w of open) w.close();
  open.clear();
  // A logout dialog that answered is still fading out.
  document.body.innerHTML = '';
});

async function world({ collection = new Map(), storeGate = null } = {}) {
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
    take: (kind) => {
      const out = t.sent.filter((f) => f.kind !== 'presence' && f.kind !== 'list_versions' && (!kind || f.kind === kind));
      t.sent = t.sent.filter((f) => !out.includes(f) && f.kind !== 'presence' && f.kind !== 'list_versions');
      return out;
    },
  };
  const client = new CollabClient({ codec, transport: t });
  const store = new DocStore({ client, Y, awarenessLib, user: () => 'u1' });
  /// The panel's own session (its epoch, connection and actions), as
  /// each panel of the page has its own in production.
  const makeHost = (epochV) => {
    const host = {
      epochV,
      conn: true,
      nextIntent: 100,
      actions: [],
      sentCbs: new Map(),
      outcomeCbs: new Map(),
      epoch: () => host.epochV,
      connected: () => host.conn,
      sendAction(actionId, params, { onOutcome } = {}) {
        if (!host.conn) return null;
        if (host.encodeFails) {
          // As addon-app: an encoding error is answered at once, not sent.
          host.actions.push({ actionId, params, intent: null, onOutcome });
          onOutcome?.({ status: 'error' });
          return null;
        }
        const intent = host.nextIntent++;
        host.actions.push({ actionId, params, intent, onOutcome });
        for (const cb of host.sentCbs.get(actionId) ?? []) cb({ intent, panelEpoch: host.epochV });
        return intent;
      },
      uiValues: () => ({}),
      onActionSent(actionId, cb) {
        if (!host.sentCbs.has(actionId)) host.sentCbs.set(actionId, new Set());
        host.sentCbs.get(actionId).add(cb);
        return () => host.sentCbs.get(actionId).delete(cb);
      },
      onActionOutcome(intent, cb) {
        host.outcomeCbs.set(intent, cb);
        return () => host.outcomeCbs.delete(intent);
      },
      // The ack of `call`: its own onOutcome, then the subscribers.
      ack(call, outcome) {
        call.onOutcome?.(outcome);
        host.outcomeCbs.get(call.intent)?.(outcome);
      },
    };
    return host;
  };
  /// One panel session with its editor over the shared store.
  async function panel(epochV) {
    const host = makeHost(epochV);
    const docs = new PanelDocs({
      addonId: 'notes', panelId: 'main', host, client: () => client,
      store: async () => {
        if (storeGate) await storeGate;
        return store;
      },
    });
    const ed = { shown: null, map: {}, creating: null, views: [], access: [] };
    const binding = docs.bindEditor({
      docId: () => ed.shown,
      writableOf: (d) => (collection.has(d)
        ? { value: collection.get(d).writable, token: collection.get(d) }
        : { value: null, token: null }),
      handles: () => ed.map,
      creatingId: () => ed.creating,
      clearCreating: () => { ed.creating = null; },
      setAccess: (v) => ed.access.push(v),
      reissueActionId: 'note_reissue',
      createActionId: 'new_note',
      onView: (v) => ed.views.push(v),
    });
    await tick();
    docs.shellApplied();
    return { docs, ed, binding, host };
  }
  const first = await panel(7);
  const w = {
    t, client, store, collection, ...first,
    /// The panel closes (navigation) and the next panel of the addon opens.
    async reopenPanel() {
      w.docs.close();
      Object.assign(w, await panel(w.host.epochV + 1));
    },
    /// A resync on the same connection: the panel gets a new shell.
    resync() {
      w.docs.epochEnded();
      w.host.epochV += 1;
      w.docs.shellApplied();
    },
    /// The collection item of `d` changes (a new token).
    setWritable(d, writable) {
      collection.set(d, { writable });
      w.binding.update();
    },
    // Entries hold presence timers: the store is emptied too.
    close: () => {
      w.docs.close();
      store.endSession();
    },
    phase: () => w.ed.views.at(-1)?.phase,
    show(d) {
      w.ed.shown = d;
      w.binding.update();
    },
    setMap(d, value) {
      w.ed.map = { ...w.ed.map, [d]: value };
      w.binding.update();
    },
    /// Core answers the last `Open` of `d` with a handle and greets it.
    openAndGreet(d, handle, { access = 'write', core = coreDoc(), epoch = 0 } = {}) {
      const open = t.sent.filter((f) => f.kind === 'open' && f.docId === d).at(-1);
      assert.ok(open, `an Open for ${d}`);
      t.deliver({ kind: 'opened', requestId: open.requestId, handle, access });
      w.greet(d, handle, { access, core, epoch });
      return open;
    },
    greet(d, handle, { access = 'write', core = coreDoc(), epoch = 0 } = {}) {
      t.deliver({
        kind: 'hello', handle, docId: d, access, clientId: 100 + handle, epoch,
        stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
      });
    },
    edit(d, text = 'x') {
      store.resolve('notes', d).ydoc.getText('title').insert(0, text);
    },
    disconnect() {
      t.open = false;
      t.lifeCb('closed');
      w.host.conn = false;
      w.docs.epochEnded();
    },
    /// The connection drops and comes back; the panel gets a new shell.
    reconnect() {
      w.disconnect();
      t.open = true;
      t.lifeCb('open');
      w.host.conn = true;
      w.host.epochV += 1;
      w.docs.shellApplied();
    },
  };
  open.add(w);
  return w;
}

test('a tab switch leaves the clean document, keeps an unsaved one until Saved, and a return opens it anew', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  assert.equal(w.phase(), 'live');
  w.t.take();

  // Clean: switching away leaves it at once and the entry is gone.
  w.show('b');
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [11]);
  assert.equal(w.store.resolve('notes', 'a'), null);
  w.openAndGreet('b', 12);

  // Back to a: a new Open, not the old handle.
  w.show('a');
  w.openAndGreet('a', 13);
  w.t.take();
  w.edit('a');
  const [update] = w.t.take('update');
  // Unsaved: hidden, it keeps its handle until Core saved the update.
  w.show('b');
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), []);
  const a = w.store.resolve('notes', 'a');
  assert.equal(a.shown, false);
  assert.equal(a.holdsPending(), true);
  w.t.deliver({ kind: 'saved', handle: 13, uptoSeq: update.seq });
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [13]);
  assert.equal(w.store.resolve('notes', 'a'), null);
});

test('two visible documents keep separate grants, survive a pane move and leave just the dismissed handle', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: false }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  const first = w.store.resolve('notes', 'a');
  let right = 'b';
  let view;
  let access;
  const binding = w.docs.bindEditor({
    ...w.docs.editor,
    docId: () => right,
    setAccess: (value) => { access = value; },
    onView: (next) => { view = next; },
  });
  w.openAndGreet('b', 12, { access: 'read' });
  assert.equal(access, 'read');
  assert.equal(w.ed.access.at(-1), 'write');
  assert.equal(w.ed.views.at(-1).entry, first);
  assert.equal(view.entry.docId, 'b');
  assert.deepEqual(w.t.take('leave'), []);
  w.t.take();

  w.t.deliver({ kind: 'closed', handle: 12, reason: 'revoked' });
  const [retry] = w.t.take('open');
  assert.equal(retry.docId, 'b');
  w.t.deliver({ kind: 'open_refused', requestId: retry.requestId, reason: 'unavailable' });
  assert.equal(view.phase, 'unavailable');
  assert.equal(view.entry.title(), '');
  assert.equal(access, null);
  assert.equal(w.ed.access.at(-1), 'write');
  assert.equal(first.handle, 11);
  binding.retry();
  w.openAndGreet('b', 13, { access: 'read' });
  w.t.take();

  // Both state bindings changed within the same commit.
  right = 'a';
  w.show('b');
  assert.equal(view.entry, first);
  assert.equal(access, 'write');
  assert.equal(w.ed.access.at(-1), 'read');
  assert.deepEqual(w.t.take('open'), []);
  assert.deepEqual(w.t.take('leave'), []);
  w.edit('a', 'pending');
  const [update] = w.t.take('update');
  assert.equal(update.handle, 11);
  binding.dispose();
  assert.deepEqual(w.t.take('leave'), []);
  w.t.deliver({ kind: 'saved', handle: 11, uptoSeq: update.seq });
  assert.deepEqual(w.t.take('leave').map((frame) => frame.handle), [11]);
  assert.equal(w.ed.views.at(-1).entry.handle, 13);
  assert.equal(w.phase(), 'live');
});

test('edit A, switch to B, lose the connection before Saved(A): the next shell recovers and saves A, and nothing is stored locally', async () => {
  const touched = [];
  const realLocal = globalThis.localStorage;
  const spyStorage = {
    getItem: () => null,
    setItem: (k) => touched.push(`localStorage:${k}`),
    removeItem: () => {},
  };
  globalThis.localStorage = spyStorage;
  const realIdb = globalThis.indexedDB;
  const realCaches = globalThis.caches;
  globalThis.indexedDB = { open: () => { touched.push('indexedDB'); return {}; } };
  globalThis.caches = { open: () => { touched.push('caches'); return Promise.resolve({}); } };
  try {
    const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
    w.show('a');
    w.openAndGreet('a', 21);
    w.edit('a', 'unsaved ');
    w.show('b');
    w.openAndGreet('b', 22);
    w.t.take();

    w.disconnect();
    assert.equal(w.phase(), 'updating', 'the read-only note says it waits for the connection');
    w.reconnect();
    // A is wanted though no editor shows it: recovered with Write.
    const reopen = w.t.take('open');
    assert.deepEqual(reopen.map((f) => [f.docId, f.want]).sort(), [['a', 'write'], ['b', 'write']]);
    const openA = reopen.find((f) => f.docId === 'a');
    w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 31, access: 'write' });
    w.greet('a', 31, { core: coreDoc() });
    const [join, resend] = w.t.take().filter((f) => f.handle === 31);
    assert.equal(join.kind, 'join');
    assert.equal(resend.kind, 'update', 'the unsaved update goes out on the new handle');
    w.t.deliver({ kind: 'saved', handle: 31, uptoSeq: resend.seq });
    assert.deepEqual(w.t.take('leave').map((f) => f.handle), [31]);
    assert.equal(w.store.resolve('notes', 'a'), null);
    assert.deepEqual(touched, [], 'no IndexedDB, Cache API or localStorage write');
  } finally {
    globalThis.localStorage = realLocal;
    globalThis.indexedDB = realIdb;
    globalThis.caches = realCaches;
  }
});

test('reconnect with many unsaved documents: at most 8 Opens at once, drafts in reissue batches of 16', async () => {
  const collection = new Map();
  for (let i = 0; i < 12; i += 1) collection.set(`c${i}`, { writable: true });
  const w = await world({ collection });
  for (let i = 0; i < 12; i += 1) {
    const d = `c${i}`;
    w.show(d);
    w.openAndGreet(d, 100 + i);
    w.edit(d);
  }
  // Drafts outside the collection, each with an unsaved edit.
  for (let i = 0; i < 20; i += 1) {
    const d = `d${i}`;
    w.show(d);
    const call = w.host.actions.at(-1);
    assert.deepEqual(call.params.doc_ids, [d]);
    w.setMap(d, { note_id: d, handle: 200 + i, nonce: call.params.nonce });
    w.host.ack(call, { status: 'ok' });
    w.greet(d, 200 + i);
    w.edit(d);
  }
  w.show(null);
  w.t.take();
  w.host.actions.length = 0;

  w.reconnect();
  // Core answers whatever is in flight, round by round, and saves every
  // resent update: the limits hold throughout and every entry ends saved
  // and released.
  let handle = 500;
  let opensInFlight = 0;
  const left = [];
  for (let round = 0; round < 40 && w.store.entries.size > 0; round += 1) {
    const opens = w.t.take('open');
    opensInFlight += opens.length;
    assert.ok(opensInFlight <= OPENS_IN_FLIGHT_MAX, `at most ${OPENS_IN_FLIGHT_MAX} Opens in flight`);
    const calls = w.host.actions.splice(0);
    assert.ok(calls.length <= 1, 'one reissue batch in flight');
    if (round === 0) {
      assert.equal(opens.length, OPENS_IN_FLIGHT_MAX);
      assert.equal(calls[0].params.doc_ids.length, REISSUE_BATCH_MAX);
    }
    for (const open of opens) {
      handle += 1;
      w.t.deliver({ kind: 'opened', requestId: open.requestId, handle, access: 'write' });
      opensInFlight -= 1;
      w.greet(open.docId, handle);
    }
    for (const call of calls) {
      assert.ok(call.params.doc_ids.length <= REISSUE_BATCH_MAX);
      for (const d of call.params.doc_ids) {
        handle += 1;
        w.setMap(d, { note_id: d, handle, nonce: call.params.nonce });
        w.greet(d, handle);
      }
      w.host.ack(call, { status: 'ok' });
    }
    for (const update of w.t.take('update')) w.t.deliver({ kind: 'saved', handle: update.handle, uptoSeq: update.seq });
    left.push(...w.t.take('leave').map((f) => f.handle));
  }
  assert.equal(w.store.entries.size, 0, 'every document saved and released');
  assert.equal(left.length, 32, 'each recovered handle left once');
  assert.equal(w.store.pendingBytes, 0);
});

test('a handle that answers a request nobody wants any more is left; a return before the answer takes it', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: false }]]) });
  w.show('a');
  const openA = w.t.take('open')[0];
  w.show('b');
  w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 41, access: 'write' });
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [41]);
  // A Hello buffered for the left handle reaches no one.
  w.greet('a', 41);
  assert.equal(w.store.resolve('notes', 'a'), null);

  const openB = w.t.take('open').find((f) => f.docId === 'b');
  assert.equal(openB.want, 'read');
  w.show('a');
  w.show('b');
  w.t.deliver({ kind: 'opened', requestId: openB.requestId, handle: 42, access: 'read' });
  w.greet('b', 42, { access: 'read' });
  assert.equal(w.phase(), 'live');
  assert.equal(w.ed.access.at(-1), 'read');
});

test('too much unsaved: editing pauses past the byte limit and the counter is exact after Saved', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 51);
  const entry = w.store.resolve('notes', 'a');
  w.t.open = false;
  entry.ydoc.getMap('meta').set('blob', new Uint8Array(PENDING_EDIT_MAX_BYTES));
  assert.ok(w.store.pendingBytes >= PENDING_EDIT_MAX_BYTES);
  assert.equal(w.store.editPaused, true);
  assert.equal(entry.editable, false);
  const last = entry.pending.at(-1).seq;
  w.t.deliver({ kind: 'saved', handle: 51, uptoSeq: last });
  assert.equal(w.store.pendingBytes, 0);
  assert.ok(w.store.pendingBytes < PENDING_RESUME_BYTES);
  assert.equal(w.store.editPaused, false);
  assert.equal(entry.editable, true);
});

test('reissue: map before Hello and Hello before map end live; a late entry of an earlier nonce never replaces the handle', async () => {
  const w = await world();
  w.show('d1');
  const first = w.host.actions.at(-1);
  // Map entry first, then the Hello.
  w.setMap('d1', { note_id: 'd1', handle: 61, nonce: first.params.nonce });
  w.host.ack(first, { status: 'ok' });
  assert.equal(w.phase(), 'loading');
  w.greet('d1', 61);
  assert.equal(w.phase(), 'live');

  // Another document: its Hello arrives first (buffered), then the map.
  w.show('d2');
  const second = w.host.actions.at(-1);
  w.greet('d2', 62);
  w.setMap('d2', { note_id: 'd2', handle: 62, nonce: second.params.nonce });
  assert.equal(w.phase(), 'live');

  // A late answer of the first attempt for d2 never replaces 62 and its
  // handle is left.
  w.t.take();
  w.host.ack(second, { status: 'ok' });
  assert.equal(w.store.resolve('notes', 'd2').handle, 62);
  w.setMap('d2', { note_id: 'd2', handle: 63, nonce: first.params.nonce });
  assert.equal(w.store.resolve('notes', 'd2').handle, 62);
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [63]);
});

test('reissue outcomes: rate_limited waits retry_after_ms, error retries once, ok without an entry ends in retry, Closed before Hello retries once', async (ctx) => {
  const w = await world();
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  w.show('d1');
  let call = w.host.actions.at(-1);
  w.host.ack(call, { status: 'rate_limited', retryAfterMs: 1500 });
  ctx.mock.timers.tick(1400);
  assert.equal(w.host.actions.length, 1);
  ctx.mock.timers.tick(200);
  assert.equal(w.host.actions.length, 2, 'asked again after retry_after_ms');
  assert.notEqual(w.host.actions[1].params.nonce, call.params.nonce);

  call = w.host.actions.at(-1);
  w.host.ack(call, { status: 'error' });
  ctx.mock.timers.tick(1000);
  assert.equal(w.host.actions.length, 3, 'one automatic retry after an error');
  w.host.ack(w.host.actions.at(-1), { status: 'ok' });
  ctx.mock.timers.tick(5000);
  assert.equal(w.host.actions.length, 3);
  assert.equal(w.phase(), 'retry', 'ok without an entry for the nonce: the user retries');

  w.binding.retry();
  call = w.host.actions.at(-1);
  assert.equal(w.host.actions.length, 4);
  w.setMap('d1', { note_id: 'd1', handle: 71, nonce: call.params.nonce });
  w.host.ack(call, { status: 'ok' });
  w.t.deliver({ kind: 'closed', handle: 71, reason: 'unavailable' });
  assert.equal(w.host.actions.length, 5, 'Closed before Hello: one more attempt');
  call = w.host.actions.at(-1);
  w.setMap('d1', { note_id: 'd1', handle: 72, nonce: call.params.nonce });
  w.host.ack(call, { status: 'ok' });
  w.t.deliver({ kind: 'closed', handle: 72, reason: 'unavailable' });
  assert.equal(w.host.actions.length, 5, 'only one');
  assert.equal(w.phase(), 'retry');
});

test('a reissue that fails to encode retries after its error, not after a shell that never comes (round 13 #4)', async (ctx) => {
  const w = await world();
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  w.host.encodeFails = true;
  w.show('d1');
  assert.equal(w.host.actions.length, 1);
  w.host.encodeFails = false;
  ctx.mock.timers.tick(1000);
  assert.equal(w.host.actions.length, 2, 'the automatic retry goes');
  assert.equal(w.host.actions[1].actionId, 'note_reissue');
});

test('overlapping "new note" clicks: creating takes only the outcome of its own intent', async () => {
  const w = await world();
  // The first click is still waiting for its ack when the second fires.
  const early = w.host.sendAction('new_note', {});
  w.ed.creating = 'n2';
  w.show('n2');
  const own = w.host.sendAction('new_note', {});
  assert.equal(w.host.actions.filter((a) => a.actionId === 'note_reissue').length, 0, 'no reissue while creating');
  // The earlier click's outcome is not this one's.
  w.host.ack(w.host.actions.find((a) => a.intent === early), { status: 'ok' });
  assert.equal(w.ed.creating, 'n2');
  assert.equal(w.host.actions.filter((a) => a.actionId === 'note_reissue').length, 0);
  // Its own outcome without a map entry ends creating; reissue asks.
  w.host.ack(w.host.actions.find((a) => a.intent === own), { status: 'rate_limited' });
  assert.equal(w.ed.creating, null);
  const reissue = w.host.actions.filter((a) => a.actionId === 'note_reissue');
  assert.deepEqual(reissue.map((a) => a.params.doc_ids), [['n2']]);
});

test('end of session empties the store, versions set aside included', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 81);
  w.edit('a');
  w.store.resolve('notes', 'a').setAside('gone');
  assert.equal(w.store.unsavedEntries().length, 1);
  w.store.endSession();
  assert.equal(w.store.entries.size, 0);
  assert.equal(w.store.pendingBytes, 0);
});

test('auth-rejected on a reconnect ends the session while the token still names the user: the store is empty', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 91);
  w.edit('a');
  // The shim's own `buildClient`, evaluated over a fake socket client: the
  // module pulls the wasm codec in at import time.
  const src = readFileSync(new URL('../../protocol/api-binary-shim.js', import.meta.url), 'utf8');
  const start = src.indexOf('function buildClient()');
  let depth = 0;
  let end = src.indexOf('{', start);
  for (; end < src.length; end += 1) {
    if (src[end] === '{') depth += 1;
    else if (src[end] === '}' && --depth === 0) break;
  }
  const order = [];
  const storage = new Map([['tentaflow_jwt', 'alice']]);
  let options = null;
  const buildClient = new Function(
    'window', 'localStorage', 'BinaryWsClient', 'JWT_STORAGE_KEY', 'notifySessionChanged', 'emit',
    `${src.slice(start, end + 1)}\nreturn buildClient;`,
  )(
    { location: { protocol: 'https:', host: 'node' } },
    { getItem: (k) => storage.get(k) ?? null, removeItem: (k) => { order.push('token removed'); storage.delete(k); } },
    class { constructor(_url, o) { options = o; } },
    'tentaflow_jwt',
    () => {
      order.push(`session ended (token ${storage.get('tentaflow_jwt') ?? 'gone'})`);
      w.store.endSession();
    },
    (event) => order.push(event.type),
  );
  buildClient();
  options.onAuthRejected({});
  assert.deepEqual(order, ['session ended (token alice)', 'token removed', 'auth-rejected']);
  assert.equal(w.store.entries.size, 0);
});

test('source mode + revoke: a draft set aside while it was being written is never written again by itself', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  a.editSourceDraft('# mine', 'sha-read', '# theirs');
  a.saveSourceDraft();
  assert.equal(w.t.take('apply_markdown').length, 1);
  assert.equal(a.sourceDraft.state, 'saving');
  w.t.deliver({ kind: 'closed', handle: 11, reason: 'revoked' });
  await tick();
  assert.equal(a.sourceDraft.state, 'refused');
  // The panel opens the note again and Core greets a Write handle.
  w.openAndGreet('a', 12);
  await tick();
  assert.deepEqual(w.t.take('apply_markdown'), [], 'no write without the user');
  assert.equal(a.sourceDraft.state, 'refused');
  assert.equal(a.sourceDraft.text, '# mine', 'kept for the user to restore, copy or discard');
});

test('panel reopen: a hidden unsaved document the next panel takes over leaves its handle once Saved', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a');
  w.show('b');
  w.openAndGreet('b', 12);
  w.t.take();
  await w.reopenPanel();
  assert.deepEqual(w.t.take('leave').map((f) => f.handle).sort(), [11, 12], 'the closed panel sends nothing more');
  // The new panel shows nothing; a, still unsaved, is recovered.
  const [open] = w.t.take('open');
  assert.equal(open.docId, 'a');
  w.t.deliver({ kind: 'opened', requestId: open.requestId, handle: 21, access: 'write' });
  w.greet('a', 21);
  const [resend] = w.t.take('update');
  w.t.deliver({ kind: 'saved', handle: 21, uptoSeq: resend.seq });
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [21]);
  assert.equal(w.store.resolve('notes', 'a'), null, 'no retention');
});

test('a hidden document recovered with a Read handle sets its changes aside and gives the handle up', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a');
  w.show('b');
  w.openAndGreet('b', 12);
  w.t.take();
  w.reconnect();
  const openA = w.t.take('open').find((f) => f.docId === 'a');
  w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 31, access: 'read' });
  w.greet('a', 31, { access: 'read' });
  const a = w.store.resolve('notes', 'a');
  assert.equal(a.hasShelved(), true);
  assert.equal(a.holdsPending(), false);
  assert.equal(a.transport, 'none');
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [31]);
  // Listed in the panel while hidden, for the user's decision.
  assert.deepEqual(w.ed.views.at(-1).shelf.list().map((e) => e.docId), ['a']);
  a.discardShelved();
  assert.equal(w.store.resolve('notes', 'a'), null);
});

test('a lost room route reopens without a new panel and replays edits only on the fresh handle', async (ctx) => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  w.show('a');
  const epoch = w.host.epochV;
  const core = coreDoc();
  w.openAndGreet('a', 11, { core });
  w.edit('a', 'kept');
  const entry = w.store.resolve('notes', 'a');
  w.t.take();
  w.t.deliver({ kind: 'closed', handle: 11, reason: 'unavailable' });
  assert.equal(entry.handle, null);
  assert.deepEqual(w.t.take('open'), []);
  ctx.mock.timers.tick(500);
  const [failed] = w.t.take('open');
  w.t.deliver({ kind: 'open_refused', requestId: failed.requestId, reason: 'unavailable' });
  assert.equal(entry.holdsPending(), true);
  ctx.mock.timers.tick(1000);
  const reopened = w.openAndGreet('a', 22, { core, epoch: 2 ** 32 });
  assert.equal(reopened.panelEpoch, epoch);
  assert.equal(entry.handle, 22);
  assert.equal(w.t.take('join')[0].priorClientId, 111);
  const updates = w.t.take('update');
  assert.deepEqual(updates.map((frame) => [frame.handle, frame.epoch]), [[22, 2 ** 32]]);
  Y.applyUpdate(core, updates[0].data);
  assert.equal(core.getText('title').toString(), 'keptNote');
  assert.equal(entry.ydoc.getText('title').toString(), 'keptNote');
  w.t.deliver({ kind: 'saved', handle: 11, uptoSeq: 99 });
  assert.equal(entry.holdsPending(), true);
  w.t.deliver({ kind: 'saved', handle: 22, uptoSeq: 99 });
  assert.equal(entry.holdsPending(), false);
});

test('a crash never restores an uncommitted deletion seen from another participant', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  const core = coreDoc();
  w.openAndGreet('a', 11, { core });
  const other = new Y.Doc();
  Y.applyUpdate(other, Y.encodeStateAsUpdate(core));
  other.getText('title').delete(1, 3);
  const deletion = Y.encodeStateAsUpdate(other, Y.encodeStateVector(core));
  w.t.deliver({ kind: 'remote_update', handle: 11, epoch: 0, data: deletion });
  w.edit('a', 'kept');
  w.t.take();
  w.reconnect();
  w.openAndGreet('a', 22, { core, epoch: 2 ** 32 });
  const entry = w.store.resolve('notes', 'a');
  assert.equal(entry.shelvedTitle(), 'keptN');
  assert.equal(entry.ydoc.getText('title').toString(), 'Note');
  assert.deepEqual(w.t.take('update'), []);
});

test('a moved store never strands pending edits when the new authority refuses to open', async (ctx) => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a', 'kept');
  const entry = w.store.resolve('notes', 'a');
  w.t.take();
  w.t.deliver({ kind: 'closed', handle: 11, reason: 'remote_storage' });
  assert.equal(entry.handle, null);
  for (const delay of [500, 1000, 2000, 4000, 8000, 15_000, 30_000]) {
    assert.equal(entry.holdsPending(), true);
    ctx.mock.timers.tick(delay);
    const [opening] = w.t.take('open');
    w.t.deliver({ kind: 'open_refused', requestId: opening.requestId, reason: 'unavailable' });
  }
  assert.equal(w.phase(), 'unavailable');
  assert.equal(entry.holdsPending(), false);
  assert.equal(entry.hasShelved(), true);
  assert.equal(entry.shelvedTitle(), 'keptNote');
  assert.equal(entry.ydoc.getText('title').toString(), '');
  assert.deepEqual(w.t.take('update'), []);
});

test('a hidden draft keeps retrying after its authority moves and shelves the edit when retries run out', async (ctx) => {
  const w = await world();
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  w.show('draft');
  const first = w.host.actions.at(-1);
  w.setMap('draft', { note_id: 'draft', handle: 11, nonce: first.params.nonce });
  w.host.ack(first, { status: 'ok' });
  w.greet('draft', 11);
  w.edit('draft', 'pending');
  w.show(null);
  const entry = w.store.resolve('notes', 'draft');
  w.t.take();
  w.t.deliver({ kind: 'closed', handle: 11, reason: 'remote_storage' });
  for (const delay of [500, 1000, 2000, 4000, 8000, 15_000, 30_000]) {
    const before = w.host.actions.length;
    ctx.mock.timers.tick(delay - 1);
    assert.equal(w.host.actions.length, before);
    assert.equal(entry.holdsPending(), true);
    ctx.mock.timers.tick(1);
    assert.equal(w.host.actions.length, before + 1);
    const call = w.host.actions.at(-1);
    assert.deepEqual(call.params.doc_ids, ['draft']);
    w.setMap('draft', { note_id: 'draft', retry: true, nonce: call.params.nonce });
    w.host.ack(call, { status: 'ok' });
  }
  assert.equal(entry.holdsPending(), false);
  assert.equal(entry.shelvedTitle(), 'pendingNote');
  assert.deepEqual(w.t.take('update'), []);
});

test('recovery after a resync: a late Closed{Expired} or OpenRefused{Cancelled} of the old epoch asks again, a Busy entry is retried after a reconnect', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }], ['c', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  w.resync();
  w.t.deliver({ kind: 'closed', handle: 11, reason: 'expired' });
  const [againA] = w.t.take('open');
  assert.equal(againA?.docId, 'a', 'the new shell already came: asked at once');
  assert.equal(againA.panelEpoch, w.host.epochV);

  w.show('b');
  const [oldB] = w.t.take('open').filter((f) => f.docId === 'b');
  w.resync();
  w.t.deliver({ kind: 'open_refused', requestId: oldB.requestId, reason: 'cancelled' });
  const [againB] = w.t.take('open').filter((f) => f.docId === 'b');
  assert.equal(againB?.panelEpoch, w.host.epochV);

  w.show('c');
  const [openC] = w.t.take('open').filter((f) => f.docId === 'c');
  w.t.deliver({ kind: 'open_refused', requestId: openC.requestId, reason: 'busy' });
  assert.equal(w.phase(), 'busy');
  w.reconnect();
  assert.deepEqual(w.t.take('open').map((f) => f.docId), ['c']);
});

test('"new note" answered before the editor libraries load keeps its handle and asks nothing more (round 13 #2)', async () => {
  let release;
  const storeGate = new Promise((resolve) => { release = resolve; });
  const w = await world({ storeGate });
  w.ed.creating = 'n1';
  w.show('n1');
  const create = w.host.sendAction('new_note', {});
  // Map, Hello and ack all come before the store.
  w.setMap('n1', { note_id: 'n1', handle: 61 });
  w.greet('n1', 61);
  w.host.ack(w.host.actions.find((a) => a.intent === create), { status: 'ok' });
  release();
  await tick();
  assert.equal(w.ed.creating, null, 'creating ends');
  assert.deepEqual(w.host.actions.filter((a) => a.actionId === 'note_reissue'), [], 'no reissue');
  assert.deepEqual(w.t.take('leave'), [], 'the handle is kept');
  assert.equal(w.store.resolve('notes', 'n1')?.handle, 61, 'adopted');
});

test('a new note closed before the editor libraries load leaves its handle and keeps nothing (round 14 #1)', async () => {
  let release;
  const storeGate = new Promise((resolve) => { release = resolve; });
  const w = await world({ storeGate });
  w.ed.creating = 'n1';
  w.show('n1');
  const create = w.host.sendAction('new_note', {});
  w.setMap('n1', { note_id: 'n1', handle: 61 });
  w.greet('n1', 61);
  w.host.ack(w.host.actions.find((a) => a.intent === create), { status: 'ok' });
  // The tab closes: the addon drops the entry, nothing is shown.
  w.ed.map = {};
  w.show(null);
  release();
  await tick();
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [61], 'the handle is left');
  assert.equal(w.client.handles.has(61), false, 'its Hello is dropped');
  assert.equal(w.store.resolve('notes', 'n1'), null);
  assert.equal(w.docs.lateCreates.size, 0);
});

test('a new note left with its panel before the editor libraries load leaves its handle on that connection only (round 15 #2)', async () => {
  for (const reconnect of [false, true]) {
    let release;
    const storeGate = new Promise((resolve) => { release = resolve; });
    const w = await world({ storeGate });
    // An entry the addon kept from earlier: no handle of this panel's.
    w.setMap('old', { note_id: 'old', handle: 99 });
    w.ed.creating = 'n1';
    w.show('n1');
    const create = w.host.sendAction('new_note', {});
    w.setMap('n1', { note_id: 'n1', handle: 61 });
    w.greet('n1', 61);
    w.host.ack(w.host.actions.find((a) => a.intent === create), { status: 'ok' });
    if (reconnect) {
      // Handle 61 belonged to the connection that went.
      w.t.open = false;
      w.t.lifeCb('closed');
      w.t.open = true;
      w.t.lifeCb('open');
    }
    w.t.take();
    w.docs.close();
    release();
    await tick();
    assert.deepEqual(w.t.take('leave').map((f) => f.handle), reconnect ? [] : [61], `reconnect ${reconnect}`);
    assert.equal(w.client.handles.has(61), false);
    w.store.endSession();
  }
});

test('a late create entry while an Open is asking for the document is left; the Open decides (round 15 #3)', async () => {
  for (const late of [{ handle: 71 }, { gone: true }]) {
    const collection = new Map();
    const w = await world({ collection });
    w.ed.creating = 'n1';
    w.show('n1');
    const create = w.host.sendAction('new_note', {});
    w.host.ack(w.host.actions.find((a) => a.intent === create), { status: 'no_ack' });
    const reissue = w.host.actions.at(-1);
    assert.equal(reissue.actionId, 'note_reissue');
    w.host.ack(reissue, { status: 'no_ack' });
    w.t.take();
    w.setWritable('n1', true);
    const [open] = w.t.take('open');
    assert.ok(open, 'the collection opens it');
    w.setMap('n1', { note_id: 'n1', ...late });
    assert.deepEqual(w.t.take('leave').map((f) => f.handle), late.handle ? [71] : [], 'a late handle is left');
    w.t.deliver({ kind: 'opened', requestId: open.requestId, handle: 72, access: 'write' });
    w.greet('n1', 72);
    assert.equal(w.phase(), 'live');
    assert.equal(w.store.resolve('notes', 'n1').handle, 72, 'the Open handle');
    w.close();
  }
});

test('a late create entry after the Open was refused is left, the refusal stands (round 16 #2)', async () => {
  for (const reason of ['unavailable', 'busy']) {
    const collection = new Map();
    const w = await world({ collection });
    w.ed.creating = 'n1';
    w.show('n1');
    const create = w.host.sendAction('new_note', {});
    w.host.ack(w.host.actions.find((a) => a.intent === create), { status: 'no_ack' });
    w.host.ack(w.host.actions.at(-1), { status: 'no_ack' });
    w.t.take();
    w.setWritable('n1', true);
    const [open] = w.t.take('open');
    w.t.deliver({ kind: 'open_refused', requestId: open.requestId, reason });
    const phase = w.phase();
    w.setMap('n1', { note_id: 'n1', handle: 71 });
    assert.deepEqual(w.t.take('leave').map((f) => f.handle), [71], `${reason}: the late handle is left`);
    assert.equal(w.phase(), phase, `${reason}: the refusal stands`);
    w.close();
  }
});

test('a late reissue answer after the collection gave the document back is ignored: no handle swap, nothing set aside (round 14 #2)', async () => {
  const collection = new Map();
  const w = await world({ collection });
  w.show('d');
  const call = w.host.actions.at(-1);
  w.host.ack(call, { status: 'no_ack' });
  w.setWritable('d', true);
  w.openAndGreet('d', 12);
  w.t.take();
  w.edit('d');
  w.setMap('d', { note_id: 'd', gone: true, nonce: call.params.nonce });
  assert.equal(w.phase(), 'live', 'a late gone changes nothing');
  assert.equal(w.store.resolve('notes', 'd').hasShelved(), false, 'nothing set aside');
  w.setMap('d', { note_id: 'd', handle: 13, nonce: call.params.nonce });
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [13], 'the late handle is left');
  assert.equal(w.store.resolve('notes', 'd').handle, 12, 'the Open handle stays');
});

test('a reissue handle that fails before its Hello never holds a document the collection gives back (round 14 #3)', async (ctx) => {
  const collection = new Map();
  const w = await world({ collection });
  ctx.mock.timers.enable({ apis: ['setTimeout'] });
  // Closed twice before Hello.
  w.show('d');
  for (const handle of [71, 72]) {
    const call = w.host.actions.at(-1);
    w.setMap('d', { note_id: 'd', handle, nonce: call.params.nonce });
    w.host.ack(call, { status: 'ok' });
    w.t.deliver({ kind: 'closed', handle, reason: 'unavailable' });
  }
  assert.equal(w.phase(), 'retry');
  w.t.take();
  w.setWritable('d', true);
  const [open] = w.t.take('open');
  assert.ok(open, 'closed twice: opened by the collection');
  // The Open's own handle closing before Hello gets its own one retry.
  w.t.deliver({ kind: 'opened', requestId: open.requestId, handle: 73, access: 'write' });
  w.t.deliver({ kind: 'closed', handle: 73, reason: 'unavailable' });
  assert.equal(w.t.take('open').length, 1, 'the reissue attempts are not counted against the Open');

  // No Hello in time.
  w.show('e');
  const call = w.host.actions.at(-1);
  w.setMap('e', { note_id: 'e', handle: 81, nonce: call.params.nonce });
  w.host.ack(call, { status: 'ok' });
  ctx.mock.timers.tick(20_000);
  assert.equal(w.phase(), 'retry');
  w.t.take();
  w.setWritable('e', true);
  const [next] = w.t.take('open');
  assert.ok(next, 'no Hello: opened by the collection');
  w.t.deliver({ kind: 'opened', requestId: next.requestId, handle: 82, access: 'write' });
  ctx.mock.timers.tick(20_000);
  assert.equal(w.phase(), 'retry');
  assert.equal(w.ed.access.at(-1), null, 'the expired handle left the write controls enabled');
});

test('a refused reissue never holds a document that comes back to the collection; a removed map entry asks again (round 13 #3)', async () => {
  const collection = new Map();
  const w = await world({ collection });
  w.show('d');
  const call = w.host.actions.at(-1);
  assert.equal(call.actionId, 'note_reissue');
  w.host.ack(call, { status: 'no_ack' });
  assert.equal(w.phase(), 'retry');
  w.t.take();
  // The collection gives the document back, writable.
  w.setWritable('d', true);
  assert.equal(w.t.take('open').length, 1, 'opened by the collection');

  // Out of the collection again, the map answers `retry`, then drops it.
  w.show('e');
  const again = w.host.actions.at(-1);
  w.setMap('e', { note_id: 'e', retry: true, nonce: again.params.nonce });
  w.host.ack(again, { status: 'ok' });
  assert.equal(w.phase(), 'retry');
  const before = w.host.actions.length;
  const { e: _dropped, ...rest } = w.ed.map;
  w.ed.map = rest;
  w.binding.update();
  assert.equal(w.host.actions.length, before + 1, 'reissue asks again');
});

test('a handle given up before its Hello takes no content: the late Hello and a late nonce-less create entry are discarded', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  const [openA] = w.t.take('open');
  w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 41, access: 'write' });
  w.show('b');
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [41]);
  w.greet('a', 41);
  assert.equal(w.store.resolve('notes', 'a'), null);
  assert.equal(w.client.handles.has(41), false, 'the Hello is not buffered');

  // "New note" without an answer in the map, then the user leaves the tab;
  // the create's entry arrives late, without a nonce.
  w.ed.creating = 'n1';
  w.show('n1');
  const create = w.host.sendAction('new_note', {});
  w.host.ack(w.host.actions.find((a) => a.intent === create), { status: 'no_ack' });
  w.show('b');
  w.t.take();
  w.setMap('n1', { note_id: 'n1', handle: 51 });
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [51]);
  w.greet('n1', 51);
  assert.equal(w.store.resolve('notes', 'n1'), null);
  assert.equal(w.client.handles.has(51), false);
});

test('source text counts its UTF-8 bytes toward the pause', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  const a = w.store.resolve('notes', 'a');
  a.editSourceDraft('🔥'.repeat(1000) + 'ż'.repeat(10), 'sha', '');
  assert.equal(w.store.pendingBytes, 4020);
});

test('upgrade to Write: the Read handle shows the note until the Write Hello, and the upgrade counts toward the Open limit', async () => {
  const collection = new Map([['r', { writable: false }]]);
  for (let i = 0; i < OPENS_IN_FLIGHT_MAX; i += 1) collection.set(`c${i}`, { writable: true });
  const w = await world({ collection });
  for (let i = 0; i < OPENS_IN_FLIGHT_MAX; i += 1) {
    w.show(`c${i}`);
    w.openAndGreet(`c${i}`, 100 + i);
    w.edit(`c${i}`);
  }
  w.show('r');
  w.openAndGreet('r', 61, { access: 'read' });
  w.t.take();
  w.reconnect();
  const first = w.t.take('open');
  assert.equal(first.length, OPENS_IN_FLIGHT_MAX);
  const openR = first.find((f) => f.docId === 'r');
  w.t.deliver({ kind: 'opened', requestId: openR.requestId, handle: 71, access: 'read' });
  w.greet('r', 71, { access: 'read' });
  assert.equal(w.t.take('open').length, 1, 'the freed slot goes to the next document');
  w.setWritable('r', true);
  assert.deepEqual(w.t.take('open'), [], 'eight in flight: the upgrade waits');
  const openC = first.find((f) => f.docId !== 'r');
  w.t.deliver({ kind: 'opened', requestId: openC.requestId, handle: 72, access: 'write' });
  w.greet(openC.docId, 72);
  const [up] = w.t.take('open');
  assert.deepEqual([up?.docId, up?.want], ['r', 'write']);

  w.t.take();
  const r = w.store.resolve('notes', 'r');
  w.t.deliver({ kind: 'opened', requestId: up.requestId, handle: 73, access: 'write' });
  assert.deepEqual(w.t.take('leave'), [], 'the Read handle stays until the Write Hello');
  assert.equal(r.handle, 71);
  assert.equal(w.phase(), 'live');
  assert.equal(r.title(), 'Note');
  w.greet('r', 73);
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [71]);
  assert.equal(r.handle, 73);
  assert.equal(r.access, 'write');
  assert.equal(w.ed.access.at(-1), 'write');
});

test('back to a document still saving: its live handle gives the editor its access again', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a');
  w.show('b');
  w.openAndGreet('b', 12);
  w.show('a');
  assert.equal(w.store.resolve('notes', 'a').handle, 11);
  assert.equal(w.ed.access.at(-1), 'write');
});

test('Closed{Revoked} of a clean document then OpenRefused{Unavailable}: nothing of the revoked content stays', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  w.t.deliver({ kind: 'closed', handle: 11, reason: 'revoked' });
  const [open] = w.t.take('open');
  w.t.deliver({ kind: 'open_refused', requestId: open.requestId, reason: 'unavailable' });
  const a = w.store.resolve('notes', 'a');
  assert.equal(w.phase(), 'unavailable');
  assert.equal(a.ready, false);
  assert.equal(a.title(), '');
  assert.deepEqual(a.versions, []);
});

test('a session ended while the logout dialog is open closes it: no note title stays on screen', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.open = false;
  w.edit('a', 'Bank meeting ');
  const { confirmLogout } = await import('./logout-guard.js');
  const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
  const decision = confirmLogout(w.store);
  for (let i = 0; i < 50 && !document.querySelector('tf-window'); i += 1) await tick();
  assert.match(document.body.textContent, /Bank meeting/);
  endSessionNow(ApiBinary);
  assert.equal(await decision, false, 'no logout of its own: the session already ended');
  assert.equal(document.querySelector('tf-window'), null);
  assert.equal(document.querySelector('.tf-window-backdrop'), null);
  assert.doesNotMatch(document.body.textContent, /Bank meeting/);

  // The session ends while the editor is still loading: no dialog at all.
  w.reconnect();
  w.show('a');
  w.openAndGreet('a', 12);
  w.edit('a', 'Second ');
  const early = confirmLogout(w.store);
  endSessionNow(ApiBinary);
  for (let i = 0; i < 5; i += 1) await tick();
  assert.equal(document.querySelector('tf-window'), null, 'no dialog opens for a session already ended');
  assert.equal(await early, false);
});

test('the editor\'s newest source text is taken before a hide or a revoke decides: a hide saves it, text after a revoke joins the version set aside', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  let typed = '# Note';
  a.addDraftSource(() => a.editSourceDraft(typed, 'sha', '# Note'));
  typed = '# Note\n\nlast words';
  w.show('b');
  assert.deepEqual(w.t.take('leave'), [], 'unsaved: the handle stays');
  const [apply] = w.t.take('apply_markdown');
  assert.equal(apply?.text, typed);
  w.t.deliver({ kind: 'written', handle: 11, seq: apply.seq });
  await tick();
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [11]);

  w.show('a');
  w.openAndGreet('a', 12);
  w.t.take();
  const again = w.store.resolve('notes', 'a');
  let more = '# Note';
  again.addDraftSource(() => again.editSourceDraft(more, 'sha2', '# Note'));
  more = '# typed before the revoke';
  w.t.deliver({ kind: 'closed', handle: 12, reason: 'revoked' });
  assert.equal(again.sourceDraft?.state, 'refused');
  assert.equal(again.sourceDraft.text, more);
  more = '# typed before the revoke, handed over after it';
  w.openAndGreet('a', 13);
  await tick();
  assert.deepEqual(w.t.take('apply_markdown'), [], 'never written without the user');
  assert.equal(again.sourceDraft.state, 'refused');
  assert.equal(again.sourceDraft.text, more);
});

test('a hidden source draft saves as soon as a Write handle returns: switched away while offline', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  w.store.resolve('notes', 'a').editSourceDraft('# offline text', 'sha', '# Note');
  w.t.open = false;
  w.t.lifeCb('closed');
  w.host.conn = false;
  w.docs.epochEnded();
  w.show('b');
  w.collection.delete('a');
  w.t.open = true;
  w.t.lifeCb('open');
  w.host.conn = true;
  w.host.epochV += 1;
  w.docs.shellApplied();
  const call = w.host.actions.at(-1);
  assert.deepEqual(call.params.doc_ids, ['a']);
  w.setMap('a', { note_id: 'a', retry: true, nonce: call.params.nonce });
  w.host.ack(call, { status: 'ok' });
  assert.deepEqual(w.t.take('open').map(f => f.docId), ['b']);
  // Only the hidden draft comes back. No click, timer or change to the
  // visible editor can be relied on to restart its pending save.
  const views = w.ed.views.length;
  w.binding.resumePending();
  assert.equal(w.ed.views.length, views, 'an unrelated delta does not wake the panel');
  w.collection.set('a', { writable: true });
  w.binding.resumePending();
  const [openA] = w.t.take('open');
  assert.equal(openA?.docId, 'a');
  w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 21, access: 'write' });
  w.greet('a', 21);
  const [apply] = w.t.take('apply_markdown');
  assert.equal(apply?.text, '# offline text');
  w.t.deliver({ kind: 'written', handle: 21, seq: apply.seq });
  await tick();
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [21]);
  assert.equal(w.store.resolve('notes', 'a'), null);
});

test('answers of an earlier epoch never stall a document: a late Opened then Closed{Expired}, and a late OpenRefused{Busy}, ask again', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  const [oldA] = w.t.take('open');
  w.resync();
  w.t.take('open');
  w.t.deliver({ kind: 'opened', requestId: oldA.requestId, handle: 31, access: 'write' });
  w.greet('a', 31);
  w.t.take();
  w.t.deliver({ kind: 'closed', handle: 31, reason: 'expired' });
  const [againA] = w.t.take('open');
  assert.equal(againA?.docId, 'a');
  assert.equal(againA.panelEpoch, w.host.epochV);

  w.show('b');
  const [oldB] = w.t.take('open').filter((f) => f.docId === 'b');
  w.resync();
  w.t.take('open');
  w.t.deliver({ kind: 'open_refused', requestId: oldB.requestId, reason: 'busy' });
  assert.notEqual(w.phase(), 'busy');
  const [againB] = w.t.take('open').filter((f) => f.docId === 'b');
  assert.equal(againB?.panelEpoch, w.host.epochV);
});

test('a failed upgrade to Write is not asked again for the same permission: OpenRefused{Cancelled}', async () => {
  const w = await world({ collection: new Map([['r', { writable: false }]]) });
  w.show('r');
  w.openAndGreet('r', 41, { access: 'read' });
  w.t.take();
  w.setWritable('r', true);
  const [up] = w.t.take('open');
  assert.equal(up?.want, 'write');
  w.t.deliver({ kind: 'open_refused', requestId: up.requestId, reason: 'cancelled' });
  w.binding.update();
  w.resync();
  assert.deepEqual(w.t.take('open'), [], 'the Read handle stays, no new upgrade');
  assert.equal(w.store.resolve('notes', 'r').handle, 41);
  w.setWritable('r', true);
  assert.equal(w.t.take('open')[0]?.want, 'write', 'a new permission asks again');
});

test('the Open limit holds for the connection: a reopened panel waits for the closed panel\'s Opens', async () => {
  const collection = new Map();
  for (let i = 0; i < OPENS_IN_FLIGHT_MAX + 2; i += 1) collection.set(`c${i}`, { writable: true });
  const w = await world({ collection });
  for (let i = 0; i < OPENS_IN_FLIGHT_MAX + 2; i += 1) {
    w.show(`c${i}`);
    w.openAndGreet(`c${i}`, 100 + i);
    w.edit(`c${i}`);
  }
  w.show(null);
  w.t.take();
  w.reconnect();
  const first = w.t.take('open');
  assert.equal(first.length, OPENS_IN_FLIGHT_MAX);
  await w.reopenPanel();
  assert.deepEqual(w.t.take('open'), [], 'eight still in flight on this connection');
  assert.equal(w.client.pendingOpens(), OPENS_IN_FLIGHT_MAX);
  w.t.deliver({ kind: 'open_refused', requestId: first[0].requestId, reason: 'unavailable' });
  assert.equal(w.t.take('open').length, 1, 'a settled Open frees one place');
});

test('a Hello buffered before the reissue entry that makes the entry give its handle up leaves the handle free', async () => {
  const w = await world({ collection: new Map([['b', { writable: true }]]) });
  w.show('d1');
  const call = w.host.actions.at(-1);
  w.setMap('d1', { note_id: 'd1', handle: 61, nonce: call.params.nonce });
  w.host.ack(call, { status: 'ok' });
  w.greet('d1', 61);
  w.edit('d1');
  w.show('b');
  w.t.take();
  w.host.actions.length = 0;
  w.reconnect();
  const reissue = w.host.actions.find((a) => a.actionId === 'note_reissue');
  assert.deepEqual(reissue.params.doc_ids, ['d1']);
  // Core answers with a Read handle; its Hello comes before the map entry.
  w.greet('d1', 62, { access: 'read' });
  w.setMap('d1', { note_id: 'd1', handle: 62, nonce: reissue.params.nonce });
  w.host.ack(reissue, { status: 'ok' });
  const d1 = w.store.resolve('notes', 'd1');
  assert.equal(d1.hasShelved(), true);
  assert.equal(d1.handle, null);
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [62]);
  assert.equal(w.client.handles.has(62), false, 'not held by anyone');
  assert.equal(w.docs.state('d1').helloTimer, null, 'no Hello timer outlives a Hello heard in the claim');
});

test('a hidden document whose stale source save is set aside keeps only that version: its handle, content and title go', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  a.editSourceDraft('# mine', 'sha', '# theirs');
  a.saveSourceDraft();
  const [apply] = w.t.take('apply_markdown');
  w.show('b');
  w.t.deliver({ kind: 'written', handle: 11, seq: apply.seq, error: 'stale' });
  await tick();
  assert.equal(a.sourceDraft?.state, 'refused');
  assert.deepEqual(w.t.take('leave').map((f) => f.handle), [11]);
  assert.equal(a.handle, null);
  assert.equal(a.ready, false);
  assert.equal(a.ydoc.getText('title').toString(), '', 'the current note is not kept');
  assert.equal(a.shelvedTitle(), 'Note', 'the version set aside keeps its own title');
});

test('a version set aside is copied under its own title, not the current note\'s', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a', 'Mine ');
  w.show('b');
  w.openAndGreet('b', 12);
  w.t.take();
  w.reconnect();
  const openA = w.t.take('open').find((f) => f.docId === 'a');
  w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 31, access: 'read' });
  w.greet('a', 31, { access: 'read' });
  const a = w.store.resolve('notes', 'a');
  assert.equal(a.hasShelved(), true);
  w.show('a');
  const renamed = coreDoc();
  renamed.getText('title').delete(0, 4);
  renamed.getText('title').insert(0, 'Renamed');
  w.openAndGreet('a', 32, { core: renamed });
  assert.equal(a.title(), 'Renamed');
  assert.equal(a.shelvedTitle(), 'Mine Note');
});

test('a HandleLimit wait holds no document once the session ends', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a');
  w.show('b');
  const [openB] = w.t.take('open').filter((f) => f.docId === 'b');
  w.t.deliver({ kind: 'open_refused', requestId: openB.requestId, reason: 'handle_limit' });
  assert.equal(w.store.settleListeners.size, 1, 'waiting for a to let its handle go');
  w.store.endSession();
  assert.equal(w.store.settleListeners.size, 0);
});

test('a late answer to a closed panel\'s Open never touches the document the next panel took over', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 21);
  w.edit('a', 'unsaved ');
  w.t.take();
  w.reconnect();
  const [old] = w.t.take('open');
  await w.reopenPanel();
  const [mine] = w.t.take('open').filter((f) => f.docId === 'a');
  assert.ok(mine, 'the next panel asks for the document it took over');
  assert.notEqual(mine.panelEpoch, old.panelEpoch);
  // The closed panel's request is refused only now.
  w.t.deliver({ kind: 'open_refused', requestId: old.requestId, reason: 'unavailable' });
  const entry = w.store.resolve('notes', 'a');
  assert.equal(entry.hasShelved(), false, 'nothing set aside by an answer to a closed panel');
  w.t.deliver({ kind: 'opened', requestId: mine.requestId, handle: 31, access: 'write' });
  w.greet('a', 31);
  const sent = w.t.take();
  assert.deepEqual(sent.filter((f) => f.kind === 'leave'), [], 'the new handle is kept');
  assert.ok(sent.some((f) => f.kind === 'update' && f.handle === 31), 'the unsaved edit is sent on it');
});

test('logout counts the text the editor has not handed over yet, and "Wait for save" writes it', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  let typed = '# Note\n\nlast words';
  // Typed in source mode; the editor's debounce has not run.
  const leaveSource = a.addDraftSource(() => a.editSourceDraft(typed, 'sha', '# Note'));
  assert.equal(w.store.hasUnsaved(), true, 'the page-leave guard sees it');
  const { confirmLogout } = await import('./logout-guard.js');
  const decision = confirmLogout(w.store);
  for (let i = 0; i < 50 && !document.querySelector('tf-window'); i += 1) await tick();
  const win = document.querySelector('tf-window');
  assert.ok(win, 'the dialog asks');
  typed = '# Note\n\nlast words, and more';
  win.dispatchEvent(new CustomEvent('action', { detail: { action: 'wait' } }));
  const [apply] = w.t.take('apply_markdown');
  assert.equal(apply?.text, typed, 'the save the user asked for leaves');
  // The source view reads the note again once a save starts.
  leaveSource();
  w.t.deliver({ kind: 'written', handle: 11, seq: apply.seq });
  assert.equal(await decision, true);
});

// Regression (round 23 #1): the dialog had a backdrop of its own and ignored
// how the window went. Escape left the backdrop, and Escape while waiting for
// the save logged the user out once the save finished.
test('leaving the logout dialog without a choice keeps the session, also while the save is awaited', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  a.addDraftSource(() => a.editSourceDraft('# Note\n\nlast words', 'sha', '# Note'));
  const { confirmLogout } = await import('./logout-guard.js');
  const decision = confirmLogout(w.store);
  for (let i = 0; i < 50 && !document.querySelector('tf-window'); i += 1) await tick();
  const win = document.querySelector('tf-window');
  win.dispatchEvent(new CustomEvent('action', { detail: { action: 'wait' } }));
  const [apply] = w.t.take('apply_markdown');
  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
  w.t.deliver({ kind: 'written', handle: 11, seq: apply.seq });
  assert.equal(await decision, false, 'the save finished after the user left the dialog');
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(document.querySelector('tf-window, .tf-window-backdrop'), null);
});

// The shim clears the stored token too; the tests keep theirs.
function endSessionNow(ApiBinary) {
  const realLocal = globalThis.localStorage;
  globalThis.localStorage = { getItem: () => null, setItem: () => {}, removeItem: () => {} };
  try {
    ApiBinary.clearSession();
  } finally {
    globalThis.localStorage = realLocal;
  }
}

// Regression (round 24 #1): the session ending while the save was awaited
// emptied the store, which resolved the wait before the dialog heard of the
// change, so the logout went on and ended the next user's session.
test('a session change while the save is awaited cancels the logout', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  a.addDraftSource(() => a.editSourceDraft('# Note\n\nlast words', 'sha', '# Note'));
  const { confirmLogout } = await import('./logout-guard.js');
  const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
  // As on the page: the store hears of a session change before the dialog does.
  const offStore = ApiBinary.onSessionChange(() => w.store.endSession());
  try {
    const decision = confirmLogout(w.store);
    for (let i = 0; i < 50 && !document.querySelector('tf-window'); i += 1) await tick();
    document.querySelector('tf-window').dispatchEvent(new CustomEvent('action', { detail: { action: 'wait' } }));
    endSessionNow(ApiBinary);
    assert.ok(!document.querySelector('tf-window, .tf-window-backdrop'), 'the dialog goes at once');
    assert.equal(await decision, false, 'the emptied store is no saved logout');
  } finally {
    offStore();
  }
});

// Regression (round 24 #2): after "Discard changes" the dialog stopped
// listening for the session change before the logout made it, and its title
// stayed over the login screen for the closing animation.
test('the logout\'s own session change takes the dialog away before the login screen shows', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.open = false;
  w.edit('a', 'Bank meeting ');
  const { confirmLogout } = await import('./logout-guard.js');
  const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
  const decision = confirmLogout(w.store);
  for (let i = 0; i < 50 && !document.querySelector('tf-window'); i += 1) await tick();
  document.querySelector('tf-window').dispatchEvent(new CustomEvent('action', { detail: { action: 'discard' } }));
  assert.equal(await decision, true);
  // What app.js does next: end the session, then draw the login screen.
  endSessionNow(ApiBinary);
  assert.ok(!document.querySelector('tf-window, .tf-window-backdrop'), 'no window or backdrop over the login screen');
  assert.doesNotMatch(document.body.textContent, /Bank meeting/);
});

test('a version set aside by a Reset takes the source draft with it: never written later, copied and discarded whole', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a', 'Mine ');
  const a = w.store.resolve('notes', 'a');
  a.editSourceDraft('# mine', 'sha', '# Note');
  w.show('b');
  w.t.take();
  w.t.deliver({ kind: 'reset', handle: 11 });
  assert.equal(a.sourceDraft?.state, 'refused', 'one version: the source text is set aside too');
  w.greet('a', 11);
  await tick();
  assert.deepEqual(w.t.take('apply_markdown'), [], 'nothing set aside is written by itself');
  const copied = a.shelvedText();
  assert.match(copied, /Mine Note/);
  assert.match(copied, /# mine/);
  a.discardShelved();
  assert.equal(a.hasShelved(), false);
  assert.equal(a.sourceDraft, null);
});

test('a hidden source draft whose recovery is refused keeps only the version set aside: no content, title or readiness stays', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.t.take();
  const a = w.store.resolve('notes', 'a');
  a.editSourceDraft('# offline', 'sha', '# Note');
  w.t.open = false;
  w.t.lifeCb('closed');
  w.host.conn = false;
  w.docs.epochEnded();
  w.show('b');
  w.t.open = true;
  w.t.lifeCb('open');
  w.host.conn = true;
  w.host.epochV += 1;
  w.docs.shellApplied();
  const openA = w.t.take('open').find((f) => f.docId === 'a');
  w.t.deliver({ kind: 'open_refused', requestId: openA.requestId, reason: 'unavailable' });
  assert.equal(a.hasShelved(), true);
  assert.equal(a.ready, false);
  assert.equal(a.ydoc.getText('title').toString(), '', 'the current note is not kept');
  assert.equal(a.shelvedTitle(), 'Note');
});

test('the logout dialog copies a version set aside under its own title', async () => {
  const w = await world({ collection: new Map([['a', { writable: true }], ['b', { writable: true }]]) });
  w.show('a');
  w.openAndGreet('a', 11);
  w.edit('a', 'Mine ');
  w.show('b');
  w.openAndGreet('b', 12);
  w.t.take();
  w.reconnect();
  const openA = w.t.take('open').find((f) => f.docId === 'a');
  w.t.deliver({ kind: 'opened', requestId: openA.requestId, handle: 31, access: 'read' });
  w.greet('a', 31, { access: 'read' });
  w.show('a');
  const renamed = coreDoc();
  renamed.getText('title').delete(0, 4);
  renamed.getText('title').insert(0, 'Renamed');
  w.openAndGreet('a', 32, { core: renamed });
  const copied = [];
  const realClipboard = Object.getOwnPropertyDescriptor(globalThis.navigator, 'clipboard');
  Object.defineProperty(globalThis.navigator, 'clipboard', {
    configurable: true, value: { writeText: async (text) => { copied.push(text); } },
  });
  try {
    const { confirmLogout } = await import('./logout-guard.js');
    const decision = confirmLogout(w.store);
    for (let i = 0; i < 50 && !document.querySelector('tf-window'); i += 1) await tick();
    const win = document.querySelector('tf-window');
    win.dispatchEvent(new CustomEvent('action', { detail: { action: 'copy' } }));
    await tick();
    assert.match(copied[0] ?? '', /Mine Note/);
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    assert.equal(await decision, false);
  } finally {
    if (realClipboard) Object.defineProperty(globalThis.navigator, 'clipboard', realClipboard);
    else delete globalThis.navigator.clipboard;
  }
});
