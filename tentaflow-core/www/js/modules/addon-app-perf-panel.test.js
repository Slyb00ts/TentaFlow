// =============================================================================
// File: modules/addon-app-perf-panel.test.js
// Purpose: The developer timing panel opens only behind its localStorage flag,
// shows the recorder's numbers in tf-* components and lets go of the recorder
// when it closes.
// =============================================================================

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

// Node has no Web Storage without --localstorage-file; a Map stands in for it.
if (typeof globalThis.localStorage === 'undefined') {
  const items = new Map();
  globalThis.localStorage = {
    getItem: (k) => (items.has(k) ? items.get(k) : null),
    setItem: (k, v) => { items.set(k, String(v)); },
    removeItem: (k) => { items.delete(k); },
  };
}

if (typeof globalThis.ResizeObserver !== 'function') {
  globalThis.ResizeObserver = window.ResizeObserver || class { observe() {} disconnect() {} };
}
if (typeof globalThis.MutationObserver !== 'function') {
  globalThis.MutationObserver = window.MutationObserver;
}
// shared-styles.js probes `Document.prototype` and fetches the sprite.
if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;
globalThis.fetch = () => Promise.resolve({ ok: true, text: () => Promise.resolve('') });

await import('../components/tf-window.js');
await import('../components/tf-stat-card.js');
await import('../components/tf-bar-chart.js');
await import('../components/tf-button.js');
const { mountPerfPanelIfEnabled, PERF_PANEL_FLAG_KEY } = await import('./addon-app-perf-panel.js');

test('without the flag nothing is mounted', () => {
  localStorage.removeItem(PERF_PANEL_FLAG_KEY);
  assert.equal(mountPerfPanelIfEnabled(), null);
  assert.equal(document.querySelector('tf-window'), null);
});
