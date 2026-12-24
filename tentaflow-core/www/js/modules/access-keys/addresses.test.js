// ============ File: addresses.test.js - What is an address, what the list means, and what the tab of addresses sends. ============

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
const { effectOf, mountAddresses, networkOf } = await import('./addresses.js');
const { meaning } = await import('./addresses-view.js');

const settle = () => new Promise((done) => { setTimeout(done, 0); });
const entry = (network, allowed, keyId = null, keyName = '') => ({ network, keyId, keyName, allowed, note: '', addedAt: 1766500000000, addedBy: 'admin' });

test('an address or a network is recognised before it is sent', () => {
  for (const good of ['10.20.30.40', '10.20.0.0/16', '0.0.0.0/0', '2001:db8::/32', '::1']) assert.equal(networkOf(` ${good} `), good);
  for (const wrong of ['', '10.20', '10.20.30.256', '10.20.30.040', '10.20.30.40/33', '10.20.30.40/', '10.0.0.1-10.0.0.9', 'portal.example.org', '2001:db8::/129', '10.0.0.0/8/8']) {
    assert.equal(networkOf(wrong), null, wrong);
  }
});

test('the list says in a sentence from where the API works', () => {
  assert.equal(meaning([]), 'API działa z każdego adresu.');
  assert.equal(meaning([entry('10.0.0.1', false)]), 'API działa z każdego adresu oprócz zabronionych na tej liście.');
  assert.equal(meaning([entry('10.0.0.1', true, 'k1', 'ABM')]), 'API działa z każdego adresu. Klucz, który ma tu własny adres, działa tylko z niego.');
  assert.equal(meaning([entry('10.0.0.1', true), entry('10.0.0.2', false)]), 'API działa tylko z dozwolonych adresów z tej listy.');
});

test('the first allowed address warns what will stop', () => {
  assert.match(effectOf([], { keyId: null, keyName: '', allowed: true }), /przestaną się łączyć/);
  assert.equal(effectOf([entry('10.0.0.1', true)], { keyId: null, keyName: '', allowed: true }), '');
  assert.match(effectOf([entry('10.0.0.1', true)], { keyId: 'k1', keyName: 'ABM', allowed: true }), /„ABM” będzie działać tylko/);
  assert.match(effectOf([entry('10.0.0.1', true, 'k1', 'ABM')], { keyId: 'k1', keyName: 'ABM', allowed: true }), /także/);
  assert.equal(effectOf([], { keyId: null, keyName: '', allowed: false }), '');
});

test('an address is added for a key and removed after a question', async () => {
  const sent = [];
  let addresses = [];
  ApiBinary.list = async () => [{ keyId: 'k1', name: '<b>ABM</b>' }, { keyId: 'k2', name: 'most', bridgeLocked: true }];
  ApiBinary.action = async (kind, payload) => {
    sent.push([kind, payload]);
    if (kind === 'iamApiAddressSetRequest') addresses = [{ ...entry(payload.network, payload.allowed, payload.keyId, '<b>ABM</b>'), note: payload.note }];
    if (kind === 'iamApiAddressRemoveRequest') addresses = [];
    return { addresses, yours: '192.168.5.7' };
  };
  const host = document.createElement('div');
  document.body.append(host);
  await mountAddresses(host);
  assert.ok(host.textContent.includes('Twój adres to 192.168.5.7.'));

  host.querySelector('[data-address-add]').click();
  await settle();
  const win = document.querySelector('.tf-act-window');
  const field = (key) => win.querySelector(`[data-field="${key}"]`).firstElementChild;
  assert.match(win.querySelector('.addresses-effect').textContent, /przestaną się łączyć/);
  field('key').value = 'k1';
  field('key').dispatchEvent(new window.Event('change', { bubbles: true }));
  assert.match(win.querySelector('.addresses-effect').textContent, /tylko z tego adresu/);
  assert.equal(win.textContent.includes('most'), false, 'nobody comes with the key of a bridge');

  field('address').value = '10.20';
  win.querySelector('[data-act="submit"]').click();
  assert.equal(sent.length, 1, 'a wrong address is not sent');
  field('address').value = ' 10.20.0.0/16 ';
  field('note').value = 'Agencja';
  win.querySelector('[data-act="submit"]').click();
  await settle();
  assert.deepEqual(sent.at(-1), ['iamApiAddressSetRequest', { network: '10.20.0.0/16', keyId: 'k1', allowed: true, note: 'Agencja' }]);
  assert.equal(host.querySelector('.tf-account-name').textContent, '10.20.0.0/16');
  assert.equal(host.querySelector('b'), null);

  host.querySelector('[data-address-remove]').click();
  const question = document.querySelector('.tf-window--confirm');
  assert.ok(question.textContent.includes('ostatni dozwolony adres'));
  question.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' } }));
  await settle();
  assert.deepEqual(sent.at(-1), ['iamApiAddressRemoveRequest', { network: '10.20.0.0/16', keyId: 'k1' }]);
  assert.ok(host.textContent.includes('Dodaj adres, jeżeli'));
});
