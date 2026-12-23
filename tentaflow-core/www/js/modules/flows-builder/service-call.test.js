// ===== File: modules/flows-builder/service-call.test.js - the "call a service" block: its form in a flow and in a process, and why a save is refused =====

import { I18n, window } from '../tentabus/_test-setup.js';
import { afterEach, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.Document ??= window.Document;
await import('/js/components/index.js');
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { FlowConfig } = await import('/js/modules/flows-builder/config.js');
const { mountServiceCall, pathParts, serviceCallPatch } = await import('/js/modules/flows-builder/service-call.js');
const { findOperations, openapiErrorText, operationPatch } = await import('/js/modules/flows-builder/service-openapi.js');
const { resetReferences } = await import('/js/modules/flows-builder/references.js');
const { explainServiceAccountError } = await import('/js/modules/flows-builder/bus-consumer.js');

const REGISTRY = { serviceId: 'svc-1', name: 'Rejestr pacjentów', baseUrl: 'https://rejestr.example/api', enabled: true };
const LANGUAGES = ['pl', 'en', 'de', 'es', 'fr'];
const texts = (lang) => JSON.parse(readFileSync(new URL(`../../../i18n/${lang}.json`, import.meta.url), 'utf8'));
const source = (path) => readFileSync(new URL(`../../../../src/${path}`, import.meta.url), 'utf8');
const settle = () => new Promise((resolve) => setTimeout(resolve, 5));

let services;
beforeEach((t) => {
  resetReferences();
  services = [REGISTRY];
  t.mock.method(ApiBinary, 'action', async (kind) => {
    assert.equal(kind, 'externalServiceRequest');
    return { services };
  });
});
afterEach(() => document.body.replaceChildren());

async function form(config, options = {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const block = { config };
  mountServiceCall(host, { config: () => block.config, change: (patch) => { block.config = { ...block.config, ...patch }; }, ...options });
  await settle();
  return { host, block, field: (key) => host.querySelector(`[data-call="${key}"]`) };
}

const change = (el, value) => {
  // happy-dom upgrades a select before its options are parsed.
  el._onLightMutation?.();
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
};

test('a path asks for every part that changes, and a read keeps no body', () => {
  assert.deepEqual(pathParts('/oddzialy/{oddzial}/pacjenci/{id}/{id}'), ['oddzial', 'id']);
  assert.deepEqual(serviceCallPatch({ path: '/a/{id}', path_params: { id: 'payload.id' } }, { path: '/a/{nr}' }),
    { path: '/a/{nr}', path_params: {} });
  assert.deepEqual(serviceCallPatch({ method: 'POST', body_mode: 'payload' }, { method: 'GET' }), { method: 'GET', body_mode: 'none' });
  assert.deepEqual(serviceCallPatch({ path: '/a/{id}', path_params: { id: 'payload.id' } }, { retries: 0 }), { retries: 0 });
});

test('the form offers the services by name and grows with the choices', async () => {
  const { host, block, field } = await form({});
  assert.deepEqual([...field('service_id').querySelectorAll('select option')].map((option) => option.textContent), ['- wybierz -', 'Rejestr pacjentów']);
  change(field('service_id'), 'svc-1');
  assert.match(host.textContent, /https:\/\/rejestr\.example\/api/);

  assert.equal(field('body_mode'), null, 'a read sends nothing');
  change(field('path'), '/pacjenci/{id}');
  change(field('path_params.id'), ' payload.id ');
  change(field('method'), 'POST');
  change(field('body_mode'), 'fields');
  assert.ok(field('body_fields'));
  change(field('wait'), 'callback');
  assert.match(host.textContent, /callback_url/);
  assert.match(host.textContent, /czekanie kończy się z restartem serwera/);
  change(field('wait_limit_secs'), '90');
  change(field('retries'), '');
  assert.deepEqual(JSON.parse(JSON.stringify(block.config)), {
    service_id: 'svc-1', path: '/pacjenci/{id}', path_params: { id: 'payload.id' }, method: 'POST', body_mode: 'fields',
    wait: 'callback', wait_limit_secs: 5400,
  });
});

test('with no service to choose the form says who adds them', async () => {
  services = [];
  const { host, field } = await form({});
  assert.equal(field('service_id'), null);
  assert.match(host.querySelector('tf-alert').getAttribute('message'), /Administrator dodaje usługi/);
});

test('a service taken away is not shown by its id', async () => {
  const { field } = await form({ service_id: '3f2b8c1e-5a47-4d09-9b1c-7e6f5a4d3c2b' });
  assert.match(field('service_id').innerHTML + field('service_id').textContent, /Usługa niedostępna/);
});

test('the block panel of a flow keeps what the form changes', async () => {
  const root = document.createElement('div');
  document.body.append(root);
  const node = { id: 'call', type: 'external_service', config: { service_id: 'svc-1' } };
  const panel = new FlowConfig(root, {
    getCanvas: () => ({ nodes: [node], edges: [], regionRole: () => null }), getFlowVariables: () => [],
    onConfigChange: (id, patch) => { node.config = { ...node.config, ...patch }; },
  });
  panel.show(node, { nodeType: node.type, paramsSchema: '{"properties":{"service_id":{"type":"string"}}}' });
  await settle();
  assert.equal(root.querySelector('[data-bind="service_id"]'), null, 'one form, not two');
  assert.equal(root.querySelector('[data-call="error_as_result"]'), null, 'a flow has the error port');
  change(root.querySelector('[data-call="path"]'), '/stan');
  assert.equal(node.config.path, '/stan');
  assert.match(root.querySelector('.fb-config-preview').textContent, /\/stan/);
});

test('a process step may take a failed call as its result', async () => {
  const { host, field, block } = await form({ service_id: 'svc-1', wait: 'poll' }, { process: true });
  assert.match(host.textContent, /na zakładce „Dane”/);
  assert.doesNotMatch(host.textContent, /z restartem serwera/, 'a waiting step outlives the server');
  field('error_as_result').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: true } }));
  assert.equal(block.config.error_as_result, true);
});

