// =============================================================================
// File: modules/addon-app.test.js
// Description: Tests for the addon panel host: overlay-slot detection, the
// ordered UiChannelEnvelope stream (freshness gate, acks keyed by the envelope
// correlation id, optimistic edits settled by intent), resync on a gap, on
// PatchRejected, on Core's PanelReset and on reconnect, and that a click while
// disconnected sends nothing.
//
// addon-app.js imports sibling modules by absolute `/js/...` specifiers (browser
// import-map paths). We register a tiny resolver hook that maps `/js/` to the
// www root so the module graph loads under Node.
// =============================================================================

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { pathToFileURL } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = fileURLToPath(import.meta.url);
// www root is two levels up from js/modules/.
const WWW_ROOT = pathResolve(dirname(here), '..', '..');

// Inline resolver hook: rewrite `/js/...` absolute browser specifiers to file
// URLs under the www root. Registered as a data: module so we need no extra file.
const hookSource = `
  const WWW_ROOT_URL = ${JSON.stringify(pathToFileURL(WWW_ROOT + '/').href)};
  export async function resolve(specifier, context, nextResolve) {
    if (specifier.startsWith('/js/')) {
      return { url: new URL('.' + specifier, WWW_ROOT_URL).href, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  }
`;
register('data:text/javascript,' + encodeURIComponent(hookSource), import.meta.url);

// addon-app.js transitively imports codec.js, whose module scope eagerly kicks
// off `codecReady = (async () => await initWasm())()` - a WASM fetch that
// rejects in the Node test env. Drain that pending rejection before running
// tests so it does not surface as an after-the-fact "async activity" failure.
// The predicate under test does not depend on the codec being ready.
// SlotManager.observe() watches the shell; the harness leaves the observer on window.
if (typeof globalThis.MutationObserver !== 'function') globalThis.MutationObserver = window.MutationObserver;

globalThis.addEventListener?.('unhandledrejection', (e) => e.preventDefault?.());
process.on('unhandledRejection', () => {});

const {
  default: AddonAppScreen,
  isOverlaySlot,
  startSession,
  handleSlotContent,
  sendAction,
  stringifyWithBigInt,
  chordFromEvent,
  isBindableChord,
  uiPersistKey,
  __collectionPartitionsForTest,
  __setSessionForTest,
} = await import('./addon-app.js');
const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { keepSessionToken } = await import('../protocol/session-token.js');
const { dismissToast } = await import('../utils.js');
const { I18n } = await import('../i18n.js');
await import('../protocol/codec.js')
  .then((m) => m.codecReady)
  .catch(() => {});

test('isOverlaySlot: modal semantics is overlay', () => {
  assert.equal(isOverlaySlot({ id: 'add_camera', semantics: 'modal' }), true);
});

test('isOverlaySlot: drawer/sheet/popover semantics are overlay', () => {
  assert.equal(isOverlaySlot({ id: 'd', semantics: 'drawer' }), true);
  assert.equal(isOverlaySlot({ id: 's', semantics: 'sheet' }), true);
  assert.equal(isOverlaySlot({ id: 'p', semantics: 'popover' }), true);
});

test('isOverlaySlot: Hidden visibility (object form) is overlay', () => {
  assert.equal(
    isOverlaySlot({ id: 'x', semantics: 'custom', visibility: { kind: 'hidden' } }),
    true,
  );
});

test('isOverlaySlot: Hidden visibility (defensive string form) is overlay', () => {
  assert.equal(isOverlaySlot({ id: 'x', semantics: 'custom', visibility: 'hidden' }), true);
});

test('isOverlaySlot: main_content + always visibility is NOT overlay', () => {
  assert.equal(
    isOverlaySlot({ id: 'main_content', semantics: 'main_content', visibility: { kind: 'always' } }),
    false,
  );
});

test('isOverlaySlot: tab_pane / side_panel / toast are NOT overlay by semantics', () => {
  assert.equal(isOverlaySlot({ id: 't', semantics: 'tab_pane' }), false);
  assert.equal(isOverlaySlot({ id: 'sp', semantics: 'side_panel' }), false);
  assert.equal(isOverlaySlot({ id: 'to', semantics: 'toast' }), false);
});

test('isOverlaySlot: conditional visibility is NOT overlay (only hidden is)', () => {
  assert.equal(
    isOverlaySlot({ id: 'c', semantics: 'custom', visibility: { kind: 'conditional', path: {} } }),
    false,
  );
});

test('isOverlaySlot: missing/invalid decl is not overlay', () => {
  assert.equal(isOverlaySlot(null), false);
  assert.equal(isOverlaySlot(undefined), false);
  assert.equal(isOverlaySlot('main'), false);
  assert.equal(isOverlaySlot({ id: 'only-id' }), false);
});

test('handleSlotContent forwards decoded.stateOverlay to SlotManager', () => {
  const overlay = [{ path: { segments: [{ kind: 'key', value: 'visible' }] }, value: false }];
  let captured = null;
  __setSessionForTest({
    slotManager: {
      handleSlotContent(arg) {
        captured = arg;
      },
    },
  });
  try {
    handleSlotContent({ slotId: 'wizard', fragment: { foo: 1 }, stateOverlay: overlay });
  } finally {
    __setSessionForTest(null);
  }
  assert.deepEqual(captured, {
    slot_id: 'wizard',
    fragment: { foo: 1 },
    state_overlay: overlay,
    basis: undefined,
  });
});

test('handleSlotContent: missing stateOverlay forwards undefined (not an error)', () => {
  let captured = null;
  __setSessionForTest({
    slotManager: {
      handleSlotContent(arg) {
        captured = arg;
      },
    },
  });
  try {
    handleSlotContent({ slotId: 's', fragment: { foo: 1 } });
  } finally {
    __setSessionForTest(null);
  }
  assert.equal(captured.slot_id, 's');
  assert.equal(captured.state_overlay, undefined);
});

test('stringifyWithBigInt: safe-range BigInt serializes as Number', () => {
  const json = stringifyWithBigInt({ __panel_epoch: 3n, note_id: 'n1' });
  assert.deepEqual(JSON.parse(json), { __panel_epoch: 3, note_id: 'n1' });
});

test('stringifyWithBigInt: out-of-range BigInt serializes as decimal string', () => {
  const big = 9007199254740993n; // MAX_SAFE_INTEGER + 2 - not representable as Number
  const json = stringifyWithBigInt({ v: big, neg: -9007199254740993n });
  assert.deepEqual(JSON.parse(json), { v: '9007199254740993', neg: '-9007199254740993' });
});

test('stringifyWithBigInt: nested params and plain values pass through', () => {
  const json = stringifyWithBigInt({ a: [1n, 'x', { b: 2n }], c: true, d: null });
  assert.deepEqual(JSON.parse(json), { a: [1, 'x', { b: 2 }], c: true, d: null });
});

// ---- a live panel over a fake connection ----

const ON = [{ kind: 'key', value: 'on' }];
const TITLE = [{ kind: 'key', value: 'title' }];

const TAG = {
  PANEL_SHELL: 0x0102, PANEL_RESET: 0x0106, SLOT_CONTENT: 0x0110, SLOT_SHOW: 0x0112,
  STATE_PATCH: 0x0121, ACTION_ACK: 0x0131,
};

// The wasm surface addon-app uses. Encoders return readable frame objects;
// the "bytes" of an incoming envelope are the decoded envelope itself.
const fakeWasm = {
  encodeUiPanelOpen: (addonId, panelId, _locale, _theme, _w, _h, resumeJson) => {
    const resume = resumeJson === undefined ? {} : JSON.parse(resumeJson);
    return {
      kind: 'open', addonId, panelId,
      cursorsJson: resume.cursors && JSON.stringify(resume.cursors),
      ui: resume.ui,
    };
  },
  encodeUiPanelClose: (addonId, panelId, epoch, openIntent) => ({ kind: 'close', addonId, panelId, epoch, openIntent }),
  encodeUiAction: (addonId, panelId, epoch, actionId, paramsJson) => ({ kind: 'action', epoch, actionId, paramsJson }),
  encodeUiServerCall: (addonId, panelId, epoch, name) => ({ kind: 'server_call', epoch, name }),
  messageKind: () => ({ META_HEARTBEAT: 0 }),
  encodeEnvelopeDirect: (corr, _seq, _kind, body) => ({ corr, body, length: 16 }),
  decodeUiEnvelope: (env) => env,
};

// The parts of BinaryWsClient addon-app touches: correlation counter, pending
// map, raw send and the unsolicited listener list.
function fakeClient() {
  const listeners = new Set();
  return {
    connected: true,
    pending: new Map(),
    sent: [],
    _corr: 100n,
    nextCorrelationId() { this._corr += 1n; return this._corr; },
    takeSequence() { return 1; },
    _send(frame) { this.sent.push(frame); },
    // `sendFails`: the transport refuses the write (a socket closing).
    sendFails: false,
    sendOnce(frame) {
      this.sent.push(frame);
      return this.sendFails ? Promise.reject(new Error('transport not connected')) : Promise.resolve();
    },
    addUnsolicitedListener(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    push(env, envelope = {}) {
      for (const fn of [...listeners]) fn({ envelope, body: { _variant: 'UiChannelEnvelope', value: env } });
    },
    kinds() { return this.sent.map((f) => f.body.kind); },
  };
}

const tick = () => new Promise((r) => setTimeout(r, 0));

// Opens a panel the way show() does (after the codec and the transport are
// ready) and delivers its PanelShell. Returns the session and the fake world.
async function openLivePanel({
  slots = [], initial = [{ path: ON, value: false }, { path: TITLE, value: 'Old' }], shellExtra = {}, wasm = fakeWasm,
  keepCollections = false, deferShell = false,
} = {}) {
  // Collections outlive a panel session for the page lifetime; each test
  // starts with none unless it checks that reuse.
  if (!keepCollections) __collectionPartitionsForTest.clear();
  // Only the panel host is replaced: the toast container lives beside it.
  document.getElementById('main')?.remove();
  document.body.insertAdjacentHTML('beforeend', '<main id="main"><div class="addon-app-shell"></div></main>');
  const client = fakeClient();
  const lifecycle = [];
  const realClient = ApiBinary.client;
  const realOnLifecycle = ApiBinary.onLifecycle;
  ApiBinary.client = async () => client;
  ApiBinary.onLifecycle = (cb) => { lifecycle.push(cb); return () => lifecycle.splice(lifecycle.indexOf(cb), 1); };
  const s = startSession({ addonId: 'a', panelId: 'p', wasm, client });
  let msgId = 0;
  const world = {
    s,
    client,
    lifecycle,
    nextMsgId: () => ++msgId,
    resetMsgIds: () => { msgId = 0; },
    deliver(payload, { correlationId = 0, basisSeq = null, msgIdOverride } = {}) {
      const id = msgIdOverride ?? world.nextMsgId();
      client.push({ msgId: id, correlationId, basisSeq, payload: { addonId: 'a', panelId: 'p', ...payload } });
    },
    shell({ epoch = 7, correlationId = client.sent.at(-1).corr, initial: state = initial } = {}) {
      world.deliver({
        tag: TAG.PANEL_SHELL, panelEpoch: epoch, layout: null, slots, initialState: state, ...shellExtra,
      }, { correlationId, basisSeq: correlationId });
    },
    close() {
      AddonAppScreen.unmount();
      ApiBinary.client = realClient;
      ApiBinary.onLifecycle = realOnLifecycle;
    },
  };
  // `deferShell`: the caller delivers the shell itself (inside a Batch).
  if (deferShell) return world;
  world.shell();
  assert.equal(s.awaitingShell, false, 'the shell answering our PanelOpen opens the panel');
  return world;
}

function ackOf(intent, status, extra = {}) {
  return [{ tag: TAG.ACTION_ACK, panelEpoch: 7, actionId: 'set_on', status, ...extra }, { correlationId: intent, basisSeq: intent }];
}

test('startSession sends PanelOpen and the matching PanelShell builds the store', async () => {
  const w = await openLivePanel();
  try {
    assert.deepEqual(w.client.kinds(), ['open']);
    assert.equal(w.s.store.read(ON), false);
    assert.equal(w.s.panelEpoch, 7);
  } finally {
    w.close();
  }
});

test('ok ack through the envelope stream settles the edit and times the ack', async () => {
  const { actionPerf } = await import('../sdk-runtime/action-perf.js');
  actionPerf.reset();
  const w = await openLivePanel();
  try {
    const intent = sendAction('a', 'p', 7, 'set_on', { value: true }, { edits: [{ path: ON, value: true }] });
    assert.equal(w.s.store.read(ON), true, 'optimistic value at once');
    assert.equal(w.s.acks.size, 1);
    w.deliver(...ackOf(intent, 'ok'));
    assert.equal(w.s.acks.size, 0);
    assert.equal(w.s.store._pending.size, 0);
    assert.equal(w.s.store.read(ON), true);
    assert.equal(w.client.pending.has(intent.toString()), false, 'the routing entry is gone');
    const snap = actionPerf.snapshot();
    assert.equal(snap.metrics.ack.count, 1);
    assert.equal(snap.recent.at(-1).status, 'ok');
    assert.equal(snap.recent.at(-1).actionId, 'set_on');
  } finally {
    w.close();
    actionPerf.reset();
  }
});

test('a failed ack restores the server value; a superseded one keeps the edit and stays quiet', async () => {
  const w = await openLivePanel();
  const warned = [];
  const realWarn = console.warn;
  console.warn = (...args) => warned.push(args.map(String).join(' '));
  try {
    const failed = sendAction('a', 'p', 7, 'set_on', {}, { edits: [{ path: ON, value: true }] });
    w.deliver(...ackOf(failed, 'error'));
    assert.equal(w.s.store.read(ON), false, 'error reverts');
    assert.equal(warned.length, 1);
    assert.match(warned[0], /set_on/);

    const superseded = sendAction('a', 'p', 7, 'rename', {}, { edits: [{ path: TITLE, value: 'Mine' }] });
    w.deliver(...ackOf(superseded, 'rejected', { errorCode: 0x1207 }));
    assert.equal(w.s.store.read(TITLE), 'Mine', 'superseded does not revert');
    assert.equal(w.s.store._pending.size, 0);
    assert.equal(warned.length, 1, 'no failure log for a superseded action');
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('an error frame on the action correlation reverts; a closed transport leaves the edit', async () => {
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const refused = sendAction('a', 'p', 7, 'set_on', {}, { edits: [{ path: ON, value: true }] });
    w.client.pending.get(refused.toString()).reject(new Error('protocol error BadRequest: epoch mismatch'));
    assert.equal(w.s.store.read(ON), false);

    const lost = sendAction('a', 'p', 7, 'set_on', {}, { edits: [{ path: ON, value: true }] });
    w.client.pending.get(lost.toString()).reject(new Error('transport closed: reset'));
    assert.equal(w.s.store.read(ON), true);
    assert.equal(w.s.acks.size, 0);
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('an older-basis slot message is dropped for the slot the action came from', async () => {
  const w = await openLivePanel({ slots: [{ id: 'editor', semantics: 'main_content' }] });
  try {
    const applied = [];
    w.s.slotManager.handleSlotContent = (arg) => applied.push(arg);
    const intent = sendAction('a', 'p', 7, 'switch', {}, { slotId: 'editor' });
    w.deliver({ tag: TAG.SLOT_CONTENT, panelEpoch: 7, slotId: 'editor', fragment: { tag: 1 } }, { basisSeq: intent - 1n });
    assert.equal(applied.length, 0, 'a tick computed before the click is stale');
    w.deliver({ tag: TAG.SLOT_CONTENT, panelEpoch: 7, slotId: 'editor', fragment: { tag: 2 } }, { correlationId: intent, basisSeq: intent });
    assert.equal(applied.length, 1);
    assert.equal(applied[0].basis, intent);
    w.deliver({ tag: TAG.SLOT_CONTENT, panelEpoch: 7, slotId: 'editor', fragment: { tag: 3 } }, { basisSeq: intent - 1n });
    assert.equal(applied.length, 1, 'still stale after the action answered');
  } finally {
    w.close();
  }
});

test('a gap in msg_id reopens the panel and keeps the DOM until the new shell', async () => {
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  try {
    const shell = document.querySelector('.addon-app-shell');
    const before = shell.innerHTML;
    w.nextMsgId(); // one message lost on the wire
    w.deliver({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId: 'main' });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);
    assert.equal(w.client.sent[1].body.epoch, 7n);
    assert.equal(w.s.awaitingShell, true);
    assert.equal(shell.innerHTML, before, 'the old panel stays on screen');

    w.deliver({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId: 'main' });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open'], 'no second resync while waiting');
    w.shell({ epoch: 8 });
    assert.equal(w.s.awaitingShell, false);
    assert.equal(w.s.panelEpoch, 8);
  } finally {
    w.close();
  }
});

test('a shell answering an older PanelOpen is ignored while the new one is awaited', async () => {
  const w = await openLivePanel();
  try {
    const firstOpen = w.client.sent[0].corr;
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7, newPanelEpoch: 0 });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open'], 'PanelReset resyncs');
    w.shell({ epoch: 9, correlationId: firstOpen });
    assert.equal(w.s.awaitingShell, true);
    w.shell({ epoch: 10 });
    assert.equal(w.s.panelEpoch, 10);
  } finally {
    w.close();
  }
});

test('a PanelReset while awaiting the shell reopens the panel; a reset of another panel does not', async () => {
  const w = await openLivePanel();
  try {
    // A gap starts a resync: PanelClose of epoch 7, then a new PanelOpen.
    w.nextMsgId();
    w.deliver({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId: 'main' });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);
    assert.equal(w.s.awaitingShell, true);
    const droppedOpen = w.client.sent.at(-1).corr;

    // Another panel's reset on the same connection is not ours.
    w.deliver({ tag: TAG.PANEL_RESET, panelId: 'q', newPanelEpoch: 11 });
    w.deliver({ tag: TAG.PANEL_RESET, addonId: 'b', newPanelEpoch: 12 });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);

    // Core overflowed: the shell of our open was dropped and only the reset came.
    w.deliver({ tag: TAG.PANEL_RESET, newPanelEpoch: 13 });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'close', 'open'],
      'the replaced open is closed by its intent: its epoch is not known yet');
    const cancel = w.client.sent.at(-2).body;
    assert.equal(cancel.epoch, 0n);
    assert.equal(cancel.openIntent, BigInt(droppedOpen));
    assert.equal(w.s.awaitingShell, true);
    assert.notEqual(w.client.sent.at(-1).corr, droppedOpen);
    assert.equal(w.client.pending.has(droppedOpen.toString()), false, 'the superseded open is forgotten');

    // A late shell of the replaced open is ignored.
    w.shell({ epoch: 13, correlationId: droppedOpen });
    assert.equal(w.s.awaitingShell, true);

    w.shell({ epoch: 14 });
    assert.equal(w.s.awaitingShell, false);
    assert.equal(w.s.panelEpoch, 14);
  } finally {
    w.close();
  }
});

test('a rejected StatePatch resyncs the panel', async () => {
  const w = await openLivePanel();
  try {
    w.deliver({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 5, newRevision: 6, ops: [] });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);
  } finally {
    w.close();
  }
});

test('reconnect: lifecycle open sends PanelClose + PanelOpen and the next connection restarts msg_id', async () => {
  const w = await openLivePanel();
  try {
    w.client.connected = false; // the transport drops ...
    assert.equal(sendAction('a', 'p', 7, 'set_on', {}, {}), null);
    w.client.connected = true; // ... and the client reconnects
    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);
    assert.equal(w.client.sent[1].body.epoch, 7n, 'the old panel epoch is closed');
    assert.ok(w.client.sent[2].corr > w.client.sent[0].corr, 'intents keep growing');
    w.resetMsgIds();
    w.shell({ epoch: 11 });
    assert.equal(w.s.panelEpoch, 11, 'msg_id 1 of the new connection is not a gap');
  } finally {
    w.close();
  }
});

test('a click while disconnected sends nothing, edits nothing and says so', async () => {
  const w = await openLivePanel();
  try {
    w.client.connected = false;
    const message = I18n.t('addon.action_not_sent');
    dismissToast(message, 'warning');
    const intent = sendAction('a', 'p', 7, 'set_on', {}, { edits: [{ path: ON, value: true }] });
    assert.equal(intent, null);
    assert.deepEqual(w.client.kinds(), ['open'], 'nothing sent and nothing queued');
    assert.equal(w.s.store.read(ON), false, 'no optimistic edit for an action that never left');
    assert.equal(w.s.acks.size, 0);
    const shown = [...document.querySelectorAll('.toast.toast-warning')].map((t) => t.textContent);
    assert.deepEqual(shown, [message]);
  } finally {
    w.close();
  }
});

// A Debounce whose `then` saves the title the user typed.
function debouncedSave(ms) {
  return {
    kind: 'local',
    action: { kind: 'debounce', ms, then: { kind: 'backend', action_id: 'save', params: { field: 'title' } } },
  };
}

test('leaving the panel sends the waiting debounced save and closes the panel only after its ack', async () => {
  const w = await openLivePanel();
  try {
    w.s.executor.run(debouncedSave(5000), null, { boundEdits: [{ path: TITLE, value: 'Typed' }] });
    assert.deepEqual(w.client.kinds(), ['open']);
    AddonAppScreen.unmount();
    assert.deepEqual(w.client.kinds(), ['open', 'action'], 'the last keystrokes leave before the close');
    const save = w.client.sent.at(-1);
    assert.equal(JSON.parse(save.body.paramsJson).field, 'title');
    // Core would refuse the save if the panel closed while it waited in its lane.
    w.deliver(...ackOf(save.corr, 'ok'));
    assert.deepEqual(w.client.kinds(), ['open', 'action', 'close']);
    assert.equal(w.client.sent.at(-1).body.epoch, 7n);
  } finally {
    w.close();
  }
});

test('leaving the panel while disconnected promises no send: nothing is held and the edit is reported unsaved', async () => {
  const w = await openLivePanel();
  try {
    for (const key of ['addon.edit_held', 'addon.edit_not_saved', 'addon.action_not_sent']) dismissToast(I18n.t(key), 'warning');
    w.client.connected = false;
    w.s.executor.run(debouncedSave(5000), null, { boundEdits: [{ path: TITLE, value: 'Typed' }] });
    AddonAppScreen.unmount();
    assert.ok(!w.client.kinds().includes('action'), 'the edit is not sent');
    assert.equal(w.s.heldActions.size, 0, 'nothing held for a shell that will never come');
    assert.deepEqual(toastsOf('warning'), [I18n.t('addon.edit_not_saved')]);
  } finally {
    w.close();
    dismissToast(I18n.t('addon.edit_not_saved'), 'warning');
  }
});

test('a debounced save firing during a resync waits for the new shell; other actions are still refused', async () => {
  const w = await openLivePanel();
  try {
    w.s.executor.run(debouncedSave(10), null, { boundEdits: [{ path: TITLE, value: 'Typed' }] });
    w.nextMsgId(); // a gap: the panel reopens
    w.deliver({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId: 'main' });
    assert.equal(w.s.awaitingShell, true);
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(sendAction('a', 'p', 7, 'set_on', {}), null, 'an ordinary action is not queued');
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open'], 'nothing leaves while the panel reopens');
    w.shell({ epoch: 8 });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'action'], 'only the held save, once');
    assert.equal(w.s.store.read(TITLE), 'Typed', 'its edit lands in the new shell');
    assert.equal(w.s.acks.size, 1);
  } finally {
    w.close();
  }
});

test('a debounced edit typed while disconnected is held with one toast and sent once after the reconnect', async () => {
  const w = await openLivePanel();
  try {
    const message = I18n.t('addon.edit_held');
    dismissToast(message, 'warning');
    dismissToast(I18n.t('addon.action_not_sent'), 'warning');
    w.client.connected = false;
    for (const cb of w.lifecycle) cb({ type: 'disconnected' });
    // Keystrokes into one field (one handler): each fires the debounce, the
    // newest edit wins. 'Typed' fires during the next connection's handshake
    // (the transport is up, the new shell is not); 'Typed!' still waits on
    // its debounce when the shell arrives.
    const save = debouncedSave(40);
    for (const value of ['T', 'Typ', 'Typed', 'Typed!']) {
      if (value === 'Typed') w.client.connected = true;
      w.s.executor.run(save, null, { boundEdits: [{ path: TITLE, value }] });
      if (value !== 'Typed!') await new Promise((r) => setTimeout(r, 80));
    }
    assert.deepEqual(w.client.kinds(), ['open'], 'nothing leaves under the old epoch');
    // A repeated toast would carry a "× 2" counter in its text.
    assert.deepEqual(toastsOf('warning'), [message], 'one toast at once, not per keystroke and not "not sent"');

    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    w.resetMsgIds();
    w.shell({ epoch: 11 });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'action'], 'the held edit, once');
    assert.equal(w.client.sent.at(-1).body.epoch, 11n, 'sent under the new epoch');
    assert.equal(w.s.store.read(TITLE), 'Typed!', 'the waiting debounce merged into the hold: its newer edit');
    await new Promise((r) => setTimeout(r, 80));
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'action'], 'and its timer sends nothing more');
  } finally {
    w.close();
  }
});

test('a nested debounce leaves once with its newest edit, at the reconnect and when the panel is left', async () => {
  const w = await openLivePanel();
  try {
    for (const key of ['addon.edit_held', 'addon.edit_not_saved', 'addon.action_not_sent']) dismissToast(I18n.t(key), 'warning');
    const save = { kind: 'backend', action_id: 'save', params: {} };
    const inner = { kind: 'local', action: { kind: 'debounce', ms: 200, then: save } };
    // Two independent outer Debounces leading to the same inner one.
    const outerA = { kind: 'local', action: { kind: 'debounce', ms: 10, then: inner } };
    const outerB = { kind: 'local', action: { kind: 'debounce', ms: 10, then: inner } };
    const titles = () => w.client.sent.filter((m) => m.body.kind === 'action').map((m) => JSON.parse(m.body.paramsJson).title);
    const type = async (outer, title, settle) => {
      w.s.executor.run(outer, { title });
      if (settle) await new Promise((r) => setTimeout(r, settle));
    };
    // B passed the outer wait and waits in the inner one; then 1 (A), 2 (B)
    // and the newest 3 (A again) wait in the outer ones.
    const typeEdits = async () => {
      await type(outerA, 'B', 50);
      await type(outerA, '1', 0);
      await type(outerB, '2', 0);
      await type(outerA, '3', 0);
    };
    w.client.connected = false;
    for (const cb of w.lifecycle) cb({ type: 'disconnected' });
    await type(outerA, 'A', 300);
    assert.equal(w.s.heldActions.size, 1, 'edit A is held offline');
    await typeEdits();
    w.client.connected = true;
    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    w.resetMsgIds();
    w.shell({ epoch: 11 });
    assert.deepEqual(titles(), ['3'], 'reconnect: one send, the newest edit');
    await new Promise((r) => setTimeout(r, 300));
    assert.deepEqual(titles(), ['3'], 'no older or later send from a timer');

    await typeEdits();
    AddonAppScreen.unmount();
    assert.deepEqual(titles(), ['3', '3'], 'leaving: one send, the newest edit');
    assert.deepEqual(toastsOf('warning'), [I18n.t('addon.edit_held')], 'nothing reported unsaved');
  } finally {
    w.close();
    dismissToast(I18n.t('addon.edit_held'), 'warning');
  }
});

test('sendAction failure log carries the action id, not the params', async () => {
  const w = await openLivePanel();
  const warned = [];
  const realWarn = console.warn;
  console.warn = (...args) => warned.push(args.map(String).join(' '));
  try {
    const intent = sendAction('a', 'p', 7, 'set_on', { value: 'secret text' }, {});
    w.client.pending.get(intent.toString()).reject(new Error('transport closed'));
  } finally {
    console.warn = realWarn;
    w.close();
  }
  assert.equal(warned.length, 1);
  assert.match(warned[0], /set_on/);
  assert.doesNotMatch(warned[0], /secret/);
});

// ---- P2a: local actions, commands, `__ui`, collections, shortcuts ----

const UI_TAB = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'tab' }];
const TAG_COMMAND = 0x0140;
const TAG_COLLECTION_DELTA = 0x0124;
const localSet = (path, value) => ({ kind: 'local', action: { kind: 'set_state', path, value } });

function toastsOf(kind) {
  return [...document.querySelectorAll(`.toast.toast-${kind}`)].map((t) => t.textContent);
}

test('Both: optimistic ops apply at once and a failed ack reverts them with the failure toast', async () => {
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    dismissToast(I18n.t('addon.action_failed'), 'error');
    // Through the renderer's runLocal: it applies the optimistic ops AND sends.
    await w.s.renderer.runLocal({
      kind: 'both', action_id: 'rename', params: { id: 1 },
      optimistic: [{ 0: TITLE, 1: { kind: 'set', value: 'New' } }],
      on_failure: { kind: 'toast' },
    }, null);
    assert.equal(w.s.store.read(TITLE), 'New');
    const frame = w.client.sent.at(-1);
    assert.equal(frame.body.actionId, 'rename');
    w.deliver(...ackOf(frame.corr, 'error'));
    assert.equal(w.s.store.read(TITLE), 'Old');
    assert.deepEqual(toastsOf('error').filter((t) => t === I18n.t('addon.action_failed')), [I18n.t('addon.action_failed')]);
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('an action cut off at the hard limit gets its own notice with the error code', async () => {
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const notice = I18n.t('addon.action_time_limit', { code: '0x1F03 AddonTimeout' });
    dismissToast(notice, 'error');
    await w.s.executor.run({ kind: 'backend', action_id: 'slow', params: {}, on_failure: { kind: 'revert_optimistic' } }, null);
    w.deliver(...ackOf(w.client.sent.at(-1).corr, 'error', { errorCode: 0x1F03 }));
    assert.ok(toastsOf('error').includes(notice));
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('include_state adds the named __ui values to the action params', async () => {
  const w = await openLivePanel({ shellExtra: { ui: { defaults: [{ path: UI_TAB, value: 'list' }], persist: [] } } });
  try {
    await w.s.executor.run({
      kind: 'backend', action_id: 'search', params: { q: 'x' }, include_state: [UI_TAB],
      on_failure: { kind: 'toast' },
    }, { page: 2 });
    assert.deepEqual(JSON.parse(w.client.sent.at(-1).body.paramsJson), { q: 'x', page: 2, '__ui.tab': 'list' });
  } finally {
    w.close();
  }
});

test('a held debounced save sends the include_state values of its trigger, not of the resend', async () => {
  const w = await openLivePanel({ shellExtra: { ui: { defaults: [{ path: UI_TAB, value: 'list' }], persist: [] } } });
  try {
    w.client.connected = false;
    w.s.executor.run({
      kind: 'local',
      action: {
        kind: 'debounce', ms: 5,
        then: { kind: 'backend', action_id: 'save', params: {}, include_state: [UI_TAB] },
      },
    }, null, { boundEdits: [{ path: TITLE, value: 'Typed' }] });
    // The user moves on before the edit could leave.
    await w.s.executor.run(localSet(UI_TAB, 'graph'));
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(w.client.kinds(), ['open']);
    w.client.connected = true;
    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    w.resetMsgIds();
    w.shell({ epoch: 11 });
    assert.equal(w.s.store.read(UI_TAB), 'graph');
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'action']);
    assert.deepEqual(JSON.parse(w.client.sent.at(-1).body.paramsJson), { '__ui.tab': 'list' });
  } finally {
    w.close();
  }
});

test('__ui survives a resync and a reconnect; defaults never overwrite a choice', async () => {
  const shellExtra = { ui: { defaults: [{ path: UI_TAB, value: 'list' }], persist: [] } };
  const w = await openLivePanel({ shellExtra });
  try {
    assert.equal(w.s.store.read(UI_TAB), 'list');
    await w.s.executor.run(localSet(UI_TAB, 'graph'));
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 8 });
    w.shell({ epoch: 8 });
    assert.equal(w.s.store.read(UI_TAB), 'graph', 'after resync');
    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    w.resetMsgIds();
    w.shell({ epoch: 9 });
    assert.equal(w.s.panelEpoch, 9);
    assert.equal(w.s.store.read(UI_TAB), 'graph', 'after reconnect');
  } finally {
    w.close();
  }
});

