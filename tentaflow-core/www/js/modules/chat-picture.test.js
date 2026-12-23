// ===== File: modules/chat-picture.test.js - a picture goes to a model with one question, and the screen says so =====

import { window } from './tentabus/_test-setup.js';
import { after, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.CSS ??= window.CSS;
globalThis.Document ??= window.Document;
globalThis.Image = class {
  set src(_url) { [this.naturalWidth, this.naturalHeight] = [800, 400]; queueMicrotask(() => this.onload()); }
};
Object.assign(document.createElement('canvas').getContext('2d'), { fillRect() {}, drawImage() {} });
window.HTMLCanvasElement.prototype.toDataURL = () => 'data:image/jpeg;base64,c21hbGwgY29weQ==';
for (const name of ['alert', 'textarea', 'chip', 'file-input', 'button', 'tooltip', 'menu', 'select']) {
  await import(`/js/components/tf-${name}.js`);
}
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { historyKey } = await import('/js/lib/chat-history.js');
const { dropDrafts } = await import('/js/lib/chat-drafts.js');
const { dismissToast } = await import('/js/utils.js');
const { default: chat } = await import('/js/modules/chat.js');

const me = { userId: new Uint8Array(16).fill(1), orgId: 'org', username: 'user', orgPermissions: [] };
// What the server got, and what it says about who reads pictures.
let sent;
let readers;
let onPart;
ApiBinary.one = async (kind, request) => {
  if (kind === 'authMeRequest') return me;
  if (kind !== 'imageAppsModelsRequest') return {};
  sent.readersOf.push(request);
  return readers;
};
ApiBinary.list = async () => [{ id: 'flow', isDefault: true }];
ApiBinary.isConnected = () => true;
ApiBinary.onLifecycle = () => () => {};
ApiBinary.subscribe = async (kind, request, handlers) => {
  if (kind === 'chatStreamRequest') sent.questions.push({ request, handlers });
  return () => {};
};
ApiBinary.action = async (kind, request) => {
  if (kind === 'documentsUploadChunkRequest') {
    await onPart();
    sent.parts.push(request);
  } else if (kind === 'documentsUploadDiscardRequest') sent.discarded.push(request.uploadId);
  else if (kind === 'chatTurnsRequest') return { turns: request.turnIds.map((turnId) => ({ turnId, state: 'Unknown', answer: null })) };
  return {};
};

const host = document.createElement('div');
document.body.append(host);
const find = (selector) => host.querySelector(selector);
const settled = () => new Promise((resolve) => { setTimeout(resolve, 25); });
const pick = async (...files) => {
  find('#chat-attach').dispatchEvent(new CustomEvent('change', { detail: { files } }));
  await settled();
};
const ask = async (text) => {
  find('#chat-input').value = text;
  find('#chat-send').click();
  await settled();
};
const answer = async ({ handlers }, text) => {
  handlers.onChunk({ _variant: 'ChatStreamChunkBody', delta: text });
  handlers.onEnd({ _variant: 'ChatStreamEndBody', text: null, documents: [], stored: true });
  await settled();
};
const toasts = () => [...document.querySelectorAll('.toast')].map((toast) => toast.textContent).join(' ');
const kept = () => localStorage.getItem(historyKey(me));

const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const png = (bytes, name = 'paczka.png') => new File([new Uint8Array([...PNG, ...new Uint8Array(bytes - 8).fill(7)])], name, { type: 'image/png' });
const bytesOf = (parts) => Buffer.concat(parts.map(({ bytes }) => bytes));

function clearToasts() {
  for (const { textContent, className } of document.querySelectorAll('.toast')) dismissToast(textContent, className.replace('toast toast-', ''));
}
after(clearToasts);

beforeEach(async () => {
  await chat.unmount();
  clearToasts();
  dropDrafts();
  localStorage.clear?.();
  localStorage.setItem(historyKey(me), '[]');
  sent = { questions: [], parts: [], discarded: [], readersOf: [] };
  readers = { reads: true, models: [], refusal: null };
  onPart = async () => {};
  host.innerHTML = chat.render();
  await chat.mount();
});

test('the whole picture goes with its question, and to a model that reads it', async () => {
  readers = { reads: false, models: [{ id: 'widzi' }, { id: 'widzi-lepiej' }], refusal: null };
  const file = png(600 * 1024);
  await pick(file, new File(['opis'], 'opis.txt', { type: 'text/plain' }));
  assert.deepEqual(sent.readersOf, [{ flowId: 'flow', modelId: undefined }]);
  assert.match(find('.chat-picture').textContent, /Model rozmowy nie czyta zdjęć. Na to pytanie odpowie/);
  const select = find('.chat-picture tf-select');
  assert.equal(select.value, 'widzi');
  select.dispatchEvent(new CustomEvent('change', { detail: { value: 'widzi-lepiej' } }));

  await ask('Czy paczka jest uszkodzona?');
  const [{ request }] = sent.questions;
  assert.equal(request.modelId, 'widzi-lepiej');
  assert.equal(request.picture, sent.parts[0].uploadId);
  assert.deepEqual(request.attachments.map(({ name }) => name), ['opis.txt']);
  assert.ok(bytesOf(sent.parts).equals(Buffer.from(await file.arrayBuffer())), 'the original, not the small copy');
  assert.equal(find('#chat-attachments').innerHTML, '');
  assert.equal(find('.chat-msg.user .chat-msg__picture').getAttribute('width'), '280');
  assert.ok(kept().includes('c21hbGwgY29weQ=='), 'the conversation keeps the small copy');
});

test('a later question does not pretend that the model still sees the picture', async () => {
  await pick(png(64));
  assert.equal(find('.chat-picture span'), find('.chat-picture .tf-picture'), 'a model that reads pictures needs no word');
  await ask('Co jest na zdjęciu?');
  assert.equal(find('.chat-msg__used'), null, 'the answer is still being written');
  await answer(sent.questions[0], 'Paczka.');
  assert.match(find('.chat-msg__used').textContent, /Model nie widzi już tego zdjęcia/);

  await ask('A co jest na etykiecie?');
  assert.equal(sent.questions[1].request.picture, undefined);
  assert.equal(sent.questions[1].request.modelId, '');
  await answer(sent.questions[1], 'Nie widzę już zdjęcia.');

  find('[data-act="picture-again"]').click();
  await settled();
  assert.ok(find('#chat-attachments tf-picture'), 'one click brings it back to the message being written');
  assert.equal(sent.questions.length, 2, 'and sends nothing by itself');
  await ask('A co jest na etykiecie?');
  assert.equal(sent.questions[2].request.picture, sent.parts[1].uploadId);
  assert.notEqual(sent.parts[1].uploadId, sent.parts[0].uploadId);
});

test('an answer about a picture is written again only while the browser has the very file', async () => {
  await pick(png(64));
  await ask('Co jest na zdjęciu?');
  await answer(sent.questions[0], 'Paczka.');
  find('[data-act="regenerate"]').click();
  await settled();
  const [first, again] = sent.questions.map(({ request }) => request);
  assert.equal(again.repeatOf, first.turnId);
  assert.equal(again.picture, sent.parts[1].uploadId);
  assert.ok(sent.parts[0].bytes.every((byte, i) => byte === sent.parts[1].bytes[i]));
  await answer(sent.questions[1], 'Uszkodzona paczka.');

  // The page was loaded again: the conversation is there, the file is not.
  await chat.unmount();
  dropDrafts();
  host.innerHTML = chat.render();
  await chat.mount();
  await settled();
  assert.ok(find('.chat-msg__picture'));
  assert.equal(find('[data-act="regenerate"]'), null);
  assert.equal(find('[data-act="picture-again"]'), null);
  assert.match(find('.chat-msg__used').textContent, /dołącz plik jeszcze raz/);
});

test('when no model may read the picture, the person learns it before anything is sent', async () => {
  readers = { reads: false, models: [], refusal: 'Policy' };
  await pick(png(64));
  assert.match(find('.chat-picture [role="alert"]').textContent, /Zasady ochrony danych nie pozwalają wysyłać zdjęć/);
  await ask('Co jest na zdjęciu?');
  assert.deepEqual([sent.questions.length, sent.parts.length], [0, 0]);
  find('.tf-picture__remove').click();
  assert.equal(find('.chat-picture'), null);
  await ask('Cześć');
  assert.equal(sent.questions.length, 1);
});

test('a question stopped while its picture is sent leaves nothing on the server and can be sent again', async () => {
  let arrive;
  onPart = () => new Promise((resolve) => { arrive = resolve; });
  await pick(png(600 * 1024));
  await ask('Co jest na zdjęciu?');
  assert.match(find('.chat-status__text').textContent, /Wysyłam zdjęcie, 0%/);
  find('#chat-send').click();
  arrive();
  await settled();
  assert.equal(sent.parts.length, 1);
  assert.deepEqual(sent.discarded, [sent.parts[0].uploadId]);
  assert.equal(sent.questions.length, 0);

  onPart = async () => {};
  find('[data-act="resend"]').click();
  await settled();
  assert.equal(sent.questions[0].request.picture, sent.parts[1].uploadId);
});

test('a refusal of the server is said in plain words, and another model can be asked', async () => {
  await pick(png(64));
  await ask('Co jest na zdjęciu?');
  sent.questions[0].handlers.onError(new Error('chat picture refused (model)'));
  await settled();
  assert.match(find('.chat-msg.ai tf-alert').getAttribute('message'), /nie może teraz przeczytać zdjęcia. Nic do niego nie wysłano/);
  assert.equal(find('[data-act="resend"]'), null);
  assert.ok(find('[data-act="picture-again"]'));
});

test('one picture goes with a question, and only a real one', async () => {
  await pick(png(64, 'pierwsze.png'), png(64, 'drugie.png'));
  assert.equal(find('.tf-picture img').alt, 'pierwsze.png');
  assert.match(toasts(), /można dołączyć jedno zdjęcie/);
  await pick(new File(['<html>'], 'podstawione.png', { type: 'image/png' }));
  assert.match(toasts(), /nie da się otworzyć jako zdjęcia/);
  assert.equal(find('.tf-picture img').alt, 'pierwsze.png', 'a wrong choice does not cost the right one');
});
