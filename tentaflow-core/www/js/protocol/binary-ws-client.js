// =============================================================================
// Plik: binary-ws-client.js
// Opis: Binary WebSocket client dla nowego protokolu CBOR. Wrappuje WebSocket
//       z bytecheck walidacja, correlation_id trackingiem, reconnect z drain
//       kolejki wysylkowej i handshake schema version.
// Przyklad:
//   const client = new BinaryWsClient('/ws/api');
//   await client.connect();
//   const response = await client.request('nodeListRequest');
//   for (const node of response.body.nodes) console.log(node.displayName);
// =============================================================================

import { codecReady, encode, decodeFrame, schemaVersion, makeCorrelationIdGenerator, setForwardTarget } from './codec.js';
import { openTransport, TRANSPORT_WEBTRANSPORT, TRANSPORT_WEBSOCKET } from './transport.js';
import { tokenExpired } from './session-token.js';

const DEFAULT_TIMEOUT_MS = 30_000;
const RECONNECT_BASE_MS = 1000;
const RECONNECT_MAX_MS = 30_000;
// The server closed the socket because its sign-in is over (`api/dashboard/ws_binary.rs`): the token opens no other.
const SESSION_OVER_CLOSE = 4011;
// Failed opens (with a token and a reachable server) before the token is
// treated as rejected: the browser hides the 401 of a WebSocket upgrade.
const TOKEN_REJECT_AFTER_ATTEMPTS = 3;
const REACHABILITY_PROBE_MS = 3000;

async function serverReachable() {
  try {
    await fetch('/', { method: 'HEAD', cache: 'no-store', signal: AbortSignal.timeout(REACHABILITY_PROBE_MS) });
    return true;
  } catch {
    return false;
  }
}
let GLOBAL_NEXT_SEQUENCE = 1n;

// One correlation counter for the whole page, shared by every client the page
// builds (login and logout replace the client). Addon UI uses a request's
// correlation id as its intent number and compares intents across reconnects,
// so a fresh client must continue the sequence, never restart it elsewhere.
let PAGE_CORRELATION_IDS = null;

// Zbakowany w tym buildzie hash frontu (build.rs -> asset-manifest.js). Ladowany
// leniwie i cache'owany - modul ESM i tak jest cache'owany przez przegladarke.
// Zwraca null gdy manifestu brak (np. front bez zbudowanego manifestu), co
// bezpiecznie wylacza porownanie.
let _localAssetHash;
async function loadLocalAssetHash() {
  if (_localAssetHash !== undefined) return _localAssetHash;
  try {
    const m = await import('../generated/asset-manifest.js');
    _localAssetHash = m.ASSET_BUILD_HASH ?? null;
  } catch {
    _localAssetHash = null;
  }
  return _localAssetHash;
}

