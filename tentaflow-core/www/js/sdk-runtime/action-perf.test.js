// =============================================================================
// File: sdk-runtime/action-perf.test.js
// Purpose: Tests for the addon action timing recorder (K14): bucketing,
// percentiles, render attribution, ring bounds and the read-only global.
// =============================================================================

import './_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { ActionPerf, actionPerf } = await import('./action-perf.js');

// Drives performance.now() so the timings are exact.
function withClock(fn) {
  const real = performance.now;
  let t = 1000;
  performance.now = () => t;
  try {
    return fn((ms) => { t += ms; });
  } finally {
    performance.now = real;
  }
}

test('one applied update closes every action waiting for a render', () => {
  withClock((advance) => {
    const perf = new ActionPerf();
    perf.beginAction('a', 1);
    advance(4);
    perf.beginAction('b', 1);
    advance(6);
    perf.renderApplied(50);
    advance(1);
    perf.renderApplied(50);
    const snap = perf.snapshot();
    assert.equal(snap.metrics.render.count, 2);
    assert.deepEqual(snap.recent.map((s) => s.renderMs), [10, 6]);
  });
});

test('the recent ring is bounded and keeps the newest samples', () => {
  const perf = new ActionPerf();
  for (let i = 0; i < 100; i += 1) perf.beginAction(`a${i}`, 1);
  const snap = perf.snapshot();
  assert.equal(snap.recent.length, 64);
  assert.equal(snap.recent[0].actionId, 'a36');
  assert.equal(snap.recent[63].actionId, 'a99');
  assert.equal(snap.pendingRenders, 32);
});

test('window.__tfAddonPerf is a read-only view of the shared recorder', () => {
  const api = window.__tfAddonPerf;
  assert.equal(typeof api.snapshot, 'function');
  assert.equal(typeof api.reset, 'function');
  assert.ok(Object.isFrozen(api));
  assert.throws(() => { 'use strict'; window.__tfAddonPerf = null; });
  actionPerf.reset();
  const token = actionPerf.beginAction('g', 1);
  actionPerf.ackAction(token, 'ok');
  assert.equal(api.snapshot().metrics.ack.count, 1);
  api.reset();
  assert.equal(api.snapshot().metrics.ack.count, 0);
});
