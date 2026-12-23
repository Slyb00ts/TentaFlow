// ===== File: modules/flows-builder/service-call.test.js - the "call a service" block: its form in a flow and in a process, and why a save is refused =====

import { I18n } from '../tentabus/_test-setup.js';
import { afterEach, beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

await import('/js/components/index.js');
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { FlowConfig } = await import('/js/modules/flows-builder/config.js');
const { mountServiceCall, pathParts, serviceCallPatch } = await import('/js/modules/flows-builder/service-call.js');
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
  const { host, field, block } = await form({ service_id: 'svc-1' }, { process: true });
  assert.match(host.textContent, /na zakładce „Dane”/);
  field('error_as_result').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: true } }));
  assert.equal(block.config.error_as_result, true);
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
