// ===== File: modules/tentabus/stats-stream.js - the one statistics stream of the TentaBus screen =====
//
// The server builds one round for everybody who watches an instance, so the
// screen keeps exactly one subscription: the overview for the header and the
// tabs, plus the question of the statistics tab while it follows the clock.
// What it asks is changed by subscribing again. The stream exists only on the
// node the browser talks to, and it ends with the socket, so an end, an error
// or a silence longer than several rounds starts it over.
//
// The server makes the two parts on their own: an event carries the newest
// overview every time (`snapshotAtMs` says when it was made), and a live
// answer only when there is a new one. Each part is passed on once per
// making: the overview for as long as this stream exists, the live answer for
// as long as its question is the same, since a new subscription to a round
// somebody else keeps running starts with what that round made last.
//
// Each part has a deadline of its own, by this clock and not by the
// subscription: set when the stream is made (the overview), when the question
// changes (the live part) and when the part is new; a new subscription, a
// wait for one or a repeated making moves neither. A part past its deadline
// is said once (parts past it together, in one error) and starts the
// subscription over; said, it is not said again before it is new, though a
// part still silent starts the subscription over every `SILENCE_MS`. A
// server without `snapshotAtMs` is older than this page: the stream stops
// for good (until it is made anew) and says so, instead of taking every
// repeated overview for a new one.

export const STREAM_INTERVAL_MS = 2000;
const RETRY_MIN_MS = 1000;
const RETRY_MAX_MS = 15_000;
// A round that fails on the server sends nothing: this long without a new part is a failure.
export const SILENCE_MS = 20_000;
/** `err.code` of a server too old for this page. */
export const STREAM_OUTDATED = 'stats_stream_outdated';

/**
 * `onOverview(event)` gets an event whose overview is new, `onLive(event)` one
 * with a new answer to the live question; `onError(err)` a failure, with
 * `err.parts` (`overview`, `live` or both) when parts fell silent, and
 * `err.code` `STREAM_OUTDATED` on a server older than this page (the stream
 * then asks nothing more).
 */
export function createStatsStream({ instanceId, subscribe, onOverview, onLive, onError, timers = globalThis, now = () => Date.now() }) {
  let live = null;
  let turn = 0;
  let unsubscribe = null;
  let retryTimer = null;
  let watchdog = null;
  let retryMs = RETRY_MIN_MS;
  let waiting = [];
  let stopped = false;
  let outdated = false;
  // When the parts last passed on were made (see the head of the file).
  let overviewAt = null;
  let liveAt = null;
  // When each part falls silent; the live part only while there is a question.
  const due = { overview: now() + SILENCE_MS, live: Infinity };
  // The parts whose silence was said and that were not new since.
  const said = new Set();

  const ended = () => stopped || outdated;
  const watched = () => (live ? ['overview', 'live'] : ['overview']);

  const settle = () => {
    const done = waiting;
    waiting = [];
    done.forEach((resolve) => resolve());
  };

  /** Ends the subscription; the deadlines go on. */
  function close() {
    turn += 1;
    timers.clearTimeout(retryTimer);
    retryTimer = null;
    const off = unsubscribe;
    unsubscribe = null;
    off?.();
  }

  function retry() {
    if (ended()) return;
    retryTimer = timers.setTimeout(open, retryMs);
    retryMs = Math.min(retryMs * 2, RETRY_MAX_MS);
  }

  function fail(err) {
    close();
    onError(err);
    settle();
    retry();
  }

  // One timer, due at the earliest deadline of the parts watched.
  function arm() {
    timers.clearTimeout(watchdog);
    watchdog = null;
    if (ended()) return;
    const at = Math.min(...watched().map((part) => due[part]));
    if (Number.isFinite(at)) watchdog = timers.setTimeout(check, Math.max(at - now(), 0));
  }

  function check() {
    watchdog = null;
    const at = now();
    const parts = watched();
    const late = parts.filter((part) => due[part] <= at);
    if (late.length) {
      const fresh = late.filter((part) => !said.has(part));
      fresh.forEach((part) => said.add(part));
      // One new subscription for every part still silent, not one each.
      parts.filter((part) => said.has(part)).forEach((part) => { due[part] = at + SILENCE_MS; });
      close();
      if (fresh.length) onError(Object.assign(new Error(`statistics stream: no new ${fresh.join(' and ')} in time`), { parts: fresh }));
      settle();
      retry();
    }
    arm();
  }

  /** A part was made anew: its silence, if said, is over. */
  function heard(part) {
    said.delete(part);
    due[part] = now() + SILENCE_MS;
    arm();
  }

  function refuse() {
    outdated = true;
    close();
    arm();
    onError(Object.assign(new Error('statistics stream: the server is older than this page'), { code: STREAM_OUTDATED }));
    settle();
  }

  function open() {
    if (ended()) return;
    close();
    const mine = turn;
    const current = () => !ended() && mine === turn;
    subscribe('busStatsSubscribeRequest', { instanceId, intervalMs: STREAM_INTERVAL_MS, overview: true, live }, {
      onChunk: (body) => {
        const event = body?.payload?.StatsEvent;
        if (!current() || !event) return;
        if (event.snapshot && event.snapshotAtMs == null) {
          refuse();
          return;
        }
        retryMs = RETRY_MIN_MS;
        const newOverview = Boolean(event.snapshot) && event.snapshotAtMs !== overviewAt;
        const newLive = Boolean(live && event.live) && event.atMs !== liveAt;
        if (newOverview) {
          overviewAt = event.snapshotAtMs;
          heard('overview');
          onOverview(event);
        }
        if (newLive && current()) {
          liveAt = event.atMs;
          heard('live');
          onLive(event);
        }
        settle();
      },
      onEnd: (body) => {
        if (!current()) return;
        // A refusal can end the stream too ("AuthRequired: org context required"): it keeps its code.
        if (body?.code) fail(Object.assign(new Error(body.message || 'statistics stream refused'), { code: body.code }));
        else fail(new Error(`transport closed: ${body?.reason ?? 'stream ended'}`));
      },
      onError: (body) => {
        if (current()) fail(Object.assign(new Error(body?.message || 'statistics stream refused'), { code: body?.code }));
      },
    }).then((off) => {
      // Asked for something else (or left the screen) while this one was opening.
      if (current()) unsubscribe = off; else off();
    }, (err) => { if (current()) fail(err); });
  }

  arm();
  return {
    /** The question of the statistics tab, `{ scope, windowMs }`, or `null`. */
    setLive(next) {
      if (JSON.stringify(next) === JSON.stringify(live)) return;
      live = next;
      liveAt = null;
      said.delete('live');
      due.live = next ? now() + SILENCE_MS : Infinity;
      if (ended()) return;
      arm();
      open();
    },
    /** Subscribes again; resolves with the first event (or failure) of the new stream, at once when it asks nothing more. */
    restart() {
      if (ended()) return Promise.resolve();
      retryMs = RETRY_MIN_MS;
      const first = new Promise((resolve) => waiting.push(resolve));
      open();
      return first;
    },
    stop() {
      stopped = true;
      close();
      arm();
      settle();
    },
  };
}
