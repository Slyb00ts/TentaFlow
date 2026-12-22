// ============ File: events.test.js - What the filters of Events ask for, and whose accounts they offer. ============

import { window } from '../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] = window[name];
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, init) => (String(url).startsWith('/css/') ? Promise.resolve(new Response('')) : hostFetch(url, init));

const { ApiBinary } = await import('../protocol/api-binary-shim.js');
let push;
ApiBinary.client = async () => ({ addUnsolicitedListener: (listener) => { push = listener; } });
ApiBinary.onLifecycle = () => {};

let me = { orgId: 'org', orgPermissions: ['events.read_all'] };
let people = { u1: 'Anna', u2: 'Jan' };
let answered = Promise.resolve();
const asked = [];
const group = (id, i) => ({
  anchor: {
    runId: `run-${id}`, seq: 1, atMs: i, kind: 'request_started', origin: 'chat', actorKind: 'user', actorId: id, actorUserId: id,
    actorName: people[id], sessionId: id, payloadJson: '{"kind":"request_started"}',
  },
  firstMs: i, lastMs: i, questions: 1, total: 1, position: 0, steps: 0, failures: 0, cancelled: 0, finished: 1,
});
ApiBinary.one = async (kind, request) => {
  await answered;
  if (kind === 'authMeRequest') return structuredClone(me);
  if (kind !== 'eventsTreeRequest') return {};
  asked.push(request);
  return { groups: Object.keys(people).filter((id) => !request.actorId || id === request.actorId).map(group), nextCursor: null };
};
const settle = async () => { for (let i = 0; i < 5; i += 1) await new Promise((done) => { setTimeout(done, 0); }); };

const { default: EventsScreen } = await import('./events.js');

test('a chosen account hides no other from the list, and another organization leaves none of them', async () => {
  document.body.innerHTML = EventsScreen.render();
  await EventsScreen.mount();
  const box = document.getElementById('events-actor');
  const input = box.querySelector('input');
  const offered = () => box.options.map(({ label }) => label);
  const pick = (name) => [...box.querySelectorAll('.tf-combobox-option')]
    .find((el) => el.textContent.startsWith(name)).dispatchEvent(new Event('mousedown', { bubbles: true }));

  input.focus();
  pick('Jan');
  await settle();
  assert.equal(asked.at(-1).actorId, 'u2');
  assert.deepEqual([offered(), box.value], [['Anna', 'Jan'], 'Jan']);
  pick('Anna');
  await settle();
  assert.deepEqual([asked.at(-1).actorId, box.value], ['u1', 'Anna']);

  let answer;
  answered = new Promise((done) => { answer = done; });
  people = { u3: 'Maria' };
  me = { ...me, orgId: 'other' };
  push({ body: { _variant: 'AuthMeResponseBody', ...me } });
  assert.deepEqual([offered(), box.value], [[], '']);
  assert.doesNotMatch(document.body.innerHTML, /Anna|Jan/);
  answer();
  await settle();
  assert.equal(asked.at(-1).actorId, null);
  assert.deepEqual(offered(), ['Maria']);
  EventsScreen.unmount();
});

test('the first source picked is the only one shown, and none picked is all of them', async () => {
  people = { u1: 'Anna', u2: 'Jan' };
  document.body.innerHTML = EventsScreen.render();
  await EventsScreen.mount();
  const chips = [...document.querySelectorAll('#events-bar [data-origin]')];
  const click = async (origin) => {
    chips.find((chip) => chip.dataset.origin === origin).click();
    await settle();
    const pressed = chips.filter((chip) => chip.getAttribute('aria-pressed') === 'true');
    assert.deepEqual(pressed, chips.filter((chip) => chip.hasAttribute('active')));
    return [asked.at(-1).origins, pressed.map((chip) => chip.dataset.origin)];
  };
  document.querySelector('#events-actor input').focus();
  document.querySelector('.tf-combobox-option').dispatchEvent(new Event('mousedown', { bubbles: true }));
  assert.deepEqual(await click('chat'), [['chat'], ['chat']]);
  assert.deepEqual(await click('project'), [['chat', 'project'], ['chat', 'project']]);
  assert.deepEqual(await click('chat'), [['project'], ['project']]);
  assert.deepEqual(await click('project'), [null, ['']]);
  await click('agent');
  assert.deepEqual(await click(''), [null, ['']]);
  assert.equal(asked.at(-1).actorId, 'u1');
  EventsScreen.unmount();
});

