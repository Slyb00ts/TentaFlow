// =============================================================================
// File: screen-words.test.js
// Purpose: The Polish console speaks Polish. A text of `i18n/pl.json` equal to
//          the English one may hold only names and words both languages share,
//          and no screen carries English words of its own or a browser window.
// =============================================================================

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const ROOT = fileURLToPath(new URL('../', import.meta.url));
const locale = (lang) => new Map(flatten(JSON.parse(readFileSync(`${ROOT}i18n/${lang}.json`, 'utf8'))));
const pl = locale('pl');
const en = locale('en');

// Names of products, standards and formats.
const NAMES = `
  anyraid autogluon avro code core debian devops direct docker draid elastic excel face fedora git
  gzip hugging infiniband intel iser kata lidar linux machine macos markdown mdadm mergerfs milvus nsys
  nvme nvme-cli nvmet oauth openapi openqasm openzfs pcie postgresql powerpoint protobuf python robot
  rocprof roce samba smartmontools snappy snapraid studio sudoers swagger tentabus tentaflow tentagraf tentanas
  tentanas-helper tentaquant thrift time toolkit top top-p ubuntu wasmi wasmtime wi-fi windows word zstandard zstd
  deutsch english español français polski
`.trim().split(/\s+/);

// Words that are the same in Polish.
const SHARED = `
  administrator agent alarm alias audio auto benchmark bucket chat diagram e-mail elem element endpoint folder
  format fragment gen histogram host import info kwh laptop limit link log login logo max menu min model null offline
  online operator plan port portal program prompt regex region schema separator shift start status stdin stop
  swap symbol system tablet tag terminal test tester tok token trend web
`.trim().split(/\s+/);

// Screens the owner wants to keep under their English names, and the words that come from them.
const SCREENS = `
  addon addons builder clusters dashboard flow mesh playground scheduler skills
`.trim().split(/\s+/);

function* flatten(node, path = '') {
  for (const [key, value] of Object.entries(node)) {
    if (value && typeof value === 'object') yield* flatten(value, `${path}${key}.`);
    else yield [`${path}${key}`, value];
  }
}

// Placeholders, markup, addresses, file names, anything with a digit or an underscore and abbreviations are no words.
const wordsOf = (text) => (text
  .replace(/\{[^}]*\}|<[^>]+>|&\w+;|\S*(?:\/\/|[\w-]\.[a-z]|@)\S*/g, ' ')
  .match(/[\p{L}\p{N}_-]+/gu) || [])
  .filter((word) => word.length > 2 && !/[\d_]/.test(word) && word !== word.toUpperCase())
  .map((word) => word.toLowerCase());

test('a Polish text equal to the English one holds only names and shared words', () => {
  const known = new Set([...NAMES, ...SHARED, ...SCREENS]);
  // The edit window of a service keeps its own words on the owner's request.
  const same = [...pl].filter(([key, text]) => en.get(key) === text && !key.startsWith('services_edit.'));
  assert.deepEqual(same.filter(([, text]) => wordsOf(text).some((word) => !known.has(word))), []);
  const used = new Set(same.flatMap(([, text]) => wordsOf(text)));
  assert.deepEqual([...known].filter((word) => !used.has(word)), [], 'a word no text needs is off the list');
});

// A text a screen writes itself: between tags, in an attribute people read or hear, in a message.
const OWN_TEXT = [
  /(?<=[\w"'/}])>([^<>`$={}+]*[A-Za-z]{3}[^<>`$={}+]*)(?<!\?)<(?=[/a-z])/g,
  /\s(?:title|label|placeholder|message|aria-label|heading|hint|description|alt|empty-text)=(?:"([^"$]+)"|'([^'$]+)')/g,
  /\.(?:textContent|title|placeholder|ariaLabel)\s*=\s*(?:'([^'$]+)'|"([^"$]+)")/g,
  /setAttribute\('(?:title|label|placeholder|message|aria-label|heading|hint|description|alt|empty-text)',\s*(?:'([^']+)'|"([^"]+)")/g,
  /\btoast\(\s*(?:'([^']+)'|"([^"]+)")/g,
];
// A name of an add-on, of a product, of a protocol, of a meeting service, the word the server asks for and a kind of FHIR resource.
const OWN_NAMES = new Set(['contacts', 'elastic array', 'nvme-of', 'zoom', 'prod', 'patient']);
const ENGLISH = /\b(?:the|and|are|is|not|no|your|you|with|for|this|that|to|of|from|when|failed|loading|cannot|unknown|invalid)\b/i;
const FOREIGN = /(?:^|\/)(?:vendor|generated|node_modules|assets)\/|\.test\.js$|\/_|glue|jsqr/;

const sources = readdirSync(`${ROOT}js`, { recursive: true })
  .filter((file) => file.endsWith('.js') && !FOREIGN.test(file))
  .map((file) => [file, readFileSync(`${ROOT}js/${file}`, 'utf8').replace(/^\s*(?:\/\/|\*|\/\*).*$|<!--[^]*?-->/gm, '')]);

test('a screen has no English words of its own and opens no window of the browser', () => {
  const polish = new Set([...pl.values()].map((text) => text.toLowerCase()));
  const translated = new Set([...en.values()].map((text) => text.toLowerCase()).filter((text) => !polish.has(text)));
  const english = (text) => !OWN_NAMES.has(text.toLowerCase()) && (ENGLISH.test(text) || translated.has(text.toLowerCase()));
  const found = [];
  for (const [file, source] of sources) {
    if (/(?<![\w.])window\.(?:prompt|confirm|alert)\(|(?<![\w.])(?:confirm|prompt)\((?:['"`]|t\(|T\(|I18n)/.test(source)) found.push(`${file}: a window of the browser`);
    for (const shape of OWN_TEXT) for (const hit of source.matchAll(shape)) {
      const text = hit.slice(1).find(Boolean).replace(/\s+/g, ' ').trim();
      if (english(text)) found.push(`${file}: ${text}`);
    }
  }
  assert.deepEqual(found, []);
});

test('every text a screen names is there, in every language', () => {
  const named = new Set(sources.flatMap(([, source]) => [...source.matchAll(/I18n\.t\(\s*'([\w.-]+)'|data-i18n(?:-\w+)?="([\w.-]+)"/g)].map((hit) => hit[1] ?? hit[2])));
  assert.deepEqual([...named].filter((key) => !/[._]$/.test(key) && !pl.has(key)), []);
  for (const lang of ['en', 'de', 'es', 'fr']) {
    const other = locale(lang);
    assert.deepEqual([...pl.keys()].filter((key) => !other.has(key)), [], lang);
    assert.deepEqual([...other.keys()].filter((key) => !pl.has(key)), [], lang);
  }
});
