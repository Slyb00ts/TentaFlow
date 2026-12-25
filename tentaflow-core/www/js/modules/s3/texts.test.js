// ===== File: modules/s3/texts.test.js - every sentence of "Magazyn danych" in five languages, and every refusal of the server worded =====

import { I18n, WWW_ROOT } from '../tentabus/_test-setup.js';
import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const { LOCAL_REASONS, REASONS, errorText, explain, localError, viewerIsAdmin, viewerRunsPlatform } = await import('./errors.js');
const { GROUNDS } = await import('./rights.js');
const { KINDS } = await import('./bucket-model.js');
const { SECTIONS, TABS } = await import('./routes.js');
const { DOUBTS, STANDARD } = await import('./describe-model.js');

const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const bundles = Object.fromEntries(LOCALES.map((l) => [l, JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${l}.json`), 'utf8')).s3]));
const flatten = (obj, prefix = '') => Object.entries(obj).flatMap(([k, v]) => (v && typeof v === 'object' ? flatten(v, `${prefix}${k}.`) : [[`${prefix}${k}`, v]]));
const texts = Object.fromEntries(LOCALES.map((l) => [l, new Map(flatten(bundles[l]))]));
const placeholders = (s) => [...new Set([...s.matchAll(/\{(\w+)(?:\|[^}]*)?\}/g)].map((m) => m[1]))].sort();

after(() => I18n.setLanguage('pl'));

test('the five languages hold the same texts with the same values in them', () => {
  for (const l of LOCALES) {
    assert.deepEqual([...texts[l].keys()].sort(), [...texts.pl.keys()].sort(), `keys in ${l}`);
    for (const [key, text] of texts[l]) {
      assert.ok(text.trim(), `${key} in ${l} is empty`);
      assert.deepEqual(placeholders(text), placeholders(texts.pl.get(key)), `${key} in ${l}`);
      for (const [, forms] of text.matchAll(/\{\w+\|([^}]*)\}/g)) assert.equal(forms.split('|').length, l === 'pl' ? 3 : 2, `forms of ${key} in ${l}`);
    }
  }
});

test('every text the screens ask for is there, and none is left that they do not', () => {
  const src = ['../s3.js', ...readdirSync(import.meta.dirname).filter((f) => f.endsWith('.js') && !f.endsWith('.test.js'))]
    .map((f) => readFileSync(join(import.meta.dirname, f), 'utf8')).join('\n');
  const asked = new Set([...src.matchAll(/'([a-z_]+(?:\.[a-z_]+)?)'/g)].map((m) => m[1]).filter((k) => texts.pl.has(k)));
  // Names put together from a value: each with every value it can have.
  const built = {
    kind: KINDS, tab: TABS, section: SECTIONS, state: ['ok', 'damaged', 'full', 'silent', 'stopped', 'off'], node: ['state_ok', 'state_off', 'state_broken', 'state_silent'], purge: ['kept', 'kept_until', 'kept_hold', 'kept_other', 'left', 'left_until', 'left_hold', 'left_other'],
    who: ['user', 'group', 'key', 'other', ...['user', 'group', 'key'].flatMap((t) => [`tab_${t}`, `pick_${t}`]), 'type_user', 'type_group'],
    level: ['read', 'write', 'full', 'deny', 'listing', 'rule'], action: ['read', 'write', 'admin'],
    key: ['folder_rw', 'folder_r'], rotate: ['after_day', 'after_week', 'after_now'], unsaved: ['rotated_day', 'rotated_week', 'rotated_now'],
    ground: [...GROUNDS, 'acl_group', 'acl_deny_group'], error: [...REASONS, ...LOCAL_REASONS, 'role_read', 'role_write', 'role_admin', 'role_keys'],
    field: ['name', 'buckets', 'prefixes', 'source_ips', 'tags', 'origins', 'methods', 'rules', 'days', 'subject', 'grant', 'date', 'project', 'owner', 'fields', 'naming', 'kinds', 'archive'],
    held: ['line_likely', 'line_first', 'line_last', 'spare_versions', 'spare_old', 'spare_uploads'],
    what: DOUBTS, usual: STANDARD.map((n) => n.replace('-', '_')), describe: ['not_list', 'not_number', 'not_date'],
    sent: [...['file', 'result', 'why', 'time', 'size', 'sender', 'source', 'algorithm', 'claimed', 'computed', 'part'].map((c) => `r_${c}`), 'damaged_title', 'damaged_text', 'damaged_open'],
    fields: ['text', 'list', 'number', 'date'],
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

test('every refusal the server can give has its own words in every language', async () => {
  const rust = join(WWW_ROOT, '..', 'src');
  const files = ['dispatch/s3.rs', 's3/console.rs', 's3/mod.rs', 's3/setup.rs', 's3/index/mod.rs', ...readdirSync(join(rust, 'dispatch/s3')).map((f) => `dispatch/s3/${f}`)].filter((f) => f.endsWith('.rs'));
  const codes = new Set(files.flatMap((f) => [...readFileSync(join(rust, f), 'utf8').matchAll(/\b(?:refuse|reason|refusal)\(\s*"([a-z_]+)"/g)].map((m) => m[1])));
  assert.ok(codes.size > 20, `found ${codes.size} codes in the server`);
  assert.deepEqual([...codes].filter((c) => !REASONS.includes(c) && !GROUNDS.includes(c)), []);
  const params = { until_ms: '1829084400000', mode: 'GOVERNANCE', name: 'vm-s3-2', node: 'n2', limit: '1000', max_secs: '604800', field: 'name', permission: 's3.read', folder: '/srv/s3', account: 'tentaflow', port: '9000', address: '10.0.0.9', size: '1024', need: '1073741824', table: 'onkologia.skany' };
  for (const l of LOCALES) {
    await I18n.setLanguage(l);
    const general = errorText(localError('a_code_from_a_newer_server'));
    for (const code of [...REASONS, ...LOCAL_REASONS]) {
      const text = errorText(localError(code, params, 'raw server text'));
      assert.notEqual(text, general, `${code} in ${l}`);
      assert.doesNotMatch(text, /s3\.error|raw server text|\{\w|undefined|NaN/, `${code} in ${l}`);
    }
  }
});

test('what turning the addon off does to the store has its own words in every language', () => {
  const rust = readFileSync(join(WWW_ROOT, '..', 'src/s3/native.rs'), 'utf8');
  const [, disabling] = rust.split('fn native_disable_consequences');
  const kinds = new Set([...disabling.split('\n}\n')[0].matchAll(/kind: "([a-z0-9_]+)"/g)].map((m) => m[1]));
  assert.ok(kinds.size > 2, `found ${kinds.size} kinds in the server`);
  for (const l of LOCALES) {
    const worded = JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${l}.json`), 'utf8')).addon_disable.consequences;
    assert.deepEqual([...kinds].filter((k) => !worded[k]), [], l);
  }
});