export class BinaryWsClient {
  /**
   * @param {string} url - WebSocket URL (`ws://` / `wss://`)
   * @param {object} opts
   *   @param {number} [opts.heartbeatIntervalMs=15000]
   *   @param {number} [opts.requestTimeoutMs=30000]
   *   @param {function} [opts.onOpen]
   *   @param {function} [opts.onClose]
   *   @param {function} [opts.onProtocolError] - error frame (server-initiated)
   *   @param {function} [opts.onUnsolicited] - eventy serwer→klient bez request matchu
   */
  constructor(url, opts = {}) {
    this.url = url;
    this.ws = null;
    this.connected = false;
    this.nextCorrelationId = null;
    this.pending = new Map();
    this.subscribers = new Map();
    this.heartbeatTimer = null;
    this.reconnectAttempt = 0;
    this.closed = false;
    this.outbox = [];
    // Sequence jest globalnie monotoniczny per-page. Przy reconnect/auth-switch
    // stary socket moze jeszcze chwile dozywac po stronie serwera, wiec reset do
    // `1` bywa traktowany jako replay. Globalny licznik eliminuje ten wyścig.
    this.nextSequence = GLOBAL_NEXT_SEQUENCE;

    this.jwtToken = opts.jwtToken ?? null;
    this.heartbeatIntervalMs = opts.heartbeatIntervalMs ?? 15_000;
    this.requestTimeoutMs = opts.requestTimeoutMs ?? DEFAULT_TIMEOUT_MS;
    this.onOpen = opts.onOpen ?? noop;
    this.onClose = opts.onClose ?? noop;
    this.onProtocolError = opts.onProtocolError ?? noop;
    // Nowe callbacki dla connection-overlay i pre-login UX:
    // onReconnectScheduled({ attempt, delayMs, reason }) - nastepna proba za X ms.
    // onReconnectAttempt({ attempt }) - faktycznie probujemy teraz.
    // onDisconnected({ reason }) - transport upadl (moze byc aborted by user).
    this.onReconnectScheduled = opts.onReconnectScheduled ?? noop;
    this.onReconnectAttempt = opts.onReconnectAttempt ?? noop;
    this.onDisconnected = opts.onDisconnected ?? noop;
    // onUpdateAvailable({ required, current, server }) - handshake wykryl, ze
    // front nie zgadza sie z backendem. required=true => twardy mismatch
    // protokolu (stary wasm) i trzeba reload; required=false => tylko zmiana
    // zasobow (JS/CSS/panel), reload opcjonalny.
    this.onUpdateAvailable = opts.onUpdateAvailable ?? noop;
    // onAuthRejected({ reason }) - the stored token can no longer open a
    // socket (expired or refused); the client continues anonymously and the
    // app has to send the user back to the login screen.
    this.onAuthRejected = opts.onAuthRejected ?? noop;
    // P2c FIX: lista listenerow dla unsolicited frame (kazda screen moze
    // dodac swoj). Stare onUnsolicited (single) zachowane jako shortcut.
    this._unsolicitedListeners = [];
    if (opts.onUnsolicited) this._unsolicitedListeners.push(opts.onUnsolicited);
    this._reconnectTimer = null;
    // Dedup: emit onDisconnected tylko raz na kazdy prawdziwy disconnect,
    // nie per failed reconnect attempt.
    this._disconnectEmitted = false;
    this._connectPromise = null;
    this._transportGeneration = 0;
    this._lastInboundAt = 0;
    // A socket that went half-open while the device slept or changed network
    // never fires `close`; coming back online / visible is the moment to look.
    this._onWake = (ev) => this._wake(ev);
    if (typeof window !== 'undefined') {
      window.addEventListener('online', this._onWake);
      document.addEventListener('visibilitychange', this._onWake);
    }
  }

  /**
   * Dodaje listener dla unsolicited frame (server-push events bez request match).
   * Zwraca unsubscribe callback.
   */
  addUnsolicitedListener(listener) {
    this._unsolicitedListeners.push(listener);
    return () => {
      const idx = this._unsolicitedListeners.indexOf(listener);
      if (idx >= 0) this._unsolicitedListeners.splice(idx, 1);
    };
  }

  /**
   * Wariant `addUnsolicitedListener` z coalescingiem przez requestAnimationFrame.
   * Heartbeat / metric frames potrafia leciec szybciej niz UI je przerysuje
   * (np. 60Hz heartbeat -> setInterval refresh ekranu nie nadazy). Zamiast
   * wolac listenera dla kazdego frame'u, zachowujemy ostatni i wolamy raz
   * per animation frame z najnowsza wartoscia.
   *
   * @param {(frame: {envelope: object, body: object}) => boolean} predicate
   *        Filtr - zwroc true dla frame'ow ktore maja byc przekazane do `fn`.
   *        Niefiltrowane frame'y zostaja przepuszczone do innych listenerow
   *        (predicate nie konsumuje).
   * @param {(latest: {envelope, body}) => void} fn
   * @returns {() => void} unsubscribe
   */
  subscribeCoalesced(predicate, fn) {
    let pending = null;
    let scheduled = false;
    const flush = () => {
      scheduled = false;
      const frame = pending;
      pending = null;
      if (!frame) return;
      try { fn(frame); } catch (err) { console.error('[ws] coalesced listener threw:', err); }
    };
    const wrapper = (frame) => {
      if (!predicate(frame)) return;
      pending = frame; // zachowaj ostatni - UI nie czyta posrednich wartosci
      if (!scheduled) {
        scheduled = true;
        requestAnimationFrame(flush);
      }
    };
    return this.addUnsolicitedListener(wrapper);
  }

  /**
   * Backward compat: ustawia jedyny listener (zachowuje stary onUnsolicited semantyke).
   * Lepiej uzywac addUnsolicitedListener dla composition.
   */
  set onUnsolicited(listener) {
    this._unsolicitedListeners = listener ? [listener] : [];
  }
  get onUnsolicited() {
    return this._unsolicitedListeners[0] ?? noop;
  }

