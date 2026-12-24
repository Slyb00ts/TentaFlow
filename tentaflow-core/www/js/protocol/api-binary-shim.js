// =============================================================================
// Plik: protocol/api-binary-shim.js
// Opis: Cienki shim dispatchu przez binary WS. Pojedynczy shared BinaryWsClient
//       per-page. WS otwiera sie natychmiast po `init()` (nawet przed login) -
//       anonymous WS. Reconnect wbudowany w klienta; overlay dostaje notify
//       przez callbacki (onDisconnected/onReconnectScheduled/onReconnectAttempt).
//       Strona dziala w jednej sesji: gdy przegladarka przejdzie w innej karcie
//       do innej sesji albo sie wyloguje, ta strona konczy swoja.
// =============================================================================

import { codecReady } from './codec.js';
import { BinaryWsClient } from './binary-ws-client.js';
import {
  SESSION_STORAGE_KEY, dropSessionToken, followStoredToken, keepSessionToken, sessionToken, tokenExpired, tokenSubject,
} from './session-token.js';
import { inWords } from './missing-right.js';
import { worded } from './server-words.js';
import { holdPresence } from '../lib/idle/presence.js';
import { I18n } from '../i18n.js';

// Deadline for a whole call through the shim, not just for its round trip. The
// client's own timer starts AFTER the frame is encoded, so a transport that
// stalls while connecting used to leave the caller's promise pending forever -
// a page waiting on a write that will never answer either way. One deadline per
// call, applied here, is what makes "every request settles" true for all of
// them instead of for the ones that got as far as the socket.
const CALL_DEADLINE_MS = 30_000;

// Streams that bring an answer the person asked for: until it ends they are here, waiting.
const ANSWERS = new Set([
  'chatStreamRequest', 'flowInvokeRequest', 'agentRunEventsSubscribeRequest', 'projectStudioChatStreamRequest',
  'projectStudioTryRunStartRequest', 'projectStudioCodeAssistRequest', 'projectStudioRunAutoStreamRequest',
]);

/** Rejects `promise` if it has not settled within `timeoutMs`. */
function withDeadline(promise, timeoutMs, what) {
  let timer = null;
  const deadline = new Promise((_, reject) => {
    timer = setTimeout(
      () => reject(new Error(`request ${what} timed out after ${timeoutMs}ms`)),
      timeoutMs,
    );
  });
  return Promise.race([promise, deadline]).finally(() => clearTimeout(timer));
}

/**
 * The caller's `{timeoutMs}` options object, read without consuming it -
 * `BinaryWsClient.request` pops the same argument for its own timer, and both
 * timers have to describe the same deadline.
 */
function requestedTimeout(args) {
  const last = args[args.length - 1];
  if (last && typeof last === 'object' && last._isRequestOptions === true) {
    if (typeof last.timeoutMs === 'number') {
      return last.timeoutMs;
    }
    // A forwarded request waits for the mesh round-trip (server side allows
    // 45 s) - the shim deadline must not fire first.
    if (typeof last.targetNodeId === 'string' && last.targetNodeId) {
      return Math.max(CALL_DEADLINE_MS, 50000);
    }
  }
  return CALL_DEADLINE_MS;
}

let _client = null;
let _connectingPromise = null;
let _lifecycleListeners = new Set();
// Whoever reads the next answer may be another user: caches of what one user was allowed to see end here.
const _sessionListeners = new Set();
// Bumped on every session change: work begun under an older value belongs to an ended session.
let _sessionGeneration = 0;
function notifySessionChanged() {
  _sessionGeneration += 1;
  for (const listener of _sessionListeners) {
    // One screen that fails to clear itself must not keep the others, or the token, in place.
    try { listener(); } catch (e) { console.error('[api-binary] session listener threw:', e); }
  }
}

// The page of an ended session waits to be replaced (lib/start-over.js) and asks for nothing any more.
let _retired = false;

/**
 * Whether the browser is still in the session of this page. Another tab may have signed out or signed somebody
 * else in; the session of this page then ends here, whatever noticed it first.
 */
function followBrowserSession() {
  if (_retired) return false;
  const before = sessionToken();
  if (followStoredToken()) {
    if (_client && sessionToken() !== before) _client.jwtToken = sessionToken();
    return true;
  }
  _retired = true;
  ApiBinary.clearSession();
  emit({ type: 'session-ended', info: { expired: tokenExpired(before) } });
  return false;
}

if (typeof window !== 'undefined') {
  // `key` is null when the whole storage was cleared. The value is read anew: the event may be older than this page.
  window.addEventListener('storage', (ev) => {
    if (ev.key === null || ev.key === SESSION_STORAGE_KEY) followBrowserSession();
  });
  // A frozen tab and a page taken back from the back/forward cache were told nothing meanwhile.
  window.addEventListener('pageshow', followBrowserSession);
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) followBrowserSession();
  });
  // Work left unsaved asks before the page goes; the work of an ended session is gone already, and a question
  // would keep its page open. Registered before any screen, so this one is asked first.
  window.addEventListener('beforeunload', (ev) => {
    if (_retired) ev.stopImmediatePropagation();
  }, true);
}

