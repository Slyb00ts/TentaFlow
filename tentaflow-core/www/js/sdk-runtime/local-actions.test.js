// =============================================================================
// File: sdk-runtime/local-actions.test.js
// Purpose: Every LocalAction variant, FailurePolicy, Debounce / Confirm /
// Validate / Sequence / Conditional semantics, the local touch each write
// records, the tf-modal confirmation and the server Command executor.
// =============================================================================

import { window } from './_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.MutationObserver !== 'function') globalThis.MutationObserver = window.MutationObserver;

const { StateStore, UiState } = await import('./state-store.js');
const { UiFreshness } = await import('./ui-freshness.js');
const {
  LocalActionExecutor,
  LOCAL_ACTION_KINDS,
  validateValue,
  listAdd,
  listRemove,
  listMove,
  listReplace,
} = await import('./local-actions.js');

const k = (value) => ({ kind: 'key', value });
const P = (...keys) => keys.map((x) => (typeof x === 'number' ? { kind: 'index', value: x } : k(x)));
const local = (action) => ({ kind: 'local', action });

// A host over a real store and freshness gate; the page is a few elements.
function makeHost({ confirmAnswer = true } = {}) {
  const ui = new UiState({ storage: null });
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1, ui });
  const resyncs = [];
  const freshness = new UiFreshness({ resync: () => resyncs.push(1) });
  const shown = new Map();
  const log = [];
  const root = document.createElement('div');
  document.body.appendChild(root);
  const host = {
    store,
    ui,
    freshness,
    log,
    root,
    sent: [],
    toasts: [],
    timings: [],
    touches: [],
    // Intents of actions still waiting for their ack.
    inFlight: [],
    confirms: [],
    recordLocalTouch(touches) {
      host.touches.push(touches);
      freshness.recordLocalTouch(touches, host.inFlight);
    },
    sendAction(handler, detail, opts) {
      host.sent.push({ handler, detail, opts });
      return 1n;
    },
    showSlot: (id) => { shown.set(id, true); log.push(`show:${id}`); },
    hideSlot: (id) => { shown.set(id, false); log.push(`hide:${id}`); },
    isSlotShown: (id) => shown.get(id) === true,
    navigate: (panelId) => log.push(`navigate:${panelId}`),
    findComponent: (id) => root.querySelector(`[data-component-id="${id}"]`),
    copied: [],
    copy: async (text) => { host.copied.push(text); },
    confirm: async (opts) => { host.confirms.push(opts); return confirmAnswer; },
    toast: (t) => host.toasts.push(t),
    failureToast: (outcome) => host.toasts.push({ failure: true, hardLimit: !!outcome.hardLimit }),
    recordLocalTiming: (kind, ms) => host.timings.push({ kind, ms }),
  };
  host.exec = new LocalActionExecutor(host);
  host.dispose = () => { host.exec.dispose(); root.remove(); store.destroy(); };
  return host;
}

test('the executor knows exactly the 22 LocalAction variants', () => {
  assert.equal(LOCAL_ACTION_KINDS.length, 22);
  assert.equal(new Set(LOCAL_ACTION_KINDS).size, 22);
});

test('set_state / delete_state write __draft and record a local touch each', async () => {
  const h = makeHost();
  try {
    h.inFlight = [100n];
    await h.exec.run(local({ kind: 'set_state', path: P('__draft', 'title'), value: 'Hi' }));
    assert.equal(h.store.read(P('__draft', 'title')), 'Hi');
    await h.exec.run(local({ kind: 'delete_state', path: P('__draft', 'title') }));
    assert.equal(h.store.read(P('__draft', 'title')), undefined);
    assert.deepEqual(h.touches, [{ paths: [P('__draft', 'title')] }, { paths: [P('__draft', 'title')] }]);
    const op = [{ path: P('__draft', 'title'), op: { kind: 'set', value: 'old' } }];
    // A message of the action in flight at the write may predate it.
    assert.deepEqual(h.freshness.filterOps(op, 100n), []);
    // Once that action is acknowledged, nothing older can still arrive.
    h.freshness.intentSettled(100n);
    assert.deepEqual(h.freshness.filterOps(op, 100n), op);
    assert.equal(h.timings.length, 2);
    assert.deepEqual(h.timings.map((t) => t.kind), ['set_state', 'delete_state']);
  } finally {
    h.dispose();
  }
});

