// =============================================================================
// File: lib/collab/collab-client.js
// Purpose: Frame layer of the collab room channel (ADDON_BINARY_PROTOCOL_v1
//          §20). Receives `CollabEnvelope` bodies, reassembles `Part` frames,
//          routes every frame to the session that claimed its handle and
//          buffers frames of handles nobody claimed yet (Core greets a handle
//          with `Hello` before the action that opened it is acknowledged, so
//          the frame usually arrives before the editor mounts). Sends browser
//          frames as `CollabCbor` bodies, split into `Part` frames by the codec.
//          `open` asks Core for a handle of a document the browser may open
//          itself (`Open` -> `Opened` / `OpenRefused`, §2.2): request ids
//          grow strictly per connection from 1, every request has its own
//          20 s timer, and a handle that comes for a request nobody wants
//          any more (cancelled interest, timed out, unknown) is left at once
//          and discarded with every frame buffered or still coming for it.
// Example: const client = new CollabClient({ codec, transport });
//          const release = client.claim(handle, { onFrame, onConnectionLost });
//          client.send({ kind: 'join', handle, stateVector, schema, epoch });
//          client.open({ addonId, panelId, panelEpoch, docId, want: 'write' },
//                      (answer) => answer.kind === 'opened' && wantedStill);
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';

// Mirrors COLLAB_PART_PENDING_MAX_BYTES of tentaflow-sdk-spec (per connection).
const PART_PENDING_MAX_BYTES = 8 * 1024 * 1024;
// Frames kept for a handle nobody claimed yet. Remote updates sent before the
// Join are covered by the Join diff, so dropping them on overflow loses nothing.
const UNCLAIMED_MAX_FRAMES = 256;
// A handle no editor claimed within this time is left, so Core can close it.
const UNCLAIMED_TTL_MS = 120_000;
// An unfinished `Part` message older than this lost its tail.
const PART_TTL_MS = 60_000;
// The browser's deadline for one `Open` (§2.6 rule 6): armed per request,
// not checked on the next frame.
export const OPEN_TIMEOUT_MS = 20_000;
// Request ids stay below 2^31: past it the connection is renewed, which
// starts the ids over (Core keeps the maximum per connection).
const OPEN_REQUEST_ID_MAX = 0x7FFF_FFFF;

export class CollabClient {
  /**
   * @param {object} o
   * @param {{decode(bytes: Uint8Array): object, encode(frame: object, msg: number): Uint8Array[]}} o.codec
   * @param {{send(body: Uint8Array): void, isOpen(): boolean,
   *          onFrame(cb: (bytes: Uint8Array) => void): () => void,
   *          onLifecycle(cb: (type: 'open'|'closed') => void): () => void}} o.transport
   * @param {() => number} [o.now]
   */
  constructor({ codec, transport, now = () => Date.now() }) {
    this.codec = codec;
    this.transport = transport;
    this.now = now;
    // handle -> { session, frames, since }
    this.handles = new Map();
    // Counts connections: a handle number means something on its own one.
    this.connection = 0;
    // The one unfinished `Part` message: Core sends the parts of a message
    // in order and nothing between them. { msg, total, next, chunks, bytes, timer }
    this.partial = null;
    this.nextMsg = 1;
    // `Open` requests of this connection: requestId -> { answer, timer }.
    this.nextRequestId = 1;
    this.opens = new Map();
    // Handles left before anyone claimed them: their late frames are dropped.
    this.discarded = new Set();
    this.helloListeners = new Set();
    this.openSettledListeners = new Set();
    transport.onFrame((bytes) => this.receive(bytes));
    transport.onLifecycle(() => this.connectionChanged());
  }

  /// Called with every `hello` that reaches a handle nobody claimed yet (the
  /// editor may preload its libraries meanwhile).
  onHello(cb) {
    this.helloListeners.add(cb);
    return () => this.helloListeners.delete(cb);
  }

