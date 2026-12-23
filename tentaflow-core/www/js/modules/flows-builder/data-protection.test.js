// ===== File: modules/flows-builder/data-protection.test.js - when the editor warns that protected data goes to another model or topic than the approved one =====
//
// The warning must name a real mismatch and stay silent about everything that is
// only known at run time, because such flows are valid.

import '../tentabus/_test-setup.js';
import { mock, test } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { loadOptions, referenceName, resetReferences } = await import('./references.js');
const { protectionMismatches, protectionPatch } = await import('./data-protection.js');
const { topicNote, topicSuggestions } = await import('./bus-topic.js');
const { FlowConfig } = await import('./config.js');

const GUID = '3f2b8c1e-5a47-4d09-9b1c-7e6f5a4d3c2b';
const LISTS = {
  modelListRequest: [
    { modelName: 'lab-echo', displayName: 'Odbiornik kontrolny', engineId: 'ollama', category: 'llm' },
    { modelName: 'other', displayName: 'Inny model', engineId: 'vllm', category: 'llm' },
  ],
  modelAliasListRequest: [
    { alias: 'main', targetModel: 'other', fallbackTargets: '["lab-echo"]', isActive: true },
    { alias: 'strict', targetModel: 'other', fallbackTargets: null, isActive: true },
  ],
  appsListRequest: [
    { packageId: 'tentabus', addonId: 'bus-1', title: 'Magistrala', enabled: true },
    { packageId: 'tentabus', addonId: 'bus-2', title: 'Druga', enabled: true },
  ],
};

async function load(...sources) {
  resetReferences();
  ApiBinary.list = async (request) => LISTS[request];
  ApiBinary.one = async () => ({ kind: 'test' });
  ApiBinary.action = async (_request, { instanceId }) => ({
    payload: { TopicListResponse: { topics: instanceId === 'bus-1' ? [{ name: 'wyniki', environment: 'test' }, { name: 'alarmy', environment: 'prod' }] : [] } },
  });
  for (const [source, category] of sources) await loadOptions(source, category);
}

function link(guard, receiver, port = 'full') {
  const nodes = [{ id: 'g', type: 'data_protection', config: guard }, { id: 'r', ...receiver }];
  const graph = { nodes, edges: [{ from_node: 'g', from_port: port, to_node: 'r', to_port: 'in' }] };
  const names = new Map([['g', 'Ochrona'], ['r', 'Odbiorca']]);
  return (id = 'r') => protectionMismatches(nodes.find((node) => node.id === id), graph, names);
}

test('a model other than the one allowed to restore data is reported by its readable name', async () => {
  await load(['models']);
  const guard = { mode: 'pseudonymize', target: 'lab-echo' };
  const seen = (config, port) => link(guard, { type: 'llm', config }, port)().found;

  const [warning] = seen({ model: 'other' });
  assert.match(warning.text, /Odbiornik kontrolny \(ollama\).*Inny model \(vllm\)/);
  assert.deepEqual(warning.fix.patch, { model: 'lab-echo' });
  assert.equal(seen({ model: 'strict' }).length, 1);
  // From the protection block the same thing is told, but the other block is not changed from there.
  assert.equal(link(guard, { type: 'llm', config: { model: 'other' } })('g').found[0].fix, null);

  // The same model, an alias that can lead to it, and a model known only at run time.
  for (const config of [{ model: 'lab-echo' }, { model: 'main' }, {}, { model: 'other', input_mapping: { model: 'vars.m' } }]) {
    assert.deepEqual(seen(config), [], JSON.stringify(config));
  }
  assert.deepEqual(seen({ model: 'other' }, 'meta'), []);
  assert.deepEqual(link({ mode: 'detect' }, { type: 'llm', config: { model: 'other' } })().found, []);
});

test('nothing is claimed about an alias while the lists that explain it are not there', async () => {
  await load();
  const check = link({ mode: 'pseudonymize', target: 'lab-echo' }, { type: 'llm', config: { model: 'main' } });
  assert.deepEqual(check(), { found: [], pending: ['models'] });
});

