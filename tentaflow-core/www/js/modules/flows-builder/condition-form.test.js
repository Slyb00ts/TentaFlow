// ===== File: modules/flows-builder/condition-form.test.js - the "Warunek" block: its form, the fields it suggests, when it is complete =====

import { I18n } from '../../lib/actions/_test-setup.js';
import { beforeEach, test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

await import('/js/components/index.js');
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { FlowCanvas } = await import('/js/modules/flows-builder/canvas.js');
const { FlowConfig } = await import('/js/modules/flows-builder/config.js');
const { explainServiceAccountError } = await import('/js/modules/flows-builder/bus-consumer.js');
const { celPath, jsonPaths, literalKeys, messageFields, messageOrigin, schemaPaths } = await import('/js/modules/flows-builder/message-fields.js');

// The form is drawn from the block template the server ships.
const seed = readFileSync(new URL('../../../../src/db/seed.rs', import.meta.url), 'utf8');
const templateSchema = (type) => seed.match(new RegExp(`\\n {12}"${type}",\\n(?:(?!\\n {8}\\),)[\\s\\S])*r#"(\\{"properties".*?)"#,\\n {8}\\),`))[1];
const template = (type) => ({ nodeType: type, category: 'logic', label: type, icon: '', paramsSchema: templateSchema(type) });

const consume = (config = {}) => ({ id: 'in', type: 'bus_consume', config: { instance_id: 'bus-1', topic: 'wyniki', batch_size: 1, ...config } });
const edge = (from, to) => ({ from_node: from, to_node: to });
const dotted = (fields) => fields.map((field) => field.path.join('.'));

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

async function openForm(node, { before = [], edges = [], variables = [] } = {}) {
  const root = document.createElement('div');
  document.body.replaceChildren(root);
  const canvas = { nodes: [...before, node], edges, regionRole: () => null };
  const form = new FlowConfig(root, {
    getCanvas: () => canvas,
    getFlowVariables: () => variables,
    onConfigChange: (id, patch) => { node.config = { ...node.config, ...patch }; },
  });
  form.show(node, template(node.type));
  await settle();
  // happy-dom upgrades a select before its options are parsed and loses the notice of them when the disclosure moves it.
  root.querySelectorAll('tf-select').forEach((select) => select._onLightMutation());
  return root;
}

// No server behind the form unless a test puts one there.
beforeEach((t) => t.mock.method(ApiBinary, 'action', async () => ({ payload: {} })));

const change = (el, value) => {
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
};

test('suggested fields are the ones the message has at that point of the flow', () => {
  const known = { paths: [['pacjent'], ['pacjent', 'wiek']], headers: ['x-source'], read: true };
  const gate = { id: 'gate', type: 'condition', config: {} };
  const publish = { id: 'out', type: 'bus_publish', config: {} };
  const reshape = { id: 'map', type: 'bus_transform', config: { expression: "{'kod': payload.kod, 'x': {'y': 1}, \"nr\": size('a,b')}" } };
  const model = { id: 'llm', type: 'llm', config: {} };
  const fieldsAt = (nodes, edges, variables) => dotted(messageFields(messageOrigin('gate', [...nodes, gate], edges), known, variables));

  assert.deepEqual(fieldsAt([consume(), publish], [edge('in', 'out'), edge('out', 'gate')], ['prog']),
    ['payload', 'payload.pacjent', 'payload.pacjent.wiek', 'meta.bus_key', 'meta.bus_headers.x-source', 'meta.bus_topic', 'vars.prog']);
  assert.deepEqual(fieldsAt([consume(), reshape], [edge('in', 'map'), edge('map', 'gate')]),
    ['payload', 'payload.kod', 'payload.x', 'payload.nr', 'meta.bus_key', 'meta.bus_headers.x-source', 'meta.bus_topic']);
  assert.deepEqual(fieldsAt([consume({ batch_size: 10 })], [edge('in', 'gate')]), ['payload', 'meta.bus_batch_count', 'meta.bus_topic']);
  assert.deepEqual(fieldsAt([model], [edge('llm', 'gate')]), ['payload'], 'an answer of a model is text');
  assert.deepEqual(fieldsAt([consume()], []), [], 'an unconnected block receives nothing');
});

test('fields are read out of messages and of the topic pattern', () => {
  const paths = (list) => list.map((path) => path.join('.'));
  assert.deepEqual(paths(jsonPaths({ kod: 'K', pacjent: { wiek: 71 }, wyniki: [{ nr: 1 }], tagi: ['a'] })),
    ['kod', 'pacjent', 'pacjent.wiek', 'wyniki', 'wyniki.0.nr', 'tagi']);
  assert.deepEqual(paths(schemaPaths({
    properties: { kod: { type: 'string' }, pacjent: { $ref: '#/$defs/osoba' }, wyniki: { type: 'array', items: { properties: { nr: {} } } } },
    $defs: { osoba: { properties: { wiek: {} } } },
  })), ['kod', 'pacjent', 'pacjent.wiek', 'wyniki', 'wyniki.0.nr']);
  assert.equal(celPath(['payload', 'kod-badania', '0', 'opis']), "payload['kod-badania'][0].opis");
  assert.deepEqual(literalKeys('payload.kod'), []);
});

test('the form offers every comparison the server knows, in words', async () => {
  const root = await openForm({ id: 'gate', type: 'condition', config: { field: 'payload.kwota', operator: '>', value: 100 } });
  const adapter = readFileSync(new URL('../../../../src/flow_engine/node_adapters/condition.rs', import.meta.url), 'utf8');
  for (const { value, label_key: key } of JSON.parse(templateSchema('condition')).properties.operator.enum) {
    assert.ok(adapter.includes(`"${value}"`), `${value} is known to the block`);
    assert.notEqual(I18n.t(key), key, `${value} has a name`);
  }
  const picker = root.querySelector('[data-condition="operator"]');
  assert.equal(picker.value, 'gt', 'an older spelling is recognised');
  assert.equal(picker.querySelectorAll('option').length, 14);
  assert.equal(root.querySelector('[data-condition="value"]').getAttribute('value'), '100');
});

const board = { templates: new Map([['condition', template('condition')]]), _paramsSchema: FlowCanvas.prototype._paramsSchema, _renderSettingRow: (caption, value) => `[${caption}: ${value}]` };
const missing = (node) => FlowCanvas.prototype._missingRequired.call(board, node);
const card = (node) => FlowCanvas.prototype._renderNodeSummary.call(board, node);

test('an expression written in the form completes the block and is what its card tells', async () => {
  const node = { id: 'gate', type: 'condition', config: { field: '', operator: 'equals', value: '' } };
  const root = await openForm(node, { before: [consume()], edges: [edge('in', 'gate')] });
  assert.deepEqual(missing(node), ['Field']);
  const expression = root.querySelector('[data-bind="expression"]');
  assert.equal(expression.getAttribute('placeholder'), "payload == 'ok'", 'an example names a field this flow has');

  change(expression, 'payload.kwota > 100');
  assert.deepEqual(missing(node), []);
  assert.equal(card(node), '[CEL expression: payload.kwota > 100]');
});

test('a value is asked for only when the comparison needs one', async () => {
  const node = { id: 'gate', type: 'condition', config: { field: 'payload', operator: 'gt', value: '' } };
  const root = await openForm(node);
  assert.deepEqual(missing(node), ['Value']);
  for (const operator of ['matches', 'contains', 'not_contains', 'starts_with']) {
    change(root.querySelector('[data-condition="operator"]'), operator);
    assert.deepEqual(missing(node), ['Value'], operator);
    assert.equal(root.querySelector('[data-condition="value"]').getAttribute('label'), 'Value *', operator);
  }
  change(root.querySelector('[data-condition="value"]'), '^alarm');
  assert.deepEqual(missing(node), []);
  change(root.querySelector('[data-condition="operator"]'), 'is_empty');
  assert.ok(!root.querySelector('[data-condition="value"]'));
  assert.equal(card(node), '[Field: payload][Operator: is empty]');
});

test('an operator the server does not know leaves the block unfinished', () => {
  const block = (config) => ({ id: 'gate', type: 'condition', config: { field: 'payload', value: 'x', ...config } });
  assert.deepEqual(missing(block({ operator: 'sounds_like' })), ['Operator']);
  assert.deepEqual(missing(block({ operator: 5 })), ['Operator']);
  assert.deepEqual(missing(block({ operator: 'neq' })), []);
  assert.deepEqual(missing(block({ operator: 'sounds_like', expression: 'payload == 1' })), []);
});

test('the fields of recent messages are read when the author asks', async (t) => {
  const asked = [];
  t.mock.method(ApiBinary, 'action', async (kind, request) => {
    asked.push(kind);
    if (kind === 'busTopicDetailRequest') return { payload: { TopicDetailResponse: { topic: { schemaId: null }, partitions: [{ partition: 0, earliestOffset: 0, highWatermark: 9 }] } } };
    assert.deepEqual(request.fromOffsets, [{ partition: 0, offset: 4 }]);
    return { payload: { MessagesBrowseResponse: { result: { records: [
      { payloadPreview: [...new TextEncoder().encode('{"kod":"K"')], headers: [] },
      { payloadPreview: [...new TextEncoder().encode('{"kwota":150}')], headers: [{ key: 'zrodlo' }, { key: 'tf.correlation_id' }] },
    ] } } } };
  });
  const node = { id: 'gate', type: 'condition', config: { field: '', operator: 'equals', value: '' } };
  const root = await openForm(node, { before: [consume({ topic: 'platnosci' })], edges: [edge('in', 'gate')] });
  assert.ok(!asked.includes('busMessagesBrowseRequest'), 'opening the form reads no message');
  root.querySelector('[data-action="read-fields"]').click();
  await settle();
  await settle();
  const suggested = root.querySelector('[data-role="field-options"]').options.map((o) => o.value);
  assert.deepEqual(suggested, ['payload', 'payload.kwota', 'meta.bus_key', 'meta.bus_headers.zrodlo', 'meta.bus_topic']);
});

test('a refused save names the block and what to do', () => {
  const text = explainServiceAccountError('protocol error bad_request: flow validation failed: node \'gate\': x [sa:condition_value {"node":"Pilne?","value":"7,5"}]');
  assert.equal(text, 'Block "Pilne?": "7,5" is neither a number nor a date. Type a number with a dot, e.g. 7.5, or a date, e.g. 2026-12-31.');
});
