// ===== File: modules/chat-drafts.test.js - an unsent message stays with its conversation and its account =====

import './tentabus/_test-setup.js';
import { after, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.CSS ??= window.CSS;
globalThis.Document ??= window.Document;
for (const name of ['textarea', 'chip', 'file-input', 'button', 'tooltip', 'menu']) {
  await import(`/js/components/tf-${name}.js`);
}
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { historyKey } = await import('/js/lib/chat-history.js');
const { addFile, draftOf, dropDrafts } = await import('/js/lib/chat-drafts.js');
const { dismissToast } = await import('/js/utils.js');
const { default: chat } = await import('/js/modules/chat.js');

const account = (byte) => ({ userId: new Uint8Array(16).fill(byte), orgId: 'org', username: 'user', orgPermissions: [] });
let me;
let sent;
ApiBinary.one = async (kind) => (kind === 'authMeRequest' ? me : {});
ApiBinary.list = async () => [{ id: 'flow', isDefault: true }];
ApiBinary.isConnected = () => true;
ApiBinary.subscribe = async (kind, payload) => {
  if (kind === 'chatStreamRequest') sent.push(payload);
  return () => {};
};

const host = document.createElement('div');
document.body.append(host);

async function openScreen() {
  host.innerHTML = chat.render();
  await chat.mount();
}

// A file whose bytes arrive when the test says so.
function slowFile(name) {
  let arrive;
  const bytes = new Promise((resolve) => { arrive = () => resolve(new TextEncoder().encode(name).buffer); });
  return { file: { name, size: 10, arrayBuffer: () => bytes }, arrive };
}
const file = (name) => new File([`text of ${name}`], name);

const settled = () => new Promise((resolve) => { setTimeout(resolve, 5); });
const find = (selector) => host.querySelector(selector);
const pick = (...files) => find('#chat-attach').dispatchEvent(new CustomEvent('change', { detail: { files } }));
const active = () => find('.conv-item.active').dataset.convId;

function write(text) {
  const field = find('#chat-input textarea');
  field.value = text;
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
}

async function click(selector) {
  find(selector).click();
  await settled();
}

function composer() {
  const names = [...host.querySelectorAll('#chat-attachments tf-chip')].map((chip) => chip.textContent.replace('×', ''));
  return [find('#chat-input').value, ...names];
}

// A message left on screen would keep the process waiting for its time to pass.
after(() => {
  for (const { textContent, className } of document.querySelectorAll('.toast')) dismissToast(textContent, className.replace('toast toast-', ''));
});

beforeEach(async () => {
  await chat.unmount();
  dropDrafts();
  me = account(1);
  sent = [];
  localStorage.setItem(historyKey(me), JSON.stringify([
    { id: 'old', title: 'old', updatedAt: 1, mode: 'text', messages: [{ id: 1, role: 'user', text: 'hello', ts: 1 }] },
  ]));
  await openScreen();
});

test('text and files wait in the conversation they were meant for', async () => {
  await click('#chat-new');
  const first = active();
  const late = slowFile('late.txt');
  write('secret plan');
  pick(file('a.txt'), late.file);

  await click('[data-conv-id="old"]');
  assert.deepEqual(composer(), ['']);
  late.arrive();
  await settled();
  assert.deepEqual(composer(), ['']);

  await click('#chat-new');
  assert.notEqual(active(), first);
  assert.deepEqual(composer(), ['']);

  await click(`[data-conv-id="${first}"]`);
  assert.deepEqual(composer(), ['secret plan', 'a.txt', 'late.txt']);

  await chat.unmount();
  await openScreen();
  await click(`[data-conv-id="${first}"]`);
  assert.deepEqual(composer(), ['secret plan', 'a.txt', 'late.txt']);
  assert.ok(!localStorage.getItem(historyKey(me)).includes('secret plan'));

  await click('#chat-send');
  assert.deepEqual(composer(), ['']);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].sessionId, first);
  assert.deepEqual(sent[0].attachments.map((sentFile) => sentFile.name), ['a.txt', 'late.txt']);
});

test('two quick choices share the limit, a file can be taken out, and none is left behind by sending early', async () => {
  const late = slowFile('late.txt');
  write('question');
  pick(late.file, file('2'), file('3'));
  pick(file('4'), file('5'), file('6'));
  await settled();
  assert.deepEqual(composer(), ['question', 'late.txt', '2', '3', '4', '5']);

  await click('#chat-send');
  assert.equal(sent.length, 0);
  assert.equal(composer()[0], 'question');

  await click('#chat-attachments [data-file="1"] .tf-chip__remove');
  assert.deepEqual(composer(), ['question', 'late.txt', '3', '4', '5']);
});

test('the end of a session takes the unsent messages with it, also those left on another screen', async () => {
  const late = slowFile('late.txt');
  write('secret plan');
  pick(file('a.txt'), late.file);
  await settled();
  await chat.unmount();
  ApiBinary.clearSession();
  late.arrive();
  await openScreen();
  assert.deepEqual(composer(), ['']);

  write('secret plan');
  pick(file('a.txt'));
  await settled();
  ApiBinary.clearSession();
  assert.deepEqual(composer(), ['']);
  me = account(2);
  await openScreen();
  assert.deepEqual(composer(), ['']);
});

test('a file in another encoding is told from one that is no text', async () => {
  const reason = (...bytes) => addFile(draftOf('c'), new File([Uint8Array.from(bytes)], 'f'));
  assert.equal(await reason(0xbf, 0xf3, 0xb3, 0x77), 'encoding');
  assert.equal(await reason(0xff, 0xfe, 0x61, 0x00), 'encoding');
  assert.equal(await reason(0x50, 0x4b, 0x03, 0x04, 0x14, 0x00), 'binary');
  assert.equal(await reason(...new TextEncoder().encode('%PDF-1.7')), 'binary');
  assert.equal(await reason(0xef, 0xbb, 0xbf, 0x20), 'empty');
  assert.equal(await reason(0xef, 0xbb, 0xbf, 0x61), undefined);
  assert.deepEqual(draftOf('c').files.map((kept) => kept.content), ['\uFEFFa']);
});
