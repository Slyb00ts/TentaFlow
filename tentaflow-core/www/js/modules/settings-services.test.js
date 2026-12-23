// =============================================================================
// File: modules/settings-services.test.js
// Description: Settings -> External services against the real Polish texts and
// components: what is sent when an administrator fills the page in, that a
// refusal shows at the field it is about, that a stored password is never asked
// for again without a reason, and that every answer of the server has a text in
// every language.
// =============================================================================

import './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const Services = await import('./settings-services.js');

const norm = (text) => String(text).replace(/\s+/g, ' ').trim();
const settle = () => new Promise((resolve) => setTimeout(resolve, 15));
const form = {
  name: 'Rejestr', description: '', baseUrl: 'https://rejestr.example/api', internalNetwork: false,
  login: { method: 'password', username: 'tf' }, caPem: '', checkPath: '', openapiUrl: '', maxResponseKib: 0, callbackBaseUrl: '', enabled: true,
};
const row = { serviceId: 'svc-1', name: 'Rejestr', baseUrl: form.baseUrl, enabled: true, secretMissing: false };
const detail = { serviceId: 'svc-1', updatedAtMs: 7, form, secretSet: true, secretMissing: false, allowed: [], usedBy: ['Karta pacjenta'] };

const real = ApiBinary.action;
let sent = [];

async function open(answers) {
  ApiBinary.action = async (kind, { action, fields }) => {
    assert.equal(kind, 'externalServiceRequest');
    sent.push([action, fields]);
    const answer = typeof answers[action] === 'function' ? answers[action](fields) : answers[action];
    if (answer instanceof Error) throw answer;
    return structuredClone(answer);
  };
  document.body.innerHTML = '<main></main>';
  const host = document.querySelector('main');
  await Services.loadServicesTab();
  host.innerHTML = Services.renderServicesTab();
  Services.bindServicesTab(host);
  const at = (selector) => host.querySelector(selector);
  return {
    host,
    at,
    field: (name) => at(`[data-f="${name}"]`),
    click: async (act) => { at(`[data-act="${act}"]`).click(); await settle(); },
    openFirst: async () => {
      at('tf-table').dispatchEvent(new CustomEvent('row-click', { detail: { row: { id: 'svc-1' } } }));
      await settle();
    },
  };
}

function choose(el, value) {
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
}

afterEach(() => {
  ApiBinary.action = real;
  document.body.innerHTML = '';
  sent = [];
});

test('an empty list explains what a service is for; a new one is sent as it was typed', async () => {
  const page = await open({ List: { services: [] }, Save: { service: { ...detail, usedBy: [] } } });
  assert.match(page.at('tf-empty-state').getAttribute('message'), /Dodaj system, z którym przepływy mają się łączyć/);
  await page.click('add');
  assert.equal(page.at('[data-role="subjects"]'), null, 'rights are given to a service that exists');
  page.field('name').value = ' Rejestr ';
  page.field('address').value = 'https://rejestr.example/api';
  choose(page.field('login'), 'password');
  page.field('username').value = 'tf';
  page.field('secret').value = ' hasło ze spacją ';
  await page.click('save');
  assert.deepEqual(sent.at(-1), ['Save', { serviceId: null, expectedUpdatedAtMs: 0, form, secret: ' hasło ze spacją ' }]);
  assert.match(norm(page.host.textContent), /Kto może używać.*Nie używa jej jeszcze żaden przepływ/);
});

test('a stored password stays where it is, and another login asks for its own', async () => {
  const page = await open({ List: { services: [row] }, Get: { service: detail }, Save: { service: detail } });
  await page.openFirst();
  assert.equal(page.field('secret').value ?? '', '');
  assert.match(page.field('secret').getAttribute('hint'), /Zostaw puste/);
  await page.click('save');
  assert.equal(sent.at(-1)[1].secret, null);
  assert.equal(sent.at(-1)[1].expectedUpdatedAtMs, 7);
  choose(page.field('login'), 'header_key');
  assert.doesNotMatch(page.field('secret').getAttribute('hint'), /Zostaw puste/);
});

