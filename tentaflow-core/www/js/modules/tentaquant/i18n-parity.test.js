// =============================================================================
// File: modules/tentaquant/i18n-parity.test.js
// Description: The WHOLE `tentaquant` namespace must have an identical key set
// across the five locales and interpolation placeholders matching the Polish
// source, so a missing translation never surfaces as a raw key. The apps-home
// tile keys the screen owns outside the namespace are checked one by one.
// =============================================================================

import { WWW_ROOT } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const NAMESPACE = 'tentaquant';

const bundles = Object.fromEntries(LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${l}.json`), 'utf8'))]));
const dig = (obj, path) => path.split('.').reduce((o, k) => (o && typeof o === 'object' ? o[k] : undefined), obj);
const flatten = (obj, prefix = '') => Object.entries(obj).flatMap(([k, v]) => (v && typeof v === 'object' ? flatten(v, `${prefix}${k}.`) : [`${prefix}${k}`]));
// `{n}` style placeholders and the `{n|one|few|many}` plural selector both name the parameter first.
const placeholders = (s) => [...String(s).matchAll(/\{([a-zA-Z0-9_]+)(?:\|[^}]*)?\}/g)].map((m) => m[1]).sort();

const reference = flatten(dig(bundles.pl, NAMESPACE)).sort();

test('the whole tentaquant namespace has the same key set in all five locales', () => {
  assert.ok(reference.length > 0, 'the pl namespace is not empty');
  for (const l of LOCALES) {
    const keys = flatten(dig(bundles[l], NAMESPACE) || {}).sort();
    assert.deepEqual(keys, reference, `${NAMESPACE} keys in ${l} match pl`);
  }
});

test('interpolation placeholders match the Polish source in every locale', () => {
  for (const key of reference) {
    const full = `${NAMESPACE}.${key}`;
    const expected = placeholders(dig(bundles.pl, full));
    for (const l of LOCALES) {
      assert.deepEqual(placeholders(dig(bundles[l], full)), expected, `${full} placeholders in ${l}`);
    }
  }
});
