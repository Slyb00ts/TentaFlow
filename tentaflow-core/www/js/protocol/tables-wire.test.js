// ===== File: protocol/tables-wire.test.js - the requests of "Tabele i zapytania" through the real wasm codec =====
//
// The screens ask through `modules/tables/api.js`. Each of its questions goes
// here through the schema encoder and back: a field name it does not know, or
// the name of a kind of query turned into a field name, is refused there and
// not by the server.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is absent - build tentaflow-core once to generate the glue';
const wasm = skip ? null : await import('./wasm_glue.js');
let codec;
let ApiBinary;
let createApi;
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
  codec = await import('./codec.js');
  await codec.codecReady;
  ({ ApiBinary } = await import('./api-binary-shim.js'));
  ({ createApi } = await import('../modules/tables/api.js'));
}

function sent(kind, payload) {
  const envelope = wasm.decodeEnvelope(codec.encode[kind](7, payload, 1));
  try {
    return wasm.decodeMessageBody(envelope.body);
  } finally {
    envelope.free();
  }
}

const look = { collectionId: 'c1', table: 'badania', changeId: null, search: 'tomo', filters: [{ column: 'data', is: 'from', value: '2026-12-01' }], sort: { column: 'data', down: true } };
const about = { name: 'Onkologia', description: 'Badania jednej poradni', personalData: true };
const limits = { minutes: 30, fileRows: 1_000_000, memoryGb: 16, journalDays: 365 };

/** Every question of the screens, with what they pass to it. */
const ASKED = [
  ['status', []],
  ['enable', ['s3-0a1b2c3d']],
  ['enable', [null]],
  ['disable', []],
  ['collections', []],
  ['addCollection', [about]],
  ['addCollection', [about, 'onkologia']],
  ['changeCollection', ['c1', about]],
  ['removeCollection', ['c1']],
  ['access', ['c1']],
  ['give', ['c1', 'user', 'u1', 'view']],
  ['give', ['c1', 'group', 'g1', null]],
  ['findWho', ['ko']],
  ['tables', ['c1']],
  ['table', ['c1', 'badania']],
  ['query', [{ Sql: { sql: 'SELECT 1' } }]],
  ['query', [{ Rows: { look } }, true]],
  ['query', [{ Count: { look: { ...look, sort: null, changeId: 'ch-1' } } }]],
  ['part', ['r1']],
  ['stop', ['r1']],
  ['saved', []],
  ['save', [{ queryId: '', name: 'Badania i rozpoznania', sql: 'SELECT 1', changedMs: 0 }]],
  ['forget', ['q1']],
  ['journal', [{ person: 'kow', table: '', outcomes: ['stopped'], fromMs: null, toMs: null }, null, 50]],
  ['journal', [{ person: '', table: 'badania', outcomes: [], fromMs: 1766444400000, toMs: 1766530800000 }, 'AbC-_', 50]],
  ['limits', []],
  ['setLimits', [limits]],
  ['copies', []],
  ['copyNow', []],
  ['restore', ['k1']],
  ['takeNewer', ['onkologia', 'badania']],
  ['leaveNewer', []],
];

/** Runs every question of `api.js` and gives what reached the codec, decoded back. */
async function throughTheCodec() {
  const reached = [];
  const action = ApiBinary.action;
  ApiBinary.action = async (kind, fields) => {
    const { _variant, ...decoded } = sent(kind, fields);
    reached.push({ kind, variant: _variant, fields, decoded });
    // Enough of an answer for each question to return.
    return { status: { state: 'off' }, collections: [], grants: [], tables: [], table: {}, part: { ended: { code: 'whole' } }, queries: [], limits, copies: [], runId: 'r1', sql: '', collectionId: 'c1', queryId: 'q1', found: [], more: false };
  };
  try {
    const api = createApi();
    for (const [method, args] of ASKED) await api[method](...args);
  } finally {
    ApiBinary.action = action;
  }
  return reached;
}

test('every question of the screens passes the schema encoder with all its fields', { skip }, async () => {
  for (const { kind, variant, fields, decoded } of await throughTheCodec()) {
    assert.equal(variant, `TablesBody.${kind.slice('tables'.length)}`);
    assert.deepEqual(decoded, fields, kind);
  }
});

test('the kind of a query reaches the server under its own name', { skip }, () => {
  const { ask } = sent('tablesQueryRequest', { ask: { Rows: { look } }, csv: false });
  assert.deepEqual(Object.keys(ask), ['Rows']);
  assert.deepEqual(ask.Rows.look.sort, { column: 'data', down: true });
});

test('no Tables request of the codec is left out of the check above', { skip }, async () => {
  const known = Object.keys(codec.encode).filter((k) => /^tables[A-Z]/.test(k)).sort();
  const asked = [...new Set((await throughTheCodec()).map((r) => r.kind))].sort();
  assert.deepEqual(asked, known);
});

// A page reads the parts of an answer in camelCase, and a value that is not there is null, not text.
test('a part of an answer reaches the page with its rows, columns and end', { skip }, () => {
  const part = { columns: [{ name: 'pacjent', kind: 'varchar', description: null, plain: true }], rows: [['P-00519', null]], csv: '', ended: { code: 'wrong', said: 'line 1:8: Column x cannot be resolved' } };
  const body = wasm.encodeBody('TablesBody', 'QueryPartResponse', JSON.stringify({ part }));
  const decoded = wasm.decodeMessageBody(body);
  assert.equal(decoded._variant, 'TablesBody.QueryPartResponse');
  assert.deepEqual(decoded.part.rows, [['P-00519', null]]);
  assert.equal(decoded.part.columns[0].name, 'pacjent');
  assert.deepEqual(decoded.part.ended, { code: 'wrong', said: 'line 1:8: Column x cannot be resolved' });
});
