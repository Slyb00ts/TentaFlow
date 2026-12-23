// ============ File: protocol/session-token.js - The session token this page runs under, beside the one all tabs of the browser share ============

// Every tab reads the same storage, so what lies there may already belong to a
// session begun in another tab. A page takes its token once and keeps it: what
// it sends is always sent as the person it was opened for.
export const SESSION_STORAGE_KEY = 'tentaflow_jwt';

let own;

const stored = () => globalThis.localStorage?.getItem(SESSION_STORAGE_KEY) || null;

function claims(token) {
  try {
    const part = token.split('.')[1].replace(/-/g, '+').replace(/_/g, '/');
    return JSON.parse(atob(part.padEnd(Math.ceil(part.length / 4) * 4, '=')));
  } catch {
    return null;
  }
}

/// The token of this page, `null` when nobody is signed in on it.
export function sessionToken() {
  if (own === undefined) own = stored();
  return own;
}

/// Makes `token` the session of this page and of the browser: a sign-in made here.
export function keepSessionToken(token) {
  globalThis.localStorage.setItem(SESSION_STORAGE_KEY, token);
  own = token;
}

/// Ends the session of this page. The browser forgets its token too, unless
/// another tab has put a newer one there.
export function dropSessionToken() {
  const token = sessionToken();
  own = null;
  if (token && stored() === token) globalThis.localStorage.removeItem(SESSION_STORAGE_KEY);
}

/// Whether the browser is still in the session of this page. The same person
/// signed in again elsewhere is: the page goes on under the newer token.
export function followStoredToken() {
  const token = sessionToken();
  const now = stored();
  if (now === token) return true;
  const [mine, theirs] = [claims(token), claims(now)];
  const same = !!mine?.user_id && mine.user_id === theirs?.user_id && mine.password_change_only === theirs.password_change_only;
  if (same) own = now;
  return same;
}

/// The user name in `token`, '' when it names none.
export function tokenSubject(token) {
  const sub = claims(token)?.sub;
  return typeof sub === 'string' ? sub : '';
}

/// Read from the token itself, so a stale session is dropped without asking the
/// server (an expired token makes every upgrade fail with 401).
export function tokenExpired(token) {
  const exp = claims(token)?.exp;
  return typeof exp === 'number' && exp * 1000 <= Date.now();
}