test('closed branches of single runs say which messages of a topic they read, asked for once a page', async () => {
  const [before, { action }] = [ApiBinary.one, ApiBinary];
  const run = (n, origin, total = 1) => {
    const row = group('bus', n);
    return { ...row, total, questions: total, anchor: { ...row.anchor, runId: `run-${n}`, origin } };
  };
  const source = (runId, range, count = 1) => ({ runId, assets: [['receipts', 'bus_records']], total: 1, messages: { count, range } });
  const answers = {
    'run-1': source('run-1', { partition: 0, first: 3, last: 3 }), 'run-2': source('run-2', { partition: 0, first: 0, last: 3 }, 4),
    'run-3': source('run-3', null, 3), 'run-4': { runId: 'run-4', assets: [['receipts', 'bus_records']], total: 4, messages: null },
  };
  const labels = [];
  let refused = false;
  me = { orgId: 'org', orgPermissions: ['events.read_all', 'compliance.jobs.read', 'compliance.catalog.read'] };
  ApiBinary.one = async (kind, request) => (kind === 'eventsTreeRequest'
    ? { groups: request.parentRunId ? [{ ...run(1, 'bus'), position: 1 }] : [run(1, 'bus'), run(2, 'bus'), run(3, 'bus'), run(4, 'bus'), run(5, 'bus', 2), run(6, 'chat')], nextCursor: null }
    : before(kind, request));
  ApiBinary.action = async (_kind, { orgId, action: asking, fields }) => {
    if (asking === 'ListTasks') return { orgId, result: { Tasks: { rows: [], total: 0 } } };
    labels.push(fields.runIds);
    if (refused) throw new Error('refused');
    return { orgId, result: { Sources: { runs: fields.runIds.map((id) => answers[id]) } } };
  };
  // Beside the start of the branch, which only a narrow page shows there.
  const shown = () => [...document.querySelectorAll('#events-tree .ev-tree-root > .ev-tree-detail')]
    .map((line) => [...line.childNodes].filter((part) => part.nodeType === 3).map((part) => part.data).join('').split(' · events.tree_runs')[0]);
  const open = async () => {
    document.body.innerHTML = EventsScreen.render();
    await EventsScreen.mount();
    await settle();
  };
  await open();
  assert.deepEqual(labels, [['run-1', 'run-2', 'run-3', 'run-4']]);
  assert.deepEqual(shown().slice(0, 4), [
    'receipts · governance.read_message', 'receipts · governance.read_range', 'receipts · governance.read_messages', 'receipts · +3',
  ]);
  assert.doesNotMatch(shown().slice(4).join(), /receipts/);
  document.querySelector('#events-tree [data-node-id="g/run-1"] .tf-tree__label').click();
  await settle();
  assert.match(document.querySelector('.ev-tree-question > .ev-tree-detail').textContent, /receipts · governance\.read_message ·/);
  EventsScreen.unmount();

  // The list itself never depends on that answer.
  refused = true;
  await open();
  assert.equal(shown().length, 6);
  assert.doesNotMatch(shown().join(), /receipts/);
  EventsScreen.unmount();

  // Core is not even asked for one who may not read the catalogue.
  me = { orgId: 'org', orgPermissions: ['events.read_all', 'compliance.jobs.read'] };
  labels.length = 0;
  await open();
  assert.deepEqual([labels, shown().length], [[], 6]);
  EventsScreen.unmount();
  Object.assign(ApiBinary, { one: before, action });
});