test('a resync sends the persisted __ui values with the open, never the others', async () => {
  const UI_SIDE = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'side' }];
  const shellExtra = {
    ui: {
      defaults: [{ path: UI_TAB, value: 'list' }, { path: UI_SIDE, value: true }],
      persist: [UI_TAB],
      persistShapes: [{ kind: 'enum', values: ['list', 'graph'] }],
    },
  };
  const w = await openLivePanel({ shellExtra });
  try {
    assert.equal(w.client.sent.at(-1).body.ui, undefined, 'nothing kept before the shell');
    await w.s.executor.run(localSet(UI_TAB, 'graph'));
    await w.s.executor.run(localSet(UI_SIDE, false));
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 8 });
    assert.deepEqual(w.client.kinds().at(-1), 'open');
    assert.deepEqual(w.client.sent.at(-1).body.ui, { '__ui.tab': 'graph' });
  } finally {
    w.close();
  }
});

test('the __ui persistence key separates server user, addon and panel', () => {
  const realGet = ApiBinary.getJwt;
  const jwt = (sub) => `x.${Buffer.from(JSON.stringify({ sub })).toString('base64url')}.y`;
  try {
    ApiBinary.getJwt = () => jwt('alice');
    const alice = uiPersistKey('notes', 'main');
    assert.match(alice, /alice/);
    ApiBinary.getJwt = () => jwt('bob');
    assert.notEqual(uiPersistKey('notes', 'main'), alice);
    ApiBinary.getJwt = () => jwt('alice');
    assert.notEqual(uiPersistKey('notes', 'other'), alice);
    assert.notEqual(uiPersistKey('rag', 'main'), alice);
    ApiBinary.getJwt = () => null;
    assert.match(uiPersistKey('notes', 'main'), /anonymous/);
  } finally {
    ApiBinary.getJwt = realGet;
  }
});

test('Command messages run without the freshness gate; initialCommands run after the shell', async () => {
  const w = await openLivePanel({
    slots: [{ id: 'editor', semantics: 'main_content' }],
    shellExtra: { initialCommands: [{ kind: 'toast', tone: 'success', title: 'Welcome' }] },
  });
  try {
    assert.ok(toastsOf('success').includes('Welcome'));
    const intent = sendAction('a', 'p', 7, 'x', {}, { slotId: 'editor' });
    w.deliver({ tag: TAG_COMMAND, panelEpoch: 7, command: { kind: 'toast', tone: 'warning', title: 'Late', body: 'still shown' } },
      { basisSeq: intent - 1n });
    assert.ok(toastsOf('warning').includes('Late - still shown'));
    w.deliver({ tag: TAG_COMMAND, panelEpoch: 7, command: { kind: 'hide_modal', slot_id: 'editor' } });
    assert.equal(w.s.slotManager.getSlotElement('editor').hidden || w.s.slotManager.getSlotElement('editor').hasAttribute('hidden')
      || w.s.slotManager.getSlotElement('editor').style.display === 'none', true);
  } finally {
    w.close();
  }
});

test('collection deltas apply across a new shell; a gap resyncs with the cursors', async () => {
  const w = await openLivePanel({ shellExtra: { collections: [{ id: 'notes', maxItems: 100 }] } });
  try {
    const coll = w.s.collections.get('notes');
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 3,
      upserts: [{ id: 'a', title: 'A' }], removes: [], reset: true, finalChunk: true,
    });
    assert.deepEqual(coll.query({}, null), { ids: ['a'], total: 1 });
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 5, seq: 6,
      upserts: [{ id: 'b' }], removes: [], reset: false, finalChunk: true,
    });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);
    assert.deepEqual(JSON.parse(w.client.sent.at(-1).body.cursorsJson), [{ collectionId: 'notes', seq: 3 }]);
    w.shell({ epoch: 8 });
    assert.equal(w.s.collections.get('notes'), coll, 'the collection outlives the shell');
    assert.deepEqual(coll.query({}, null).ids, ['a']);
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 8, collectionId: 'notes', baseSeq: 3, seq: 6,
      upserts: [{ id: 'b' }], removes: [], reset: false, finalChunk: true,
    });
    assert.deepEqual(coll.query({}, null).ids, ['a', 'b']);
  } finally {
    w.close();
  }
});

test('every resync sends the cursors: stream gap, PanelReset, reconnect, rejected patch', async () => {
  const w = await openLivePanel({ shellExtra: { collections: [{ id: 'notes', maxItems: 100 }] } });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 2,
      upserts: [{ id: 'a' }], removes: [], reset: true, finalChunk: true,
    });
    const cursors = () => JSON.parse(w.client.sent.at(-1).body.cursorsJson);
    const held = [{ collectionId: 'notes', seq: 2 }];
    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    assert.deepEqual(cursors(), held, 'reconnect');
    w.resetMsgIds();
    w.shell({ epoch: 8 });
    w.deliver({ tag: TAG.STATE_PATCH, panelEpoch: 8, baseRevision: 40n, newRevision: 41n, ops: [] });
    assert.deepEqual(cursors(), held, 'rejected patch');
    w.shell({ epoch: 9 });
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 9 });
    assert.equal(w.client.sent.at(-1).body.kind, 'open');
    assert.deepEqual(cursors(), held, 'PanelReset');
    w.shell({ epoch: 10 });
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 10 }, { msgIdOverride: w.nextMsgId() + 5 });
    assert.equal(w.client.sent.at(-1).body.kind, 'open');
    assert.deepEqual(cursors(), held, 'stream gap');
    assert.deepEqual(w.s.collections.get('notes').query({}, null).ids, ['a'], 'the rows are kept');
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('a resync in the middle of a chunked reset reports the committed cursor, not the staged one', async () => {
  const w = await openLivePanel({ shellExtra: { collections: [{ id: 'notes', maxItems: 100 }] } });
  try {
    const delta = (fields) => w.deliver({ tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', removes: [], ...fields });
    delta({ baseSeq: 0, seq: 300, upserts: [{ id: 'old' }], reset: true, finalChunk: true });
    delta({ baseSeq: 348, seq: 349, upserts: [{ id: 'r1' }], reset: true, finalChunk: false });
    delta({ baseSeq: 349, seq: 350, upserts: [{ id: 'r2' }], reset: false, finalChunk: false });
    const coll = w.s.collections.get('notes');
    assert.equal(coll.loading, true);
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    assert.equal(w.client.sent.at(-1).body.kind, 'open');
    assert.deepEqual(JSON.parse(w.client.sent.at(-1).body.cursorsJson), [{ collectionId: 'notes', seq: 300 }]);
    assert.deepEqual(coll.query({}, null).ids, ['old']);
    w.shell({ epoch: 8 });
    // The addon continues from 300; against the staged cursor (350) this
    // window would have been skipped as held.
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 8, collectionId: 'notes', baseSeq: 300, seq: 360,
      upserts: [{ id: 'new' }], removes: [], reset: false, finalChunk: true,
    });
    assert.deepEqual(coll.query({}, null).ids, ['new', 'old']);
    assert.equal(coll.loading, false);
  } finally {
    w.close();
  }
});

test('kept collections: another user drops them, an undeclared one is dropped, a session change clears all', async () => {
  const realGet = ApiBinary.getJwt;
  const jwt = (sub) => `x.${Buffer.from(JSON.stringify({ sub })).toString('base64url')}.y`;
  const shellExtra = { collections: [{ id: 'notes', maxItems: 100 }, { id: 'tags', maxItems: 100 }] };
  const fill = (w, id) => w.deliver({
    tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: id, baseSeq: 0, seq: 1,
    upserts: [{ id: `${id}-1` }], removes: [], reset: true, finalChunk: true,
  });
  try {
    ApiBinary.getJwt = () => jwt('alice');
    let w = await openLivePanel({ shellExtra });
    fill(w, 'notes');
    fill(w, 'tags');
    w.close();
    ApiBinary.getJwt = () => jwt('bob');
    w = await openLivePanel({ shellExtra, keepCollections: true });
    assert.equal(w.client.sent[0].body.cursorsJson, undefined, 'bob gets nothing of alice');
    assert.equal(w.s.collections.get('notes').size, 0);
    fill(w, 'notes');
    fill(w, 'tags');
    w.close();
    w = await openLivePanel({ shellExtra: { collections: [{ id: 'notes', maxItems: 100 }] }, keepCollections: true });
    assert.deepEqual(JSON.parse(w.client.sent[0].body.cursorsJson), [{ collectionId: 'notes', seq: 1 }, { collectionId: 'tags', seq: 1 }]);
    assert.deepEqual(w.s.collections.cursors(), [{ collectionId: 'notes', seq: 1 }], 'the shell no longer declares tags');
    w.close();
    assert.equal(__collectionPartitionsForTest.size, 1);
    // Node's own localStorage is undefined without a storage file.
    const own = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
    Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true, writable: true });
    try {
      ApiBinary.clearSession();
    } finally {
      if (own) Object.defineProperty(globalThis, 'localStorage', own);
      else delete globalThis.localStorage;
    }
    assert.equal(__collectionPartitionsForTest.size, 0, 'logout clears every kept partition');
  } finally {
    ApiBinary.getJwt = realGet;
  }
});

test('chords: grammar, reserved browser chords and the platform Mod key', () => {
  assert.equal(isBindableChord('Mod+S'), true);
  assert.equal(isBindableChord('Mod+Shift+F'), true);
  assert.equal(isBindableChord('Escape'), true);
  assert.equal(isBindableChord('F2'), true);
  assert.equal(isBindableChord('S'), false, 'a bare letter would fire while typing');
  assert.equal(isBindableChord('Shift+Mod+S'), false, 'modifier order is fixed');
  assert.equal(isBindableChord('Mod+W'), false);
  assert.equal(isBindableChord('Mod+1'), false);
  assert.equal(isBindableChord('Mod+Shift+I'), false);
  assert.equal(isBindableChord('F5'), false);
  assert.equal(chordFromEvent({ code: 'KeyS', key: 's', ctrlKey: true }, false), 'Mod+S');
  assert.equal(chordFromEvent({ code: 'KeyS', key: 's', metaKey: true }, true), 'Mod+S');
  assert.equal(chordFromEvent({ code: 'KeyS', key: 's', metaKey: true }, false), null);
  assert.equal(chordFromEvent({ code: 'Slash', key: '/', ctrlKey: true, shiftKey: true }, false), 'Mod+Shift+Slash');
  assert.equal(chordFromEvent({ code: 'Digit2', key: '@', altKey: true }, false), 'Alt+2');
});

test('editing chords are reserved and AltGr typing is never a chord', () => {
  for (const chord of ['Mod+A', 'Mod+C', 'Mod+V', 'Mod+X', 'Mod+Y', 'Mod+Z', 'Mod+Shift+V', 'Mod+Shift+Z']) {
    assert.equal(isBindableChord(chord), false, chord);
  }
  assert.equal(isBindableChord('Mod+Alt+Z'), true, 'only the exact editing chords');
  // Windows reports AltGr as Ctrl+Alt: a Polish `ś` must stay typing.
  assert.equal(chordFromEvent({ code: 'KeyS', key: 'ś', ctrlKey: true, altKey: true }, false), null);
  assert.equal(chordFromEvent({ code: 'KeyA', key: 'Ą', ctrlKey: true, altKey: true, shiftKey: true }, false), null);
  assert.equal(chordFromEvent({ code: 'KeyQ', key: '@', ctrlKey: true, altKey: true }, false), null, 'German AltGr+Q');
  assert.equal(chordFromEvent({ code: 'Digit7', key: '{', ctrlKey: true, altKey: true }, false), null);
  // A browser that reports the AltGraph modifier is believed.
  assert.equal(chordFromEvent({
    code: 'KeyE', key: 'e', ctrlKey: true, altKey: true, getModifierState: (m) => m === 'AltGraph',
  }, false), null);
  // Ctrl+Alt that types the key's own character is a real chord.
  assert.equal(chordFromEvent({ code: 'KeyS', key: 's', ctrlKey: true, altKey: true }, false), 'Mod+Alt+S');
  assert.equal(chordFromEvent({ code: 'ArrowUp', key: 'ArrowUp', ctrlKey: true, altKey: true }, false), 'Mod+Alt+ArrowUp');
  // On a Mac, Option is never AltGr for a Cmd chord.
  assert.equal(chordFromEvent({ code: 'KeyS', key: 'ß', metaKey: true, altKey: true }, true), 'Mod+Alt+S');
});

test('shortcuts run their handler in the panel; reserved chords and typing are left alone', async () => {
  const w = await openLivePanel({
    shellExtra: {
      shortcuts: [
        { chord: 'Mod+S', handler: localSet(UI_TAB, 'saved') },
        { chord: 'Mod+W', handler: localSet(UI_TAB, 'stolen') },
        { chord: 'Escape', handler: localSet(UI_TAB, 'escaped') },
      ],
    },
  });
  try {
    const modKey = chordFromEvent({ code: 'KeyS', ctrlKey: true }) === 'Mod+S' ? 'ctrlKey' : 'metaKey';
    const press = (target, init) => {
      const e = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      target.dispatchEvent(e);
      return e;
    };
    const shell = document.querySelector('.addon-app-shell');
    const input = document.createElement('input');
    shell.appendChild(input);

    const w1 = press(document.body, { code: 'KeyW', key: 'w', [modKey]: true });
    await tick();
    assert.equal(w1.defaultPrevented, false);
    assert.equal(w.s.store.read(UI_TAB), undefined);

    press(input, { code: 'Escape', key: 'Escape' });
    await tick();
    assert.equal(w.s.store.read(UI_TAB), undefined, 'a bare key in a text field is typing');

    const s1 = press(input, { code: 'KeyS', key: 's', [modKey]: true });
    await tick();
    assert.equal(s1.defaultPrevented, true);
    assert.equal(w.s.store.read(UI_TAB), 'saved');

    press(document.body, { code: 'Escape', key: 'Escape' });
    await tick();
    assert.equal(w.s.store.read(UI_TAB), 'escaped');
  } finally {
    w.close();
  }
  // Unmounted: the listener is gone.
  const e = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, code: 'Escape', key: 'Escape' });
  document.body.dispatchEvent(e);
  assert.equal(e.defaultPrevented, false);
});

// Regression (round 25 #1): only a shown tf-modal counted as a layer above the
// panel, so under a modal window, with focus fallen to the page, a panel
// shortcut fired.
test('a modal window keeps the panel shortcuts, also with focus on the page', async (t) => {
  globalThis.Document ??= window.Document;
  const hostFetch = globalThis.fetch;
  globalThis.fetch = (url, init) => (String(url).startsWith('/css/')
    ? Promise.resolve(new Response('', { headers: { 'Content-Type': 'text/css' } })) : hostFetch(url, init));
  t.after(() => { globalThis.fetch = hostFetch; });
  const { TfWindow } = await import('../components/tf-window.js');
  const w = await openLivePanel({ shellExtra: { shortcuts: [{ chord: 'Mod+S', handler: localSet(UI_TAB, 'saved') }] } });
  try {
    const modKey = chordFromEvent({ code: 'KeyS', ctrlKey: true }) === 'Mod+S' ? 'ctrlKey' : 'metaKey';
    const save = () => document.body.dispatchEvent(new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, code: 'KeyS', key: 's', [modKey]: true }));
    TfWindow.open({ title: 'Question', body: 'Sure?', modal: true });
    document.activeElement?.blur?.();
    save();
    await tick();
    assert.equal(w.s.store.read(UI_TAB), undefined, 'the window above the panel keeps the key');
    document.querySelector('tf-window').remove();
    save();
    await tick();
    assert.equal(w.s.store.read(UI_TAB), 'saved');
  } finally {
    w.close();
  }
});

test('an in_editable Escape fires in a text field; the key is prevented only when the handler acts', async (t) => {
  const UI_FOCUS = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'focus' }];
  // Escape leaves the focus mode, if it is on; otherwise it does nothing.
  const leaveFocus = {
    kind: 'local',
    action: {
      kind: 'conditional',
      when: { kind: 'is_truthy', path: UI_FOCUS },
      then: localSet(UI_FOCUS, false),
      else: null,
    },
  };
  const w = await openLivePanel({
    shellExtra: {
      shortcuts: [
        { chord: 'Escape', handler: leaveFocus, inEditable: true },
        { chord: 'F2', handler: localSet(UI_TAB, 'renamed') },
        { chord: 'F3', handler: { kind: 'local', action: { kind: 'sequence', steps: [{ kind: 'noop' }] } } },
      ],
    },
  });
  try {
    const press = (target, init) => {
      const e = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init });
      target.dispatchEvent(e);
      return e;
    };
    const shell = document.querySelector('.addon-app-shell');
    const area = document.createElement('textarea');
    shell.appendChild(area);

    w.s.store.ui.write(UI_FOCUS, true);
    const e1 = press(area, { code: 'Escape', key: 'Escape' });
    await tick();
    assert.equal(e1.defaultPrevented, true, 'the handler acted');
    assert.equal(w.s.store.read(UI_FOCUS), false, 'in_editable: Escape leaves focus mode from the field');

    const e2 = press(area, { code: 'Escape', key: 'Escape' });
    await tick();
    assert.equal(e2.defaultPrevented, false, 'no branch ran: the field, a dialog or the browser keeps Escape');
    const e3 = press(document.body, { code: 'Escape', key: 'Escape' });
    assert.equal(e3.defaultPrevented, false);

    // A chord without in_editable stays typing in the field.
    const f2 = press(area, { code: 'F2', key: 'F2' });
    await tick();
    assert.equal(f2.defaultPrevented, false);
    assert.equal(w.s.store.read(UI_TAB), undefined);
    const f2b = press(document.body, { code: 'F2', key: 'F2' });
    await tick();
    assert.equal(f2b.defaultPrevented, true);
    assert.equal(w.s.store.read(UI_TAB), 'renamed');
    // A sequence of nothing is nothing.
    assert.equal(press(document.body, { code: 'F3', key: 'F3' }).defaultPrevented, false);

    // A dialog over the panel takes its own Escape, although the panel's
    // listener runs first: focus mode stays on.
    w.s.store.ui.write(UI_FOCUS, true);
    const modal = document.createElement('tf-modal');
    const content = document.createElement('div');
    content.slot = 'body';
    const field = document.createElement('textarea');
    content.appendChild(field);
    modal.appendChild(content);
    shell.appendChild(modal);
    modal.setAttribute('open', '');
    press(field, { code: 'Escape', key: 'Escape' });
    await tick();
    assert.equal(modal.hasAttribute('open'), false, 'Escape closed the dialog');
    assert.equal(w.s.store.read(UI_FOCUS), true, 'the panel kept focus mode');
    modal.remove();

    // Nor does a key from an open menu or a window over the panel run one.
    // The components adopt the shared control sheet, fetched by its served path.
    globalThis.Document ??= window.Document;
    const hostFetch = globalThis.fetch;
    globalThis.fetch = (url, init) => (String(url).startsWith('/css/')
      ? Promise.resolve(new Response('', { headers: { 'Content-Type': 'text/css' } })) : hostFetch(url, init));
    t.after(() => { globalThis.fetch = hostFetch; });
    await import('../components/tf-menu.js');
    await import('../components/tf-window.js');
    w.s.store.ui.write(UI_TAB, 'kept');
    const trigger = document.createElement('button');
    const menu = document.createElement('tf-menu');
    const item = document.createElement('tf-menu-item');
    item.setAttribute('action', 'a');
    item.setAttribute('label', 'A');
    menu.appendChild(item);
    shell.append(trigger, menu);
    menu.anchor = trigger;
    menu.open();
    const row = item.querySelector('.tf-menu-item');
    assert.equal(press(row, { code: 'F2', key: 'F2' }).defaultPrevented, false);
    menu.close();
    const win = document.createElement('tf-window');
    shell.appendChild(win);
    const inWindow = document.createElement('button');
    win.appendChild(inWindow);
    assert.equal(press(inWindow, { code: 'F2', key: 'F2' }).defaultPrevented, false);
    await tick();
    assert.equal(w.s.store.read(UI_TAB), 'kept');
    // An inline menu is part of the panel.
    menu.classList.add('tf-menu--inline');
    assert.equal(press(row, { code: 'F2', key: 'F2' }).defaultPrevented, true);
  } finally {
    w.close();
  }
});

test('the codec fold table is installed once, before any text query', async () => {
  let calls = 0;
  const wasm = { ...fakeWasm, foldTable: () => { calls += 1; return [['Ż', 'z'], ['ó', 'o'], ['ł', 'l']]; } };
  const first = await openLivePanel({ wasm });
  first.close();
  const w = await openLivePanel({ wasm });
  try {
    assert.equal(calls, 1);
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'n', baseSeq: 0, seq: 1,
      upserts: [{ id: 'a', title: 'Żółw' }, { id: 'b', title: 'Kot' }], removes: [], reset: true, finalChunk: true,
    });
    const r = w.s.collections.get('n').query({ text_fields: ['title'], text: { kind: 'literal', value: 'zolw' } }, null);
    assert.deepEqual(r.ids, ['a']);
  } finally {
    w.close();
  }
});

// ---- Batch (§6.8) ----

const TAG_BATCH = 0x0160;
const TAG_STATE_RESET = 0x0122;

test('a Batch of StateReset and CollectionDelta applies both, in order', async () => {
  const w = await openLivePanel({ shellExtra: { collections: [{ id: 'notes', maxItems: 10 }] } });
  try {
    await w.s.executor.run(localSet(UI_TAB, 'kept'));
    const order = [];
    const realReset = w.s.store.applyReset.bind(w.s.store);
    w.s.store.applyReset = (arg) => { order.push('reset'); return realReset(arg); };
    w.s.collections.get('notes').subscribe(() => order.push('delta'));
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { tag: TAG_STATE_RESET, addonId: 'a', panelId: 'p', panelEpoch: 7n, newRevision: 4n },
        {
          tag: TAG_COLLECTION_DELTA, addonId: 'a', panelId: 'p', panelEpoch: 7n, collectionId: 'notes',
          baseSeq: 0, seq: 1, upserts: [{ id: 'x' }], removes: [], reset: true, finalChunk: true,
        },
      ],
    });
    assert.deepEqual(order, ['reset', 'delta']);
    assert.equal(w.s.store.read(TITLE), undefined, 'state reset');
    assert.equal(w.s.store.revision(), 4n);
    assert.equal(w.s.store.read(UI_TAB), 'kept');
    assert.deepEqual(w.s.collections.get('notes').query({}, null).ids, ['x']);
    assert.deepEqual(w.client.kinds(), ['open'], 'no resync');
  } finally {
    w.close();
  }
});

test('an atomic Batch with a bad member applies nothing and resyncs', async () => {
  const w = await openLivePanel({ shellExtra: { collections: [{ id: 'notes', maxItems: 10 }] } });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const rev = w.s.store.revision();
    const patch = (base, next, value) => ({
      tag: TAG.STATE_PATCH, panelEpoch: 7n, baseRevision: base, newRevision: next,
      ops: [{ path: TITLE, op: { kind: 'set', value } }],
    });
    const goodDelta = {
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7n, collectionId: 'notes',
      baseSeq: 0, seq: 1, upserts: [{ id: 'x' }], removes: [], reset: true, finalChunk: true,
    };
    // Second patch breaks the revision chain.
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [patch(rev, rev + 1n, 'New'), goodDelta, patch(rev + 5n, rev + 6n, 'Bad')] });
    assert.equal(w.s.store.read(TITLE), 'Old', 'the valid patch was not applied');
    assert.equal(w.s.store.revision(), rev);
    assert.deepEqual(w.s.collections.get('notes').query({}, null).ids, [], 'the valid delta was not applied');
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('an atomic Batch whose patch cannot fit the state, or whose delta is off its cursor, applies nothing', async () => {
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const rev = w.s.store.revision();
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { tag: TAG.STATE_PATCH, panelEpoch: 7n, baseRevision: rev, newRevision: rev + 1n, ops: [{ path: ON, op: { kind: 'set', value: true } }] },
        { tag: TAG.STATE_PATCH, panelEpoch: 7n, baseRevision: rev + 1n, newRevision: rev + 2n,
          ops: [{ path: [...TITLE, { kind: 'key', value: 'deep' }], op: { kind: 'set', value: 1 } }] },
      ],
    });
    assert.equal(w.s.store.read(ON), false);
    assert.equal(w.s.store.revision(), rev);
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);

    w.shell({ epoch: 8 });
    // Each case starts with no earlier failure (no backoff pause).
    w.s.renderRetry.count = 0;
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { tag: TAG.STATE_PATCH, panelEpoch: 8n, baseRevision: 0n, newRevision: 1n, ops: [{ path: ON, op: { kind: 'set', value: true } }] },
        { tag: TAG_COLLECTION_DELTA, panelEpoch: 8n, collectionId: 'c', baseSeq: 3, seq: 4, upserts: [], removes: [], reset: false, finalChunk: true },
      ],
    });
    assert.equal(w.s.store.read(ON), false);
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'close', 'open']);
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('a non-atomic Batch applies its members best-effort, each with the envelope basis', async () => {
  const w = await openLivePanel({ slots: [{ id: 'editor', semantics: 'main_content' }] });
  try {
    const applied = [];
    w.s.slotManager.handleSlotContent = (arg) => applied.push(arg);
    const intent = sendAction('a', 'p', 7, 'x', {}, { slotId: 'editor' });
    const rev = w.s.store.revision();
    w.deliver({
      tag: TAG_BATCH, atomic: false,
      members: [
        { tag: TAG.SLOT_CONTENT, panelEpoch: 7n, slotId: 'editor', fragment: { tag: 1 } },
        { tag: TAG.STATE_PATCH, panelEpoch: 7n, baseRevision: rev, newRevision: rev + 1n, ops: [{ path: TITLE, op: { kind: 'set', value: 'B' } }] },
      ],
    }, { basisSeq: intent - 1n });
    assert.equal(applied.length, 0, 'the stale basis applies to every member');
    assert.equal(w.s.store.read(TITLE), 'B', 'a path the action did not touch still applies');
  } finally {
    w.close();
  }
});

// Text queries need the codec fold table, which the fold-table test above
// installs (once per page, as in the browser).
test('a reopened panel keeps its collections and sends their cursors; a reset delta replaces them', async () => {
  const shellExtra = { collections: [{ id: 'notes', maxItems: 100 }] };
  let w = await openLivePanel({ shellExtra });
  const first = w.s.collections;
  w.deliver({
    tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 4,
    upserts: [{ id: 'a', title: 'Żółw' }, { id: 'b', title: 'Kernel' }], removes: [], reset: true, finalChunk: true,
  });
  let heardByOldList = 0;
  first.get('notes').subscribe(() => { heardByOldList += 1; });
  w.close();
  try {
    w = await openLivePanel({ shellExtra, keepCollections: true });
    assert.equal(w.s.collections, first, 'the same partition');
    assert.deepEqual(JSON.parse(w.client.sent[0].body.cursorsJson), [{ collectionId: 'notes', seq: 4 }]);
    const coll = w.s.collections.get('notes');
    assert.deepEqual(coll.query({}, null).ids, ['a', 'b'], 'rows are there before any delta');
    assert.deepEqual(coll.query({ conditions: [{ field: 'title', op: 'contains', value: { kind: 'literal', value: 'zolw' } }] }, null).ids, ['a']);
    // The addon no longer knows that cursor: it resets the collection.
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 9,
      upserts: [{ id: 'c', title: 'Orbit' }], removes: [], reset: true, finalChunk: false,
    });
    assert.deepEqual(coll.query({}, null).ids, ['a', 'b'], 'the cached rows stay until the reset is complete');
    assert.equal(coll.loading, true);
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 9, seq: 10,
      upserts: [{ id: 'd', title: 'Żółw' }], removes: [], reset: false, finalChunk: true,
    });
    assert.deepEqual(coll.query({}, null).ids, ['c', 'd'], 'the final chunk replaces every cached row');
    assert.deepEqual(coll.query({ conditions: [{ field: 'title', op: 'contains', value: { kind: 'literal', value: 'zolw' } }] }, null).ids, ['d'],
      'no fold of a dropped row survives the reset');
    assert.equal(heardByOldList, 0, 'the closed panel\'s list no longer listens');
  } finally {
    w.close();
  }
});

// ---- local touches, session change, layout teardown, batch preflight ----

const DRAFT_TITLE = [{ kind: 'key', value: '__draft' }, { kind: 'key', value: 'title' }];
const TAG_SLOT_HIDE = 0x0113;

test('a local hide holds back only late visibility: an earlier save still fills the slot, background messages land after its ack', async () => {
  const w = await openLivePanel({ slots: [{ id: 'share', semantics: 'main_content' }] });
  try {
    const shown = [];
    const content = [];
    w.s.slotManager.handleSlotShow = ({ slot_id }) => shown.push(slot_id);
    w.s.slotManager.handleSlotHide = () => {};
    w.s.slotManager.handleSlotContent = (arg) => content.push(arg.fragment.tag);
    const save = sendAction('a', 'p', 7, 'save', {});
    const corr = w.client._corr;
    await w.s.executor.run({ kind: 'local', action: { kind: 'hide_modal', slot_id: 'share' } });
    assert.equal(w.client._corr, corr, 'a local action takes no correlation id');

    w.deliver({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId: 'share' }, { correlationId: save, basisSeq: save });
    assert.deepEqual(shown, [], 'the dialog closed locally does not come back');
    w.deliver({ tag: TAG.SLOT_CONTENT, panelEpoch: 7, slotId: 'share', fragment: { tag: 1 } }, { correlationId: save, basisSeq: save });
    assert.deepEqual(content, [1], 'the save answer still reaches the slot');
    w.deliver(...ackOf(save, 'ok'));

    // Background work: basis = the last intent Core completed.
    w.deliver({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId: 'share' }, { basisSeq: save });
    assert.deepEqual(shown, ['share'], 'nothing older can arrive after the ack');
    w.deliver({ tag: TAG.SLOT_CONTENT, panelEpoch: 7, slotId: 'share', fragment: { tag: 2 } }, { basisSeq: save });
    assert.deepEqual(content, [1, 2]);
  } finally {
    w.close();
  }
});

test('a local hide with no action in flight leaves later background visibility alone', async () => {
  const w = await openLivePanel({ slots: [{ id: 'share', semantics: 'main_content' }] });
  try {
    const slot = w.s.slotManager.getSlotElement('share');
    slot.setAttribute('hidden', '');
    await w.s.executor.run({ kind: 'local', action: { kind: 'show_modal', slot_id: 'share' } });
    assert.equal(slot.hasAttribute('hidden'), false, 'shown locally');
    w.deliver({ tag: TAG_SLOT_HIDE, panelEpoch: 7, slotId: 'share' }, { basisSeq: 100n });
    assert.equal(slot.hasAttribute('hidden'), true, 'the later background hide applies');
  } finally {
    w.close();
  }
});

test('a local __draft write holds back a value computed before it only until the action in flight is acknowledged', async () => {
  const w = await openLivePanel();
  try {
    const save = sendAction('a', 'p', 7, 'save', {});
    await w.s.executor.run(localSet(DRAFT_TITLE, 'mine'));
    const rev = w.s.store.revision();
    const patch = (base, value, basisSeq) => w.deliver({
      tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: base, newRevision: base + 1n,
      ops: [{ path: DRAFT_TITLE, op: { kind: 'set', value } }],
    }, { correlationId: basisSeq, basisSeq });
    patch(rev, 'computed before', save);
    assert.equal(w.s.store.read(DRAFT_TITLE), 'mine');
    assert.equal(w.s.store.revision(), rev + 1n, 'the revision chain still advances');
    w.deliver(...ackOf(save, 'ok'));
    patch(rev + 1n, 'server later', save);
    assert.equal(w.s.store.read(DRAFT_TITLE), 'server later', 'a server value is not dropped forever');
  } finally {
    w.close();
  }
});

