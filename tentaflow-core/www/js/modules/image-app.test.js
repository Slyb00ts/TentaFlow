// ===== File: modules/image-app.test.js - making an application that answers about a picture, and using one =====

import { window } from '../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] = window[name];
globalThis.localStorage ??= { getItem: () => null, setItem: () => {}, removeItem: () => {} };
const pl = JSON.parse(readFileSync(new URL('../../i18n/pl.json', import.meta.url), 'utf8'));
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  if (String(url).startsWith('/css/')) return Promise.resolve(new Response(''));
  if (String(url).startsWith('/i18n/')) return Promise.resolve(new Response(JSON.stringify(pl)));
  return hostFetch(url, init);
};
// The harness draws nothing, so a picture is a file whose size the test gives.
let size = [800, 600];
globalThis.Image = class {
  set src(_url) { [this.naturalWidth, this.naturalHeight] = size; queueMicrotask(() => this.onload()); }
};
window.HTMLCanvasElement.prototype.getContext = () => ({ fillRect() {}, drawImage() {} });
window.HTMLCanvasElement.prototype.toDataURL = () => 'data:image/jpeg;base64,cHJldmlldw==';

const { I18n } = await import('../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { Router } = await import('../router.js');
const { default: Screen } = await import('./image-app.js');

const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const png = (bytes, name = 'paczka.png') => new File([new Uint8Array([...PNG, ...new Uint8Array(bytes - 8).fill(7)])], name);
const settle = () => new Promise((resolve) => { setTimeout(resolve, 25); });
const root = () => document.getElementById('img-root');
const byId = (id) => document.getElementById(id);

/** Opens the screen against a server that answers `answers`; `sent` is what it was asked. */
async function open(t, params, answers = {}) {
  const sent = { parts: [], discarded: [], asked: [], saved: [] };
  ApiBinary.one = async (kind, request) => {
    const answer = answers[kind];
    if (answer instanceof Error) throw answer;
    if (kind === 'imageAppsSaveRequest') sent.saved.push(request);
    return answer ?? {
      imageAppsModelsRequest: { reads: !!request?.flowId, models: request?.flowId ? [] : [{ id: 'widzi' }, { id: 'widzi-lepiej' }], refusal: null },
      imageAppsGroupsRequest: { groups: [{ id: 'g1', name: 'Magazyn' }, { id: 'g2', name: 'Obsługa klienta' }] },
      imageAppsSaveRequest: { id: 'a1' },
      imageAppsGetRequest: { name: 'Ocena paczki', description: 'Czy przyjąć zwrot', setup: null },
    }[kind] ?? {};
  };
  ApiBinary.action = async (kind, request) => {
    if (kind === 'documentsUploadChunkRequest') {
      await answers.part?.(request);
      sent.parts.push(request);
    } else if (kind === 'documentsUploadDiscardRequest') sent.discarded.push(request.uploadId);
    return {};
  };
  ApiBinary.subscribe = async (_kind, request, handlers) => {
    sent.asked.push({ request, handlers });
    return () => {};
  };
  document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
  await Screen.mount(params);
  await settle();
  t.after(() => { Screen.unmount(); document.querySelectorAll('tf-window').forEach((win) => win.remove()); });
  return sent;
}

async function pick(file) {
  root().querySelector('tf-picture tf-file-input').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { files: [file] } }));
  await settle();
}

function write(id, text) {
  byId(id).value = text;
  byId(id).dispatchEvent(new window.Event('input', { bubbles: true }));
}

const answer = ({ handlers }, text) => {
  handlers.onChunk({ _variant: 'ChatStreamChunkBody', delta: text });
  handlers.onEnd({ _variant: 'ChatStreamEndBody', text });
};