test('a name opens a branch and shows its details, and closes the branch only when it is chosen again', async () => {
  people = { u1: 'Anna' };
  const before = ApiBinary.one;
  const event = (seq, kind, payload, callId) => ({
    ...group('u1', seq).anchor, seq, kind, callId, nodeId: callId && 'm1', payloadJson: JSON.stringify({ kind, ...payload }),
  });
  ApiBinary.one = async (kind, request) => {
    if (kind === 'eventsRunRequest') {
      return { runId: request.runId, nextAfterSeq: null, events: [
        event(1, 'request_started'), event(2, 'step_start', { step: 'agent' }, 'a'), event(3, 'tool_call', { name: 'search', parent_call_id: 'a' }, 'b'),
        event(4, 'tool_result', { ok: true }, 'b'), event(5, 'step_end', { step: 'agent', status: 'ok' }, 'a'),
      ] };
    }
    return before(kind, request);
  };
  document.body.innerHTML = EventsScreen.render();
  await EventsScreen.mount();
  const node = (id) => document.querySelector(`#events-tree [data-node-id="${id}"]`);
  const row = (id) => node(id).firstElementChild;
  const open = (id) => node(id).getAttribute('aria-expanded') === 'true';
  const name = async (id) => { row(id).querySelector('.tf-tree__label').click(); await settle(); };
  const arrow = async (id) => { row(id).querySelector('.tf-tree__caret').dispatchEvent(new Event('click', { bubbles: true })); await settle(); };
  const key = async (id, pressed) => {
    row(id).focus();
    row(id).dispatchEvent(new KeyboardEvent('keydown', { key: pressed, bubbles: true }));
    await settle();
  };
  const path = document.getElementById('events-path-names');
  const inspector = document.getElementById('events-inspector');
  const [chat, question, agent] = ['g/run-u1', 'q/run-u1', 'run-u1#2'];

  assert.equal(path.textContent, 'events.tree_hint');
  await arrow(chat);
  assert.deepEqual([open(chat), open(question), path.textContent, inspector.hidden], [true, true, 'events.tree_hint_open', true]);
  await arrow(chat);
  assert.deepEqual([open(chat), path.textContent], [false, 'events.tree_hint']);
  await key(chat, 'ArrowRight');
  assert.deepEqual([open(chat), path.textContent], [true, 'events.tree_hint_open']);

  if (!open(agent)) await arrow(agent);
  for (const choose of [name, (id) => key(id, 'Enter')]) {
    await choose(agent);
    assert.deepEqual([open(agent), inspector.hidden, node(agent).getAttribute('aria-selected')], [true, false, 'true']);
    await choose(agent);
    assert.deepEqual([open(agent), inspector.hidden], [false, false]);
    await choose(agent);
    assert.ok(open(agent));
    inspector.querySelector('[data-close]').click();
    assert.deepEqual([open(agent), path.textContent], [true, 'events.tree_hint_open']);
  }

  // The path chose this row, so its name is chosen here for the first time.
  await name(agent);
  path.querySelector(`[data-to="${question}"]`).click();
  await name(question);
  assert.ok(open(question));
  await key(question, 'ArrowLeft');
  assert.ok(!open(question));
  EventsScreen.unmount();
  ApiBinary.one = before;
});

