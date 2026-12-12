// ============ File: ui-golden-vectors.test.js - the shared golden vectors project to the renderers' names ============
// The UI wire carries enum numbers and union discriminants; the Wasm codec turns them back into the
// names the renderers compare (`kind`, enum names). The vectors are the ones Rust produces and C#
// rebuilds (tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt), so a drift between the
// spec numbers and the codec projection fails here.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

const artifact = new URL('./wasm_glue_bg.wasm', import.meta.url);
const present = existsSync(artifact);
const skip = present ? false : 'wasm_glue_bg.wasm is missing: build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('./wasm_glue.js');
if (!skip) {
  await wasm.default({ module_or_path: readFileSync(artifact) });
}

const VECTORS = new Map(
  readFileSync(
    new URL('../../../../tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt', import.meta.url),
    'utf8',
  )
    .split('\n')
    .filter(Boolean)
    .map((line) => line.split(' ')),
);

const bytes = (name) => {
  const hex = VECTORS.get(name);
  assert.ok(hex, `vector ${name} is in vectors.txt`);
  return Uint8Array.from(hex.match(/../g), (pair) => parseInt(pair, 16));
};

const field = (component, key) => component.fields.find(([k]) => k === key)?.[1];

test('the Wasm codec artifact this file decodes with is present', () => {
  assert.ok(present, 'wasm_glue_bg.wasm is missing, so none of the golden vector tests ran');
});

test('component fields: BindRef kind and enum names', { skip }, () => {
  const text = wasm.decodeComponentCbor(bytes('text_component'));
  assert.deepEqual(field(text, 0), { kind: 'literal', value: 'Hello' });
  assert.equal(field(text, 1), 'body');
  assert.equal(field(text, 2), 'primary');
});

test('handler kind, failure policy and lane; bound path with key and index', { skip }, () => {
  const heading = wasm.decodeComponentCbor(bytes('heading_with_handler'));
  assert.deepEqual(field(heading, 0), {
    kind: 'bound',
    path: [{ kind: 'key', value: 'title' }, { kind: 'index', value: 2 }],
  });
  const [[event, handler]] = heading.handlers;
  assert.equal(event, 'click');
  assert.equal(handler.kind, 'backend');
  assert.equal(handler.lane, 'serial');
  assert.deepEqual(handler.on_failure, { kind: 'toast' });
  assert.deepEqual(handler.params, { aa: 'x', zz: 9n });
});

test('inline unions in component fields: IconRef and ValueFormat', { skip }, () => {
  const empty = wasm.decodeComponentCbor(bytes('empty_state_icon'));
  assert.deepEqual(field(empty, 0), { kind: 'named', name: 'add', size: 'lg' });
  const sum = wasm.decodeComponentCbor(bytes('text_value_format'));
  assert.deepEqual(field(sum, 6), { kind: 'number', decimals: 2n, thousands_sep: true });
});

test('shell slots, local action of a shortcut and patch op kinds', { skip }, () => {
  const shell = wasm.decodeUiPayload(bytes('panel_shell_payload'));
  const [slot] = shell.slots;
  assert.equal(slot.semantics, 'main_content');
  assert.deepEqual(slot.default_state, { kind: 'loading' });
  assert.deepEqual(slot.cache_policy, { kind: 'ttl_seconds', value: 60 });
  assert.deepEqual(slot.visibility, { kind: 'always' });

  const n2 = wasm.decodeUiPayload(bytes('panel_shell_n2_payload'));
  const { handler } = n2.shortcuts[0];
  assert.equal(handler.kind, 'local');
  assert.equal(handler.action.kind, 'toggle');
  assert.deepEqual(handler.action.path, [{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'focus' }]);

  const patch = wasm.decodeUiPayload(bytes('state_patch_payload'));
  assert.deepEqual(patch.ops.map((op) => op.op.kind), ['increment', 'append_array', 'delete']);
  assert.equal(patch.ops[0].op.delta, -2n);
});
