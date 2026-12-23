// ===== File: lib/prompt-fields.test.js =====
//
// The console and the server read the same fields out of a text and fill them in
// the same way: what a person tries out is what a flow sends to the model.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fieldNames, fillFields } from './prompt-fields.js';

test('fields follow the vectors shared with the server', () => {
  const cases = JSON.parse(readFileSync(new URL('./__fixtures__/prompt-fields.json', import.meta.url), 'utf8'));
  for (const { content, names, values, filled } of cases) {
    assert.deepEqual(fieldNames(content), names, content);
    assert.equal(fillFields(content, values), filled, content);
  }
});
