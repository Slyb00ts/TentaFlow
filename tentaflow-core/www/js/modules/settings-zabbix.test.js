// =============================================================================
// File: modules/settings-zabbix.test.js
// Description: The Zabbix card against the real Polish texts and components:
// one switch turns the endpoint on together with a key, the key is on the
// screen only right after it was made, and a failed save leaves things as they
// were.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { renderZabbixCard, bindZabbixCard } = await import('./settings-zabbix.js');

const settle = () => new Promise((r) => setTimeout(r, 15));
const real = ApiBinary.action;
let sent = [];

function open(settings, answer = async () => {}) {
  ApiBinary.action = async (kind, payload) => {
    sent.push([kind, payload]);
    return answer();
  };
  document.body.innerHTML = `<main id="main">${renderZabbixCard(settings)}</main>`;
  const host = document.getElementById('main');
  bindZabbixCard(host, settings);
  return host;
}

const flip = async (host) => {
  host.querySelector('#zabbix-on .tf-toggle').click();
  await settle();
};
const fields = (host) => [...host.querySelectorAll('tf-input')].map((field) => field.getAttribute('value'));

afterEach(() => {
  ApiBinary.action = real;
  document.body.innerHTML = '';
  sent = [];
});

test('off, the card is one switch', () => {
  const host = open({});
  assert.equal(host.querySelector('#zabbix-on').checked, false);
  assert.equal(host.querySelector('.zabbix-steps'), null);
});

test('turning it on makes a key, shows it once and says where both values go', async () => {
  const settings = {};
  const host = open(settings);
  await flip(host);

  const [[kind, { entries }]] = sent;
  assert.equal(kind, 'settingsUpdateRequest');
  const key = entries.find((entry) => entry.key === 'monitoring_zabbix_token');
  assert.match(key.value, /^[0-9a-f]{64}$/);
  assert.equal(key.isSecret, true);
  assert.deepEqual(entries.find((entry) => entry.key === 'monitoring_zabbix_enabled'), { key: 'monitoring_zabbix_enabled', value: '1', isSecret: false });
  assert.deepEqual(fields(host), [`${window.location.origin}/v1/metrics/zabbix`, key.value]);
  assert.match(host.textContent, /TentaFlow Node/);

  const again = open(settings);
  assert.equal(fields(again).length, 1);
  assert.doesNotMatch(again.innerHTML, new RegExp(key.value));
  assert.match(again.textContent, /Klucz jest ustawiony/);
});

test('turning it off and on keeps the key Zabbix already has', async () => {
  const settings = { monitoring_zabbix_enabled: { value: '1' }, monitoring_zabbix_token: { value: '<redacted>' } };
  const host = open(settings);
  await flip(host);
  assert.equal(host.querySelector('.zabbix-steps'), null);
  await flip(host);
  assert.deepEqual(sent.map(([, { entries }]) => entries.map((entry) => [entry.key, entry.value])), [
    [['monitoring_zabbix_enabled', '0']],
    [['monitoring_zabbix_enabled', '1']],
  ]);
});

test('a failed save leaves the switch where it was and shows no key', async () => {
  const settings = {};
  const host = open(settings, async () => { throw new Error('offline'); });
  await flip(host);
  assert.equal(host.querySelector('#zabbix-on').checked, false);
  assert.equal(fields(host).length, 0);
  assert.deepEqual(settings, {});
});