test('a write outside __draft / __optimistic / __ui is refused', async () => {
  const h = makeHost();
  const warn = console.warn;
  console.warn = () => {};
  try {
    await h.exec.run(local({ kind: 'set_state', path: P('notes', 'x'), value: 1 }));
    assert.equal(h.store.read(P('notes', 'x')), undefined);
    assert.equal(h.touches.length, 0);
  } finally {
    console.warn = warn;
    h.dispose();
  }
});

test('show_modal / hide_modal / toggle_slot touch the slot visibility, never its content', async () => {
  const h = makeHost();
  try {
    h.inFlight = [200n, 205n];
    await h.exec.run(local({ kind: 'show_modal', slot_id: 'share' }));
    await h.exec.run(local({ kind: 'toggle_slot', slot_id: 'share' }));
    await h.exec.run(local({ kind: 'toggle_slot', slot_id: 'share' }));
    await h.exec.run(local({ kind: 'hide_modal', slot_id: 'share' }));
    assert.deepEqual(h.log, ['show:share', 'hide:share', 'show:share', 'hide:share']);
    assert.equal(h.touches.length, 4);
    // A SlotShow of an action in flight at the local hide does not reopen the modal.
    assert.equal(h.freshness.admitSlotVisibility('share', 205n), false);
    assert.equal(h.freshness.admitSlotVisibility('share', 200n), false);
    // Content is never held back by a local touch.
    assert.equal(h.freshness.admitSlot('share', 200n), true);
    h.freshness.intentSettled(200n);
    assert.equal(h.freshness.admitSlotVisibility('share', 205n), false, 'still waiting for 205');
    // An action sent after the hide may show it again.
    assert.equal(h.freshness.admitSlotVisibility('share', 206n), true);
    h.freshness.intentSettled(205n);
    assert.equal(h.freshness.admitSlotVisibility('share', 206n), true);
  } finally {
    h.dispose();
  }
});

test('confirm runs `then` only after a yes; a no stops the sequence', async () => {
  const yes = makeHost({ confirmAnswer: true });
  const no = makeHost({ confirmAnswer: false });
  try {
    const action = {
      kind: 'sequence',
      steps: [
        local({ kind: 'confirm', title: 'Delete?', message: 'Gone for good', destructive: true,
          then: local({ kind: 'set_state', path: P('__draft', 'deleted'), value: true }) }),
        local({ kind: 'set_state', path: P('__draft', 'after'), value: 1 }),
      ],
    };
    await yes.exec.run(local(action));
    await no.exec.run(local(action));
    assert.equal(yes.store.read(P('__draft', 'deleted')), true);
    assert.equal(yes.store.read(P('__draft', 'after')), 1);
    assert.equal(no.store.read(P('__draft', 'deleted')), undefined);
    assert.equal(no.store.read(P('__draft', 'after')), undefined, 'a refused confirm halts the sequence');
    assert.deepEqual(yes.confirms[0], { title: 'Delete?', message: 'Gone for good', destructive: true });
  } finally {
    yes.dispose();
    no.dispose();
  }
});

test('a Client handler anywhere in a run gets the values of the click under its token', async () => {
  const h = makeHost();
  let answer;
  let token = 1;
  const dispatched = [];
  h.confirm = () => new Promise((resolve) => { answer = resolve; });
  h.clientToken = () => token;
  h.captureIncludeState = () => [['__ui.tab', h.store.read(P('__ui', 'tab'))]];
  h.dispatchClient = (handler, detail, state, at) => dispatched.push({ state, at });
  const go = { kind: 'client', handler: 'go', params: {}, include_state: [P('__ui', 'tab')] };
  const confirmed = (then) => local({ kind: 'confirm', title: 'Go?', message: '', then });
  try {
    const clicks = [
      confirmed(go),
      confirmed(local({ kind: 'debounce', ms: 1, then: go })),
      local({ kind: 'sequence', steps: [confirmed(local({ kind: 'noop' })), go] }),
    ];
    for (const click of clicks) {
      token = 1;
      h.store.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'a' });
      const run = h.exec.run(click);
      h.store.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'b' });
      token = 2;
      answer(true);
      await run;
    }
    const atClick = { state: [['__ui.tab', 'a']], at: 1 };
    assert.deepEqual(dispatched, [atClick, atClick, atClick], 'taken at the click, under the token of the click');
  } finally {
    h.dispose();
  }
});

