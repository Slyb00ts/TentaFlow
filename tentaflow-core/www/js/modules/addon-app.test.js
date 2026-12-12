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
  encodeUiPanelClose: (addonId, panelId, epoch) => ({ kind: 'close', addonId, panelId, epoch }),
  encodeUiAction: (addonId, panelId, epoch, actionId, paramsJson) => ({ kind: 'action', epoch, actionId, paramsJson }),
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
    addUnsolicitedListener(fn) { listeners.add(fn); return () => listeners.delete(fn); },
    push(env) {
      for (const fn of [...listeners]) fn({ envelope: {}, body: { _variant: 'UiChannelEnvelope', value: env } });
    },
    kinds() { return this.sent.map((f) => f.body.kind); },
  };
}

const tick = () => new Promise((r) => setTimeout(r, 0));

// Opens a panel the way show() does (after the codec and the transport are
// ready) and delivers its PanelShell. Returns the session and the fake world.
async function openLivePanel({
  slots = [], initial = [{ path: ON, value: false }, { path: TITLE, value: 'Old' }], shellExtra = {}, wasm = fakeWasm,
  keepCollections = false,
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
    shell({ epoch = 7, correlationId = client.sent.at(-1).corr } = {}) {
      world.deliver({
        tag: TAG.PANEL_SHELL, panelEpoch: epoch, layout: null, slots, initialState: initial, ...shellExtra,
      }, { correlationId, basisSeq: correlationId });
    },
    close() {
      AddonAppScreen.unmount();
      ApiBinary.client = realClient;
      ApiBinary.onLifecycle = realOnLifecycle;
    },
  };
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
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'open'],
      'no PanelClose: the panel being opened has no epoch yet');
    assert.equal(w.s.awaitingShell, true);
    assert.notEqual(w.client.sent.at(-1).corr, droppedOpen);
    assert.equal(w.client.pending.has(droppedOpen.toString()), false, 'the superseded open is forgotten');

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
    // Two keystrokes into one field (one handler): each fires the debounce,
    // the newest edit wins.
    const save = debouncedSave(5);
    for (const value of ['T', 'Typed']) {
      w.s.executor.run(save, null, { boundEdits: [{ path: TITLE, value }] });
      await new Promise((r) => setTimeout(r, 20));
    }
    assert.deepEqual(w.client.kinds(), ['open'], 'nothing leaves while disconnected');
    // A repeated toast would carry a "× 2" counter in its text.
    assert.deepEqual(toastsOf('warning'), [message], 'one toast at once, not per keystroke and not "not sent"');

    w.client.connected = true;
    for (const cb of w.lifecycle) cb({ type: 'open' });
    await tick();
    w.resetMsgIds();
    w.shell({ epoch: 11 });
    assert.deepEqual(w.client.kinds(), ['open', 'close', 'open', 'action'], 'the held edit, once');
    assert.equal(w.client.sent.at(-1).body.epoch, 11n, 'sent under the new epoch');
    assert.equal(w.s.store.read(TITLE), 'Typed');
  } finally {
    w.close();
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
    ui: { defaults: [{ path: UI_TAB, value: 'list' }, { path: UI_SIDE, value: true }], persist: [UI_TAB] },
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

test('an in_editable Escape fires in a text field; the key is prevented only when the handler acts', async () => {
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
    const seen = [];
    w.s.slotManager.handleSlotHide = () => seen.push('hide');
    w.s.slotManager.handleSlotShow = () => seen.push('show');
    await w.s.executor.run({ kind: 'local', action: { kind: 'show_modal', slot_id: 'share' } });
    w.deliver({ tag: TAG_SLOT_HIDE, panelEpoch: 7, slotId: 'share' }, { basisSeq: 100n });
    assert.deepEqual(seen, ['show', 'hide']);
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
    window.localStorage.setItem('tentaflow_jwt', 'alice-token');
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
async function openModalPanel(initialCommands) {
  const { bootstrapSdkRuntime } = await import('../sdk-runtime/bootstrap.js');
  await import('../components/tf-modal.js');
  bootstrapSdkRuntime();
  const lit = (value) => ({ kind: 'literal', value });
  const modal = {
    tag: 0x0509, id: 'dialog', handlers: null, bind: null, a11y: null, visibility: null, test_id: null,
    fields: [[0, lit('Dialog')], [2, 'dialog-body'], [4, 'md'], [5, true], [6, false], [7, true]],
  };
  const w = await openLivePanel({
    slots: [{ id: 'dialog-body', semantics: 'modal' }],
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