test('a session change tears the open panel down before the token changes', async () => {
  const w = await openLivePanel();
  const own = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true, writable: true });
  try {
    keepSessionToken('alice-token');
    const tokenAtDispose = [];
    const s = w.s;
    const dispose = s.ui.dispose.bind(s.ui);
    s.ui.dispose = () => { tokenAtDispose.push(ApiBinary.getJwt()); dispose(); };
    const pendingAck = sendAction('a', 'p', 7, 'save', {});
    ApiBinary.clearSession();
    assert.equal(tokenAtDispose.length, 1, '__ui flushed once');
    assert.equal(tokenAtDispose[0], 'alice-token', 'flushed while the previous user still owns the key');
    assert.equal(w.client.kinds().at(-1), 'close', 'Core is told the panel closed');
    assert.equal(s.acks.size, 0, 'the pending action is abandoned');
    assert.equal(w.client.pending.has(pendingAck.toString()), false);
    assert.equal(__collectionPartitionsForTest.size, 0);
    // A reconnect of the next user's connection does not reopen the old panel.
    const sent = w.client.sent.length;
    for (const cb of [...w.lifecycle]) cb({ type: 'open' });
    await tick();
    assert.equal(w.client.sent.length, sent, 'no PanelOpen with the previous user\'s cursors');
  } finally {
    window.localStorage.removeItem('tentaflow_jwt');
    if (own) Object.defineProperty(globalThis, 'localStorage', own);
    else delete globalThis.localStorage;
    w.close();
  }
});

test('a new shell and the teardown destroy the layout: a Split leaves no document listener behind', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const realAdd = document.addEventListener;
  const realRemove = document.removeEventListener;
  let live = 0;
  document.addEventListener = function add(type, ...rest) {
    if (type === 'pointermove') live += 1;
    return realAdd.call(this, type, ...rest);
  };
  document.removeEventListener = function remove(type, ...rest) {
    if (type === 'pointermove') live -= 1;
    return realRemove.call(this, type, ...rest);
  };
  try {
    const split = {
      tag: 0x0105, id: 'split', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
      fields: [[0, 'horizontal'], [1, { kind: 'percent', value: 30 }], [2, 100], [3, 600], [4, true], [5, 'left'], [6, 'right']],
    };
    const w = await openLivePanel({
      slots: [{ id: 'left', semantics: 'main_content' }, { id: 'right', semantics: 'main_content' }],
      shellExtra: { layout: split },
    });
    assert.ok(document.querySelector('.tf-split'));
    assert.equal(live, 1);
    w.shell({ epoch: 8 });
    assert.equal(live, 1, 'the previous shell\'s split is destroyed');
    w.close();
    assert.equal(live, 0, 'teardown destroys the layout');
  } finally {
    document.addEventListener = realAdd;
    document.removeEventListener = realRemove;
  }
});

test('an atomic Batch checks the SlotContent overlay and the snapshot paths before applying anything', async () => {
  const w = await openLivePanel({ slots: [{ id: 'editor', semantics: 'main_content' }] });
  const realWarn = console.warn;
  const realError = console.error;
  console.warn = () => {};
  console.error = () => {};
  try {
    const rev = w.s.store.revision();
    const setOn = { tag: TAG.STATE_PATCH, panelEpoch: 7n, baseRevision: rev, newRevision: rev + 1n, ops: [{ path: ON, op: { kind: 'set', value: true } }] };
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        setOn,
        { tag: TAG.SLOT_CONTENT, panelEpoch: 7n, slotId: 'editor', fragment: null,
          stateOverlay: [{ path: [...TITLE, { kind: 'key', value: 'deep' }], value: 1 }] },
      ],
    });
    assert.equal(w.s.store.read(ON), false, 'an overlay that cannot fit stops the whole batch');
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open']);

    w.shell({ epoch: 8 });
    // Each case starts with no earlier failure (no backoff pause).
    w.s.renderRetry.count = 0;
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { ...setOn, panelEpoch: 8n, baseRevision: 0n, newRevision: 1n },
        { tag: 0x0120, panelEpoch: 8n, stateRevision: 2n, truncated: false,
          entries: [{ path: [{ kind: 'key', value: '__system' }, { kind: 'key', value: 'x' }], value: 1 }] },
      ],
    });
    assert.equal(w.s.store.read(ON), false, 'a snapshot entry on a reserved root stops the whole batch');
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'close', 'open']);
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

// A Modal in the layout renders open; the panel declares it closed with an
// initial HideModal, like sdk-showcase n2.
async function openModalPanel(initialCommands, owner) {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const lit = (value) => ({ kind: 'literal', value });
  const modal = {
    tag: 0x0509, id: 'dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, lit('Dialog')], [2, 'dialog-body'], [4, 'md'], [5, true], [6, false], [7, true]],
  };
  const w = await openLivePanel({
    slots: [{ id: 'dialog-body', semantics: 'modal', owner }],
    shellExtra: { layout: modal, initialCommands },
  });
  const modalEl = () => document.querySelector('.addon-app-shell tf-modal');
  const isOpen = () => modalEl().hasAttribute('open');
  // A dropped connection: Core kept no panel, the next shell answers a new PanelOpen.
  const reconnect = async (epoch) => {
    for (const cb of [...w.lifecycle]) cb({ type: 'open' });
    await tick();
    w.resetMsgIds();
    w.shell({ epoch });
    assert.equal(w.s.panelEpoch, epoch);
  };
  return { w, modalEl, isOpen, reconnect };
}

function countCommands() {
  const counts = new Map();
  return {
    counts,
    async install() {
      const { LocalActionExecutor } = await import('../sdk-runtime/local-actions.js');
      const realRun = LocalActionExecutor.prototype.runCommand;
      LocalActionExecutor.prototype.runCommand = function runCommand(command) {
        counts.set(command.kind, (counts.get(command.kind) ?? 0) + 1);
        return realRun.call(this, command);
      };
      return () => { LocalActionExecutor.prototype.runCommand = realRun; };
    },
  };
}

test('a reconnect keeps a dialog the panel declared closed closed, and repeats no toast or copy', async () => {
  const spy = countCommands();
  const restore = await spy.install();
  const realClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
  const copied = [];
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (t) => { copied.push(t); } } });
  try {
    const { w, isOpen, reconnect } = await openModalPanel([
      { kind: 'hide_modal', slot_id: 'dialog-body' },
      { kind: 'toast', tone: 'info', title: 'Welcome' },
      { kind: 'copy', value: 'token' },
    ]);
    try {
      await tick();
      assert.equal(isOpen(), false);
      assert.deepEqual(copied, ['token']);
      await reconnect(8);
      assert.equal(isOpen(), false, 'the rebuilt Modal is closed again');
      w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 8 });
      w.shell({ epoch: 9 });
      assert.equal(isOpen(), false, 'also after a resync');
      await tick();
      assert.equal(spy.counts.get('hide_modal'), 3, 'visibility runs on every shell');
      assert.equal(spy.counts.get('toast'), 1);
      assert.equal(spy.counts.get('copy'), 1);
      assert.deepEqual(copied, ['token']);
    } finally {
      w.close();
    }
  } finally {
    restore();
    if (realClipboard) Object.defineProperty(navigator, 'clipboard', realClipboard);
    else delete navigator.clipboard;
  }
});

test('a reconnect keeps a dialog the user opened open, and one they closed with its own X closed', async () => {
  const { w, modalEl, isOpen, reconnect } = await openModalPanel([{ kind: 'hide_modal', slot_id: 'dialog-body' }]);
  try {
    await w.s.executor.run({ kind: 'local', action: { kind: 'show_modal', slot_id: 'dialog-body' } });
    assert.equal(isOpen(), true);
    await reconnect(8);
    assert.equal(isOpen(), true, 'the user\'s open dialog survives the rebuild');

    // Closed through the dialog itself, not through an action.
    modalEl()._dismiss();
    assert.equal(isOpen(), false);
    await reconnect(9);
    assert.equal(isOpen(), false);
  } finally {
    w.close();
  }
});

test('a new shell hides the client dialog whose content died with the previous instance', async () => {
  const { w, isOpen, reconnect } = await openModalPanel([{ kind: 'hide_modal', slot_id: 'dialog-body' }], 'client');
  try {
    const host = w.s.clientCode.host;
    host.recordLocalTouch({ slots: ['dialog-body'] });
    host.showSlot('dialog-body');
    assert.equal(isOpen(), true);
    await reconnect(8);
    assert.equal(isOpen(), false);
    assert.equal(w.s.localSlots.has('dialog-body'), false);
  } finally {
    w.close();
  }
});

test('a dialog declared open stays as the user left it after a resync', async () => {
  const { w, modalEl, isOpen, reconnect } = await openModalPanel([]);
  try {
    assert.equal(isOpen(), true);
    await reconnect(8);
    assert.equal(isOpen(), true, 'untouched: the declared state');
    modalEl()._dismiss();
    await reconnect(9);
    assert.equal(isOpen(), false, 'closed by the user stays closed');
  } finally {
    w.close();
  }
});

test('chord keys match the spec grammar, Backslash included (N3 S9)', async () => {
  const { readFileSync } = await import('node:fs');
  const spec = readFileSync(pathResolve(WWW_ROOT, '..', '..', 'tentaflow-sdk-spec', 'src', 'protocol', 'ui', 'shortcut.rs'), 'utf8');
  const block = spec.slice(spec.indexOf('const NAMED_KEYS'), spec.indexOf('];', spec.indexOf('const NAMED_KEYS')));
  const named = [...block.matchAll(/"([A-Za-z0-9]+)"/g)].map((m) => m[1]);
  assert.ok(named.includes('Backslash'));
  for (const key of named) assert.equal(isBindableChord(`Mod+Alt+${key}`), true, key);
  assert.equal(isBindableChord('Mod+Backslash'), true);
  assert.equal(isBindableChord('Mod+Shift+Backslash'), true);
  // Physical key, and a synthetic event that carries only the character.
  assert.equal(chordFromEvent({ code: 'Backslash', key: '\\', ctrlKey: true }, false), 'Mod+Backslash');
  assert.equal(chordFromEvent({ code: 'Backslash', key: '|', metaKey: true, shiftKey: true }, true), 'Mod+Shift+Backslash');
  assert.equal(chordFromEvent({ code: '', key: '\\', ctrlKey: true }, false), 'Mod+Backslash');
  // AltGr typing a backslash (Polish layout on Windows: Ctrl+Alt+Q) is typing, not a chord.
  assert.equal(chordFromEvent({ code: 'KeyQ', key: '\\', ctrlKey: true, altKey: true }, false), null);
});

// ---- opening a panel (SPEC §5.3) ----

const ITEMS = [{ kind: 'key', value: 'items' }];
const TAG_PANEL_ERROR = 0x0104;

// The connection drops and comes back: Core restarted, its epochs start over.
async function reconnect(w) {
  for (const cb of w.lifecycle) cb({ type: 'open' });
  await tick();
  w.resetMsgIds();
}

test('an atomic Batch with the shell opens the panel: initial_state is revision 0, an epoch below the last connection counts', async () => {
  const w = await openLivePanel();
  try {
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    w.shell({ epoch: 120 });
    await reconnect(w);
    const corr = w.client.sent.at(-1).corr;
    const shell = {
      tag: TAG.PANEL_SHELL, panelEpoch: 1, layout: null, slots: [], initialState: [{ path: ITEMS, value: [] }],
    };
    const append = {
      tag: TAG.STATE_PATCH, panelEpoch: 1, baseRevision: 0n, newRevision: 1n,
      ops: [{ path: ITEMS, op: { kind: 'append_array', value: 'first' } }],
    };
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [shell, append] }, { correlationId: corr, basisSeq: corr });
    assert.equal(w.s.awaitingShell, false);
    assert.equal(w.s.panelEpoch, 1);
    assert.deepEqual(w.s.store.read(ITEMS), ['first']);
    assert.equal(w.client.sent.at(-1).corr, corr, 'no resync');
  } finally {
    w.close();
  }
});

test('a shell Batch with a bad member or a foreign intent commits nothing', async () => {
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    const corr = w.client.sent.at(-1).corr;
    const shell = { tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [], initialState: [{ path: ITEMS, value: [] }] };
    const offChain = {
      tag: TAG.STATE_PATCH, panelEpoch: 8, baseRevision: 3n, newRevision: 4n,
      ops: [{ path: ITEMS, op: { kind: 'append_array', value: 'x' } }],
    };
    // Another intent: an answer to an open this browser no longer waits for.
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [shell] }, { correlationId: corr - 5n, basisSeq: corr });
    assert.equal(w.s.awaitingShell, true);
    assert.equal(w.s.panelEpoch, 0);
    const sent = w.client.sent.length;
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [shell, offChain] }, { correlationId: corr, basisSeq: corr });
    assert.equal(w.s.awaitingShell, true, 'the shell was not committed');
    assert.equal(w.s.panelEpoch, 0);
    assert.deepEqual(w.client.kinds().slice(sent), ['close', 'open'], 'resync: the pending open closed by its intent, then reopened');
    assert.equal(w.client.sent[sent].body.openIntent, BigInt(corr));
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('an atomic shell Batch commits with the real renderer and collections, or rolls back to the previous panel and resyncs', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  await import('../components/tf-list.js');
  const FLEX = [[0, 'column'], [2, 'start'], [3, 'start'], [4, 'no_wrap']];
  const flex = (id, children = [], more = []) => ({ tag: 0x0101, id, fields: [...FLEX, [5, children], ...more] });
  const text = (id, value) => ({ tag: 0x0201, id, fields: [[0, { kind: 'literal', value }], [1, 'body']] });
  const LIST = [[2, false], [3, 'default'], [4, false]];
  const w = await openLivePanel({ shellExtra: { layout: text('old', 'old panel') } });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const host = document.querySelector('.addon-app-shell');
    const previous = w.s.store;
    const rules = () => document.head.querySelector('style[data-sdk-responsive]')?.childNodes.length ?? 0;
    const empty = [{ path: ITEMS, value: [] }];
    const append = (epoch) => ({
      tag: TAG.STATE_PATCH, panelEpoch: epoch, baseRevision: 0n, newRevision: 1n,
      ops: [{ path: ITEMS, op: { kind: 'append_array', value: 'x' } }],
    });
    // A responsive rule this commit adds to the page's head.
    const responsive = [[10, [[[0, { kind: 'px', value: 613 }], [1, 'row']]]]];
    const refused = [
      ['a Flex without its required fields', { layout: { tag: 0x0101, id: 'root', fields: [] } }],
      ['a layout that renders, then a fragment that fails', { layout: flex('root', [], responsive), slots: [{ id: 'main' }] }, null,
        (epoch) => ({ tag: TAG.SLOT_CONTENT, panelEpoch: epoch, slotId: 'main', fragment: { tag: 0x0101, id: 'bad', fields: [] } })],
      ['a slot declaration the slot manager refuses', {
        layout: flex('root', [], responsive), slots: [{ id: '' }],
      }],
      ['a modal slot without an id', {
        layout: flex('root', [], responsive), slots: [{ id: '', semantics: 'modal' }],
      }],
      ['a slot id declared twice', {
        layout: flex('root', [], responsive), slots: [{ id: 'main' }, { id: 'main', semantics: 'modal' }],
      }],
      ['an initial_state that does not apply', {
        layout: null, initialState: [{ path: ITEMS, value: 5 }, { path: [...ITEMS, { kind: 'key', value: 'k' }], value: 1 }],
      }],
      ['what the codec refused', { layout: null }, 'Spacer "s" without size'],
    ];
    let epoch = 8;
    for (const [what, c, codecRefusal, extra] of refused) {
      w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: epoch - 1 });
      // Each case starts with no earlier render failure (no backoff pause).
      w.s.renderRetry.count = 0;
      const corr = w.client.sent.at(-1).corr;
      const before = rules();
      const shell = { tag: TAG.PANEL_SHELL, panelEpoch: epoch, slots: [], initialState: empty, ...c };
      const sent = w.client.sent.length;
      w.deliver(
        {
          tag: TAG_BATCH, atomic: true, refused: codecRefusal ?? undefined,
          members: [shell, append(epoch), ...(extra ? [extra(epoch)] : [])],
        },
        { correlationId: corr, basisSeq: corr },
      );
      assert.equal(w.s.awaitingShell, true, `${what}: nothing of the Batch committed`);
      assert.deepEqual(w.client.kinds().slice(sent), ['close', 'open'], `${what}: the panel resyncs`);
      assert.equal(w.s.store, previous, `${what}: the previous store stays`);
      assert.equal(w.s.store.read(TITLE), 'Old');
      assert.equal(host.textContent, 'old panel', `${what}: the previous panel's DOM is back`);
      assert.equal(rules(), before, `${what}: no stylesheet rule stays behind`);
      // A patch of that epoch arriving next lands nowhere.
      w.deliver(append(epoch));
      assert.equal(w.s.store.read(ITEMS), undefined);
      epoch += 2;
    }
    // A list over a collection renders from the real registry and commits,
    // with the delta of the same Batch.
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: epoch - 1 });
    const corr = w.client.sent.at(-1).corr;
    const shell = {
      tag: TAG.PANEL_SHELL, panelEpoch: epoch, slots: [], initialState: empty,
      layout: flex('root', [{ tag: 0x0212, id: 'rows', fields: [[0, []], [1, 'row'], ...LIST, [7, 'notes'], [9, 48]] }]),
      templates: [{ id: 'row', root: text('t', 'row') }],
      collections: [{ id: 'notes', maxItems: 100 }],
    };
    const delta = {
      tag: TAG_COLLECTION_DELTA, panelEpoch: epoch, collectionId: 'notes', baseSeq: 0, seq: 1,
      upserts: [{ id: 'a' }], removes: [], reset: true, finalChunk: true,
    };
    const sent = w.client.sent.length;
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [shell, append(epoch), delta] }, { correlationId: corr, basisSeq: corr });
    assert.equal(w.s.awaitingShell, false);
    assert.equal(w.client.sent.length, sent, 'no resync');
    assert.deepEqual(w.s.store.read(ITEMS), ['x']);
    assert.deepEqual(w.s.collections.get('notes').query({}, null).ids, ['a']);
    assert.ok(host.querySelector('tf-list'));
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

const textNode = (id, value) => ({
  tag: 0x0201, id, fields: [[0, { kind: 'literal', value }], [1, 'body']],
  handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
});
const badFlex = { tag: 0x0101, id: 'bad', fields: [], handlers: null, bind: null, a11y: null, visibility: null, test_id: null };
const slotContent = (slotId, fragment, more = {}) => ({ tag: TAG.SLOT_CONTENT, panelEpoch: 7, slotId, fragment, ...more });

test('a rolled-back slot fragment never fires an action, and the panel is inert until its new shell', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const { BUTTON_TAG } = await import('../sdk-runtime/action-button-renderer.js');
  const go = { kind: 'backend', action_id: 'go', params: {} };
  const button = (id, handler) => ({
    tag: BUTTON_TAG, id, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, 'primary'], [1, 'neutral'], [2, { kind: 'literal', value: 'Go' }], [5, 'md'], [6, false], [9, 'default']],
    handlers: [['click', handler]],
  });
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  const wait = () => new Promise((r) => setTimeout(r, 30));
  try {
    // The live button sends through a debounce, which would be held across a resync.
    w.deliver(slotContent('main', button('live', { kind: 'local', action: { kind: 'debounce', ms: 10, then: go } })));
    const slot = () => document.querySelector('.addon-app-shell [data-slot-id="main"]');
    const live = [...slot().querySelectorAll('*')];
    const actions = () => w.client.sent.filter((f) => f.body.kind === 'action').map((f) => f.body.actionId);
    for (const el of live) el.click();
    await wait();
    assert.deepEqual(actions(), ['go'], 'the live button works');
    w.client.sent.length = 0;
    // Every element the renderer builds from now on.
    const built = [];
    const render = w.s.renderer.render.bind(w.s.renderer);
    w.s.renderer.render = (component) => {
      const el = render(component);
      built.push(el);
      return el;
    };
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', button('staged', go)), slotContent('main', badFlex)] });
    assert.equal(w.s.awaitingShell, true, 'the batch rolled back and the panel reopens');
    assert.ok(built.length > 0, 'the staged fragment was rendered');
    assert.equal(built.some((el) => slot().contains(el)), false, 'nothing staged is live');
    assert.ok(live.every((el) => slot().contains(el)), 'the old fragment stays');
    for (const el of [...built, ...live]) el.click();
    await wait();
    assert.deepEqual(actions(), [], 'the panel is inert until its new shell');
    w.shell({ epoch: 8 });
    for (const el of built) el.click();
    await wait();
    assert.deepEqual(actions(), [], 'nothing clicked before the shell, and no rolled-back fragment, sends in the new epoch');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

test('a patch the store refuses while a Batch applies rolls the whole Batch back', async () => {
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const rev = w.s.store.revision();
    const patch = (base, value) => ({
      tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: base, newRevision: base + 1n,
      ops: [{ path: TITLE, op: { kind: 'set', value } }],
    });
    const store = w.s.store;
    const applyPatch = store.applyPatch.bind(store);
    let calls = 0;
    // The second patch is refused at apply, after the check let it through.
    store.applyPatch = (p) => (++calls === 2 ? false : applyPatch(p));
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [patch(rev, 'New'), patch(rev + 1n, 'Newer')] });
    assert.equal(calls, 2);
    assert.equal(store.read(TITLE), 'Old', 'the first patch is rolled back');
    assert.equal(store.revision(), rev);
    assert.equal(w.s.awaitingShell, true);
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('a SlotContent overlay writes the state in Batch order: a later patch wins, an overlay creates what a patch appends to', async () => {
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }, { id: 'side', semantics: 'modal' }] });
  try {
    const rev = w.s.store.revision();
    const patch = (base, ops) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: base, newRevision: base + 1n, ops });
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        slotContent('side', textNode('side-text', 'side'), { stateOverlay: [{ path: TITLE, value: 'earlier' }] }),
        patch(rev, [{ path: TITLE, op: { kind: 'set', value: 'later' } }]),
      ],
    });
    assert.equal(w.s.awaitingShell, false);
    assert.equal(w.s.store.read(TITLE), 'later');
    // The overlay slot's container appears later: its buffered fragment
    // fills it and writes nothing over the later patch.
    const host = document.createElement('div');
    host.setAttribute('data-slot-id', 'side');
    document.querySelector('.addon-app-shell').appendChild(host);
    await tick();
    assert.equal(host.textContent, 'side');
    assert.equal(w.s.store.read(TITLE), 'later');

    const sent = w.client.sent.length;
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        slotContent('main', textNode('main-text', 'main'), { stateOverlay: [{ path: ITEMS, value: [] }] }),
        patch(rev + 1n, [{ path: ITEMS, op: { kind: 'append_array', value: 'x' } }]),
      ],
    });
    assert.equal(w.client.sent.length, sent, 'no resync');
    assert.deepEqual(w.s.store.read(ITEMS), ['x']);
  } finally {
    w.close();
  }
});

test('Commands of a rolled-back Batch never run: no toast, copy or confirm', async () => {
  const spy = countCommands();
  const restore = await spy.install();
  const realClipboard = Object.getOwnPropertyDescriptor(navigator, 'clipboard');
  const copied = [];
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (t) => { copied.push(t); } } });
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const command = (c) => ({ tag: TAG_COMMAND, panelEpoch: 7, command: c });
    const commands = [
      command({ kind: 'toast', tone: 'warning', title: 'Rolled back' }),
      command({ kind: 'copy', value: 'secret' }),
      command({ kind: 'confirm', title: 'Sure?', message: 'Really', on_confirm_action: 'go' }),
    ];
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [...commands, slotContent('main', badFlex)] });
    await tick();
    assert.equal(w.s.awaitingShell, true);
    assert.equal(spy.counts.size, 0, 'no command ran');
    assert.equal(toastsOf('warning').includes('Rolled back'), false);
    assert.deepEqual(copied, []);
    assert.equal(document.querySelector('[data-sdk-confirm]'), null);

    w.shell({ epoch: 8 });
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [{ ...commands[1], panelEpoch: 8 }, slotContent('main', textNode('t', 'ok'), { panelEpoch: 8 })] });
    await tick();
    assert.deepEqual(copied, ['secret'], 'a committed Batch runs its command once');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
    restore();
    if (realClipboard) Object.defineProperty(navigator, 'clipboard', realClipboard);
    else delete navigator.clipboard;
  }
});

test('a rolled-back move of the editor from A to B asks Core for nothing, leaves A editing and keeps the editor bound', async () => {
  globalThis.Document ??= window.Document;
  const hostFetch = globalThis.fetch;
  globalThis.fetch = (url, init) => (String(url).startsWith('/css/')
    ? Promise.resolve(new Response('', { headers: { 'Content-Type': 'text/css' } }))
    : hostFetch(url, init));
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  await import('../components/tf-rich-editor.js');
  const { Y, awareness: awarenessLib } = await import('/js/vendor/editor/editor-vendor.js');
  const { CollabClient } = await import('../lib/collab/collab-client.js');
  const { DocStore } = await import('../lib/collab/doc-store.js');
  const { PanelDocs } = await import('../lib/collab/doc-panel.js');
  const { RICHDOC_SCHEMA_VERSION } = await import('/js/generated/richdoc-schema.js');
  const json = (frame) => new TextEncoder().encode(JSON.stringify(frame, (_k, v) => (v instanceof Uint8Array ? { $u8: Array.from(v) } : v)));
  const codec = {
    bytes: json,
    decode: (bytes) => JSON.parse(new TextDecoder().decode(bytes), (_k, v) => (v && v.$u8 ? Uint8Array.from(v.$u8) : v)),
    encode: (frame) => [json(frame)],
  };
  const t = {
    sent: [], frameCb: null,
    isOpen: () => true,
    send: (body) => t.sent.push(codec.decode(body)),
    onFrame: (cb) => { t.frameCb = cb; return () => {}; },
    onLifecycle: () => () => {},
    deliver: (frame) => t.frameCb(codec.bytes(frame)),
    frames: () => t.sent.filter((f) => f.kind !== 'presence' && f.kind !== 'list_versions'),
  };
  const store = new DocStore({ client: new CollabClient({ codec, transport: t }), Y, awarenessLib, user: () => 'u1' });

  const DOC = [{ kind: 'key', value: 'doc' }];
  const HANDLES = [{ kind: 'key', value: 'handles' }];
  const editor = {
    tag: 0x0613, id: 'ed', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, DOC], [16, { kind: 'bound', path: DOC }], [17, { kind: 'literal', value: true }], [18, HANDLES], [22, 'note_reissue']],
  };
  const panelOf = (epoch, doc, members = []) => ({
    shell: {
      tag: TAG.PANEL_SHELL, panelEpoch: epoch, slots: [{ id: 'main' }],
      layout: { tag: 0x0101, id: 'root', fields: [[0, 'column'], [2, 'start'], [3, 'start'], [4, 'no_wrap'], [5, [editor]]] },
      initialState: [{ path: DOC, value: doc }, { path: HANDLES, value: {} }, { path: TITLE, value: 'Old' }],
    },
    members,
  });
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const docsHost = w.s.docs.host;
    w.s.docs.close();
    w.s.docs = new PanelDocs({ addonId: 'a', panelId: 'p', host: docsHost, store: async () => store });
    // An action re-shells the panel with the editor on A.
    w.deliver(panelOf(8, 'A').shell);
    await tick();
    const open = t.frames().find((f) => f.kind === 'open' && f.docId === 'A');
    assert.ok(open, 'the committed editor asks for A');
    const core = new Y.Doc();
    core.clientID = 1;
    core.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
    core.getText('title').insert(0, 'Note');
    t.deliver({ kind: 'opened', requestId: open.requestId, handle: 11, access: 'write' });
    t.deliver({
      kind: 'hello', handle: 11, docId: 'A', access: 'write', clientId: 111, epoch: 0,
      stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
    });
    await tick();
    const a = store.resolve('a', 'A');
    a.editSourceDraft('# mine', 'sha', '# Note');
    assert.equal(a.sourceDraft.state, 'editing');
    const bound = w.s.docs.editor;
    assert.ok(bound);
    t.sent = [];

    // A to B, then a member that fails.
    const rev = w.s.store.revision();
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { tag: TAG.STATE_PATCH, panelEpoch: 8, baseRevision: rev, newRevision: rev + 1n, ops: [{ path: DOC, op: { kind: 'set', value: 'B' } }] },
        { ...slotContent('main', badFlex), panelEpoch: 8 },
      ],
    });
    await tick();
    assert.equal(w.s.awaitingShell, true, 'rolled back');
    assert.equal(w.s.store.read(DOC), 'A');
    assert.deepEqual(t.frames(), [], 'nothing on the collab transport');
    assert.equal(a.sourceDraft.state, 'editing', 'A is not saved as if it were left');
    assert.equal(w.s.docs.editor, bound);
    assert.equal(w.s.docs.shown.get('A'), bound);

    // The shell of the resync fails too: the editor on A stays bound.
    const failed = panelOf(9, 'B');
    w.deliver(
      { tag: TAG_BATCH, atomic: true, members: [failed.shell, { ...slotContent('main', badFlex), panelEpoch: 9 }] },
      { correlationId: w.client.sent.at(-1).corr, basisSeq: w.client.sent.at(-1).corr },
    );
    await tick();
    assert.equal(w.s.awaitingShell, true);
    assert.equal(w.s.docs.editor, bound, 'the restored editor keeps its binding');
    assert.equal(w.s.docs.shown.get('A'), bound);
    assert.equal(a.sourceDraft.state, 'editing');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    globalThis.fetch = hostFetch;
    w.close();
    store.endSession();
  }
});

test('a shell of an epoch already applied is never committed again, and nothing applies after AddonUnloaded', async () => {
  const w = await openLivePanel();
  try {
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    const corr = w.client.sent.at(-1).corr;
    const shell = { tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [], initialState: [{ path: ITEMS, value: [] }] };
    const patch = (rev, value, epoch = 8) => ({
      tag: TAG.STATE_PATCH, panelEpoch: epoch, baseRevision: BigInt(rev - 1), newRevision: BigInt(rev),
      ops: [{ path: ITEMS, op: { kind: 'append_array', value } }],
    });
    const batch = { tag: TAG_BATCH, atomic: true, members: [shell, patch(1, 'first')] };
    w.deliver(batch, { correlationId: corr, basisSeq: corr });
    w.deliver(patch(2, 'second'));
    assert.deepEqual(w.s.store.read(ITEMS), ['first', 'second']);
    // A replay of the epoch-8 Batch, and the shell alone.
    w.deliver(batch, { correlationId: corr, basisSeq: corr });
    w.deliver(shell);
    assert.deepEqual(w.s.store.read(ITEMS), ['first', 'second']);

    w.deliver({ tag: TAG_PANEL_ERROR, code: 0x1F04, message: 'addon unloaded' });
    assert.equal(w.s.ended, true);
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [{ ...shell, panelEpoch: 9 }, patch(1, 'late', 9)] });
    w.deliver(patch(3, 'late'));
    assert.equal(w.s.panelEpoch, 8);
    assert.deepEqual(w.s.store.read(ITEMS), ['first', 'second']);
  } finally {
    w.close();
  }
});

test('an open without a shell in 30 s is closed by its intent and its late shell is ignored', async (ctx) => {
  const w = await openLivePanel();
  try {
    ctx.mock.timers.enable({ apis: ['setTimeout'] });
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    const corr = w.client.sent.at(-1).corr;
    ctx.mock.timers.tick(29_999);
    assert.equal(w.client.kinds().at(-1), 'open');
    ctx.mock.timers.tick(1);
    const close = w.client.sent.at(-1).body;
    assert.equal(close.kind, 'close');
    assert.equal(close.epoch, 0n);
    assert.equal(close.openIntent, BigInt(corr));
    w.shell({ epoch: 8, correlationId: corr });
    assert.equal(w.s.awaitingShell, true, 'a late shell of the given-up open is ignored');
  } finally {
    w.close();
  }
});