  /// Hands the frames of `handle` to `session` (buffered ones first, in
  /// order, up to a `closed`: nothing of a handle reaches the session after
  /// it). Returns the release function.
  claim(handle, session) {
    this.discarded.delete(handle);
    let entry = this.handles.get(handle);
    if (!entry) {
      entry = { session: null, frames: [], since: this.now() };
      this.handles.set(handle, entry);
    }
    if (entry.session && entry.session !== session) {
      throw new Error(`collab handle ${handle} is already claimed`);
    }
    entry.session = session;
    const buffered = entry.frames;
    entry.frames = [];
    // The session may leave the handle while it hears its buffered frames
    // (a hidden document with nothing left to save): nothing after that.
    for (const frame of buffered) {
      if (this.handles.get(handle) !== entry || entry.session !== session) break;
      session.onFrame(frame);
      if (frame.kind === 'closed') break;
    }
    return () => {
      if (this.handles.get(handle) === entry && entry.session === session) this.handles.delete(handle);
    };
  }

  /// `Open` requests of this connection still waiting for an answer (Core's
  /// limit counts them per connection, whatever panel sent them).
  pendingOpens() {
    return this.opens.size;
  }

  /// `fn()` whenever an `Open` of this connection is answered, times out or
  /// is lost; returns the unsubscribe.
  onOpenSettled(fn) {
    this.openSettledListeners.add(fn);
    return () => this.openSettledListeners.delete(fn);
  }

  openSettled() {
    for (const fn of [...this.openSettledListeners]) fn();
  }

  /// Sends one browser frame; false when the connection is down (the caller
  /// keeps its state and sends again after the next Hello).
  send(frame) {
    if (!this.transport.isOpen()) return false;
    const msg = this.nextMsg;
    this.nextMsg = this.nextMsg >= 0xFFFFFFFF ? 1 : this.nextMsg + 1;
    const bodies = this.codec.encode(frame, msg);
    for (const body of bodies) this.transport.send(body);
    return true;
  }

  /// Sends `Open` for document `docId` of panel (`addonId`, `panelId`) at
  /// `panelEpoch` with `want` ('read' | 'write'). `answer` hears exactly one
  /// of `{kind: 'opened', handle, access}`, `{kind: 'open_refused', reason}`,
  /// `{kind: 'timeout'}` or `{kind: 'lost'}` (the connection went). For
  /// `opened` it returns true to keep the handle (and claims it before
  /// returning); anything else leaves the handle and discards it. Returns the
  /// request id, or null when nothing was sent (offline).
  open({ addonId, panelId, panelEpoch, docId, want }, answer) {
    if (!this.transport.isOpen()) return null;
    if (this.nextRequestId > OPEN_REQUEST_ID_MAX) {
      // Core ignores ids at or below its maximum: only a new connection
      // starts them over.
      this.transport.renew?.();
      return null;
    }
    const requestId = this.nextRequestId;
    this.nextRequestId += 1;
    const entry = { answer, timer: null };
    entry.timer = setTimeout(() => {
      if (this.opens.get(requestId) !== entry) return;
      this.opens.delete(requestId);
      answer({ kind: 'timeout' });
      this.openSettled();
    }, OPEN_TIMEOUT_MS);
    entry.timer.unref?.();
    this.opens.set(requestId, entry);
    const sent = this.send({ kind: 'open', requestId, addonId, panelId, panelEpoch, docId, want });
    if (!sent) {
      clearTimeout(entry.timer);
      this.opens.delete(requestId);
      return null;
    }
    return requestId;
  }

  /// The answer to an `Open` (`opened` / `open_refused`).
  openAnswered(frame) {
    const entry = this.opens.get(frame.requestId);
    if (entry) {
      this.opens.delete(frame.requestId);
      clearTimeout(entry.timer);
    }
    if (frame.kind === 'open_refused') {
      if (entry) entry.answer({ kind: 'open_refused', reason: frame.reason });
      if (entry) this.openSettled();
      return;
    }
    if (typeof frame.handle !== 'number') {
      if (entry) this.openSettled();
      return;
    }
    let keep = false;
    if (entry) {
      try {
        keep = entry.answer({ kind: 'opened', handle: frame.handle, access: frame.access }) === true;
      } catch (e) {
        console.error('[collab] open answer failed:', e?.message ?? e);
      }
    }
    if (!keep) this.leave(frame.handle);
    if (entry) this.openSettled();
  }

