// ============ File: ui-envelope-wire.test.js - the stamped UI envelope decodes through the Wasm codec ============

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const present = existsSync(artifact);
const skip = present ? false : 'wasm_glue_bg.wasm is missing: build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('./wasm_glue.js');
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
}

// A missing artifact must be loud: the wire tests below are skipped with their reason, and this one fails.
test('the Wasm codec artifact this file decodes with is present', () => {
  assert.ok(present, 'wasm_glue_bg.wasm is missing, so none of the UI envelope wire tests ran');
});

// Same bytes as `SUPERSEDED_ACK_ENVELOPE_HEX` in tentaflow-sdk-spec/src/protocol/ui/ui_payload.rs:
// msg_id 7, correlation_id 41, basis_seq 41, ActionAck "search" rejected with ActionSuperseded.
const SUPERSEDED_ACK_ENVELOPE_HEX =
  'aa000101010207031829041b0000018bcfe56800055000000000000000000000000000000000080109010a82190131a60061610161700203036673656172636804500202020202020202020202020202020205a30001016a73757065727365646564021912070b1829';

const bytesOf = (hex) => Uint8Array.from(hex.match(/../g), (pair) => parseInt(pair, 16));

test('a stamped envelope exposes its sequence, correlation and basis', { skip }, () => {
  const decoded = wasm.decodeUiEnvelope(bytesOf(SUPERSEDED_ACK_ENVELOPE_HEX));
  assert.equal(decoded.msgId, 7);
  assert.equal(decoded.correlationId, 41);
  assert.equal(decoded.basisSeq, 41);
});

test('the payload of an envelope decodes like decodeUiPayload and carries the error code', { skip }, () => {
  const { payload } = wasm.decodeUiEnvelope(bytesOf(SUPERSEDED_ACK_ENVELOPE_HEX));
  assert.equal(payload.tag, 0x0131);
  assert.equal(payload.actionId, 'search');
  assert.equal(payload.status, 'rejected');
  assert.equal(payload.errorCode, 0x1207);
});

test('an envelope without basis_seq or correlation_id reports null for both', { skip }, () => {
  // Drop keys 3 (correlation_id) and 11 (basis_seq) from the fixture by re-encoding its map.
  const bytes = bytesOf(SUPERSEDED_ACK_ENVELOPE_HEX);
  const stripped = stripKeys(bytes, new Set([3, 11]));
  const decoded = wasm.decodeUiEnvelope(stripped);
  assert.equal(decoded.msgId, 7);
  assert.equal(decoded.correlationId, null);
  assert.equal(decoded.basisSeq, null);
  assert.equal(decoded.payload.errorCode, 0x1207);
});

test('the body variant reaches the generic decoder as bytes under value', { skip }, () => {
  const envelope = bytesOf(SUPERSEDED_ACK_ENVELOPE_HEX);
  // {"UiChannelEnvelope": h'..'} - a one-entry map, a 17-byte text key and a byte string.
  const name = new TextEncoder().encode('UiChannelEnvelope');
  const body = new Uint8Array([0xa1, 0x71, ...name, 0x58, envelope.length, ...envelope]);
  const decoded = wasm.decodeMessageBody(body);
  assert.equal(decoded._variant, 'UiChannelEnvelope');
  assert.ok(decoded.value instanceof Uint8Array);
  assert.deepEqual([...decoded.value], [...envelope]);
});

test('a fragment reports the lane of every action it declares, an id like __proto__ included', { skip }, () => {
  // The golden `heading_with_handler` fragment with its action renamed from "do-it"; Core keeps any id.
  const vectors = readFileSync(new URL('../../../../tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt', import.meta.url), 'utf8');
  const fragment = vectors.split('\n').find((line) => line.startsWith('heading_with_handler ')).split(' ')[1]
    .replace('65646f2d6974', '695f5f70726f746f5f5f');
  const str = (text) => Buffer.from(text).toString('hex').replace(/^/, (text.length | 0x60).toString(16));
  // SlotContent [0x0110, {0: addon, 1: panel, 2: epoch, 3: slot, 4: fragment}] in the fixture's envelope.
  const payload = `82190110a500${str('a')}01${str('p')}020703${str('s')}04${fragment}`;
  const head = SUPERSEDED_ACK_ENVELOPE_HEX.slice(0, SUPERSEDED_ACK_ENVELOPE_HEX.indexOf('0a82190131') + 2);
  const { payload: decoded } = wasm.decodeUiEnvelope(bytesOf(`${head}${payload}0b1829`));
  assert.deepEqual([...decoded.actionLanes], [['__proto__', 'serial']]);
});

// Removes top-level entries with the given small integer keys from a definite CBOR map
// whose keys are all < 24 and whose values this file can skip.
function stripKeys(bytes, drop) {
  const count = bytes[0] & 0x1f;
  let pos = 1;
  const kept = [];
  for (let i = 0; i < count; i += 1) {
    const key = bytes[pos];
    const end = skipItem(bytes, pos + 1);
    if (!drop.has(key)) kept.push(bytes.subarray(pos, end));
    pos = end;
  }
  const out = [0xa0 | kept.length];
  for (const entry of kept) out.push(...entry);
  return new Uint8Array(out);
}

function skipItem(bytes, pos) {
  const major = bytes[pos] >> 5;
  const info = bytes[pos] & 0x1f;
  let len = info;
  let next = pos + 1;
  if (info === 24) { len = bytes[next]; next += 1; }
  else if (info === 25) { len = (bytes[next] << 8) | bytes[next + 1]; next += 2; }
  else if (info === 26) { len = new DataView(bytes.buffer, bytes.byteOffset + next, 4).getUint32(0); next += 4; }
  else if (info === 27) { len = Number(new DataView(bytes.buffer, bytes.byteOffset + next, 8).getBigUint64(0)); next += 8; }
  switch (major) {
    case 0: case 1: case 7: return next;
    case 2: case 3: return next + len;
    case 4: { let p = next; for (let i = 0; i < len; i += 1) p = skipItem(bytes, p); return p; }
    case 5: { let p = next; for (let i = 0; i < 2 * len; i += 1) p = skipItem(bytes, p); return p; }
    case 6: return skipItem(bytes, next);
    default: throw new Error(`unsupported CBOR major type ${major}`);
  }
}