test('a failure handler of an action runs with the token and the Client values of the run that sent it', async () => {
  const h = makeHost();
  let token = 1;
  const dispatched = [];
  h.clientToken = () => token;
  h.captureIncludeState = () => [['__ui.tab', h.store.read(P('__ui', 'tab'))]];
  h.dispatchClient = (handler, detail, state, at) => dispatched.push({ state, at });
  try {
    h.store.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'a' });
    const undo = { kind: 'client', handler: 'undo', params: {}, include_state: [P('__ui', 'tab')] };
    await h.exec.run({
      kind: 'backend', action_id: 'save', params: {},
      on_failure: { kind: 'custom', action: local({ kind: 'sequence', steps: [undo] }) },
    });
    h.store.applyLocal(P('__ui', 'tab'), { kind: 'set', value: 'b' });
    token = 2;
    h.sent[0].opts.onOutcome({ failed: true, hardLimit: false });
    await new Promise((r) => setImmediate(r));
    assert.deepEqual(dispatched, [{ state: [['__ui.tab', 'a']], at: 1 }]);
  } finally {
    h.dispose();
  }
});

test('a flush sends a nested Debounce chain at once: Debounce(Debounce(Backend)) leaves now, once', async () => {
  const h = makeHost();
  try {
    const save = { kind: 'backend', action_id: 'save', params: {} };
    const nested = local({ kind: 'debounce', ms: 5000, then: local({ kind: 'debounce', ms: 5000, then: save }) });
    h.exec.run(nested);
    h.exec.flush(new Set([save]));
    assert.equal(h.sent.length, 1);
    assert.equal(h.sent[0].opts.debounced, true);
    h.exec.flush();
    assert.equal(h.sent.length, 1, 'nothing left waiting');
  } finally {
    h.dispose();
  }
});

test('a failure run of a debounced action reads live state for its Backend handlers', async () => {
  const h = makeHost();
  h.captureIncludeState = (handler) => handler.include_state.map((p) => [p.map((k) => k.value).join('.'), h.store.read(p)]);
  try {
    h.store.applyLocal(P('__ui', 'x'), { kind: 'set', value: 'old' });
    const retry = { kind: 'backend', action_id: 'retry', params: {}, include_state: [P('__ui', 'x')] };
    const save = {
      kind: 'backend', action_id: 'save', params: {}, include_state: [P('__ui', 'x')],
      on_failure: { kind: 'custom', action: local({ kind: 'sequence', steps: [
        local({ kind: 'set_state', path: P('__ui', 'x'), value: 'new' }), retry,
      ] }) },
    };
    await h.exec.run(local({ kind: 'debounce', ms: 1, then: save }));
    h.sent[0].opts.onOutcome({ failed: true, hardLimit: false });
    await new Promise((r) => setImmediate(r));
    assert.equal(h.sent[1].handler, retry);
    assert.equal(h.sent[1].opts.includeState?.has(retry) ?? false, false, 'no value of the trigger: the host reads x = new');
  } finally {
    h.dispose();
  }
});

test('validate runs on_invalid and halts the sequence; valid input continues', async () => {
  const h = makeHost();
  try {
    const field = document.createElement('input');
    field.setAttribute('data-component-id', 'email');
    h.root.appendChild(field);
    const flow = local({
      kind: 'sequence',
      steps: [
        local({
          kind: 'validate',
          field_component_id: 'email',
          rules: [{ kind: 'required' }, { kind: 'email' }],
          on_invalid: { kind: 'set_state', path: P('__draft', 'error'), value: 'bad' },
        }),
        { kind: 'backend', action_id: 'save', params: {}, on_failure: { kind: 'toast' } },
      ],
    });
    field.value = 'not-an-email';
    await h.exec.run(flow);
    assert.equal(h.store.read(P('__draft', 'error')), 'bad');
    assert.equal(h.sent.length, 0, 'invalid input never reaches the backend');
    field.value = 'a@b.pl';
    await h.exec.run(flow);
    assert.equal(h.sent.length, 1);
    assert.equal(h.sent[0].handler.action_id, 'save');
  } finally {
    h.dispose();
  }
});

