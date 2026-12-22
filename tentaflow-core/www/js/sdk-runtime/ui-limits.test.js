// =============================================================================
// File: sdk-runtime/ui-limits.test.js
// Description: The renderers apply the catalog's limits (generated from
// tentaflow-sdk-spec, which Core's tree walk enforces) and their own display
// preconditions; a value either refuses is a DisplayError, which the
// component renderer turns into a placeholder instead of failing the panel.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkLimits, DisplayError } from './ui-limits.js';

const here = dirname(fileURLToPath(import.meta.url));

test('limits refuse with a DisplayError, by instant, characters and condition', () => {
  const refuses = (owner, values) => assert.throws(() => checkLimits(owner, values), DisplayError);
  // The same instant with and without seconds is an ordered range.
  assert.doesNotThrow(() => checkLimits('DateTimePicker',
    { min_datetime: '2026-12-16T12:00:00', max_datetime: '2026-12-16T12:00' }));
  refuses('DateTimePicker', { min_datetime: '2026-12-16T12:00:01', max_datetime: '2026-12-16T12:00' });
  // Initials are counted in characters, as Rust counts them (catalog: 1-3).
  assert.doesNotThrow(() => checkLimits('AvatarRef.Initials', { initials: '\u0141\u017b\u0106' }));
  refuses('AvatarRef.Initials', { initials: 'ABCD' });
  // A chip prefix is counted in UTF-8 bytes (catalog: 1..=8 bytes).
  assert.doesNotThrow(() => checkLimits('ChipPrefix', { text: '\u0141\u0141\u0141\u0141' }));
  refuses('ChipPrefix', { text: '\u0141\u0141\u0141\u0141\u0141' });
  assert.doesNotThrow(() => checkLimits('Badge', { count: null, max: 0 }));
  refuses('Badge', { count: { kind: 'literal', value: 3 }, max: 0 });
});

// A throw in a renderer that judges a value of the right type by its size,
// length, emptiness, order or repetition. Core passes such a value when the
// catalog allows it, so the renderer must refuse it with a DisplayError (or
// through checkLimits): any other error inside a commit rolls the Batch back
// and the resync brings the same value again.
const VALUE_RULE = /grammar|must match|invalid id|length \d|non-empty|non-blank|must be (<|<=|>|>=)|at least|at most|out of range|duplicate|repeats|\.length\s*(===|<=?)\s*0\b|===\s*''|TimeClip|positive|[^=]\s[<>]=?\s*-?\d/;

// What may still throw on such words, and why it is not a table rule.
const NOT_VALUE_RULES = [
  // The codec decodes a number into its wire type before a renderer runs.
  { all: /expected [ui](8|16|32|64)\b|must be [ui](8|16|32)\b/, why: 'wire width' },
  { file: 'data-specialised-renderer.js', has: 'must be non-negative integer', why: 'wire width (DimensionToken u8/u32)' },
  // A repeated map key is refused by the codec.
  { all: /duplicate (key|EventKind)/, why: 'repeated map key' },
  // component.rs decodes TestId with the same rule.
  { all: /Component\.test_id (length|must match)/, why: 'TestId decode' },
  // The attribute filter (on*, style, URL-like names) is a browser safety rule.
  { file: 'component-renderer.js', has: 'BindSpec.attr.name must be non-empty', why: 'attribute filter' },
  // A template reference: Core resolves every template id it names.
  { file: 'component-renderer.js', has: 'BindSpec.list.item_template_id', why: 'template reference' },
  // Where a path may point (a client-owned `__ui` path), not a value.
  { all: /must be a (__ui|client-owned) path/, why: 'path root' },
  // A StatePath has segments; an empty one is not a path.
  { file: 'layout-containers-renderers.js', has: 'hidden_unless: expected StatePath', why: 'path shape' },
  // Core's walk refuses such a List (List::validate).
  { file: 'data-list-renderer.js', has: 'non-empty items_path are exclusive', why: 'List::validate' },
  { file: 'data-list-renderer.js', has: 'sort_presets and sort_preset_path go together', why: 'List::validate' },
];

test('a renderer refuses a value only with a DisplayError', () => {
  const files = readdirSync(here)
    .filter((f) => f.endsWith('.js') && !f.endsWith('.test.js'))
    .filter((f) => f === 'data-chart-shared.js'
      || readFileSync(join(here, f), 'utf8').includes('registerComponentRenderer('));
  const found = [];
  const used = new Set();
  for (const file of files) {
    const lines = readFileSync(join(here, file), 'utf8').split('\n');
    lines.forEach((line, i) => {
      if (!line.includes('throw new') || line.includes('throw new DisplayError')) return;
      let statement = line;
      for (let j = i + 1; !statement.trimEnd().endsWith(';') && j < i + 6; j++) statement += ` ${lines[j].trim()}`;
      const guard = line.includes('if (') ? line.split('throw')[0] : lines[i - 1];
      if (!VALUE_RULE.test(statement) && !VALUE_RULE.test(guard)) return;
      const allowed = NOT_VALUE_RULES.find((a) => (a.all ? a.all.test(statement)
        : a.file === file && statement.includes(a.has)));
      if (allowed) used.add(allowed);
      else found.push(`${file}:${i + 1}: ${statement.trim()}`);
    });
  }
  // A catch that throws a new error of another class turns a DisplayError
  // from a probe or a formatter back into a commit failure.
  for (const file of readdirSync(here).filter((f) => f.endsWith('.js') && !f.endsWith('.test.js'))) {
    const src = readFileSync(join(here, file), 'utf8');
    for (const m of src.matchAll(/\bcatch\b\s*(?:\(\s*\w+\s*\))?\s*\{/g)) {
      let depth = 1;
      let end = m.index + m[0].length;
      for (; end < src.length && depth > 0; end++) {
        if (src[end] === '{') depth++;
        else if (src[end] === '}') depth--;
      }
      const body = src.slice(m.index + m[0].length, end - 1);
      for (const t of body.matchAll(/throw new (\w+)/g)) {
        if (t[1] === 'DisplayError') continue;
        found.push(`${file}:${src.slice(0, m.index).split('\n').length}: catch rethrows as ${t[1]}`);
      }
    }
  }
  assert.deepEqual(found, [], 'value rules that would fail the commit');
  assert.deepEqual(NOT_VALUE_RULES.filter((a) => !used.has(a)).map((a) => a.why), [], 'stale exceptions');
});