  /**
   * Laczy i wykonuje handshake schema version. Rejectuje gdy serwer odrzuci.
   */
  async connect() {
    if (this.connected && this.transport?.isOpen()) {
      return this;
    }
    if (this._connectPromise) {
      return this._connectPromise;
    }
    const attempt = this._connectImpl();
    this._connectPromise = attempt;
    try {
      return await attempt;
    } finally {
      if (this._connectPromise === attempt) {
        this._connectPromise = null;
      }
    }
  }

  async _connectImpl() {
    await codecReady;
    if (!this.nextCorrelationId) {
      PAGE_CORRELATION_IDS ??= makeCorrelationIdGenerator();
      this.nextCorrelationId = PAGE_CORRELATION_IDS;
    }

    if (this.jwtToken && tokenExpired(this.jwtToken)) this._dropToken('expired');

    let transport = null;
    let generation = this._transportGeneration;
    try {
      transport = await openTransport({ jwtToken: this.jwtToken });
      // Closed while the socket was opening: a session that ended must not come back with it.
      if (this.closed) throw new Error('client closed');
      generation = this._transportGeneration + 1;
      this._transportGeneration = generation;
      this.transport = transport;
      this.connected = true;
      this._disconnectEmitted = false;
      this._lastInboundAt = Date.now();
      this._transportUnsub = transport.onMessage((bytes) => {
        if (generation !== this._transportGeneration || this.transport !== transport) return;
        this._handleBytes(bytes);
      });
      // Podpinaj onClose - kiedy transport padnie, natychmiast reconnect.
      if (transport.onClose) {
        this._transportCloseUnsub = transport.onClose((info) => this._onTransportClose(info, generation));
      }
      console.info(`[ws] transport: ${transport.kind}`);
      await this._handshake();
      // Only a finished handshake proves the node is usable; resetting earlier
      // turned a node that accepts sockets but fails the handshake into a
      // 1-second retry loop.
      this.reconnectAttempt = 0;
      this._startHeartbeat();
      this._drainOutbox();
      this.onOpen();
      return this;
    } catch (err) {
      this.connected = false;
      this._stopHeartbeat();
      if (this._transportUnsub) this._transportUnsub();
      if (this._transportCloseUnsub) this._transportCloseUnsub();
      this._transportUnsub = null;
      this._transportCloseUnsub = null;
      if (this.transport === transport) {
        this.transport = null;
      }
      if (transport) {
        try { transport.close(); } catch { /* ignore */ }
      }
      if (!this.closed) {
        if (
          !transport && this.jwtToken && this.reconnectAttempt >= TOKEN_REJECT_AFTER_ATTEMPTS &&
          await serverReachable()
        ) {
          this._dropToken('rejected');
        }
        // Emituj onDisconnected TYLKO przy pierwszej niudanej probie (transition).
        // Kolejne failed attempts leca tylko jako reconnect-attempt logi.
        const reason = String(err?.message ?? err);
        if (!this._disconnectEmitted) {
          this._disconnectEmitted = true;
          this.onDisconnected({ reason });
        }
        this._scheduleReconnect(reason);
      }
      throw err;
    }
  }

  /**
   * Wywolywany gdy transport.onClose wypali - zaplanuj reconnect
   * (chyba ze client zostal zamkniety rescznie przez close()).
   */
  _onTransportClose(info, generation) {
    if (generation !== this._transportGeneration) return;
    if (this.closed) return;
    if (!this.connected && !this.transport) return;
    console.warn('[ws] transport closed:', info);
    this.connected = false;
    this._stopHeartbeat();
    this._rejectAllPending(new Error(`transport closed: ${info?.reason ?? 'unknown'}`));
    this._endAllSubscriptions('transport_closed');
    if (this._transportUnsub) this._transportUnsub();
    if (this._transportCloseUnsub) this._transportCloseUnsub();
    this.transport = null;
    if (!this._disconnectEmitted) {
      this._disconnectEmitted = true;
      this.onDisconnected({ reason: info?.reason ?? 'unknown', code: info?.code });
    }
    this.onClose(info);
    if (info?.code === SESSION_OVER_CLOSE) this._dropToken('ended');
    this._scheduleReconnect(info?.reason ?? 'closed');
  }

  _dropToken(reason) {
    this.jwtToken = null;
    this.reconnectAttempt = 0;
    this.onAuthRejected({ reason });
  }

