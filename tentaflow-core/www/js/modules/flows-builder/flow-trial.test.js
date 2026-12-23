// ===== File: flows-builder/flow-trial.test.js - a flow run one block at a time tells what a block will do and stops with its window =====

import { I18n } from '../tentabus/_test-setup.js';
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

const { window } = globalThis;
for (const name of ['CSS', 'Document', 'ResizeObserver', 'MutationObserver']) globalThis[name] ??= window[name];
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { default: screen } = await import('../flows-builder.js');
const { sideOf, takenEdges, warningOf } = await import('./flow-trial.js');

const say = (key) => I18n.t(key);

const GRAPH = {
  nodes: [['t', 'trigger'], ['ask', 'condition'], ['send', 'bus_publish'], ['end', 'flow_result']].map(([id, type], i) => ({ id, type, label: id, config: type === 'bus_publish' ? { topic: 'wyniki' } : {}, position: { x: i * 300, y: 0 } })),
  edges: [['t', 'ask', 'text'], ['ask', 'send', 'true'], ['ask', 'end', 'false']].map(([from, to, port]) => ({ id: `${from}-${to}`, from_node: from, to_node: to, from_port: port, to_port: 'in' })),
};
const TEMPLATES = [['trigger', [], ['text']], ['condition', ['in'], ['true', 'false']], ['bus_publish', ['in'], ['full']], ['flow_result', ['in'], ['full']]]
  .map(([nodeType, inputPorts, outputPorts]) => ({ nodeType, label: nodeType, category: 'io', inputPorts, outputPorts, configSchema: '{}' }));

const settle = () => new Promise((resolve) => { setTimeout(resolve, 20); });
const until = async (ready) => { for (let i = 0; i < 200 && !ready(); i++) await settle(); assert.ok(ready(), String(ready)); };
let sent; let stream; let released;
ApiBinary.one = async (kind, payload) => {
  sent.push([kind, payload]);
  if (kind === 'flowDetailRequest') return { id: 'f', name: 'Wynik badania', status: 'active', graphJson: JSON.stringify(GRAPH) };
  if (kind === 'authMeRequest') return { orgPermissions: [] };
  return { policies: [] };
};
ApiBinary.list = async () => TEMPLATES;
ApiBinary.subscribe = async (kind, payload, handlers) => { sent.push([kind, payload]); stream = handlers; return () => { released += 1; }; };
const tell = (nodeId, state, more = {}) => stream.onChunk({ _variant: 'FlowInvokeChunk.TrialStep', runId: 'run-1', nodeId, together: [], state, effect: null, input: { text: '{"pilny":true}', cut: false, hidden: false }, output: null, ...more });
const commands = () => sent.filter(([kind]) => kind === 'flowTrialRequest').map(([, payload]) => payload);
const panel = () => document.querySelector('[data-role="config"]');
const press = (id) => panel().querySelector(`[data-act="trial"][data-id="${id}"] button`).click();
const tool = (act) => document.querySelector(`.os-tools [data-act="${act}"]`);

/** Opens the flow in the editor and starts it block by block, the way its author does. */
async function started() {
  [sent, stream, released] = [[], null, 0];
  document.body.innerHTML = `<main>${screen.render({ mode: 'flow' })}</main>`;
  await screen.mount({ flowId: 'f', mode: 'flow' });
  tool('run').querySelector('button').click();
  await until(() => document.querySelector('.fb-run textarea'));
  const field = document.querySelector('.fb-run [data-role="input"] textarea');
  field.value = 'LAB-1';
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
  for (const role of ['stepwise', 'consent']) document.querySelector(`.fb-run [data-role="${role}"] .tf-checkbox-label`).click();
  document.querySelector('[data-role="submit"] button').click();
  await until(() => stream);
  tell('t', 'ok');
  tell('ask', 'waiting');
  await settle();
}

afterEach(async () => { await screen.unmount(); document.body.replaceChildren(); });

