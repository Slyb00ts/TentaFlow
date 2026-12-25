// ===== File: modules/flows-builder/send-email.test.js - the "Send an e-mail" block: its form in a flow and in a process, and what it says when it cannot work =====

import { I18n, window } from '../tentabus/_test-setup.js';
import { beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.CSS ??= window.CSS;
globalThis.Document ??= window.Document;
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };

await import('/js/components/index.js');
const { FlowCanvas } = await import('/js/modules/flows-builder/canvas.js');
const { FlowConfig } = await import('/js/modules/flows-builder/config.js');
const { blockLine } = await import('/js/modules/flows-builder/cards.js');
const { explainServiceAccountError } = await import('/js/modules/flows-builder/bus-consumer.js');
const { warningOf } = await import('/js/modules/flows-builder/flow-trial.js');
const { mountSendEmail } = await import('/js/modules/flows-builder/send-email.js');
const { failureReason } = await import('/js/lib/failure-reason.js');

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const rust = (path) => read(`../../../../../${path}`);
const block = rust('tentaflow-core/src/flow_engine/node_adapters/send_email.rs');
const paramsSchema = rust('tentaflow-core/src/db/seed.rs').match(/\n {12}"send_email",\n[\s\S]*?r#"(\{"properties".*?)"#,\n {8}\),/)[1];
const TEMPLATE = { nodeType: 'send_email', category: 'output', inputPorts: ['in'], inputPortTypes: ['any'], outputPorts: ['full'], outputPortTypes: ['any'], paramsSchema };
const CONSUME = { nodeType: 'bus_consume', category: 'trigger', inputPorts: [], inputPortTypes: [], outputPorts: ['full'], outputPortTypes: ['json'], paramsSchema: '{}' };

let canvas;
let root;
beforeEach(() => {
  document.body.replaceChildren();
  const stage = document.body.appendChild(document.createElement('div'));
  Object.defineProperties(stage, { clientWidth: { value: 1200 }, clientHeight: { value: 800 } });
  root = document.body.appendChild(document.createElement('div'));
  canvas = new FlowCanvas(stage, {});
  canvas.setTemplates([TEMPLATE, CONSUME]);
});

const at = (key, host = root) => host.querySelector(`[data-email="${key}"]`);
const native = (key, host = root) => at(key, host).querySelector('input, textarea');
const change = (el, value) => {
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value, free: true } }));
};
const insert = (host = root) => host.querySelector('[data-role="insert"]');

test('a letter is written in the form and the values of the message are put where the cursor was', () => {
  const nodes = [
    { id: 'c', type: 'bus_consume', x: 0, y: 0, config: { instance_id: 'b', topic: 't' } },
    { id: 'm', type: 'send_email', x: 300, y: 0, config: {} },
  ];
  canvas.setData(nodes, [{ id: 'e', from_node: 'c', to_node: 'm', from_port: 'full', to_port: 'in' }]);
  const config = () => JSON.parse(JSON.stringify(canvas.node('m').config));
  const form = new FlowConfig(root, { getCanvas: () => canvas, onConfigChange: (id, patch) => canvas.updateNodeConfig(id, patch) });
  form.show(canvas.node('m'), TEMPLATE);

  change(at('to'), ' anna@szpital.pl ');
  change(at('subject'), 'Analiza  jest gotowa');
  assert.deepEqual(insert().options.map(({ value }) => value).slice(0, 2), ['payload', 'meta.bus_key']);
  assert.equal(insert().options[0].description, I18n.t('flows_config.message_fields.note_whole'));

  // Nothing was written in yet: the value goes to the end of the text.
  change(insert(), 'payload');
  assert.equal(config().text, '{payload}');
  native('subject').setSelectionRange(8, 8);
  native('subject').dispatchEvent(new window.FocusEvent('focusout', { bubbles: true }));
  change(insert(), '{payload.numer}');
  assert.deepEqual(config(), { to: 'anna@szpital.pl', subject: 'Analiza {payload.numer} jest gotowa', text: '{payload}' });
  change(insert(), 'payload.data');
  assert.equal(config().subject, 'Analiza {payload.numer}{payload.data} jest gotowa');

  assert.equal(blockLine(canvas.node('m'), TEMPLATE).text, 'anna@szpital.pl');
});

test('a step of a process offers what the case keeps, under the names people know', () => {
  const host = document.body.appendChild(document.createElement('div'));
  let config = { to: '', subject: '', text: '' };
  mountSendEmail(host, { config: () => config, change: (patch) => { config = { ...config, ...patch }; } })
    .offer([{ path: ['payload', 'email'], note: 'Adres zgłaszającego' }]);
  assert.deepEqual(insert(host).options, [{ value: 'payload.email', label: 'payload.email', description: 'Adres zgłaszającego' }]);
  native('to', host).dispatchEvent(new window.FocusEvent('focusout', { bubbles: true }));
  change(insert(host), 'payload.email');
  assert.equal(config.to, '{payload.email}');

  const seen = document.body.appendChild(document.createElement('div'));
  mountSendEmail(seen, { config: () => config, change: () => assert.fail('only to be read'), readOnly: true }).offer([]);
  assert.equal(insert(seen), null);
  assert.ok(at('text', seen).hasAttribute('disabled'));
});

test('every reason of the server has a sentence of its own', () => {
  const settings = [...block.matchAll(/"([a-z_]+)",\n\s+"enter/g), ...block.matchAll(/SettingsError::(?:about\(address|new\()(?:, )?"([a-z_]+)"/g)].map(([, code]) => code);
  assert.deepEqual([...new Set(settings)].sort(), ['address', 'domain', 'subject_empty', 'text_empty', 'to_empty', 'value']);
  for (const code of settings) {
    const refused = `flow validation failed: node 'm': text [sa:send_email {"node":"Poczta","code":"${code}","name":"x@obcy.pl"}]`;
    assert.match(explainServiceAccountError(refused), /^Blok „Poczta”: /, code);
  }
  const stops = [...new Set([...block.matchAll(/refusal\(\s*"([a-z_]+)"/g)].map(([, code]) => code))];
  assert.equal(stops.length, 11);
  const other = failureReason('send_email.of_the_future ["x"]: text');
  assert.equal(other, 'Wiadomość nie została wysłana.');
  for (const code of stops) assert.notEqual(failureReason(`node 'm': send_email.${code} ["x"]: text`), other, code);
  assert.match(failureReason('send_email.domain ["obcy.pl"]: text'), /w domenie obcy\.pl\.$/);
  assert.match(warningOf({ effect: 'sends', together: [] }, { type: 'send_email' }), /naprawdę wyśle e-mail/);
});
