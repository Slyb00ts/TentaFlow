// =============================================================================
// File: protocol/server-words.test.js
// Purpose: No English text of the server reaches a Polish screen. Reads the
//          refusals out of the sources of the server: each has a sentence in
//          `i18n/server/pl.json`, is a code a screen has words for, or speaks to
//          the author of a client and is told by its kind.
// =============================================================================

import '../modules/tentabus/_test-setup.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { refusals } from './_server-refusals.js';

const { I18n } = await import('/js/i18n.js');
const { isCode, isWrapping, lookUp, placesOf, sentenceOf, serverText, technicalDetail, worded } = await import('/js/protocol/server-words.js');

const CORE = new URL('../../../src/', import.meta.url);
const words = I18n.serverWords();
const oneLine = (text) => text.replace(/\s+/g, ' ').trim();
const texts = refusals(fileURLToPath(CORE)).map((refusal) => ({ ...refusal, text: oneLine(refusal.text) }));

// The codes a text begins with by the name of their constant.
const NAMED_CODE = /^\{[A-Z_]+\}:/;

// What only a wrong client asks for: a field or a variant by its name in the code, a value outside a closed list, the
// wrong kind of message. The page never does; if it did, the kind of the refusal says what to do.
const FOR_THE_AUTHOR = [
  /\b[a-z]+[0-9]*_[a-z_0-9]+\b/,
  /\bvariants?\b/i,
  /^(un)?expected /,
  /\b(misrouted|assertion|CBOR|decode failed|superseded by|mesh (execution )?context|streaming)\b/,
  /^(not an?|'\{\}' is not an?|that|DevicesResponse) .*request$/,
  /\bmust be ('?[\w-]+'?(, | or |\/|\|| \| ))/,
  /^unknown [a-z][\w -]* '?\{/i,
  /Request\b/,
  /^(stream|unsupported stream|tag 0x)/,
];

// The screens of data protection word the refusals of these files by the English text itself.
const WORDED_THERE = new Set(['dispatch/compliance_admin.rs', 'dispatch/text_rules.rs']);

const speaking = texts.filter(({ kind, text, file }) => kind !== 'Internal' && !WORDED_THERE.has(file)
  && !isCode(text) && !NAMED_CODE.test(text) && !isWrapping(text)
  && !FOR_THE_AUTHOR.some((pattern) => pattern.test(text.replace(/\{[^}]*\}/g, '{}'))));

test('every refusal of the server has a Polish sentence', () => {
  assert.ok(speaking.length > 900, `the reader of the sources finds only ${speaking.length} refusals`);
  const silent = new Map(speaking.filter(({ text }) => !Object.hasOwn(words.sentences, text)).map((refusal) => [refusal.text, refusal]));
  assert.deepEqual([...silent.values()].map(({ file, line, text }) => `${file}:${line} ${text}`), [],
    'give each text a sentence in www/i18n/server/pl.json');
});