// One conversation whose second question was asked again.
function askedAgain() {
  people = { u1: 'Anna' };
  const before = ApiBinary.one;
  const chat = group('u1', 1);
  const run = (id, repeat, fields) => ({
    anchor: { ...chat.anchor, runId: id, seq: 1 }, firstMs: repeat, lastMs: repeat, steps: 1, failed: false, cancelled: false, finished: true, hits: 1, repeat, ...fields,
  });
  const read = [];
  ApiBinary.one = async (kind, request) => {
    if (kind === 'eventsRunRequest') {
      read.push(request.runId);
      return { runId: request.runId, nextAfterSeq: null, events: [{ ...chat.anchor, runId: request.runId, seq: 1 }] };
    }
    if (kind !== 'eventsTreeRequest') return before(kind, request);
    if (!request.parentRunId) return { groups: [{ ...chat, questions: 2, total: 2, finished: 2 }], nextCursor: null };
    return { nextCursor: null, groups: [
      { ...chat, position: 1, executions: [] },
      { ...chat, anchor: { ...chat.anchor, runId: 'run-2' }, position: 2, steps: 2, executions: [run('run-2', 0, { failed: true, finished: false }), run('run-3', 1)] },
    ] };
  };
  return { read, restore: () => { ApiBinary.one = before; } };
}

test('a question asked again holds its executions, each with its own steps, and a link opens the one it names', async () => {
  const { read, restore } = askedAgain();
  const shown = () => [...document.querySelectorAll('#events-tree .tf-tree__label')].map((label) => label.firstChild.textContent.trim());
  const status = (id) => document.querySelector(`#events-tree [data-node-id="${id}"] > .tf-tree__row .ev-tree-status`).textContent;

  document.body.innerHTML = EventsScreen.render({ run: 'run-3' });
  await EventsScreen.mount();
  await settle();
  assert.deepEqual(read, ['run-3']);
  assert.equal(document.querySelector('#events-tree [aria-selected="true"]').dataset.nodeId, 'e/run-3');
  assert.deepEqual([shown().filter((label) => label === 'events.tree_question').length, shown().filter((label) => /tree_(first|repeat)/.test(label))],
    [2, ['events.tree_first', 'events.tree_repeat']]);
  assert.deepEqual([status('e/run-2'), status('e/run-3')], ['Events.status_failed', 'Events.status_completed']);
  assert.deepEqual([...document.querySelectorAll('#events-path-names tf-button')].map((part) => part.dataset.to), ['g/run-u1', 'q/run-2', 'e/run-3']);

  // Every name is 80 wide and its divider 10; the button of the rest is 30.
  const boxes = Element.prototype.getBoundingClientRect;
  let room;
  Element.prototype.getBoundingClientRect = function box() {
    const names = [...document.querySelectorAll('#events-path li')];
    const part = this.closest?.('#events-path li');
    if (this.id === 'events-path') return { left: 0, right: room, width: room };
    if (!part) return boxes.call(this);
    const left = 30 + names.indexOf(part) * 90;
    return { left: this === part ? left : left + 10, right: left + 90 };
  };
  const named = () => [...document.querySelectorAll('#events-path-names li:not([hidden]) [data-to]')].map((part) => part.dataset.to);
  const choose = (id) => document.querySelector(`#events-tree [data-node-id="${id}"] .tf-tree__label`).click();
  const fit = (width) => {
    room = width;
    choose('g/run-u1');
    choose('e/run-3');
    return [named(), document.getElementById('events-path-more').hidden];
  };
  try {
    assert.deepEqual(fit(260), [['g/run-u1', 'q/run-2', 'e/run-3'], true]);
    assert.deepEqual(fit(259), [['q/run-2', 'e/run-3'], false], 'a name that does not fit whole is not shown in part');
    assert.deepEqual(fit(50), [['e/run-3'], false], 'the chosen row is named at every width');
    const menu = document.getElementById('events-path-menu');
    document.querySelector('#events-path-more button').click();
    assert.deepEqual([...menu.querySelectorAll('tf-menu-item')].map((item) => item.getAttribute('label')), ['events.tree_chat', 'events.tree_question']);
    const question = menu.querySelectorAll('.tf-menu-item')[1];
    question.focus();
    question.click();
    assert.equal(document.querySelector('#events-tree [aria-selected="true"]').dataset.nodeId, 'q/run-2');
    assert.equal(document.activeElement.closest('[data-to]')?.dataset.to, 'q/run-2');
    assert.ok(!menu.hasAttribute('open'));
  } finally {
    Element.prototype.getBoundingClientRect = boxes;
  }

  choose('e/run-2');
  await settle();
  assert.deepEqual(read, ['run-3', 'run-2']);
  EventsScreen.unmount();
  restore();
});