test('a block goes only when its author lets it, and what is run cannot be changed meanwhile', async () => {
  await started();
  await until(() => !document.querySelector('.fb-run'));
  const [, run] = sent.find(([kind]) => kind === 'flowInvokeRequest');
  assert.deepEqual([run.stepwise, run.text], [true, 'LAB-1']);
  assert.equal(screen._state.canvas.readOnly, true);
  assert.deepEqual([tool('save').hidden, tool('run').hidden, tool('trial').hidden], [true, true, false]);
  assert.ok(!panel().querySelector('.os-note'), 'a condition does nothing outside the run');
  assert.deepEqual([...panel().querySelectorAll('.os-props :is(dt, dd)')].map((cell) => cell.textContent), ['pilny', 'Tak']);
  assert.equal(commands().length, 0);

  press('next');
  assert.deepEqual(commands(), [{ runId: 'run-1', command: 'Next', nodeId: 'ask' }]);
  tell('ask', 'ok', { output: { text: '{"pilny":true}', cut: false, hidden: false } });
  tell('end', 'skipped');
  tell('send', 'waiting', { effect: 'sends' });
  assert.equal(panel().querySelector('.os-note').textContent, 'Ten blok naprawdę wyśle wiadomość do topiku „wyniki”.');
  const { visitedNodeIds, takenEdgeIds, nodes } = screen._state.canvas.runtimeOverlay;
  assert.deepEqual([[...visitedNodeIds], [...takenEdgeIds], nodes.get('send').tone, nodes.has('end')], [['t', 'ask'], ['t-ask', 'ask-send'], 'active', false]);

  press('show:ask');
  assert.equal(panel().querySelector('h2').textContent, 'ask');
  press('back');
  press('finish');
  assert.equal(commands().at(-1).command, 'Finish');
  stream.onEnd({ _variant: 'FlowInvokeEndBody', finishReason: 'stop', text: 'wysłano' });
  await until(() => tool('trial-end').hidden === false);
  assert.equal(panel().querySelector('[data-side] textarea').value, 'wysłano');
  panel().querySelector('[data-act="trial-end"] button').click();
  assert.deepEqual([screen._state.canvas.readOnly, screen._state.canvas.runtimeOverlay, tool('run').hidden], [false, null, false]);
});

test('a trial that is left is let go of, and one that is stopped or forgotten says that nothing more ran', async () => {
  await started();
  tool('trial').querySelector('button').click();
  assert.deepEqual(commands().map(({ command }) => command), ['Stop']);
  stream.onEnd({ _variant: 'FlowInvokeEndBody', finishReason: 'cancelled', error: 'cancelled' });
  await until(() => panel().textContent.includes(say('flow_run.state.stopped')));
  await screen.unmount();

  await started();
  stream.onEnd({ _variant: 'FlowInvokeEndBody', finishReason: 'cancelled', error: 'flow.trial_forgotten: nobody went on with the trial' });
  await until(() => panel().textContent.includes(say('flow_run.state.forgotten')));
  await screen.unmount();

  await started();
  assert.equal(released, 0);
  await screen.unmount();
  assert.equal(released, 1, 'the server stops what nobody watches');
});

test('a change of the language draws the trial again and the run goes on', async () => {
  await started();
  await I18n.setLanguage('en');
  try {
    await screen.unmount();
    document.body.innerHTML = `<main>${screen.render({ mode: 'flow' })}</main>`;
    await screen.mount({ flowId: 'f', mode: 'flow' });
    assert.deepEqual([released, tool('trial').hidden, panel().querySelector('h2').textContent], [0, false, 'ask']);
    press('next');
    assert.equal(commands().at(-1).command, 'Next');
  } finally { await I18n.setLanguage('pl'); }
});

test('a warning names what the block does and never calls an unknown block harmless', () => {
  const step = (effect, together = []) => ({ effect, together });
  assert.equal(warningOf(step(null), { type: 'llm' }), '');
  assert.equal(warningOf(step('writes'), { type: 'document_create' }), say('flow_trial.does.file'));
  assert.equal(warningOf(step('calls'), { type: 'external_service' }), say('flow_trial.does.service'));
  for (const type of ['addon.mail.send', 'nowy_blok']) assert.equal(warningOf(step('unknown'), { type }), say('flow_trial.does.unknown'));
  assert.equal(warningOf(step('writes'), { type: 'nowy_blok' }), say('flow_trial.does.unknown'));
  assert.equal(warningOf(step('runs', ['b']), { type: 'condition' }), say('flow_trial.does.steps'));
});

test('hidden content is named as hidden and a way nobody can be sure of is not drawn', () => {
  assert.match(sideOf({ text: '', cut: false, hidden: true }).html, new RegExp(say('flow_trial.hidden')));
  // One way of the condition leads to `end` straight, the other through `send`.
  const edges = [...GRAPH.edges, { id: 'send-end', from_node: 'send', to_node: 'end', from_port: 'full', to_port: 'in' }];
  const all = new Set(['t', 'ask', 'send', 'end']);
  assert.deepEqual([...takenEdges(edges, all, all)], ['t-ask', 'ask-send', 'send-end']);
});