test('a correlated PanelError of another open is ignored; an uncorrelated AddonUnloaded ends the session for good', async () => {
  const shellExtra = { collections: [{ id: 'docs', maxItems: 10 }] };
  let w = await openLivePanel({ shellExtra });
  try {
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'docs', baseSeq: 0, seq: 4,
      upserts: [{ id: 'private' }], removes: [], reset: true, finalChunk: true,
    });
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    const corr = w.client.sent.at(-1).corr;
    w.deliver({ tag: TAG_PANEL_ERROR, code: 0x1202, message: 'stale' }, { correlationId: corr - 3n });
    assert.equal(document.querySelector('.addon-app-shell p.error'), null);
    assert.equal(w.s.collections.itemCount(), 1);
    w.deliver({ tag: TAG_PANEL_ERROR, code: 0x1F04, message: 'addon unloaded' });
    assert.equal(w.s.ended, true);
    assert.match(document.querySelector('.addon-app-shell p.error').textContent, /addon unloaded/);
    const sent = w.client.sent.length;
    await reconnect(w);
    assert.equal(w.client.sent.length, sent, 'no resync after the addon was unloaded');
    w.close();
    w = await openLivePanel({ shellExtra, keepCollections: true });
    assert.equal(w.s.collections.itemCount(), 0, 'a revoked row must never flash before the next delta');
    assert.equal(w.client.sent[0].body.cursorsJson, undefined, 'the revoked cursor cannot resume');
  } finally {
    w.close();
  }
});

test('ctx.onActionSent fires before the frame leaves; ctx.onActionOutcome hears that call only, with retryAfterMs', async () => {
  const w = await openLivePanel();
  try {
    const seen = [];
    const renderer = w.s.renderer;
    renderer.onActionSent('set_on', ({ intent, panelEpoch }) => {
      seen.push(['sent', intent, panelEpoch, w.client.sent.some((f) => f.corr === intent)]);
      renderer.onActionOutcome(intent, (o) => seen.push(['outcome', intent, o.status, o.retryAfterMs]));
    });
    const first = sendAction('a', 'p', 7, 'set_on', {});
    const second = sendAction('a', 'p', 7, 'set_on', {});
    w.deliver(...ackOf(second, 'rate_limited', { retryAfterMs: 1500 }));
    assert.deepEqual(seen, [
      ['sent', first, 7, false],
      ['sent', second, 7, false],
      ['outcome', second, 'rate_limited', 1500],
    ]);
    // A new epoch drops every subscription.
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    w.shell({ epoch: 8 });
    assert.equal(w.s.outcomeListeners.size, 0);
    assert.equal(w.s.sentListeners.size, 0);
  } finally {
    w.close();
  }
});

test('regression: across a reconnect the spent id gates "new note" (is_falsy, then equals_path) on the real store and executor', async () => {
  const UI_NEW_SPENT = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'new_spent' }];
  const SP_NEW_ID = [{ kind: 'key', value: 'sp_new_id' }];
  const d1 = `note_${'1'.repeat(32)}`;
  const d2 = `note_${'2'.repeat(32)}`;
  const UI_SCRATCH = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'scratch' }];
  const backend = (id) => ({ kind: 'backend', action_id: id, params: {} });
  // `set_from` of the Notes UI: a one-element list_add that selects its value.
  const setFrom = (target, from) => ({
    kind: 'local',
    action: { kind: 'list_add', path: UI_SCRATCH, value: { kind: 'bound', path: from }, max_len: 1, select_path: target },
  });
  // The Notes gate: no reservation asks for one; a spent one asks for a new
  // one; only a fresh one creates, and the create sequence marks it spent
  // before `new_note` goes out.
  const newNote = {
    kind: 'local',
    action: {
      kind: 'conditional',
      when: { kind: 'is_falsy', path: SP_NEW_ID },
      then: backend('new_id_refresh'),
      else: {
        kind: 'local',
        action: {
          kind: 'conditional',
          when: { kind: 'equals_path', path: UI_NEW_SPENT, other: SP_NEW_ID },
          then: backend('new_id_refresh'),
          else: { kind: 'local', action: { kind: 'sequence', steps: [setFrom(UI_NEW_SPENT, SP_NEW_ID), backend('new_note')] } },
        },
      },
    },
  };
  const w = await openLivePanel({ initial: [{ path: SP_NEW_ID, value: d1 }] });
  try {
    const actions = () => w.client.sent.filter((f) => f.body.kind === 'action').map((f) => f.body.actionId);
    await w.s.executor.run(newNote);
    assert.deepEqual(actions(), ['new_note']);
    assert.equal(w.s.store.read(UI_NEW_SPENT), d1, 'the create marked its id spent');

    // Reconnect, the reservation not rotated (the shell names d1 again):
    // `__ui` lives in the session, not in storage.
    await reconnect(w);
    w.shell({ epoch: 3, initial: [{ path: SP_NEW_ID, value: d1 }] });
    assert.equal(w.s.store.read(UI_NEW_SPENT), d1, '__ui kept across the reconnect');
    await w.s.executor.run(newNote);
    assert.deepEqual(actions(), ['new_note', 'new_id_refresh'], 'a spent id never creates again');

    // Reconnect, the shell without any reservation: never a create.
    await reconnect(w);
    w.shell({ epoch: 4, initial: [] });
    await w.s.executor.run(newNote);
    assert.deepEqual(actions(), ['new_note', 'new_id_refresh', 'new_id_refresh']);

    // The refreshed reservation arrives: the next click creates.
    w.deliver({
      tag: TAG.STATE_PATCH, panelEpoch: 4, baseRevision: 0n, newRevision: 1n,
      ops: [{ path: SP_NEW_ID, op: { kind: 'set', value: d2 } }],
    });
    await w.s.executor.run(newNote);
    assert.deepEqual(actions(), ['new_note', 'new_id_refresh', 'new_id_refresh', 'new_note']);
  } finally {
    w.close();
  }
});

// ---- round 5: the atomic commit behaves like one-by-one application ----

// A real DocStore over a fake collab transport, the editor component that
// binds DOC, and the way Core opens A for it.
async function collabWorld() {
  globalThis.Document ??= window.Document;
  const hostFetch = globalThis.fetch;
  globalThis.fetch = (url, init) => (String(url).startsWith('/css/')
    ? Promise.resolve(new Response('', { headers: { 'Content-Type': 'text/css' } }))
    : hostFetch(url, init));
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  await import('../components/tf-rich-editor.js');
  const { Y, awareness: awarenessLib } = await import('/js/vendor/editor/editor-vendor.js');
  const { CollabClient } = await import('../lib/collab/collab-client.js');
  const { DocStore } = await import('../lib/collab/doc-store.js');
  const { PanelDocs } = await import('../lib/collab/doc-panel.js');
  const { RICHDOC_SCHEMA_VERSION } = await import('/js/generated/richdoc-schema.js');
  const json = (frame) => new TextEncoder().encode(JSON.stringify(frame, (_k, v) => (v instanceof Uint8Array ? { $u8: Array.from(v) } : v)));
  const codec = {
    bytes: json,
    decode: (bytes) => JSON.parse(new TextDecoder().decode(bytes), (_k, v) => (v && v.$u8 ? Uint8Array.from(v.$u8) : v)),
    encode: (frame) => [json(frame)],
  };
  const t = {
    sent: [], frameCb: null,
    isOpen: () => true,
    send: (body) => t.sent.push(codec.decode(body)),
    onFrame: (cb) => { t.frameCb = cb; return () => {}; },
    onLifecycle: () => () => {},
    deliver: (frame) => t.frameCb(codec.bytes(frame)),
    frames: () => t.sent.filter((f) => f.kind !== 'presence' && f.kind !== 'list_versions'),
  };
  const store = new DocStore({ client: new CollabClient({ codec, transport: t }), Y, awarenessLib, user: () => 'u1' });
  const DOC = [{ kind: 'key', value: 'doc' }];
  const HANDLES = [{ kind: 'key', value: 'handles' }];
  const editor = {
    tag: 0x0613, id: 'ed', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, DOC], [16, { kind: 'bound', path: DOC }], [17, { kind: 'literal', value: true }], [18, HANDLES], [22, 'note_reissue']],
  };
  return {
    t, store, DOC, HANDLES, editor,
    useIn(w) {
      const docsHost = w.s.docs.host;
      w.s.docs.close();
      w.s.docs = new PanelDocs({ addonId: 'a', panelId: 'p', host: docsHost, store: async () => store });
    },
    async openA() {
      const open = t.frames().find((f) => f.kind === 'open' && f.docId === 'A');
      assert.ok(open, 'the committed editor asks for A');
      const core = new Y.Doc();
      core.clientID = 1;
      core.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
      core.getText('title').insert(0, 'Note');
      t.deliver({ kind: 'opened', requestId: open.requestId, handle: 11, access: 'write' });
      t.deliver({
        kind: 'hello', handle: 11, docId: 'A', access: 'write', clientId: 111, epoch: 0,
        stateVector: Y.encodeStateVector(core), state: Y.encodeStateAsUpdate(core),
      });
      await tick();
      return store.resolve('a', 'A');
    },
    close() {
      globalThis.fetch = hostFetch;
      store.endSession();
    },
  };
}

test('switching A to B with a version picked for B never fetches it through A (round 13 #1)', async () => {
  const c = await collabWorld();
  const VMAP = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'vmap' }];
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    c.useIn(w);
    const editor = { ...c.editor, fields: [...c.editor.fields, [19, VMAP]] };
    w.deliver({
      tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [{ id: 'main', semantics: 'main_content' }],
      ui: { defaults: [{ path: VMAP, value: { B: 'v-of-b' } }], persist: [] },
      initialState: [{ path: c.DOC, value: 'A' }, { path: c.HANDLES, value: {} }],
    }, { correlationId: 0 });
    w.deliver({ ...slotContent('main', flexOf('box', [editor])), panelEpoch: 8 });
    await tick();
    await c.openA();
    await tick();
    assert.ok(document.querySelector('tf-rich-editor').view, 'A is mounted');
    c.t.sent = [];
    const rev = w.s.store.revision();
    w.deliver({
      tag: TAG.STATE_PATCH, panelEpoch: 8, baseRevision: rev, newRevision: rev + 1n,
      ops: [{ path: c.DOC, op: { kind: 'set', value: 'B' } }],
    });
    await tick();
    const frames = c.t.frames();
    assert.ok(frames.some((f) => f.kind === 'open' && f.docId === 'B'), 'B is asked for');
    assert.deepEqual(frames.filter((f) => f.kind === 'get_version'), [], 'no version through the handle of A');
  } finally {
    console.warn = realWarn;
    w.close();
    c.close();
  }
});

test('a pinned document observes its own write grant while another tab owns focus', async () => {
  const c = await collabWorld();
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  try {
    c.useIn(w);
    const active = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'active' }];
    const permission = { kind: 'collection_field', collection_id: 'docs', id_path: active, field: 'write' };
    const editor = { ...c.editor, fields: c.editor.fields.map(([k, v]) => [k, k === 17 ? permission : v]) };
    w.deliver({
      tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [{ id: 'main', semantics: 'main_content' }],
      ui: { defaults: [{ path: active, value: 'B' }], persist: [] }, collections: [{ id: 'docs', maxItems: 10 }],
      initialState: [{ path: c.DOC, value: 'A' }, { path: c.HANDLES, value: {} }],
    }, { correlationId: 0 });
    const delta = (seq, upserts) => w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 8, collectionId: 'docs', baseSeq: seq - 1, seq,
      upserts, removes: [], reset: seq === 1, finalChunk: true,
    });
    delta(1, [{ id: 'A', write: true }, { id: 'B', write: true }]);
    w.deliver({ ...slotContent('main', flexOf('box', [editor])), panelEpoch: 8 });
    await tick();
    await c.openA();
    const el = document.querySelector('tf-rich-editor');
    assert.ok(el.isEditable());
    delta(2, [{ id: 'A', write: false }]);
    assert.equal(el.isEditable(), false, 'a downgrade locks A even before its live handle is closed');
    delta(3, [{ id: 'B', write: false }]);
    assert.equal(w.s.awaitingShell, false, 'a grant delta for a hidden document must not resync the panel');
    assert.equal(c.store.resolve('a', 'A').handle, 11);
    delta(4, [{ id: 'A', write: true }]);
    assert.ok(el.isEditable(), 'B remaining read-only must not block A');
    assert.equal(c.t.frames().filter((f) => f.kind === 'open').length, 1);
  } finally {
    w.close();
    c.close();
  }
});

test('a reissue handle closed twice before Hello shows the open failure, not a stale unavailable note (round 15 #4)', async () => {
  const c = await collabWorld();
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    c.useIn(w);
    const editor = { ...c.editor, fields: c.editor.fields.map(([k, v]) => [k, k === 17 ? { kind: 'literal', value: null } : v]) };
    w.deliver({
      tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [{ id: 'main', semantics: 'main_content' }],
      initialState: [{ path: c.DOC, value: 'A' }, { path: c.HANDLES, value: {} }],
    }, { correlationId: 0 });
    w.deliver({ ...slotContent('main', flexOf('box', [editor])), panelEpoch: 8 });
    await tick();
    const el = document.querySelector('tf-rich-editor');
    const notices = [];
    let revision = w.s.store.revision();
    for (const handle of [41, 42]) {
      const sent = w.client.sent.filter((f) => f.body.kind === 'action' && f.body.actionId === 'note_reissue').at(-1);
      const { nonce } = JSON.parse(sent.body.paramsJson);
      w.deliver({ tag: TAG.STATE_PATCH, panelEpoch: 8, baseRevision: revision, newRevision: revision + 1n,
        ops: [{ path: c.HANDLES, op: { kind: 'set', value: { A: { note_id: 'A', handle, nonce } } } }] });
      revision += 1n;
      w.deliver({ tag: TAG.ACTION_ACK, panelEpoch: 8, actionId: 'note_reissue', status: 'ok' }, { correlationId: sent.corr, basisSeq: sent.corr });
      c.t.deliver({ kind: 'closed', handle, reason: 'unavailable' });
      await tick();
      notices.push(el.notice);
    }
    assert.deepEqual(notices, ['rich_editor_updating', 'rich_editor_open_failed'], 'the automatic retry, then the open failure');
  } finally {
    console.warn = realWarn;
    w.close();
    c.close();
  }
});

test('an Open handle closed twice before Hello shows the open failure, not unavailable (round 16 #3)', async () => {
  const c = await collabWorld();
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    c.useIn(w);
    w.deliver({
      tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [{ id: 'main', semantics: 'main_content' }],
      initialState: [{ path: c.DOC, value: 'A' }, { path: c.HANDLES, value: {} }],
    }, { correlationId: 0 });
    w.deliver({ ...slotContent('main', flexOf('box', [c.editor])), panelEpoch: 8 });
    await tick();
    const el = document.querySelector('tf-rich-editor');
    for (const handle of [41, 42]) {
      const open = c.t.frames().filter((f) => f.kind === 'open' && f.docId === 'A').at(-1);
      c.t.deliver({ kind: 'opened', requestId: open.requestId, handle, access: 'write' });
      c.t.deliver({ kind: 'closed', handle, reason: 'unavailable' });
      await tick();
    }
    assert.equal(c.t.frames().filter((f) => f.kind === 'open').length, 2, 'one automatic retry');
    assert.equal(el.notice, 'rich_editor_open_failed');
  } finally {
    console.warn = realWarn;
    w.close();
    c.close();
  }
});

test('reissue carries the open tabs as __ui.tabs, read when it leaves (SPEC 2.4 map limit)', async () => {
  const c = await collabWorld();
  const UI_TABS = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'tabs' }];
  const tabs = [{ id: 'A', title: 'Draft' }, { id: 'n9', title: 'Other' }];
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  try {
    c.useIn(w);
    // Not in the collection (writable null): only the server can hand A out.
    const editor = { ...c.editor, fields: c.editor.fields.map(([k, v]) => [k, k === 17 ? { kind: 'literal', value: null } : v]) };
    w.deliver({
      tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [{ id: 'main', semantics: 'main_content' }],
      ui: { defaults: [{ path: UI_TABS, value: tabs }], persist: [] },
      initialState: [{ path: c.DOC, value: 'A' }, { path: c.HANDLES, value: {} }],
    }, { correlationId: 0 });
    w.deliver({ ...slotContent('main', flexOf('box', [editor])), panelEpoch: 8 });
    await tick();
    const reissue = w.client.sent.filter((f) => f.body.kind === 'action' && f.body.actionId === 'note_reissue');
    assert.equal(reissue.length, 1);
    const params = JSON.parse(reissue[0].body.paramsJson);
    assert.deepEqual(params.doc_ids, ['A']);
    assert.deepEqual(params['__ui.tabs'], tabs);
  } finally {
    w.close();
    c.close();
  }
});

const flexOf = (id, children) => ({
  tag: 0x0101, id, handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, 'column'], [2, 'start'], [3, 'start'], [4, 'no_wrap'], [5, children]],
});

const boxOf = (id, children) => ({
  tag: 0x0115, id, handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[5, children]],
});

for (const [name, containerOf] of [['Flex', flexOf], ['Box', boxOf]]) test(`B1: an atomic Batch that resends or edits around the editor in a ${name} keeps the editor, its focus, scroll and document`, async () => {
  const c = await collabWorld();
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    c.useIn(w);
    w.deliver({
      tag: TAG.PANEL_SHELL, panelEpoch: 8, layout: null, slots: [{ id: 'main', semantics: 'main_content' }],
      initialState: [{ path: c.DOC, value: 'A' }, { path: c.HANDLES, value: {} }, { path: TITLE, value: 'Old' }],
    }, { correlationId: 0 });
    const fragment = (label) => containerOf('box', [c.editor, textNode('label', label)]);
    w.deliver({ ...slotContent('main', fragment('one')), panelEpoch: 8 });
    await tick();
    const a = await c.openA();
    a.editSourceDraft('# mine', 'sha', '# Note');
    const slot = () => document.querySelector('.addon-app-shell [data-slot-id="main"]');
    const editorEl = slot().querySelector('tf-rich-editor');
    assert.ok(editorEl);
    editorEl.tabIndex = 0;
    editorEl.focus();
    assert.equal(document.activeElement, editorEl);
    editorEl.scrollTop = 122;
    const scrolled = editorEl.scrollTop;
    c.t.sent = [];

    for (const label of ['one', 'two']) {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [{ ...slotContent('main', fragment(label)), panelEpoch: 8 }] });
      await tick();
      assert.equal(w.s.awaitingShell, false);
      assert.equal(slot().querySelector('tf-rich-editor'), editorEl, `the same editor (${label})`);
      assert.equal(document.activeElement, editorEl, 'focus stays');
      assert.equal(editorEl.scrollTop, scrolled, 'scroll stays');
      assert.ok(slot().textContent.includes(label));
    }
    assert.deepEqual(c.t.frames(), [], 'no leave, open or apply_markdown');
    assert.equal(a.sourceDraft.state, 'editing');
  } finally {
    console.warn = realWarn;
    w.close();
    c.close();
  }
});

const splitOf = (size) => ({
  tag: 0x0105, id: 'split', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, 'horizontal'], [1, { kind: 'px', value: size }], [2, 0], [3, 0], [4, true], [5, 'left'], [6, 'right']],
});
const tabsOf = (label) => ({
  tag: 0x010B, id: 'tabs', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, 'underlined'], [1, [[[0, 't1'], [1, { kind: 'literal', value: label }], [4, false]], [[0, 't2'], [1, { kind: 'literal', value: 'Two' }], [4, false]]]],
    [2, { kind: 'bound', path: UI_TAB }], [3, 'tab-body'], [4, 'default']],
});
const gridOf = (gap, child) => ({
  tag: 0x0102, id: 'grid', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, { kind: 'equal', count: 2 }], [1, gap], [4, [[[0, child], [1, 1], [2, 1]]]]],
});

for (const [name, before, after, editorSlot] of [
  ['Split whose primary_size changes', splitOf(120), splitOf(170), 'left'],
  ['Tabs whose tab label changes', tabsOf('One'), tabsOf('First'), 'tab-body'],
  ['Grid whose gap changes', null, null, null],
]) test(`B1: a ${name} keeps the editor in its slot, its focus and the slot content, atomic or not`, async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-rich-editor.js');
  bootstrapSdkRuntime();
  const editor = editorWithMeta('ed');
  // A Grid holds the editor itself; Split and Tabs hold it in a slot.
  const start = before ?? gridOf('sm', editor);
  const next = after ?? gridOf('lg', editor);
  const pictures = [];
  for (const atomic of [false, true]) {
    const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
    const realWarn = console.warn;
    console.warn = () => {};
    try {
      const fill = [slotContent('main', start)];
      if (editorSlot) fill.push(slotContent(editorSlot, editor));
      w.deliver({ tag: TAG_BATCH, atomic: true, members: fill });
      await tick();
      const shell = document.querySelector('.addon-app-shell');
      const editorEl = shell.querySelector('tf-rich-editor');
      assert.ok(editorEl, 'the editor is on the page');
      editorEl.tabIndex = 0;
      editorEl.focus();
      w.deliver({ tag: TAG_BATCH, atomic, members: [slotContent('main', next)] });
      await tick();
      assert.equal(w.s.awaitingShell, false, 'nothing resynced');
      // Identity, not deepEqual: a failing message must not print the DOM.
      assert.ok(shell.querySelector('tf-rich-editor') === editorEl, `the same editor (atomic: ${atomic})`);
      assert.ok(document.activeElement === editorEl, 'focus stays');
      pictures.push(panelPicture(w));
    } finally {
      console.warn = realWarn;
      w.close();
    }
  }
  assert.deepEqual(pictures[1], pictures[0], 'the atomic path ends as the plain one');
  assert.ok(JSON.stringify(pictures[0].tree).includes('tf-rich-editor'));
});

test('B3: a shortcut while the panel waits for its new shell starts nothing: no debounce, no local write, no action', async () => {
  const w = await openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }],
    shellExtra: {
      shortcuts: [
        { chord: 'Mod+S', handler: debouncedSave(5) },
        { chord: 'Escape', handler: localSet(UI_TAB, 'escaped') },
      ],
    },
  });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const modKey = chordFromEvent({ code: 'KeyS', ctrlKey: true }) === 'Mod+S' ? 'ctrlKey' : 'metaKey';
    const press = (init) => document.body.dispatchEvent(new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }));
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', badFlex)] });
    assert.equal(w.s.awaitingShell, true);
    const reopen = w.client.sent.at(-1).corr;
    w.client.sent.length = 0;
    press({ code: 'KeyS', key: 's', [modKey]: true });
    press({ code: 'Escape', key: 'Escape' });
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(w.s.store.read(UI_TAB), undefined, 'Escape wrote nothing');
    assert.equal(w.s.heldActions.size, 0, 'no debounced save is held for the new shell');
    w.shell({ epoch: 8, correlationId: reopen });
    await new Promise((r) => setTimeout(r, 20));
    assert.deepEqual(w.client.kinds(), [], 'nothing sent after the shell either');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

test('B4: slots inside a fragment of the same atomic Batch take the later members: content, clear and hide', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const lit = (value) => ({ kind: 'literal', value });
  const modal = (title) => ({
    tag: 0x0509, id: 'dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, lit(title)], [2, 'dialog-body'], [4, 'md'], [5, true], [6, false], [7, true]],
  });
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }, { id: 'dialog-body', semantics: 'modal' }] });
  const body = () => [...document.querySelectorAll('.addon-app-shell tf-modal [data-slot-id="dialog-body"]')];
  const batch = (...members) => {
    w.deliver({ tag: TAG_BATCH, atomic: true, members });
    assert.equal(w.s.awaitingShell, false);
  };
  try {
    // The parent of the dialog is replaced, then its body is filled.
    batch(slotContent('main', flexOf('box', [modal('One')])));
    batch(slotContent('main', flexOf('box', [modal('Two')])), slotContent('dialog-body', textNode('b', 'filled')));
    assert.equal(body().length, 1);
    assert.equal(body()[0].textContent, 'filled', 'the body of the new dialog has the content');

    // Created, filled and cleared in one Batch: empty.
    batch(slotContent('main', textNode('x', 'none')));
    batch(
      slotContent('main', flexOf('box', [modal('Three')])),
      slotContent('dialog-body', textNode('b', 'gone')),
      { tag: 0x0111, panelEpoch: 7, slotId: 'dialog-body' },
    );
    assert.equal(body().length, 1);
    assert.equal(body()[0].textContent.includes('gone'), false, 'the cleared content does not come back');

    // Created, filled and hidden in one Batch: hidden.
    batch(slotContent('main', textNode('x', 'none')));
    batch(
      slotContent('main', flexOf('box', [modal('Four')])),
      slotContent('dialog-body', textNode('b', 'shown')),
      { tag: TAG_SLOT_HIDE, panelEpoch: 7, slotId: 'dialog-body' },
    );
    assert.equal(body().length, 1);
    assert.equal(body()[0].hasAttribute('hidden'), true, 'the new body is hidden');
  } finally {
    w.close();
  }
});

// What the user sees of the panel and how its slots are registered: the
// element tree (tags, slot ids, hidden, a dialog's open state, text) and,
// per slot id, whether the registered container is the one on the page.
function panelPicture(w) {
  const shell = document.querySelector('.addon-app-shell');
  const tree = (node) => {
    if (node.nodeType === 3) return node.textContent.trim() || null;
    if (node.nodeType !== 1) return null;
    const marks = [
      node.getAttribute('data-slot-id') ? `slot=${node.getAttribute('data-slot-id')}` : '',
      node.hasAttribute('hidden') ? 'hidden' : '',
      node.localName === 'tf-modal' ? (node.hasAttribute('open') ? 'open' : 'closed') : '',
      // The tab the bar marks: '' is none, and a missing value marks the first.
      node.localName === 'tf-tabs' ? `value=${node.value ?? '(unset)'}` : '',
    ].filter(Boolean).join(',');
    return [`${node.localName}${marks ? `[${marks}]` : ''}`, ...[...node.childNodes].map(tree).filter((x) => x !== null)];
  };
  const slots = {};
  for (const el of shell.querySelectorAll('[data-slot-id]')) {
    const id = el.getAttribute('data-slot-id');
    slots[id] = w.s.slotManager.getSlotElement(id) === el;
  }
  return { tree: tree(shell), slots };
}

const lit = (value) => ({ kind: 'literal', value });
const modalOf = (title) => ({
  tag: 0x0509, id: 'dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, lit(title)], [2, 'dialog-body'], [4, 'md'], [5, true], [6, false], [7, true]],
});
const editorWithMeta = (id) => ({
  tag: 0x0613, id, handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, [{ kind: 'key', value: 'doc' }]], [12, 'meta']],
});
const slotClear = (slotId) => ({ tag: 0x0111, panelEpoch: 7, slotId });
const slotShow = (slotId) => ({ tag: TAG.SLOT_SHOW, panelEpoch: 7, slotId });
const slotHide = (slotId) => ({ tag: TAG_SLOT_HIDE, panelEpoch: 7, slotId });
const hideModal = (slotId) => ({ tag: TAG_COMMAND, panelEpoch: 7, command: { kind: 'hide_modal', slot_id: slotId } });
const statePatch = (path, value, revision) => ({
  tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
  ops: [{ path, op: { kind: 'set', value } }],
});
const modalCommand = (kind) => ({ tag: TAG_COMMAND, panelEpoch: 7, command: { kind, slot_id: 'dialog-body' } });

const PANEL_SLOTS = [{ id: 'main', semantics: 'main_content' }, { id: 'dialog-body', semantics: 'modal' }];

// Opens a panel showing `start` in `main` (none for null) and the `setup`
// members, applies `members` as one atomic Batch or as one Batch each, and
// returns the picture.
async function applyMembers(start, members, atomic, { setup = [], slots = PANEL_SLOTS } = {}) {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  await import('../components/tf-rich-editor.js');
  bootstrapSdkRuntime();
  const w = await openLivePanel({ slots });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const first = [...(start ? [slotContent('main', start)] : []), ...setup];
    if (first.length > 0) w.deliver({ tag: TAG_BATCH, atomic: true, members: first });
    await tick();
    const batches = atomic ? [members] : members.map((m) => [m]);
    for (const batch of batches) {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
      await tick();
    }
    assert.equal(w.s.awaitingShell, false, 'nothing resynced');
    return panelPicture(w);
  } finally {
    console.warn = realWarn;
    w.close();
  }
}

test('B5: slots a component owns and slots under a replaced parent resolve as the members applied one by one', async () => {
  const cases = [
    // The editor's meta slot exists from its render: clear and hide reach it.
    ['meta slot cleared', textNode('x', 'none'), [
      slotContent('main', flexOf('box', [editorWithMeta('ed')])),
      slotContent('meta', textNode('m', 'meta row')),
      slotClear('meta'),
    ]],
    ['meta slot hidden', textNode('x', 'none'), [
      slotContent('main', flexOf('box', [editorWithMeta('ed')])),
      slotContent('meta', textNode('m', 'meta row')),
      slotHide('meta'),
    ]],
    // The dialog moves into a kept Flex, then that Flex is replaced by a
    // Box holding a dialog with the same body slot, which is then filled.
    ['replaced parent of a same-slot dialog', flexOf('box', [textNode('a', 'a')]), [
      slotContent('main', flexOf('box', [modalOf('Two')])),
      slotContent('main', boxOf('box', [modalOf('Three')])),
      slotContent('dialog-body', textNode('b', 'filled')),
    ]],
  ];
  for (const [what, start, members] of cases) {
    const one = await applyMembers(start, members, false);
    const all = await applyMembers(start, members, true);
    assert.deepEqual(all, one, what);
  }
});

test('B5: a slot inside the content of another slot, or inside a static default, belongs to the content that holds it', async () => {
  const cases = [
    // `main` holds a Split whose pane holds an editor with a meta slot; `main`
    // is replaced by another editor with the same meta slot, then it is filled.
    ['a meta slot under a replaced pane', splitOf(120), [
      slotContent('main', editorWithMeta('other')),
      slotContent('meta', textNode('m', 'meta row')),
    ], { setup: [slotContent('left', editorWithMeta('ed'))] }],
    // The same with the pane filled in the same Batch: its meta slot exists
    // only in what the Batch has planned so far.
    ['a meta slot under a replaced pane filled in the same Batch', splitOf(120), [
      slotContent('left', editorWithMeta('ed')),
      slotContent('main', editorWithMeta('other')),
      slotContent('meta', textNode('m', 'meta row')),
    ]],
    // `main` shows a static default dialog; it is replaced, then the body of
    // the new dialog is filled.
    ['a dialog body under a replaced static default', null, [
      slotContent('main', modalOf('Two')),
      slotContent('dialog-body', textNode('b', 'filled')),
    ], { slots: [{ id: 'main', semantics: 'main_content', default_state: { kind: 'static', fragment: modalOf('Static') } }] }],
  ];
  for (const [what, start, members, options] of cases) {
    const one = await applyMembers(start, members, false, options);
    assert.ok(JSON.stringify(one.tree).includes(members.at(-1).fragment.fields[0][1].value), `${what}: the content lands one by one`);
    assert.deepEqual(await applyMembers(start, members, true, options), one, what);
  }
});

test('B6: a command with no slot to act on when it is queued acts on nothing, not on a slot created after it', async () => {
  const cases = [
    ['hide before the dialog exists', textNode('x', 'none'), [
      modalCommand('hide_modal'),
      slotContent('main', flexOf('box', [modalOf('Two')])),
    ]],
    ['hide after the dialog was cleared away', flexOf('box', [modalOf('One')]), [
      slotClear('main'),
      modalCommand('hide_modal'),
      slotContent('main', flexOf('box', [modalOf('Two')])),
    ]],
  ];
  for (const [what, start, members] of cases) {
    const one = await applyMembers(start, members, false);
    assert.ok(JSON.stringify(one.tree).includes('tf-modal[open]'), `${what}: the new dialog is open one by one`);
    assert.deepEqual(await applyMembers(start, members, true), one, what);
  }
});

