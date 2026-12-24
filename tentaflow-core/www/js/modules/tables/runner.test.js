// ===== File: modules/tables/runner.test.js - a query keeps asking for its answer until it ends, and a stop reaches the server =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { startRun, countOf, fileName } = await import('./runner.js');

/** A server that answers a query in the given parts and remembers what it was asked. */
function serverWith(parts, { slowStart } = {}) {
  const asked = [];
  let left = [...parts];
  return {
    asked,
    async query(what, csv) {
      asked.push(['query', what, csv]);
      if (slowStart) await slowStart;
      return { runId: 'r1', sql: 'SELECT 1' };
    },
    async part(runId) {
      asked.push(['part', runId]);
      const next = left.shift();
      if (!next) throw new Error('asked after the end');
      return next;
    },
    async stop(runId) {
      asked.push(['stop', runId]);
      left = [{ ended: { code: 'stopped' } }];
    },
  };
}

test('a run asks for parts until the query ends and keeps every row in order', async () => {
  const api = serverWith([
    { columns: [{ name: 'a' }], rows: [[1], [2]] },
    { rows: [] },
    { rows: [[3]], ended: { code: 'whole' } },
  ]);
  const seen = [];
  const run = startRun(api, { Sql: { sql: 'SELECT 1' } }, { onChange: (s) => seen.push(s.rows.length) });
  const state = await run.done;
  assert.deepEqual(state.rows, [[1], [2], [3]]);
  assert.deepEqual(state.columns, [{ name: 'a' }]);
  assert.equal(state.ended.code, 'whole');
  assert.deepEqual(api.asked.filter(([w]) => w === 'part').length, 3);
  assert.deepEqual(seen, [0, 2, 2, 3]);
});

test('a stop asked before the server gave the run its number is sent once the number comes', async () => {
  let started;
  const slowStart = new Promise((resolve) => { started = resolve; });
  const api = serverWith([{ rows: [[1]] }], { slowStart });
  const run = startRun(api, { Sql: { sql: 'SELECT 1' } });
  const stopping = run.stop();
  started();
  await stopping;
  const state = await run.done;
  assert.deepEqual(api.asked.map(([w]) => w), ['query', 'stop', 'part']);
  assert.equal(state.ended.code, 'stopped');
});

test('a file run keeps the pieces of the file and counts its bytes, not rows', async () => {
  const api = serverWith([
    { columns: [{ name: 'a' }], csv: 'a\r\n1\r\n' },
    { csv: '2\r\n', ended: { code: 'more_rows' } },
  ]);
  const state = await startRun(api, { Sql: { sql: 'SELECT 1' } }, { csv: true }).done;
  assert.deepEqual(state.csv, ['a\r\n1\r\n', '2\r\n']);
  assert.equal(state.bytes, 9);
  assert.deepEqual(state.rows, []);
  assert.equal(api.asked[0][2], true);
});

test('a count is the first number of the answer, and a file name has no letters other systems trip on', () => {
  assert.equal(countOf({ rows: [['48210']] }), 48210);
  assert.equal(countOf({ rows: [] }), null);
  assert.match(fileName('Badania i rozpoznania łódź'), /^Badania-i-rozpoznania-lodz-\d{4}-\d{2}-\d{2}\.csv$/);
});
