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
// somebody else keeps running starts with what that round made last. Both
// parts are watched for silence, and a silence of both is said once, naming
// both; a repeated overview is not a new measurement, and a stream of
// overviews does not hide a stalled live question (or the other way round).
// A server without `snapshotAtMs` is older than this page: the stream stops
// and says so, instead of taking every repeated overview for a new one.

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
 * `err.code` `STREAM_OUTDATED` on a server older than this page (not retried).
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
  // When the parts last passed on were made (see the head of the file).
  let overviewAt = null;
  let liveAt = null;
  // When each part was last new, or the subscription opened, by this clock.
  const heard = { overview: 0, live: 0 };

  const settle = () => {
    const done = waiting;
    waiting = [];
    done.forEach((resolve) => resolve());
  };

  function close() {
    turn += 1;
    timers.clearTimeout(retryTimer);
    retryTimer = null;
    timers.clearTimeout(watchdog);
    watchdog = null;
    const off = unsubscribe;
    unsubscribe = null;
    off?.();
  }

  function fail(err, retry = true) {
    close();
    onError(err);
    settle();
    if (stopped || !retry) return;
    retryTimer = timers.setTimeout(open, retryMs);
    retryMs = Math.min(retryMs * 2, RETRY_MAX_MS);
  }

  // One timer for both parts, due when the first of them would fall silent;
  // every part silent by then is named.
  function arm(mine) {
    const parts = live ? ['overview', 'live'] : ['overview'];
    const due = Math.min(...parts.map((part) => heard[part] + SILENCE_MS));
    watchdog = timers.setTimeout(() => {
      if (mine !== turn) return;
      const silent = parts.filter((part) => now() - heard[part] >= SILENCE_MS);
      if (silent.length) fail(Object.assign(new Error(`statistics stream: no new ${silent.join(' and ')} in time`), { parts: silent }));
      else arm(mine);
    }, Math.max(due - now(), 0));
  }

  function open() {
    if (stopped) return;
    close();
    const mine = turn;
    const current = () => !stopped && mine === turn;
    heard.overview = now();
    heard.live = heard.overview;
    arm(mine);
    subscribe('busStatsSubscribeRequest', { instanceId, intervalMs: STREAM_INTERVAL_MS, overview: true, live }, {
      onChunk: (body) => {
        const event = body?.payload?.StatsEvent;
        if (!current() || !event) return;
        if (event.snapshot && event.snapshotAtMs == null) {
          fail(Object.assign(new Error('statistics stream: the server is older than this page'), { code: STREAM_OUTDATED }), false);
          return;
        }
        retryMs = RETRY_MIN_MS;
        const newOverview = Boolean(event.snapshot) && event.snapshotAtMs !== overviewAt;
        const newLive = Boolean(live && event.live) && event.atMs !== liveAt;
        if (newOverview) {
          overviewAt = event.snapshotAtMs;
          heard.overview = now();
          onOverview(event);
        }
        if (newLive && current()) {
          liveAt = event.atMs;
          heard.live = now();
          onLive(event);
        }
        settle();
      },
      onEnd: (body) => { if (current()) fail(new Error(`transport closed: ${body?.reason ?? 'stream ended'}`)); },
      onError: (body) => {
        if (current()) fail(Object.assign(new Error(body?.message || 'statistics stream refused'), { code: body?.code }));
      },
    }).then((off) => {
      // Asked for something else (or left the screen) while this one was opening.
      if (current()) unsubscribe = off; else off();
    }, (err) => { if (current()) fail(err); });
  }

  return {
    /** The question of the statistics tab, `{ scope, windowMs }`, or `null`. */
    setLive(next) {
      if (JSON.stringify(next) === JSON.stringify(live)) return;
      live = next;
      liveAt = null;
      if (!stopped) open();
    },
    /** Subscribes again; resolves with the first event (or failure) of the new stream. */
    restart() {
      retryMs = RETRY_MIN_MS;
      const first = new Promise((resolve) => waiting.push(resolve));
      open();
      return stopped ? Promise.resolve() : first;
    },
    stop() {
      stopped = true;
      close();
      settle();
    },
  };
}
