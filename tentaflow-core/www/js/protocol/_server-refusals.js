// =============================================================================
// File: protocol/_server-refusals.js
// Purpose: The texts the server refuses a request with, read from its sources:
//          what is given to `ProtocolError::…` and to the functions of a file
//          that make one of a text. Used by the test that lets no English one
//          through to a Polish screen.
// Example: refusals('/repo/tentaflow-core/src')
//          -> [{ file: 'dispatch/bus.rs', line: 812, kind: 'NotFound', text: 'model not found' }]
// =============================================================================

import { readdirSync, readFileSync } from 'node:fs';
import { join, relative } from 'node:path';

const KINDS = { bad_request: 'BadRequest', not_found: 'NotFound', internal: 'Internal' };
const LITERAL = /(?<![br#'])"((?:[^"\\]|\\[\s\S])*)"/;

function* sources(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name !== 'tests') yield* sources(path);
    } else if (/\.rs$/.test(entry.name) && !/(^|_)tests?\b/.test(entry.name.replace(/\.rs$/, ''))) yield path;
  }
}

/** Where the bracket opened before `from` closes, and the commas between what it holds in `commas`. */
function closing(source, from, commas = []) {
  let depth = 1;
  let at = from;
  for (; depth && at < source.length; at += 1) {
    const c = source[at];
    if (c === '"') {
      for (at += 1; source[at] !== '"'; at += 1) if (source[at] === '\\') at += 1;
    } else if (c === "'" && /^'(\\.|[^\\])'/.test(source.slice(at, at + 4))) at += source[at + 1] === '\\' ? 3 : 2;
    else if (c === '/' && source[at + 1] === '/') at = source.indexOf('\n', at);
    else if (c === '(' || c === '{') depth += 1;
    else if (c === ')' || c === '}') depth -= 1;
    else if (c === ',' && depth === 1) commas.push(at);
  }
  return at - 1;
}

/** The text as the server sends it, with its places left as `{name}`. */
const unescaped = (text) => text
  .replace(/\\\r?\n\s*/g, '')
  .replace(/\\n/g, '\n').replace(/\\t/g, '\t')
  .replace(/\\u\{([0-9a-fA-F]+)\}/g, (_, code) => String.fromCodePoint(parseInt(code, 16)))
  .replace(/\\(["'\\])/g, '$1');

/** The functions of a file that turn a text into a refusal without a reason a screen words: name -> place of the text. */
function makers(source) {
  const found = new Map();
  for (const made of source.matchAll(/\bfn (\w+)(?:<[^>]*>)?\(([^)]*)\)\s*->\s*ProtocolError\s*\{/g)) {
    const place = made[2].split(',').findIndex((parameter) => /^\s*(?:message|msg|detail|text):/.test(parameter));
    const body = source.slice(made.index + made[0].length, closing(source, made.index + made[0].length));
    if (place >= 0 && !/\.because\(/.test(body)) found.set(made[1], place);
  }
  return found;
}

export function refusals(root) {
  const found = [];
  for (const path of sources(root)) {
    let source = readFileSync(path, 'utf8');
    const tests = source.search(/#\[cfg\(test\)\]\s*(pub(\(crate\))? )?mod \w+ \{/);
    if (tests >= 0) source = source.slice(0, tests);
    const own = makers(source);
    const call = new RegExp(`ProtocolError::(new|bad_request|not_found|internal)\\s*\\(${own.size ? `|(?<![\\w:.]|fn )(${[...own.keys()].join('|')})\\(` : ''}`, 'g');
    for (const at of source.matchAll(call)) {
      const start = at.index + at[0].length;
      const commas = [];
      const end = closing(source, start, commas);
      const place = own.get(at[2]) ?? 0;
      const given = place ? source.slice(commas[place - 1] + 1, commas[place] ?? end) : source.slice(start, end);
      const text = LITERAL.exec(given)?.[1];
      if (text === undefined || /^\s*\.because\(/.test(source.slice(end + 1, end + 80))) continue;
      const kind = KINDS[at[1]] ?? /\b(?:ProtocolErrorCode|Code|C)::(\w+)/.exec(given)?.[1] ?? '';
      found.push({ file: relative(root, path), line: source.slice(0, at.index).split('\n').length, kind, text: unescaped(text) });
    }
  }
  return found;
}
