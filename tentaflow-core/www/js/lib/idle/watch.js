// =============================================================================
// File: lib/idle/watch.js
// Purpose: Ends the session of a computer somebody walked away from. The server
//          decides after how long and ends the session itself; the page tells it
//          that somebody is here, warns a minute before the end and then leaves.
//          The window of the warning is lib/idle/warning.js.
// Example: startIdleWatch({ warn: showIdleWarning, leave: (byChoice) => (byChoice ? logout() : startOver()) })
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { lastSeen, markSeen, releaseAll, rememberIdleEnd } from './presence.js';

const WARN_MS = 60_000;
const REPORT_EVERY_MS = 60_000;
const LOOK_EVERY_MS = 15_000;
const ANSWER_MS = 3_000;
const SIGNS = ['pointerdown', 'pointermove', 'keydown', 'wheel', 'touchstart'];

/**
 * `warn({ idleMs, stay, end })` shows the warning and returns `{ left(ms), close() }`.
 * `leave(byChoice)` takes the page to the login screen, `byChoice` when the person asked for it. Returns a function that stops the watch.
 */
export function startIdleWatch({ warn, leave }) {
  let limitMs = 0;
  let reportedAt = 0;
  let warning = null;
  let timer = null;
  let stopped = false;
  let looking = false;

  const idle = () => Date.now() - lastSeen();

  // The server may know better: a meeting that runs, or another browser, is somebody being here.
  async function report() {
    reportedAt = Date.now();
    const said = await ApiBinary.action('iamSessionActivityRequest', { idleMs: Math.max(0, idle()) }, { timeoutMs: ANSWER_MS });
    limitMs = Number(said.limitMs);
    markSeen(Date.now() - Number(said.idleMs));
  }

  function closeWarning() {
    warning?.close();
    warning = null;
  }

  // Either button is somebody being here; leaving may still be taken back at the question about unsaved notes.
  function answered(byChoice) {
    warning = null;
    markSeen();
    report().catch(() => {});
    if (byChoice) leave(true);
  }

  function openWarning() {
    warning = warn({ idleMs: idle(), stay: () => answered(false), end: () => answered(true) });
  }

  function finish() {
    if (stopped) return;
    rememberIdleEnd(Math.round(limitMs / 60_000));
    stop();
    leave(false);
  }

  async function look() {
    if (stopped || looking) return;
    looking = true;
    clearTimeout(timer);
    try {
      const due = limitMs > 0 && idle() >= limitMs - WARN_MS;
      const since = Date.now() - reportedAt;
      // Somebody was here since the last report, or the end is near and is not decided without the server.
      if ((idle() < since && since >= REPORT_EVERY_MS) || (due && !warning)) await report().catch(() => {});
      if (stopped) return;
      const left = limitMs - idle();
      if (!limitMs || left > WARN_MS) closeWarning();
      else if (left <= 0) {
        // Told how long nobody has been here, the server ends the session at once, not at its next look.
        await report().catch(() => {});
        if (idle() >= limitMs) finish();
      } else {
        if (!warning) openWarning();
        warning?.left(left);
      }
    } finally {
      looking = false;
      if (!stopped) timer = setTimeout(look, warning ? 1_000 : LOOK_EVERY_MS);
    }
  }

  // Under the warning only its buttons answer: a mouse pushed by accident keeps nobody signed in.
  const seen = () => { if (!warning) markSeen(); };
  // A computer that slept comes back with timers that did not run.
  const awake = () => { if (!document.hidden) look(); };
  for (const sign of SIGNS) document.addEventListener(sign, seen, { passive: true, capture: true });
  document.addEventListener('visibilitychange', awake);
  const offLifecycle = ApiBinary.onLifecycle(({ type, info }) => {
    if (type !== 'disconnected') return;
    releaseAll();
    // The server ended the session before this page did, as when the computer slept.
    if (info?.reason === 'session_idle') rememberIdleEnd(Math.round(limitMs / 60_000));
  });

  function stop() {
    stopped = true;
    clearTimeout(timer);
    closeWarning();
    for (const sign of SIGNS) document.removeEventListener(sign, seen, { capture: true });
    document.removeEventListener('visibilitychange', awake);
    offLifecycle();
    offSession();
  }
  const offSession = ApiBinary.onSessionChange(stop);

  markSeen();
  report().catch(() => {}).then(look);
  return stop;
}
