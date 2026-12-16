// =============================================================================
// File: protocol/tentabus-tb05-stats-wire.test.js
// Description: The TentaBus TB-05 S4 traffic statistics wire through the REAL
//       glue (www/js/protocol/wasm_glue*): the query and subscribe requests
//       byte for byte as `tentaflow-protocol` (`bus_stats_wire_golden`) pins
//       them, and the answer and event as the screen reads them.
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

/** The CBOR body a request builder puts on the wire, as hex. */
function sentHex(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return Buffer.from(envelope.body).toString('hex');
  } finally {
    envelope.free();
  }
}

test('the query and subscribe requests are the bytes the protocol pins', { skip }, () => {
  // The envelope writes `payload` last, so the body ends with the payload's own encoding.
  const query = sentHex('busStatsQueryRequest', { instanceId: INSTANCE, scope: { kinds: ['publish'], series: true }, fromMs: 1000, toMs: 61000 });
  assert.ok(query.endsWith('a1715374617473517565727952657175657374a36573636f7065a6656b696e647381677075626c6973686e'
    + '7375626a6563745f70726566697880656e6f646573806d67726f75705f62795f6e6f6465f466736572696573f5'
    + '697365726965735f6f66806766726f6d5f6d731903e865746f5f6d7319ee48'), query);
  const subscribe = sentHex('busStatsSubscribeRequest', { instanceId: INSTANCE, intervalMs: 2000 });
  assert.ok(subscribe.endsWith('a175537461747353756273637269626552657175657374a36b696e74657276616c5f6d731907d0686f76657276'
    + '696577f5646c697665f6'), subscribe);
});

test('a live question and the script request name their fields as the server reads them', { skip }, () => {
  const sent = sentEnvelope('busStatsSubscribeRequest', {
    instanceId: INSTANCE, overview: false,
    live: { windowMs: 900000, scope: { subjectPrefix: ['orders'], nodes: ['a'], groupByNode: true, seriesOf: [{ kind: 'consume', subject: ['orders', 'g'] }] } },
  });
  assert.deepEqual(sent.payload.StatsSubscribeRequest, {
    interval_ms: 0, overview: false,
    live: { scope: { kinds: [], subject_prefix: ['orders'], nodes: ['a'], group_by_node: true, series: false, series_of: [{ kind: 'consume', subject: ['orders', 'g'] }] }, window_ms: 900000 },
  });
  const script = sentEnvelope('busStatsExternalScriptRequest', { instanceId: INSTANCE, role: 'tf_stats' });
  assert.deepEqual(script.payload, { StatsExternalScriptRequest: { schema: '', role: 'tf_stats' } });
});

test('the event carries the overview, the rows and the missing nodes in camel case', { skip }, () => {
  const row = { kind: 'publish', subject: ['orders'], calls: 2, records: 20, errors: 0, bytes: 200, dur_p95_us: 9 };
  const event = decodeBody({ BusBody: { instance_id: INSTANCE, payload: { StatsEvent: {
    seq: 3, at_ms: 5, snapshot_at_ms: 4,
    live: { from_ms: 1, to_ms: 2, resolution_ms: 60000, rows: [row], series: [{ at_ms: 1, ...row }], history: 'shared_unavailable', topics_visible: 3, topics_total: 7, series_error: 'series_unavailable' },
    nodes_missing: [{ node_id: 'b', node_label: 'B', reason: 'no_answer' }],
  } } } });
  assert.deepEqual([event._variant, event.instanceId, Object.keys(event.payload)], ['BusBody', INSTANCE, ['StatsEvent']]);
  const sent = event.payload.StatsEvent;
  assert.deepEqual([sent.atMs, sent.snapshotAtMs], [5, 4]);
  assert.deepEqual([sent.live.history, sent.live.topicsVisible, sent.live.topicsTotal, sent.live.seriesError], ['shared_unavailable', 3, 7, 'series_unavailable']);
  assert.deepEqual([sent.live.rows[0].durP95Us, sent.live.rows[0].durP50Us], [9, undefined]);
  assert.equal(sent.live.series[0].atMs, 1);
  assert.deepEqual(sent.nodesMissing, [{ nodeId: 'b', nodeLabel: 'B', reason: 'no_answer' }]);
});
