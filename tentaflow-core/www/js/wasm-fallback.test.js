// =============================================================================
// File: wasm-fallback.test.js - the wasm2js twin must decode like the wasm
// =============================================================================
// Runs the real protocol glue with the WebAssembly global removed, which is the
// state of a WKWebView under iOS Lockdown Mode. The twin is a build artefact
// (needs binaryen's wasm2js), so a tree without it skips and names the reason.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { initWithFallback } from './wasm-fallback.js';

const glueUrl = new URL('./protocol/wasm_glue.js', import.meta.url);
const twinUrl = new URL('./protocol/wasm_glue_asm.js', import.meta.url);
const skip = existsSync(fileURLToPath(twinUrl))
  ? false
  : `${fileURLToPath(twinUrl)} is absent - build tentaflow-core with wasm2js installed`;

test('i64 arguments and results match the native module, across exports and imports', { skip }, async () => {
  // Query strings give each run its own glue instance, so native and twin do not
  // share module state.
  const native = await import(`${glueUrl.href}?native`);
  await native.default({ module_or_path: readFileSync(new URL('./protocol/wasm_glue_bg.wasm', import.meta.url)) });
  const body = Uint8Array.of(0xa1, 0x64, 0x50, 0x69, 0x6e, 0x67, 0xf6);
  const expected = native.encodeEnvelopeDirect(0x1234567890abcdefn, 42n, 0, body);
  // A state_write op `set __ui.n = <int>`: the module hands each integer to the
  // glue's I64/U64 casts, imports that wasm2js calls with a (low, high) pair.
  const path = [0x82, 0x64, 0x5f, 0x5f, 0x75, 0x69, 0x61, 0x6e];
  const setN = (int) => Uint8Array.of(0x81, 0xa2, 0x00, ...path, 0x01, 0xa2, 0x00, 0x00, 0x01, ...int);
  const ints = [
    [0x01],
    [0x24],
    [0x1b, 0x00, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01],
    [0x3b, 0x0f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
    [0x1b, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
  ];
  const decoded = ints.map((int) => native.decodeUiPatchOps(setN(int))[0].op.value);
  assert.deepEqual(decoded, [1n, -5n, 2n ** 53n + 1n, -(2n ** 60n), 2n ** 64n - 1n]);

  const saved = globalThis.WebAssembly;
  delete globalThis.WebAssembly;
  try {
    const twin = await import(`${glueUrl.href}?twin`);
    await initWithFallback(twin.default, twinUrl);
    const got = twin.encodeEnvelopeDirect(0x1234567890abcdefn, 42n, 0, body);
    assert.deepEqual([...got], [...expected]);
    // u64 getters come back through setTempRet0.
    const view = twin.decodeEnvelope(got);
    assert.equal(view.correlation_id, 0x1234567890abcdefn);
    assert.equal(view.sequence, 42n);
    assert.deepEqual(ints.map((int) => twin.decodeUiPatchOps(setN(int))[0].op.value), decoded);
  } finally {
    globalThis.WebAssembly = saved;
  }
});

test('a module importing its own functions from env keeps them beside the i64 helpers', async () => {
  const twin = `data:text/javascript,${encodeURIComponent(
    'export function asmFunc(imports) { const calc = imports.env.calc; return { run: () => calc(2) }; }\n'
      + 'export const i64Results = [];\nexport const i64Imports = [];\n',
  )}`;
  const saved = globalThis.WebAssembly;
  delete globalThis.WebAssembly;
  try {
    const init = () => WebAssembly.instantiate(new Uint8Array(0), { env: { calc: (x) => x * 21 } });
    const instance = await initWithFallback(init, twin);
    assert.equal(instance.exports.run(), 42);
  } finally {
    globalThis.WebAssembly = saved;
  }
});
