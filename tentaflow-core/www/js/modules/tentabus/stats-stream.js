// ===== File: modules/tentabus/stats-stream.js - the one statistics stream of the TentaBus screen =====
//
// The server builds one round for everybody who watches an instance, so the
// screen keeps exactly one subscription: the overview for the header and the
// tabs, plus the question of the statistics tab while it follows the clock.
// What it asks is changed by subscribing again. The stream exists only on the
// node the browser talks to, and it ends with the socket, so an end, an error
// or a silence longer than several rounds starts it over.

export const STREAM_INTERVAL_MS = 2000;
const RETRY_MIN_MS = 1000;
const RETRY_MAX_MS = 15_000;
// A round that fails on the server sends nothing: this long without an event is a failure.
const SILENCE_MS = 20_000;

export function createStatsStream({ instanceId, subscribe, onEvent, onError, timers = globalThis }) {
  let live = null;
  let turn = 0;
  let unsubscribe = null;
  let retryTimer = null;
  let silenceTimer = null;
  let retryMs = RETRY_MIN_MS;
  let waiting = [];
  let stopped = false;

  const settle = () => {
    const done = waiting;
    waiting = [];
    done.forEach((resolve) => resolve());
  };

  function close() {
    turn += 1;
    timers.clearTimeout(retryTimer);
    timers.clearTimeout(silenceTimer);
    retryTimer = null;
    silenceTimer = null;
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

  function watch(mine) {
    timers.clearTimeout(silenceTimer);
    silenceTimer = timers.setTimeout(() => { if (mine === turn) fail(new Error('statistics stream timed out')); }, SILENCE_MS);
  }

  function open() {
    if (stopped) return;
    close();
    const mine = turn;
    const current = () => !stopped && mine === turn;
    watch(mine);
    subscribe('busStatsSubscribeRequest', { instanceId, intervalMs: STREAM_INTERVAL_MS, overview: true, live }, {
      onChunk: (body) => {
        const event = body?.payload?.StatsEvent;
        if (!current() || !event) return;
        retryMs = RETRY_MIN_MS;
        watch(mine);
        onEvent(event);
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
