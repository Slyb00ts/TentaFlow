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
// making and is watched for silence on its own, so a repeated overview is not
// a new measurement and a stream of overviews does not hide a stalled live
// question (or the other way round).

export const STREAM_INTERVAL_MS = 2000;
const RETRY_MIN_MS = 1000;
const RETRY_MAX_MS = 15_000;
// A round that fails on the server sends nothing: this long without a new part is a failure.
export const SILENCE_MS = 20_000;

/**
 * `onOverview(event)` gets an event whose overview is new, `onLive(event)` one
 * with a new answer to the live question; `onError(err)` a failure, with
 * `err.part` (`overview` or `live`) when one part fell silent.
 */
export function createStatsStream({ instanceId, subscribe, onOverview, onLive, onError, timers = globalThis }) {
  let live = null;
  let turn = 0;
  let unsubscribe = null;
  let retryTimer = null;
  const silence = { overview: null, live: null };
  let retryMs = RETRY_MIN_MS;
  let waiting = [];
  let stopped = false;
  // When the parts last passed on were made, within the current subscription.
  let overviewAt = null;
  let liveAt = null;

  const settle = () => {
    const done = waiting;
    waiting = [];
    done.forEach((resolve) => resolve());
  };

  function close() {
    turn += 1;
    timers.clearTimeout(retryTimer);
    retryTimer = null;
    for (const part of Object.keys(silence)) {
      timers.clearTimeout(silence[part]);
      silence[part] = null;
    }
    const off = unsubscribe;
    unsubscribe = null;
    off?.();
  }

  function fail(err) {
    close();
    onError(err);
    settle();
    if (stopped) return;
    retryTimer = timers.setTimeout(open, retryMs);
    retryMs = Math.min(retryMs * 2, RETRY_MAX_MS);
  }

  function watch(part, mine) {
    timers.clearTimeout(silence[part]);
    silence[part] = timers.setTimeout(() => {
      if (mine === turn) fail(Object.assign(new Error(`statistics stream: no new ${part} in time`), { part }));
    }, SILENCE_MS);
  }

  function open() {
    if (stopped) return;
    close();
    const mine = turn;
    const current = () => !stopped && mine === turn;
    overviewAt = null;
    liveAt = null;
    watch('overview', mine);
    if (live) watch('live', mine);
    subscribe('busStatsSubscribeRequest', { instanceId, intervalMs: STREAM_INTERVAL_MS, overview: true, live }, {
      onChunk: (body) => {
        const event = body?.payload?.StatsEvent;
        if (!current() || !event) return;
        retryMs = RETRY_MIN_MS;
        const newOverview = Boolean(event.snapshot) && event.snapshotAtMs !== overviewAt;
        const newLive = Boolean(live && event.live) && event.atMs !== liveAt;
        if (newOverview) {
          overviewAt = event.snapshotAtMs;
          watch('overview', mine);
          onOverview(event);
        }
        if (newLive && current()) {
          liveAt = event.atMs;
          watch('live', mine);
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