test('a refusal is worded from its code and values, and the raw text waits in the details', async () => {
  await I18n.setLanguage('pl');
  const at = (code, params, message) => explain(localError(code, params, message));
  assert.equal(at('retention', { mode: 'COMPLIANCE', until_ms: String(new Date(2027, 11, 18, 12).getTime()) }).text, 'Tego pliku nikt nie usunie do 18.12.2027. Tego zakazu nie da się skrócić.');
  assert.equal(at('invalid', { field: 'noncurrent_days', index: '1' }).text, 'Popraw pole: liczba dni. Chodzi o pozycję 2.');
  assert.equal(at('role', { permission: 's3.admin' }).text, 'To może zrobić tylko administrator magazynu.');
  // A silent node is named only to the one who runs the store. Who runs the platform too is sent to Mesh,
  // where the node is looked at; a store administrator without Mesh is told whom to tell; anybody else what to do.
  viewerIsAdmin(true);
  viewerRunsPlatform(true);
  assert.match(at('node_unreachable', { name: 'vm-s3-2', outcome: 'unknown' }).text, /vm-s3-2 nie odpowiada.*Sprawdź węzeł w Mesh.*Sprawdź to, zanim ją powtórzysz/);
  viewerRunsPlatform(false);
  const storeOnly = at('node_unreachable', { name: 'vm-s3-2', outcome: 'unknown' }).text;
  assert.match(storeOnly, /vm-s3-2 nie odpowiada.*Zgłoś to administratorowi platformy.*Sprawdź to, zanim ją powtórzysz/);
  assert.doesNotMatch(storeOnly, /Mesh/);
  viewerIsAdmin(false);
  const other = at('node_unreachable', { name: 'vm-s3-2', outcome: 'unknown' }).text;
  assert.doesNotMatch(other, /vm-s3-2|węzeł/i);
  assert.match(other, /Część magazynu chwilowo nie odpowiada.*zgłoś to administratorowi magazynu.*Sprawdź to, zanim ją powtórzysz/);
  assert.equal(at('quota_exceeded', { bucket: 'cmc-dicom' }).text.startsWith('cmc-dicom: '), true);
  assert.deepEqual(at('brand_new', {}, 'raw text'), { code: 'brand_new', text: 'Nie udało się tego zrobić. Spróbuj ponownie za chwilę.', tech: 'raw text' });
  assert.equal(at('legal_hold', {}, 'raw text').tech, '');
  // No answer at all is the network's fault; a fault of the page is not called that.
  assert.equal(explain(new Error('timeout')).code, 'offline');
  assert.equal(explain(new TypeError('x is not a function')).code, '');
});
