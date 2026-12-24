// ===== File: modules/tables/texts.test.js - every sentence of "Tabele i zapytania" in five languages, and every refusal and ending worded =====

import { I18n, WWW_ROOT } from '../tentabus/_test-setup.js';
import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const { REASONS, ENDINGS, explain, endingText } = await import('./words.js');

const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const bundles = Object.fromEntries(LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${l}.json`), 'utf8')).tables]));
const flatten = (obj, prefix = '') => Object.entries(obj).flatMap(([k, v]) => (v && typeof v === 'object' ? flatten(v, `${prefix}${k}.`) : [[`${prefix}${k}`, v]]));
const texts = Object.fromEntries(LOCALES.map((l) => [l, new Map(flatten(bundles[l]))]));
const placeholders = (s) => [...new Set([...s.matchAll(/\{(\w+)(?:\|[^}]*)?\}/g)].map((m) => m[1]))].sort();

after(() => I18n.setLanguage('pl'));

test('the five languages hold the same texts with the same values in them', () => {
  for (const l of LOCALES) {
    assert.deepEqual([...texts[l].keys()].sort(), [...texts.pl.keys()].sort(), `keys in ${l}`);
    for (const [key, text] of texts[l]) {
      assert.ok(text.trim(), `${key} in ${l} is empty`);
      assert.ok(!text.includes('\u2014'), `${key} in ${l} has a long dash`);
      assert.deepEqual(placeholders(text), placeholders(texts.pl.get(key)), `${key} in ${l}`);
      for (const [, forms] of text.matchAll(/\{\w+\|([^}]*)\}/g)) assert.equal(forms.split('|').length, l === 'pl' ? 3 : 2, `forms of ${key} in ${l}`);
    }
  }
});

test('every text the screens ask for is there, and none is left that they do not', () => {
  const src = ['../tables.js', ...readdirSync(import.meta.dirname).filter((f) => f.endsWith('.js') && !f.endsWith('.test.js'))]
    .map((f) => readFileSync(join(import.meta.dirname, f), 'utf8')).join('\n');
  const asked = new Set([...src.matchAll(/'([a-z_]+(?:\.[a-z_]+)?)'/g)].map((m) => m[1]).filter((k) => texts.pl.has(k)));
  // Names put together from a value: each with every value it can have.
  const filters = ['has', 'equal', 'from', 'to', 'empty', 'filled'];
  const limits = ['minutes', 'file_rows', 'memory_gb', 'journal_days'];
  const built = {
    error: [...REASONS.filter((c) => !['tables_level', 'tables_query_text'].includes(c)), 'tables_level_manage', 'tables_level_edit', 'invalid_name', 'invalid_description', 'invalid_text', 'invalid_level'],
    ended: ENDINGS,
    outcome: ['running', ...ENDINGS, 'cut_off'],
    state: ['off', 'starting', 'works', 'interrupted', 'restoring', 'stopping', 'elsewhere'],
    step: ['images', 'database', 'catalog', 'queries', 'restore'],
    settings: ['limits', 'journal', 'copies', 'about'].map((t) => `tab_${t}`),
    table: ['data', 'columns', 'access', 'history'].map((t) => `tab_${t}`),
    filter: [...filters, ...filters.map((f) => `label_${f}`)],
    change: ['append', 'overwrite', 'delete', 'replace'],
    level: ['view', 'edit', 'manage', 'none'],
    limits: [...limits, ...limits.map((k) => `${k}_hint`)],
    copies: ['changed', 'broken', 'missing'].map((w) => `why_${w}`),
  };
  for (const [ns, names] of Object.entries(built)) {
    for (const n of names) {
      assert.ok(texts.pl.has(`${ns}.${n}`), `${ns}.${n}`);
      asked.add(`${ns}.${n}`);
    }
  }
  const literal = [...src.matchAll(/\bT\((?:[^()'`]*\? )?'([a-z_.]+)'/g)].map((m) => m[1]);
  assert.deepEqual(literal.filter((k) => !texts.pl.has(k)), []);
  assert.deepEqual([...texts.pl.keys()].filter((k) => !asked.has(k)), []);
});

test('a person reads every refusal of the server and every end of a query in words, not codes', async () => {
  await I18n.setLanguage('pl');
  const unknown = I18n.t('tables.error.unknown');
  for (const code of REASONS) {
    const { text } = explain({ message: 'raw words', reason: { code, params: {} } });
    assert.ok(text && text !== unknown && !text.includes('tables.'), `${code}: ${text}`);
  }
  for (const code of ENDINGS.filter((c) => c !== 'whole')) {
    const text = endingText({ code }, { rows: 1000, minutes: 30 });
    assert.ok(text && !text.includes('tables.') && !/\{\w+\}/.test(text), `${code}: ${text}`);
  }
  assert.equal(explain({ reason: { code: 'tables_limit', params: { field: 'minutes', least: 1, most: 1440 } } }).text, 'Najdłuższe zapytanie, w minutach: dozwolone od 1 do 1440.');
  assert.equal(explain({ reason: { code: 'tables_level', params: { level: 'manage' } } }).text, 'Tylko zarządca zbioru może to zrobić.');
});

test('row counts take the Polish form of their number, also past a thousand', async () => {
  await I18n.setLanguage('pl');
  const rows = (n) => I18n.t('tables.table.rows_all', { n, count: new Intl.NumberFormat('pl-PL').format(n) });
  assert.equal(rows(1), '1 wiersz');
  assert.equal(rows(3), '3 wiersze');
  assert.equal(rows(12), '12 wierszy');
  assert.equal(rows(48210), '48\u00a0210 wierszy');
  assert.equal(I18n.t('tables.table.rows_of', { shown: '1\u00a0204', n: 48210, all: '48\u00a0210' }), '1\u00a0204 z 48\u00a0210 wierszy');
});

test('a size is shown in the unit that reads, so a small copy is not 0 GB', async () => {
  await I18n.setLanguage('pl');
  const { fmtSize } = await import('./words.js');
  assert.equal(fmtSize(512), '512 B');
  assert.equal(fmtSize(48 * 1024), '48 KB');
  assert.equal(fmtSize(3.5 * 1024 ** 2), '3,5 MB');
  assert.equal(fmtSize(16 * 1024 ** 3), '16 GB');
  assert.equal(fmtSize(7.4 * 1024 ** 4), '7,4 TB');
});
