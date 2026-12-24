// ============ File: recording.test.js - The bar and the window of the switch that stops the log of data. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS']) globalThis[name] = window[name];
globalThis.localStorage ??= { getItem: () => null, setItem: () => {}, removeItem: () => {} };
const pl = JSON.parse(readFileSync(new URL('../../../i18n/pl.json', import.meta.url), 'utf8'));
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  if (String(url).startsWith('/css/')) return Promise.resolve(new Response(''));
  if (String(url).startsWith('/i18n/')) return Promise.resolve(new Response(JSON.stringify(pl)));
  return hostFetch(url, init);
};

const { I18n } = await import('../../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { mountRecording } = await import('./recording.js');

const settle = () => new Promise((done) => { setTimeout(done, 0); });

test('turning the log of data off asks why, and the bar then says who did it and what is still written', async () => {
  let state = { on: true, by: '', atMs: 0, reason: '' };
  const sent = [];
  ApiBinary.one = async () => state;
  ApiBinary.action = async (kind, payload) => {
    sent.push([kind, payload]);
    state = { on: payload.on, by: 'admin', atMs: Date.UTC(2026, 11, 24, 11, 5), reason: payload.reason };
    return state;
  };
  const host = document.createElement('div');
  document.body.append(host);
  mountRecording(host);
  await settle();
  assert.match(host.textContent, /Zapisujemy, kto i co robi z danymi/);

  host.querySelector('[data-act="off"]').click();
  await settle();
  const win = document.querySelector('tf-window');
  const submit = win.querySelector('[data-act="submit"]');
  submit.click();
  await settle();
  assert.deepEqual(sent, [], 'not without a reason');
  const reason = win.querySelector('tf-textarea');
  assert.equal(reason.getAttribute('error'), 'Napisz, dlaczego.');
  reason.value = ' Przenosimy pliki ';
  submit.click();
  await settle();
  assert.deepEqual(sent, [['requestLogDataActionsSetRequest', { on: false, reason: 'Przenosimy pliki' }]]);
  const alert = host.querySelector('tf-alert');
  assert.match(alert.getAttribute('message'), /^Wyłączono 24 grudnia.* \(admin\)\. Powód: Przenosimy pliki\. .*Logowania, odmowy i zmiany uprawnień/);

  host.querySelector('[data-act="on"]').click();
  await settle();
  assert.deepEqual(sent.at(-1), ['requestLogDataActionsSetRequest', { on: true, reason: '' }]);
  assert.equal(host.querySelector('tf-alert'), null);
});
