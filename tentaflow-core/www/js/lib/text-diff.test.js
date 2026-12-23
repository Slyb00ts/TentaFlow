// ===== File: lib/text-diff.test.js =====

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { lineDiff } from './text-diff.js';

const marks = (before, after) => lineDiff(before, after).rows
  .map(({ kind, text }) => `${{ ctx: ' ', add: '+', del: '-' }[kind]}${text}`);

test('a comparison shows every line of both texts once and says which side it comes from', () => {
  assert.deepEqual(marks('a\nb\nc\nd', 'a\nc\nx\nd'), [' a', '-b', ' c', '+x', ' d']);
  assert.deepEqual(marks('', 'a'), ['+a']);
  assert.deepEqual(marks('a\na', 'a'), [' a', '-a']);
  // The last common line is not counted from both ends.
  assert.deepEqual(marks('x\ny', 'y'), ['-x', ' y']);
  const { rows, added, removed } = lineDiff('a\nb', 'a\nB\nc');
  assert.deepEqual([added, removed], [2, 1]);
  assert.deepEqual(rows.at(-1), { kind: 'add', oldLn: null, newLn: 3, text: 'c' });
});

test('two long texts with nothing in common are still shown whole', () => {
  const long = (letter) => Array.from({ length: 3000 }, (_, i) => `${letter}${i}`).join('\n');
  const { added, removed } = lineDiff(long('a'), long('b'));
  assert.deepEqual([added, removed], [3000, 3000]);
});
