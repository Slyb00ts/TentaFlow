// =============================================================================
// File: modules/settings-services.test.js
// Description: Settings -> External services against the real Polish texts and
// components: that an address or a file is enough to start with, what is sent
// when an administrator fills the page in, that a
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
  login: { method: 'password', username: 'tf' }, caPem: '', checkPath: '', openapiUrl: '', maxResponseKib: 0, callbackBaseUrl: '', enabled: true, soap: null,
};
const port = {
  port: 'PacjenciSoap12', address: 'https://rejestr.example/uslugi/Pacjenci.svc', version: '1.2', operations: 12, skipped: [],
  addressing: true, timestamp: true, password: 'digest', signature: false, encryption: false, other: [],
};
const described = {
  kind: 'soap', name: 'PacjenciService', doc: 'Rejestr pacjentów.', baseUrl: port.address, url: 'https://rejestr.example/uslugi/Pacjenci.svc?wsdl', operations: 12,
  soapDescription: 'abc', ports: [port, { ...port, port: 'PacjenciSoap', version: '1.1', address: 'https://rejestr.example/stare', addressing: false, password: '', operations: 1 }],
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
  assert.equal(page.host.querySelectorAll('[data-f]').length, 1, 'one field to start with');
  await page.click('without');
  assert.equal(page.at('[data-role="subjects"]'), null, 'rights are given to a service that exists');
  page.field('name').value = ' Rejestr ';
  page.field('address').value = 'https://rejestr.example/api';
  choose(page.field('login'), 'password');
  page.field('username').value = 'tf';
  assert.doesNotMatch(page.field('secret').getAttribute('hint'), /Zapisane/, 'nothing is stored yet');
  page.field('secret').value = ' hasło ze spacją ';
  await page.click('save');
  assert.deepEqual(sent.at(-1), ['Save', { serviceId: null, expectedUpdatedAtMs: 0, form, secret: ' hasło ze spacją ' }]);
  assert.match(norm(page.host.textContent), /Kto może używać.*Nie używa jej jeszcze żaden przepływ/);
});

test('an address is enough: the program says what it is and fills the page in', async () => {
  const page = await open({ List: { services: [] }, Load: { description: described }, Save: new Error('external_service.password_https') });
  await page.click('add');
  await page.click('load');
  assert.match(page.field('source').getAttribute('error'), /Wpisz adres albo wybierz plik/);
  page.field('source').value = ' https://rejestr.example/uslugi/Pacjenci.svc ';
  await page.click('load');
  assert.deepEqual(sent.at(-1), ['Load', {
    serviceId: null, address: 'https://rejestr.example/uslugi/Pacjenci.svc', file: null, internalNetwork: false, login: { method: 'none' }, secret: null, caPem: '',
  }]);
  const banner = page.at('tf-alert');
  assert.deepEqual([banner.getAttribute('title'), banner.getAttribute('message')], ['Wczytano: 12 czynności', 'To usługa SOAP pod adresem https://rejestr.example/uslugi/Pacjenci.svc.']);
  assert.equal(page.field('login').value, 'message_password', 'what the service asks for is chosen');
  assert.equal(page.field('digest').checked, true);
  assert.equal(page.at('[data-role="more"]').contains(page.field('address')), true, 'the address is known, so it does not stand in the way');
  page.field('name').value = 'Rejestr pacjentów';
  page.field('username').value = 'tentaflow';
  page.field('secret').value = 'tajne';
  await page.click('save');
  const saved = sent.at(-1)[1];
  assert.deepEqual(saved.form, {
    ...form, name: 'Rejestr pacjentów', description: 'Rejestr pacjentów.', baseUrl: port.address, login: { method: 'message_password', username: 'tentaflow', digest: true },
    soap: { wsdlUrl: described.url, description: 'abc', port: 'PacjenciSoap12', addressing: true, timestamp: true },
  });
  assert.match(page.at('[data-role="problem"] tf-alert').getAttribute('message'), /otwartym tekstem/);
  choose(page.field('port'), 'PacjenciSoap');
  assert.equal(page.field('name').value, 'Rejestr pacjentów', 'what was typed stays');
  assert.deepEqual([page.field('address').value, page.field('addressing').checked], ['https://rejestr.example/stare', false]);
});

