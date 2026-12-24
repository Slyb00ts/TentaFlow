// ============ File: second-factor.test.js - The profile turns the code from a phone on, renews the recovery codes and turns it off, each after the password. ============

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

globalThis.qrcode = () => ({ addData() {}, make() {}, getModuleCount: () => 2, isDark: () => true });
const { I18n } = await import('../../i18n.js');
await I18n.setLanguage('pl').catch(() => {});
const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { mountSecondFactor } = await import('./second-factor.js');

const settle = () => new Promise((done) => { setTimeout(done, 5); });
const OFF = { sinceMs: null, recoveryLeft: 0, required: false, provider: null };
const ON = { sinceMs: Date.UTC(2026, 11, 24), recoveryLeft: 8, required: false, provider: null };

async function card(state, answers = {}) {
  const sent = [];
  const kept = { state };
  ApiBinary.action = async (kind, payload) => {
    sent.push([kind, payload]);
    if (kind === 'iamSecondFactorRequest') return kept;
    const answer = answers[kind]?.shift();
    if (answer instanceof Error) throw answer;
    return answer;
  };
  const host = document.createElement('div');
  document.body.append(host);
  await mountSecondFactor(host);
  const press = async (what) => { host.querySelector(`[data-do="${what}"]`).click(); await settle(); };
  const give = async (text) => {
    host.querySelector('tf-input').value = text;
    host.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    await settle();
  };
  return { host, sent, kept, press, give };
}

test('turning it on goes by the password, the phone and the recovery codes', async () => {
  const wrong = Object.assign(new Error('x'), { code: 'AuthRequired' });
  const badCode = Object.assign(new Error('x'), { code: 'AuthRequired', reason: { code: 'wrong_code' } });
  const { host, sent, kept, press, give } = await card(OFF, {
    iamSecondFactorStartRequest: [wrong, { setup: { secret: 'ABCDEFGH', address: 'otpauth://x' } }],
    iamSecondFactorConfirmRequest: [badCode, { codes: ['abcde-fghij'] }],
  });
  await press('start');
  await give('nie-to');
  assert.equal(host.querySelector('.second-step-error').textContent, pl.login.error_current_password);
  await give('haslo');
  assert.equal(host.querySelector('.phone-key').textContent, 'ABCD EFGH');
  await give('000000');
  assert.equal(host.querySelector('.second-step-error').textContent, pl.second_factor.error_wrong);
  await give('123456');
  assert.equal(host.querySelector('.recovery-codes').textContent, 'abcde-fghij');
  kept.state = ON;
  await press('home');
  assert.ok(host.textContent.includes('24 grudnia 2026'));
  assert.ok(host.textContent.includes('Kody zapasowe do użycia: 8.'));
  assert.deepEqual(sent.slice(1, -1).map(([kind, payload]) => [kind, Object.values(payload)[0]]), [
    ['iamSecondFactorStartRequest', 'nie-to'], ['iamSecondFactorStartRequest', 'haslo'],
    ['iamSecondFactorConfirmRequest', '000000'], ['iamSecondFactorConfirmRequest', '123456'],
  ]);
});

test('a required one cannot be turned off, and a provider keeps its own', async () => {
  const required = await card({ ...ON, required: true });
  assert.equal(required.host.querySelector('[data-do="off"]'), null);
  assert.ok(required.host.textContent.includes(pl.second_factor.required_here));
  const other = await card({ ...OFF, provider: 'Microsoft' });
  assert.equal(other.host.querySelector('[data-do]'), null);
  assert.ok(other.host.textContent.includes('Microsoft'));

  const free = await card(ON, { iamSecondFactorOffRequest: [{}], iamSecondFactorCodesRequest: [{ codes: ['klmno-pqrst'] }] });
  await free.press('codes');
  await free.give('haslo');
  assert.equal(free.host.querySelector('.recovery-codes').textContent, 'klmno-pqrst');
  await free.press('home');
  await free.press('off');
  free.kept.state = OFF;
  await free.give('haslo');
  assert.ok(free.host.querySelector('[data-do="start"]'));
});
