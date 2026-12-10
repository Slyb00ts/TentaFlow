// ============ File: flows-builder/process-token-overlay.test.js - token view to overlay model, scope trail, polling feed and the canvas overlay ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test, { after } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS', 'navigator']) {
  if (globalThis[name] === undefined) globalThis[name] = window[name];
}
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: (value) => ({ width: String(value).length * 7 }) });
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, options) => {
  const path = String(url);
  if (/^\/(i18n|css)\//.test(path)) return Promise.resolve(new Response(readFileSync(new URL(`../../..${path}`, import.meta.url)), { headers: { 'Content-Type': path.endsWith('.json') ? 'application/json' : 'text/css' } }));
  return hostFetch(url, options);
};
const { I18n } = await import('../../i18n.js');
const overlay = await import('./process-token-overlay.js');
const { buildTokenOverlay, createTokenFeed, isCoordinatorToken, repeatingNodeIds } = overlay;
localStorage.setItem('tentaflow_lang', 'en');
await I18n.init();
after(() => window.happyDOM?.close?.());

let seq = 0;
function token(nodeId, fields = {}) {
  seq += 1;
  return { tokenId: `t${seq}`, scopeId: 'i1', nodeId, status: 'Waiting', sinceMs: 1000 + seq, incidentIds: [], ...fields };
}
const answer = (tokens, fields = {}) => ({ instanceRevision: 5, notModified: false, version: 2, processId: 'P',
  tokens, takenEdgeIds: [], visitedNodeIds: [], truncated: false, ...fields });

test('a repetition coordinator token is not counted beside its occurrences', () => {
  const coordinator = token('Task', { wait: undefined });
  const live = [0, 1].map((ordinal) => token('Task', { wait: { Job: { jobId: `j${ordinal}` } }, occurrence: { groupId: 'g', ordinal } }));
  const view = buildTokenOverlay(answer([coordinator, ...live]), { repeatingNodeIds: new Set(['Task']) });
  assert.equal(view.nodes.get('Task').count, 2);
  assert.equal(view.nodes.get('Task').occurrenceCount, 2);
  assert.ok(!view.nodes.get('Task').tokens.some((entry) => entry.tokenId === coordinator.tokenId));

  // Without the model the sibling occurrences alone identify the coordinator.
  const bare = buildTokenOverlay(answer([coordinator, ...live]));
  assert.equal(bare.nodes.get('Task').count, 2);
  assert.equal(isCoordinatorToken(coordinator, [coordinator, ...live], new Set()), true);
  assert.equal(isCoordinatorToken(live[0], [coordinator, ...live], new Set()), false);

  // A coordinator alone on a repeating element between two occurrences is still no token.
  const between = buildTokenOverlay(answer([coordinator]), { repeatingNodeIds: new Set(['Task']) });
  assert.equal(between.nodes.has('Task'), false);
  // On an element that does not repeat a token without a wait is a real token.
  assert.equal(buildTokenOverlay(answer([token('Plain', { status: 'Ready' })])).nodes.get('Plain').count, 1);
});

// A manual clock: timers fire when the test says so.
function clock() {
  const timers = new Map();
  let next = 1;
  return {
    setTimer: (callback, delay) => { timers.set(next, { callback, delay }); return next++; },
    clearTimer: (id) => { timers.delete(id); },
    get pending() { return timers.size; },
    async fire() {
      const [id, timer] = [...timers].at(0) ?? [];
      assert.ok(timer, 'a timer is waiting');
      timers.delete(id);
      timer.callback();
      await settle();
    },
    delays: () => [...timers.values()].map((timer) => timer.delay),
  };
}
const settle = async () => { for (let turn = 0; turn < 10; turn += 1) await new Promise((resolve) => setImmediate(resolve)); };

function feedWith(responses, { terminal = () => false, ...extra } = {}) {
  const time = clock();
  const requests = [];
  const shown = [];
  const errors = [];
  const feed = createTokenFeed({
    instanceId: 'i1',
    request: async (request) => {
      requests.push(request);
      const reply = responses(request, requests.length);
      if (reply instanceof Error) throw reply;
      return reply;
    },
    isTerminal: terminal,
    onOverlay: (response, info) => shown.push({ response, ...info }),
    onError: (error) => errors.push(error),
    setTimer: time.setTimer, clearTimer: time.clearTimer, ...extra,
  });
  return { feed, time, requests, shown, errors };
}

test('a retired scope is never read again, by the clock, a poke or a restart', async () => {
  const { feed, time, requests } = feedWith(() => answer([]));
  feed.setScope('dead');
  feed.start();
  await settle();
  assert.equal(requests.length, 1);
  feed.retire('dead');
  assert.equal(time.pending, 0);
  feed.poke();
  feed.start();
  await settle();
  assert.equal(requests.length, 1, 'retired');
  feed.setScope(null);
  await settle();
  assert.equal(requests.length, 2, 'another scope reads normally');
  assert.equal(time.pending, 1);
  feed.dispose();
});
