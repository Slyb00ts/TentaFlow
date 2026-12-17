// =============================================================================
// File: modules/tentabus/overview.test.js
// Description: Przegląd that already shows figures says, over them, that the
// page is newer than the server and has to be reloaded: the stream sends
// nothing more until then.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { drawOverview } = await import('./overview.js');

test('a server older than the page: the figures on screen stay and say to reload the page', () => {
  let errorKind = null;
  const ctx = {
    view: () => ({
      stats: { topics: [{ topic: 'orders', msgsInPerSec: 2 }], groups: [] },
      error: errorKind ? { code: 'stats_stream_outdated' } : null,
      errorKind,
      topicList: [{ name: 'orders', partitions: 1 }],
      nodes: [],
      replicaTopics: null,
      replicaLags: null,
      lagSeries: null,
      instanceLabel: 'i1',
      stale: Boolean(errorKind),
      ratePoints: [],
      nodesMissing: [],
      bridges: null,
      nowMs: Date.now(),
    }),
    go: () => {},
  };
  const body = document.createElement('div');
  document.body.appendChild(body);
  const reload = () => /F5/.test(body.querySelector('[data-role="ended"] tf-alert')?.getAttribute('message') || '');

  drawOverview(body, ctx);
  assert.equal(reload(), false);
  errorKind = 'outdated';
  drawOverview(body, ctx);
  assert.equal(reload(), true);
  assert.ok(body.querySelector('[data-role="topics"]'), 'the figures stay on screen');
  assert.ok(body.classList.contains('is-stale'));
  body.remove();
});
