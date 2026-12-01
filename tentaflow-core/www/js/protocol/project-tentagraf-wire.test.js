// ============ File: protocol/project-tentagraf-wire.test.js - TentaGraf status and build requests on the CBOR wire ============

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'Build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

function request(name, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[name](17, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

test('the TentaGraf status request names the project', { skip }, () => {
  const status = request('projectStudioTentaGrafStatusRequest', { projectId: 'p1' });
  assert.equal(status._variant, 'ProjectStudioBody.TentaGrafStatusRequest');
  assert.equal(status.projectId, 'p1');
});

test('a TentaGraf build carries its scope verbatim', { skip }, () => {
  for (const scope of ['missing', 'failed', 'all', 'reembed']) {
    const build = request('projectStudioTentaGrafBuildRequest', { projectId: 'p1', scope });
    assert.equal(build._variant, 'ProjectStudioBody.TentaGrafBuildRequest');
    assert.equal(build.projectId, 'p1');
    assert.equal(build.scope, scope);
  }
});
