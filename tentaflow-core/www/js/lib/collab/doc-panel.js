// =============================================================================
// File: lib/collab/doc-panel.js
// Purpose: The documents one addon panel opens itself (`RichEditor.doc_id`,
//          SPEC §2.4-§2.6). One controller per panel session decides, for
//          every document the panel wants - the ones its editors show and
//          those with unsaved changes - how it gets a handle: `Open` over
//          the collab channel for a document of the panel's collection
//          (`writable` not null), or the addon's `reissue` action for one
//          outside it (a draft, a note the collection does not hold), whose
//          answer comes as a `HandleEntry` in the addon's state map
//          (`handles_path`), bound to the attempt by its nonce. A document
//          being created by the addon's own action (`creating_path`) waits
//          for that action's outcome instead. Requests go only while the
//          panel has a shell of the current epoch; after a reconnect or a
//          new shell every wanted document without a handle is recovered:
//          the visible ones first, then unsaved ones oldest first, at most 8
//          `Open`s and one `reissue` batch of at most 16 ids in flight. A
//          handle that answers a request nobody wants any more is left at
//          once. The editor and the history read the same store entry.
//          Versions set aside of the panel's other documents are offered to
//          the editor too (`shelf`), so the user decides about them while
//          the note is hidden, also while editing is paused.
// Example: const docs = new PanelDocs({ addonId, panelId, host });
//          const binding = docs.bindEditor({ docId: () => d, writableOf, ... });
//          docs.shellApplied(); ... docs.epochEnded(); ... docs.close();
// =============================================================================

import { collabClient } from './collab-client.js';
import { docStore } from './doc-store.js';

// Concurrency of the recovery (§2.5): Core's limit of pending `Open`s per
// connection, the action's id limit, and one batch in flight per panel.
export const OPENS_IN_FLIGHT_MAX = 8;
export const REISSUE_BATCH_MAX = 16;
/// `__ui` values every `reissue` carries, keyed by dotted path as
/// `include_state` keys them (SPEC §2.4: the map limit keeps open tabs).
const REISSUE_INCLUDE_STATE = Object.freeze([
  Object.freeze([{ kind: 'key', value: '__ui' }, { kind: 'key', value: 'tabs' }]),
]);
// `RateLimited` refusals of an `Open` are retried after these delays; the
// next one is left to the user (§2.6 rule 5).
export const OPEN_RATE_RETRY_MS = [250, 500, 1000, 2000];
// A `reissue` refused with `rate_limited` is sent again (new nonce) at most
// this many times (§2.4).
export const REISSUE_RATE_RETRIES_MAX = 4;
// The one automatic retry after an error or an answer without the entry.
export const AUTO_RETRY_MS = 1000;
// A room can lose its authority while the dashboard socket and panel stay live.
const ROOM_RETRY_MS = [500, 1000, 2000, 4000, 8000, 15_000, 30_000];
// A handle claimed without its `Hello` for this long is left (§2.4).
export const HELLO_TIMEOUT_MS = 20_000;
// `HandleLimit`: how long a hidden entry still saving may take to free one.
export const HANDLE_LIMIT_WAIT_MS = 10_000;
// A create action without any outcome ends `creating` after this (the
// panel's ack timeout).
export const CREATE_TIMEOUT_MS = 30_000;

// Codes of a `rejected` ack that mean the panel moved on: the document is
// resolved again after the new shell.
const ERROR_UNKNOWN_PANEL = 0x1201;
const ERROR_STALE_PANEL_EPOCH = 0x1202;

