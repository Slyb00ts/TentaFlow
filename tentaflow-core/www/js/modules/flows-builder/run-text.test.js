// ===== File: modules/flows-builder/run-text.test.js - what a run started from the editor may send and what it may call a success =====
//
// A refusal of data protection must never look like a success, a failure must show no content, and
// the text goes out once per consent, only to the version the author has on screen.

import '../tentabus/_test-setup.js';
import { createHash } from 'node:crypto';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { window } = globalThis;
globalThis.CSS = window.CSS;
globalThis.Document = window.Document;

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { FlowCanvas } = await import('./canvas.js');
const { handlesRefusal, openFlowRun, runBlocker, runOutcome } = await import('./run-text.js');

const PORTS = [
  ['trigger', [], ['text', 'audio']],
  ['data_protection', ['in'], ['full', 'review', 'blocked']],
  ['bus_publish', ['in'], ['full']],
  ['output', ['text', 'other'], ['full']],
];

/** The JSON the editor saves for a flow whose blocks are joined as `links` say. */
function savedGraph(links) {
  const canvas = new FlowCanvas(document.createElement('div'), {});
  canvas.setTemplates(PORTS.map(([nodeType, inputPorts, outputPorts]) => ({ nodeType, inputPorts, outputPorts })));
  canvas.setData(PORTS.map(([type], i) => ({ id: type, type, position: { x: i * 300, y: 0 }, config: {} })), []);
  for (const link of links) assert.notEqual(canvas.connectNodes(...link), false);
  const { nodes, edges } = canvas.getData();
  return JSON.stringify({ nodes, edges });
}

const publish = [['data_protection', 'bus_publish'], ['bus_publish', 'output', 'full', 'text']];
const graph = savedGraph([['trigger', 'data_protection', 'text'], ...publish]);

test('the graph the editor saves is recognised as a flow that takes a text', () => {
  assert.equal(runBlocker({ status: 'active', flow_json: graph }), null);
  assert.equal(runBlocker({ status: 'draft', flow_json: graph }), 'inactive');
  assert.equal(runBlocker({ status: 'active', flow_json: savedGraph([['trigger', 'data_protection', 'audio'], ...publish]) }), 'no_text');
  assert.equal(handlesRefusal(graph), false);
  assert.equal(handlesRefusal(savedGraph([['trigger', 'data_protection', 'text'], ['data_protection', 'output', 'review', 'other']])), true);
});

test('a refusal or a failure is never a success and carries no content', () => {
  const secret = 'Jan Kowalski';
  const refused = [
    { finishReason: 'error', error: 'data_protection.residual_data', text: secret },
    { finishReason: 'error', error: `node x: data protection blocked the operation (secret): ${secret}`, text: secret },
    // The author wired the refusal, so the run itself ends well.
    { finishReason: 'stop', error: null, text: '{"case_id":"9b1deb4d","reason":"residual_data"}' },
  ];
  for (const end of refused) {
    const { state, message, text } = runOutcome(end, { streamed: secret, ownPath: true });
    assert.deepEqual([state, text], ['refused', '']);
    assert.ok(message && !message.includes(secret) && !message.includes('9b1deb4d'));
  }
  const failures = [
    ['failed', { finishReason: 'error', error: `stream error: ${secret}` }],
    ['failed', {}],
    ['cancelled', { finishReason: 'cancelled' }],
    ['lost', { _variant: 'StreamBody.Closed' }],
    // The server itself does not know how the run ended.
    ['lost', { finishReason: 'error', error: 'flow.outcome_lost: the run ended without reporting its result' }],
    ['changed', { finishReason: 'error', error: 'flow.changed: flow f is not the saved graph that was confirmed' }],
  ];
  for (const [expected, end] of failures) {
    const { state, message, text } = runOutcome({ text: secret, ...end }, { streamed: secret });
    assert.deepEqual([state, text], [expected, '']);
    assert.ok(!message.includes(secret));
  }
  // What a refusal branch turned the case into cannot be told from an answer.
  assert.equal(runOutcome({ finishReason: 'stop', text: 'ok' }, { ownPath: true }).state, 'own_path');
  assert.equal(runOutcome({ finishReason: 'stop', text: 'ok' }).state, 'done');
});

test('a text goes out once per consent, bound to the graph on screen', async () => {
  const sent = [];
  let onEnd;
  ApiBinary.one = async () => ({ orgPermissions: [] });
  ApiBinary.subscribe = async (_kind, payload, handlers) => { sent.push(payload); onEnd = handlers.onEnd; return () => {}; };
  const settle = () => new Promise((resolve) => { setTimeout(resolve, 20); });

  const win = openFlowRun({ flow: { id: 'f', name: 'Ochrona', flow_json: graph } });
  const input = win.querySelector('[data-role="input"] textarea');
  input.value = '{\n  "a": 1\n}';
  input.dispatchEvent(new window.Event('input', { bubbles: true }));
  const submit = win.querySelector('[data-role="submit"] button');
  const consent = () => win.querySelector('[data-role="consent"] .tf-checkbox-label').click();

  submit.click();
  await settle();
  assert.equal(sent.length, 0, 'no consent');

  consent();
  submit.click();
  submit.click();
  for (let i = 0; i < 200 && !sent.length; i++) await settle();
  await settle();
  assert.deepEqual(sent.map(({ flowId, text, graphSha256 }) => [flowId, text, graphSha256]),
    [['f', '{\n  "a": 1\n}', createHash('sha256').update(graph).digest('hex')]]);
  onEnd({ finishReason: 'stop', text: 'wynik' });
  await settle();
  submit.click();
  await settle();
  assert.equal(sent.length, 1, 'one consent, one run');
  win.close(true);
});
