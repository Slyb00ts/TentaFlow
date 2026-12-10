// =============================================================================
// File: hidden-characters.test.js - the dashboard's list equals the server's
// =============================================================================
// `src/bus/schema_registry/hidden_characters.json` is the table the Rust screen
// reads. Every code point is classified here and must agree with it, name
// included, so the two sides cannot drift apart.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { hiddenCharacterName, findHidden } from './hidden-characters.js';

const rows = JSON.parse(readFileSync(new URL('../../../../src/bus/schema_registry/hidden_characters.json', import.meta.url), 'utf8'));

test('every code point is classified as the server\'s table classifies it', () => {
  const expected = new Map();
  for (const r of rows) {
    for (let cp = parseInt(r.from, 16); cp <= parseInt(r.to, 16); cp += 1) expected.set(cp, r.name);
  }
  for (let cp = 0; cp <= 0x10FFFF; cp += 1) {
    assert.equal(hiddenCharacterName(cp), expected.get(cp) ?? '', `U+${cp.toString(16).toUpperCase()}`);
  }
});

const C = (cp) => String.fromCodePoint(cp);

test('findHidden places each refused character the way the server does: lines end at LF, columns count scalar values', () => {
  const text = `ab\r\nc${C(0x202E)}d😀${C(0x200B)}\n${C(0x00AD)}`;
  assert.deepEqual(
    findHidden(text).map((p) => [p.code, p.name, p.line, p.column]),
    [['U+202E', 'RIGHT-TO-LEFT OVERRIDE', 2, 2], ['U+200B', 'ZERO WIDTH SPACE', 2, 5], ['U+00AD', 'SOFT HYPHEN', 3, 1]],
  );
  assert.deepEqual(findHidden('plain żółć 😀\t\r\n'), []);
  assert.deepEqual(findHidden(`${C(0xFEFF)}x`, { leadingBom: true }), []);
  assert.deepEqual(findHidden(`${C(0xFEFF)}x`).map((p) => p.column), [1]);
  assert.deepEqual(findHidden(`x${C(0xFEFF)}`, { leadingBom: true }).map((p) => p.column), [2]);
});