test('validation rules', () => {
  assert.equal(validateValue([{ kind: 'required' }], ''), false);
  assert.equal(validateValue([{ kind: 'min_length', value: 3 }], ''), true, 'empty optional field passes');
  assert.equal(validateValue([{ kind: 'min_length', value: 3 }], 'ab'), false);
  assert.equal(validateValue([{ kind: 'max_length', value: 3 }], 'abcd'), false);
  assert.equal(validateValue([{ kind: 'min', value: 2 }, { kind: 'max', value: 5 }], '6'), false);
  assert.equal(validateValue([{ kind: 'pattern', regex: '[a-z]+' }], 'abc'), true);
  assert.equal(validateValue([{ kind: 'pattern', regex: '[a-z]+' }], 'abc1'), false);
  assert.equal(validateValue([{ kind: 'url', schemes: ['https'] }], 'http://x.pl'), false);
  assert.equal(validateValue([{ kind: 'url', schemes: ['https'] }], 'https://x.pl'), true);
  assert.equal(validateValue([{ kind: 'iban' }], 'PL61 1090 1014 0000 0712 1981 2874'), true);
  assert.equal(validateValue([{ kind: 'iban' }], 'PL61 1090 1014 0000 0712 1981 2875'), false);
  assert.equal(validateValue([{ kind: 'uuid' }], '123e4567-e89b-12d3-a456-426614174000'), true);
  assert.equal(validateValue([{ kind: 'date_range', min: '2026-01-01' }], '2025-12-31'), false);
  assert.equal(validateValue([{ kind: 'custom', id: 'x' }], 'anything'), true, 'custom rules belong to the addon');
});

test('a pattern past 512 characters, or an input past 4096, is left to the addon', () => {
  // A catastrophic-backtracking pattern on a long input would freeze the page.
  const evil = '(a+)+b';
  const long = 'a'.repeat(4097);
  const started = Date.now();
  assert.equal(validateValue([{ kind: 'pattern', regex: evil }], long), true);
  assert.ok(Date.now() - started < 100, 'the regex never ran');
  assert.equal(validateValue([{ kind: 'pattern', regex: `[a-z]{1}${'x?'.repeat(260)}` }], '1'), true, 'pattern too long');
  assert.equal(validateValue([{ kind: 'pattern', regex: '[a-z]+' }], 'a'.repeat(4096)), true, 'at the limit it is checked');
  assert.equal(validateValue([{ kind: 'pattern', regex: '[a-z]+' }], `${'a'.repeat(4095)}1`), false);
});

test('debounce runs only the last trigger and resolves the superseded one without running', async () => {
  const h = makeHost();
  try {
    const node = { kind: 'debounce', ms: 20, then: local({ kind: 'increment', path: P('__draft', 'n'), delta: 1n }) };
    const handler = local(node);
    const first = h.exec.run(handler);
    const second = h.exec.run(handler);
    const third = h.exec.run(handler);
    await Promise.all([first, second, third]);
    assert.equal(h.store.read(P('__draft', 'n')), 1);
    // The wait is not the executor's time: three runs recorded, each fast.
    assert.equal(h.timings.length, 3);
    assert.ok(h.timings.every((t) => t.ms < 15), JSON.stringify(h.timings));
  } finally {
    h.dispose();
  }
});

