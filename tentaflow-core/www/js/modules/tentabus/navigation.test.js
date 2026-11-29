// =============================================================================
// File: modules/tentabus/navigation.test.js
// Description: A move into another view pushes exactly one history entry, a
// repaint or a change-free action none, a `back` action or a section pick
// only replaces, and a move handed on to another wrapped `go` is still one.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { intoView } from './navigation.js';

function fakeRouter(start) {
  const log = [];
  let params = start;
  return {
    log,
    currentParams: () => params,
    replaceParams(p) { params = p; log.push(['replace', p]); },
    pushParams(p) { params = p; log.push(['push', p]); },
  };
}

test('a move through two states ends as one pushed entry, the start address restored first', () => {
  const router = fakeRouter({ instance: 'bus', tab: 'overview' });
  const go = intoView(() => {
    router.replaceParams({ instance: 'bus', tab: 'topics' });
    router.replaceParams({ instance: 'bus', tab: 'topics', topic: 'faktury' });
  }, router);
  go({ kind: 'topic', topic: 'faktury' });
  assert.deepEqual(router.log.filter(([m]) => m === 'push'), [['push', { instance: 'bus', tab: 'topics', topic: 'faktury' }]]);
  assert.deepEqual(router.log.at(-2), ['replace', { instance: 'bus', tab: 'overview' }]);
});

test('an action that leaves the address alone (a window, a retry) pushes nothing', () => {
  const router = fakeRouter({ instance: 'bus', tab: 'topics' });
  intoView(() => {}, router)({ kind: 'retry' });
  intoView(() => router.replaceParams({ instance: 'bus', tab: 'topics', section: '' }), router)({ kind: 'x' });
  assert.equal(router.log.some(([m]) => m === 'push'), false);
});

test('a back action keeps replacing, and arguments and result pass through', () => {
  const router = fakeRouter({ instance: 'bus', tab: 'topics', topic: 'faktury' });
  const seen = [];
  const go = intoView((action, button) => { seen.push([action.kind, button]); router.replaceParams({ instance: 'bus', tab: 'topics' }); return 7; }, router);
  assert.equal(go({ kind: 'back' }, 'btn'), 7);
  assert.deepEqual(seen, [['back', 'btn']]);
  assert.deepEqual(router.log.map(([m]) => m), ['replace']);
});

test('a section pick replaces like the tab strip does', () => {
  const router = fakeRouter({ instance: 'bus', tab: 'topics', topic: 'faktury' });
  intoView(() => router.replaceParams({ instance: 'bus', tab: 'topics', topic: 'faktury', section: 'settings' }), router)({ kind: 'section', section: 'settings' });
  assert.deepEqual(router.log.map(([m]) => m), ['replace']);
});

test('a move handed on to another wrapped go pushes one entry, not two', () => {
  const router = fakeRouter({ instance: 'bus', tab: 'groups', group: 'g1' });
  const inner = intoView(() => router.replaceParams({ instance: 'bus', tab: 'topics', topic: 'faktury', section: 'dlq' }), router);
  const outer = intoView(() => inner({ kind: 'dlq', topic: 'faktury' }), router);
  outer({ kind: 'dlq' });
  assert.deepEqual(router.log.filter(([m]) => m === 'push'), [['push', { instance: 'bus', tab: 'topics', topic: 'faktury', section: 'dlq' }]]);
  assert.deepEqual(router.log.at(-2), ['replace', { instance: 'bus', tab: 'groups', group: 'g1' }]);
});

test('a handler that throws leaves later moves pushing', () => {
  const router = fakeRouter({ instance: 'bus', tab: 'overview' });
  assert.throws(() => intoView(() => { throw new Error('boom'); }, router)({ kind: 'topic' }));
  intoView(() => router.replaceParams({ instance: 'bus', tab: 'topics' }), router)({ kind: 'topic' });
  assert.equal(router.log.filter(([m]) => m === 'push').length, 1);
});
