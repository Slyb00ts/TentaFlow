// ============ File: prompts.test.js - Who only reads the prompts gets their texts and history, and nothing that writes. ============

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

const { I18n } = await import('../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const version = (number) => ({ id: `v${number}`, version: number, name: 'Streszczenie', description: '', note: '', restoredFrom: null, createdAtEpoch: 1_700_000_000, author: null, server: null });
const prompt = { id: 'p1', name: 'Streszczenie', description: 'Skraca opis badania', fields: [], language: '', version: 2, versionId: 'v2', updatedAtEpoch: 1_700_000_000, author: null, usedIn: 1 };
const uses = [{ place: { Flow: { id: 'f1', name: 'Opisy', active: true, block: '' } }, version: null }];
ApiBinary.list = async () => [prompt];
ApiBinary.one = async (kind, request) => ({
  promptsGetRequest: request?.id === 'p1' && { prompt, content: 'Streść {tekst}.', versions: [version(2), version(1)], uses },
  promptsVersionRequest: { version: version(1), content: 'Streść.' },
}[kind] ?? {});

const { default: PromptsScreen } = await import('./prompts.js');

async function open(t, params, readsOnly) {
  document.body.toggleAttribute('data-read-only', readsOnly);
  document.body.innerHTML = `<main id="main">${PromptsScreen.render()}</main>`;
  await PromptsScreen.mount(params);
  await new Promise((resolve) => { setTimeout(resolve, 20); });
  t.after(() => PromptsScreen.unmount());
  const seen = (selector) => [...document.querySelectorAll(selector)].filter((el) => !readsOnly || !el.closest('[data-write]'));
  return {
    buttons: () => seen('#prm-root tf-button').map((el) => el.id || Object.keys(el.dataset).join()),
    tabs: () => seen('#prm-tabs tf-tab').map((el) => el.id),
    drafts: () => seen('[data-draft]').map((el) => [el.dataset.draft, el.hasAttribute('disabled')]),
  };
}

test('an auditor reads a prompt and its history without a way to change them', async (t) => {
  const list = await open(t, {}, true);
  assert.deepEqual(list.buttons(), []);
  assert.ok(document.querySelector('#prm-table'));

  // The address of the trial, which asks a model: an auditor may use none.
  const page = await open(t, { id: 'p1', tab: 'try' }, true);
  assert.deepEqual(page.tabs(), ['text', 'history']);
  assert.deepEqual(page.buttons(), ['prm-back']);
  assert.deepEqual(page.drafts(), [['name', true], ['description', true], ['content', true]]);
  assert.equal(document.querySelector('[data-draft="content"]').getAttribute('value'), 'Streść {tekst}.');

  const history = await open(t, { id: 'p1', tab: 'history' }, true);
  assert.deepEqual(history.buttons(), ['prm-back', 'show', 'show']);
  assert.ok(document.querySelector('tf-diff'));
});

test('whoever writes prompts keeps every button', async (t) => {
  assert.deepEqual((await open(t, {}, false)).buttons(), ['prm-new']);
  const page = await open(t, { id: 'p1' }, false);
  assert.deepEqual(page.tabs(), ['text', 'history', 'try']);
  assert.deepEqual(page.buttons(), ['prm-back', 'prm-copy', 'prm-delete', 'prm-save']);
  assert.deepEqual(page.drafts(), [['name', false], ['description', false], ['content', false], ['note', false]]);
  assert.deepEqual((await open(t, { id: 'p1', tab: 'history' }, false)).buttons(), ['prm-back', 'prm-copy', 'prm-delete', 'show', 'show', 'restore']);
});

test('a new prompt is still there when the page is drawn again', async (t) => {
  await open(t, { id: 'new' }, false);
  const name = document.querySelector('[data-draft="name"]');
  name.value = 'Opis próbki';
  name.dispatchEvent(new window.Event('input', { bubbles: true }));
  await open(t, { id: 'new' }, false);
  assert.equal(document.querySelector('[data-draft="name"]').getAttribute('value'), 'Opis próbki');
});