test('a person tries an instruction on a picture and publishes it for groups', async (t) => {
  const answers = {};
  const sent = await open(t, {}, answers);
  assert.equal(byId('img-model').value, 'widzi', 'the program chooses the model');
  // Larger than one part, so the original travels in several of them.
  await pick(png(600 * 1024));
  write('img-instruction', 'Opisz uszkodzenie.');
  byId('img-ask').click();
  await settle();
  assert.deepEqual(sent.parts.map(({ seq, totalChunks, bytes }) => [seq, totalChunks, bytes.length]), [[0, 2, 512 * 1024], [1, 2, 88 * 1024]]);
  const [asked] = sent.asked;
  assert.equal(asked.request.picture, sent.parts[0].uploadId);
  assert.equal(asked.request.userMessage, 'Opisz uszkodzenie.');
  assert.equal(asked.request.modelId, 'widzi');
  assert.equal(asked.request.sessionId, undefined, 'a trial belongs to no conversation');
  answer(asked, 'Rozdarty **róg**.');
  assert.match(byId('img-answer').innerHTML, /Rozdarty <strong>róg<\/strong>/);

  const moved = t.mock.method(Router, 'pushParams', () => {});
  byId('img-publish').click();
  await settle();
  const win = document.querySelector('tf-window');
  win.querySelector('[data-publish]').click();
  assert.equal(sent.saved.length, 0, 'an application has a name');
  const name = win.querySelector('[data-draft="name"]');
  name.value = 'Ocena paczki';
  name.dispatchEvent(new window.Event('input', { bubbles: true }));
  win.querySelector('tf-menu').dispatchEvent(new CustomEvent('action', { detail: { action: 'g1' } }));
  assert.deepEqual([...win.querySelectorAll('tf-chip')].map((chip) => chip.dataset.group), ['g1']);
  // A refusal is said in the window, and what was typed waits there for a correction.
  answers.imageAppsSaveRequest = Object.assign(new Error('refused'), { reason: { code: 'group_forbidden', params: { group: 'Magazyn' } } });
  win.querySelector('[data-publish]').click();
  await settle();
  assert.match(win.querySelector('tf-alert').getAttribute('message'), /^Administrator zabronił grupie „Magazyn”/);
  delete answers.imageAppsSaveRequest;
  win.querySelector('[data-publish]').click();
  await settle();
  assert.deepEqual(sent.saved, [{ id: null, version: undefined, name: 'Ocena paczki', description: '', instruction: 'Opisz uszkodzenie.', groups: ['g1'], model: 'widzi' }]);
  assert.deepEqual(moved.mock.calls[0].arguments, [{ instance: 'a1' }]);
});

test('who only uses an application brings a picture and sees no instruction', async (t) => {
  const sent = await open(t, { instance: 'a1', edit: '1' });
  assert.equal(byId('img-instruction'), null);
  assert.equal(byId('img-edit'), null);
  assert.equal(byId('img-publish'), null);
  await pick(png(100));
  byId('img-ask').click();
  await settle();
  const { flowId, userMessage, picture } = sent.asked[0].request;
  assert.deepEqual([flowId, userMessage, picture], ['a1', '', sent.parts[0].uploadId]);
});

test('without a model that may read pictures the page says whom to ask and sends nothing', async (t) => {
  const refusals = { NoModel: /administratora/, NoRight: /administratora/, Version: /ochroną danych/, Policy: /ochroną danych/ };
  for (const [refusal, says] of Object.entries(refusals)) {
    await open(t, {}, { imageAppsModelsRequest: { reads: false, models: [], refusal } });
    assert.match(root().querySelector('.img-notice').getAttribute('message'), says);
    assert.ok(byId('img-ask').hasAttribute('disabled') && byId('img-publish').hasAttribute('disabled'));
  }
  await open(t, { instance: 'a1' }, { imageAppsModelsRequest: { reads: false, models: [], refusal: { SetModel: { model: 'tylko-tekst' } } } });
  assert.match(root().querySelector('.img-notice').getAttribute('message'), /„tylko-tekst”/);
  assert.ok(byId('img-ask').hasAttribute('disabled'));
});

test('what is no picture or too large a one is refused before it is sent', async (t) => {
  await open(t, {});
  const refused = async (file) => {
    await pick(file);
    assert.equal(root().querySelector('tf-picture').picture, null);
    return root().querySelector('.tf-picture__refused').textContent;
  };
  assert.match(await refused(new File(['%PDF-1.7 not a picture'], 'zdjecie.png', { type: 'image/png' })), /nie da się otworzyć/);
  const large = png(100);
  Object.defineProperty(large, 'size', { value: 21 * 1024 * 1024 });
  assert.match(await refused(large), /większe niż 20 MB/);
  size = [10_000, 10_000];
  assert.match(await refused(png(100)), /64 megapikseli/);
  size = [800, 600];
});

test('a question stopped or left while the picture is sent leaves nothing on the server', async (t) => {
  let go;
  const held = new Promise((resolve) => { go = resolve; });
  const sent = await open(t, {}, { part: () => held });
  await pick(png(600 * 1024));
  write('img-instruction', 'Opisz.');
  byId('img-ask').click();
  await settle();
  byId('img-ask').click();
  go();
  await settle();
  assert.equal(sent.parts.length, 1);
  assert.deepEqual(sent.discarded, [sent.parts[0].uploadId]);
  assert.equal(sent.asked.length, 0);
});

test('a stop of data protection is said in plain words', async (t) => {
  const sent = await open(t, { instance: 'a1' });
  await pick(png(100));
  for (const [raw, says] of [['chat picture refused (model)', /Nic do niego nie wysłano/], ['data protection blocked the operation (unapproved_binary)', /Ochrona danych/]]) {
    byId('img-ask').click();
    await settle();
    sent.asked.at(-1).handlers.onChunk({ _variant: 'ChatStreamChunkBody', delta: `[routing error] ${raw}` });
    assert.match(byId('img-answer').querySelector('tf-alert').getAttribute('message'), says);
  }
});
