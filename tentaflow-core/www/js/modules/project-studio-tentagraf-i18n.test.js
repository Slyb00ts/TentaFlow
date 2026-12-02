// =============================================================================
// File: modules/project-studio-tentagraf-i18n.test.js
// Description: The TentaGraf texts of the Projects module exist in all five
//   locales with the same placeholders and plural forms, every TentaGraf key
//   the screen asks for exists, and the keys of the removed graph are gone.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';

const here = dirname(fileURLToPath(import.meta.url));
const WWW = join(here, '..', '..');
const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const bundles = Object.fromEntries(
  LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW, 'i18n', `${l}.json`), 'utf8')).project_studio]),
);
const tentagrafKeys = (bundle) => Object.keys(bundle)
  .filter((k) => k.startsWith('tentagraf_') || k.startsWith('graph_') || k.startsWith('settings_graph_'))
  .sort();
const placeholders = (s) => [...s.matchAll(/\{(\w+)(?:\|[^}]*)?\}/g)].map((m) => m[1]).sort();

test('every locale has the TentaGraf keys of Polish', () => {
  const pl = tentagrafKeys(bundles.pl);
  assert.ok(pl.includes('tentagraf_build_missing'));
  for (const l of LOCALES) assert.deepEqual(tentagrafKeys(bundles[l]), pl, l);
});

test('TentaGraf texts keep the placeholders and plural forms of Polish', () => {
  for (const k of tentagrafKeys(bundles.pl)) {
    for (const l of LOCALES) {
      const text = bundles[l][k];
      assert.ok(text.trim().length > 0, `${l}.${k} is blank`);
      assert.ok(!text.includes('\u2014'), `${l}.${k} uses an em dash`);
      assert.deepEqual(placeholders(text), placeholders(bundles.pl[k]), `${l}.${k}`);
      for (const [, forms] of text.matchAll(/\{\w+\|([^}]*)\}/g)) {
        assert.equal(forms.split('|').length, l === 'pl' ? 3 : 2, `${l}.${k}`);
      }
    }
  }
});

test('the screen asks only for TentaGraf keys that exist, and none of the removed graph', () => {
  const source = readFileSync(join(here, 'project-studio.js'), 'utf8');
  const asked = new Set([...source.matchAll(/t\('((?:tentagraf|graph|settings_graph)_[a-z_]+)'/g)].map((m) => m[1]));
  for (const state of ['ready', 'incomplete', 'stale', 'building', 'failed']) asked.add(`tentagraf_state_${state}`);
  assert.ok(asked.size > 10);
  for (const key of asked) assert.ok(key in bundles.pl, `missing ${key}`);
  for (const removed of ['graph_col_kind', 'graph_footer_pending']) {
    for (const l of LOCALES) assert.ok(!(removed in bundles[l]), `${l}.${removed}`);
    assert.ok(!source.includes(removed), `${removed} is still used`);
  }
});