test('B6: a queued command acts on the slot the members before it left', async () => {
  const start = flexOf('box', [modalOf('One')]);
  // The dialog is open; the hide is for it, not for the new one after it.
  const hideThenNew = [modalCommand('hide_modal'), slotContent('main', flexOf('box', [modalOf('Two')]))];
  const one = await applyMembers(start, hideThenNew, false);
  assert.ok(JSON.stringify(one.tree).includes('tf-modal[open]'), 'the new dialog is open when applied one by one');
  assert.deepEqual(await applyMembers(start, hideThenNew, true), one, 'and in one Batch');
});

test('a throwing effect resyncs; a component that cannot be displayed shows a placeholder, after a commit and inside one, and the panel stays', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  await import('../components/tf-list.js');
  const LIST = [[2, false], [3, 'default'], [4, false]];
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const badGrid = { tag: 0x0102, id: 'g', fields: [[0, { kind: 'equal', count: 0 }], [1, 'zero'], [4, []]] };
    const opens = () => w.client.kinds().filter((k) => k === 'open').length;
    const openPanel = (epoch, layout, templates) => {
      w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: epoch - 1 });
      const corr = w.client.sent.at(-1).corr;
      w.deliver({
        tag: TAG.PANEL_SHELL, panelEpoch: epoch, slots: [], layout, templates,
        initialState: [{ path: TITLE, value: 'Old' }], collections: [{ id: 'notes', maxItems: 100 }],
      }, { correlationId: corr, basisSeq: corr });
      assert.equal(w.s.awaitingShell, false);
      // Each case starts with no earlier render failure (no backoff pause).
      w.s.renderRetry.count = 0;
    };
    const resyncsOn = async (envelope) => {
      const before = opens();
      w.deliver(envelope);
      await new Promise((r) => setTimeout(r, 30));
      return opens() - before;
    };

    // An effect of the committed Batch throws.
    openPanel(9, textNode('t', 'ok'), []);
    w.s.store.subscribe(TITLE, () => { throw new Error('subscriber'); });
    const patch = { tag: TAG.STATE_PATCH, panelEpoch: 9, baseRevision: 0n, newRevision: 1n, ops: [{ path: TITLE, op: { kind: 'set', value: 'New' } }] };
    assert.equal(await resyncsOn({ tag: TAG_BATCH, atomic: true, members: [patch] }), 1, 'a throwing effect resyncs');

    // The list renders a row once the delta committed.
    const list = flexOf('root', [{ tag: 0x0212, id: 'rows', fields: [[0, []], [1, 'row'], ...LIST, [7, 'notes'], [9, 48]] }]);
    openPanel(12, list, [{ id: 'row', root: badGrid }, { id: 'bad', root: badGrid }]);
    const delta = {
      tag: TAG_COLLECTION_DELTA, panelEpoch: 12, collectionId: 'notes', baseSeq: 0, seq: 1,
      upserts: [{ id: 'n1' }], removes: [], reset: true, finalChunk: true,
    };
    assert.equal(await resyncsOn({ tag: TAG_BATCH, atomic: true, members: [delta] }), 0, 'a row that cannot be displayed resyncs nothing');
    assert.deepEqual(w.s.collections.cursors(), [{ collectionId: 'notes', seq: 1 }], 'the delta stays committed');

    openPanel(15, textNode('t', 'ok'), [{ id: 'bad', root: badGrid }]);
    const before = opens();
    const row = w.s.renderer.renderTemplate('bad', { id: 'x' });
    assert.equal(row.element.localName, 'tf-empty-state', 'the component shows a placeholder');
    assert.equal(row.element.getAttribute('message'), I18n.t('addon.component_failed'));
    assert.equal(opens(), before, 'and the panel is not rebuilt');

    // Inside the commit too: Core accepts a zero-column grid (no catalog
    // rule), so a rollback would only bring it back with the resync.
    const shellOpens = opens();
    openPanel(18, flexOf('root', [badGrid, textNode('t', 'ok')]), []);
    assert.equal(document.querySelectorAll('.addon-app-shell [data-tf-degraded]').length, 1, 'the grid shows a placeholder');
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(opens(), shellOpens + 1, 'and the shell commits: only its own open, no resync');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

test('B4: a render failure that repeats resyncs once per epoch, pauses longer each time and stops after three', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const count = (kind) => w.client.kinds().filter((k) => k === kind).length;
  try {
    let epoch = 7;
    let corr = w.client.sent.at(-1).corr;
    // The addon answers every open with the same broken content.
    const failOpenAnswer = () => w.deliver(
      { tag: TAG_BATCH, atomic: true, members: [{ ...slotContent('main', badFlex), panelEpoch: epoch }] },
      { correlationId: corr, basisSeq: corr },
    );
    const reopen = () => {
      corr = w.client.sent.at(-1).corr;
      epoch += 1;
      w.shell({ epoch, correlationId: corr });
      assert.equal(w.s.awaitingShell, false);
    };

    // First failure: one resync at once.
    failOpenAnswer();
    await wait(600);
    assert.equal(count('open'), 2, 'one resync for the failed epoch');
    assert.equal(count('close'), 1);

    // Second and third: after 500 ms and 1000 ms.
    for (const pause of [500, 1000]) {
      reopen();
      const opens = count('open');
      failOpenAnswer();
      await wait(pause - 150);
      assert.equal(count('open'), opens, `nothing before ${pause} ms`);
      await wait(250);
      assert.equal(count('open'), opens + 1, `the resync after ${pause} ms`);
    }

    // The fourth failure stops the panel: closed, no open, a reload button.
    reopen();
    const opens = count('open');
    const closes = count('close');
    failOpenAnswer();
    await wait(1200);
    assert.equal(count('open'), opens, 'no more resyncs');
    assert.equal(count('close'), closes + 1, 'the failed epoch is closed');
    const reload = document.querySelector('.addon-app-shell tf-button');
    assert.ok(reload, 'a reload button');
    w.lifecycle.forEach((cb) => cb({ type: 'open' }));
    await tick();
    assert.equal(count('open'), opens, 'a reconnect does not restart it either');

    // A manual reload opens the panel again; a commit after the reopen's
    // answer resets the count, so the next failure resyncs at once.
    reload.click();
    assert.equal(count('open'), opens + 1, 'reload opens the panel');
    reopen();
    failOpenAnswer();
    assert.equal(count('open'), opens + 2, 'counted from zero after a reload');
    reopen();
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [{ ...slotContent('main', textNode('t', 'fine')), panelEpoch: epoch }] });
    assert.ok(w.s.slotManager.getSlotElement('main').textContent.includes('fine'));
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [{ ...slotContent('main', badFlex), panelEpoch: epoch }] });
    assert.equal(count('open'), opens + 3, 'a successful commit reset the count');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

test('B4: an answer the codec refuses on every reopen stops after three resyncs; any other content that applies resets the count', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const count = (kind) => w.client.kinds().filter((k) => k === kind).length;
  try {
    let epoch = 7;
    // The addon answers every open with a shell Batch the codec refused
    // (a Spacer without size).
    const refusedAnswer = () => {
      const corr = w.client.sent.at(-1).corr;
      epoch += 1;
      w.deliver({
        tag: TAG_BATCH, atomic: true, refused: 'Spacer "s" without size',
        members: [{ tag: TAG.PANEL_SHELL, panelEpoch: epoch, layout: null, slots: [], initialState: [] }],
      }, { correlationId: corr, basisSeq: corr });
    };
    const opens = count('open');
    w.deliver({ tag: TAG_BATCH, atomic: true, refused: 'Spacer "s" without size', members: [slotContent('main', textNode('t', 'x'))] });
    assert.equal(count('open'), opens + 1, 'the first refusal resyncs at once');
    for (const pause of [500, 1000]) {
      refusedAnswer();
      await wait(pause + 100);
      assert.equal(count('open'), opens + (pause === 500 ? 2 : 3), `one resync after ${pause} ms`);
    }
    refusedAnswer();
    await wait(1200);
    assert.equal(count('open'), opens + 3, 'the fourth refusal stops the panel');
    assert.ok(document.querySelector('.addon-app-shell tf-button'), 'with a reload button');

    // Content outside a Batch that applies resets the count too.
    document.querySelector('.addon-app-shell tf-button').click();
    w.shell({ epoch: 20 });
    const fresh = count('open');
    w.deliver({ tag: TAG_BATCH, atomic: true, refused: 'Spacer "s" without size', members: [] });
    w.shell({ epoch: 21 });
    w.deliver({ ...slotContent('main', textNode('t', 'fine')), panelEpoch: 21 });
    await tick();
    assert.ok(w.s.slotManager.getSlotElement('main').textContent.includes('fine'));
    w.deliver({ tag: TAG_BATCH, atomic: true, refused: 'Spacer "s" without size', members: [] });
    assert.equal(count('open'), fresh + 2, 'a SlotContent that applied reset the count: the next refusal resyncs at once');
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

test('B6: an atomic Batch ends as its members applied one by one: initial commands, commands and state-driven visibility in order', async () => {
  const lit = (value) => ({ kind: 'literal', value });
  const modal = {
    tag: 0x0509, id: 'dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, lit('Dialog')], [2, 'dialog-body'], [4, 'md'], [5, true], [6, false], [7, true]],
  };
  const { w, isOpen } = await openModalPanel([]);
  try {
    // The shell closes the dialog, a Command after it opens it again.
    w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: 7 });
    const corr = w.client.sent.at(-1).corr;
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        {
          tag: TAG.PANEL_SHELL, panelEpoch: 9, layout: modal, initialState: [{ path: ON, value: false }],
          slots: [{ id: 'dialog-body', semantics: 'modal' }, { id: 'main', semantics: 'main_content', visibility: { kind: 'conditional', path: ON } }],
          initialCommands: [{ kind: 'hide_modal', slot_id: 'dialog-body' }],
        },
        { tag: TAG_COMMAND, panelEpoch: 9, command: { kind: 'show_modal', slot_id: 'dialog-body' } },
      ],
    }, { correlationId: corr, basisSeq: corr });
    await tick();
    assert.equal(w.s.awaitingShell, false);
    assert.equal(isOpen(), true, 'the later show_modal wins');

    // A hide, then a patch that makes the slot's condition true: visible.
    const main = w.s.slotManager.getSlotElement('main');
    assert.equal(main.hasAttribute('hidden'), true);
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { tag: TAG_SLOT_HIDE, panelEpoch: 9, slotId: 'main' },
        { tag: TAG.STATE_PATCH, panelEpoch: 9, baseRevision: 0n, newRevision: 1n, ops: [{ path: ON, op: { kind: 'set', value: true } }] },
      ],
    });
    await tick();
    assert.equal(w.s.awaitingShell, false);
    assert.equal(main.hasAttribute('hidden'), false, 'the later condition wins');
  } finally {
    w.close();
  }
});

test('B2: a rolled-back Batch opens no microphone and loads no image or video poster', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const realDevices = Object.getOwnPropertyDescriptor(navigator, 'mediaDevices');
  let asked = 0;
  Object.defineProperty(navigator, 'mediaDevices', {
    configurable: true,
    value: { getUserMedia: async () => { asked += 1; throw new Error('denied'); } },
  });
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }, { id: 'side', semantics: 'side_panel' }] });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const capture = {
      tag: 0x0612, id: 'mic', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
      fields: [[0, 'utterance'], [1, 'vad'], [7, ON]],
    };
    const image = {
      tag: 0x0224, id: 'img', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
      fields: [[0, { kind: 'literal', value: 'https://example.com/a.png' }], [1, 'A'], [4, 'cover'], [7, false], [8, false]],
    };
    w.deliver(slotContent('main', capture));
    await tick();
    const built = [];
    const render = w.s.renderer.render.bind(w.s.renderer);
    w.s.renderer.render = (component) => {
      const el = render(component);
      built.push(el);
      return el;
    };
    w.deliver({
      tag: TAG_BATCH, atomic: true,
      members: [
        { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 0n, newRevision: 1n, ops: [{ path: ON, op: { kind: 'set', value: true } }] },
        // A new capture rendered while the Batch already set it active.
        slotContent('main', flexOf('box', [capture, { ...capture, id: 'mic2' }])),
        slotContent('side', flexOf('media', [image, {
          tag: 0x0604, id: 'vid', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
          fields: [[0, { kind: 'literal', value: 'https://example.com/v.mp4' }], [2, { kind: '16:9' }], [3, 'none'],
            [4, false], [5, true], [6, 'cover'], [7, 'https://example.com/poster.png']],
        }])),
        slotContent('side', badFlex),
      ],
    });
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(w.s.awaitingShell, true, 'rolled back');
    assert.equal(asked, 0, 'neither the live nor the staged capture asked for the microphone');
    const imgs = built.flatMap((el) => [el, ...el.querySelectorAll('*')]).filter((el) => el.tagName === 'IMG');
    assert.ok(imgs.length > 0, 'the image was rendered');
    assert.ok(imgs.every((img) => !img.getAttribute('src')), 'and loads nothing');
    const videos = built.flatMap((el) => [el, ...el.querySelectorAll('*')]).filter((el) => el.tagName === 'VIDEO');
    assert.ok(videos.length > 0, 'the video was rendered');
    assert.ok(videos.every((v) => !v.poster && !v.getAttribute('src')), 'with no poster or source');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
    if (realDevices) Object.defineProperty(navigator, 'mediaDevices', realDevices);
    else delete navigator.mediaDevices;
  }
});

test('a Batch delivered from a subscriber of a running commit is applied after it, in order', async () => {
  const w = await openLivePanel();
  try {
    const patch = (base, value) => ({
      tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: base, newRevision: base + 1n,
      ops: [{ path: TITLE, op: { kind: 'set', value } }],
    });
    const toast = (title) => ({ tag: TAG_COMMAND, panelEpoch: 7, command: { kind: 'toast', tone: 'info', title } });
    let nested = false;
    w.s.store.subscribe(TITLE, () => {
      if (nested) return;
      nested = true;
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [patch(1n, 'Newer'), toast('inner')] });
    });
    const sent = w.client.sent.length;
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [patch(0n, 'New'), toast('outer')] });
    assert.equal(w.client.sent.length, sent, 'no resync');
    assert.equal(w.s.store.read(TITLE), 'Newer');
    assert.equal(w.s.store.revision(), 2n);
    const shown = toastsOf('info');
    assert.ok(shown.indexOf('outer') >= 0 && shown.indexOf('outer') < shown.indexOf('inner'), 'the running commit finishes first');
  } finally {
    w.close();
  }
});

const ACTIVE = [{ kind: 'key', value: 'active' }];
// A Tabs whose tab t1 shows template `dialog` (a Modal declaring dialog-body)
// and whose active tab is the server path `active`.
const templateTabs = {
  tag: 0x010B, id: 'tabs', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, 'underlined'], [1, [[[0, 't0'], [1, lit('Zero')], [4, false]], [[0, 't1'], [1, lit('One')], [4, false], [5, 'dialog']]]],
    [2, { kind: 'bound', path: ACTIVE }], [3, 'tab-body'], [4, 'default']],
};

test('round 8 B2: a state change that shows a Tabs template plans it where it stands, so later members of the Batch find its slots', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const members = [
    { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 0n, newRevision: 1n, ops: [{ path: ACTIVE, op: { kind: 'set', value: 't1' } }] },
    slotHide('dialog-body'),
    modalCommand('hide_modal'),
  ];
  const run = async (atomic) => {
    const w = await openLivePanel({
      slots: [{ id: 'main', semantics: 'main_content' }, { id: 'tab-body', semantics: 'modal' }, { id: 'dialog-body', semantics: 'modal' }],
      initial: [{ path: ACTIVE, value: 't0' }],
      shellExtra: { templates: [{ id: 'dialog', root: modalOf('Shown') }] },
    });
    const realWarn = console.warn;
    console.warn = () => {};
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', templateTabs)] });
      await tick();
      for (const batch of atomic ? [members] : members.map((m) => [m])) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
        await tick();
      }
      const body = w.s.slotManager.getSlotElement('dialog-body');
      return { resynced: w.s.awaitingShell, hidden: body?.hasAttribute('hidden'), open: body?.closest('tf-modal')?.hasAttribute('open') };
    } finally {
      console.warn = realWarn;
      w.close();
    }
  };
  const expected = { resynced: false, hidden: true, open: false };
  assert.deepEqual(await run(false), expected, 'one by one');
  assert.deepEqual(await run(true), expected, 'in one Batch');
});

test('round 15 #1: a tab switch that drops one template instance and makes another declaring the same slot leaves that slot to later members', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const tabsWith = (id) => ({ ...templateTabs,
    fields: [[0, 'underlined'], [1, [[[0, id], [1, lit(id)], [4, false], [5, 'dialog']]]], [2, lit(id)], [3, 'tab-body'], [4, 'default']] });
  const members = [slotContent('main', tabsWith('b')), slotHide('dialog-body'), modalCommand('hide_modal')];
  const run = async (atomic) => {
    const w = await openLivePanel({
      slots: [{ id: 'main', semantics: 'main_content' }, { id: 'tab-body', semantics: 'modal' }, { id: 'dialog-body', semantics: 'modal' }],
      shellExtra: { templates: [{ id: 'dialog', root: modalOf('Shown') }] },
    });
    const realWarn = console.warn;
    console.warn = () => {};
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', tabsWith('a'))] });
      await tick();
      for (const batch of atomic ? [members] : members.map((m) => [m])) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
        await tick();
      }
      const body = w.s.slotManager.getSlotElement('dialog-body');
      return { resynced: w.s.awaitingShell, hidden: body?.hasAttribute('hidden'), open: body?.closest('tf-modal')?.hasAttribute('open') };
    } finally {
      console.warn = realWarn;
      w.close();
    }
  };
  const expected = { resynced: false, hidden: true, open: false };
  assert.deepEqual(await run(false), expected, 'one by one');
  assert.deepEqual(await run(true), expected, 'in one Batch');
});

test('round 16 #1: a kept template instance whose slot id another instance held takes the slot when that one goes', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const item = (id) => [[0, id], [1, lit(id)], [4, false], [5, 'dialog']];
  const tabsOf = (ids, active) => ({ ...templateTabs,
    fields: [[0, 'underlined'], [1, ids.map(item)], [2, lit(active)], [3, 'tab-body'], [4, 'default']] });
  const steps = [slotContent('main', tabsOf(['a', 'b'], 'b')), slotContent('main', tabsOf(['b'], 'b')), slotHide('dialog-body'), modalCommand('hide_modal')];
  const run = async (atomic) => {
    const w = await openLivePanel({
      slots: [{ id: 'main', semantics: 'main_content' }, { id: 'tab-body', semantics: 'modal' }, { id: 'dialog-body', semantics: 'modal' }],
      shellExtra: { templates: [{ id: 'dialog', root: modalOf('Shown') }] },
    });
    const realWarn = console.warn;
    console.warn = () => {};
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', tabsOf(['a', 'b'], 'a'))] });
      await tick();
      for (const batch of atomic ? [steps] : steps.map((m) => [m])) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
        await tick();
      }
      const body = w.s.slotManager.getSlotElement('dialog-body');
      return { resynced: w.s.awaitingShell, connected: !!body?.isConnected, hidden: body?.hasAttribute('hidden'), open: body?.closest('tf-modal')?.hasAttribute('open') };
    } finally {
      console.warn = realWarn;
      w.close();
    }
  };
  const expected = { resynced: false, connected: true, hidden: true, open: false };
  assert.deepEqual(await run(false), expected, 'one by one');
  assert.deepEqual(await run(true), expected, 'in one Batch');

  // The whole Tabs goes: neither instance keeps the slot.
  const w = await openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }, { id: 'tab-body', semantics: 'modal' }],
    shellExtra: { templates: [{ id: 'dialog', root: modalOf('Shown') }] },
  });
  try {
    const batches = [
      [slotContent('main', tabsOf(['a', 'b'], 'a'))],
      [slotContent('main', tabsOf(['a', 'b'], 'b'))],
      // Content for the slot in the same Batch waits for a slot that exists.
      [slotContent('main', textNode('k', 'k')), slotContent('dialog-body', textNode('late', 'late'))],
    ];
    for (const members of batches) {
      w.deliver({ tag: TAG_BATCH, atomic: true, members });
      await tick();
    }
    assert.equal(w.s.slotManager.hasSlot('dialog-body'), false, 'no slot on a removed instance');
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', tabsOf(['a'], 'a'))] });
    await tick();
    assert.ok(w.s.slotManager.getSlotElement('dialog-body')?.textContent.includes('late'), 'the waiting content reaches the new instance');
  } finally {
    w.close();
  }
});

test('round 20 #1, round 21 #1: a dialog left open in a hidden tab takes no key, no focus and no shortcut', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const item = (id) => [[0, id], [1, lit(id)], [4, false], [5, 'dialog']];
  const tabsOf = (active) => ({ ...templateTabs,
    fields: [[0, 'underlined'], [1, [item('a'), item('b')]], [2, lit(active)], [3, 'tab-body'], [4, 'default']] });
  const w = await openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }, { id: 'tab-body', semantics: 'modal' }, { id: 'dialog-body', semantics: 'modal' }],
    shellExtra: {
      templates: [{ id: 'dialog', root: modalOf('Shown') }],
      shortcuts: [{ chord: 'Mod+S', handler: localSet(UI_TAB, 'saved') }],
    },
  });
  // The browser's own rule, which happy-dom's stylesheet lacks.
  const ua = document.createElement('style');
  ua.textContent = '[hidden] { display: none; }';
  document.head.appendChild(ua);
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    // Each tab's template shows its dialog; A's stays open while its tab is hidden.
    for (const active of ['a', 'b']) {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', tabsOf(active))] });
      await tick();
    }
    const dialogs = [...document.querySelectorAll('.addon-app-shell tf-modal')];
    assert.equal(dialogs.length, 2);
    assert.ok(dialogs[0].closest('[hidden]') && dialogs[0].hasAttribute('open'), 'A keeps its dialog open in its hidden tab');
    // The user closes the dialog B shows.
    dialogs[1].querySelector('.tf-modal-close').click();
    await tick();
    assert.equal(dialogs[1].hasAttribute('open'), false);
    // Round 21 #1: the hidden dialog takes neither focus nor Tab nor Escape.
    assert.ok(!dialogs[0].contains(document.activeElement), 'focus does not go into the hidden dialog');
    const key = (name) => {
      const ev = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: name, code: name });
      document.body.dispatchEvent(ev);
      return ev;
    };
    assert.equal(key('Tab').defaultPrevented, false, 'Tab is not trapped');
    key('Escape');
    assert.equal(dialogs[0].hasAttribute('open'), true, 'Escape leaves the hidden dialog open');
    const modKey = chordFromEvent({ code: 'KeyS', ctrlKey: true }) === 'Mod+S' ? 'ctrlKey' : 'metaKey';
    const e = new window.KeyboardEvent('keydown', { bubbles: true, cancelable: true, code: 'KeyS', key: 's', [modKey]: true });
    document.body.dispatchEvent(e);
    await tick();
    assert.equal(w.s.store.read(UI_TAB), 'saved');
  } finally {
    console.warn = realWarn;
    ua.remove();
    w.close();
  }
});

// Protocol: a clear resets the slot to its default content, so content
// buffered for a declared slot that does not exist yet goes too.
test('round 9: a value only the renderer cannot show degrades its component in a subscriber, a probe or a formatter, and nothing resyncs', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const w = await openLivePanel();
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const VALUE = [{ kind: 'key', value: 'v' }];
    const NODES = [{ kind: 'key', value: 'nodes' }];
    const EXPANDED = [{ kind: 'key', value: 'expanded' }];
    const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
    const opens = () => w.client.kinds().filter((k) => k === 'open').length;
    const degraded = () => document.querySelectorAll('.addon-app-shell [data-tf-degraded]').length;
    const openPanel = (epoch, children, initialState) => {
      w.deliver({ tag: TAG.PANEL_RESET, panelEpoch: epoch - 1 });
      const corr = w.client.sent.at(-1).corr;
      w.deliver({
        tag: TAG.PANEL_SHELL, panelEpoch: epoch, slots: [], layout: flexOf('root', [...children, textNode('t', 'ok')]),
        templates: [], initialState, collections: [{ id: 'notes', maxItems: 100 }],
      }, { correlationId: corr, basisSeq: corr });
      assert.equal(w.s.awaitingShell, false);
      w.s.renderRetry.count = 0;
    };
    const settle = async (envelope) => {
      const before = opens();
      w.deliver(envelope);
      await new Promise((r) => setTimeout(r, 30));
      return opens() - before;
    };
    const set = (epoch, path, value) => ({
      tag: TAG.STATE_PATCH, panelEpoch: epoch, baseRevision: 0n, newRevision: 1n, ops: [{ path, op: { kind: 'set', value } }],
    });

    // A Gauge range Core accepts holds a value no Date can: its subscriber
    // formats it after the patch committed.
    const gauge = leaf(0x021C, 'g', [[0, { kind: 'bound', path: VALUE }], [1, 0], [2, 1e16], [4, 'arc'],
      [6, { kind: 'date', style: 'short' }], [7, 120]]);
    openPanel(9, [gauge], [{ path: VALUE, value: 1000 }]);
    assert.equal(degraded(), 0);
    assert.equal(await settle(set(9, VALUE, 8.8e15)), 0, 'a subscriber that cannot show the value resyncs nothing');
    assert.equal(degraded(), 1, 'the gauge shows a placeholder');
    assert.equal(w.s.store.revision(), 1n, 'and the patch stays committed');

    // The same inside an atomic Batch: a Tree node count below zero.
    const tree = leaf(0x0213, 'tr', [[0, NODES], [1, { kind: 'bound', path: EXPANDED }], [3, 'default'], [4, false]]);
    const nodes = (count) => [{ id: 'a', label: 'A', count }];
    openPanel(12, [tree], [{ path: NODES, value: nodes(0.5) }, { path: EXPANDED, value: [] }]);
    assert.equal(degraded(), 0, 'a fractional count is a number the catalog allows');
    assert.equal(await settle({ tag: TAG_BATCH, atomic: true, members: [set(12, NODES, nodes(-1))] }), 0, 'nothing resyncs');
    assert.equal(degraded(), 1, 'the tree shows a placeholder');
    assert.equal(w.s.store.revision(), 1n);

    // A collection listener: the gauge shows a field of the selected row.
    const SEL = [{ kind: 'key', value: 'sel' }];
    const field = { kind: 'collection_field', collection_id: 'notes', id_path: SEL, field: 'at' };
    openPanel(14, [{ ...gauge, fields: [[0, field], ...gauge.fields.slice(1)] }], [{ path: SEL, value: 'n1' }]);
    const delta = {
      tag: TAG_COLLECTION_DELTA, panelEpoch: 14, collectionId: 'notes', baseSeq: 0, seq: 1,
      upserts: [{ id: 'n1', at: 8.8e15 }], removes: [], reset: true, finalChunk: true,
    };
    assert.equal(await settle({ tag: TAG_BATCH, atomic: true, members: [delta] }), 0, 'nothing resyncs');
    assert.equal(degraded(), 1, 'the gauge shows a placeholder');
    assert.deepEqual(w.s.collections.cursors(), [{ collectionId: 'notes', seq: 1 }], 'and the delta stays committed');

    // A format the renderer probes at render: more decimals than it shows,
    // a currency Intl does not know. The shell commits around them.
    const text = (id, format) => leaf(0x0201, id, [[0, { kind: 'bound', path: VALUE }], [1, 'body'], [6, format]]);
    const before = opens();
    openPanel(15, [text('d', { kind: 'number', decimals: 21, thousands_sep: false }), text('c', { kind: 'currency', code: 'EURO' })],
      [{ path: VALUE, value: 2 }]);
    await new Promise((r) => setTimeout(r, 30));
    assert.equal(degraded(), 2, 'both texts show a placeholder');
    assert.equal(opens(), before + 1, 'and the shell commits: only its own open');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

// Round 10: the guarantee behind "a value Core accepts never rolls a Batch
// back" is behavioural, not a scan of the source: every format and every
// heatmap scale meets boundary values in real Batches, rendered inside the
// commit and re-applied by a subscriber when the commit flushes.
test('round 10 B3: every format and scale meets boundary values in real Batches, and nothing resyncs', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const VALUE = [{ kind: 'key', value: 'v' }];
  const CELLS = [{ kind: 'key', value: 'cells' }];
  const w = await openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: VALUE, value: 0 }, { path: CELLS, value: [] }],
  });
  const realWarn = console.warn;
  console.warn = () => {};
  const realError = console.error;
  console.error = () => {};
  try {
    const leaf = (tag, id, fields, extra = {}) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null, ...extra });
    const FORMATS = [
      { kind: 'plain' }, { kind: 'number', decimals: 2, thousands_sep: true }, { kind: 'number', decimals: 20, thousands_sep: false },
      { kind: 'currency', code: 'EUR' }, { kind: 'percent', decimals: 1 }, { kind: 'bytes', base: '1024' }, { kind: 'bytes', base: '1000' },
      { kind: 'duration', style: 'short' }, { kind: 'duration', style: 'long' }, { kind: 'duration', style: 'stopwatch' },
      { kind: 'date', style: 'full' }, { kind: 'time', style: 'short' }, { kind: 'datetime', style: 'compact' }, { kind: 'datetime', style: 'long' },
      { kind: 'relative' },
    ];
    const bucket = (threshold) => [[0, threshold], [1, 'success']];
    const SCALES = [
      { kind: 'linear', min: -1e308, max: 1e308, color_from: 'info', color_to: 'critical' },
      { kind: 'linear', min: 0, max: 1, color_from: 'info', color_to: 'critical' },
      { kind: 'logarithmic', min: 1e-300, max: 1e300, base: 10 },
      { kind: 'categorical', buckets: [bucket(10), bucket(5)] },
      { kind: 'categorical', buckets: [bucket(5), bucket(5), bucket(-1e308)] },
      { kind: 'categorical', buckets: [bucket(0)] },
    ];
    const VALUES = [0, -1, 0.5, 9007199254740993n, -(2n ** 63n), 2n ** 64n - 1n, 1e308, -1e308, 8.64e15, 8.8e15, -8.8e15,
      Number.NaN, Number.POSITIVE_INFINITY, '', 'x', true, [1], { a: 1 }, new Uint8Array([1])];
    let round = 0;
    // Fresh ids each round: the components are rendered inside the commit.
    const content = () => {
      round += 1;
      const kids = [];
      FORMATS.forEach((format, i) => {
        kids.push(leaf(0x0201, `t${round}-${i}`, [[0, { kind: 'bound', path: VALUE }], [1, 'body'], [6, format]]));
        kids.push(leaf(0x0201, `b${round}-${i}`, [[0, lit('')], [1, 'body']], { bind: { kind: 'text', path: VALUE, format } }));
        kids.push(leaf(0x021C, `g${round}-${i}`, [[0, { kind: 'bound', path: VALUE }], [1, -1e308], [2, 1e308], [4, 'arc'], [6, format], [7, 120]]));
      });
      SCALES.forEach((scale, i) => kids.push(leaf(0x021B, `h${round}-${i}`, [
        [0, [[[0, 'r'], [1, lit('R')]]]], [1, [[[0, 'c'], [1, lit('C')]]]], [2, CELLS], [3, scale], [4, 'bottom'], [5, 16], [6, true],
      ])));
      return flexOf(`f${round}`, kids);
    };
    const opens = () => w.client.kinds().filter((k) => k === 'open').length;
    let revision = 0n;
    const patch = (value) => {
      revision += 1n;
      return { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: revision - 1n, newRevision: revision,
        ops: [{ path: VALUE, op: { kind: 'set', value } }, { path: CELLS, op: { kind: 'set', value: [{ row_id: 'r', col_id: 'c', value }] } }] };
    };
    const before = opens();
    const { formatValue } = await import('../sdk-runtime/bind-resolver.js');
    const locale = w.s.renderer.locale;
    // A map of the state reads as its JSON (stateMap), any other value as String.
    const asString = (value) => (value?.constructor === Object ? JSON.stringify(value) : String(value));
    const formats = (value, format) => {
      try { return formatValue(value, format, locale); } catch { return null; }
    };
    // What every component of the current round must show for `value`. A
    // value its format cannot show degrades a bound component in place
    // (DisplayError) and the Text shows it as a string, as rendered alone.
    const expectShown = (value, shown) => {
      const finite = typeof value === 'number' && Number.isFinite(value);
      const kids = [...document.querySelector(`[data-component-id="f${round}"]`).children];
      const degraded = (el) => el.hasAttribute('data-tf-degraded');
      FORMATS.forEach((format, i) => {
        const what = `${shown} as ${JSON.stringify(format)}`;
        const [text, bound, gauge] = kids.slice(3 * i, 3 * i + 3);
        const label = formats(value, format);
        assert.equal(text.getAttribute('data-component-id'), `t${round}-${i}`);
        assert.equal(text.textContent, label ?? asString(value), `${what}: the bound Text`);
        if (label === null) assert.ok(degraded(bound), `${what}: the text bind degrades`);
        else assert.equal(bound.textContent, label, `${what}: the text bind`);
        const gaugeLabel = finite ? formats(Math.max(-1e308, Math.min(1e308, value)), format) : null;
        if (finite && gaugeLabel === null) {
          assert.ok(degraded(gauge), `${what}: the gauge degrades`);
          return;
        }
        assert.equal(gauge.getAttribute('data-component-id'), `g${round}-${i}`);
        assert.equal(gauge.getAttribute('value'), finite ? String(value) : 'NaN', `${what}: the gauge value`);
        assert.equal(gauge.getAttribute('display-value'), gaugeLabel, `${what}: the gauge text`);
      });
      const v = finite ? value : 0;
      const cells = kids.slice(3 * FORMATS.length).map((heatmap) => heatmap.values);
      const linear = (scale) => [[(v - scale.min) / (scale.max - scale.min)]];
      const log = (scale) => [[v > 0 ? (Math.log10(v) - Math.log10(scale.min)) / (Math.log10(scale.max) - Math.log10(scale.min)) : 0]];
      // The lowest threshold the value does not exceed, the last one above all.
      const bucket = (scale) => {
        const sorted = scale.buckets.map(([[, t]]) => t).sort((a, b) => a - b);
        const at = sorted.findIndex((t) => v <= t);
        return [[sorted.length > 1 ? (at < 0 ? sorted.length - 1 : at) / (sorted.length - 1) : 0]];
      };
      assert.deepEqual(cells, [
        linear(SCALES[0]), linear(SCALES[1]), log(SCALES[2]), bucket(SCALES[3]), bucket(SCALES[4]), bucket(SCALES[5]),
      ], `${shown}: the heatmap cells`);
    };
    for (const value of VALUES) {
      const shown = String(typeof value === 'bigint' ? `${value}n` : value);
      // Rendered at 0, then the value reaches the subscribers as the commit flushes.
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [patch(0), slotContent('main', content()), patch(value)] });
      await tick();
      expectShown(value, `${shown} applied after the render`);
      // Rendered inside the commit with the value already in the state.
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [patch(value), slotContent('main', content())] });
      await tick();
      expectShown(value, `${shown} rendered with the value`);
      assert.equal(w.s.awaitingShell, false, `${shown}: nothing resyncs`);
      assert.equal(w.s.store.revision(), revision, `${shown}: every patch stays committed`);
    }
    assert.equal(opens(), before, 'no panel was reopened');
  } finally {
    console.warn = realWarn;
    console.error = realError;
    w.close();
  }
});

