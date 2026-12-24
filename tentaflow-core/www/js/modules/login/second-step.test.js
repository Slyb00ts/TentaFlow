// ============ File: second-step.test.js - After the password the sign-in asks for the code, for a phone when there is none, and shows the recovery codes once. ============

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
const { askForCode } = await import('./second-step.js');

const settle = () => new Promise((done) => { setTimeout(done, 5); });
const refusal = (code) => Object.assign(new Error('wrong'), { code: 'AuthRequired', reason: { code } });

function card(options) {
  const host = document.createElement('div');
  host.innerHTML = '<div class="login-brand"></div><form id="login-form"></form>';
  document.body.append(host);
  const signedIn = askForCode(host, { back: () => {}, ...options });
  const give = async (code) => {
    host.querySelector('tf-input').value = code;
    host.querySelector('form').dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    await settle();
  };
  return { host, signedIn, give };
}

test('a wrong code is said in words and the right one lets in', async () => {
  const answers = [refusal('wrong_code'), refusal('used_code'), { _variant: 'AuthLoginResponseBody', jwt: 'j', recoveryCodes: [] }];
  const given = [];
  const { host, signedIn, give } = card({ setup: null, signIn: async (code) => { given.push(code); const next = answers.shift(); if (next instanceof Error) throw next; return next; } });
  assert.ok(host.querySelector('.login-brand') && !host.querySelector('#login-form'), 'the password is behind');
  assert.equal(host.querySelector('.phone-steps'), null);
  await give('111 111');
  assert.equal(host.querySelector('.second-step-error').textContent, pl.second_factor.error_wrong);
  assert.equal(host.querySelector('tf-input').value, '');
  await give('222222');
  assert.equal(host.querySelector('.second-step-error').textContent, pl.second_factor.error_used);
  await give('333333');
  assert.equal((await signedIn).jwt, 'j');
  assert.deepEqual(given, ['111 111', '222222', '333333']);
});

test('an account without a phone adds one, and is let in once the recovery codes were seen', async () => {
  const setup = { secret: 'ABCDEFGH234567', address: 'otpauth://totp/TentaFlow:ewa' };
  const newer = { secret: 'ZZZZZZZZ234567', address: 'otpauth://totp/TentaFlow:ewa' };
  const answers = [{ _variant: 'IamBody.ResSecondFactorNeeded', setup: newer }, { _variant: 'AuthLoginResponseBody', jwt: 'j', recoveryCodes: ['abcde-fghij', 'klmno-pqrst'] }];
  const { host, signedIn, give } = card({ setup, signIn: async () => answers.shift() });
  await settle();
  assert.equal(host.querySelector('.phone-key').textContent, 'ABCD EFGH 2345 67');
  assert.ok(host.querySelector('.phone-qr svg'));
  await give('123456');
  assert.equal(host.querySelector('.phone-key').textContent, 'ZZZZ ZZZZ 2345 67', 'the old picture was thrown away');
  assert.equal(host.querySelector('.second-step-error').textContent, pl.second_factor.error_over);
  await give('654321');
  assert.deepEqual([...host.querySelectorAll('.recovery-codes code')].map((one) => one.textContent), ['abcde-fghij', 'klmno-pqrst']);
  let done = false;
  signedIn.then(() => { done = true; });
  await settle();
  assert.equal(done, false);
  host.querySelector('[data-kept]').click();
  assert.equal((await signedIn).jwt, 'j');
});