  _wake(ev) {
    if (this.closed || (ev.type === 'visibilitychange' && document.hidden)) return;
    if (this.connected) {
      this._checkAlive();
    } else if (!this._connectPromise) {
      this.reconnectNow();
    }
  }

  // Heartbeat replies are the only proof a socket still reaches the node.
  _checkAlive() {
    if (!this.connected || this.heartbeatIntervalMs <= 0) return;
    if (Date.now() - this._lastInboundAt <= this.heartbeatIntervalMs * 2 + 5000) return;
    const generation = this._transportGeneration;
    try { this.transport?.close(); } catch { /* ignore */ }
    this._onTransportClose({ code: 4000, reason: 'heartbeat timeout' }, generation);
  }

  /**
   * Zamyka klient. Po close() nie bedzie auto-reconnectu.
   */
  close() {
    this.closed = true;
    if (typeof window !== 'undefined') {
      window.removeEventListener('online', this._onWake);
      document.removeEventListener('visibilitychange', this._onWake);
    }
    this._stopHeartbeat();
    if (this._reconnectTimer) {
      clearTimeout(this._reconnectTimer);
      this._reconnectTimer = null;
    }
    if (this._transportUnsub) this._transportUnsub();
    if (this._transportCloseUnsub) this._transportCloseUnsub();
    this._transportGeneration += 1;
    if (this.transport) this.transport.close();
    this.transport = null;
    this.connected = false;
  }

  /**
   * Force-close + natychmiastowy reconnect. Uzywane przez "Spróbuj teraz" button
   * w connection-overlay - przerywa backoff i proboxuje od zera.
   */
  reconnectNow() {
    if (this.closed) return;
    if (this._reconnectTimer) {
      clearTimeout(this._reconnectTimer);
      this._reconnectTimer = null;
    }
    this.reconnectAttempt = 0;
    // Reset dedup, zeby manual retry odnotowal sie w overlay jesli padnie.
    this._disconnectEmitted = false;
    if (this.transport) {
      try { this.transport.close(); } catch { /* ignore */ }
      this.transport = null;
    }
    this.connect().catch((e) => console.warn('[ws] manual reconnect failed:', e?.message));
  }

  /**
   * Pobiera kolejny sequence number (BigInt). Server wymaga monotonicznie
   * rosnacych sequences w obrebie connection.
   */
  takeSequence() {
    const seq = this.nextSequence;
    this.nextSequence = this.nextSequence + 1n;
    if (this.nextSequence > GLOBAL_NEXT_SEQUENCE) {
      GLOBAL_NEXT_SEQUENCE = this.nextSequence;
    }
    return seq;
  }

  /**
   * Wysyla request i czeka na odpowiedz po correlation_id.
   * @param {string} kind - klucz z `encode` (np. `'nodeListRequest'`)
   * @param {...any} args - argumenty przekazywane do `encode[kind]` (po correlation_id, sequence)
   * @returns {Promise<{envelope, body}>}
   */
  request(kind, ...args) {
    // Ostatni argument moze byc obiektem opcji {timeoutMs, targetNodeId}.
    // Wyciagamy go zanim encode[kind] dostanie reszte, inaczej bylby
    // przekazany jako payload.
    let timeoutMs = this.requestTimeoutMs;
    let targetNodeId = null;
    if (
      args.length > 0 &&
      typeof args[args.length - 1] === 'object' &&
      args[args.length - 1] !== null &&
      args[args.length - 1]._isRequestOptions === true
    ) {
      const opts = args.pop();
      if (typeof opts.timeoutMs === 'number') timeoutMs = opts.timeoutMs;
      // Routing::Forward - request wykonuje sie na wskazanym wezle floty;
      // forwarding czeka na mesh, wiec domyslny timeout musi to pomiescic.
      if (typeof opts.targetNodeId === 'string' && opts.targetNodeId) {
        targetNodeId = opts.targetNodeId;
        if (typeof opts.timeoutMs !== 'number') timeoutMs = Math.max(timeoutMs, 50000);
      }
    }
    // A kind the codec does not know is a caller bug, and it has to read like
    // one: spreading into `encode[kind]` raised a bare "apply was called on
    // undefined", which named neither the request nor the layer that failed.
    if (typeof encode[kind] !== 'function') {
      return Promise.reject(new Error(`unknown request kind '${kind}': the codec has no encoder for it`));
    }
    const correlationId = this.nextCorrelationId();
    const sequence = this.takeSequence();
    let frame = encode[kind](correlationId, ...args, sequence);
    if (targetNodeId) {
      frame = setForwardTarget(frame, targetNodeId);
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(correlationId.toString());
        // A request that gave up must not be replayed after the next reconnect.
        this.outbox = this.outbox.filter((queued) => queued !== frame);
        reject(new Error(`request ${kind} timed out after ${timeoutMs}ms`));
      }, timeoutMs);

