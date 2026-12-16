// =============================================================================
// File: modules/tentabus/stats-model.test.js
// Description: the CSV export of the statistics is opened in spreadsheets, so a
// name must not run there as a formula or break a column.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { csvLines } = await import('./stats-model.js');

test('names are neutralised and quoted, decimals follow the separator', () => {
  const row = (name) => ({ kind: 'publish', subject: [name], calls: 2, records: 2, errors: 0, bytes: 10, durP95Us: 1500 });
  const lines = csvLines({ fromMs: 0, toMs: 60_000, rows: [row('=1+1'), row('-2+3'), row('a;b')] },
    { header: ['h'], separator: ';', names: { topic: () => '' }, nodeName: String, allNodes: 'all', kindName: String });
  const body = lines.slice(1).join('\n');
  assert.match(body, /;'=1\+1;/);
  assert.match(body, /;'-2\+3;/);
  assert.match(body, /;"a;b";/);
  assert.match(body, /;1,500;/);
});