// Round 10 B2: the trial update on a copy passed with the state of its
// member; the real update at the flush read the state a later member of the
// same Batch wrote, could not show it and was treated as a broken plan.
test('round 10 B2: a value only the committed state holds degrades the updated component in place, and nothing resyncs', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const NODES = [{ kind: 'key', value: 'nodes' }];
  const EXPANDED = [{ kind: 'key', value: 'expanded' }];
  const nodes = (count) => [{ id: 'a', label: 'A', count }];
  const w = await openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: NODES, value: nodes(1) }, { path: EXPANDED, value: [] }],
  });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const tree = (lazy) => ({ tag: 0x0213, id: 'tr', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
      fields: [[0, NODES], [1, { kind: 'bound', path: EXPANDED }], [3, 'default'], [4, lazy]] });
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', flexOf('f', [tree(false), textNode('t', 'ok')]))] });
    await tick();
    const opens = w.client.kinds().filter((k) => k === 'open').length;
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [
      slotContent('main', flexOf('f', [tree(true), textNode('t', 'ok')])),
      { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 0n, newRevision: 1n, ops: [{ path: NODES, op: { kind: 'set', value: nodes(-1) } }] },
    ] });
    await tick();
    assert.equal(w.s.awaitingShell, false, 'nothing resyncs');
    assert.equal(w.client.kinds().filter((k) => k === 'open').length, opens);
    assert.equal(w.s.store.revision(), 1n, 'the patch stays committed');
    const main = w.s.slotManager.getSlotElement('main');
    assert.deepEqual([...main.querySelector('[data-component-id="f"]').children].map((el) => el.getAttribute('data-component-id') ?? el.localName),
      ['tf-empty-state', 't'], 'the tree shows a placeholder where it stood, its sibling stays');
    // The slot goes on from what it shows: the next content renders the tree anew.
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [
      { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 1n, newRevision: 2n, ops: [{ path: NODES, op: { kind: 'set', value: nodes(2) } }] },
      slotContent('main', flexOf('f', [tree(false), textNode('t', 'ok')])),
    ] });
    await tick();
    assert.equal(w.s.awaitingShell, false);
    assert.equal(main.querySelectorAll('[data-tf-degraded]').length, 0, 'and shows it again');
    assert.ok(main.querySelector('[data-component-id="tr"]'));
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

// Round 10 B4: a template instance that degraded while its tab was hidden
// left a visible placeholder beside the active tab, and the instance kept
// pointing at the removed element.
test('round 10 B4: a hidden template instance degrades hidden, and its tab shows and drops the placeholder', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const VALUE = [{ kind: 'key', value: 'v' }];
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const gauge = leaf(0x021C, 'g', [[0, { kind: 'bound', path: VALUE }], [1, 0], [2, 1e16], [4, 'arc'], [6, { kind: 'date', style: 'short' }], [7, 120]]);
  const w = await openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: VALUE, value: 1000 }, { path: ACTIVE, value: 'a' }],
    shellExtra: { templates: [{ id: 'ga', root: gauge }, { id: 'tb', root: textNode('tb', 'b') }] },
  });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const tab = (id, template) => [[0, id], [1, lit(id)], [4, false], [5, template]];
    const tabs = (items) => leaf(0x010B, 'tabs', [[0, 'underlined'], [1, items], [2, ACTIVE_BOUND], [3, 'tab-body'], [4, 'default']]);
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', tabs([tab('a', 'ga'), tab('b', 'tb')]))] });
    await tick();
    const pane = document.querySelector('.tf-tabs-content--template');
    const set = (path, value, revision) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
      ops: [{ path, op: { kind: 'set', value } }] });
    const visible = () => [...pane.children].filter((el) => !el.hidden).map((el) => el.getAttribute('data-component-id') ?? el.localName);
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [set(ACTIVE, 'b', 1)] });
    await tick();
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [set(VALUE, 8.8e15, 2)] });
    await tick();
    assert.equal(w.s.awaitingShell, false);
    assert.equal(pane.querySelectorAll('[data-tf-degraded]').length, 1, 'the gauge degraded');
    assert.deepEqual(visible(), ['tb'], 'only the active tab shows: the placeholder stays hidden');
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [set(ACTIVE, 'a', 3)] });
    await tick();
    assert.deepEqual(visible(), ['tf-empty-state'], 'its tab shows the placeholder');
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', tabs([tab('b', 'tb')]))] });
    await tick();
    assert.equal(pane.querySelectorAll('[data-tf-degraded]').length, 0, 'a removed tab takes its placeholder along');
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

// Round 10 B5: each level of nested template Tabs revisited every tree
// adopted below it, 2^n visits for n levels.
test('round 10 B5: nested template Tabs register their slots visiting each adopted tree once', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  const { SlotManager } = await import('../sdk-runtime/slot-manager.js');
  bootstrapSdkRuntime();
  const LEVELS = 14;
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const nested = (i) => leaf(0x010B, `n${i}`, [[0, 'underlined'], [1, [[[0, 'x'], [1, lit('X')], [4, false], [5, `tpl${i + 1}`]]]],
    [2, lit('x')], [3, `c${i}`], [4, 'default']]);
  const templates = Array.from({ length: LEVELS }, (_, i) => ({ id: `tpl${i + 1}`, root: i + 1 < LEVELS ? nested(i + 1) : textNode('deep', 'deep') }));
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }], shellExtra: { templates } });
  const real = SlotManager.prototype._registerOwnSlots;
  let visits = 0;
  SlotManager.prototype._registerOwnSlots = function counted(node) {
    visits += 1;
    return real.call(this, node);
  };
  try {
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', nested(0))] });
    await tick();
    assert.equal(w.s.awaitingShell, false);
    for (let i = 0; i < LEVELS; i++) assert.ok(w.s.slotManager.hasSlot(`c${i}`), `level ${i} registered`);
    assert.ok(visits <= 2 * (LEVELS + 1), `one visit per tree, not per path: ${visits}`);
  } finally {
    SlotManager.prototype._registerOwnSlots = real;
    w.close();
  }
});

// Round 10: the plan of a Tabs update is undone with its rollback. While a
// rolled-back panel waits for its shell, its tab bar still answers a click
// from the configuration it shows, not from the plan that was dropped.
test('round 10: a rolled-back Tabs update leaves the tab bar on the tabs it shows', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const w = await openLivePanel({ slots: PROPERTY_SLOTS, initial: [{ path: ON, value: false }, { path: ACTIVE, value: 't0' }],
    shellExtra: { templates: [{ id: 'tpl', root: TPL_MODAL }] } });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', propertyTemplateTabs('Zero'))] });
    await tick();
    // The update removing t1 is planned, then a later member fails the commit.
    const broken = { tag: 0x7F7F, id: 'broken', fields: [], handlers: null, bind: null, a11y: null, visibility: null, test_id: null };
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [
      slotContent('main', propertyTemplateTabs('Zero', ACTIVE_BOUND, false)), slotContent('main', broken),
    ] });
    await tick();
    assert.equal(w.s.awaitingShell, true, 'the commit rolled back and the panel resyncs');
    const pane = document.querySelector('.tf-tabs-content--template');
    assert.equal(pane.children.length, 0);
    const change = new window.CustomEvent('change', { detail: { value: 't1' } });
    document.querySelector('[data-component-id="ttabs"] tf-tabs').dispatchEvent(change);
    assert.equal(pane.children.length, 1, 't1 still exists: its template is instantiated');
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

// An active id that resolves to null, or to no tab, marks none: tf-tabs
// takes a missing (or "null") value as its first tab, and only '' as none.
test('round 11: a Tabs whose active id is null or unknown marks no tab', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const w = await openLivePanel({ slots: PROPERTY_SLOTS, initial: [{ path: ACTIVE, value: 't0' }],
    shellExtra: { templates: [{ id: 'tpl', root: TPL_MODAL }] } });
  try {
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', propertyTemplateTabs('Zero', ACTIVE_BOUND, false))] });
    await tick();
    const bar = document.querySelector('[data-component-id="ttabs"] tf-tabs');
    assert.equal(bar.value, 't0');
    // A null id is the path deleted (state carries no explicit null).
    const deleteActive = (revision) => ({ ...setActive(null, revision), ops: [{ path: ACTIVE, op: { kind: 'delete' } }] });
    for (const [revision, value] of [[1, null], [2, 't0'], [3, 'zz']]) {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [value === null ? deleteActive(revision) : setActive(value, revision)] });
      await tick();
      assert.equal(bar.value, value === 't0' ? 't0' : '', `active ${value}`);
    }
    assert.equal(w.s.awaitingShell, false);
  } finally {
    w.close();
  }
});

// Round 12 B7: the check of an atomic Batch marked the slots and paths of
// its members on the live freshness gate, so a Batch skipped as a whole (a
// member for another panel, or of another epoch) still made older messages
// for those slots stale.
for (const [name, other] of [
  ['a member for another panel', { panelId: 'elsewhere' }],
  ['a member of another epoch', { panelEpoch: 99 }],
]) test(`round 12 B7: a Batch skipped for ${name} marks nothing fresher`, async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const V = [{ kind: 'key', value: 'v' }];
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }], initial: [{ path: V, value: 0 }] });
  const realWarn = console.warn;
  console.warn = () => {};
  try {
    const shown = () => document.querySelector('[data-slot-id="main"] > [data-component-id]')?.getAttribute('data-component-id');
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [
      slotContent('main', textNode('skipped', 'x'), { stateOverlay: [{ path: V, value: 5 }] }),
      { ...slotContent('main', textNode('other', 'y')), ...other },
    ] }, { basisSeq: 20n });
    await tick();
    assert.equal(shown(), undefined, 'the Batch was skipped');
    w.deliver(slotContent('main', textNode('older', 'z'), { stateOverlay: [{ path: V, value: 1 }] }), { basisSeq: 19n });
    await tick();
    assert.deepEqual([shown(), w.s.store.read(V), w.s.awaitingShell], ['older', 1, false]);
  } finally {
    console.warn = realWarn;
    w.close();
  }
});

// Delivers `members` to a panel `open` builds, once as one atomic Batch and
// once one by one, and returns what `read` sees after each. A member that is
// a function is called with the panel first (to build revision chains).
async function bothWays(open, setup, members, read) {
  const out = {};
  for (const atomic of [false, true]) {
    const w = await open();
    const realWarn = console.warn;
    console.warn = () => {};
    try {
      for (const m of setup) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: [m] });
        await tick();
      }
      for (const batch of atomic ? [members] : members.map((m) => [m])) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
        await tick();
      }
      out[atomic ? 'atomic' : 'one by one'] = { resynced: w.s.awaitingShell, ...read(w) };
    } finally {
      console.warn = realWarn;
      w.close();
    }
  }
  return out;
}

const setActive = (value, revision) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
  ops: [{ path: ACTIVE, op: { kind: 'set', value } }] });

// Round 11 B1: a Tabs an earlier member removed from a kept container still
// counted as inside it (its element was), so the template its state change
// made took tpl-body and the content for it went down with the Tabs.
test('round 11 B1: a Tabs removed from a kept container takes no slot content', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const open = () => openLivePanel({ slots: PROPERTY_SLOTS, initial: [{ path: ON, value: false }, { path: ACTIVE, value: 't0' }],
    shellExtra: { templates: [{ id: 'tpl', root: TPL_MODAL }] } });
  const withTabs = flexOf('f', [propertyTemplateTabs('Zero'), textNode('t', 'text')]);
  const out = await bothWays(open, [slotContent('main', withTabs)], [
    slotContent('main', flexOf('f', [textNode('t', 'text')])),
    setActive('t1', 1),
    slotContent('tpl-body', textNode('b', 'b')),
    slotContent('main', withTabs),
  ], (w) => ({ body: w.s.slotManager.getSlotElement('tpl-body')?.textContent ?? null }));
  assert.deepEqual(out.atomic, out['one by one']);
  assert.deepEqual(out.atomic, { resynced: false, body: 'b' });
});

// Round 11 B1: a template instance its Tabs dropped keeps its subscriptions
// until the commit holds; a nested Tabs in it that instantiates its own
// template then must not register that template's slots.
test('round 11 B1: a template instance an earlier member dropped places nothing adopted into it', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const INNER = [{ kind: 'key', value: 'inner' }];
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const tabs = (id, items, active, contentSlot) => leaf(0x010B, id, [[0, 'underlined'], [1, items], [2, active], [3, contentSlot], [4, 'default']]);
  const item = (id, template) => [[0, id], [1, lit(id)], [4, false], ...(template ? [[5, template]] : [])];
  const deep = tabs('deep', [item('d')], lit('d'), 'deep-body');
  const inner = tabs('inner', [item('i0'), item('x', 'tpl2')], { kind: 'bound', path: INNER }, 'inner-body');
  const outer = (withT1) => tabs('outer', [item('t0'), ...(withT1 ? [item('t1', 'tpl1')] : [])], lit('t1'), 'outer-body');
  const open = () => openLivePanel({
    slots: [{ id: 'main', semantics: 'main_content' }, ...['outer-body', 'inner-body', 'deep-body'].map(componentSlot)],
    initial: [{ path: INNER, value: 'i0' }],
    shellExtra: { templates: [{ id: 'tpl1', root: inner }, { id: 'tpl2', root: deep }] },
  });
  const out = await bothWays(open, [slotContent('main', outer(true))], [
    slotContent('main', outer(false)),
    { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 0n, newRevision: 1n, ops: [{ path: INNER, op: { kind: 'set', value: 'x' } }] },
    slotContent('deep-body', textNode('late', 'late')),
  ], (w) => ({
    deep: w.s.slotManager.hasSlot('deep-body'),
    pending: [...w.s.slotManager._pendingContent.keys()],
  }));
  assert.deepEqual(out['one by one'], { resynced: false, deep: false, pending: ['deep-body'] });
  assert.deepEqual(out.atomic, out['one by one']);
});

// Round 11 B2: an overlay that activates the template tab makes the slot
// its own content names; the content was buffered for a slot looked up
// before the overlay and never shown.
test('round 11 B2: content whose overlay makes its own slot lands in it', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const open = () => openLivePanel({ slots: PROPERTY_SLOTS, initial: [{ path: ON, value: false }, { path: ACTIVE, value: 't0' }],
    shellExtra: { templates: [{ id: 'tpl', root: TPL_MODAL }] } });
  const out = await bothWays(open, [slotContent('main', propertyTemplateTabs('Zero'))], [
    slotContent('tpl-body', textNode('b', 'b'), { stateOverlay: [{ path: ACTIVE, value: 't1' }] }),
  ], (w) => ({
    active: w.s.store.read(ACTIVE),
    body: w.s.slotManager.getSlotElement('tpl-body')?.textContent ?? null,
    pending: w.s.slotManager._pendingContent.size,
  }));
  assert.deepEqual(out['one by one'], { resynced: false, active: 't1', body: 'b', pending: 0 });
  assert.deepEqual(out.atomic, out['one by one']);
});

const TREE_NODES = [{ kind: 'key', value: 'nodes' }];
const TREE_EXPANDED = [{ kind: 'key', value: 'expanded' }];
const treeOf = (lazy, extra = []) => ({ tag: 0x0213, id: 'tr', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, TREE_NODES], [1, { kind: 'bound', path: TREE_EXPANDED }], [3, 'default'], [4, lazy], ...extra] });
const treeNodes = (count) => [{ id: 'a', label: 'A', count }];
const setNodes = (count, revision) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
  ops: [{ path: TREE_NODES, op: { kind: 'set', value: treeNodes(count) } }] });
const openTreePanel = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
  initial: [{ path: TREE_NODES, value: treeNodes(1) }, { path: TREE_EXPANDED, value: [] }] });
const mainShows = (w) => [...w.s.slotManager.getSlotElement('main').querySelector('[data-component-id="f"]').children]
  .map((el) => el.getAttribute('data-component-id') ?? el.localName);

// Round 11 B3: a component that degraded at the flush was updated again by a
// later member's plan through its dropped element.
test('round 11 B3: a component degraded by an earlier step of the flush takes the later steps planned for it', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const out = await bothWays(openTreePanel, [slotContent('main', flexOf('f', [treeOf(false), textNode('t', 'ok')]))], [
    slotContent('main', flexOf('f', [treeOf(true), textNode('t', 'ok')])),
    slotContent('main', flexOf('f', [treeOf(false), textNode('t', 'ok')])),
    setNodes(-1, 1),
  ], (w) => ({ shows: mainShows(w), revision: w.s.store.revision() }));
  // count -1 is shown by neither tree: both end on the placeholder.
  assert.deepEqual(out.atomic, { resynced: false, shows: ['tf-empty-state', 't'], revision: 1n });
  assert.deepEqual(out['one by one'], out.atomic);
});

// Round 11 B3: the step after the one that degraded the element shows what
// the later member sent, rendered anew, as the member after a degrade would.
test('round 11 B3: a later step renders anew what an earlier step of the flush degraded', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const OTHER = [{ kind: 'key', value: 'other' }];
  const open = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: TREE_NODES, value: treeNodes(1) }, { path: OTHER, value: treeNodes(3) }, { path: TREE_EXPANDED, value: [] }] });
  const fromOther = { ...treeOf(true), fields: treeOf(true).fields.map(([k, v]) => [k, k === 0 ? OTHER : v]) };
  const out = await bothWays(open, [slotContent('main', flexOf('f', [treeOf(false), textNode('t', 'ok')]))], [
    slotContent('main', flexOf('f', [treeOf(true), textNode('t', 'ok')])),
    slotContent('main', flexOf('f', [fromOther, textNode('t', 'ok')])),
    setNodes(-1, 1),
  ], (w) => ({ shows: mainShows(w), live: subscriptionsOn(w, OTHER) > 0 }));
  assert.deepEqual(out['one by one'], { resynced: false, shows: ['tr', 't'], live: true });
  assert.deepEqual(out.atomic, out['one by one']);
});

// Round 11 B4: content equal to what a degraded component was rendered from
// was skipped as unchanged, so valid data never brought the component back.
test('round 11 B4: the same content sent again renders a degraded component anew', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const lazy = flexOf('f', [treeOf(true), textNode('t', 'ok')]);
  const out = await bothWays(openTreePanel, [
    slotContent('main', flexOf('f', [treeOf(false), textNode('t', 'ok')])),
    slotContent('main', lazy), setNodes(-1, 1),
  ], [setNodes(2, 2), slotContent('main', lazy)], (w) => ({ shows: mainShows(w) }));
  assert.deepEqual(out.atomic, { resynced: false, shows: ['tr', 't'] });
  assert.deepEqual(out['one by one'], out.atomic);
});

// Round 11 B4: the same for a template instance that degraded: the Tabs sent
// again makes it anew.
test('round 11 B4: the same Tabs sent again makes a degraded template instance anew', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const VALUE = [{ kind: 'key', value: 'v' }];
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const gauge = leaf(0x021C, 'g', [[0, { kind: 'bound', path: VALUE }], [1, 0], [2, 1e16], [4, 'arc'], [6, { kind: 'date', style: 'short' }], [7, 120]]);
  const tabs = leaf(0x010B, 'tabs', [[0, 'underlined'], [1, [[[0, 'a'], [1, lit('a')], [4, false], [5, 'ga']]]], [2, lit('a')], [3, 'tab-body'], [4, 'default']]);
  const set = (value, revision) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
    ops: [{ path: VALUE, op: { kind: 'set', value } }] });
  const open = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }], initial: [{ path: VALUE, value: 1000 }],
    shellExtra: { templates: [{ id: 'ga', root: gauge }] } });
  const out = await bothWays(open, [slotContent('main', tabs), set(8.8e15, 1)], [set(1000, 2), slotContent('main', tabs)], () => {
    const pane = document.querySelector('.tf-tabs-content--template');
    return { shows: [...pane.children].map((el) => el.getAttribute('data-component-id') ?? el.localName) };
  });
  assert.deepEqual(out.atomic, { resynced: false, shows: ['g'] });
  assert.deepEqual(out['one by one'], out.atomic);
});

// Live store subscriptions on `path`.
const subscriptionsOn = (w, path) => [...w.s.store._subscribers.values()]
  .filter((e) => JSON.stringify(e.path) === JSON.stringify(path))
  .reduce((n, e) => n + e.callbacks.size, 0);

// Round 12 B1: a planned child that degraded is not in its container's
// element until the commit holds, so the same container sent again in the
// Batch was skipped as unchanged and its placeholder stayed.
test('round 12 B1: a container sent again renders anew a planned child that degraded in the same Batch', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const open = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: TREE_NODES, value: treeNodes(-1) }, { path: TREE_EXPANDED, value: [] }] });
  const withTree = flexOf('f', [treeOf(false), textNode('t', 'ok')]);
  const out = await bothWays(open, [slotContent('main', flexOf('f', [textNode('t', 'ok')]))], [
    slotContent('main', withTree), setNodes(2, 1), slotContent('main', withTree),
  ], (w) => ({ shows: mainShows(w), live: subscriptionsOn(w, TREE_NODES) > 0 }));
  assert.deepEqual(out['one by one'], { resynced: false, shows: ['tr', 't'], live: true });
  assert.deepEqual(out.atomic, out['one by one']);
});

// Round 12 B1: the same for a template instance this Batch made: it is not
// in the Tabs element until the commit holds.
test('round 12 B1: the same Tabs sent again makes anew an instance made and degraded in the same Batch', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const VALUE = [{ kind: 'key', value: 'v' }];
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const gauge = leaf(0x021C, 'g', [[0, { kind: 'bound', path: VALUE }], [1, 0], [2, 1e16], [4, 'arc'], [6, { kind: 'date', style: 'short' }], [7, 120]]);
  const tabs = leaf(0x010B, 'tabs', [[0, 'underlined'], [1, [[[0, 'n'], [1, lit('n')], [4, false]], [[0, 'a'], [1, lit('a')], [4, false], [5, 'ga']]]],
    [2, { kind: 'bound', path: ACTIVE }], [3, 'tab-body'], [4, 'default']]);
  const patch = (path, value, revision) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
    ops: [{ path, op: { kind: 'set', value } }] });
  const open = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: VALUE, value: 8.8e15 }, { path: ACTIVE, value: 'n' }],
    shellExtra: { templates: [{ id: 'ga', root: flexOf('gf', [gauge, textNode('gt', 'x')]) }] } });
  const out = await bothWays(open, [slotContent('main', tabs)], [patch(ACTIVE, 'a', 1), patch(VALUE, 1000, 2), slotContent('main', tabs)], () => {
    const pane = document.querySelector('.tf-tabs-content--template');
    return { shows: [...pane.querySelectorAll('[data-component-id], [data-tf-degraded]')].map((el) => el.getAttribute('data-component-id') ?? el.localName) };
  });
  assert.deepEqual(out['one by one'], { resynced: false, shows: ['gf', 'g', 'gt'] });
  assert.deepEqual(out.atomic, out['one by one']);
});

// Round 12 B2: a component inside a template instance that degraded left
// the instance's root as it was, so the Tabs sent again kept the instance
// and its placeholder.
test('round 12 B2: the same Tabs sent again makes anew an instance a component of which degraded', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const VALUE = [{ kind: 'key', value: 'v' }];
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const gauge = leaf(0x021C, 'g', [[0, { kind: 'bound', path: VALUE }], [1, 0], [2, 1e16], [4, 'arc'], [6, { kind: 'date', style: 'short' }], [7, 120]]);
  const tabs = leaf(0x010B, 'tabs', [[0, 'underlined'], [1, [[[0, 'a'], [1, lit('a')], [4, false], [5, 'ga']]]], [2, lit('a')], [3, 'tab-body'], [4, 'default']]);
  const set = (value, revision) => ({ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
    ops: [{ path: VALUE, op: { kind: 'set', value } }] });
  const open = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }], initial: [{ path: VALUE, value: 1000 }],
    shellExtra: { templates: [{ id: 'ga', root: flexOf('gf', [gauge, textNode('gt', 'x')]) }] } });
  const out = await bothWays(open, [slotContent('main', tabs), set(8.8e15, 1)], [set(1000, 2), slotContent('main', tabs)], () => {
    const pane = document.querySelector('.tf-tabs-content--template');
    return { shows: [...pane.querySelectorAll('[data-component-id], [data-tf-degraded]')].map((el) => el.getAttribute('data-component-id') ?? el.localName) };
  });
  assert.deepEqual(out['one by one'], { resynced: false, shows: ['gf', 'g', 'gt'] });
  assert.deepEqual(out.atomic, out['one by one']);
});

// Round 12 B3: a leaf rendered anew at the flush and then removed by a later
// member was cleaned up through the element it replaced, so the new one's
// subscriptions stayed.
test('round 12 B3: a leaf rendered anew and then removed in the same Batch leaves no subscription', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const OTHER = [{ kind: 'key', value: 'other' }];
  const open = () => openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
    initial: [{ path: TREE_NODES, value: treeNodes(1) }, { path: OTHER, value: treeNodes(3) }, { path: TREE_EXPANDED, value: [] }] });
  const fromOther = { ...treeOf(true), fields: treeOf(true).fields.map(([k, v]) => [k, k === 0 ? OTHER : v]) };
  const out = await bothWays(open, [slotContent('main', flexOf('f', [treeOf(false), textNode('t', 'ok')]))], [
    slotContent('main', flexOf('f', [treeOf(true), textNode('t', 'ok')])),
    slotContent('main', flexOf('f', [fromOther, textNode('t', 'ok')])),
    setNodes(-1, 1),
    slotContent('main', flexOf('f', [textNode('t', 'ok')])),
  ], (w) => ({ shows: mainShows(w), subscriptions: [OTHER, TREE_EXPANDED, TREE_NODES].map((p) => subscriptionsOn(w, p)) }));
  assert.deepEqual(out['one by one'], { resynced: false, shows: ['t'], subscriptions: [0, 0, 0] });
  assert.deepEqual(out.atomic, out['one by one']);
});

// Round 11 B6: deciding which slots a removed tree holds walked every
// planned node and every adoption ancestor again for each one, so a Batch
// that changed a deep tree in one slot, built a chain of template Tabs in
// another and cleared the first grew exponentially with the depth.
test('round 11 B6: membership work grows linearly with nested containers and nested templates together', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const leaf = (tag, id, fields) => ({ tag, id, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });
  const nestedTabs = (depth) => {
    const at = (i) => leaf(0x010B, `n${i}`, [[0, 'underlined'], [1, [[[0, 'x'], [1, lit('X')], [4, false], [5, `tpl${i + 1}`]]]],
      [2, lit('x')], [3, `c${i}`], [4, 'default']]);
    return { root: at(0), templates: Array.from({ length: depth }, (_, i) => ({ id: `tpl${i + 1}`, root: i + 1 < depth ? at(i + 1) : textNode('deep', 'deep') })) };
  };
  const nestedFlex = (depth, text) => {
    let node = textNode('leaf', text);
    for (let i = depth; i > 0; i--) node = flexOf(`f${i}`, [node, textNode(`s${i}`, 's')]);
    return node;
  };
  const proto = window.Node.prototype;
  const parentDesc = Object.getOwnPropertyDescriptor(proto, 'parentNode');
  const realContains = proto.contains;
  const work = async (depth) => {
    const { root, templates } = nestedTabs(depth);
    const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }, { id: 'aside', semantics: 'side_panel' }],
      shellExtra: { templates } });
    let steps = 0;
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', nestedFlex(depth, 'a'))] });
      await tick();
      Object.defineProperty(proto, 'parentNode', { ...parentDesc, get() { steps += 1; return parentDesc.get.call(this); } });
      proto.contains = function counted(other) { steps += 1; return realContains.call(this, other); };
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [
        slotContent('main', nestedFlex(depth, 'b')), slotContent('aside', root), slotClear('main'),
      ] });
      await tick();
    } finally {
      Object.defineProperty(proto, 'parentNode', parentDesc);
      proto.contains = realContains;
    }
    try {
      assert.equal(w.s.awaitingShell, false);
      for (let i = 0; i < depth; i++) assert.ok(w.s.slotManager.hasSlot(`c${i}`), `level ${i} registered`);
      return steps;
    } finally {
      w.close();
    }
  };
  const small = await work(8);
  const large = await work(16);
  const larger = await work(32);
  assert.ok(large < 2.6 * small && larger < 2.6 * large, `linear: ${small}, ${large}, ${larger}`);
});