  /// Leaves `handle` and forgets it on this connection (§2.4): what is
  /// buffered for it (its `Hello` with the document's content) and every
  /// frame still coming. A claim of it ends too - whoever leaves a handle
  /// gives it up.
  leave(handle) {
    this.handles.delete(handle);
    this.discarded.add(handle);
    this.send({ kind: 'leave', handle });
  }

  receive(bytes) {
    let frame;
    try {
      frame = this.codec.decode(bytes);
    } catch (e) {
      console.warn('[collab] frame refused:', e?.message ?? e);
      return;
    }
    if (frame.kind !== 'part' && this.partial) {
      // A frame between parts: the outbox dropped the rest of the message.
      // The frame goes first, so a `reset` or `closed` among them is heard
      // before the sessions join again; a `resync` repairs it by itself.
      this.dropPartial();
      this.route(frame);
      if (frame.kind !== 'resync') this.lost();
      return;
    }
    if (frame.kind === 'part') {
      const whole = this.reassemble(frame);
      if (!whole) return;
      try {
        frame = this.codec.decode(whole);
      } catch (e) {
        console.warn('[collab] reassembled frame refused:', e?.message ?? e);
        return;
      }
      if (frame.kind === 'part') return;
    }
    this.route(frame);
  }

  /// Collects the parts of message `msg`; returns the whole frame bytes when
  /// the last part arrived. Core sends the parts of one message in order and
  /// nothing between them, so a part that does not continue the unfinished
  /// message (another message, a missing first part, a gap) means frames
  /// were lost: the unfinished message is dropped and every session joins
  /// again. So does a message whose tail did not come within `PART_TTL_MS`,
  /// whether or not another frame comes after it.
  reassemble(part) {
    const { msg, index, total, data } = part;
    let entry = this.partial;
    if (entry && entry.msg !== msg) {
      this.dropPartial();
      this.lost();
      entry = null;
    }
    if (!entry) {
      if (index !== 0) {
        this.lost();
        return null;
      }
      entry = { msg, total, next: 0, chunks: [], bytes: 0, timer: null };
      entry.timer = setTimeout(() => {
        if (this.partial !== entry) return;
        this.partial = null;
        this.lost();
      }, PART_TTL_MS);
      entry.timer.unref?.();
      this.partial = entry;
    }
    if (total !== entry.total || index !== entry.next || total < 2 || !data || data.length === 0
      || entry.bytes + data.length > PART_PENDING_MAX_BYTES) {
      this.dropPartial();
      this.lost();
      return null;
    }
    entry.chunks.push(data);
    entry.bytes += data.length;
    entry.next += 1;
    if (entry.next < entry.total) return null;
    this.dropPartial();
    const whole = new Uint8Array(entry.bytes);
    let offset = 0;
    for (const chunk of entry.chunks) {
      whole.set(chunk, offset);
      offset += chunk.length;
    }
    return whole;
  }

  dropPartial() {
    if (this.partial) clearTimeout(this.partial.timer);
    this.partial = null;
  }

  /// A broken `Part` message lost one frame of an unknown handle: every
  /// claimed session joins again, as after a `Resync` (marked `lost`, so a
  /// session can stop rejoining when the same loss keeps coming back).
  lost() {
    for (const [handle, entry] of this.handles) {
      if (entry.session) entry.session.onFrame({ kind: 'resync', handle, lost: true });
    }
  }

  route(frame) {
    if (frame.kind === 'opened' || frame.kind === 'open_refused') {
      this.openAnswered(frame);
      return;
    }
    const { handle } = frame;
    if (typeof handle !== 'number') return;
    if (this.discarded.has(handle)) return;
    let entry = this.handles.get(handle);
    if (!entry) {
      // `closed` may come before any `Hello` (Core refused the handle's
      // access before greeting it): kept, so the claim still hears it.
      if (frame.kind !== 'hello' && frame.kind !== 'closed') return;
      this.sweep();
      entry = { session: null, frames: [], since: this.now() };
      this.handles.set(handle, entry);
    }
    if (entry.session) {
      entry.session.onFrame(frame);
      return;
    }
    entry.frames.push(frame);
    if (entry.frames.length > UNCLAIMED_MAX_FRAMES) {
      entry.frames = entry.frames.filter((f) => f.kind !== 'remote_update');
      if (entry.frames.length > UNCLAIMED_MAX_FRAMES) entry.frames.splice(1, entry.frames.length - UNCLAIMED_MAX_FRAMES);
    }
    if (frame.kind === 'hello') for (const cb of this.helloListeners) cb(frame);
  }

