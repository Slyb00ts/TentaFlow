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

test('i64 arguments and results match the native module', { skip }, async () => {
  // Query strings give each run its own glue instance, so native and twin do not
  // share module state.
  const native = await import(`${glueUrl.href}?native`);
  await native.default({ module_or_path: readFileSync(new URL('./protocol/wasm_glue_bg.wasm', import.meta.url)) });
  const body = Uint8Array.of(0xa1, 0x64, 0x50, 0x69, 0x6e, 0x67, 0xf6);
  const expected = native.encodeEnvelopeDirect(0x1234567890abcdefn, 42n, 0, body);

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
  } finally {
    globalThis.WebAssembly = saved;
  }
});