test('a short window folds the header under Filters, says what it hides and keeps the field being typed in', async () => {
  const { innerWidth: width, innerHeight: height } = window;
  const turn = (size) => window.happyDOM.setViewport(size);
  turn({ width: 1024, height: 768 });
  document.body.innerHTML = EventsScreen.render({ run: 'run-u1' });
  await EventsScreen.mount();
  await settle();
  const filters = document.getElementById('events-filters');
  const label = () => filters.getAttribute('label');
  const open = () => [filters.querySelector('button').getAttribute('aria-expanded'), document.querySelector('.ev-shell').classList.contains('is-filtering')];
  assert.equal(label(), 'events.tree_filters', 'the chip of the link stands beside it');
  turn({ width: 1024, height: 400 });
  assert.deepEqual([label(), ...open()], ['events.tree_filtered', 'false', false]);
  turn({ width: 1024, height: 768 });
  document.querySelector('#events-search input').focus();
  turn({ width: 1024, height: 400 });
  assert.deepEqual(open(), ['true', true]);
  filters.click();
  assert.deepEqual(open(), ['false', false]);
  EventsScreen.unmount();
  turn({ width, height });
});

test('a small window opens the details only when asked, leads back to the chosen row and keeps it whole', async () => {
  const { innerWidth: width, innerHeight: height, ResizeObserver: Observer } = window;
  const { scrollIntoView } = Element.prototype;
  const { restore } = askedAgain();
  let resized;
  globalThis.ResizeObserver = class { constructor(run) { resized = run; } observe() {} disconnect() {} };
  const seen = [];
  Element.prototype.scrollIntoView = function see({ block }) { seen.push([this.parentElement.dataset.nodeId, block]); };
  window.happyDOM.setViewport({ width: 360, height: 480 });
  try {
    document.body.innerHTML = EventsScreen.render({ run: 'run-3' });
    await EventsScreen.mount();
    await settle();
    const body = document.getElementById('events-body');
    const fold = () => document.querySelector('#events-inspector [data-fold]');
    const state = () => [body.classList.contains('is-folded'), fold().getAttribute('label'), fold().querySelector('button').getAttribute('aria-expanded')];
    assert.deepEqual(state(), [true, 'events.tree_unfold', 'false']);
    fold().querySelector('button').click();
    assert.deepEqual(state(), [false, 'events.tree_fold', 'true']);
    fold().querySelector('button').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    assert.deepEqual(state(), [true, 'events.tree_unfold', 'false']);
    assert.equal(document.activeElement.parentElement.dataset.nodeId, 'e/run-3');

    const ledger = document.getElementById('events-ledger');
    const row = document.activeElement;
    let place = { top: 60, bottom: 120 };
    row.getBoundingClientRect = () => place;
    ledger.getBoundingClientRect = () => ({ top: 0, bottom: 200 });
    Object.defineProperty(row, 'offsetHeight', { value: 60 });
    const list = (size) => { Object.defineProperty(ledger, 'clientHeight', { value: size, configurable: true }); seen.length = 0; resized(); return [...seen]; };
    assert.deepEqual([list(200), list(60)], [[['e/run-3', 'nearest']], [['e/run-3', 'start']]], 'a row higher than the list shows its beginning');
    place = { top: -90, bottom: -30 };
    ledger.dispatchEvent(new Event('scroll'));
    assert.deepEqual(list(100), [], 'a row the reader scrolled away from is not fetched');
    EventsScreen.unmount();
  } finally {
    globalThis.ResizeObserver = Observer;
    Element.prototype.scrollIntoView = scrollIntoView;
    window.happyDOM.setViewport({ width, height });
    restore();
  }
});