/** Emit lifecycle event do overlay + innych subskrybentow. */
function emit(event) {
  for (const cb of _lifecycleListeners) {
    try { cb(event); } catch (e) { console.error('[api-binary] listener threw:', e); }
  }
}

function buildClient() {
  const wsScheme = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${wsScheme}//${window.location.host}/ws/api`;

  return new BinaryWsClient(url, {
    jwtToken: sessionToken(),
    onOpen: () => emit({ type: 'open' }),
    onDisconnected: (info) => emit({ type: 'disconnected', info }),
    onReconnectScheduled: (info) => emit({ type: 'reconnect-scheduled', info }),
    onReconnectAttempt: (info) => emit({ type: 'reconnect-attempt', info }),
    onClose: (info) => emit({ type: 'close', info }),
    onProtocolError: (err) => emit({ type: 'protocol-error', err }),
    onUpdateAvailable: (info) => emit({ type: 'update-available', info }),
    // The token can no longer open a socket: the session ends here, the
    // same way as a logout. The listeners run while the token still names
    // the user, so a panel torn down by them flushes its `__ui` under that
    // user's key; only then is the token removed.
    onAuthRejected: (info) => {
      // Another tab may hold a newer session already: this page follows it, and never deletes its token.
      const rejected = sessionToken();
      if (!followBrowserSession() || sessionToken() !== rejected) return;
      notifySessionChanged();
      dropSessionToken();
      emit({ type: 'auth-rejected', info });
    },
  });
}

/**
 * Otwiera WS natychmiast (przed logowaniem). Anonymous WS - serwer akceptuje
 * bez JWT i pozwala tylko na authLoginRequest + schema + heartbeat. Po udanym
 * loginie `setJwt()` zamyka i ponownie otwiera z JWT.
 */
export async function initTransport() {
  await codecReady;
  try {
    return await openClient();
  } catch (e) {
    if (!_client) {
      _client = buildClient();
    }
    // connect() samo zaplanuje reconnect. Overlay juz dostanie notify.
    console.warn('[api-binary] initial connect failed:', e?.message);
    return _client;
  }
}

/** The client of the session the caller asked in, never of the next one: a request must not change its author. */
async function getClient() {
  const session = _sessionGeneration;
  const client = followBrowserSession() ? await openClient() : null;
  if (!client || session !== _sessionGeneration) {
    throw Object.assign(new Error('the session of this page has ended'), { code: 'SessionEnded' });
  }
  return client;
}

async function openClient() {
  if (_client && _client.connected) return _client;
  if (_connectingPromise) return _connectingPromise;

  // Jesli backoff pending (client zyje, ma zaplanowany reconnect) - NIE wolno
  // wolac connect() recznie, bo kazdy throw emituje onDisconnected i zasmieca
  // log. Poczekaj az timer odpali reconnect i state wroci do connected albo
  // rzuc wiedzialnym bledem zeby dispatch mogl skrocic timeout.
  // Screens show `message` as it is (toasts, form errors), so it is the
  // user's language; `code` is what code may branch on.
  if (_client && !_client.connected && _client._reconnectTimer) {
    throw Object.assign(new Error(I18n.t('connection.request_offline')), { code: 'Disconnected' });
  }

  _connectingPromise = (async () => {
    await codecReady;
    if (!_client) {
      _client = buildClient();
    }
    if (!_client.connected) {
      await _client.connect();
    }
    _connectingPromise = null;
    return _client;
  })();

  try {
    return await _connectingPromise;
  } finally {
    _connectingPromise = null;
  }
}

/** A refusal in the language of the page. The screens of data protection word their own by its English text. */
function told(err, kind) {
  const named = inWords(err, I18n.t, kind);
  return kind === 'governanceRequest' ? named : worded(named);
}

function dispatch(kind, ...args) {
  const timeoutMs = requestedTimeout(args);
  const call = (async () => {
    const client = await getClient();
    const result = await client.request(kind, ...args);
    if (result.envelope.isError || result.body._variant === 'Error') {
      const err = new Error(result.body.message ?? `protocol error in ${kind}`);
      err.code = result.body.code;
      throw err;
    }
    return result.body;
  })();
  return withDeadline(call, timeoutMs, kind).catch((err) => { throw told(err, kind); });
}

