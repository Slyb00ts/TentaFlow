// =============================================================================
// File: protocol/tentabus-m5-bridge-wire.test.js
// Description: The TentaBus M5-0e bridge wire through the REAL glue
//       (www/js/protocol/wasm_glue*): every request builder puts the exact
//       `BusBody` the server decodes on the wire - the open sections of a
//       bridge as JSON text (an object is turned into text, text passes
//       through), the secret as `{ value }` and nowhere else.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
if (!existsSync(artifact) && process.env.CI) {
  throw new Error('wasm_glue_bg.wasm is absent in CI: build tentaflow-core before `npm test`, the wire tests would otherwise be skipped silently');
}
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is absent - build tentaflow-core once to generate the glue (CI fails here instead of skipping)';
if (skip) console.warn(`SKIPPED ${new URL(import.meta.url).pathname.split('/').pop()}: ${skip}`);
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
}

function readCbor(bytes) {
  let pos = 0;
  const arg = (info) => {
    if (info < 24) return info;
    const width = { 24: 1, 25: 2, 26: 4, 27: 8 }[info];
    let n = 0n;
    for (let i = 0; i < width; i += 1) n = (n << 8n) | BigInt(bytes[pos + i]);
    pos += width;
    return n <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(n) : n;
  };
  const item = () => {
    const first = bytes[pos];
    pos += 1;
    const major = first >> 5;
    const info = first & 0x1f;
    if (major === 7) return { 20: false, 21: true, 22: null }[info];
    const n = arg(info);
    if (major === 0) return n;
    if (major === 1) return -1 - n;
    if (major === 2 || major === 3) {
      const slice = bytes.slice(pos, pos + n);
      pos += n;
      return major === 2 ? slice : new TextDecoder().decode(slice);
    }
    if (major === 4) return Array.from({ length: n }, item);
    const out = {};
    for (let i = 0; i < n; i += 1) {
      const key = item();
      out[key] = item();
    }
    return out;
  };
  return item();
}

function sent(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return readCbor(envelope.body).BusBody;
  } finally {
    envelope.free();
  }
}

const INSTANCE = 'tentabus-00000001';
const ROUTE = {
  direction: 'out', topic: 'orders.created', external: { exchange: 'orders' }, mapping: { format: 'json' },
};
const CONFIG = {
  name: 'plant-mqtt', kind: 'mqtt', environment: 'prod',
  endpoint: { hosts: ['broker.example'], port: 8883 }, tls: { mode: 'server' }, auth: { username: 'svc' },
  routes: [ROUTE],
};

test('the read requests carry the instance and the bridge', { skip }, () => {
  assert.deepEqual(sent('busBridgeListRequest', { instanceId: INSTANCE }), { instance_id: INSTANCE, payload: { BridgeListRequest: {} } });
  assert.deepEqual(sent('busBridgeGetRequest', { instanceId: INSTANCE, bridgeId: 'b1' }).payload, { BridgeGetRequest: { bridge_id: 'b1' } });
  assert.deepEqual(
    sent('busBridgeStatusRequest', { instanceId: INSTANCE, bridgeId: 'b1', includeHistory: true }).payload,
    { BridgeStatusRequest: { bridge_id: 'b1', include_history: true, include_journal: false } },
  );
  assert.throws(() => codec.encode.busBridgeListRequest(1, {}), /instanceId/);
});

test('a configuration turns its open sections into JSON text and keeps text as it is', { skip }, () => {
  const created = sent('busBridgeCreateRequest', { instanceId: INSTANCE, config: CONFIG, confirmUnencrypted: false }).payload.BridgeCreateRequest;
  assert.equal(created.confirm_unencrypted, false);
  assert.equal(created.config.name, 'plant-mqtt');
  assert.deepEqual(JSON.parse(created.config.endpoint_json), { hosts: ['broker.example'], port: 8883 });
  assert.deepEqual(JSON.parse(created.config.tls_json), { mode: 'server' });
  assert.equal(created.config.limits_json, '');
  const route = created.config.routes[0];
  assert.equal(route.route_id, '');
  assert.equal(route.enabled, true);
  assert.deepEqual(JSON.parse(route.external_json), { exchange: 'orders' });
  assert.equal(route.loop_guard_json, '');

  const text = sent('busBridgeUpdateRequest', {
    instanceId: INSTANCE, bridgeId: 'b1', expectedUpdatedAtMs: 55, confirmUnencrypted: true,
    config: { ...CONFIG, endpoint: '{"hosts":["x"]}', routes: [] },
  }).payload.BridgeUpdateRequest;
  assert.equal(text.config.endpoint_json, '{"hosts":["x"]}');
  assert.equal(text.expected_updated_at_ms, 55);
  assert.equal(text.confirm_unencrypted, true);
  assert.deepEqual(text.config.routes, []);
});