  sweep() {
    const now = this.now();
    for (const [handle, entry] of this.handles) {
      if (!entry.session && now - entry.since > UNCLAIMED_TTL_MS) {
        this.handles.delete(handle);
        this.send({ kind: 'leave', handle });
      }
    }
  }

  /// Handles belong to one connection: a dropped or replaced connection ends
  /// all of them. The addon opens new ones when the panel reopens.
  connectionChanged() {
    this.connection += 1;
    this.dropPartial();
    const sessions = [...this.handles.values()].map((e) => e.session).filter(Boolean);
    this.handles.clear();
    this.discarded.clear();
    const opens = [...this.opens.values()];
    this.opens.clear();
    this.nextRequestId = 1;
    for (const entry of opens) {
      clearTimeout(entry.timer);
      entry.answer({ kind: 'lost' });
    }
    if (opens.length) this.openSettled();
    for (const session of sessions) session.onConnectionLost();
  }
}

// -----------------------------------------------------------------------------
// Browser wiring: one client per page, started by the addon app before any
// panel opens, so no `Hello` is missed.
// -----------------------------------------------------------------------------

let _client = null;
let _transport = null;

function browserTransport(wasm) {
  const frameListeners = new Set();
  const lifecycleListeners = new Set();
  let client = null;
  let unsubscribe = null;
  const attach = (next) => {
    if (client === next) return;
    if (unsubscribe) unsubscribe();
    client = next;
    unsubscribe = next.addUnsolicitedListener(({ body }) => {
      if (!body || body._variant !== 'CollabEnvelope') return;
      for (const cb of frameListeners) cb(body.value);
    });
  };
  const emit = (type) => {
    for (const cb of lifecycleListeners) cb(type);
  };
  ApiBinary.onLifecycle((event) => {
    if (!event) return;
    if (event.type === 'disconnected' || event.type === 'close') {
      emit('closed');
    } else if (event.type === 'open') {
      // Handles of the previous connection are gone even when no
      // `disconnected` was seen (a replaced client).
      emit('open');
      ApiBinary.client().then(attach).catch(() => {});
    }
  });
  return {
    attach,
    isOpen: () => !!client && client.connected === true && !!client.transport?.isOpen?.(),
    renew: () => ApiBinary.reconnectNow(),
    send(body) {
      client._send(wasm.encodeEnvelopeDirect(
        BigInt(client.nextCorrelationId()),
        BigInt(client.takeSequence()),
        wasm.messageKind().META_HEARTBEAT,
        body,
      ));
    },
    onFrame(cb) {
      frameListeners.add(cb);
      return () => frameListeners.delete(cb);
    },
    onLifecycle(cb) {
      lifecycleListeners.add(cb);
      return () => lifecycleListeners.delete(cb);
    },
  };
}

/// Starts (once) the page's collab client on `client` (a connected
/// BinaryWsClient) with the wasm codec `wasm`.
export function startCollabClient(wasm, client) {
  if (!_client) {
    _transport = browserTransport(wasm);
    _client = new CollabClient({
      codec: {
        decode: (bytes) => wasm.decodeCollabFrame(bytes),
        encode: (frame, msg) => Array.from(wasm.encodeCollabFrame(frame, msg)),
      },
      transport: _transport,
    });
    // The editor mounts after the action is acknowledged; its libraries load
    // while that round trip is still under way (the module map keeps one copy).
    _client.onHello(() => {
      import('/js/vendor/editor/editor-vendor.js').catch(() => {});
    });
  }
  _transport.attach(client);
  return _client;
}

/// The page's collab client, or null before the addon app started it.
export function collabClient() {
  return _client;
}