test('flush_debounce fires every waiting debounce once, at once', async () => {
  const h = makeHost();
  try {
    // A delay far past the test's own time: only the flush can fire it.
    const save = { kind: 'debounce', ms: 5000, then: local({ kind: 'increment', path: P('__draft', 'saves'), delta: 1n }) };
    const other = { kind: 'debounce', ms: 5000, then: local({ kind: 'set_state', path: P('__draft', 'other'), value: true }) };
    const first = h.exec.run(local(save));
    const second = h.exec.run(local(save));
    const third = h.exec.run(local(other));
    const started = Date.now();
    await h.exec.run(local({ kind: 'flush_debounce' }));
    await Promise.all([first, second, third]);
    assert.ok(Date.now() - started < 1000, 'fired by the flush, not by the timer');
    // The superseded trigger stays superseded; the latest one runs once.
    assert.equal(h.store.read(P('__draft', 'saves')), 1);
    assert.equal(h.store.read(P('__draft', 'other')), true);
    // Nothing waits any more: a second flush runs nothing again.
    await h.exec.run(local({ kind: 'flush_debounce' }));
    assert.equal(h.store.read(P('__draft', 'saves')), 1);
    // A debounce started after the flush waits for its own timer.
    const later = h.exec.run(local({ ...save, ms: 10 }));
    assert.equal(h.store.read(P('__draft', 'saves')), 1);
    await later;
    assert.equal(h.store.read(P('__draft', 'saves')), 2);
  } finally {
    h.dispose();
  }
});

// Regression (Notes "New note" showed the previous note's title): the
// flushed save must leave before the steps that follow the flush, with the
// bound edits of the keystroke that started it. Sent after the new note's
// action, its optimistic edit carried the newer intent and outlived the
// answer that cleared the editor.
test('flush_debounce sends the pending action before the rest of its sequence', async () => {
  const h = makeHost();
  try {
    const titleEdit = [{ path: P('ed', 'title'), value: 'Old note' }];
    const save = {
      kind: 'debounce', ms: 5000,
      then: { kind: 'backend', action_id: 'save_note', params: {} },
    };
    const typed = h.exec.run(local(save), null, { boundEdits: titleEdit });
    const tabAtSend = [];
    const send = h.sendAction;
    h.sendAction = (handler, detail, opts) => {
      tabAtSend.push([handler.action_id, h.store.read(P('__ui', 'tab')) ?? null, opts.boundEdits]);
      return send(handler, detail, opts);
    };
    await h.exec.run(local({
      kind: 'sequence',
      steps: [
        local({ kind: 'flush_debounce' }),
        local({ kind: 'set_state', path: P('__ui', 'tab'), value: 'draft' }),
        { kind: 'backend', action_id: 'new_note', params: {} },
      ],
    }));
    await typed;
    assert.deepEqual(tabAtSend, [
      ['save_note', null, titleEdit],
      ['new_note', 'draft', []],
    ]);
  } finally {
    h.dispose();
  }
});

test('dispose cancels a pending debounce', async () => {
  const h = makeHost();
  const node = { kind: 'debounce', ms: 50, then: local({ kind: 'set_state', path: P('__draft', 'x'), value: 1 }) };
  const run = h.exec.run(local(node));
  h.exec.dispose();
  await run;
  assert.equal(h.store.read(P('__draft', 'x')), undefined);
  h.root.remove();
});

// Regression (Notes "Pinned" view over its budget): every step used to be
// awaited, so a list that coalesces its filter writes in a microtask re-ran
// its query once per step, on intermediate filter combinations.
test('a sequence of writes reaches a microtask-coalescing subscriber once, in its final state', async () => {
  const h = makeHost();
  try {
    h.store.applyLocal(P('__ui', 'folder'), { kind: 'set', value: 'f1' });
    const seen = [];
    let queued = false;
    const refresh = () => {
      if (queued) return;
      queued = true;
      queueMicrotask(() => {
        queued = false;
        seen.push([h.store.read(P('__ui', 'pinned')) ?? null, h.store.read(P('__ui', 'folder')) ?? null]);
      });
    };
    for (const key of ['trashed', 'pinned', 'folder']) h.store.subscribe(P('__ui', key), refresh);
    await h.exec.run(local({
      kind: 'sequence',
      steps: [
        local({ kind: 'set_state', path: P('__ui', 'trashed'), value: false }),
        local({ kind: 'set_state', path: P('__ui', 'pinned'), value: true }),
        local({ kind: 'delete_state', path: P('__ui', 'folder') }),
      ],
    }));
    assert.deepEqual(seen, [[true, null]]);
  } finally {
    h.dispose();
  }
});