      this.pending.set(correlationId.toString(), {
        resolve: (result) => {
          clearTimeout(timer);
          resolve(result);
        },
        reject: (err) => {
          clearTimeout(timer);
          reject(err);
        },
      });
      this._send(frame);
    });
  }

  /**
   * Subskrypcja na stream po correlation_id. Callback wolany dla kazdego chunka,
   * ostatni wolany z is_stream_end=true.
   */
  subscribe(correlationId, onChunk) {
    this.subscribers.set(correlationId.toString(), onChunk);
    return () => this.subscribers.delete(correlationId.toString());
  }

  /**
   * Wysyla raw Uint8Array. Gdy zakolejkowany w outbox, drain po reconnect.
   */
  _send(bytes) {
    if (this.connected && this.transport?.isOpen()) {
      this.transport.send(bytes).catch((err) => {
        console.error('[ws] send error:', err);
      });
    } else {
      this.outbox.push(bytes);
    }
  }

  /**
   * Sends a frame on the open transport or rejects: never queued in the
   * outbox, so a request that must run at most once is not replayed after a
   * reconnect.
   */
  sendOnce(bytes) {
    if (!this.connected || !this.transport?.isOpen()) {
      return Promise.reject(new Error('transport not connected'));
    }
    return this.transport.send(bytes);
  }

  _drainOutbox() {
    while (this.outbox.length > 0 && this.connected) {
      const frame = this.outbox.shift();
      this.transport.send(frame).catch((err) => {
        console.error('[ws] drain send error:', err);
      });
    }
  }

  async _handshake() {
    const correlationId = this.nextCorrelationId();
    const sequence = this.takeSequence();
    const frame = encode.metaSchemaVersionCheck(correlationId, schemaVersion(), sequence);
    const resultPromise = new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(correlationId.toString());
        reject(new Error('handshake timeout'));
      }, 5000);
      this.pending.set(correlationId.toString(), {
        resolve: (r) => {
          clearTimeout(timer);
          resolve(r);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        },
      });
    });
    await this.transport.send(frame);
    const { body } = await resultPromise;
    if (body._variant !== 'MetaSchemaVersionAck' || !body.accepted) {
      // Twardy mismatch protokolu - wasm/kodek jest nieaktualny wzgledem
      // backendu. Front MUSI sie przeladowac; zglos to zanim rzucimy.
      try {
        this.onUpdateAvailable({
          required: true,
          current: schemaVersion(),
          server: body?.serverVersion,
        });
      } catch { /* ignore */ }
      throw new Error(
        `schema version mismatch: client=${schemaVersion()} server=${body.serverVersion}`,
      );
    }
    // Miekki sygnal: protokol zgodny, ale zasoby frontu (JS/CSS/panel addona)
    // rozne od serwera => zaproponuj reload. Sprawdzane przy KAZDYM (re)connect,
    // wiec restart+aktualizacja backendu jest wykryta natychmiast po reconnect.
    const localHash = await loadLocalAssetHash();
    const serverHash = body.assetBuildHash;
    if (localHash && serverHash && localHash !== serverHash) {
      try {
        this.onUpdateAvailable({ required: false, current: localHash, server: serverHash });
      } catch { /* ignore */ }
    }
  }

  _handleBytes(bytes) {
    this._lastInboundAt = Date.now();
    let decoded;
    try {
      decoded = decodeFrame(bytes);
    } catch (err) {
      console.error('[ws] malformed frame:', err);
      return;
    }

    const { envelope, body } = decoded;
    const correlationKey = envelope.correlationId.toString();

    if (envelope.isError) {
      // Blad subskrypcji streamu (serwer sle IS_ERROR|IS_STREAM_END, np.
      // "stream subscribe failed") musi trafic do handlera subskrypcji -
      // wczesniej wpadal do onProtocolError, a subskrybent (wideo/detekcje)
      // nigdy nie dostawal zadnego callbacku i wisial martwy bez retry.
      const sub = this.subscribers.get(correlationKey);
      if (sub) {
        this.subscribers.delete(correlationKey);
        sub({ envelope, body });
        return;
      }
      const pending = this.pending.get(correlationKey);
      if (pending) {
        this.pending.delete(correlationKey);
        // `reason` ({ code, params }) is what a screen says in its own words.
        pending.reject(
          Object.assign(
            new Error(`protocol error ${body.code ?? 'Unknown'}: ${body.message ?? ''}`),
            { code: body.code, reason: body.reason ?? null },
          ),
        );
      } else {
        this.onProtocolError(body);
      }
      return;
    }

    if (envelope.isStreamChunk || envelope.isStreamEnd) {
      const sub = this.subscribers.get(correlationKey);
      if (sub) sub({ envelope, body });
      if (envelope.isStreamEnd) this.subscribers.delete(correlationKey);
      return;
    }

    const pending = this.pending.get(correlationKey);
    if (pending) {
      this.pending.delete(correlationKey);
      pending.resolve({ envelope, body });
      return;
    }

    // P2c FIX: dispatch do wszystkich listenerow (multiple screens).
    for (const listener of this._unsolicitedListeners) {
      try {
        listener({ envelope, body });
      } catch (err) {
        console.error('[ws] unsolicited listener threw:', err);
      }
    }
  }

  _startHeartbeat() {
    if (this.heartbeatIntervalMs <= 0) return;
    this.heartbeatTimer = setInterval(() => {
      if (!this.connected || !this.transport?.isOpen()) return;
      this._checkAlive();
      if (!this.connected) return;
      const correlationId = this.nextCorrelationId();
      const sequence = this.takeSequence();
      const frame = encode.metaHeartbeat(correlationId, Math.floor(Date.now() / 1000), sequence);
      this.transport.send(frame).catch((err) => console.error('[ws] heartbeat send:', err));
    }, this.heartbeatIntervalMs);
  }

  _stopHeartbeat() {
    if (this.heartbeatTimer) {
      clearInterval(this.heartbeatTimer);
      this.heartbeatTimer = null;
    }
  }

  _rejectAllPending(err) {
    for (const { reject } of this.pending.values()) reject(err);
    this.pending.clear();
  }

  /**
   * Dostarcza wszystkim aktywnym subskrypcjom syntetyczny StreamEnd po padzie
   * transportu. Serwer trzyma subskrypcje per-socket - po reconnect stare
   * correlation_id sa martwe, wiec bez tego handlery streamow (wideo/detekcje)
   * nigdy nie dostalyby konca strumienia i wisialyby zamrozone. Format frame'u
   * zgodny z prawdziwym terminalem: envelope.isStreamEnd=true + body z `reason`
   * (jak StreamClosedPayload z serwera).
   */
  _endAllSubscriptions(reason) {
    if (this.subscribers.size === 0) return;
    const entries = [...this.subscribers.entries()];
    this.subscribers.clear();
    for (const [correlationKey, handler] of entries) {
      try {
        handler({
          envelope: {
            correlationId: correlationKey,
            isError: false,
            isStreamChunk: false,
            isStreamEnd: true,
          },
          body: { _variant: 'StreamBody.Closed', streamId: '', reason },
        });
      } catch (err) {
        console.error('[ws] subscriber end handler threw:', err);
      }
    }
    console.warn(`[ws] zamknieto ${entries.length} subskrypcji (${reason})`);
  }

  _scheduleReconnect(reason) {
    if (this.closed) return;
    if (this._reconnectTimer) return; // juz zaplanowany
    // Jitter keeps every tab of a restarted node from retrying in lockstep.
    const delay = Math.round(Math.min(
      RECONNECT_BASE_MS * 2 ** this.reconnectAttempt,
      RECONNECT_MAX_MS,
    ) * (0.8 + Math.random() * 0.4));
    const attempt = this.reconnectAttempt + 1;
    this.reconnectAttempt = attempt;
    this.onReconnectScheduled({ attempt, delayMs: delay, reason });
    this._reconnectTimer = setTimeout(() => {
      this._reconnectTimer = null;
      if (this.closed) return;
      this.onReconnectAttempt({ attempt });
      this.connect().catch((err) => {
        // Reconnect nieudany - connect() samo zaplanuje kolejny.
        console.debug('[ws] reconnect attempt failed:', err?.message);
      });
    }, delay);
    // A pending retry must not keep a Node process (tests, tooling) alive; browsers return a number here.
    this._reconnectTimer.unref?.();
  }
}

function noop() {}
