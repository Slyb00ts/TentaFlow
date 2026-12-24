// ============ File: signin.test.js - The setting of the sign-out after inactivity is shown as it is kept and saved whole. ============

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
const { mountSignIn } = await import('./signin.js');

test('what is kept is chosen, also a time that is not on the list, and each card saves its own', async () => {
  const sent = [];
  let entries = [];
  ApiBinary.one = async () => ({ entries });
  ApiBinary.action = async (kind, payload) => { sent.push([kind, payload]); return {}; };
  const host = document.createElement('div');
  document.body.append(host);

  await mountSignIn(host);
  assert.equal(host.querySelector('tf-select').value, '0', 'nothing kept is never');

  entries = [{ key: 'auth.idle_logout_minutes', value: '45' }];
  await mountSignIn(host);
  const select = host.querySelector('tf-select');
  assert.equal(select.value, '45');
  assert.ok(host.innerHTML.includes('45 minut'));
  select.value = '240';
  host.querySelector('tf-button').click();
  await new Promise((done) => { setTimeout(done, 0); });
  assert.deepEqual(sent, [['settingsUpdateRequest', { entries: [{ key: 'auth.idle_logout_minutes', value: '240', isSecret: false }] }]]);

  const code = host.querySelector('[data-key="auth.second_factor"]');
  assert.equal(code.querySelector('tf-select').value, 'optional');
  code.querySelector('tf-select').value = 'admins';
  code.querySelector('tf-button').click();
  await new Promise((done) => { setTimeout(done, 0); });
  assert.deepEqual(sent[1][1].entries, [{ key: 'auth.second_factor', value: 'admins', isSecret: false }]);
});
