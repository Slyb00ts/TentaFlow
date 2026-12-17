// ===== File: sdk-runtime/renderer-field-keys-parity.test.js - renderer field-key sets match the spec schema =====
// Renderers reject any FieldMap key outside their allowed set, so a field added to the spec
// without the matching renderer change breaks every slot that sends it (the `lane` key on
// AudioCapture took down the Notes editor slot). The allowed sets are module-private, so they
// are read from source, paired through each `assertOnlyKnownFields(component.fields, SET, 'Name')`
// call, and compared with the generated schema `tentaflow-sdk-spec/.../schema/data.rs`, which
// gen_schema.py writes from the spec structs and which is committed, so no Rust build is needed.

import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const SCHEMA_URL = new URL(
  '../../../../tentaflow-sdk-spec/src/protocol/ui/schema/data.rs',
  import.meta.url,
);
const RUNTIME_DIR = fileURLToPath(new URL('./', import.meta.url));

// Spec name -> renderer label, where the Rust type carries a suffix the renderer drops.
const NAME_ALIASES = new Map([['LiveRegionComponent', 'LiveRegion']]);

// Spec components whose renderer reads known keys but does not reject unknown ones,
// so a new spec key cannot make them throw.
const LENIENT = new Set(['Divider', 'Spacer', 'Tooltip']);

// Domain renderers outside the sdk-spec catalog: they validate keys but have no schema entry.
const OUTSIDE_SPEC = new Set(['ZoneEditor']);

// Spec components without any renderer yet; component-registry-completeness.test.js lists
// them in KNOWN_MISSING. A renderer that starts validating keys must leave this set.
const UNRENDERED = new Set([]);

function parseSpecComponents() {
  const src = readFileSync(SCHEMA_URL, 'utf8');
  const out = new Map();
  const blockRe = /pub const \w+_SCHEMA: ComponentMeta = ComponentMeta \{\s*tag: (0x[0-9A-Fa-f]+),\s*name: "(\w+)",[\s\S]*?fields: &\[([\s\S]*?)\],\s*handlers:/g;
  for (const m of src.matchAll(blockRe)) {
    const fields = [...m[3].matchAll(/key: (\d+),\s*name: "(\w+)"/g)]
      .map((f) => ({ key: Number(f[1]), name: f[2] }));
    out.set(m[2], { tag: Number.parseInt(m[1], 16), fields });
  }
  return { out, declared: (src.match(/: ComponentMeta = ComponentMeta \{/g) || []).length };
}

function parseRendererKeySets() {
  const out = new Map();
  const files = readdirSync(RUNTIME_DIR).filter((f) => f.endsWith('.js') && !f.endsWith('.test.js'));
  for (const file of files) {
    const src = readFileSync(RUNTIME_DIR + file, 'utf8');
    const callRe = /assertOnlyKnownFields\(\s*component\.fields,\s*([A-Z0-9_]+),\s*'(\w+)'\s*\)/g;
    for (const m of src.matchAll(callRe)) {
      const [, constName, label] = m;
      const def = src.match(new RegExp(`const ${constName} = new Set\\(\\[([^\\]]*)\\]\\)`));
      assert.ok(def, `${file}: ${constName} (${label}) must be a literal new Set([...]) to be checked`);
      const tokens = def[1].split(',').map((s) => s.trim()).filter(Boolean);
      assert.ok(
        tokens.every((t) => /^\d+$/.test(t)),
        `${file}: ${constName} must list integer keys only, got [${def[1]}]`,
      );
      if (out.has(label)) {
        assert.deepEqual(
          [...out.get(label).keys].sort((a, b) => a - b),
          tokens.map(Number).sort((a, b) => a - b),
          `${label}: key sets in ${out.get(label).file} and ${file} disagree`,
        );
        continue;
      }
      out.set(label, { file, keys: new Set(tokens.map(Number)) });
    }
  }
  return out;
}

const sorted = (keys) => [...keys].sort((a, b) => a - b);

test('schema parser reads every ComponentMeta in data.rs', () => {
  const { out, declared } = parseSpecComponents();
  assert.ok(declared > 100, `expected the full catalog, found ${declared} ComponentMeta entries`);
  assert.equal(out.size, declared, 'every ComponentMeta block parsed with its fields');
});

test('every strict renderer allows exactly the field keys the spec defines', () => {
  const { out: spec } = parseSpecComponents();
  const renderers = parseRendererKeySets();
  const problems = [];
  for (const [name, meta] of spec) {
    const label = NAME_ALIASES.get(name) ?? name;
    const r = renderers.get(label);
    if (UNRENDERED.has(name)) {
      if (r) problems.push(`${name}: now validates keys in ${r.file}, remove it from UNRENDERED`);
      continue;
    }
    if (!r) {
      if (!LENIENT.has(name)) problems.push(`${name}: no strict key set found in any renderer`);
      continue;
    }
    if (LENIENT.has(name)) {
      problems.push(`${name}: now validates keys in ${r.file}, remove it from LENIENT`);
    }
    const want = sorted(meta.fields.map((f) => f.key)).join(',');
    const have = sorted(r.keys).join(',');
    if (want !== have) problems.push(`${name} (${r.file}): spec [${want}], renderer [${have}]`);
  }
  const specLabels = new Set([...spec.keys()].map((n) => NAME_ALIASES.get(n) ?? n));
  for (const label of renderers.keys()) {
    if (!specLabels.has(label) && !OUTSIDE_SPEC.has(label)) {
      problems.push(`${label}: renderer key set has no spec component (rename or add to OUTSIDE_SPEC)`);
    }
  }
  assert.deepEqual(problems, []);
});

test('every component with a lane field accepts its lane key', () => {
  const { out: spec } = parseSpecComponents();
  const renderers = parseRendererKeySets();
  const withLane = [...spec].filter(([, meta]) => meta.fields.some((f) => f.name === 'lane'));
  // The eight action-id carriers that gained `lane` in one regeneration.
  for (const name of ['AudioCapture', 'Toast', 'FileInput', 'SearchBox', 'MentionInput',
    'Combobox', 'Autocomplete', 'CodeEditor']) {
    assert.ok(withLane.some(([n]) => n === name), `${name} has a lane field in the spec`);
  }
  for (const [name, meta] of withLane) {
    const laneKey = meta.fields.find((f) => f.name === 'lane').key;
    const r = renderers.get(NAME_ALIASES.get(name) ?? name);
    assert.ok(r, `${name}: renderer key set found`);
    assert.ok(r.keys.has(laneKey), `${name} (${r.file}) must accept lane key ${laneKey}`);
  }
});
