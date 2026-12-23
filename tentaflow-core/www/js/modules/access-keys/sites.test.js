// ============ File: sites.test.js - Which address a typed text names, and what the tab of websites sends. ============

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
const { mountSites, siteOf } = await import('./sites.js');

const settle = () => new Promise((done) => { setTimeout(done, 0); });

test('a pasted page names its site, and what is no address names none', () => {
  assert.equal(siteOf(' https://Portal.example.org/wyniki?id=7#top '), 'https://portal.example.org');
  assert.equal(siteOf('portal.example.org'), 'https://portal.example.org');
  assert.equal(siteOf('http://localhost:3000/'), 'http://localhost:3000');
  for (const wrong of ['', '*', 'https://*.example.org', 'portal', 'null', 'ftp://example.org', 'portal example.org']) assert.equal(siteOf(wrong), null, wrong);
});

test('a website is added by its address and removed after a question', async () => {
  const sent = [];
  let sites = [];
  ApiBinary.action = async (kind, { address }) => {
    sent.push([kind, address]);
    if (kind === 'iamApiSiteAddRequest') sites = [{ address, addedAt: 1766500000000, addedBy: '<b>admin</b>' }];
    if (kind === 'iamApiSiteRemoveRequest') sites = [];
    return { sites };
  };
  const host = document.createElement('div');
  document.body.append(host);
  await mountSites(host);
  assert.ok(host.textContent.includes('Żadna strona nie może teraz używać API'));

  host.querySelector('[data-site-add]').click();
  const win = document.querySelector('.tf-act-window');
  const field = win.querySelector('tf-input');
  const submit = win.querySelector('[data-act="submit"]');
  field.value = 'portal';
  submit.click();
  assert.equal(sent.length, 1, 'a wrong address is not sent');
  field.value = 'https://portal.example.org/wyniki';
  submit.click();
  await settle();
  assert.deepEqual(sent.at(-1), ['iamApiSiteAddRequest', 'https://portal.example.org']);
  assert.equal(host.querySelector('.tf-account-name').textContent, 'https://portal.example.org');
  assert.equal(host.querySelector('b'), null);

  host.querySelector('[data-site-remove]').click();
  document.querySelector('.tf-window--confirm').dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' } }));
  await settle();
  assert.deepEqual(sent.at(-1), ['iamApiSiteRemoveRequest', 'https://portal.example.org']);
  assert.ok(host.textContent.includes('Żadna strona'));
});