test('a description behind a login asks for it on the same page and loads again', async () => {
  // The second refusal comes as the page shows one it has worded: its own sentence, and the text of the server kept aside.
  const worded = Object.assign(new Error('Serwer odmówił.'), { said: 'external_service.load_fetch:login' });
  const answers = [new Error('external_service.load_fetch:login'), worded, { description: { ...described, ports: [{ ...port, password: '' }] } }];
  const page = await open({ List: { services: [] }, Load: () => answers.shift() });
  await page.click('add');
  page.field('source').value = 'https://rejestr.example/uslugi/Pacjenci.svc?wsdl';
  await page.click('load');
  assert.match(page.at('[data-role="problem"] tf-alert').getAttribute('message'), /Ten opis jest za logowaniem/);
  assert.equal(page.at('[data-act="load"]').textContent.trim(), 'Wczytaj jeszcze raz');
  assert.equal(page.field('source').value, 'https://rejestr.example/uslugi/Pacjenci.svc?wsdl');
  assert.equal(page.at('option[value="message_password"]'), null, 'a description is fetched without a message');
  assert.equal(page.field('login').value, 'password');
  page.field('username').value = 'tf';
  page.field('secret').value = 'pomyłka';
  await page.click('load');
  assert.match(page.at('[data-role="problem"] tf-alert').getAttribute('message'), /usługa je odrzuciła/);
  assert.equal(page.field('username').value, 'tf', 'nothing is typed twice');
  page.field('secret').value = 'dobre';
  await page.click('load');
  assert.deepEqual([sent.at(-1)[1].login, sent.at(-1)[1].secret], [{ method: 'password', username: 'tf' }, 'dobre']);
  assert.deepEqual([page.field('login').value, page.field('username').value, page.field('secret').value], ['password', 'tf', 'dobre'], 'the page goes on with it');
});

test('a file makes a service too, and a broken description says what is wrong with it', async () => {
  const answers = [new Error('external_service.load_missing:typy.xsd, wspolne/adres.xsd'), new Error('external_service.load_fetch:address'), { description: { kind: 'rest', name: 'Badania', doc: '', baseUrl: '', url: '', operations: 3, soapDescription: '', ports: [] } }];
  const page = await open({ List: { services: [] }, Load: () => answers.shift() });
  await page.click('add');
  const pick = async (size) => {
    const file = { name: 'opis.zip', size, arrayBuffer: async () => new Uint8Array([80, 75, 255]).buffer };
    page.at('[data-role="source-file"]').dispatchEvent(new CustomEvent('change', { detail: { files: [file] } }));
    await settle();
  };
  await pick(2 << 20);
  assert.equal(sent.length, 1, 'only the list was asked for');
  const problem = () => page.at('[data-role="problem"] tf-alert').getAttribute('message');
  assert.match(problem(), /większy niż 1,4 MB/);
  await pick(3);
  assert.deepEqual([sent.at(-1)[1].address, sent.at(-1)[1].file], ['', { name: 'opis.zip', contentBase64: 'UEv/' }]);
  assert.match(problem(), /typy\.xsd, wspolne\/adres\.xsd/);
  assert.equal(page.field('internal'), null);
  page.field('source').value = 'https://10.0.0.5/uslugi';
  await page.click('load');
  assert.ok(page.field('internal'), 'the consent appears when it is needed');
  await pick(3);
  assert.match(page.at('tf-alert').getAttribute('message'), /^To usługa REST/);
  assert.equal(page.field('name').value, 'Badania');
  assert.ok(page.field('address').closest('tf-disclosure') === null, 'the file said no address, so it is asked for');
  assert.equal(page.at('option[value="message_password"]'), null);
});

test('a saved SOAP service keeps its description until another one is loaded, and unmet demands are in sight', async () => {
  const soap = { wsdlUrl: described.url, description: 'abc', port: port.port, addressing: false, timestamp: false };
  const service = { ...detail, form: { ...form, baseUrl: 'https://brama.example/Pacjenci.svc', login: { method: 'message_password', username: 'tf', digest: false }, soap } };
  const demanding = { ...described, soapDescription: 'def', ports: [{ ...port, signature: true, skipped: ['Kopia'] }] };
  const page = await open({ List: { services: [row] }, Get: { service }, Save: { service }, Load: { description: demanding } });
  await page.openFirst();
  assert.equal(page.at('tf-alert').getAttribute('title'), 'Opis usługi jest zapisany');
  assert.match(page.field('secret').getAttribute('hint'), /Zostaw puste/);
  assert.equal(page.field('openapi'), null);
  await page.click('save');
  assert.deepEqual(sent.at(-1)[1].form, service.form);
  await page.click('source');
  assert.equal(page.field('source').value, described.url);
  await page.click('back');
  assert.ok(page.field('name'), 'back leads to the settings');
  await page.click('source');
  await page.click('load');
  assert.deepEqual([sent.at(-1)[1].serviceId, sent.at(-1)[1].login], ['svc-1', { method: 'none' }]);
  assert.equal(page.field('address').value, 'https://brama.example/Pacjenci.svc', 'the corrected address stays');
  assert.equal(page.field('username').value, 'tf');
  const unmet = page.field('timestamp').closest('tf-disclosure');
  assert.equal(unmet.hasAttribute('open'), true);
  assert.match(unmet.querySelector('tf-alert').getAttribute('message'), /podpis wiadomości/);
  assert.match(page.host.innerHTML, /działają w inny sposób: Kopia/);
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
  const server = ['external_services/model.rs', 'external_services/mod.rs', 'external_services/client.rs', 'external_services/soap.rs', 'dispatch/external_services.rs'].map(read).join('\n');
  const loading = new Set([...read('external_services/load.rs').matchAll(/"(?:external_service\.)?load_([a-z0-9_]+)(?::[^"]*)?"/g)].map((m) => m[1]).filter((code) => code !== 'fetch'));
  assert.ok(loading.size >= 11, [...loading].join());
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
    assert.deepEqual([...loading].filter((code) => !words.load[code]), [], lang);
  }
});
