// ===== File: sdk-runtime/bigint-state.test.js - integers from the Wasm codec reach the renderers as BigInt =====
// `value_to_js` hands every integer of panel state to the browser as a BigInt.
// The N4 renderers once accepted only Number there: the Tree dropped folders
// with a count, highlights vanished and a Box with a collapse priority failed.
// The state below goes through the real codec, not a hand-made object.

import './_dom-test-harness.js';
import '../components/tf-tree.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { StateStore } from './state-store.js';
import { ComponentRenderer, _clearComponentRendererRegistry } from './component-renderer.js';
import { bootstrapSdkRuntime } from './bootstrap.js';
import { TREE_TAG } from './data-tree-empty-renderer.js';
import { TEXT_TAG } from './data-text-renderer.js';
import { BOX_TAG } from './layout-containers-renderers.js';

const artifact = new URL('../protocol/wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(artifact) ? false : 'wasm_glue_bg.wasm is missing: build tentaflow-core to generate the Wasm codec';
const wasm = skip ? null : await import('../protocol/wasm_glue.js');
if (!skip) await wasm.default({ module_or_path: readFileSync(artifact) });

// Minimal CBOR writer: unsigned ints, text, arrays and maps are all a patch needs.
function cbor(v) {
  const head = (major, n) => (n < 24 ? [(major << 5) | n]
    : n < 0x100 ? [(major << 5) | 24, n]
      : [(major << 5) | 25, n >> 8, n & 0xff]);
  if (typeof v === 'number') return head(0, v);
  if (typeof v === 'string') {
    const b = [...new TextEncoder().encode(v)];
    return [...head(3, b.length), ...b];
  }
  if (Array.isArray(v)) return [...head(4, v.length), ...v.flatMap(cbor)];
  if (v instanceof Map) return [...head(5, v.size), ...[...v].flatMap(([k, x]) => [...cbor(k), ...cbor(x)])];
  return [...head(5, Object.keys(v).length), ...Object.entries(v).flatMap(([k, x]) => [...cbor(k), ...cbor(x)])];
}
// StatePatch (0x0121) of `set` ops: {0: path, 1: {0: Set, 1: value}}.
const setOp = (key, value) => new Map([[0, [key]], [1, new Map([[0, 0], [1, value]])]]);
const patchBytes = (ops) => Uint8Array.from(cbor([0x0121, new Map([
  [0, 'a'], [1, 'p'], [2, 1], [3, 0], [4, 1], [5, ops],
])]));

test('integers decoded into state as BigInt render like Numbers', { skip }, () => {
  const decoded = wasm.decodeUiPayload(patchBytes([
    setOp('nodes', [{ id: 'inbox', label: 'Inbox', count: 3 }]),
    setOp('exp', []),
    setOp('hl', [[0, 2]]),
    setOp('prio', 2),
  ]));
  const store = new StateStore({ addon_id: 'a', panel_id: 'p', panel_epoch: 1n });
  assert.equal(store.applyPatch({
    base_revision: decoded.baseRevision, new_revision: decoded.newRevision,
    ops: decoded.ops, panel_epoch: decoded.panelEpoch,
  }), true);
  const path = (k) => [{ kind: 'key', value: k }];
  assert.equal(typeof store.read(path('prio')), 'bigint', 'the premise: the codec yields BigInt');

  _clearComponentRendererRegistry();
  bootstrapSdkRuntime();
  const engine = new ComponentRenderer({ store, eventDispatcher: { emit() {} }, locale: 'en-US' });
  const comp = (tag, fields) => ({ tag, id: `c${tag}`, fields, handlers: null, bind: null, a11y: null, visibility: null, test_id: null });

  const tree = engine.render(comp(TREE_TAG, [
    [0, path('nodes')], [1, { kind: 'bound', path: path('exp') }], [3, 'default'], [4, false],
  ]));
  assert.equal(tree.querySelector('[data-node-id=inbox] .tf-tree__count')?.textContent, '3');

  const text = engine.render(comp(TEXT_TAG, [
    [0, { kind: 'literal', value: 'Hello' }], [1, 'body'], [8, { kind: 'bound', path: path('hl') }],
  ]));
  assert.equal(text.querySelector('mark.tf-text__mark')?.textContent, 'He');

  const box = engine.render(comp(BOX_TAG, [[5, []], [12, store.read(path('prio'))]]));
  assert.equal(box.getAttribute('data-collapse-priority'), '2');
});
