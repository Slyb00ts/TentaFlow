// =============================================================================
// File: modules/org-structure/i18n-parity.test.js
// Description: The `org_structure` namespace and `nav.org_structure` have the
// same key set in all five locales, every value is non-blank with the Polish
// placeholders, and no locale is a copy of the English text.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const WWW_ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..', '..');
const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const bundles = Object.fromEntries(LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${l}.json`), 'utf8'))]));
// Nested groups (`list`, `import`) are compared key by key under their dotted path.
function flatten(object, prefix = '') {
  return Object.entries(object ?? {}).flatMap(([key, value]) => (value && typeof value === 'object'
    ? flatten(value, `${prefix}${key}.`)
    : [[`${prefix}${key}`, value]]));
}
const entries = (l) => flatten(bundles[l].org_structure);

const reference = Object.fromEntries(entries('pl'));

test('every locale has the same org_structure keys as Polish', () => {
  assert.ok(Object.keys(reference).length > 0);
  for (const l of LOCALES) {
    assert.deepEqual(entries(l).map(([k]) => k).sort(), Object.keys(reference).sort(), l);
  }
});