export const ApiBinary = {
  async list(kind, options = {}) {
    // `options.payload` forwards a request payload (e.g. TentaBus's
    // `{ instanceId }` - every bus request needs one, `list()` used to send
    // none at all) exactly like `.one`/`.action` do; omitted for every
    // caller that has no payload to send, unchanged from before.
    const body = options.payload !== undefined ? await dispatch(kind, options.payload) : await dispatch(kind);
    if (typeof options.arrayKey !== 'string' || !options.arrayKey) {
      throw new Error(`list '${kind}' needs an explicit arrayKey`);
    }
    return body[options.arrayKey] ?? [];
  },

  async one(kind, ...args) {
    return dispatch(kind, ...args);
  },

  async action(kind, payload, options) {
    const opts = { _isRequestOptions: true };
    let hasOpts = false;
    if (options && typeof options.timeoutMs === 'number') {
      opts.timeoutMs = options.timeoutMs;
      hasOpts = true;
    }
    // targetNodeId adresuje request do innego wezla floty (Routing::Forward).
    if (options && typeof options.targetNodeId === 'string' && options.targetNodeId) {
      opts.targetNodeId = options.targetNodeId;
      hasOpts = true;
    }
    return hasOpts ? dispatch(kind, payload, opts) : dispatch(kind, payload);
  },

  async subscribe(kind, payload, { onChunk, onEnd, onError } = {}) {
    // Opening a stream waits on the same transport a request does, so it gets
    // the same deadline; without it a subscribe on a dead socket hangs the
    // screen that awaited it.
    const client = await withDeadline(getClient(), CALL_DEADLINE_MS, kind);
    const correlationId = client.nextCorrelationId();
    const sequence = client.takeSequence();
    const codec = await import('./codec.js');
    if (typeof codec.encode[kind] !== 'function') {
      throw new Error(`unknown request kind '${kind}': the codec has no encoder for it`);
    }
    const frame = codec.encode[kind](correlationId, payload, sequence);

    const answered = ANSWERS.has(kind) ? holdPresence() : () => {};
    const removeListener = client.subscribe(correlationId, ({ envelope, body }) => {
      if (envelope.isError) {
        answered();
        onError?.(told(body, kind));
      } else if (envelope.isStreamEnd) {
        answered();
        onEnd?.(body);
      } else {
        onChunk?.(body);
      }
    });

    client._send(frame);

    // The returned unsubscribe drops the local listener AND emits a
    // StreamCloseRequest on the SAME correlation id as this subscribe. The
    // server's stream-close handler cancels the subscription by the close
    // frame's correlation id (dispatch/stream.rs), so the close MUST reuse the
    // original id - going through ApiBinary.action would mint a fresh id and the
    // server would keep the subscription (slot + frame pump) alive until socket
    // EOF. Best-effort: a stream payload carries `streamId`, but the server keys
    // cancellation purely on correlation id, so an empty id here is fine.
    let closed = false;
    return () => {
      answered();
      removeListener();
      if (closed) return;
      closed = true;
      try {
        const closeSeq = client.takeSequence();
        const closeFrame = codec.encode.streamCloseRequest(
          correlationId,
          { streamId: payload?.streamId ?? '' },
          closeSeq,
        );
        client._send(closeFrame);
      } catch (e) {
        console.warn('[api-binary] stream close emit failed:', e?.message ?? e);
      }
    };
  },

  /**
   * Ustawia JWT po udanym loginie. Zamyka anonimowe WS i otwiera nowe z bearer.
   */
  async setJwt(token) {
    notifySessionChanged();
    keepSessionToken(token);
    _connectingPromise = null;
    if (_client) {
      _client.close();
      _client = null;
    }
    // Otworz nowy client z JWT.
    await initTransport();
  },

  getJwt() {
    return sessionToken();
  },

  hasJwt() {
    return !!sessionToken();
  },

  /** `sub` of the current token, or 'anonymous': the user that keys per-user browser state. */
  jwtSubject() {
    return tokenSubject(ApiBinary.getJwt()) || 'anonymous';
  },

  async client() {
    return getClient();
  },

  clearSession() {
    notifySessionChanged();
    dropSessionToken();
    _connectingPromise = null;
    if (_client) {
      _client.close();
      _client = null;
    }
    // Anonimowe WS otworzy sie przy nastepnym request lub initTransport().
  },

  /** Nothing is asked through this page any more; it waits to be replaced. */
  retire() {
    _retired = true;
  },

  /** Recznie wymus reconnect (np. z przycisku "Połącz teraz" paska połączenia). */
  reconnectNow() {
    if (_client) _client.reconnectNow();
    else initTransport();
  },

  /** Called whenever the session is cleared or replaced (logout, login as another user). */
  onSessionChange(cb) {
    _sessionListeners.add(cb);
    return () => _sessionListeners.delete(cb);
  },

  /** The current session's number; it changes with every session change. */
  sessionGeneration() {
    return _sessionGeneration;
  },

  /** Subscribe do lifecycle events (open/disconnected/reconnect-*, auth-rejected, session-ended). */
  onLifecycle(cb) {
    _lifecycleListeners.add(cb);
    return () => _lifecycleListeners.delete(cb);
  },

  /** Synchronous check - czy aktualnie polaczony. */
  isConnected() {
    return !!(_client && _client.connected);
  },
};
