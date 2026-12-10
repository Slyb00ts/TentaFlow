// =============================================================================
// File: modules/tentabus/bridge-model.test.js
// Description: The bridge model: state filters, blockers, the refusal codes,
// the UI draft to config mapping (PLAN-M5-MOSTKI.md 16.7), the loop rule,
// route ids on update and the lock rules of a bridge's key and consumers.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
const M = await import('./bridge-model.js');

const bridge = (o) => ({ bridgeId: 'b1', name: 'mqtt-a', kind: 'mqtt', enabled: true, state: 'running', address: 'h:1883', extraHosts: 0, routesOut: 1, routesIn: 0, keyUid: 'K1', ...o });

test('connection draft maps to endpoint, tls and auth; secrets stay out', () => {
  const d = M.newConnectionDraft();
  Object.assign(d, { host: 'mqtt.local', port: '8883', version: 'v5', security: 'mutual', certPem: 'CERT', caPem: 'CA', login: 'external', keepaliveS: '60' });
  d.secrets.clientKeyPem = 'KEY';
  const s = M.connectionSections(d);
  assert.deepEqual(s.endpoint, { hosts: ['mqtt.local'], port: 8883, version: 'v5', keepalive_s: 60 });
  assert.deepEqual(s.tls, { mode: 'mutual', ca_pem: 'CA', client_cert_pem: 'CERT' });
  assert.deepEqual(s.auth, { mechanism: 'external' });
  assert.equal(JSON.stringify(s).includes('KEY'), false);
  assert.deepEqual(M.draftSecrets(d), [{ name: 'client_key_pem', value: 'KEY' }]);
});

// ---------------------------------------------------------------------------
// RabbitMQ (AMQP 0-9-1)
// ---------------------------------------------------------------------------

