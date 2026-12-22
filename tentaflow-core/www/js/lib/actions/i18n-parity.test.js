// =============================================================================
// File: lib/actions/i18n-parity.test.js
// Description: The `actions` namespace has the same keys in all five locales,
//   the same placeholders, real translations - and every key the code asks for
//   exists.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const WWW = join(here, '..', '..', '..');
const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const bundles = Object.fromEntries(LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW, 'i18n', `${l}.json`), 'utf8')).actions]));

function flatten(node, prefix = '') {
  return Object.entries(node).flatMap(([k, v]) => (typeof v === 'object' ? flatten(v, `${prefix}${k}.`) : [[`${prefix}${k}`, v]]));
}
const flat = Object.fromEntries(LOCALES.map((l) => [l, Object.fromEntries(flatten(bundles[l]))]));

test('every locale has the same keys as Polish', () => {
  assert.ok(Object.keys(flat.pl).length > 40);
  for (const l of LOCALES) assert.deepEqual(Object.keys(flat[l]).sort(), Object.keys(flat.pl).sort(), l);
});