const field = (name, required = false, kind = 'string', description = '') => ({ name, kind, required, description });
const READ = {
  method: 'GET', path: '/pacjenci/{id}', summary: 'Karta pacjenta', pathParams: [field('id', true)], query: [field('jezyk')],
  headers: [], body: 'none', bodyFields: [], answer: [field('nazwisko')],
};
const ADD = {
  method: 'POST', path: '/wyniki', summary: 'Nowy wynik', pathParams: [], query: [], headers: [], body: 'json',
  bodyFields: [field('pesel', true, 'string', 'Numer PESEL'), field('opis'), field('pilne', true, 'boolean')], answer: [],
};

test('a chosen call takes the message fields of the same names and leaves the rest to be filled in', () => {
  const patch = operationPatch(ADD, [['payload'], ['payload', 'PESEL'], ['headers', 'opis']]);
  assert.deepEqual({ ...patch, operation: null }, {
    method: 'POST', path: '/wyniki', body_mode: 'fields', body_format: 'json', operation: null,
    path_params: {}, query: {}, headers: {}, body_fields: { pesel: 'payload.PESEL', pilne: '' },
  });
  assert.equal(operationPatch({ ...ADD, body: 'json_whole', bodyFields: [] }).body_mode, 'payload');
  assert.deepEqual(findOperations([READ, ADD], ' post WYNIK').map((operation) => operation.path), ['/wyniki']);
});