test('a fixed topic outside the approved destination is reported, a computed one is not', async () => {
  await load(['bus_instances']);
  const guard = { mode: 'anonymize', profile: 'bus', scope: 'bus-1', target: 'wyniki', purpose: 'p' };
  const seen = (config, from = guard) => link(from, { type: 'bus_publish', config })().found;

  const [warning] = seen({ instance_id: 'bus-1', topic: 'alarmy' });
  assert.match(warning.text, /Magistrala · alarmy.*Magistrala · wyniki/);
  assert.deepEqual(warning.fix.patch, { instance_id: 'bus-1', topic: 'wyniki' });
  assert.equal(seen({ instance_id: 'bus-2', topic: 'wyniki' }).length, 1);
  assert.equal(seen({ instance_id: 'bus-1', topic: 'wyniki' }, { ...guard, profile: 'training', scope: 'd', target: 'rust' })[0].fix, null);

  assert.deepEqual(seen({ instance_id: 'bus-1', topic: 'wyniki' }), []);
  assert.deepEqual(seen({ instance_id: 'bus-1' }), []);
  assert.deepEqual(seen({ instance_id: 'bus-1', topic: 'alarmy', input_mapping: { topic: 'vars.t' } }), []);
});

test('a service other than the approved one is reported, and the approved address follows the chosen service', async () => {
  await load();
  const services = [['lab', 'Laboratorium', 'https://lab.example.test'], ['reg', 'Rejestr', 'https://rejestr.example.test']];
  ApiBinary.action = async () => ({ services: services.map(([serviceId, name, baseUrl]) => ({ serviceId, name, baseUrl, enabled: true })) });
  await loadOptions('external_services');
  const guard = { mode: 'anonymize', profile: 'external_service', scope: 'lab', target: 'https://lab.example.test', purpose: 'p' };
  const seen = (config, from = guard) => link(from, { type: 'external_service', config })().found;

  const [warning] = seen({ service_id: 'reg' });
  assert.match(warning.text, /Rejestr.*Laboratorium · https:\/\/lab\.example\.test/);
  assert.deepEqual(warning.fix.patch, { service_id: 'lab' });
  assert.deepEqual([seen({ service_id: 'lab' }), seen({})], [[], []]);
  // Content anonymized for a topic has no approval for a service, and no service can be proposed.
  assert.equal(seen({ service_id: 'lab' }, { ...guard, profile: 'bus', scope: 'bus-1', target: 'wyniki' })[0].fix, null);

  assert.deepEqual(protectionPatch(guard, { scope: 'reg' }), { scope: 'reg', target: 'https://rejestr.example.test' });
  assert.deepEqual(protectionPatch({ ...guard, profile: 'bus', scope: 'bus-1' }, { scope: 'bus-2' }), { scope: 'bus-2' });
});

test('the approved topic leads the list, and a typed name is only commented on', async () => {
  await load(['bus_topics', 'bus-1']);
  const node = { id: 'r', type: 'bus_publish', config: { instance_id: 'bus-1' } };
  const graph = {
    nodes: [{ id: 'g', type: 'data_protection', config: { mode: 'anonymize', profile: 'bus', scope: 'bus-1', target: 'wyniki' } }, node],
    edges: [{ from_node: 'g', from_port: 'full', to_node: 'r', to_port: 'in' }],
  };
  assert.deepEqual(topicSuggestions(node, graph, 'bus-1').map((option) => option.value), ['wyniki', 'alarmy']);
  const note = (config) => topicNote({ instance_id: 'bus-1', ...config }, 'topic', 'instance_id');
  assert.equal(note({ topic: 'wyniki' }), '');
  // One of another environment stays on the list, not to be picked, with the reason, also when it is the approved one.
  assert.match(note({ topic: 'alarmy' }), /Produkcyjne.*Testowe/);
  graph.nodes[0].config.target = 'alarmy';
  const [approved, own] = topicSuggestions(node, graph, 'bus-1');
  assert.deepEqual([approved.value, approved.disabled, own.disabled], ['alarmy', true, undefined]);
  assert.match(approved.description, /^Produkcyjne - niedostępny/);
  assert.notEqual(note({ topic: 'nowy' }), note({ topic: 'nowy', create_if_missing: true }));
  assert.notEqual(note({ topic: 'nowy', input_mapping: { topic: 'vars.t' } }), note({ topic: 'nowy' }));
});

