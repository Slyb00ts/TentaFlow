import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const LANGS = ['pl', 'en', 'de', 'es', 'fr'];
const read = (path) => readFileSync(path, 'utf8');
const load = (l) => JSON.parse(read(fileURLToPath(new URL(`../../../i18n/${l}.json`, import.meta.url))));
const flat = (o, p = '') => Object.entries(o).flatMap(([k, v]) => (v && typeof v === 'object' ? flat(v, `${p}${k}.`) : [[`${p}${k}`, v]]));
const limitKeys = (pack) => flat(pack.services_edit, 'services_edit.').filter(([key]) => key.startsWith('services_edit.limits_'));
const slaOf = (pack) => new Map(flat(pack.sla, 'sla.').concat(flat(pack.tentabus.consumer.sla, 'tentabus.consumer.sla.'), limitKeys(pack)));
const vars = (s) => [...String(s).matchAll(/\{(\w+)\}/g)].map((x) => x[1]).sort().join(',');

/** The comparison the screen relies on: same keys, same placeholders, right plural forms, nothing empty. */
export function checkParity(packs) {
  const problems = [];
  const base = slaOf(packs.pl);
  for (const lang of LANGS) {
    const own = slaOf(packs[lang]);
    for (const key of base.keys()) if (!own.has(key)) problems.push(`${lang} lacks ${key}`);
    for (const key of own.keys()) if (!base.has(key)) problems.push(`${lang} has extra ${key}`);
    for (const [key, value] of own) {
      if (!String(value).trim()) problems.push(`${lang} ${key} is empty`);
      if (base.has(key) && vars(value) !== vars(base.get(key))) problems.push(`${lang} ${key} placeholders`);
      for (const m of String(value).matchAll(/\{\w+((?:\|[^}|]*)+)\}/g)) {
        const forms = m[1].split('|').length - 1;
        if (forms !== (lang === 'pl' ? 3 : 2)) problems.push(`${lang} ${key} plural forms`);
      }
    }
  }
  return problems;
}

const packs = Object.fromEntries(LANGS.map((l) => [l, load(l)]));

test('the SLA texts have the same keys, placeholders and plural forms in all five languages', () => {
  assert.ok(slaOf(packs.pl).size > 150);
  assert.deepEqual(checkParity(packs), []);
});