test('every code the server refuses with has words', () => {
  const known = new Set();
  const names = (part) => Object.entries(part).forEach(([name, value]) => { known.add(name); if (typeof value === 'object') names(value); });
  names(JSON.parse(readFileSync(new URL('../../i18n/pl.json', import.meta.url), 'utf8')));
  const js = new URL('../', import.meta.url);
  const screens = readdirSync(js, { recursive: true })
    .filter((name) => /^(modules|lib|components)\/.*\.js$/.test(name) && !name.endsWith('.test.js'))
    .map((name) => readFileSync(new URL(name, js), 'utf8')).join('\n');
  const codes = texts.filter(({ kind, text }) => kind !== 'Internal' && isCode(text))
    .map(({ file, line, text }) => ({ at: `${file}:${line}`, code: /\[\w+:(\w+)/.exec(text)?.[1] ?? /^(?:refusal:)?([\w.]+)/.exec(text)[1] }));
  assert.ok(codes.length > 150, `the reader of the sources finds only ${codes.length} codes`);
  assert.deepEqual(codes.filter(({ code }) => {
    const own = code.split('.').pop();
    return !Object.hasOwn(words.codes, code) && !known.has(own) && !screens.includes(own);
  }).map(({ at, code }) => `${at} ${code}`), [], 'word the code on its screen, or in `codes` of www/i18n/server/pl.json');
});

test('every kind of refusal has a sentence for a text nobody worded', () => {
  const source = readFileSync(new URL('../../tentaflow-protocol/src/message_body.rs', CORE), 'utf8');
  const kinds = [...source.slice(source.indexOf('pub enum ProtocolErrorCode {')).split('\n}')[0].matchAll(/^ {4}(\w+) = \d+,/gm)].map((found) => found[1]);
  assert.ok(kinds.length > 10);
  assert.deepEqual(kinds.filter((kind) => !words.kinds[kind]), []);
  assert.ok(words.kinds.Page);
});

test('a sentence quotes only what its text has, and stands for a text still in the code', () => {
  const said = [
    ...texts.map(({ text }) => text),
    ...['binary-ws-client.js', 'transport.js', 'api-binary-shim.js'].map((name) => readFileSync(new URL(name, import.meta.url), 'utf8')),
  ].join('\n');
  for (const [text, sentence] of Object.entries(words.sentences)) {
    const places = new Set(placesOf(text));
    assert.deepEqual(placesOf(sentence).filter((name) => !places.has(name)), [], text);
    assert.ok(sentence.trim() && !sentence.includes('\u2014'), text);
    const longest = text.split(/\{[^{}]*\}/).sort((a, b) => b.length - a.length)[0];
    assert.ok(said.includes(longest), `no refusal says this any more: ${text}`);
  }
});

test('a text is found with what it quotes, the most telling pattern first', () => {
  const own = { kinds: {}, sentences: {
    '{what} not found': 'Nie ma: {what}.',
    "model '{name}' not found": 'Nie ma modelu {name}.',
    'limit is {} of {}': 'Najwyżej {2}.',
    'api key not found': 'Nie ma takiego klucza.',
  } };
  assert.deepEqual(lookUp(own, 'api key  not\nfound'), { sentence: 'Nie ma takiego klucza.', whole: true });
  assert.deepEqual(lookUp(own, "model 'a$&b' not found"), { sentence: 'Nie ma modelu a$&b.', whole: true });
  assert.deepEqual(lookUp(own, 'limit is 3 of 7'), { sentence: 'Najwyżej 7.', whole: false });
  assert.equal(lookUp(own, 'constructor'), null);
});

test('an unknown English text is told by its kind and kept for the technical details', () => {
  const error = worded(Object.assign(new Error('protocol error Internal: disk on fire at sector 7'), { code: 'Internal' }));
  assert.equal(error.message, words.kinds.Internal);
  assert.equal(serverText(error), 'protocol error Internal: disk on fire at sector 7');
  assert.equal(technicalDetail(`Nie zapisano. ${error.message}`), 'disk on fire at sector 7');
  assert.equal(worded(error).message, words.kinds.Internal, 'wording an error twice changes nothing');
  assert.equal(worded(new TypeError('x is undefined')).message, words.kinds.Page);
});

test('a code, a Polish text and a refusal with a reason stay the screen\'s to word, and a code of no screen has a sentence', () => {
  for (const text of ['bus.not_leader: leader_node_id=n1', 'bus.topic_not_found: topic wyniki not found', 'task_taken', 'Nie ma takiego użytkownika: już go usunięto.']) {
    assert.equal(sentenceOf(text, 'Conflict'), text);
    assert.equal(technicalDetail(text), '');
  }
  const refused = Object.assign(new Error('api key not found'), { code: 'PolicyDenied', reason: { code: 'no_right' } });
  assert.equal(worded(refused).message, 'api key not found');
  assert.equal(sentenceOf('camera_not_found', 'NotFound'), words.codes.camera_not_found);
});

test('a page in another language shows the text as it is', async () => {
  await I18n.setLanguage('de');
  assert.equal(worded(Object.assign(new Error('api key not found'), { code: 'NotFound' })).message, 'api key not found');
  await I18n.setLanguage('pl');
  assert.notEqual(worded(Object.assign(new Error('api key not found'), { code: 'NotFound' })).message, 'api key not found');
});