test('the form on the screen gets a list another form asked for, also after a failure and another instance', async () => {
  await load();
  const answers = [];
  ApiBinary.action = (_request, { instanceId }) => new Promise((resolve, reject) => {
    answers.push({ instanceId, reject, names: (...names) => resolve({ payload: { TopicListResponse: { topics: names.map((name) => ({ name })) } } }) });
  });
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
  const text = (properties) => ({ paramsSchema: { type: 'object', properties } });
  const topicBlock = text({ topic: { type: 'string', suggest: { source: 'bus_topics', of: 'instance_id' } } });
  const node = { id: 'r', type: 'bus_publish', config: { instance_id: 'bus-1', topic: 'wyniki' } };
  const root = document.body.appendChild(document.createElement('div'));
  const form = new FlowConfig(root, { getCanvas: () => ({ nodes: [node], edges: [], templates: new Map() }) });
  // The press and the click of one mouse click each draw the form.
  const open = () => { form.show(node, topicBlock); form.show(node, topicBlock); };
  const shown = () => [root.querySelector('[data-bind="topic"]').options.map((option) => option.value), root.querySelector('[data-role="suggest-note"]').textContent];

  open();
  answers[0].reject(new Error('offline'));
  await settle();
  assert.match(shown()[1], /Nie udało się wczytać/);
  open();
  answers[1].names('wyniki', 'alarmy');
  await settle();
  assert.deepEqual(shown(), [['alarmy', 'wyniki'], '']);

  node.config = { instance_id: 'bus-2', topic: 'wyniki' };
  form.refreshContext();
  answers[2].names('inny');
  await settle();
  assert.deepEqual(shown()[0], ['inny']);
  assert.deepEqual(answers.map((answer) => answer.instanceId), ['bus-1', 'bus-1', 'bus-2'], 'one request per opening');
  root.remove();
});

test('a profile this node cannot serve is explained, never offered nor replaced, and every opening asks anew', async () => {
  await load();
  mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  let rights = ['compliance.policy.manage'];
  let kind = 'test';
  let asked = [];
  const release = (scope, target) => ({ destination: 'bus', scope, target, purpose: 'p', recipient: 'r', format: 'text', enabled: true });
  const topics = ApiBinary.action;
  ApiBinary.one = async (request) => (request === 'authMeRequest' ? { orgId: 'o', orgPermissions: rights } : { kind });
  ApiBinary.action = async (request, fields) => {
    asked.push(fields.instanceId ?? 'policy');
    return request === 'busTopicListRequest' ? topics(request, fields)
      : { orgId: 'o', result: { Policy: { releases: [release('bus-1', 'wyniki'), release('bus-1', 'alarmy'), release('bus-off', 'x')], datasets: [], services: [] } } };
  };
  const apps = LISTS.appsListRequest;
  LISTS.appsListRequest = [...apps, { packageId: 'tentabus', addonId: 'bus-off', title: 'Stara', enabled: false }];

  const node = { id: 'g', type: 'data_protection', config: { mode: 'anonymize', profile: 'bus', scope: 'bus-1', target: 'alarmy', purpose: 'p' } };
  const root = document.body.appendChild(document.createElement('div'));
  const canvas = { nodes: [node], edges: [], templates: new Map(), _refreshReferenceRows() {} };
  const form = new FlowConfig(root, { getCanvas: () => canvas, onConfigChange: () => assert.fail('the saved choice was changed') });
  const open = async () => {
    asked = [];
    mock.timers.tick(60_000);
    form.show(node, { paramsSchema: { type: 'object', properties: {} } });
    await new Promise((resolve) => setTimeout(resolve, 20));
    return [...root.querySelectorAll('[data-release] option')].map((option) => [option.textContent, option.disabled, option.selected]);
  };
  const own = 'Magistrala · wyniki';
  const off = ['Stara (nieaktywne) · x', true, false];

  assert.deepEqual(await open(), [[own, false, false], ['Magistrala · alarmy (Produkcyjne - niedostępny na tym węźle)', false, true], off]);
  assert.match(root.querySelector('.fb-release').textContent, /Produkcyjne.*Testowe.*zostaje w bloku/);
  assert.deepEqual(asked, ['policy', 'bus-1'], 'an instance that is switched off is not asked');

  kind = 'prod';
  assert.deepEqual(await open(), [[`${own} (Testowe - niedostępny na tym węźle)`, true, false], ['Magistrala · alarmy', false, true], off]);
  rights = [];
  assert.deepEqual(await open(), []);
  assert.ok(!asked.includes('policy'), 'the policy is not asked for without the right to it');
  LISTS.appsListRequest = apps;
  mock.timers.reset();
  root.remove();
});

test('a model keeps its own name when nothing better is known, an id never shows', async () => {
  await load(['models']);
  assert.match(referenceName('models', 'main'), /main → Inny model/);
  assert.match(referenceName('models', 'removed-model'), /^removed-model /);
  assert.ok(!referenceName('models', GUID).includes(GUID));
  ApiBinary.list = async () => { throw new Error('offline'); };
  resetReferences();
  await loadOptions('models').catch(() => {});
  assert.equal(referenceName('models', 'lab-echo'), 'lab-echo');
  assert.ok(!referenceName('models', GUID).includes(GUID));
});