test('both: the backend send carries the handler; failure policies act on a failed outcome', async () => {
  const h = makeHost();
  const custom = makeHost();
  try {
    const both = {
      kind: 'both', action_id: 'rename', params: { id: 'n1' },
      optimistic: [{ path: P('title'), op: { kind: 'set', value: 'New' } }],
      on_failure: { kind: 'toast' },
    };
    await h.exec.run(both, { extra: 1 });
    assert.equal(h.sent.length, 1);
    assert.deepEqual(h.sent[0].detail, { extra: 1 });
    h.sent[0].opts.onOutcome({ failed: true, status: 'error' });
    assert.deepEqual(h.toasts, [{ failure: true, hardLimit: false }]);
    h.sent[0].opts.onOutcome({ failed: false, status: 'ok' });
    assert.equal(h.toasts.length, 1, 'success shows nothing');
    assert.equal(h.timings.at(-1).kind, 'both');

    await custom.exec.run({
      ...both,
      on_failure: { kind: 'custom', action: { kind: 'set_state', path: P('__draft', 'failed'), value: true } },
    });
    custom.sent[0].opts.onOutcome({ failed: true, status: 'error' });
    await new Promise((r) => setTimeout(r, 0));
    assert.equal(custom.store.read(P('__draft', 'failed')), true);
    assert.equal(custom.toasts.length, 0);

    await h.exec.run({ ...both, on_failure: { kind: 'revert_optimistic' } });
    h.sent.at(-1).opts.onOutcome({ failed: true, status: 'error' });
    assert.equal(h.toasts.length, 1, 'revert_optimistic is silent (the host reverts)');
    h.sent.at(-1).opts.onOutcome({ failed: true, hardLimit: true, status: 'error' });
    assert.deepEqual(h.toasts.at(-1), { failure: true, hardLimit: true }, 'a cut-off action is always reported');
  } finally {
    h.dispose();
    custom.dispose();
  }
});

// ----- N3 S6: list operations -----

const LIT = (value) => ({ kind: 'literal', value });
const BOUND = (...keys) => ({ kind: 'bound', path: P(...keys) });
const tab = (id) => ({ id, kind: 'note' });

test('listAdd / listReplace / listRemove / listMove follow §10.3', () => {
  assert.deepEqual(listAdd(undefined, 'a', 3), ['a'], 'no array counts as empty');
  assert.equal(listAdd(['a', 'b'], 'a', 3), null, 'already there');
  assert.deepEqual(listAdd(['a', 'b', 'c'], 'd', 3), ['b', 'c', 'd'], 'the oldest goes');
  assert.equal(listAdd([tab('x')], { kind: 'note', id: 'x' }, 5), null, 'deep equality, key order aside');
  assert.equal(listAdd([tab('x')], { id: 'x', kind: 'search' }, 5), null, 'maps with an id are the same by id');
  assert.deepEqual(listAdd([{ a: 1 }], { a: 2 }, 5), [{ a: 1 }, { a: 2 }], 'maps without an id: deep equality');
  assert.deepEqual(listAdd(['x'], tab('x'), 5), ['x', tab('x')], 'a text and a map are never the same');
  assert.deepEqual(listRemove([tab('a'), tab('b')], tab('a'), 'a'), { list: [tab('b')], selected: 'b' },
    'the selection holds ids of map elements');
  assert.deepEqual(listRemove([tab('a'), tab('b')], { id: 'b' }, 'a'), { list: [tab('a')], selected: 'a' });
  assert.deepEqual(listRemove(['a', 'b', 'a', 'c'], 'a', 'a'), { list: ['b', 'c'], selected: 'b' },
    'the element that took its place');
  assert.deepEqual(listRemove(['a', 'b', 'c'], 'c', 'c'), { list: ['a', 'b'], selected: 'b' }, 'the previous one');
  assert.deepEqual(listRemove(['a'], 'a', 'a'), { list: [], selected: undefined });
  assert.deepEqual(listRemove(['a', 'b'], 'a', 'b'), { list: ['b'], selected: 'b' }, 'another selection stays');
  assert.equal(listRemove(['a'], 'z', 'a'), null);
  assert.deepEqual(listMove(['a', 'b', 'c'], 'a', 1), ['b', 'a', 'c']);
  assert.deepEqual(listMove(['a', 'b', 'c'], 'b', -9), ['b', 'a', 'c'], 'clamped to the start');
  assert.deepEqual(listMove(['a', 'b', 'c'], 'b', 9n), ['a', 'c', 'b'], 'i64 from the wire, clamped to the end');
  assert.equal(listMove(['a', 'b'], 'z', 1), null);
  assert.equal(listMove(['a', 'b'], 'b', 1), null);
  assert.deepEqual(listReplace(['a', 'b', 'c'], 'b', 'x', 3), ['a', 'x', 'c'], 'replaced in place');
  assert.equal(listReplace(['a', 'x'], 'a', 'x', 3), null, 'value already there: positions stay');
  assert.deepEqual(listReplace(['a', 'b', 'c'], null, 'd', 3), ['b', 'c', 'd'], 'no old: list_add with max_len');
});

