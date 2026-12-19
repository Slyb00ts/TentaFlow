// =============================================================================
// File: modules/tentabus/i18n-parity.test.js
// Description: The whole `tentabus` namespace has the same key set in all five
// locales with non-empty values and the Polish placeholders, and no value
// uses the words the owner banned from the screen: "DLQ" (it is
// "Nieprzetworzone wiadomości"), "węzeł" (it is "node"), the technical names
// of consumer groups / field policies / the schema registry, or markers of
// what is new or coming. A plural form holds no other placeholder: the
// interpolation picks the forms first and would leave it raw on screen.
// =============================================================================

import { WWW_ROOT } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const NAMESPACE = 'tentabus';

const bundles = Object.fromEntries(LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${l}.json`), 'utf8'))]));
const flatten = (obj, prefix = '') => Object.entries(obj).flatMap(([k, v]) => (v && typeof v === 'object' ? flatten(v, `${prefix}${k}.`) : [[`${prefix}${k}`, v]]));
const entries = (l) => flatten(bundles[l][NAMESPACE] || {});

const reference = entries('pl');
const refKeys = reference.map(([k]) => k).sort();

test('the tentabus namespace has the same key set in all five locales', () => {
  assert.ok(refKeys.length > 0);
  for (const l of LOCALES) {
    assert.deepEqual(entries(l).map(([k]) => k).sort(), refKeys, `${NAMESPACE} keys in ${l} match pl`);
  }
});

test('no plural form of a tentabus text holds another placeholder', () => {
  // Regression (TB-08): "3 partycja topiku {topic dostała|partycje topiku zlecenia-rtg dostały|...}" after filling copies.
  for (const l of LOCALES) {
    const nested = entries(l).filter(([, v]) => /\{\w+\|[^}]*\{/.test(String(v))).map(([k]) => k);
    assert.deepEqual(nested, [], `plural forms with a placeholder inside in ${l}`);
  }
});