// Round 12 B6: removing many sibling trees asked for every registered slot
// once per removed sibling. The removal work grows with the WIDTH of the
// tree linearly too.
test('round 12 B6: removing many sibling Tabs with their own slots grows linearly', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const tabs = (i) => ({ tag: 0x010B, id: `w${i}`, handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, 'underlined'], [1, [[[0, 'x'], [1, lit('X')], [4, false]]]], [2, lit('x')], [3, `ws${i}`], [4, 'default']] });
  const proto = window.Node.prototype;
  const parentDesc = Object.getOwnPropertyDescriptor(proto, 'parentNode');
  const realContains = proto.contains;
  const work = async (width) => {
    const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }] });
    let steps = 0;
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', flexOf('row', Array.from({ length: width }, (_, i) => tabs(i))))] });
      await tick();
      assert.ok(w.s.slotManager.hasSlot(`ws${width - 1}`));
      Object.defineProperty(proto, 'parentNode', { ...parentDesc, get() { steps += 1; return parentDesc.get.call(this); } });
      proto.contains = function counted(other) { steps += 1; return realContains.call(this, other); };
      // The row stays and its children go: every one is a removed sibling.
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', flexOf('row', [textNode('k', 'k')]))] });
      await tick();
    } finally {
      Object.defineProperty(proto, 'parentNode', parentDesc);
      proto.contains = realContains;
    }
    try {
      assert.equal(w.s.awaitingShell, false);
      assert.equal(w.s.slotManager.hasSlot('ws0'), false, 'every sibling slot went');
      return steps;
    } finally {
      w.close();
    }
  };
  const counts = [];
  for (const width of [32, 64, 128, 256]) counts.push(await work(width));
  for (let i = 1; i < counts.length; i++) assert.ok(counts[i] < 2.6 * counts[i - 1], `linear in width: ${counts.join(', ')}`);
});

// Round 13 #6: every live template instance of a removed Tabs released its
// tree on its own, and each release asked every registered slot again.
test('round 13 #6, round 14 #5: removing many Tabs with live templates, or only their templates, beside as many kept slots grows linearly', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const tabs = (id, slot, template) => ({ tag: 0x010B, id, handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, 'underlined'], [1, [[[0, 'x'], [1, lit('X')], [4, false], ...(template ? [[5, 'tp']] : [])]]], [2, lit('x')], [3, slot], [4, 'default']] });
  const proto = window.Node.prototype;
  const parentDesc = Object.getOwnPropertyDescriptor(proto, 'parentNode');
  const realContains = proto.contains;
  const work = async (width) => {
    const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
      shellExtra: { templates: [{ id: 'tp', root: textNode('tpt', 'tpl') }] } });
    const kept = flexOf('kept', Array.from({ length: width }, (_, i) => tabs(`k${i}`, `ks${i}`, false)));
    const content = (gone) => slotContent('main', flexOf('col', [flexOf('gone', gone), kept]));
    let steps = 0;
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [content(Array.from({ length: width }, (_, i) => tabs(`w${i}`, `ws${i}`, true)))] });
      await tick();
      assert.equal(document.querySelectorAll('.tf-tabs-content--template [data-component-id="tpt"]').length, width, 'live instances');
      Object.defineProperty(proto, 'parentNode', { ...parentDesc, get() { steps += 1; return parentDesc.get.call(this); } });
      proto.contains = function counted(other) { steps += 1; return realContains.call(this, other); };
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [content([textNode('k', 'k')])] });
      await tick();
    } finally {
      Object.defineProperty(proto, 'parentNode', parentDesc);
      proto.contains = realContains;
    }
    try {
      assert.equal(w.s.awaitingShell, false);
      assert.equal(w.s.slotManager.hasSlot('ws0'), false, 'the removed slots went');
      assert.equal(w.s.slotManager.hasSlot(`ks${width - 1}`), true, 'the kept slots stay');
      return steps;
    } finally {
      w.close();
    }
  };
  const counts = [];
  for (const width of [32, 64, 128, 256]) counts.push(await work(width));
  for (let i = 1; i < counts.length; i++) assert.ok(counts[i] < 2.6 * counts[i - 1], `linear in width: ${counts.join(', ')}`);

  // Round 14 #5: the Tabs stay with their slots and only lose the template.
  const dropOnly = async (width) => {
    const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }],
      shellExtra: { templates: [{ id: 'tp', root: textNode('tpt', 'tpl') }] } });
    const row = (template) => slotContent('main', flexOf('row', Array.from({ length: width }, (_, i) => tabs(`w${i}`, `ws${i}`, template))));
    let steps = 0;
    try {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [row(true)] });
      await tick();
      Object.defineProperty(proto, 'parentNode', { ...parentDesc, get() { steps += 1; return parentDesc.get.call(this); } });
      proto.contains = function counted(other) { steps += 1; return realContains.call(this, other); };
      w.deliver({ tag: TAG_BATCH, atomic: true, members: [row(false)] });
      await tick();
    } finally {
      Object.defineProperty(proto, 'parentNode', parentDesc);
      proto.contains = realContains;
    }
    try {
      assert.equal(w.s.awaitingShell, false);
      assert.equal(document.querySelectorAll('[data-component-id="tpt"]').length, 0, 'the instances went');
      assert.equal(w.s.slotManager.hasSlot(`ws${width - 1}`), true, 'the slots stay');
      return steps;
    } finally {
      w.close();
    }
  };
  const dropped = [];
  for (const width of [32, 64, 128, 256]) dropped.push(await dropOnly(width));
  for (let i = 1; i < dropped.length; i++) assert.ok(dropped[i] < 2.6 * dropped[i - 1], `template dropped, linear in width: ${dropped.join(', ')}`);
});

// Round 11 B5: maps a patch creates on its way to a new key had no text
// form, so a text bound to the parent threw while it showed them.
test('round 11 B5: a text bound to a map a patch creates shows it', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  bootstrapSdkRuntime();
  const V = [{ kind: 'key', value: 'v' }];
  const L = [{ kind: 'key', value: 'l' }];
  const w = await openLivePanel({ slots: [{ id: 'main', semantics: 'main_content' }], initial: [{ path: L, value: [] }] });
  try {
    const bound = (id, path) => ({ ...textNode(id, ''), fields: [[0, { kind: 'bound', path }], [1, 'body']] });
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [slotContent('main', flexOf('f', [bound('tv', V), bound('tl', L)]))] });
    await tick();
    w.deliver({ tag: TAG_BATCH, atomic: true, members: [{ tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 0n, newRevision: 1n,
      ops: [{ path: [...V, { kind: 'key', value: 'a' }], op: { kind: 'set', value: 5 } },
        { path: [...L, { kind: 'index', value: 0 }, { kind: 'key', value: 'k' }], op: { kind: 'set', value: 1 } }] }] });
    await tick();
    assert.equal(w.s.awaitingShell, false);
    const text = (id) => document.querySelector(`[data-component-id="${id}"]`).textContent;
    assert.equal(text('tv'), '{"a":5}', 'a map a key segment made');
    assert.equal(text('tl'), '{"k":1}', 'a map an index segment made');
  } finally {
    w.close();
  }
});

test('round 8 B3: SlotClear drops the content buffered for a slot that is not there yet', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const members = [slotContent('dialog-body', textNode('stale', 'stale')), slotClear('dialog-body'), slotContent('main', modalOf('Dialog'))];
  const run = async (atomic) => {
    const w = await openLivePanel({ slots: PANEL_SLOTS });
    try {
      for (const batch of atomic ? [members] : members.map((m) => [m])) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
        await tick();
      }
      return { resynced: w.s.awaitingShell, body: w.s.slotManager.getSlotElement('dialog-body')?.textContent };
    } finally {
      w.close();
    }
  };
  const expected = { resynced: false, body: '' };
  assert.deepEqual(await run(false), expected, 'one by one');
  assert.deepEqual(await run(true), expected, 'in one Batch');
});

// ---------------------------------------------------------------------------
// Property: an atomic Batch ends exactly as its members applied one by one.
// ---------------------------------------------------------------------------

// mulberry32: 32-bit state, every step stays an integer.
function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6D2B79F5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const ASIDE_BODY_MODAL = (title) => ({
  tag: 0x0509, id: 'aside-dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, lit(title)], [2, 'aside-body'], [4, 'md'], [5, true], [6, false], [7, true]],
});
// A Tabs whose tab t1 shows a template holding a dialog: activating t1
// through the server's `active` declares tpl-body (a state change that
// instantiates a template). Switching back hides the instance, keeps it.
const TPL_MODAL = {
  tag: 0x0509, id: 'tpl-dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, lit('Template')], [2, 'tpl-body'], [4, 'md'], [5, true], [6, false], [7, true]],
};
// Its active tab comes from the server's `active`, a literal, or the `tab`
// field of the collection row `__ui.selected` names (set by a delta).
const UI_SELECTED = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'selected' }];
const ACTIVE_BOUND = { kind: 'bound', path: ACTIVE };
const ACTIVE_FROM_ROW = { kind: 'collection_field', collection_id: 'notes', id_path: UI_SELECTED, field: 'tab' };
// ... or the id of the item `__ui.wanted` (t1) names in the derived `tags`
// (one item per distinct `tab` of the notes): it is there while a row's tab
// is t1, so a delta to `notes` decides through the derived collection.
const UI_WANTED = [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'wanted' }];
const ACTIVE_FROM_TAGS = { kind: 'collection_field', collection_id: 'tags', id_path: UI_WANTED, field: 'id' };
const T1_TAB = [[0, 't1'], [1, lit('One')], [4, false], [5, 'tpl']];
// `withT1` false: the template tab is gone (an update removes it, a later
// one may bring it back).
const propertyTemplateTabs = (label, active = ACTIVE_BOUND, withT1 = true) => ({
  tag: 0x010B, id: 'ttabs', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, 'underlined'], [1, [[[0, 't0'], [1, lit(label)], [4, false]], ...(withT1 ? [T1_TAB] : [])]],
    [2, active], [3, 'tab-body'], [4, 'default']],
});
const hasT1 = (tabs) => tabs.fields.find(([k]) => k === 1)[1].some((item) => item[0][1] === 't1');
// The same template Tabs in the shell layout, on `lactive`: its template's
// dialog draws ltpl-body.
const LACTIVE = [{ kind: 'key', value: 'lactive' }];
const LTPL_MODAL = { ...TPL_MODAL, id: 'ltpl-dialog', fields: [[0, lit('Layout')], [2, 'ltpl-body'], [4, 'md'], [5, true], [6, false], [7, true]] };
const LAYOUT_TABS = {
  tag: 0x010B, id: 'ltabs', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
  fields: [[0, 'underlined'], [1, [[[0, 'l0'], [1, lit('Zero')], [4, false]], [[0, 'l1'], [1, lit('One')], [4, false], [5, 'ltpl']]]],
    [2, { kind: 'bound', path: LACTIVE }], [3, 'ltab-body'], [4, 'default']],
};
// Every slot a Batch may name is declared by the shell, as Core requires
// (ui_session.rs validate_slot_ownership); the ones a component draws are
// declared hidden, so the shell gives them no container of its own.
const componentSlot = (id) => ({ id, semantics: 'custom', visibility: { kind: 'hidden' } });
const PROPERTY_SLOTS = [
  { id: 'main', semantics: 'main_content' },
  // A static default holding a dialog, shown only while `on` is true.
  {
    id: 'aside', semantics: 'side_panel', visibility: { kind: 'conditional', path: ON },
    default_state: { kind: 'static', fragment: ASIDE_BODY_MODAL('Default') },
  },
  { id: 'dialog-body', semantics: 'modal' },
  { id: 'aside-body', semantics: 'modal' },
  { id: 'tpl-body', semantics: 'modal' },
  { id: 'ltpl-body', semantics: 'modal' },
  ...['left', 'right', 'tab-body', 'meta', 'ltab-body'].map(componentSlot),
];
// Which slot's content may declare which slot. The order is a tree (main
// holds left, left holds meta, ...), so no slot ever holds itself.
// ltpl-body belongs to the layout: no content declares it.
const SLOT_OWNERS = { left: 'main', right: 'main', 'tab-body': 'main', 'tpl-body': 'main', 'dialog-body': 'main', 'aside-body': 'aside', meta: 'left|tab-body|dialog-body|aside-body', 'ltpl-body': 'layout' };
const ROOT_SLOTS = ['main', 'aside'];
const ALL_SLOTS = ['main', 'aside', 'left', 'right', 'tab-body', 'tpl-body', 'dialog-body', 'aside-body', 'meta', 'ltpl-body'];
// The slots a Modal draws: showing or hiding them opens or closes it.
const MODAL_BODIES = ['dialog-body', 'aside-body', 'tpl-body', 'ltpl-body'];
// Whether the template tab's instance (and so tpl-body) exists: it is made
// when t1 is first active while the Tabs is on the page and lives as long as
// that Tabs element. Set by the model it belongs to.
let templateLive = false;

// The template Tabs inside `fragment`, if any.
function templateTabsIn(fragment) {
  if (!fragment) return null;
  if (fragment.id === 'ttabs') return fragment;
  for (const child of childrenOf(fragment) ?? []) {
    const found = templateTabsIn(child);
    if (found) return found;
  }
  return null;
}

// The children of a generated container, null for any other component.
function childrenOf(c) {
  const field = (key) => c.fields.find(([k]) => k === key)?.[1];
  switch (c.tag) {
    case 0x0115: case 0x0101: return field(5);
    case 0x0103: return field(2);
    case 0x0106: return field(8);
    case 0x0102: return field(4).map((item) => item[0][1]);
    default: return null;
  }
}

// The slots one component declares itself.
function ownSlots(c) {
  const field = (key) => c.fields.find(([k]) => k === key)?.[1];
  switch (c.tag) {
    case 0x0105: return [field(5), field(6)];
    case 0x010B: return c.id === 'ttabs' && templateLive && hasT1(c) ? [field(3), 'tpl-body'] : [field(3)];
    case 0x0509: return [field(2)];
    case 0x0613: return field(12) ? [field(12)] : [];
    default: return [];
  }
}

// The slots a fragment declares, read from the generated components.
function declaredSlots(fragment) {
  if (!fragment) return [];
  return [...ownSlots(fragment), ...(childrenOf(fragment) ?? []).flatMap(declaredSlots)];
}

// Components whose update keeps their element when their own fields change
// (Split's sizes, a Tabs label, a Grid gap); any other change renders anew.
const UPDATED_IN_PLACE = new Set([0x0105, 0x010B, 0x0201]);

// The slots whose declaring component an update from `prev` to `next` keeps:
// those keep their content. A component is kept only under the same tag and
// id (ComponentRenderer.updatable), the slot's root included; children are
// matched by id among their siblings, which never repeat.
function keptSlots(prev, next) {
  const kept = [];
  const visit = (a, b) => {
    if (JSON.stringify(a) === JSON.stringify(b)) {
      kept.push(...declaredSlots(a));
      return;
    }
    if (a.tag !== b.tag || a.id !== b.id) return;
    const oldKids = childrenOf(a);
    if (oldKids) {
      const byId = new Map(oldKids.map((c) => [c.id, c]));
      for (const c of childrenOf(b)) if (byId.has(c.id)) visit(byId.get(c.id), c);
    } else if (UPDATED_IN_PLACE.has(a.tag)) {
      kept.push(...ownSlots(a).filter((slot) => ownSlots(b).includes(slot)));
    }
  };
  if (prev && next) visit(prev, next);
  return kept;
}

// What the panel must hold after each member, written from the protocol and
// independent of the slot manager: the registered slots, the content of each
// one, content buffered for a slot no container declares yet (last write
// wins, replayed when a container declaring the slot appears, dropped by a
// clear), whether each slot is hidden and whether each dialog is open. A
// slot whose declaring component an update keeps keeps its content and its
// visibility; a slot drawn anew starts shown, a dialog drawn anew open.
class SlotModel {
  // `lactive` of the shell's initial_state: l1 makes the layout's template
  // instance (and ltpl-body) with the shell.
  constructor(lactive = 'l0') {
    this.content = new Map();
    this.pending = new Map();
    this.hidden = new Map();
    this.open = new Map();
    this.on = false;
    this.active = 't0';
    this.lactive = lactive;
    // The `tab` of the row `__ui.selected` names; no row before a delta.
    this.rowTab = null;
    templateLive = false;
    // How often an update kept a slot that holds content (for coverage).
    this.keptContent = 0;
    for (const slot of ROOT_SLOTS) this.register(slot);
    if (lactive === 'l1') this.register('ltpl-body');
  }

  static default(slot) {
    return slot === 'aside' ? ASIDE_BODY_MODAL('Default') : null;
  }

  present(slot) {
    return this.content.has(slot);
  }

  register(slot) {
    this.content.set(slot, null);
    // The aside follows `on`; any other slot starts shown.
    this.hidden.set(slot, slot === 'aside' && !this.on);
    if (MODAL_BODIES.includes(slot)) this.open.set(slot, true);
    this.fill(slot, SlotModel.default(slot), false);
    if (this.pending.has(slot)) {
      const fragment = this.pending.get(slot);
      this.pending.delete(slot);
      this.fill(slot, fragment, true);
    }
  }

  unregister(slot) {
    for (const inner of declaredSlots(this.content.get(slot))) this.unregister(inner);
    if (slot === 'tab-body') templateLive = false;
    this.content.delete(slot);
    this.pending.delete(slot);
    this.hidden.delete(slot);
    this.open.delete(slot);
  }

  // `update` false renders `fragment` anew (a cleared slot's default).
  fill(slot, fragment, update) {
    const prev = this.content.get(slot);
    const kept = update ? keptSlots(prev, fragment) : [];
    this.keptContent += kept.filter((inner) => this.content.get(inner) != null).length;
    for (const inner of declaredSlots(prev)) if (!kept.includes(inner)) this.unregister(inner);
    this.content.set(slot, fragment);
    // A template Tabs drawn anew instantiates the active template at once;
    // one kept by an update does when the update makes t1 active, and drops
    // the instance when the update removes t1 (bringing t1 back makes a new
    // one).
    const tabs = templateTabsIn(fragment);
    const shows = tabs != null && hasT1(tabs) && this.activeOf(tabs) === 't1';
    if (tabs && !kept.includes('tab-body')) templateLive = shows;
    else if (tabs && !hasT1(tabs)) templateLive = false;
    else if (shows) templateLive = true;
    for (const inner of declaredSlots(fragment)) if (!kept.includes(inner)) this.register(inner);
  }

  activeOf(tabs) {
    const active = tabs.fields.find(([k]) => k === 2)[1];
    if (active.kind === 'literal') return active.value;
    if (active.kind === 'bound') return this.active;
    if (active.collection_id === 'tags') return this.rowTab === 't1' ? 't1' : null;
    return this.rowTab;
  }

  // The template Tabs on the page whose active tab `follows` decides.
  activate(follows) {
    if (!this.present('tab-body')) return;
    const tabs = templateTabsIn(this.declarerOf('tab-body'));
    if (!tabs || tabs.fields.find(([k]) => k === 2)[1].kind !== follows) return;
    if (hasT1(tabs) && this.activeOf(tabs) === 't1' && !templateLive) {
      templateLive = true;
      this.register('tpl-body');
    }
  }

  apply(member) {
    const slot = member.slotId ?? member.command?.slot_id;
    if (member.tag === TAG.SLOT_CONTENT) {
      if (this.present(slot)) this.fill(slot, member.fragment, true);
      else this.pending.set(slot, member.fragment);
    } else if (member.tag === 0x0111) {
      this.pending.delete(slot);
      if (this.present(slot)) this.fill(slot, SlotModel.default(slot), false);
    } else if ((member.tag === TAG.SLOT_SHOW || member.tag === TAG_SLOT_HIDE) && this.present(slot)) {
      this.hidden.set(slot, member.tag === TAG_SLOT_HIDE);
    } else if (member.tag === TAG_COMMAND && this.present(slot)) {
      this.open.set(slot, member.command.kind === 'show_modal');
    } else if (member.tag === TAG.STATE_PATCH) {
      for (const { path, op } of member.ops) {
        if (path === ON) {
          this.on = op.value;
          this.hidden.set('aside', !this.on);
        } else if (path === LACTIVE) {
          // The layout's instance lives as long as the panel.
          this.lactive = op.value;
          if (op.value === 'l1' && !this.present('ltpl-body')) this.register('ltpl-body');
        } else {
          this.active = op.value;
          this.activate('bound');
        }
      }
    } else if (member.tag === TAG_COLLECTION_DELTA) {
      const row = member.upserts.find((u) => u.id === 'sel');
      if (row) {
        this.rowTab = row.tab;
        this.activate('collection_field');
      }
    }
  }

  // The content whose component draws `slot`.
  declarerOf(slot) {
    return [...this.content.values()].find((fragment) => declaredSlots(fragment).includes(slot));
  }

  // Every slot id content here or buffered could put on the page, apart from
  // what `target`'s new content replaces.
  claimed(target) {
    const claimed = new Set();
    const walk = (slot) => {
      if (slot === target) return;
      claimed.add(slot);
      for (const inner of declaredSlots(this.content.get(slot) ?? this.pending.get(slot))) walk(inner);
    };
    for (const slot of ROOT_SLOTS) walk(slot);
    // A slot with buffered content may be declared (that replays it); the
    // slots that content declares may not.
    for (const [slot, fragment] of this.pending) {
      if (slot !== target) for (const inner of declaredSlots(fragment)) walk(inner);
    }
    return claimed;
  }

  // Per registered slot its root component id (null when empty), whether
  // it is hidden and, for a dialog's slot, whether the dialog is open; and
  // the root id of the content buffered for each absent slot.
  picture() {
    const sorted = (entries) => Object.fromEntries([...entries].sort(([a], [b]) => a.localeCompare(b)));
    return {
      contents: sorted([...this.content].map(([slot, c]) => [slot, c?.id ?? null])),
      pending: sorted([...this.pending].map(([slot, c]) => [slot, c?.id ?? null])),
      hidden: sorted(this.hidden),
      open: sorted(this.open),
    };
  }
}

function propertyGenerator(rand) {
  const pick = (list) => list[Math.floor(rand() * list.length)];
  const used = new Map();
  const note = (op) => used.set(op, (used.get(op) ?? 0) + 1);
  let counter = 0;
  const id = (p) => `${p}${counter++ % 3}`;
  let model;
  let wanted = new Set();
  let fresh = new Set();
  let revision = 0;
  let on = false;
  let seq = 0;
  const patchOf = (path, value) => {
    revision += 1;
    return {
      tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: BigInt(revision - 1), newRevision: BigInt(revision),
      ops: [{ path, op: { kind: 'set', value } }],
    };
  };
  // How a template Tabs picks its active tab.
  const activeRef = () => {
    const ref = pick([ACTIVE_BOUND, ACTIVE_BOUND, lit('t0'), lit('t1'), ACTIVE_FROM_ROW, ACTIVE_FROM_ROW, ACTIVE_FROM_TAGS, ACTIVE_FROM_TAGS]);
    note(ref.kind === 'bound' ? 'active from state' : ref.kind === 'literal' ? 'active literal'
      : ref.collection_id === 'tags' ? 'active from a derived collection' : 'active from a row');
    return ref;
  };
  // The content holding the template Tabs, sent again with t1 toggled.
  const withT1Toggled = () => {
    const edited = structuredClone(model.declarerOf('tab-body'));
    toggleT1(templateTabsIn(edited));
    note('SlotContent');
    return slotContent(ALL_SLOTS.find((slot) => model.content.get(slot) === model.declarerOf('tab-body')), edited);
  };
  // A template tab removed by an update of this Batch.
  let removedHere = false;
  // Content an edit sent without the template Tabs it held, kept container
  // and all, and the content to send it back with (round 11 B1).
  let restore = null;
  // `c` with the kid holding the template Tabs dropped from the container
  // closest to it; null when the Tabs is `c` itself.
  const withoutTabs = (c) => {
    const kids = childrenOf(c);
    if (!kids) return null;
    const at = kids.findIndex((k) => JSON.stringify(k).includes('"ttabs"'));
    if (at < 0) return null;
    const copy = structuredClone(c);
    const inner = withoutTabs(kids[at]);
    const next = inner ? kids.map((k, i) => (i === at ? inner : k)) : kids.filter((_, i) => i !== at);
    if (copy.tag === 0x0102) copy.fields.find(([k]) => k === 4)[1] = next.map((k) => [[0, k], [1, 1], [2, 1]]);
    else copy.fields.find(([k]) => k === { 0x0115: 5, 0x0101: 5, 0x0103: 2, 0x0106: 8 }[copy.tag])[1] = next;
    return copy;
  };
  // The template Tabs `c` sent again with t1 toggled: removed, or back.
  const toggleT1 = (c) => {
    const items = c.fields.find(([k]) => k === 1)[1];
    const back = !hasT1(c);
    c.fields.find(([k]) => k === 1)[1] = back ? [...items, T1_TAB] : items.filter((item) => item[0][1] !== 't1');
    if (back) {
      note('template tab restored');
      // Brought back as the active tab, the same update instantiates it.
      const active = c.fields.find(([k]) => k === 2);
      if (active[1].kind === 'literal' && rand() < 0.6) {
        active[1] = lit('t1');
        note('active changed by an edit');
        if (!templateLive) note('template instantiated by an edit');
      }
      if (removedHere) note('template tab removed and restored in one Batch');
      if (!templateLive && model.activeOf(c) === 't1') note('template instantiated by a restore');
    } else {
      note('template tab removed');
      removedHere = true;
    }
  };
  const leaf = () => {
    if (rand() < 0.3) {
      note('visibility');
      return { ...textNode(id('v'), 'shown with on'), visibility: { visible: { kind: 'bound', path: ON } } };
    }
    return textNode(id('t'), pick(['a', 'b', 'c']));
  };
  // Content for `target`; `declares` collects the slots it declares, which
  // nothing else on the page or buffered may declare.
  const content = (target, depth, declares, claimed) => {
    const free = (slot) => !claimed.has(slot) && !declares.includes(slot) && SLOT_OWNERS[slot].split('|').includes(target);
    const kinds = ['leaf', 'Box', 'Card', 'Stack', 'Flex', 'Grid'];
    // A slot a member referred to while it was absent, or one a member just
    // removed, is declared again far more often: what a Batch does to such a
    // slot is where the planner and the live path part.
    const weight = (slot, base) => (wanted.has(slot) ? base + 6 : base);
    if (free('meta')) kinds.push(...Array(weight('meta', 3)).fill('editor'));
    if (free('left') && free('right')) kinds.push(...Array(weight('left', 2)).fill('Split'));
    if (free('tab-body')) kinds.push(...Array(weight('tab-body', 1)).fill('Tabs'), ...Array(weight('tab-body', 4)).fill('TemplateTabs'));
    if (free('dialog-body')) kinds.push(...Array(weight('dialog-body', 3)).fill('Modal'));
    if (free('aside-body')) kinds.push(...Array(weight('aside-body', 3)).fill('AsideModal'));
    const kind = depth > 1 ? 'leaf' : pick(kinds);
    // Siblings never share an id: the renderer keys children by id.
    const kids = () => Array.from({ length: 1 + Math.floor(rand() * 2) }, () => content(target, depth + 1, declares, claimed))
      .filter((c, i, all) => all.findIndex((o) => o.id === c.id) === i);
    note(kind);
    switch (kind) {
      case 'leaf': return leaf();
      case 'Box': return boxOf(id('box'), kids());
      case 'Flex': return flexOf(id('flex'), kids());
      case 'Stack': return { ...boxOf(id('stack'), []), tag: 0x0103, fields: [[2, kids()]] };
      case 'Card': return { ...boxOf(id('card'), []), tag: 0x0106, fields: [[0, 'outlined'], [5, { kind: 'none' }], [6, 'none'], [8, kids()], [9, false], [10, false]] };
      case 'Grid': return { ...boxOf(id('grid'), []), tag: 0x0102, fields: [[0, { kind: 'equal', count: 2 }], [1, pick(['sm', 'md'])], [4, kids().map((c) => [[0, c], [1, 1], [2, 1]])]] };
      case 'editor': declares.push('meta'); return editorWithMeta('ed');
      case 'Split': declares.push('left', 'right'); return splitOf(pick([120, 170]));
      case 'Tabs': declares.push('tab-body'); return tabsOf(pick(['One', 'First']));
      case 'TemplateTabs': declares.push('tab-body', 'tpl-body'); return propertyTemplateTabs(pick(['Zero', 'Nil']), activeRef());
      case 'Modal': declares.push('dialog-body'); return modalOf(pick(['One', 'Two']));
      default: declares.push('aside-body'); return ASIDE_BODY_MODAL(pick(['One', 'Two']));
    }
  };
  const slotContentOf = (target) => {
    const fragment = content(target, 0, [], model.claimed(target));
    note('SlotContent');
    note(`into:${target}`);
    if (!model.present(target)) wanted.add(target);
    note(model.present(target) ? 'into:present' : 'into:buffered');
    return slotContent(target, fragment);
  };
  // The content a present slot shows, edited the way a re-render edits it:
  // a size, a label, a gap or a text changes, siblings swap, a dialog title
  // changes. The slots it declares stay the same.
  const editOf = () => {
    const filled = ALL_SLOTS.filter((slot) => model.content.get(slot));
    // Mostly content around a slot that holds something: what B1 is about.
    const holding = filled.filter((slot) => declaredSlots(model.content.get(slot)).some((inner) => model.content.get(inner)));
    const target = pick(holding.length > 0 && rand() < 0.7 ? holding : filled);
    const edit = (c) => {
      const copy = structuredClone(c);
      const set = (key, value) => { copy.fields.find(([k]) => k === key)[1] = value; };
      const roll = rand();
      if (copy.tag === 0x0105 && roll < 0.6) set(1, { kind: 'px', value: pick([120, 170, 200]) });
      else if (copy.id === 'ttabs' && roll < 0.2) toggleT1(copy);
      else if (copy.id === 'ttabs' && roll < 0.5) {
        // The same Tabs sent again with another active tab: an update keeps it.
        if (rand() < 0.4) {
          note('active literal');
          set(2, lit('t1'));
        } else set(2, activeRef());
        note('active changed by an edit');
        if (!templateLive && model.activeOf(copy) === 't1') note('template instantiated by an edit');
      } else if (copy.tag === 0x010B && roll < 0.6) copy.fields.find(([k]) => k === 1)[1][0][1][1] = lit(pick(['One', 'First', 'Uno']));
      else if (copy.tag === 0x0102 && roll < 0.3) set(1, pick(['sm', 'md', 'lg']));
      else if (copy.tag === 0x0201 && !copy.visibility && roll < 0.5) set(0, lit(pick(['a', 'b', 'c', 'd'])));
      else if (copy.tag === 0x0509 && roll < 0.15) set(0, lit(pick(['One', 'Two', 'Three'])));
      const kids = childrenOf(copy);
      if (kids) {
        const edited = kids.map(edit);
        if (edited.length > 1 && rand() < 0.3) edited.reverse();
        if (copy.tag === 0x0102) set(4, edited.map((k) => [[0, k], [1, 1], [2, 1]]));
        else set({ 0x0115: 5, 0x0101: 5, 0x0103: 2, 0x0106: 8 }[copy.tag], edited);
      }
      return copy;
    };
    note('edit');
    note('SlotContent');
    note(`into:${target}`);
    note('into:present');
    return slotContent(target, edit(model.content.get(target)));
  };
  const member = (planOnly) => {
    const roll = rand();
    const slots = ['main', 'main', 'aside', 'aside', 'aside', 'left', 'left', 'right', 'right', 'tab-body', 'tab-body', 'tpl-body', 'tpl-body', 'dialog-body', 'aside-body', 'meta', 'meta', 'ltpl-body', 'ltpl-body'];
    const inner = ALL_SLOTS.filter((slot) => !ROOT_SLOTS.includes(slot) && model.present(slot));
    const owners = [...wanted].flatMap((slot) => SLOT_OWNERS[slot].split('|')).filter((slot) => model.present(slot));
    const absent = [...wanted].filter((slot) => !model.present(slot));
    const lost = [...planOnly].filter((slot) => !model.present(slot));
    const born = [...fresh].filter((slot) => model.present(slot));
    const around = ALL_SLOTS.filter((slot) => !ROOT_SLOTS.includes(slot)
      && declaredSlots(model.content.get(slot)).some((inside) => fresh.has(inside)))
      .flatMap((slot) => SLOT_OWNERS[slot].split('|')).filter((slot) => model.present(slot));
    // Steered toward the chain where a plan and the live path part: a slot
    // this Batch declared gets content, the container around it is replaced,
    // then a member targets the slot that existed only in the plan.
    const steer = rand();
    if (steer < 0.7 && lost.length > 0) {
      note('plan-only slot targeted');
      return slotContentOf(pick(lost));
    }
    if (steer < 0.5 && around.length > 0) return slotContentOf(pick(around));
    // Round 11 B1: the template Tabs is removed from a container that stays,
    // its tab is activated and its template slot gets content, and the
    // container comes back with the Tabs.
    const pendingRestore = restore && JSON.stringify(model.content.get(restore.target)) === restore.after;
    if (pendingRestore && steer > 0.66) {
      const { target, before } = restore;
      restore = null;
      note('kept container restored with its template Tabs');
      note('SlotContent');
      return slotContent(target, before);
    }
    if (pendingRestore && steer > 0.58) return slotContentOf('tpl-body');
    if (pendingRestore && steer > 0.5) {
      note('activate');
      return patchOf(ACTIVE, 't1');
    }
    const keeping = ALL_SLOTS.filter((slot) => model.content.get(slot) && withoutTabs(model.content.get(slot)));
    if (!restore && steer > 0.9 && keeping.length > 0) {
      const target = pick(keeping);
      const before = model.content.get(target);
      const after = withoutTabs(before);
      restore = { target, before, after: JSON.stringify(after) };
      note('template Tabs removed from a kept container');
      note('SlotContent');
      return slotContent(target, after);
    }
    if (steer < 0.25 && born.length > 0) return slotContentOf(pick(born));
    // A template's dialog this Batch instantiated is hidden and closed by
    // the members after it.
    if (steer < 0.5 && model.pending.size > 0) {
      note('SlotClear');
      note('SlotClear of buffered content');
      return slotClear(pick([...model.pending.keys()]));
    }
    const madeHere = born.filter((slot) => slot === 'tpl-body' || slot === 'ltpl-body');
    if (steer < 0.45 && madeHere.length > 0) {
      const slot = pick(madeHere);
      note(`${slot} used after it was instantiated`);
      if (rand() < 0.5) { note('SlotHide'); return slotHide(slot); }
      note('hide_modal');
      return { tag: TAG_COMMAND, panelEpoch: 7, command: { kind: 'hide_modal', slot_id: slot } };
    }
    const shownTabs = model.present('tab-body') ? templateTabsIn(model.declarerOf('tab-body')) : null;
    const dormant = !templateLive && shownTabs ? shownTabs : null;
    if (steer > 0.55 && dormant && !hasT1(dormant)) {
      return withT1Toggled();
    }
    // The template tab of a Tabs on the page is removed by an update, often
    // while its instance exists; a later member may bring it back.
    if (steer >= 0.5 && steer < 0.6 && shownTabs && hasT1(shownTabs) && (templateLive || rand() < 0.4)) {
      return withT1Toggled();
    }
    if (steer > 0.62 && dormant) {
      const follows = dormant.fields.find(([k]) => k === 2)[1].kind;
      if (follows === 'bound') {
        note('activate');
        note('template instantiated by state');
        return patchOf(ACTIVE, 't1');
      }
      if (follows === 'collection_field') return rowDelta('t1');
      const edited = structuredClone(model.declarerOf('tab-body'));
      templateTabsIn(edited).fields.find(([k]) => k === 2)[1] = lit('t1');
      note('active changed by an edit');
      note('template instantiated by an edit');
      note('SlotContent');
      return slotContent(ALL_SLOTS.find((slot) => model.content.get(slot) === model.declarerOf('tab-body')), edited);
    }
    if (steer > 0.66 && model.lactive === 'l0') {
      note('layout activate');
      if (!model.present('ltpl-body')) note('layout template instantiated by state');
      return patchOf(LACTIVE, 'l1');
    }
    if (roll < 0.16 && absent.length > 0) return slotContentOf(pick(absent));
    // Replacing content that declares slots removes them.
    const holding = ALL_SLOTS.filter((slot) => declaredSlots(model.content.get(slot)).length > 0);
    if (roll < 0.36 && holding.length > 0) return slotContentOf(pick(holding));
    if (roll < 0.42) return slotContentOf(pick(owners.length > 0 && rand() < 0.8 ? owners : inner.length > 0 && rand() < 0.5 ? inner : slots));
    if (roll < 0.58) return editOf();
    if (roll < 0.65) { note('SlotClear'); return slotClear(pick(slots)); }
    if (roll < 0.71) { note('SlotShow'); return slotShow(pick(slots)); }
    if (roll < 0.77) { note('SlotHide'); return slotHide(pick(slots)); }
    if (roll < 0.86) {
      const kind = pick(['show_modal', 'hide_modal']);
      const slot = pick(['dialog-body', 'dialog-body', 'aside-body', 'tpl-body', 'ltpl-body']);
      note(kind);
      if (!model.present(slot)) {
        note('command on nothing');
        wanted.add(slot);
      }
      return { tag: TAG_COMMAND, panelEpoch: 7, command: { kind, slot_id: slot } };
    }
    if (roll < 0.9) {
      on = !on;
      note('patch');
      return patchOf(ON, on);
    }
    if (roll < 0.89) {
      note('layout activate');
      if (model.lactive === 'l0' && !model.present('ltpl-body')) note('layout template instantiated by state');
      return patchOf(LACTIVE, model.lactive === 'l1' ? 'l0' : 'l1');
    }
    if (roll < 0.95 && rand() < 0.5) return rowDelta(pick(['t0', 't1']));
    if (roll < 0.95) {
      const tab = model.active === 't1' && rand() < 0.7 ? 't0' : 't1';
      note('activate');
      if (tab === 't1' && !templateLive && model.present('tab-body')
        && JSON.stringify(model.declarerOf('tab-body')).includes('"ttabs"')) note('template instantiated by state');
      return patchOf(ACTIVE, tab);
    }
    return deltaOf({ id: `n${seq + 1}` });
  };
  const deltaOf = (row) => {
    note('delta');
    seq += 1;
    return {
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: seq - 1, seq,
      upserts: [row], removes: [], reset: seq === 1, finalChunk: true,
    };
  };
  // The row `__ui.selected` names, with the tab a row-bound Tabs shows.
  const rowDelta = (tab) => {
    note('row tab delta');
    const tabs = model.present('tab-body') ? templateTabsIn(model.declarerOf('tab-body')) : null;
    const ref = tabs?.fields.find(([k]) => k === 2)[1];
    if (tab === 't1' && !templateLive && tabs && hasT1(tabs) && ref.kind === 'collection_field') {
      note(ref.collection_id === 'tags' ? 'template instantiated through a derived collection' : 'template instantiated by a delta');
    }
    return deltaOf({ id: 'sel', tab });
  };
  return {
    used,
    // A fresh panel each time: `start` fills main, the aside shows its default.
    sequence() {
      // Sometimes the shell itself is the first member of the Batch, its
      // layout's template tab active in initial_state or not.
      const setup = { lactive: rand() < 0.3 ? 'l1' : 'l0', shellInBatch: rand() < 0.2 };
      if (setup.shellInBatch) note('shell in the Batch');
      if (setup.lactive === 'l1') note('layout template active in initial_state');
      model = new SlotModel(setup.lactive);
      wanted = new Set();
      revision = 0;
      on = false;
      seq = 0;
      removedHere = false;
      restore = null;
      // The setup fills main and then some of the slots its content declares.
      const start = [slotContentOf('main')];
      model.apply(start[0]);
      for (let i = Math.floor(rand() * 3); i > 0; i--) {
        const inner = ALL_SLOTS.filter((slot) => !ROOT_SLOTS.includes(slot) && model.present(slot));
        if (inner.length === 0) break;
        start.push(slotContentOf(pick(inner)));
        model.apply(start.at(-1));
      }
      wanted = new Set();
      removedHere = false;
      // With the shell in the Batch, its template instance is this Batch's.
      fresh = new Set(setup.shellInBatch && setup.lactive === 'l1' ? ['ltpl-body'] : []);
      const planOnly = new Set();
      const members = Array.from({ length: 2 + Math.floor(rand() * 10) }, () => {
        const m = member(planOnly);
        const before = ALL_SLOTS.filter((slot) => model.present(slot));
        const holder = (slot) => before.find((outer) => declaredSlots(model.content.get(outer)).includes(slot));
        const holders = Object.fromEntries(before.map((slot) => [slot, holder(slot)]));
        model.apply(m);
        for (const slot of before) if (!model.present(slot)) wanted.add(slot);
        // A slot this Batch declared in another slot's content, removed with
        // a container around that slot: it existed only in the plan.
        for (const slot of before) {
          if (!model.present(slot) && fresh.has(slot) && holders[slot] !== m.slotId) planOnly.add(slot);
        }
        for (const slot of ALL_SLOTS) if (!before.includes(slot) && model.present(slot)) fresh.add(slot);
        for (const slot of ALL_SLOTS) {
          if (wanted.has(slot) && !before.includes(slot) && model.present(slot)) note('absent slot declared again');
        }
        return m;
      });
      used.set('kept slot content', (used.get('kept slot content') ?? 0) + model.keptContent);
      return { start, members, setup, expected: model.picture() };
    },
  };
}

