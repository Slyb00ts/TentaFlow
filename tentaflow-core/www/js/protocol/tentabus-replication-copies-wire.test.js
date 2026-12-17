// =============================================================================
// File: protocol/tentabus-replication-copies-wire.test.js
// Description: The TentaBus replication round-two wire through the REAL glue
//       (www/js/protocol/wasm_glue*): the write guarantee of a topic update,
//       "Uzupełnij kopie" (the reassign request of one partition), and what
//       the replica list appended - the configured copies of a partition and
//       the replication state of the node - each absent from an older server.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
// The glue is built by `tentaflow-core`. Without it these tests prove nothing, so CI (which builds the core before `npm test`) fails
// instead of showing a green run of skipped tests; a checkout that never built it skips them, loudly.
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

// ----- a minimal CBOR writer and reader: what serde + ciborium exchange -------

function head(major, value) {
  const n = BigInt(value);
  const base = major << 5;
  if (n < 24n) return [base | Number(n)];
  if (n < 0x100n) return [base | 24, Number(n)];
  if (n < 0x10000n) return [base | 25, Number(n >> 8n), Number(n & 0xffn)];
  const width = n < 0x100000000n ? 4 : 8;
  const out = [base | (width === 4 ? 26 : 27)];
  for (let i = width - 1; i >= 0; i -= 1) out.push(Number((n >> BigInt(8 * i)) & 0xffn));
  return out;
}

function cbor(value) {
  if (value === null || value === undefined) return [0xf6];
  if (value === true) return [0xf5];
  if (value === false) return [0xf4];
  if (value instanceof Uint8Array) return [...head(2, value.length), ...value];
  if (Array.isArray(value)) return value.reduce((acc, v) => acc.concat(cbor(v)), head(4, value.length));
  if (typeof value === 'number') return head(0, value);
  if (typeof value === 'string') {
    const bytes = new TextEncoder().encode(value);
    return [...head(3, bytes.length), ...bytes];
  }
  const entries = Object.entries(value);
  return entries.reduce((acc, [k, v]) => acc.concat(cbor(k), cbor(v)), head(5, entries.length));
}

/** Reads the definite-length subset serde + ciborium write. */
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

const decodeBody = (body) => wasm.decodeMessageBody(new Uint8Array(cbor(body)));

/** The `BusEnvelope` a request builder puts on the wire, as plain CBOR data. */
function sentEnvelope(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return readCbor(envelope.body).BusBody;
  } finally {
    envelope.free();
  }
}

const INSTANCE = 'tentabus-0000abcd';

test('a topic update sends the write guarantee only when it is set', { skip }, () => {
  const set = sentEnvelope('busTopicUpdateRequest', {
    instanceId: INSTANCE, name: 'hl7.adt', options: { ackGuarantee: 'available' },
  });
  assert.equal(set.payload.TopicUpdateRequest.options.ack_guarantee, 'available');
  const unset = sentEnvelope('busTopicUpdateRequest', {
    instanceId: INSTANCE, name: 'hl7.adt', options: { acks: 'all' },
  });
  assert.equal(unset.payload.TopicUpdateRequest.options.ack_guarantee ?? null, null);
});

test('"Uzupełnij kopie" sends the new copy set of one partition and the leader epoch it was planned at', { skip }, () => {
  const sent = sentEnvelope('busReassignRequest', {
    instanceId: INSTANCE, topic: 'hl7.adt', partition: 2, replicas: ['a', 'b', 'c'], expectedLeaderEpoch: 7,
  });
  assert.equal(sent.instance_id, INSTANCE);
  assert.deepEqual(sent.payload, {
    ReassignRequest: { topic: 'hl7.adt', partition: 2, replicas: ['a', 'b', 'c'], expected_leader_epoch: 7 },
  });
});

test('the replica list carries the configured copies and the replication state, an older server neither', { skip }, () => {
  const partition = {
    partition: 0, leader_node_id: 'a', leader_epoch: 1, replicas: ['a'], isr: ['a'], lagging: [],
    high_watermark: 0, log_end_offset: 0, unavailable_reason: null,
  };
  const reply = (extra, partitions) => decodeBody({ BusBody: { instance_id: INSTANCE, payload: { ReplicaListResponse: {
    nodes: [], partitions, failovers: [], ...extra,
  } } } }).payload.ReplicaListResponse;
  const full = reply({ replication: {
    state: 'mesh_failed', failed_attempts: 3, last_error: 'QUIC bind failed', failed_since_ms: 1700000000000,
  } }, [{ ...partition, configured_replicas: 2 }]);
  assert.equal(full.partitions[0].configuredReplicas, 2);
  assert.deepEqual(
    [full.replication.state, full.replication.failedAttempts, full.replication.lastError, full.replication.failedSinceMs],
    ['mesh_failed', 3, 'QUIC bind failed', 1700000000000],
  );
  const older = reply({}, [partition]);
  assert.equal(older.partitions[0].configuredReplicas, undefined, 'an older server says nothing of copies');
  assert.equal(older.replication ?? null, null);
});
