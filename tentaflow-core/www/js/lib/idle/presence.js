// =============================================================================
// File: lib/idle/presence.js
// Purpose: When somebody was last here. All tabs of the browser share one
//          session, so they share the moment too. A click or a key marks it
//          (lib/idle/watch.js); a voice conversation and an answer of a model
//          that the person waits for hold it for as long as they last. What the
//          page does by itself, such as refreshing a list, marks nothing.
// Example: const release = holdPresence(); ... release();
// =============================================================================

const SEEN_KEY = 'tentaflow_seen_at';
const ENDED_KEY = 'tentaflow_idle_end';
// The other tabs need no finer mark, and storage is written on every key press otherwise.
const SHARE_EVERY_MS = 5_000;

let seenAt = 0;
let sharedAt = 0;
const holds = new Set();

const storage = () => globalThis.localStorage;

/** Marks that somebody is here, or was at `at`. */
export function markSeen(at = Date.now()) {
  if (at <= seenAt) return;
  seenAt = at;
  if (at - sharedAt < SHARE_EVERY_MS) return;
  sharedAt = at;
  storage()?.setItem(SEEN_KEY, String(at));
}

/** When somebody was last here, in this tab or another. */
export function lastSeen() {
  if (holds.size) markSeen();
  return Math.max(seenAt, Number(storage()?.getItem(SEEN_KEY)) || 0);
}

/** Somebody is here until the returned function is called. */
export function holdPresence() {
  const hold = {};
  holds.add(hold);
  markSeen();
  return () => { if (holds.delete(hold)) markSeen(); };
}

/** A lost connection ends whatever was waited for on it. */
export const releaseAll = () => holds.clear();

/** The login screen says why the person is there; every tab reads it, until somebody signs in. */
export const rememberIdleEnd = (minutes) => storage()?.setItem(ENDED_KEY, String(minutes));
export const idleEndMinutes = () => Number(storage()?.getItem(ENDED_KEY)) || 0;
export const forgetIdleEnd = () => storage()?.removeItem(ENDED_KEY);