test('a refusal is written at the field it is about', async () => {
  const page = await open({
    List: { services: [row] }, Get: { service: detail },
    Save: ({ form: typed }) => new Error(`external_service.${typed.name ? 'address_https' : 'max_response'}`),
  });
  await page.openFirst();
  await page.click('save');
  assert.match(page.field('address').getAttribute('error'), /musi zaczynać się od https/);
  page.field('name').value = '';
  await page.click('save');
  assert.equal(page.field('address').getAttribute('error'), null, 'the old refusal is gone');
  assert.match(page.field('max-answer').getAttribute('error'), /od 1 do 16384/);
  assert.equal(page.at('[data-role="more"]').open, true, 'a field behind the fold is shown');
});

test('the check says in one sentence what does not work', async () => {
  const outcomes = [{ outcome: 'certificate', status: 0, durationMs: 0 }, { outcome: 'status', status: 404, durationMs: 9 }, { outcome: 'ok', status: 200, durationMs: 12 }];
  const page = await open({ List: { services: [row] }, Get: { service: detail }, Check: () => ({ check: outcomes.shift() }) });
  await page.openFirst();
  const read = async () => {
    await page.click('check');
    const alert = page.at('[data-role="check"] tf-alert');
    return [alert.getAttribute('tone'), alert.getAttribute('title'), alert.getAttribute('message')];
  };
  const [bad, answered, good] = [await read(), await read(), await read()];
  assert.deepEqual(bad.slice(0, 2), ['danger', 'Połączenie nie działa']);
  assert.match(bad[2], /^Certyfikat: /);
  assert.equal(answered[0], 'warning');
  assert.match(answered[2], /kod 404/);
  assert.deepEqual(good, ['success', 'Połączenie działa', 'Usługa odpowiedziała kodem 200 po 12 ms.']);
});

test('a right is given and taken away at once', async () => {
  const nurse = { kind: 'group', id: 'g-1', name: 'Rejestracja' };
  const page = await open({
    List: { services: [row] }, Get: { service: detail }, SubjectSearch: { subjects: [nurse] },
    AccessSet: ({ allowed }) => ({ allowed }),
  });
  await page.openFirst();
  const finder = page.at('[data-role="subjects"]');
  finder.dispatchEvent(new CustomEvent('focusin', { bubbles: true }));
  await settle();
  finder.dispatchEvent(new CustomEvent('change', { detail: { value: '0' } }));
  await settle();
  assert.deepEqual(sent.find(([action]) => action === 'AccessSet')[1], { serviceId: 'svc-1', allowed: [nurse] });
  assert.match(norm(page.at('[data-role="allowed"]').textContent), /Rejestracja.*grupa/);
  page.at('[data-remove]').click();
  await settle();
  assert.deepEqual(sent.filter(([action]) => action === 'AccessSet').at(-1)[1].allowed, []);
});

test('a list that did not come is not an empty list', async (t) => {
  t.mock.method(console, 'error', () => {});
  const page = await open({ List: new Error('offline') });
  assert.equal(page.at('tf-empty-state'), null);
  assert.ok(page.at('[data-act="reload"]'));
});

test('every answer of the server has a text in every language', () => {
  const read = (path) => readFileSync(new URL(`../../../src/${path}`, import.meta.url), 'utf8');
  const server = ['external_services/model.rs', 'external_services/mod.rs', 'external_services/client.rs', 'dispatch/external_services.rs'].map(read).join('\n');
  const errors = new Set([
    ...[...server.matchAll(/FormError\("([a-z_]+)"\)/g)].map((m) => m[1]),
    ...[...server.matchAll(/"external_service\.([a-z_]+)"/g)].map((m) => m[1]).filter((code) => code !== 'access'),
  ]);
  const outcomes = [...read('external_services/client.rs').matchAll(/Fault::\w+ => "([a-z_]+)",/g)].map((m) => m[1]).concat('ok', 'status');
  assert.ok(errors.size >= 18 && outcomes.length >= 12, `${[...errors]} / ${outcomes}`);
  for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
    const { external_services: words } = JSON.parse(readFileSync(new URL(`../../i18n/${lang}.json`, import.meta.url), 'utf8'));
    assert.deepEqual([...errors].filter((code) => !words.error[code]), [], lang);
    assert.deepEqual(outcomes.filter((code) => !words.check[code]), [], lang);
  }
});