function randomNonce() {
  const bytes = new Uint8Array(16);
  globalThis.crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

function toHandle(v) {
  if (typeof v === 'bigint') return v <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(v) : null;
  return Number.isSafeInteger(v) ? v : null;
}

/// One `HandleEntry` of the addon's map (§2.4), or null when it is not one.
export function handleEntryOf(value) {
  if (!value || typeof value !== 'object') return null;
  const nonce = typeof value.nonce === 'string' ? value.nonce : null;
  if (value.gone === true) return { kind: 'gone', nonce };
  if (value.retry === true) return { kind: 'retry', nonce };
  const handle = toHandle(value.handle);
  return handle === null ? null : { kind: 'handle', handle, nonce };
}

export class PanelDocs {
  /**
   * @param {object} o
   * @param {string} o.addonId
   * @param {string} o.panelId
   * @param {object} o.host - the panel session:
   *   epoch() -> number, connected() -> boolean,
   *   sendAction(actionId, params, { onOutcome }) -> intent | null,
   *   uiValues(paths) -> { '<dotted __ui path>': value | null } read now,
   *   onActionSent(actionId, cb) -> unsubscribe,
   *   onActionOutcome(intent, cb) -> unsubscribe
   * @param {() => Promise<import('./doc-store.js').DocStore>} [o.store]
   * @param {() => import('./collab-client.js').CollabClient | null} [o.client]
   *   the page's collab client, there before the store
   * @param {() => number} [o.now]
   */
  constructor({ addonId, panelId, host, store = docStore, client = collabClient, now = () => Date.now() }) {
    this.addonId = addonId;
    this.panelId = panelId;
    this.host = host;
    this.now = now;
    this.store = null;
    // The panel has a shell of the current epoch: requests may go.
    this.ready = false;
    this.closed = false;
    this.editors = new Set();
    // d -> per-document request state (see `state`).
    this.docs = new Map();
    // At most one live view per document. Focus never owns the handle.
    this.shown = new Map();
    this.creating = null;
    this.reissueBatch = null;
    // Nonces of this panel's reissue attempts on the current connection.
    this.nonces = new Set();
    // Map values already acted on, by document (their content): each once.
    this.seen = new Map();
    this.running = false;
    this.again = false;
    // d -> epoch of a create action that ended without its map entry: a
    // late nonce-less entry of that epoch is still this panel's to take or
    // leave.
    this.lateCreates = new Map();
    // Documents of `lateCreates` an `Open` was sent for since: the create's
    // late entry is no longer theirs to take, whatever the `Open` answered.
    this.openedOverCreates = new Set();
    // Map values seen while the store was loading, by document: one removed
    // before the store came still names a handle to take or to leave.
    this.earlyMap = new Map();
    this.client = client;
    // What the editor's list of versions set aside reads (`publishView`).
    this.shelf = {
      list: () => this.shelvedHidden(),
      subscribe: (fn) => {
        if (!this.store) return () => {};
        const store = this.store;
        store.settleListeners.add(fn);
        return () => store.settleListeners.delete(fn);
      },
    };
    this.offOpens = null;
    store().then((s) => {
      if (this.closed) return;
      this.store = s;
      // A slot of the connection's `Open` limit freed by any panel.
      this.offOpens = s.client.onOpenSettled(() => this.evaluate());
      this.settleEarlyMap();
      this.evaluate();
    }).catch((e) => console.error('[doc-panel] document store unavailable:', e?.message ?? e));
  }

  // The handle map, create action and recovery lane belong to the panel.
  get editor() {
    return this.editors.values().next().value ?? null;
  }

  /// Registers one view of the panel's documents. `config`:
  ///   docId() -> string | null        the shown document
  ///   writableOf(d) -> { value: true | false | null, token }
  ///   handles() -> object | null      the addon's `HandleEntry` map
  ///   creatingId() -> string | null   the id the create action makes
  ///   clearCreating()                 writes null under `creating_path`
  ///   setAccess(value)                writes `access_path`
  ///   reissueActionId, createActionId
  ///   onView(view)                    `{ phase, entry, doc }` for the editor
  /// Returns `{ update(), resumePending(), retry(), dispose() }`.
  bindEditor(config) {
    const first = this.editor;
    if (first && (first.channel !== config.channel || first.reissueActionId !== config.reissueActionId
      || first.createActionId !== config.createActionId)) {
      throw new TypeError('RichEditor views of one panel must share the document channel');
    }
    this.editors.add(config);
    this.evaluate();
    return {
      update: () => { if (this.editors.has(config)) this.evaluate(); },
      resumePending: () => {
        // Only the first editor supplies permissions for hidden documents.
        // Look at pending entries, not every row in a large collection reset.
        if (this.editor !== config || !this.store || !this.ready || !this.host.connected()) return;
        for (const entry of this.store.entries.values()) {
          const d = entry.docId;
          if (!entry.docMode || entry.panel !== this || this.shown.has(d) || !entry.holdsPending()) continue;
          const ds = this.docs.get(d);
          if (ds?.reissuePhase && this.needsRequest(d, ds)) {
            this.evaluate();
            return;
          }
        }
      },
      retry: () => {
        const d = config.docId();
        if (this.shown.get(d) === config) this.retry(d);
      },
      dispose: () => {
        if (!this.editors.delete(config)) return;
        if (this.editors.size) this.evaluate();
        else {
          this.endCreating(false);
          this.syncShown();
        }
      },
    };
  }

  // ---- lifecycle ----

  /// A shell of the current epoch was applied: waiting documents are
  /// recovered and documents no panel holds (left by a closed panel of the
  /// same addon) are taken over.
  shellApplied() {
    this.ready = true;
    for (const ds of this.docs.values()) {
      ds.waitShell = false;
      // `Busy` is the state of the previous connection's room.
      if (ds.local === 'busy') ds.local = null;
      if (ds.attempt && ds.attempt.epoch !== this.host.epoch()) ds.attempt = null;
    }
    this.adopt();
    this.evaluate();
  }

  /// The epoch ends (resync, reconnect): no request may go until the next
  /// shell; a pending `reissue` will never hear its ack and a creating
  /// action's outcome is no longer this panel's.
  epochEnded() {
    this.ready = false;
    this.endCreating(true);
    this.lateCreates.clear();
    this.openedOverCreates.clear();
    if (this.reissueBatch) {
      for (const d of this.reissueBatch.ids) {
        const ds = this.docs.get(d);
        if (ds && ds.inflight?.kind === 'reissue') ds.inflight = null;
      }
      this.reissueBatch = null;
    }
    for (const ds of this.docs.values()) {
      this.clearTimer(ds);
      ds.waitShell = true;
    }
  }

  /// The panel session ends (teardown): the store keeps what is unsaved.
  close() {
    if (this.closed) return;
    this.leaveEarlyCreates();
    this.epochEnded();
    this.closed = true;
    if (this.offOpens) this.offOpens();
    this.offOpens = null;
    for (const ds of this.docs.values()) {
      if (ds.helloTimer !== null) clearTimeout(ds.helloTimer);
      ds.helloTimer = null;
    }
    this.editors.clear();
    this.shown.clear();
    if (this.store) this.store.panelClosed(this);
  }

  /// The user asked to try the shown document again.
  retry(d) {
    if (!d) return;
    const ds = this.state(d);
    this.clearTimer(ds);
    ds.local = null;
    ds.reissuePhase = null;
    ds.openRate = 0;
    ds.reissueRate = 0;
    ds.autoRetried = false;
    ds.roomRetry = null;
    ds.closedBeforeHello = 0;
    ds.handleLimitRetried = false;
    const entry = this.store?.resolve(this.addonId, d);
    if (entry && entry.closedReason) {
      entry.closedReason = null;
      entry.notify();
    }
    this.evaluate();
  }

  // ---- per document ----

  state(d) {
    let ds = this.docs.get(d);
    if (!ds) {
      ds = {
        d,
        // { kind: 'open', requestId, want, upgrade } | { kind: 'reissue', nonce }
        inflight: null,
        // The current reissue attempt: { nonce, epoch }.
        attempt: null,
        // The negative answer to `reissue` (the map's `gone` / `retry`, or a
        // failed ack): 'gone' | 'retry'. It speaks only while the document
        // is outside the collection. `local` is the answer to an `Open`:
        // 'retry' | 'unavailable' | 'busy'.
        reissuePhase: null,
        local: null,
        waitShell: false,
        timer: null,
        openRate: 0,
        reissueRate: 0,
        autoRetried: false,
        roomRetry: null,
        closedBeforeHello: 0,
        handleLimitRetried: false,
        helloTimer: null,
        // Panel epoch of the request that brought the current handle.
        handleEpoch: null,
        // Where the current handle came from: 'open' or 'map' (`reissue`,
        // the create action). A failure of a map handle is the reissue
        // attempt's, which the collection outranks (§2.4).
        handleSource: null,
        // Ends a `HandleLimit` wait (its store listener).
        handleWait: null,
      };
      this.docs.set(d, ds);
    }
    return ds;
  }

  clearTimer(ds) {
    if (ds.timer !== null) clearTimeout(ds.timer);
    ds.timer = null;
    if (ds.handleWait) ds.handleWait();
  }

  later(ds, ms, fn) {
    this.clearTimer(ds);
    ds.timer = setTimeout(() => {
      ds.timer = null;
      if (ds.handleWait) ds.handleWait();
      if (this.closed) return;
      fn();
      this.evaluate();
    }, ms);
  }

  entry(d) {
    return this.store ? this.store.resolve(this.addonId, d) : null;
  }

  /// `wanted` (§2.4): visible documents and every document of this panel
  /// whose unsaved changes need a handle.
  wanted(d) {
    if (this.shown.has(d)) return true;
    const entry = this.entry(d);
    return !!entry && entry.panel === this && entry.holdsPending();
  }

  writable(d) {
    const editor = this.shown.get(d) ?? this.editor;
    return editor?.writableOf(d) ?? { value: null, token: null };
  }

  // ---- evaluation ----

  /// Runs on every change the outcome depends on: the shown id, the map,
  /// the collection, an entry, a shell. Re-entrant calls are folded into
  /// one more pass.
  evaluate() {
    if (this.closed) return;
    if (!this.store) {
      // The editor libraries are still loading, but a create action may
      // already leave and be answered: its intent is followed from the
      // start, and the map it filled is settled once the store is here.
      this.trackCreating();
      const map = this.editor ? this.editor.handles() : null;
      if (map && typeof map === 'object' && !Array.isArray(map)) {
        const connection = this.client()?.connection ?? null;
        for (const [d, value] of Object.entries(map)) this.earlyMap.set(d, { value, connection });
      }
      return;
    }
    if (this.running) {
      this.again = true;
      return;
    }
    this.running = true;
    try {
      let passes = 0;
      do {
        this.again = false;
        this.pass();
        passes += 1;
      } while (this.again && passes < 8);
    } finally {
      this.running = false;
    }
  }

  pass() {
    this.syncShown();
    this.trackCreating();
    this.readMap();
    for (const d of this.shown.keys()) this.upgrade(d);
    if (this.ready && this.host.connected()) this.pump();
    this.publishView();
  }

  syncShown() {
    // Read every binding before hiding anything. Moving a document from
    // one pane to the other in the same patch must keep its entry alive.
    const previous = this.shown;
    const next = new Map();
    for (const editor of this.editors) {
      const d = editor.docId();
      if (typeof d === 'string' && d && !next.has(d)) next.set(d, editor);
    }
    this.shown = next;
    for (const [d, editor] of previous) {
      if (next.get(d) !== editor) editor.setAccess(null);
      if (next.has(d) || !this.store) continue;
      const entry = this.entry(d);
      if (entry && entry.panel === this) this.store.hide(entry);
    }
    for (const [d, editor] of next) {
      if (previous.get(d) === editor) continue;
      const entry = this.entry(d);
      // An entry of this document still saving shows again instead of a
      // new request (§2.5), with the access its live handle has.
      if (entry && !previous.has(d)) this.store.show(entry, this);
      editor.setAccess(entry && entry.handle !== null ? entry.access : null);
    }
  }

  /// Documents left by a closed panel of the same addon in this session
  /// (§2.5): one this panel cannot open again (outside the collection and
  /// no `reissue` declared) sets its changes aside.
  adopt() {
    if (!this.store) return;
    const reissue = !!this.editor?.reissueActionId;
    for (const entry of this.store.unowned(this.addonId)) {
      entry.panel = this;
      if (entry.holdsPending() && !reissue && this.writable(entry.docId).value === null) {
        entry.setAside('no_panel');
      }
    }
  }

  // ---- the create action (§2.4 "Tworzenie") ----

  trackCreating() {
    const editor = this.editor;
    const id = editor && editor.createActionId ? editor.creatingId() : null;
    const d = typeof id === 'string' && id ? id : null;
    if (this.creating && this.creating.d === d) return;
    if (this.creating) this.endCreating(false, true);
    if (d === null) return;
    // Already has a handle or an answer: the create step is ignored.
    const entry = this.entry(d);
    const mapped = this.mapValue(d) !== undefined;
    if ((entry && entry.transport !== 'none') || mapped) return;
    const cs = { d, epoch: this.host.epoch(), intent: null, offSent: null, offOutcome: null, timer: null };
    this.creating = cs;
    cs.offSent = this.host.onActionSent(editor.createActionId, ({ intent, panelEpoch }) => {
      if (this.creating !== cs || cs.intent !== null || panelEpoch !== cs.epoch) return;
      cs.intent = intent;
      cs.offOutcome = this.host.onActionOutcome(intent, () => {
        if (this.creating !== cs) return;
        // Any outcome ends `creating`: with the handle already taken from
        // the map the document is on its way; without it `reissue` asks.
        this.endCreating(true, true);
        this.evaluate();
      });
    });
    cs.timer = setTimeout(() => {
      if (this.creating !== cs) return;
      this.endCreating(true, true);
      this.evaluate();
    }, CREATE_TIMEOUT_MS);
  }

  /// `late`: the action may still put its entry into the map (no ack, a
  /// timeout, the user moved on), so a nonce-less entry of the same epoch
  /// is still recognised as this panel's.
  endCreating(clearPath, late = false) {
    const cs = this.creating;
    if (!cs) return;
    this.creating = null;
    if (late && cs.epoch === this.host.epoch()) this.lateCreates.set(cs.d, cs.epoch);
    if (cs.offSent) cs.offSent();
    if (cs.offOutcome) cs.offOutcome();
    clearTimeout(cs.timer);
    if (clearPath && this.editor) this.editor.clearCreating();
  }

  // ---- the addon's map (`handles_path`) ----

  mapValue(d) {
    const map = this.editor ? this.editor.handles() : null;
    if (!map || typeof map !== 'object' || Array.isArray(map)) return undefined;
    return Object.prototype.hasOwnProperty.call(map, d) ? map[d] : undefined;
  }

  readMap() {
    const map = this.editor ? this.editor.handles() : null;
    if (!map || typeof map !== 'object' || Array.isArray(map)) return;
    for (const [d, value] of Object.entries(map)) {
      const he = handleEntryOf(value);
      // A value is acted on once: by its content, since a patch may change
      // a field of the same object.
      const sig = he ? `${he.kind}:${he.handle ?? ''}:${he.nonce ?? ''}` : 'none';
      if (this.seen.get(d) === sig) continue;
      this.seen.set(d, sig);
      if (he) this.takeMapEntry(d, he);
    }
    for (const d of [...this.seen.keys()]) {
      if (!Object.prototype.hasOwnProperty.call(map, d)) this.mapEntryRemoved(d);
    }
  }

  /// The panel ends before the store came: a handle the create action
  /// brought for this panel (its `creating` document or a late create of
  /// this epoch) is left now, on the connection that gave it, so its
  /// buffered frames go. The store will not settle it for a closed panel.
  leaveEarlyCreates() {
    if (this.store) return;
    const client = this.client();
    if (!client) return;
    const epoch = this.host.epoch();
    for (const [d, { value, connection }] of this.earlyMap) {
      const he = handleEntryOf(value);
      if (!he || he.kind !== 'handle' || he.nonce !== null || connection !== client.connection) continue;
      const created = this.creating?.d === d || this.lateCreates.get(d) === epoch;
      if (created) client.leave(he.handle);
    }
    this.earlyMap.clear();
  }

  /// The store is here: an entry the map held while it loaded and has
  /// dropped since (a tab closed) is answered now, so its handle is left
  /// and its buffered frames go. The entries still there `readMap` takes.
  settleEarlyMap() {
    const early = this.earlyMap;
    this.earlyMap = new Map();
    for (const [d, { value }] of early) {
      if (this.mapValue(d) !== undefined) continue;
      const he = handleEntryOf(value);
      if (he) this.takeMapEntry(d, he);
    }
  }

  takeMapEntry(d, he) {
    const ds = this.state(d);
    const epoch = this.host.epoch();
    const current = !!ds.attempt && he.nonce === ds.attempt.nonce && ds.attempt.epoch === epoch;
    const created = he.nonce === null && this.creating && this.creating.d === d;
    const late = he.nonce === null && !created && this.lateCreates.get(d) === epoch;
    if (late) this.lateCreates.delete(d);
    const openedOver = late && this.openedOverCreates.delete(d);
    const entry = this.entry(d);
    const own = entry ? [entry.handle, entry.claimedHandle, entry.upgradeHandle] : [];
    if (late && (openedOver || (entry && entry.transport !== 'none'))) {
      // The document got a handle another way meanwhile (reissue), or an
      // `Open` asked for one (in flight, answered or refused): a late handle
      // is left, a late `gone` or `retry` says nothing about it.
      if (he.kind === 'handle' && !own.includes(he.handle)) this.store.client.leave(he.handle);
      return;
    }
    if (!current && !created && !late) {
      // A late answer of an earlier attempt of this panel never replaces
      // the current handle; one it brought is left. Values the state held
      // before (an earlier connection) name no handle of this one.
      const ours = he.nonce !== null && this.nonces.has(he.nonce);
      if (ours && he.kind === 'handle' && !own.includes(he.handle)) this.store.client.leave(he.handle);
      return;
    }
    if (ds.inflight?.kind === 'reissue') ds.inflight = null;
    if (created) this.endCreating(true);
    if (he.kind === 'retry') {
      this.reissueFailed(d, ds);
      return;
    }
    if (he.kind === 'gone') {
      ds.reissuePhase = 'gone';
      ds.roomRetry = null;
      if (entry?.holdsPending()) entry.setAside('gone');
      return;
    }
    ds.reissuePhase = null;
    if (!this.wanted(d)) {
      // Interest ended before the answer (§2.4): the handle goes at once.
      if (!own.includes(he.handle)) this.store.client.leave(he.handle);
      return;
    }
    this.claim(d, he.handle, epoch, 'map');
  }

  /// The addon removed the document's entry (a closed tab, an expired
  /// draft): a hidden document gives its handle up as on any hide.
  mapEntryRemoved(d) {
    this.seen.delete(d);
    const ds = this.docs.get(d);
    if (ds) ds.reissuePhase = null;
    const entry = this.entry(d);
    if (!entry || entry.shown || entry.panel !== this) return;
    if (entry.holdsPending()) return;
    if (entry.hasShelved()) {
      entry.dropCurrent();
      entry.notify();
    } else {
      this.store.drop(entry);
    }
  }

  // ---- handles ----

  /// `epoch`: the panel epoch of the request that brought the handle;
  /// `source`: 'open' or 'map'.
  claim(d, handle, epoch, source) {
    const ds = this.state(d);
    ds.handleSource = source;
    ds.roomRetry = null;
    const entry = this.store.entryFor(this.addonId, d);
    entry.panel = this;
    if (this.shown.has(d) && !entry.shown) this.store.show(entry, this);
    ds.handleEpoch = epoch;
    if (ds.helloTimer !== null) clearTimeout(ds.helloTimer);
    ds.helloTimer = null;
    entry.attach(handle);
    // A Hello buffered for the handle is heard inside the claim (also one
    // after which the entry left): only a handle still waiting is timed.
    const waiting = () => !this.closed && !entry.destroyed && entry.claimedHandle === handle && entry.handle !== handle;
    if (waiting()) {
      ds.helloTimer = setTimeout(() => {
        ds.helloTimer = null;
        if (!waiting()) return;
        // No Hello in time: the claimed number is left, the user retries.
        entry.detachHandle(true);
        this.attemptFailed(ds, entry);
        entry.notify();
        this.evaluate();
      }, HELLO_TIMEOUT_MS);
    }
    return entry;
  }

  /// The handle failed before its Hello (none in time, or closed twice):
  /// the user retries. A handle from the map ends its reissue attempt
  /// only, so the document's return to the collection opens it (§2.4);
  /// an `Open`'s failure holds whatever the collection says.
  attemptFailed(ds, entry) {
    // The open failure speaks (§2.6): not the reason the last Closed gave.
    entry.closedReason = null;
    if (ds.handleSource !== 'map') {
      ds.local = 'retry';
      return;
    }
    ds.reissuePhase = 'retry';
    ds.closedBeforeHello = 0;
  }

  /// Only Hello binds the grant to a live handle. Opened may be followed
  /// by a timeout or Closed, or the greeting may already be buffered.
  helloReceived(entry) {
    const ds = this.state(entry.docId);
    if (ds.helloTimer !== null) clearTimeout(ds.helloTimer);
    ds.helloTimer = null;
    ds.closedBeforeHello = 0;
    ds.local = null;
    ds.reissuePhase = null;
    this.shown.get(entry.docId)?.setAccess(entry.access);
    this.evaluate();
  }

  /// `Closed` of the entry's handle (doc-store calls it after the entry
  /// set aside what the reason demands).
  handleClosed(entry, reason, greeted) {
    const ds = this.state(entry.docId);
    const reasonBefore = entry.closedReason;
    if (ds.helloTimer !== null) clearTimeout(ds.helloTimer);
    ds.helloTimer = null;
    this.shown.get(entry.docId)?.setAccess(null);
    if (!greeted) {
      // Closed before its Hello: one automatic attempt more (§2.4).
      ds.closedBeforeHello += 1;
      if (ds.closedBeforeHello >= 2) {
        this.attemptFailed(ds, entry);
      } else {
        ds.attempt = null;
        entry.closedReason = null;
      }
    } else if (reason === 'unavailable' || reason === 'remote_storage') {
      ds.attempt = null;
      ds.roomRetry = 0;
      this.retryRoom(ds);
    } else if (reason === 'expired') {
      // A handle of an earlier epoch expiring after the new shell came is
      // recovered now; one of this epoch waits for the next shell.
      ds.waitShell = !this.ready || ds.handleEpoch === this.host.epoch();
    } else if (reason === 'revoked') {
      // Exactly one reopen of the shown document, with the access the
      // collection gives now; a hidden one without anything set aside goes.
      ds.attempt = null;
      if (!entry.shown && !entry.holdsPending() && !entry.hasShelved()) this.store.drop(entry);
    }
    // The entry told its status before this settled: an automatic retry
    // or the end of a reissue attempt cleared the reason it showed (§2.6
    // rule 9), so the editor hears the status that holds now.
    if (entry.closedReason !== reasonBefore && !entry.destroyed) entry.notify();
    this.evaluate();
  }

  // Retain the unsaved update and its original client id until a fresh
  // handle confirms that it may be replayed (or refuses the document).
  retryRoom(ds) {
    if (ds.roomRetry === null || ds.roomRetry >= ROOM_RETRY_MS.length) return false;
    const delay = ROOM_RETRY_MS[ds.roomRetry++];
    this.later(ds, delay, () => {});
    return true;
  }

  // ---- requests ----

  /// Sends what the wanted documents without a handle need, in recovery
  /// order: visible ones first, then unsaved ones by their oldest change.
  pump() {
    const order = [...this.shown.keys()];
    const pending = this.store.entries ? [...this.store.entries.values()]
      .filter((e) => e.docMode && e.panel === this && !this.shown.has(e.docId) && e.holdsPending())
      .sort((a, b) => (a.pendingSince ?? 0) - (b.pendingSince ?? 0)) : [];
    for (const e of pending) order.push(e.docId);
    let opens = this.store.client.pendingOpens();
    const batch = [];
    for (const d of order) {
      const ds = this.state(d);
      if (!this.needsRequest(d, ds)) continue;
      const w = this.writable(d);
      if (w.value !== null) {
        if (opens >= OPENS_IN_FLIGHT_MAX) continue;
        if (this.sendOpen(d, w.value === true ? 'write' : 'read', false)) opens += 1;
        continue;
      }
      if (!this.editor?.reissueActionId) {
        const entry = this.entry(d);
        if (entry && entry.holdsPending()) entry.setAside('no_panel');
        continue;
      }
      if (!this.reissueBatch && batch.length < REISSUE_BATCH_MAX) batch.push(d);
    }
    if (batch.length > 0) this.sendReissue(batch);
  }

  needsRequest(d, ds) {
    if (ds.inflight || ds.timer !== null || ds.waitShell || ds.local) return false;
    if (this.creating && this.creating.d === d) return false;
    const entry = this.entry(d);
    const retrying = ds.roomRetry !== null && ['unavailable', 'remote_storage'].includes(entry?.closedReason);
    if (entry && (entry.transport !== 'none' || (entry.closedReason && !retrying))) return false;
    // The collection outranks an earlier `gone` / `retry` (§2.4): access back.
    if (ds.reissuePhase && this.writable(d).value === null) return false;
    return true;
  }

  sendOpen(d, want, upgrade) {
    const ds = this.state(d);
    const token = this.writable(d).token;
    const requestId = this.store.client.open({
      addonId: this.addonId,
      panelId: this.panelId,
      panelEpoch: this.host.epoch(),
      docId: d,
      want,
    }, (answer) => this.openAnswered(d, requestId, want, upgrade, answer));
    if (requestId === null) return false;
    // An `Open` replaces any earlier `reissue` attempt and create action:
    // what they still bring (a handle, `gone`) is late and never this
    // document's.
    ds.attempt = null;
    if (this.lateCreates.has(d)) this.openedOverCreates.add(d);
    ds.inflight = { kind: 'open', requestId, want, upgrade, epoch: this.host.epoch(), token };
    return true;
  }

  openAnswered(d, requestId, want, upgrade, answer) {
    // A closed panel decides nothing any more: the document may belong to
    // the next panel now. The client still frees the request, and a handle
    // it brought is left (`false`).
    if (this.closed) return false;
    const ds = this.state(d);
    // Called synchronously by `open` for nothing but a later frame, so the
    // in-flight record is already set when an answer comes.
    if (!ds.inflight || ds.inflight.kind !== 'open' || ds.inflight.requestId !== requestId) return false;
    const request = ds.inflight;
    ds.inflight = null;
    let keep = false;
    if (answer.kind === 'opened') {
      keep = this.opened(d, ds, answer, want, upgrade, request);
    } else if (upgrade) {
      // Any failure of an upgrade (refused, cancelled, no answer in time,
      // connection lost) ends it for this token (§2.6 rules 6, 7): the
      // Read handle stays and only a new permission asks again.
      const entry = this.entry(d);
      if (entry && entry.handle !== null) entry.upgradeBlocked = { handle: entry.handle, token: request.token };
    } else if (request.epoch !== this.host.epoch()) {
      // The request belonged to an earlier epoch: whatever it says (busy,
      // cancelled, lost, no answer) is about a panel that is gone, and the
      // document is asked for again under the current one.
      if (!this.ready) ds.waitShell = true;
    } else if (answer.kind === 'open_refused') {
      if (answer.reason === 'cancelled') ds.waitShell = true;
      else this.refused(d, ds, answer.reason);
    } else if (answer.kind === 'timeout') {
      // As after the retries ran out; a late `Opened` is left by the client.
      if (ds.roomRetry !== null) this.refused(d, ds, 'unavailable');
      else ds.local = 'retry';
    } else {
      // The connection went: recovered after the next shell.
      ds.waitShell = true;
    }
    this.evaluate();
    return keep;
  }

  opened(d, ds, answer, want, upgrade, request) {
    ds.openRate = 0;
    ds.handleLimitRetried = false;
    if (!this.wanted(d)) return false;
    const token = request.token;
    if (upgrade) {
      const entry = this.entry(d);
      if (!entry || entry.destroyed) return false;
      if (answer.access !== 'write') {
        entry.upgradeBlocked = { handle: entry.handle, token };
        return false;
      }
      if (entry.handle === null) {
        this.claim(d, answer.handle, request.epoch, 'open');
        return true;
      }
      // The Read handle keeps showing the note until the Write handle's
      // Hello; only then is it left.
      if (ds.helloTimer !== null) clearTimeout(ds.helloTimer);
      ds.helloTimer = null;
      entry.attachUpgrade(answer.handle, token);
      // A Hello buffered for the handle is heard inside the claim: only an
      // upgrade still waiting for it is timed.
      if (entry.upgradeHandle === answer.handle) {
        ds.helloTimer = setTimeout(() => {
          ds.helloTimer = null;
          if (!this.closed && !entry.destroyed) entry.dropUpgrade(answer.handle);
        }, HELLO_TIMEOUT_MS);
      }
      return true;
    }
    const entry = this.claim(d, answer.handle, request.epoch, 'open');
    entry.upgradeBlocked = want === 'write' && answer.access === 'read' ? { handle: answer.handle, token } : null;
    return true;
  }

  refused(d, ds, reason) {
    switch (reason) {
      case 'rate_limited':
        if (ds.openRate < OPEN_RATE_RETRY_MS.length) {
          const delay = OPEN_RATE_RETRY_MS[ds.openRate];
          ds.openRate += 1;
          this.later(ds, delay, () => {});
        } else {
          ds.local = 'retry';
        }
        break;
      case 'handle_limit':
        this.waitForHandle(ds);
        break;
      case 'busy':
        ds.local = 'busy';
        break;
      default: {
        if (reason === 'unavailable' && this.retryRoom(ds)) break;
        const routeLost = ds.roomRetry !== null;
        ds.roomRetry = null;
        ds.local = 'unavailable';
        const entry = this.entry(d);
        if (entry && (routeLost || entry.holdsPending())) {
          entry.setAside(entry.closedReason === 'remote_storage' ? 'remote_storage' : 'unavailable');
        }
        break;
      }
    }
  }

  /// `HandleLimit` (§2.5): wait (at most 10 s) for the oldest hidden entry
  /// still saving over a live handle to let it go, then one more `Open`;
  /// with no such entry, or the second time, the user retries.
  waitForHandle(ds) {
    if (ds.handleLimitRetried) {
      ds.local = 'retry';
      return;
    }
    const candidate = [...this.store.entries.values()]
      .filter((e) => e.docMode && !e.shown && e.holdsPending() && e.transport === 'live')
      .sort((a, b) => (a.pendingSince ?? 0) - (b.pendingSince ?? 0))[0];
    if (!candidate) {
      ds.local = 'retry';
      return;
    }
    ds.handleLimitRetried = true;
    this.later(ds, HANDLE_LIMIT_WAIT_MS, () => {});
    // The listener holds the candidate: every end of the wait (freed,
    // timer, a cleared timer on close or a new epoch) removes it.
    const store = this.store;
    const off = () => {
      if (!candidate.destroyed && candidate.transport !== 'none') return;
      this.clearTimer(ds);
      this.evaluate();
    };
    ds.handleWait = () => {
      ds.handleWait = null;
      store.settleListeners.delete(off);
    };
    store.settleListeners.add(off);
  }

  sendReissue(ids) {
    const nonce = randomNonce();
    const epoch = this.host.epoch();
    const batch = { nonce, ids };
    this.reissueBatch = batch;
    this.nonces.add(nonce);
    for (const d of ids) {
      const ds = this.state(d);
      ds.attempt = { nonce, epoch };
      ds.inflight = { kind: 'reissue', nonce };
    }
    // The open tabs travel like an `include_state` value, read at the call:
    // the server trims its handle map (64 entries) by documents outside
    // them (SPEC §2.4).
    const params = { doc_ids: ids, nonce, ...this.host.uiValues(REISSUE_INCLUDE_STATE) };
    const intent = this.host.sendAction(this.editor.reissueActionId, params, {
      onOutcome: (outcome) => this.reissueOutcome(batch, outcome),
    });
    // Not sent (no connection, the panel is reopening): the next shell asks.
    // A call that failed at once (its encoding) was answered through
    // `onOutcome` already and follows that outcome's retry instead.
    if (intent === null && this.reissueBatch === batch) {
      this.reissueBatch = null;
      for (const d of ids) {
        const ds = this.state(d);
        ds.inflight = null;
        ds.waitShell = true;
      }
    }
  }

  reissueFailed(d, ds) {
    if (ds.roomRetry === null) {
      ds.reissuePhase = 'retry';
      return;
    }
    // A draft has no collection item to trigger another Open. Keep its
    // pending edits on the same recovery schedule as a listed document.
    ds.attempt = null;
    ds.reissuePhase = null;
    this.refused(d, ds, 'unavailable');
  }

  reissueOutcome(batch, outcome) {
    if (this.reissueBatch !== batch) return;
    this.reissueBatch = null;
    const status = outcome?.status;
    for (const d of batch.ids) {
      const ds = this.state(d);
      // The map already answered this document (its patch came before the ack).
      if (!ds.inflight || ds.inflight.kind !== 'reissue' || ds.inflight.nonce !== batch.nonce) continue;
      ds.inflight = null;
      if (status === 'ok' || status === 'error') {
        if (ds.roomRetry === null && !ds.autoRetried) {
          ds.autoRetried = true;
          this.later(ds, AUTO_RETRY_MS, () => { ds.attempt = null; });
        } else {
          this.reissueFailed(d, ds);
        }
      } else if (status === 'rate_limited') {
        if (ds.reissueRate < REISSUE_RATE_RETRIES_MAX) {
          ds.reissueRate += 1;
          const wait = Number(outcome.retryAfterMs);
          this.later(ds, Number.isFinite(wait) && wait > 0 ? wait : AUTO_RETRY_MS, () => { ds.attempt = null; });
        } else {
          this.reissueFailed(d, ds);
        }
      } else if (status === 'rejected'
        && (outcome.errorCode === ERROR_STALE_PANEL_EPOCH || outcome.errorCode === ERROR_UNKNOWN_PANEL)) {
        ds.attempt = null;
        ds.waitShell = true;
      } else {
        this.reissueFailed(d, ds);
      }
    }
    this.evaluate();
  }

  /// §2.6 rule 7: a live Read handle whose collection item changed to
  /// writable asks once for Write; the Read handle shows the note meanwhile.
  upgrade(d) {
    if (!this.ready || !this.host.connected()) return;
    const entry = this.entry(d);
    const ds = this.state(d);
    if (!entry || entry.transport !== 'live' || entry.access !== 'read' || ds.inflight) return;
    if (entry.upgradeHandle !== null) return;
    const w = this.writable(d);
    if (w.value !== true) return;
    const blocked = entry.upgradeBlocked;
    if (blocked && blocked.handle === entry.handle && blocked.token === w.token) return;
    // The upgrade is an `Open` like any other: Core's per-connection limit.
    if (this.store.client.pendingOpens() >= OPENS_IN_FLIGHT_MAX) return;
    this.sendOpen(d, 'write', true);
  }

  // ---- the editor's view ----

  /// Entries of this panel other than the shown one that hold a version set
  /// aside, oldest change first (§2.5: listed also when not shown).
  shelvedHidden() {
    if (!this.store || this.closed) return [];
    return [...this.store.entries.values()]
      .filter((e) => e.docMode && e.panel === this && !this.shown.has(e.docId) && e.hasShelved())
      .sort((a, b) => (a.pendingSince ?? 0) - (b.pendingSince ?? 0));
  }

  publishView() {
    for (const editor of this.editors) this.publishEditor(editor);
  }

  publishEditor(editor) {
    const d = editor.docId();
    if (this.shown.get(d) !== editor) {
      editor.onView({ phase: 'empty', entry: null, doc: null, shelf: this.shelf });
      return;
    }
    const entry = this.entry(d);
    if (entry && entry.panel === this && !entry.shown) this.store.show(entry, this);
    const ds = this.state(d);
    let phase;
    if (entry && entry.transport === 'live') phase = 'live';
    else if (entry && entry.transport === 'opening') phase = 'loading';
    else if (ds.local === 'unavailable') phase = 'unavailable';
    else if (ds.local === 'busy') phase = 'busy';
    else if (ds.local === 'retry') phase = 'retry';
    else if (this.writable(d).value !== null) phase = entry ? 'updating' : 'loading';
    else if (ds.reissuePhase === 'gone') phase = 'unavailable';
    else if (ds.reissuePhase === 'retry') phase = 'retry';
    else phase = entry ? 'updating' : 'loading';
    // Keep the loading view mounted between Opened and Hello. A reconnect
    // with an existing document keeps showing its local changes.
    const waiting = phase === 'loading' && entry && !entry.ready && !entry.holdsPending();
    editor.onView({ phase, entry: waiting ? null : entry, doc: d, shelf: this.shelf });
  }
}
