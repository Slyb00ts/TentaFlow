// ===== File: protocol/flow-trial-wire.test.js - a trial of a flow and its commands through the real wasm codec =====

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is absent - build tentaflow-core once to generate the glue';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

function sent(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

test('a trial says that it stops before every block, a plain run does not', { skip }, () => {
  const run = { flowId: 'f', graphSha256: 'a'.repeat(64), text: 'x' };
  assert.equal(sent('flowInvokeRequest', { ...run, stepwise: true }).stepwise, true);
  assert.ok(!sent('flowInvokeRequest', run).stepwise);
});

test('a command names the trial, and the block only when it lets one go', { skip }, () => {
  const next = sent('flowTrialRequest', { runId: 'r', command: 'Next', nodeId: 'b' });
  assert.equal(next._variant, 'FlowTrialBody.Request');
  assert.equal(next.runId, 'r');
  assert.match(JSON.stringify(next.command), /Next.*"b"/);
  assert.match(JSON.stringify(sent('flowTrialRequest', { runId: 'r', command: 'Stop' }).command), /Stop/);
});
