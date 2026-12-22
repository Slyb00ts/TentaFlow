// ===== File: modules/chat-repeat.test.js - a question keeps one answer, the one the server has =====

import './tentabus/_test-setup.js';
import { after, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.CSS ??= window.CSS;
globalThis.Document ??= window.Document;
for (const name of ['alert', 'textarea', 'chip', 'file-input', 'button', 'tooltip', 'menu']) {
  await import(`/js/components/tf-${name}.js`);
}
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { historyKey } = await import('/js/lib/chat-history.js');
const { default: chat } = await import('/js/modules/chat.js');

const account = (byte) => ({ userId: new Uint8Array(16).fill(byte), orgId: 'org', username: 'user', orgPermissions: [] });
let me;
let sent;
let answer;
let lifecycle;
// What the browser asked about the executions of a question, and what the server says of them:
// a status by the id of the execution, or null while nobody answers.
let asked;
let server;
ApiBinary.one = async (kind) => (kind === 'authMeRequest' ? me : {});
ApiBinary.list = async () => [{ id: 'flow', isDefault: true }];
ApiBinary.isConnected = () => true;
// There is no server here, and the real transport would report that as a lost connection.
ApiBinary.onLifecycle = (listener) => {
  lifecycle = listener;
  return () => {};
};
ApiBinary.subscribe = async (kind, payload, handlers) => {
  if (kind === 'chatStreamRequest') {
    sent.push(payload);
    answer = handlers;
  }
  return () => {};
};
ApiBinary.action = async (kind, payload) => {
  assert.equal(kind, 'chatTurnsRequest');
  asked.push(payload);
  const known = await server;
  if (!known) throw new Error('nobody answers');
  return { turns: payload.turnIds.map((turnId) => ({ turnId, ...known(turnId) })) };
};

const host = document.createElement('div');
document.body.append(host);

const chunk = (fields) => answer.onChunk({ _variant: 'ChatStreamChunkBody', delta: '', ...fields });
const end = (stored = true) => answer.onEnd({ _variant: 'ChatStreamEndBody', text: null, documents: [], stored });
const stored = (who = me) => JSON.parse(localStorage.getItem(historyKey(who)))[0].messages;
const last = (who) => stored(who).at(-1);

// The answer that stands for a question, whichever execution of it is asked about.
const stands = (turnId, text) => () => ({ state: 'Answered', answer: { turnId, stored: true, text, documents: [] } });
const state = (name) => () => ({ state: name, answer: null });

// The screen reads its flows and draws the list in its own time, so what is waited for is the
// thing itself and never a number of milliseconds.
async function until(ready) {
  for (let i = 0; i < 1000; i += 1) {
    if (ready()) return;
    await new Promise((resolve) => { setTimeout(resolve, 5); });
  }
  assert.fail(`never came: ${ready}`);
}
const find = (selector) => host.querySelector(selector);
const settled = () => until(() => !last().check && !last().streaming);

async function press(action) {
  const before = sent.length;
  await until(() => {
    find(`[data-act="${action}"]`)?.click();
    return sent.length > before;
  });
}
const stop = () => find('#chat-send').click();

async function write(text) {
  const field = find('#chat-input textarea');
  field.value = text;
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
  find('#chat-send').click();
}

async function open(answered) {
  await chat.unmount();
  sent = [];
  asked = [];
  localStorage.setItem(historyKey(me), JSON.stringify([{ id: 'conv', title: 'conv', updatedAt: 1, mode: 'text', messages: [
    { id: 1, role: 'user', text: 'whose address', ts: 1, attachments: [{ name: 'letter.txt', content: 'a letter' }] },
    { id: 2, role: 'assistant', ts: 2, ...answered },
  ] }]));
  host.innerHTML = chat.render();
  await chat.mount();
  await until(() => find('.chat-msg.ai'));
}

const good = { text: 'good answer', turnId: 'turn-1', runId: 'run-1' };

beforeEach(async () => {
  me = account(1);
  server = stands('turn-1', 'good answer');
  await open(good);
});
after(() => chat.unmount());

test('a repeat names the execution it repeats and puts its answer in the place of the old one', async () => {
  await press('regenerate');
  const { turnId } = sent[0];
  assert.match(turnId, /^[0-9a-f-]{36}$/);
  assert.equal(sent[0].repeatOf, 'turn-1');
  assert.equal(sent[0].userMessage, 'whose address');
  assert.deepEqual(sent[0].attachments.map(({ name }) => name), ['letter.txt']);
  assert.match(host.textContent, /good answer/);

  chunk({ runId: 'run-2' });
  chunk({ delta: 'fresh answer' });
  end();
  const [, kept, ...more] = stored();
  assert.deepEqual([kept.text, kept.turnId, kept.runId, more], ['fresh answer', turnId, 'run-2', []]);
  assert.ok(!localStorage.getItem(historyKey(me)).includes('good answer'));

  await press('regenerate');
  assert.equal(sent[1].repeatOf, turnId);
});

test('a repeat that brings no whole answer leaves the one the server has, and the question can be asked again', async () => {
  const endings = {
    fault: () => answer.onError(new Error('backend is gone')),
    empty: () => end(false),
    interrupted: () => answer.onEnd({ _variant: 'StreamBody.Closed' }),
    stopped: stop,
    reloaded: async () => {
      window.dispatchEvent(new window.Event('pagehide'));
      await open(last());
    },
  };
  for (const [name, finish] of Object.entries(endings)) {
    await open(good);
    await press('regenerate');
    chunk({ runId: 'run-2' });
    if (name !== 'empty') chunk({ delta: 'half of an' });
    await finish();
    await settled();
    assert.equal(last().text, 'good answer', name);
    await until(() => !host.textContent.includes('half of an'));
    assert.equal(host.querySelectorAll('.chat-msg tf-alert').length, 1, name);
    await press('regenerate');
    assert.equal(sent.at(-1).repeatOf, 'turn-1', name);
  }
});

test('an answer stored before the stop or the lost connection is shown whole', async () => {
  const cuts = {
    stopped: stop,
    lost: () => {
      lifecycle({ type: 'disconnected' });
      assert.equal(asked.length, 0);
      lifecycle({ type: 'open' });
    },
  };
  for (const [name, finish] of Object.entries(cuts)) {
    await open({ text: '', failed: { kind: 'interrupted' } });
    await write('and the date?');
    await until(() => sent.length === 1);
    const { turnId } = sent[0];
    server = stands(turnId, 'the whole answer');
    chunk({ delta: 'the wh' });
    finish();
    await until(() => last().text === 'the whole answer');
    assert.deepEqual(asked.at(-1), { sessionId: 'conv', turnIds: [turnId], stop: true, texts: true }, name);
    assert.deepEqual([last().turnId, last().failed, last().stopped, last().unsaved], [turnId, undefined, undefined, undefined], name);
    await until(() => find('[data-act="regenerate"]'));
  }
});

test('what is offered fits what the server knows of the question', async () => {
  // It knows the question and has no answer to it.
  server = state('Unanswered');
  await open({ text: 'first half', turnId: 'turn-1', failed: { kind: 'interrupted' }, check: 'asking' });
  await settled();
  assert.equal(last().unsaved, true);
  await press('resume');
  assert.equal(sent[0].repeatOf, 'turn-1');
  const { turnId } = sent[0];
  chunk({ delta: 'newer half' });
  stop();
  await settled();
  assert.deepEqual([last().text, last().turnId, last().unsaved], ['newer half', turnId, true]);
  await press('regenerate');
  assert.equal(sent[1].repeatOf, turnId);

  // The question never got there, so it is still asked for the first time.
  server = state('Unknown');
  await open({ text: '', turnId: 'turn-1', failed: { kind: 'interrupted' }, check: 'asking' });
  await press('resend');
  assert.deepEqual([sent[0].turnId, sent[0].repeatOf, stored().length], ['turn-1', null, 2]);

  // It will not execute the question again.
  server = stands('turn-1', 'good answer');
  await open(good);
  await press('regenerate');
  server = state('Unknown');
  answer.onError(new Error('chat repeat refused (unavailable)'));
  await settled();
  assert.equal(last().text, 'good answer');
  await press('anew');
  assert.deepEqual([sent[1].repeatOf, sent[1].userMessage, stored().length], [null, 'whose address', 4]);
  assert.deepEqual(sent[1].attachments, sent[0].attachments);

  // An answer from before executions had names is not taken for one of them.
  await open({ text: 'good answer' });
  assert.equal(find('[data-act="regenerate"]'), null);
  await press('anew');
  assert.deepEqual([sent[0].repeatOf, stored().length], [null, 4]);
});

test('an answer the conversation does not hold says so, and one that cannot be checked is not guessed at', async () => {
  await press('regenerate');
  const { turnId } = sent[0];
  server = null;
  chunk({ delta: 'fresh answer' });
  end(false);
  await until(() => last().check === 'failed');
  await until(() => find('[data-act="check"]'));
  assert.equal(find('[data-act="regenerate"]'), null);

  // A flow that stores no conversation.
  server = () => ({ state: 'Answered', answer: { turnId, stored: false, text: null, documents: [] } });
  find('[data-act="check"]').click();
  await settled();
  assert.deepEqual([last().text, last().turnId, last().unsaved, last().previous], ['fresh answer', turnId, true, undefined]);
  await until(() => find('.chat-msg tf-alert') && find('[data-act="regenerate"]'));
});

test('an answer from a document that may no longer be read leaves the screen and the browser until it may', async () => {
  const kept = { turnId: 'turn-1', runId: 'run-1', stored: true, text: null, documents: [] };
  server = () => ({ state: 'Withheld', answer: kept });
  await open(good);
  await until(() => last().withheld);
  assert.ok(!localStorage.getItem(historyKey(me)).includes('good answer'));
  await until(() => !host.textContent.includes('good answer'));

  // A repeat that fails does not bring it back either.
  await press('regenerate');
  answer.onError(new Error('backend is gone'));
  await settled();
  assert.deepEqual([last().text, last().withheld, last().turnId], ['', true, 'turn-1']);

  server = stands('turn-1', 'good answer');
  await open(last());
  await until(() => last().text === 'good answer');
  assert.equal(last().withheld, undefined);
});

test('a question sent right after a stop waits for the word on the answer before it', async () => {
  let tell;
  const cutShort = async () => {
    await open(good);
    await press('regenerate');
    chunk({ delta: 'half' });
    server = new Promise((resolve) => { tell = resolve; });
    stop();
    await until(() => asked.at(-1).stop);
  };

  await cutShort();
  await write('and the date?');
  await write('and the hour?');
  assert.equal(sent.length, 1);
  tell(stands(sent[0].turnId, 'the whole answer'));
  await until(() => sent.length === 2);
  assert.deepEqual([sent[1].userMessage, sent[1].repeatOf], ['and the hour?', null]);
  assert.deepEqual(stored().map(({ text }) => text), ['whose address', 'the whole answer', 'and the hour?', '']);

  // The reader has gone to another conversation: neither is anything sent there, nor is it lost.
  await cutShort();
  await write('and the date?');
  find('#chat-new').click();
  tell(stands('turn-1', 'good answer'));
  await until(() => !stored().some(({ check }) => check) && stored().some(({ repeat }) => repeat));
  assert.equal(sent.length, 1);
  find('[data-conv-id="conv"]').click();
  assert.equal(find('#chat-input').value, 'and the date?');
});

test('tool calls written as text stand apart from the answer, whole, and never pass for one', async () => {
  const call = '<tool_call> {"agent_name": "general", "task": {"description": "<img src=x>"}}</tool_call>';
  const fold = () => find('.chat-msg.ai tf-disclosure');
  const shown = () => find('.chat-msg.ai .chat-msg__txt').textContent;
  const copied = [];
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (text) => { copied.push(text); } } });

  me.orgPermissions = ['events.read'];
  await write('and the date?');
  await until(() => sent.length === 1);
  const tail = () => [...host.querySelectorAll('.chat-msg.ai')].at(-1);
  chunk({ delta: `${call}\n${call}` });
  assert.equal(tail().querySelector('tf-disclosure').getAttribute('label'), 'Zapis narzędzi w treści odpowiedzi · 1', 'the line still being written is not taken for a whole one');
  chunk({ delta: '\nIt is the 5th.' });
  const summary = tail().querySelector('tf-disclosure summary');
  assert.equal(summary.textContent, 'Zapis narzędzi w treści odpowiedzi · 2');
  summary.focus();
  tail().querySelector('tf-disclosure').open = true;
  chunk({ delta: ' Of May.' });
  assert.equal(document.activeElement, tail().querySelector('tf-disclosure summary'), 'the keyboard stays on the fold while the answer grows');
  server = stands(sent[0].turnId, `${call}\n${call}\nIt is the 5th. Of May.`);
  end();
  await settled();
  assert.deepEqual([tail().querySelector('tf-disclosure').open, tail().querySelector('pre').textContent, tail().querySelector('img')], [true, `${call}\n${call}`, null]);
  assert.equal(tail().querySelector('.chat-msg__txt').textContent, 'It is the 5th. Of May.');
  assert.equal(tail().querySelector('tf-alert'), null);
  tail().querySelector('[data-act="copy"]').click();
  assert.deepEqual(copied, [`${call}\n${call}\nIt is the 5th. Of May.`]);

  // The same from the history, where the reader may open Events or not.
  const reopen = (text) => { server = stands('turn-1', text); return open({ ...good, text }); };
  for (const [rights, about] of [[['events.read'], /widać w Zdarzeniach\.$/], [[], /nie potwierdza, że cokolwiek uruchomiono\.$/]]) {
    me.orgPermissions = rights;
    await reopen(`${call}\ngood answer`);
    assert.deepEqual([fold().open, shown()], [false, 'good answer']);
    await until(() => about.test(find('.chat-msg.ai .chat-tool-text p').textContent));
  }

  // With nothing below it the notation is in sight, and said to be no answer.
  await reopen(call);
  assert.deepEqual([fold().open, fold().querySelector('pre').textContent, shown()], [true, call, '']);
  const alert = find('.chat-msg.ai tf-alert');
  assert.deepEqual([alert.getAttribute('tone'), alert.getAttribute('title')], ['warning', 'Brak właściwej odpowiedzi']);
  assert.ok(alert.querySelector('[data-act="regenerate"]'));

  // What a person wrote is theirs.
  await write(`${call}\nwhat is this?`);
  const question = () => [...host.querySelectorAll('.chat-msg.user')].at(-1);
  await until(() => question().textContent.includes(call));
  assert.equal(question().querySelector('tf-disclosure'), null);
});

test('word about an answer that comes after the account changed reaches nobody else', async () => {
  let tell;
  await press('regenerate');
  chunk({ delta: 'half' });
  server = new Promise((resolve) => { tell = resolve; });
  stop();
  await until(() => asked.at(-1).stop);
  const { turnId } = sent[0];

  const first = me;
  me = account(2);
  lifecycle({ type: 'disconnected' });
  lifecycle({ type: 'open' });
  await until(() => !find('.chat-msg'));
  tell(stands(turnId, 'the whole answer'));
  await new Promise((resolve) => { setTimeout(resolve, 20); });
  assert.equal(localStorage.getItem(historyKey(me)), null);
  assert.ok(!host.textContent.includes('answer'));
  assert.equal(last(first).check, 'asking');

  // Whoever asked the question finds out once they are back.
  me = first;
  lifecycle({ type: 'disconnected' });
  lifecycle({ type: 'open' });
  await until(() => last().text === 'the whole answer');
});
