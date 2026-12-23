// =============================================================================
// File: modules/chat.test.js
// Description: The Chat screen with a model that cannot use tools: the answer
// arrives as usual and the reader is told, in plain Polish, that no tool was
// used. Runs the real screen against the messages the server sends.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
// happy-dom has no canvas backend; the list only needs a width per character.
window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: (text) => ({ width: String(text).length * 7 }) });

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
await import('/js/components/tf-textarea.js');
await import('/js/components/tf-button.js');
const { default: Screen } = await import('./chat.js');

const settle = () => new Promise((r) => setTimeout(r, 25));
const real = { one: ApiBinary.one, list: ApiBinary.list, action: ApiBinary.action, subscribe: ApiBinary.subscribe, isConnected: ApiBinary.isConnected };
const TITLE = 'Ten model odpowiada bez narzędzi';

async function open() {
  const streams = {};
  localStorage.clear();
  ApiBinary.isConnected = () => true;
  ApiBinary.one = async (kind) => (kind === 'authMeRequest'
    ? { userId: new Uint8Array(16).fill(1), orgId: 'org', username: 'anna', orgPermissions: [] } : {});
  // What the server knows of an answer: it stored the one this screen received.
  ApiBinary.action = async (_kind, { turnIds }) => ({
    turns: turnIds.map((turnId) => ({ turnId, state: 'Answered', answer: { turnId, stored: true, documents: [] } })),
  });
  ApiBinary.list = async () => [{ id: '00000000-0000-4000-8000-000000000010', isDefault: true }];
  ApiBinary.subscribe = async (kind, _payload, handlers) => {
    streams[kind] = handlers;
    return () => {};
  };
  document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
  await Screen.mount();
  await settle();
  return streams;
}

async function ask(streams, text, answer, { withoutTools }) {
  document.getElementById('chat-input').value = text;
  document.getElementById('chat-send').click();
  await settle();
  const events = streams.agentRunEventsSubscribeRequest;
  events.onChunk({ _variant: 'AgentsBody.RunEvent', kind: 'iteration_started', n: 1, max: 8 });
  if (withoutTools) events.onChunk({ _variant: 'AgentsBody.RunEvent', kind: 'tools_unavailable', nodeId: 'chat' });
  streams.chatStreamRequest.onChunk({ _variant: 'ChatStreamChunkBody', delta: answer });
  streams.chatStreamRequest.onEnd({ _variant: 'ChatStreamEndBody', text: answer, documents: [], stored: true });
  await settle();
}

const answers = () => [...document.querySelectorAll('.chat-msg.ai')];
const note = (answer) => answer.querySelector('.chat-msg__note');

afterEach(() => {
  Screen.unmount();
  document.body.innerHTML = '';
  Object.assign(ApiBinary, real);
});

test('an answer given without tools says so once in full and then briefly', async () => {
  const streams = await open();
  await ask(streams, 'Co widać na zdjęciu?', 'Czerwony samochód.', { withoutTools: true });
  await ask(streams, 'A w tle?', 'Budynek.', { withoutTools: true });

  const [first, second] = answers();
  assert.match(first.textContent, /Czerwony samochód\./);
  assert.equal(first.querySelector('.chat-msg__error'), null);
  assert.equal(note(first).querySelector('tf-alert').getAttribute('title'), TITLE);
  assert.equal(note(second).textContent.trim(), 'bez narzędzi');
  assert.equal(note(second).querySelector('tf-alert'), null);
});

test('an answer of a model that can use tools carries no note', async () => {
  const streams = await open();
  await ask(streams, 'Która godzina?', 'Dwunasta.', { withoutTools: false });
  assert.match(answers()[0].textContent, /Dwunasta\./);
  assert.equal(note(answers()[0]), null);
});

test('the note belongs to its answer: it goes when the question is asked again and returns with the old answer', async () => {
  const streams = await open();
  await ask(streams, 'Co widać na zdjęciu?', 'Czerwony samochód.', { withoutTools: true });
  const again = async (finish) => {
    document.querySelector('[data-act="regenerate"]').click();
    await settle();
    streams.chatStreamRequest.onChunk({ _variant: 'ChatStreamChunkBody', delta: 'Biały' });
    await settle();
    assert.equal(note(answers()[0]), null);
    finish();
    await settle();
  };

  ApiBinary.action = async (_kind, { turnIds }) => ({ turns: turnIds.map((turnId) => ({ turnId, state: 'Unanswered', answer: null })) });
  await again(() => streams.chatStreamRequest.onError(new Error('backend is gone')));
  assert.match(answers()[0].textContent, /Czerwony samochód\./);
  assert.equal(note(answers()[0]).querySelector('tf-alert').getAttribute('title'), TITLE);

  await again(() => {
    streams.chatStreamRequest.onChunk({ _variant: 'ChatStreamChunkBody', delta: ' autobus.' });
    streams.chatStreamRequest.onEnd({ _variant: 'ChatStreamEndBody', text: 'Biały autobus.', documents: [], stored: true });
  });
  assert.match(answers()[0].textContent, /Biały autobus\./);
  assert.equal(note(answers()[0]), null);
});
