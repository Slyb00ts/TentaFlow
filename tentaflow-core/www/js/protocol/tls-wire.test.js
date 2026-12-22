// ===== File: protocol/tls-wire.test.js - the certificate requests through the real wasm codec =====
//
// A payload whose shape the schema does not know is refused by the encoder, so
// this is where the two ends of Settings -> TLS are held together.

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

function sent(kind, ...args) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, ...args));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

test('a certificate and its key arrive as they were read', { skip }, () => {
  const body = sent('tlsCertificateSetRequest', { certPem: 'CERT ą', keyPem: 'KEY' });
  assert.equal(body._variant, 'TlsCertificateSetRequestBody');
  assert.equal(body.certPem, 'CERT ą');
  assert.equal(body.keyPem, 'KEY');
});

test('going back to the automatic one and asking for the state carry nothing', { skip }, () => {
  assert.equal(sent('tlsCertificateResetRequest')._variant, 'TlsCertificateResetRequest');
  assert.equal(sent('tlsStatusRequest')._variant, 'TlsStatusRequest');
});