// Applies `start`, then `members` as one atomic Batch or one Batch each, and
// returns everything a user or Core could tell apart.
// `setup.shellInBatch`: the PanelShell answering the open is the first
// member of the first Batch (one by one: a Batch of its own, then `start`);
// `setup.lactive` is the layout Tabs' active tab in its initial_state.
async function propertyRun(start, members, atomic, setup = { lactive: 'l0', shellInBatch: false }) {
  const initial = [{ path: ON, value: false }, { path: ACTIVE, value: 't0' }, { path: LACTIVE, value: setup.lactive }];
  const shellExtra = {
    layout: LAYOUT_TABS,
    collections: [{ id: 'notes', maxItems: 100 }, { id: 'tags', maxItems: 100, derive: { source: 'notes', field: 'tab', conditions: [] } }],
    templates: [{ id: 'tpl', root: TPL_MODAL }, { id: 'ltpl', root: LTPL_MODAL }],
    ui: { defaults: [{ path: UI_SELECTED, value: 'sel' }, { path: UI_WANTED, value: 't1' }], persist: [] },
  };
  const w = await openLivePanel({ slots: PROPERTY_SLOTS, initial, shellExtra, deferShell: setup.shellInBatch });
  const realWarn = console.warn;
  console.warn = process.env.TF_PROPERTY_DEBUG ? realWarn : () => {};
  try {
    let editor = null;
    const shell = document.querySelector('.addon-app-shell');
    if (setup.shellInBatch) {
      const corr = w.client.sent.at(-1).corr;
      const shellMsg = { tag: TAG.PANEL_SHELL, panelEpoch: 7, layout: null, slots: PROPERTY_SLOTS, initialState: initial, ...shellExtra };
      const batches = atomic ? [[shellMsg, ...start, ...members]] : [[shellMsg], start, ...members.map((m) => [m])];
      for (const [i, batch] of batches.entries()) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch }, i === 0 ? { correlationId: corr, basisSeq: corr } : {});
        await tick();
      }
    } else {
      w.deliver({ tag: TAG_BATCH, atomic: true, members: start });
      await tick();
      editor = shell.querySelector('tf-rich-editor');
      // Only where the user could put it: an open dialog the editor is not
      // in covers it, and a dialog leaving later returns focus into the one
      // still open, never behind it.
      if (editor && [...document.querySelectorAll('tf-modal[open]')].every((m) => m.contains(editor))) {
        editor.tabIndex = 0;
        editor.focus();
      }
      for (const batch of atomic ? [members] : members.map((m) => [m])) {
        w.deliver({ tag: TAG_BATCH, atomic: true, members: batch });
        await tick();
      }
    }
    const now = shell.querySelector('tf-rich-editor');
    const contents = {};
    const hidden = {};
    const open = {};
    for (const slot of [...ALL_SLOTS].sort()) {
      const el = w.s.slotManager.getSlotElement(slot);
      if (!el) continue;
      contents[slot] = el.querySelector(':scope > [data-component-id]')?.getAttribute('data-component-id') ?? null;
      hidden[slot] = el.hasAttribute('hidden');
      if (MODAL_BODIES.includes(slot)) open[slot] = el.closest('tf-modal')?.hasAttribute('open') ?? null;
    }
    // A component shown only with `on` follows it wherever it stands.
    const visibility = [...shell.querySelectorAll('[data-component-id^="v"]')]
      .every((el) => el.hasAttribute('hidden') === !w.s.store.read(ON));
    // A registered slot drawn by a component that was destroyed (its
    // subscriptions gone) while its element still shows: no Batch may
    // leave one behind.
    const orphaned = [...ALL_SLOTS].sort().filter((slot) => {
      const owner = w.s.slotManager.getSlotElement(slot)?.parentElement?.closest('[data-component-id]');
      return owner != null && !w.s.renderer._records.has(owner);
    });
    const pending = Object.fromEntries([...w.s.slotManager._pendingContent]
      .map(([slot, fragment]) => [slot, fragment?.id ?? null]).sort(([a], [b]) => a.localeCompare(b)));
    return {
      resynced: w.s.awaitingShell,
      ...panelPicture(w),
      contents,
      pending,
      hidden,
      open,
      visibility,
      orphaned,
      editorKept: editor != null && now === editor,
      focusKept: editor != null && document.activeElement === editor,
      on: w.s.store.read(ON),
      cursors: w.s.collections.cursors(),
    };
  } finally {
    console.warn = realWarn;
    w.close();
  }
}

test('property: 600 generated atomic Batches end as their members applied one by one, and as the slot model says', async () => {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  await import('../components/tf-rich-editor.js');
  bootstrapSdkRuntime();
  // TF_PROPERTY_SEED / TF_PROPERTY_RUNS replay another seed or length.
  const rand = mulberry32(Number(process.env.TF_PROPERTY_SEED ?? 0x5eed7));
  const gen = propertyGenerator(rand);
  const describe = (m) => (m.command ? `${m.command.kind}(${m.command.slot_id})`
    : `${m.tag.toString(16)}:${m.slotId ?? m.collectionId ?? 'on'}${m.fragment ? `=${m.fragment.id}` : ''}`);
  const SEQUENCES = Number(process.env.TF_PROPERTY_RUNS ?? 600);
  for (let run = 0; run < SEQUENCES; run++) {
    const { start, members, setup, expected } = gen.sequence();
    const one = await propertyRun(start, members, false, setup);
    const all = await propertyRun(start, members, true, setup);
    const story = `run ${run} ${JSON.stringify(setup)}: ${start.map(describe).join(' ')} | ${members.map(describe).join(' ')}`;
    // The model is the oracle for both paths; one against the other adds
    // the rest of the DOM, the editor and its focus, state and cursors.
    const modelled = (r) => ({ contents: r.contents, pending: r.pending, hidden: r.hidden, open: r.open });
    if (process.env.TF_PROPERTY_DEBUG && (one.resynced || JSON.stringify(all) !== JSON.stringify(one)
      || JSON.stringify(modelled(one)) !== JSON.stringify(expected) || !one.visibility)) {
      console.log(JSON.stringify({ run, setup, start, members }, (k, v) => (typeof v === 'bigint' ? `${v}n` : v)));
    }
    assert.equal(one.resynced, false, `${story}: one by one never resyncs`);
    assert.deepEqual(modelled(one), expected, `${story}: one by one, each slot is what the protocol made it`);
    assert.deepEqual(modelled(all), expected, `${story}: in one Batch, each slot is what the protocol made it`);
    assert.equal(one.visibility, true, `${story}: components shown with on follow it`);
    assert.deepEqual(all.orphaned, [], `${story}: no slot of a destroyed component stays`);
    assert.deepEqual(all, one, story);
  }
  // Every kind of member and content is drawn often enough to matter.
  const coverage = Object.fromEntries([...gen.used].sort(([a], [b]) => a.localeCompare(b)));
  if (process.env.TF_PROPERTY_COVERAGE) console.log(JSON.stringify(coverage));
  const expectedOps = [
    'Box', 'Card', 'Stack', 'Flex', 'Grid', 'Split', 'Tabs', 'TemplateTabs', 'Modal', 'AsideModal', 'editor', 'leaf', 'visibility',
    'SlotContent', 'SlotClear', 'SlotClear of buffered content', 'SlotShow', 'SlotHide', 'show_modal', 'hide_modal',
    'patch', 'activate', 'template instantiated by state', 'delta',
    'active from state', 'active literal', 'active from a row', 'active changed by an edit', 'template instantiated by an edit',
    'row tab delta', 'template instantiated by a delta', 'layout activate', 'layout template instantiated by state',
    'active from a derived collection', 'template instantiated through a derived collection',
    'template tab removed', 'template tab restored', 'template tab removed and restored in one Batch', 'template instantiated by a restore',
    'shell in the Batch', 'layout template active in initial_state',
    'tpl-body used after it was instantiated', 'ltpl-body used after it was instantiated',
    'into:main', 'into:aside', 'into:left', 'into:right', 'into:tab-body', 'into:tpl-body', 'into:dialog-body', 'into:aside-body', 'into:meta', 'into:ltpl-body',
    'into:present', 'into:buffered', 'edit', 'kept slot content', 'command on nothing', 'absent slot declared again', 'plan-only slot targeted',
    'template Tabs removed from a kept container', 'kept container restored with its template Tabs',
  ];
  const rare = expectedOps.filter((op) => (gen.used.get(op) ?? 0) < 25);
  assert.deepEqual(rare, [], `each operation at least 25 times: ${JSON.stringify(coverage)}`);
});

// Cases the property test found, kept as fixed sequences: each runs one by
// one and in one Batch against the slot model.
for (const [name, start, members, setup] of [
  // The Tabs re-asserted its content slot's `hidden` on every update, undoing
  // a SlotHide while it kept the slot.
  ['an in-place Tabs update keeps its content slot hidden',
    [slotContent('main', tabsOf('One')), slotContent('tab-body', textNode('t0', 'a'))],
    [slotHide('tab-body'), slotContent('main', tabsOf('First'))]],
  // The subscription of a Tabs the Batch had already replaced instantiated
  // its template and registered the template's slot.
  ['a Tabs replaced earlier in the Batch instantiates nothing',
    [slotContent('main', propertyTemplateTabs('Zero'))],
    [slotContent('main', tabsOf('One')), { tag: TAG.STATE_PATCH, panelEpoch: 7, baseRevision: 0n, newRevision: 1n, ops: [{ path: ACTIVE, op: { kind: 'set', value: 't1' } }] },
      slotContent('tpl-body', textNode('t0', 'a'))]],
  // A Batch that instantiates a template (by state for the Tabs in the
  // shell layout, by a Tabs sent again with another literal active tab, by a
  // delta to the row the active tab is read from) and then hides the
  // template's dialog: the instance was made only after the commit, so the
  // later members found no slot.
  ['a Tabs in the shell layout instantiates its template where its member stands',
    [slotContent('main', textNode('t0', 'a'))],
    [statePatch(LACTIVE, 'l1', 1), slotHide('ltpl-body'), hideModal('ltpl-body')]],
  ['a Tabs sent again with another active tab instantiates its template where its member stands',
    [slotContent('main', propertyTemplateTabs('Zero', lit('t0')))],
    [slotContent('main', propertyTemplateTabs('Zero', lit('t1'))), slotHide('tpl-body'), hideModal('tpl-body')]],
  ['a delta to the row a Tabs reads its active tab from instantiates its template where its member stands',
    [slotContent('main', propertyTemplateTabs('Zero', ACTIVE_FROM_ROW))],
    [{ tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 1, upserts: [{ id: 'sel', tab: 't1' }], removes: [], reset: true, finalChunk: true },
      slotHide('tpl-body'), hideModal('tpl-body')]],
  // A dialog opened over another one returned focus, once both closed, to
  // the first one's card: hidden by a tab switch and closed.
  ['a dialog over a closed dialog returns focus where that one would',
    [slotContent('main', propertyTemplateTabs('Zero')), slotContent('aside-body', editorWithMeta('ed'))],
    [statePatch(ACTIVE, 't1', 1), statePatch(ACTIVE, 't0', 2), statePatch(LACTIVE, 'l1', 3),
      hideModal('tpl-body'), hideModal('ltpl-body')]],
  // A dialog opened and closed around the one holding focus: one by one the
  // new dialog took focus in between, in one Batch it never did, and both
  // left focus on a control of a closed dialog, a different one each.
  ['a closing dialog with nowhere to return focus leaves no control of a closed dialog focused',
    [slotContent('aside-body', editorWithMeta('ed'))],
    [statePatch(LACTIVE, 'l1', 1), hideModal('aside-body'), hideModal('ltpl-body')]],
  // Round 10: the layout's template, active in the shell's initial_state,
  // was rendered before the slot registry existed, so the rest of the
  // shell's Batch found no dialog to hide or close.
  ['a template the shell instantiates is registered for the rest of its Batch',
    [], [slotHide('ltpl-body'), hideModal('ltpl-body')], { lactive: 'l1', shellInBatch: true }],
  // One update removed t1, the next brought it back active: the second plan
  // overwrote the first, and the first update's flush dropped the new
  // instance, so the dialog stayed open and empty.
  ['a template tab removed and restored in one Batch keeps the instance its restore made',
    [slotContent('main', propertyTemplateTabs('Zero', lit('t1')))],
    [slotContent('main', propertyTemplateTabs('Zero', lit('t1'), false)), slotContent('main', propertyTemplateTabs('Zero', lit('t1'))),
      slotHide('tpl-body'), hideModal('tpl-body'), slotContent('tpl-body', textNode('t0', 'a'))]],
  // The active tab read from a derived collection, which only recounted when
  // the commit flushed: the delta to its source made the instance too late.
  ['a delta to the source of a derived collection a Tabs reads instantiates its template where its member stands',
    [slotContent('main', propertyTemplateTabs('Zero', ACTIVE_FROM_TAGS))],
    [{ tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 1, upserts: [{ id: 'sel', tab: 't1' }], removes: [], reset: true, finalChunk: true },
      slotHide('tpl-body'), hideModal('tpl-body')]],
]) {
  test(`property case: ${name}`, async () => {
    const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
    await import('../components/tf-modal.js');
    bootstrapSdkRuntime();
    const model = new SlotModel(setup?.lactive);
    for (const m of [...start, ...members]) model.apply(m);
    const modelled = (r) => ({ contents: r.contents, pending: r.pending, hidden: r.hidden, open: r.open });
    const one = await propertyRun(start, members, false, setup);
    const all = await propertyRun(start, members, true, setup);
    assert.deepEqual(modelled(one), model.picture(), 'one by one');
    assert.deepEqual(modelled(all), model.picture(), 'in one Batch');
    assert.deepEqual(all.orphaned, [], 'no slot of a destroyed component stays');
    assert.deepEqual(all, one, 'and the two paths agree on the rest: DOM, focus, state, cursors');
  });
}

// ---- the client module's traffic (SPEC §4, §5.1) ----

const TAG_SERVER_REPLY = 0x0133;

test('a ServerReply settles its call by correlation id, and a reply to an abandoned call reaches nothing', async () => {
  const w = await openLivePanel();
  try {
    const replies = [];
    const call = (name) => w.s.clientCode.host.sendServerCall(
      { name, args: Uint8Array.of(0xa0), key: null, userGesture: true },
      { onReply: (reply) => replies.push([name, reply.status]), onFailure: () => replies.push([name, 'failure']) },
    );
    const kept = call('load');
    const abandoned = call('save');
    assert.deepEqual(w.client.kinds().slice(-2), ['server_call', 'server_call']);
    w.s.clientCode.host.abandonServerCall(abandoned);
    assert.equal(w.client.pending.has(abandoned.toString()), false);
    const reply = (intent) => w.deliver(
      { tag: TAG_SERVER_REPLY, panelEpoch: 7, name: 'x', status: 'ok', result: Uint8Array.of(0xf6) },
      { correlationId: intent, basisSeq: intent },
    );
    reply(abandoned);
    reply(kept);
    reply(kept);
    assert.deepEqual(replies, [['load', 'ok']]);
    assert.equal(w.s.serverCalls.size, 0);
  } finally {
    w.close();
  }
});

test('a server call ends at once as Disconnected when the frame cannot leave, and as Protocol when its reply cannot be read', async () => {
  // Real envelope bytes are what the codec cannot decode here.
  const w = await openLivePanel({
    wasm: { ...fakeWasm, decodeUiEnvelope: (env) => { if (env instanceof Uint8Array) throw new Error('bad cbor'); return env; } },
  });
  try {
    const failures = [];
    const call = (name) => w.s.clientCode.host.sendServerCall(
      { name, args: Uint8Array.of(0xa0), key: null, userGesture: true },
      { onReply: () => failures.push([name, 'reply']), onFailure: (protocol) => failures.push([name, protocol]) },
    );
    w.client.sendFails = true;
    const lost = call('load');
    await tick();
    assert.equal(w.client.pending.has(lost.toString()), false, 'nothing waits to be replayed after a reconnect');
    w.client.sendFails = false;
    const unreadable = call('save');
    // Core's outbox stream: outer correlation 0, the call's id in the envelope
    // header {0: version, 1: channel, 2: msg_id, 3: correlation_id, ..., 10: payload}.
    // {0: version, 2: msg_id, 3: correlation_id, 10: [tag, {0: addon, 1: panel, 2: epoch, broken}]}.
    const unreadableFrame = (tag, intent, { epoch = 7, msgId = w.nextMsgId() } = {}) => {
      const id = Number(intent);
      assert.ok(msgId < 24 && id > 23 && id < 256);
      return Uint8Array.of(0xa4, 0x00, 0x01, 0x02, msgId, 0x03, 0x18, id, 0x0a,
        0x82, 0x19, tag >> 8, tag & 0xff, 0xa4, 0x00, 0x61, 0x61, 0x01, 0x61, 0x70, 0x02, epoch, 0x03, 0xff);
    };
    w.client.push(unreadableFrame(TAG_SERVER_REPLY, unreadable), { correlationId: 0 });
    assert.deepEqual(failures, [['load', false], ['save', true]]);
    assert.equal(w.s.serverCalls.size, 0);
    // The reply counted in the stream order: the next message is no gap.
    const sent = w.client.sent.length;
    w.deliver(...ackOf(999n, 'ok'));
    assert.equal(w.client.sent.length, sent, 'no resync');
    // Another kind of message stamped with a call's correlation does not end it.
    const kept = call('keep');
    w.client.push(unreadableFrame(TAG.SLOT_CONTENT, kept), { correlationId: 0 });
    // Nor does a reply cut short before its addon, panel and epoch are read.
    const full = unreadableFrame(TAG_SERVER_REPLY, kept);
    for (const cut of [13, 21]) w.client.push(full.slice(0, cut), { correlationId: 0 });
    assert.deepEqual(failures, [['load', false], ['save', true]]);
    assert.equal(w.s.serverCalls.size, 1);
    // Nor a whole reply naming another epoch, and its msg_id stays untaken:
    // the message after it is a gap and the panel resyncs. The SLOT_CONTENT
    // and the cut replies took no msg_id either, so this one is the expected id.
    const expected = full[4] - 1;
    w.client.push(unreadableFrame(TAG_SERVER_REPLY, kept, { epoch: 8, msgId: expected }), { correlationId: 0 });
    assert.equal(w.s.serverCalls.size, 1);
    assert.equal(w.s.awaitingShell, false);
    const [ack, at] = ackOf(998n, 'ok');
    w.deliver(ack, { ...at, msgIdOverride: expected + 1 });
    assert.equal(w.s.awaitingShell, true, 'the skipped msg_id is a gap');
  } finally {
    w.close();
  }
});

test('a lost connection ends the client instance before the panel reopens', async () => {
  const realSubscribe = ApiBinary.subscribe;
  ApiBinary.subscribe = () => new Promise(() => {});
  const client = {
    sha256: new Uint8Array(32), size: 10, wireRev: 3, generation: 1, localCaps: [], maxMemoryMb: 16,
    serverFns: [], clientFns: ['toggle'],
  };
  const w = await openLivePanel({ shellExtra: { client } });
  try {
    await tick();
    const instance = w.s.clientCode.instance;
    assert.equal(instance.state, 'fetching');
    // The transport fails every request before it reports the loss: the
    // module is gone before a call of it could wake it.
    const seen = [];
    w.s.clientCode.host.sendServerCall(
      { name: 'load', args: Uint8Array.of(0xa0), key: null, userGesture: false },
      { onReply: () => {}, onFailure: () => seen.push(instance.state) },
    );
    w.client.connected = false;
    for (const pending of [...w.client.pending.values()]) pending.reject(new Error('transport closed'));
    assert.deepEqual(seen, ['destroyed']);
    w.lifecycle.forEach((cb) => cb({ type: 'disconnected' }));
    assert.equal(instance.state, 'destroyed');
    assert.equal(w.s.clientCode.instance, null);
  } finally {
    w.close();
    ApiBinary.subscribe = realSubscribe;
  }
});

test('a 10k collection reset lands while the client module is still loading, with no resync', async () => {
  const realSubscribe = ApiBinary.subscribe;
  // The module download never answers: the instance stays before `init`.
  ApiBinary.subscribe = () => new Promise(() => {});
  const client = {
    sha256: new Uint8Array(32), size: 10, wireRev: 3, generation: 1, localCaps: [], maxMemoryMb: 16,
    serverFns: [], clientFns: ['toggle'],
  };
  const w = await openLivePanel({ shellExtra: { client, collections: [{ id: 'notes', maxItems: 10000 }] } });
  try {
    await tick();
    assert.equal(w.s.clientCode.state, 'fetching');
    const sent = w.client.sent.length;
    const upserts = Array.from({ length: 10000 }, (_, i) => ({ id: `n${i}` }));
    w.deliver({
      tag: TAG_COLLECTION_DELTA, panelEpoch: 7, collectionId: 'notes', baseSeq: 0, seq: 1,
      upserts, removes: [], reset: true, finalChunk: true,
    });
    assert.equal(w.s.collections.get('notes').size, 10000);
    assert.equal(w.client.sent.length, sent, 'nothing was reopened');
    assert.equal(w.s.awaitingShell, false);
    assert.equal(w.s.clientCode.state, 'fetching');
  } finally {
    w.close();
    ApiBinary.subscribe = realSubscribe;
  }
});

test('a stream lane action waits 150 s for its ack, any other 30 s; the lane is the panel declaration read last', async (t) => {
  // The shell declares `ask` on the stream lane; the handler at hand says serial.
  const w = await openLivePanel({ shellExtra: { actionLanes: new Map([['ask', 'stream']]) } });
  const outcomes = [];
  t.mock.timers.enable({ apis: ['setTimeout'] });
  try {
    sendAction('a', 'p', 7, 'ask', {}, { lane: 'serial', onOutcome: (o) => outcomes.push(['ask', o.status]) });
    sendAction('a', 'p', 7, 'save', {}, { onOutcome: (o) => outcomes.push(['save', o.status]) });
    t.mock.timers.tick(30_000);
    assert.deepEqual(outcomes, [['save', 'no_ack']]);
    t.mock.timers.tick(120_000);
    assert.deepEqual(outcomes, [['save', 'no_ack'], ['ask', 'no_ack']]);
  } finally {
    t.mock.timers.reset();
    w.close();
  }
});