test('a call picked from the description fills the block in and explains its fields', async (t) => {
  const { host, block, field: at } = await form({ service_id: 'svc-1', retries: 1 }, { messagePaths: () => [['payload', 'id']] });
  const asked = [];
  t.mock.method(ApiBinary, 'action', async (kind, { action, fields }) => {
    asked.push([kind, action, fields]);
    return { title: 'Rejestr', operations: [READ, ADD, { ...ADD, path: '/skany', body: 'other' }] };
  });
  host.querySelector('[data-act="openapi"]').click();
  await settle();
  const file = document.querySelector('tf-window [data-role="file"]');
  file.dispatchEvent(new CustomEvent('change', { detail: { files: [{ size: 20, text: async () => 'openapi: 3.0.0' }] } }));
  await settle();
  assert.deepEqual(asked, [['externalServiceRequest', 'Operations', { serviceId: 'svc-1', file: 'openapi: 3.0.0' }]]);
  const table = document.querySelector('tf-window [data-role="calls"]');
  assert.match(document.querySelector('tf-window').textContent, /Rejestr: 3 wywołania/);
  assert.match(table.rows[2].summary, /wysyła plik albo XML/);
  table.dispatchEvent(new CustomEvent('row-click', { detail: { row: table.rows[2] } }));
  assert.ok(document.querySelector('tf-window'), 'a call that cannot be made is not chosen');
  table.dispatchEvent(new CustomEvent('row-click', { detail: { row: table.rows[0] } }));
  // The window plays its closing before it is gone.
  while (document.querySelector('tf-window')) await settle();
  await settle();

  assert.equal(block.config.path, '/pacjenci/{id}');
  assert.deepEqual(block.config.path_params, { id: 'payload.id' });
  assert.equal(block.config.retries, 1, 'the rest of the block stays');
  assert.match(host.textContent, /Karta pacjenta/);
  assert.match(host.querySelector('.fb-service-answer').textContent, /nazwisko/);
  assert.equal(at('path'), null, 'the call is ready, only its values are asked for');
  host.querySelector('[data-act="by-hand"]').click();
  assert.equal(block.config.operation, undefined);
  assert.equal(at('path_params.id').getAttribute('value'), 'payload.id', 'the values stay');
  assert.equal(at('path').getAttribute('value'), '/pacjenci/{id}');
});

test('a description that cannot be read says why', () => {
  const text = (code) => openapiErrorText(new Error(`protocol error 400: external_service.openapi_${code}`));
  assert.match(text('invalid'), /To nie jest opis OpenAPI/);
  assert.match(text('fetch:status'), /Nie udało się pobrać opisu z adresu/);
  assert.ok(text('fetch:certificate').length > text('fetch:status').length, 'the cause is added');
  assert.match(openapiErrorText(new Error('timeout')), /Serwer nie odpowiedział/);
  const codes = [...source('external_services/openapi.rs').matchAll(/"external_service\.openapi_([a-z]+)/g)].map((m) => m[1]);
  assert.ok(codes.length >= 6);
  for (const lang of LANGUAGES) assert.deepEqual(codes.filter((code) => !texts(lang).service_call.openapi.error[code]), [], lang);
});

test('a refused save names the block and the reason in the language of the reader', () => {
  const refusal = 'protocol error 400: call: the path part {id} has no value [sa:external_service {"node":"Pobierz kartę","code":"path_part","name":"id"}]';
  assert.equal(explainServiceAccountError(refusal), 'Blok „Pobierz kartę”: wpisz, co wstawić w miejsce {id} w ścieżce.');
});

test('every setting and every refusal of the server has a text in every language', () => {
  const adapter = source('flow_engine/node_adapters/external_service.rs');
  const refused = new Set([
    ...[...adapter.matchAll(/(?<!fn )(?:wrong\(|require\([^"]*?,)\s*"([a-z_]+)",/g)].map((m) => m[1]),
    ...[...adapter.matchAll(/code: "([a-z_]+)",/g)].map((m) => m[1]),
    ...[...source('dispatch/handlers.rs').matchAll(/(?:refused\(|PolicyDenied, node, )"([a-z_]+)", (?:""|name), &/g)].map((m) => m[1]),
  ]);
  for (const code of ['service', 'path_part', 'poll_state', 'denied', 'unavailable', 'header']) assert.ok(refused.has(code), code);
  const seeded = [...source('db/seed.rs').matchAll(/"service_call\.([a-z_]+)"/g)].map((m) => m[1]);
  assert.ok(seeded.length > 30);
  for (const lang of LANGUAGES) {
    const { service_call: words } = texts(lang);
    assert.deepEqual([...refused].filter((code) => !words.error[code]), [], lang);
    assert.deepEqual(seeded.filter((key) => !words[key]), [], lang);
  }
  assert.equal(I18n.t('service_call.path_hint').includes('{id}'), true, 'the example keeps its braces');
});
