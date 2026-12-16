// =============================================================================
// File: modules/tentabus/stats-stream.test.js
// Description: the statistics stream passes each part of the server's events
// on once per making (an event repeats the overview while only its live answer
// is new, and a new subscription repeats what the round made last), watches
// each part for silence on its own and says a silence of both once, and stops
// on a server older than the page.
// =============================================================================

import { test } from 'node:test';
import assert from 'node:assert/strict';

const { createStatsStream, SILENCE_MS, STREAM_INTERVAL_MS, STREAM_OUTDATED } = await import('./stats-stream.js');

/** Timers the test moves by hand. */
function clock() {
  let now = 0;
  let next = 1;
  const due = new Map();
  return {
    setTimeout(fn, ms) {
      const id = next;
      next += 1;
      due.set(id, { at: now + ms, fn });
      return id;
    },
    clearTimeout(id) { due.delete(id); },
    now: () => now,
    advance(ms) {
      const until = now + ms;
      for (;;) {
        const [first] = [...due.entries()].filter(([, t]) => t.at <= until).sort((a, b) => a[1].at - b[1].at);
        if (!first) break;
        due.delete(first[0]);
        now = first[1].at;
        first[1].fn();
      }
      now = until;
    },
  };
}

const QUESTION = { scope: { kinds: ['publish'] }, windowMs: 900_000 };

/** A stream on a server the test speaks for: `send` is the next event of the newest subscription. */
function mount({ live = null } = {}) {
  const timers = clock();
  const opened = [];
  const seen = { overviews: [], lives: [], errors: [] };
  const stream = createStatsStream({
    instanceId: 'i1',
    subscribe: (kind, payload, handlers) => {
      opened.push({ kind, payload, handlers });
      return Promise.resolve(() => {});
    },
    onOverview: (event) => seen.overviews.push(event.snapshotAtMs),
    onLive: (event) => seen.lives.push(event.atMs),
    onError: (err) => seen.errors.push(err.parts?.join('+') || err.code || 'stream'),
    timers,
    now: timers.now,
  });
  stream.restart();
  if (live) stream.setLive(live);
  const send = (event) => opened.at(-1).handlers.onChunk({ payload: { StatsEvent: { snapshot: {}, ...event } } });
  return { stream, timers, opened, seen, send };
}

test('O1, O1+L1, O1+L2, O2: two overviews (two samples of the rate) and two live answers', () => {
  const m = mount({ live: QUESTION });
  m.send({ seq: 1, atMs: 100, snapshotAtMs: 100 });
  m.send({ seq: 2, atMs: 110, snapshotAtMs: 100, live: {} });
  m.send({ seq: 3, atMs: 120, snapshotAtMs: 100, live: {} });
  m.send({ seq: 4, atMs: 200, snapshotAtMs: 200 });
  assert.deepEqual(m.seen.overviews, [100, 200]);
  assert.deepEqual(m.seen.lives, [110, 120]);
  assert.deepEqual(m.seen.errors, []);
  m.stream.stop();
});

test('a live question that stalls is not kept alive by overviews, nor the overview by live answers', () => {
  const live = mount({ live: QUESTION });
  for (let at = 1; at * STREAM_INTERVAL_MS <= SILENCE_MS + STREAM_INTERVAL_MS; at += 1) {
    live.send({ seq: at, atMs: at, snapshotAtMs: at });
    live.timers.advance(STREAM_INTERVAL_MS);
  }
  assert.deepEqual(live.seen.errors, ['live']);
  // The first subscription, the one with the question, and one after the silence.
  assert.equal(live.opened.length, 3);
  live.stream.stop();

  const overview = mount({ live: QUESTION });
  for (let at = 1; at * STREAM_INTERVAL_MS <= SILENCE_MS + STREAM_INTERVAL_MS; at += 1) {
    overview.send({ seq: at, atMs: at, snapshotAtMs: 0, live: {} });
    overview.timers.advance(STREAM_INTERVAL_MS);
  }
  assert.deepEqual(overview.seen.errors, ['overview']);
  assert.deepEqual(overview.seen.overviews, [0]);
  overview.stream.stop();
});

test('without a live question only the overview is watched', () => {
  const m = mount();
  for (let at = 1; at * STREAM_INTERVAL_MS <= 3 * SILENCE_MS; at += 1) {
    m.send({ seq: at, atMs: at, snapshotAtMs: at });
    m.timers.advance(STREAM_INTERVAL_MS);
  }
  assert.deepEqual(m.seen.errors, []);
  assert.equal(m.seen.lives.length, 0);
  assert.equal(m.opened.length, 1);
  m.stream.stop();
});

test('both parts silent: one error naming both, and a new subscription', () => {
  const m = mount({ live: QUESTION });
  m.send({ seq: 1, atMs: 1, snapshotAtMs: 1, live: {} });
  m.timers.advance(SILENCE_MS);
  assert.deepEqual(m.seen.errors, ['overview+live']);
  m.timers.advance(STREAM_INTERVAL_MS);
  assert.equal(m.opened.length, 3, 'the first subscription, the one with the question, and one after the silence');
  m.stream.stop();
});

test('what a new subscription repeats of the round is not passed on again', () => {
  const m = mount({ live: QUESTION });
  const last = { seq: 1, atMs: 2, snapshotAtMs: 1, live: {} };
  m.send(last);
  m.timers.advance(SILENCE_MS);
  m.timers.advance(1000);
  assert.equal(m.opened.length, 3);
  // The server starts the new subscription with the last thing its round made.
  m.send(last);
  assert.deepEqual(m.seen.overviews, [1]);
  assert.deepEqual(m.seen.lives, [2]);
  m.stream.restart();
  m.send(last);
  assert.deepEqual(m.seen.overviews, [1], 'nor after Odśwież');
  m.stream.stop();
});

test('a new question takes an answer made at the time of the last one, the overview does not repeat', () => {
  const m = mount({ live: QUESTION });
  m.send({ seq: 1, atMs: 5, snapshotAtMs: 5, live: {} });
  m.stream.setLive({ ...QUESTION, windowMs: 3_600_000 });
  m.send({ seq: 1, atMs: 5, snapshotAtMs: 5, live: {} });
  assert.deepEqual(m.seen.lives, [5, 5]);
  assert.deepEqual(m.seen.overviews, [5]);
  m.stream.stop();
});

test('a server without the time of its overview is older than the page: the stream stops and says so', () => {
  const m = mount({ live: QUESTION });
  m.send({ seq: 1, atMs: 1, live: {} });
  assert.deepEqual(m.seen.errors, [STREAM_OUTDATED]);
  assert.deepEqual(m.seen.overviews, []);
  assert.deepEqual(m.seen.lives, []);
  m.timers.advance(3 * SILENCE_MS);
  assert.equal(m.opened.length, 2, 'not asked again: it would count every repeated overview');
  assert.deepEqual(m.seen.errors, [STREAM_OUTDATED]);
});
