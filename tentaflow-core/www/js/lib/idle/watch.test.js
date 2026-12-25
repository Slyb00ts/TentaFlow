// ============ File: watch.test.js - When a page left alone warns, stays and leaves, and what counts as somebody being here. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

const kept = new Map();
globalThis.localStorage = { getItem: (key) => kept.get(key) ?? null, setItem: (key, value) => kept.set(key, value), removeItem: (key) => kept.delete(key) };

const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { holdPresence, markSeen } = await import('./presence.js');
// The way in reads it (tentaflow-console/src/entry.rs).
const idleEndMinutes = () => Number(localStorage.getItem('tentaflow_idle_end'));
const { startIdleWatch } = await import('./watch.js');
let tell = null;
ApiBinary.onLifecycle = (cb) => { tell = cb; return () => {}; };

const MINUTE = 60_000;
let clock = 1_800_000_000_000;

/** A page that is watched from now on; the clock moves by `pass`. `server.meetingMs` is how long ago the server last saw the person. */
async function page(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: clock += 24 * 60 * MINUTE });
  const server = { limitMs: 30 * MINUTE, seenMs: Infinity, reports: [] };
  ApiBinary.action = async (kind, { idleMs }) => {
    assert.equal(kind, 'iamSessionActivityRequest');
    server.reports.push(idleMs);
    return { limitMs: server.limitMs, idleMs: Math.min(idleMs, server.seenMs) };
  };
  const seen = { warnings: 0, open: null, left: null, gone: [] };
  const stop = startIdleWatch({
    warn: (warning) => {
      seen.warnings += 1;
      seen.open = warning;
      return { left: (ms) => { seen.left = ms; }, close: () => { seen.open = null; } };
    },
    leave: (byChoice) => seen.gone.push(byChoice),
  });
  t.after(stop);
  const settle = async () => { for (let i = 0; i < 10; i += 1) await Promise.resolve(); };
  await settle();
  const pass = async (ms) => {
    for (let gone = 0; gone < ms; gone += 1000) {
      t.mock.timers.tick(1000);
      await settle();
    }
  };
  const press = () => document.dispatchEvent(new window.Event('keydown', { bubbles: true }));
  return { server, seen, pass, press, settle };
}

test('a page left alone warns a minute before the end and then leaves', async (t) => {
  const { server, seen, pass } = await page(t);
  await pass(28 * MINUTE);
  assert.equal(seen.warnings, 0);
  assert.ok(server.reports.length <= 2, 'a page where nobody is reports nothing');
  await pass(70_000);
  assert.equal(seen.warnings, 1);
  assert.ok(seen.left > 0 && seen.left <= MINUTE);
  await pass(MINUTE);
  assert.deepEqual(seen.gone, [false]);
  assert.equal(seen.open, null);
  assert.equal(idleEndMinutes(), 30);
  assert.ok(server.reports.at(-1) >= 30 * MINUTE, 'the server hears of the end');
});

test('a key, another tab and an awaited answer keep the page; a mouse under the warning does not', async (t) => {
  const { server, seen, pass, press, settle } = await page(t);
  await pass(20 * MINUTE);
  press();
  await pass(20 * MINUTE);
  assert.equal(seen.warnings, 0);
  assert.ok(server.reports.at(-1) < MINUTE);

  // Another tab writes the shared moment.
  kept.set('tentaflow_seen_at', String(Date.now()));
  await pass(20 * MINUTE);
  assert.equal(seen.warnings, 0);

  const release = holdPresence();
  await pass(60 * MINUTE);
  assert.equal(seen.warnings, 0);
  assert.ok(server.reports.slice(-50).every((ms) => ms < MINUTE), 'the server hears of it all the time');
  release();

  await pass(29.5 * MINUTE);
  assert.equal(seen.warnings, 1);
  press();
  await pass(5_000);
  assert.ok(seen.open, 'only its buttons answer the warning');
  seen.open.stay();
  await settle();
  await pass(20 * MINUTE);
  assert.equal(seen.warnings, 1);
  assert.deepEqual(seen.gone, []);
});

test('a meeting the server knows of puts the warning off, and no limit means no warning', async (t) => {
  const { server, seen, pass } = await page(t);
  server.seenMs = 0;
  await pass(120 * MINUTE);
  assert.equal(seen.warnings, 0);
  server.seenMs = Infinity;
  server.limitMs = 0;
  markSeen();
  await pass(300 * MINUTE);
  assert.equal(seen.warnings, 0);
  assert.deepEqual(seen.gone, []);
});

test('the login screen says why also when the server ended the session first', async (t) => {
  kept.clear();
  await page(t);
  tell({ type: 'disconnected', info: { reason: 'heartbeat timeout' } });
  assert.equal(idleEndMinutes(), 0);
  tell({ type: 'disconnected', info: { reason: 'session_idle', code: 4011 } });
  assert.equal(idleEndMinutes(), 30);
});

test('leaving by the button is a choice, and staying after all goes on with the watch', async (t) => {
  const { seen, pass } = await page(t);
  await pass(29.5 * MINUTE);
  seen.open.end();
  assert.deepEqual(seen.gone, [true]);
  // The question about unsaved notes was answered with staying.
  await pass(29.5 * MINUTE);
  assert.equal(seen.warnings, 2);
});
