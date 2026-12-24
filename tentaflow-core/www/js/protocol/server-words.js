// =============================================================================
// File: protocol/server-words.js
// Purpose: What the server says in English, told to a Polish reader. The server
//          writes its refusals once, for the log and for programs; the page
//          finds the sentence for one in `i18n/server/pl.json`, by the text it
//          has in the code of the server. A text nobody gave a sentence is told
//          by what kind of refusal it is, and its own words are kept for the
//          technical details. English and the other languages show it as it is.
// Example: worded(err).message  -> 'Nie ma takiego klucza.'
//          serverText(err)      -> 'api key not found', to tell refusals apart
//          technicalDetail('…') -> the text behind a sentence that leaves something out
// =============================================================================

import { I18n } from '../i18n.js';

const TRANSPORT = /^protocol error \w+: ?/;

/** A code, alone or before a text or in brackets after it. The screen it belongs to has words for it; `codes` has the rest. */
const CODE = /^(refusal:|[a-z0-9_]+\.[a-z0-9_.]+(:|$)|[a-z0-9]+(_[a-z0-9]+)*$|[a-z0-9]+(_[a-z0-9]+)+(:| \w+=))|\[\w+:\w/;
const POLISH = /[ąćęłńóśźż]|\b(nie|jest|ma|brak|wybierz|wpisz|podaj|dodaj|najpierw)\b/i;

/** Fewer letters than this around what a text quotes, and it says nothing by itself. */
const TELLING = 8;
const PLACE = /\{([^{}]*)\}/g;

const oneLine = (text) => text.replace(/\s+/g, ' ').trim();
const escaped = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** Whether a text of the server is a code or only wraps another text, so it needs no sentence of its own. */
export const isCode = (text) => CODE.test(text);
export const isWrapping = (text) => text.replace(PLACE, '').replace(/[^\p{L}]/gu, '').length < TELLING;

/** The names of the places of a text; a place without a name has its number. */
export function placesOf(text) {
  let unnamed = 0;
  return [...text.matchAll(PLACE)].map(([, inside]) => {
    const name = /^[a-zA-Z_]\w*/.exec(inside)?.[0];
    if (name) return name;
    unnamed += 1;
    return String(unnamed);
  });
}

/** The sentences by their text, and those with places as patterns, the most telling first. */
function compile(words) {
  const patterns = [];
  for (const [text, sentence] of Object.entries(words.sentences)) {
    if (!text.includes('{')) continue;
    const parts = text.split(PLACE).filter((_, index) => index % 2 === 0);
    patterns.push({
      pattern: new RegExp(`^${parts.map(escaped).join('([\\s\\S]*?)')}$`),
      places: placesOf(text),
      weight: parts.join('').length,
      sentence,
    });
  }
  return patterns.sort((a, b) => b.weight - a.weight);
}

const compiled = new WeakMap();

/** `{ sentence, whole }` for a text of the server; `whole` when the sentence leaves nothing out. */
export function lookUp(words, text) {
  const line = oneLine(text);
  const exact = Object.hasOwn(words.sentences, line) ? words.sentences[line] : null;
  if (exact) return { sentence: exact, whole: true };
  if (!compiled.has(words)) compiled.set(words, compile(words));
  for (const { pattern, places, sentence } of compiled.get(words)) {
    const found = pattern.exec(line);
    if (!found) continue;
    const values = Object.fromEntries(places.map((name, index) => [name, found[index + 1]]));
    const used = new Set();
    const said = sentence.replace(/\{(\w+)\}/g, (match, name) => {
      used.add(name);
      return values[name] ?? match;
    });
    return { sentence: said, whole: places.every((name) => used.has(name)) };
  }
  return null;
}

/** The sentence of a code no screen has words for. */
function codeOf(words, text) {
  const [code] = /^[\w.]+/.exec(text) ?? [];
  return Object.hasOwn(words.codes, code) ? { sentence: words.codes[code], whole: code === text } : null;
}

// What stood behind the last sentences that left something out, for whoever shows one.
const MAX_KEPT = 40;
const behind = new Map();

function keep(sentence, text) {
  behind.delete(sentence);
  behind.set(sentence, text);
  if (behind.size > MAX_KEPT) behind.delete(behind.keys().next().value);
}

/** The text of the server behind a message on the screen; empty when the message says all there is. */
export function technicalDetail(message) {
  const shown = String(message ?? '');
  for (const [sentence, text] of [...behind].reverse()) if (shown.includes(sentence)) return text;
  return '';
}

/** A text of the server as a sentence of the page. `code` is the kind of the refusal. */
export function sentenceOf(text, code) {
  const words = I18n.serverWords();
  const said = String(text ?? '').replace(TRANSPORT, '');
  if (!words || said === '') return said;
  const found = isCode(said) ? codeOf(words, said) : lookUp(words, said);
  if (found) {
    if (!found.whole) keep(found.sentence, said);
    return found.sentence;
  }
  const kind = words.kinds[code];
  if (!kind || isCode(said) || POLISH.test(said)) return said;
  keep(kind, said);
  return kind;
}

/** What the server said, in its own words, for a screen that tells refusals apart by them. */
export const serverText = (error) => String(error?.said ?? error?.message ?? error ?? '');

/** `error` with its message in the language of the page. One with a reason is the screen's to word. */
export function worded(error) {
  if (!error || error.reason || !I18n.serverWords()) return error;
  const text = serverText(error);
  const code = error.code ?? (error instanceof Error ? 'Page' : undefined);
  const message = sentenceOf(text, code);
  if (message !== text) Object.assign(error, { message, said: text });
  return error;
}