test('the route, delete, enable and secret requests name exactly their fields', { skip }, () => {
  const set = sent('busBridgeRouteSetRequest', { instanceId: INSTANCE, bridgeId: 'b1', route: { ...ROUTE, routeId: 'r1', enabled: false }, expectedUpdatedAtMs: 9 }).payload.BridgeRouteSetRequest;
  assert.equal(set.route.route_id, 'r1');
  assert.equal(set.route.enabled, false);
  assert.equal(set.expected_updated_at_ms, 9);
  assert.deepEqual(
    sent('busBridgeRouteRemoveRequest', { instanceId: INSTANCE, bridgeId: 'b1', routeId: 'r1', expectedUpdatedAtMs: 9 }).payload,
    { BridgeRouteRemoveRequest: { bridge_id: 'b1', route_id: 'r1', expected_updated_at_ms: 9 } },
  );
  assert.deepEqual(
    sent('busBridgeDeleteRequest', { instanceId: INSTANCE, bridgeId: 'b1', confirmName: 'plant-mqtt' }).payload,
    { BridgeDeleteRequest: { bridge_id: 'b1', confirm_name: 'plant-mqtt' } },
  );
  assert.deepEqual(
    sent('busBridgeSetEnabledRequest', { instanceId: INSTANCE, bridgeId: 'b1', enabled: false }).payload,
    { BridgeSetEnabledRequest: { bridge_id: 'b1', enabled: false } },
  );
  assert.deepEqual(
    sent('busBridgeKeySetActiveRequest', { instanceId: INSTANCE, bridgeId: 'b1', active: false }).payload,
    { BridgeKeySetActiveRequest: { bridge_id: 'b1', active: false } },
  );
  assert.deepEqual(
    sent('busBridgeSecretSetRequest', { instanceId: INSTANCE, bridgeId: 'b1', name: 'password', value: 'hunter2' }).payload,
    { BridgeSecretSetRequest: { bridge_id: 'b1', name: 'password', value: { value: 'hunter2' } } },
  );
  assert.deepEqual(
    sent('busBridgeSecretClearRequest', { instanceId: INSTANCE, bridgeId: 'b1', name: 'password' }).payload,
    { BridgeSecretClearRequest: { bridge_id: 'b1', name: 'password' } },
  );
});

test('the connection test names a stored bridge or a draft with its typed secrets', { skip }, () => {
  const stored = sent('busBridgeTestRequest', { instanceId: INSTANCE, bridgeId: 'b1' }).payload.BridgeTestRequest;
  assert.deepEqual(stored, { bridge_id: 'b1', draft: null, secrets: [] });
  const draft = sent('busBridgeTestRequest', { instanceId: INSTANCE, draft: CONFIG, secrets: [{ name: 'password', value: 'p' }] }).payload.BridgeTestRequest;
  assert.equal(draft.bridge_id, null);
  assert.equal(draft.draft.kind, 'mqtt');
  assert.deepEqual(draft.secrets, [{ name: 'password', value: { value: 'p' } }]);
});

test('the answers decode to the objects the dashboard reads, camelCase', { skip }, () => {
  const encoded = (value) => {
    // The decoder takes CBOR; reuse the glue's own encoder for the answer.
    return wasm.encodeBody('', 'BusBody', JSON.stringify(value));
  };
  const body = wasm.decodeMessageBody(encoded({
    instance_id: INSTANCE,
    payload: { BridgeTestResponse: { ok: false, node_id: 'n1', node_label: 'node', steps: [{ step: 'driver', ok: false, ms: 0, message_code: 'driver_unavailable', hint_code: 'driver_unavailable', detail: '' }] } },
  }));
  const response = body.payload.BridgeTestResponse;
  assert.equal(response.ok, false);
  assert.equal(response.nodeLabel, 'node');
  assert.equal(response.steps[0].messageCode, 'driver_unavailable');
  assert.equal(response.steps[0].hintCode, 'driver_unavailable');
});

test('a request missing what it names throws instead of sending the text "undefined"', { skip }, () => {
  const send = (kind, payload) => () => codec.encode[kind](1, { instanceId: INSTANCE, ...payload });
  assert.throws(send('busBridgeGetRequest', {}), /bridgeId/);
  assert.throws(send('busBridgeDeleteRequest', { bridgeId: 'b1' }), /confirmName/);
  assert.throws(send('busBridgeSecretSetRequest', { bridgeId: 'b1', name: 'password' }), /value/);
  assert.throws(send('busBridgeSecretSetRequest', { bridgeId: 'b1', value: 'x' }), /name/);
  assert.throws(send('busBridgeSecretSetRequest', { bridgeId: 'b1', name: 'password', value: '' }), /value/);
  assert.throws(send('busBridgeSecretClearRequest', { bridgeId: 'b1' }), /name/);
  assert.throws(send('busBridgeRouteRemoveRequest', { bridgeId: 'b1', expectedUpdatedAtMs: 1 }), /routeId/);
  assert.throws(send('busBridgeUpdateRequest', { bridgeId: 'b1', config: CONFIG }), /expectedUpdatedAtMs/);
  assert.throws(send('busBridgeCreateRequest', {}), /config/);
  assert.throws(send('busBridgeRouteSetRequest', { bridgeId: 'b1', expectedUpdatedAtMs: 1 }), /route/);
  assert.throws(
    send('busBridgeTestRequest', { draft: CONFIG, secrets: [{ name: 'password' }] }),
    /secret value/,
  );
});