test('tabs as {id, kind}: a record builds the element, the selection holds its id', async () => {
  const h = makeHost();
  try {
    const tabs = P('__ui', 'tabs');
    const active = P('__ui', 'active_tab');
    const openNote = { kind: 'list_add', path: tabs, max_len: 8, select_path: active,
      value: { kind: 'record', fields: [{ name: 'id', value: BOUND('__item', 'id') }, { name: 'kind', value: LIT('note') }] } };
    const scopeOf = (id) => ({ read: (path) => (path[0].value === '__item' ? (path[1] ? { id }[path[1].value] : { id }) : h.store.read(path)) });
    await h.exec.run(local(openNote), null, { scope: scopeOf('n1') });
    await h.exec.run(local({ kind: 'list_add', path: tabs, max_len: 8, select_path: active, value: LIT({ id: 'search', kind: 'search' }) }));
    await h.exec.run(local(openNote), null, { scope: scopeOf('n1') });
    const plain = (v) => JSON.parse(JSON.stringify(v));
    assert.deepEqual(plain(h.store.read(tabs)), [tab('n1'), { id: 'search', kind: 'search' }], 'reopening adds no second tab');
    assert.equal(h.store.read(active), 'n1');
    // A record whose id is absent identifies nothing.
    await h.exec.run(local(openNote), null, { scope: { read: () => undefined } });
    assert.equal(h.store.read(tabs).length, 2);
    // Close the active tab by its element: the selection moves to the next id.
    await h.exec.run(local({ kind: 'list_remove', path: tabs, select_path: active, value: LIT(tab('n1')) }));
    assert.deepEqual(plain(h.store.read(tabs)), [{ id: 'search', kind: 'search' }]);
    assert.equal(h.store.read(active), 'search');
  } finally {
    h.dispose();
  }
});

test('a record with a __ field (__proto__) identifies nothing: no element, no swapped prototype', async () => {
  const h = makeHost();
  try {
    const tabs = P('__ui', 'tabs');
    // A plain assignment would make {id: null, ...} the element's prototype.
    await h.exec.run(local({ kind: 'list_add', path: tabs, max_len: 8, value: { kind: 'record', fields: [
      { name: 'id', value: LIT('n1') }, { name: '__proto__', value: LIT({ id: null, polluted: true }) },
    ] } }));
    assert.equal(h.store.read(tabs), undefined);
    assert.equal(({}).polluted, undefined);
  } finally {
    h.dispose();
  }
});

test('a list value bound to __item reads the scope that fired it', async () => {
  const h = makeHost();
  try {
    const scope = { read: (path) => (path[0].value === '__item' ? 'row-7' : h.store.read(path)) };
    await h.exec.run(
      local({ kind: 'list_add', path: P('__ui', 'tabs'), value: BOUND('__item'), max_len: 8, select_path: P('__ui', 'active') }),
      null,
      { scope },
    );
    assert.deepEqual(h.store.read(P('__ui', 'tabs')), ['row-7']);
    assert.equal(h.store.read(P('__ui', 'active')), 'row-7');
    // Outside __draft / __optimistic / __ui nothing is written.
    const warn = console.warn;
    console.warn = () => {};
    try {
      await h.exec.run(local({ kind: 'list_add', path: P('domain', 'x'), value: LIT('a'), max_len: 2 }));
    } finally {
      console.warn = warn;
    }
    assert.equal(h.store.read(P('domain', 'x')), undefined);
  } finally {
    h.dispose();
  }
});
