// ===== File: protocol/profiling-wire.test.js - the requests of measuring a server through the real wasm codec =====
//
// A field the wire does not know is refused by the schema encoder, so a request
// that comes back whole is one the server can read.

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

const scope = { sources: 63, gpuTargets: 'all', cpuSamplingHz: 99, target: { pid: 41 }, durationSeconds: 30, label: 'evening' };

test('a measurement can restart a service, and need not', { skip }, () => {
  const start = { nodeId: 'n1', scope, label: 'evening', elevationPassword: 'made up' };
  const whole = JSON.stringify(sent('profilingStartRequest', { ...start, restartService: 5 }));
  assert.match(whole, /"restart_?[sS]ervice":5/);
  assert.match(whole, /"label":"evening"/);
  assert.match(JSON.stringify(sent('profilingStartRequest', start)), /"restart_?[sS]ervice":null/);
});

test('programs are installed by their ids', { skip }, () => {
  const body = JSON.stringify(sent('profilingInstallRequest', { nodeId: 'n1', programs: ['perf', 'nsys'], elevationPassword: 'made up' }));
  assert.match(body, /"programs":\["perf","nsys"\]/);
  assert.match(body, /InstallRequest/);
});
