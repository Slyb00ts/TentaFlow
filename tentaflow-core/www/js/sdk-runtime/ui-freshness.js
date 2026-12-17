// =============================================================================
// File: sdk-runtime/ui-freshness.js
// Purpose: Ordering and freshness gate for addon UI messages (NOTATKI_PLAN
// §4.1). Tracks the continuous per-connection msg_id of UiChannelEnvelope and
// asks for a resync on a gap, and drops messages whose basis is older than the
// latest intent that touched the slot or state path they write.
// Example:
//   const gate = new UiFreshness({ resync: () => reopenPanel() });
//   gate.recordIntent(42n, { slots: ['editor'], paths: [titlePath] });
//   gate.recordLocalTouch({ slots: ['share'] }, [42n]);
//   if (!gate.checkSequence(env.msgId)) return;
//   if (!gate.admitSlot(payload.slotId, env.basisSeq)) return;
//   const ops = gate.filterOps(payload.ops, env.basisSeq);
// =============================================================================
//
// Intent: the transport correlation id of a request the browser sent (one
// page-wide monotonic counter). Basis: the intent a message is based on - an
// action's own intent for its messages, the last completed intent of the
// connection for ticks and background work.
//
// What counts as a touch (the rule `lastTouch`):
//   - sending an action touches the slot that holds the control that fired it
//     and every state path the action wrote optimistically (bound edits, the
//     `Both` handler's local part). Those are the places the user just changed
//     or asked to change; an answer computed before the action must not paint
//     over them. Slots and paths the action may change on the server are not
//     guessed: the action's own messages raise them when they arrive.
//   - every admitted message raises the touch of what it wrote to its basis,
//     so a later message computed on an older basis (a tick that started
//     before the action finished) cannot undo it.
// A message is stale when its basis is lower than the touch of its slot, or -
// per state path - lower than a touch on the same path, an ancestor or a
// descendant (all three overlap the same bytes of state). A message without a
// basis predates stamping and is admitted unchanged.
//
// Local touches (the rule `recordLocalTouch`). A local action
// (sdk-runtime/local-actions.js) never leaves the browser, so it takes no
// intent number: Core never sees one, and a number it never completed would
// make every later background message (basis = the last intent Core
// completed) look older forever. A local touch is instead ordered by arrival:
// it remembers the actions still waiting for their ack when it happened and
// the highest of their intents. Until every one of them is acknowledged - the
// ordered outbox delivers an action's messages before its ack - a message
// with a basis at or below that watermark may have been computed before the
// touch and is dropped; after that the touch is forgotten. With no action in
// flight nothing computed earlier can still be on its way, so nothing is
// recorded.
//   - ShowModal / HideModal / ToggleSlot touch only the slot's VISIBILITY:
//     a late SlotShow does not reopen a dialog the user closed. SlotContent
//     is never held back by a local touch - the answer of an earlier save
//     still lands in the slot.
//   - SetState / DeleteState / Toggle / Increment under `__draft` /
//     `__optimistic` touch their path. `__ui` writes record nothing: the
//     server never writes `__ui`.
//
// StatePatch is filtered op by op, but the revision chain still advances: the
// host assigns revisions per connection, so skipping a revision would turn the
// next patch into a revision mismatch. A StateSnapshot is merged: entries under
// a fresher touch are replaced by the store's current server value there.
// Commands are executed without this gate (NOTATKI_PLAN §4.1, deviation N1):
// they arrive in lane order before any later call's messages and Core drops
// every message of a superseded call, so a stale Command cannot overtake.

import { pathKey, isPrefixOf } from './state-store.js';

// Distinct state paths remembered at once. Beyond this the oldest touch is
// folded into a floor that applies to every state path: dropping a very old message
// is safer than painting it over a newer one.
const MAX_PATH_TOUCHES = 4096;

/// Normalizes a sequence number (u64 from the wire: Number up to 2^53-1,
/// BigInt beyond; the correlation counter yields BigInt) to BigInt. `null`
/// and `undefined` mean "no stamp".
export function toSeq(value) {
  if (value == null) return null;
  if (typeof value === 'bigint') return value;
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return BigInt(value);
  throw new TypeError(`ui-freshness: sequence must be a non-negative integer, got ${typeof value}`);
}

export class UiFreshness {
  constructor({ resync } = {}) {
    if (typeof resync !== 'function') {
      throw new TypeError('UiFreshness: resync must be a function');
    }
    this._resync = resync;
    this._expectedMsgId = null;
    this._slotTouches = new Map();
    // Map<pathKey, { path, seq }>; never holds a path whose ancestor has an
    // equal or newer touch (that ancestor already decides every overlap).
    this._pathTouches = new Map();
    this._floor = null;
    // Local touches (see the file header): slotId -> LocalTouch and a list of
    // { path, ...LocalTouch }, where LocalTouch = { watermark, waiting } and
    // `waiting` is the Set of unacknowledged intents the touch outlives.
    this._localSlots = new Map();
    this._localPaths = [];
    // Highest panel epoch seen on this connection. Core counts epochs per
    // process from 1, so a restarted Core legitimately goes below what an
    // earlier connection gave; only within one connection must they rise.
    this._epochFloor = null;
  }

  /// A copy whose touches start as these and change alone: a Batch is
  /// checked against it, so a Batch that is skipped or refused leaves the
  /// gate as it was. The applied Batch writes its touches as it applies; one
  /// that rolls back resyncs, and the new shell starts every touch over.
  fork() {
    const copy = new UiFreshness({ resync: this._resync });
    copy._expectedMsgId = this._expectedMsgId;
    copy._slotTouches = new Map(this._slotTouches);
    copy._pathTouches = new Map(this._pathTouches);
    copy._floor = this._floor;
    copy._localSlots = new Map(this._localSlots);
    copy._localPaths = [...this._localPaths];
    copy._epochFloor = this._epochFloor;
    return copy;
  }

  /// A new connection starts its msg_id sequence and its epoch bound over.
  beginConnection() {
    this._expectedMsgId = null;
    this._epochFloor = null;
  }

  /// Whether a PanelShell's epoch is above every epoch of the panel seen on
  /// this connection (which open it answers is decided by its intent). Core
  /// registers one shell per epoch, so an equal epoch is never admitted.
  admitsShellEpoch(epoch) {
    const e = toSeq(epoch);
    if (e === null || e === 0n) return false;
    return this._epochFloor === null || e > this._epochFloor;
  }

  /// Records an epoch of the panel seen on this connection.
  noteEpoch(epoch) {
    const e = toSeq(epoch);
    if (e !== null && (this._epochFloor === null || e > this._epochFloor)) this._epochFloor = e;
  }

  /// Forgets every touch: a new PanelShell starts a new panel epoch whose
  /// state and slots owe nothing to the previous one.
  reset() {
    this._slotTouches.clear();
    this._pathTouches.clear();
    this._floor = null;
    this._localSlots.clear();
    this._localPaths = [];
  }

  /// Checks the continuous msg_id of the connection. The first message seen
  /// after `beginConnection` sets the sequence (the gate may start listening
  /// mid-connection). A gap calls `resync` and returns false; a repeated or
  /// older id is a duplicate and also returns false.
  checkSequence(msgId) {
    const id = toSeq(msgId);
    if (id == null) return true;
    if (this._expectedMsgId == null || id === this._expectedMsgId) {
      this._expectedMsgId = id + 1n;
      return true;
    }
    if (id < this._expectedMsgId) return false;
    this._expectedMsgId = id + 1n;
    this._resync();
    return false;
  }

  /// Records an outgoing intent as the last touch of the slots and paths it
  /// is known to affect (see the file header).
  recordIntent(intent, { slots = [], paths = [] } = {}) {
    const seq = toSeq(intent);
    if (seq == null) return;
    for (const slotId of slots) this._raiseSlot(slotId, seq);
    for (const path of paths) this._raisePath(path, seq);
  }

  /// Records a local action's touch of `slots` (their visibility) and
  /// `paths`, ordered after the actions in `inFlight` (intents still waiting
  /// for their ack; see the file header).
  recordLocalTouch({ slots = [], paths = [] } = {}, inFlight = []) {
    const waiting = new Set();
    for (const intent of inFlight) {
      const seq = toSeq(intent);
      if (seq != null) waiting.add(seq);
    }
    let watermark = null;
    for (const seq of waiting) if (watermark == null || seq > watermark) watermark = seq;
    for (const slotId of slots) {
      if (watermark == null) this._localSlots.delete(slotId);
      else this._localSlots.set(slotId, { watermark, waiting: new Set(waiting) });
    }
    for (const path of paths) {
      // The new touch outlives every intent an older one under it waits for.
      this._localPaths = this._localPaths.filter((t) => !isPrefixOf(path, t.path));
      if (watermark != null) this._localPaths.push({ path, watermark, waiting: new Set(waiting) });
    }
  }

  /// The action `intent` is over (acknowledged, failed or abandoned): no
  /// more of its messages can arrive, so local touches stop waiting for it.
  intentSettled(intent) {
    const seq = toSeq(intent);
    if (seq == null) return;
    for (const [slotId, t] of this._localSlots) {
      t.waiting.delete(seq);
      if (t.waiting.size === 0) this._localSlots.delete(slotId);
    }
    this._localPaths = this._localPaths.filter((t) => {
      t.waiting.delete(seq);
      return t.waiting.size > 0;
    });
  }

  /// SlotShow / SlotHide: `admitSlot`, and not older than a local action
  /// that showed or hid the slot.
  admitSlotVisibility(slotId, basis) {
    const seq = toSeq(basis);
    const local = seq == null ? null : this._localSlots.get(slotId);
    if (local && seq <= local.watermark) return false;
    return this.admitSlot(slotId, basis);
  }

  /// SlotContent / SlotShow / SlotHide / SlotClear: true when the message may
  /// be applied (and then counts as the slot's latest touch).
  admitSlot(slotId, basis) {
    const seq = toSeq(basis);
    if (seq == null || slotId == null) return true;
    const last = this._slotTouches.get(slotId);
    if (last != null && seq < last) return false;
    this._raiseSlot(slotId, seq);
    return true;
  }

  /// State overlay entries ({ path, value }) that are not stale; the kept
  /// ones become the latest touch of their paths.
  filterEntries(entries, basis) {
    return this._filterByPath(entries, basis);
  }

  /// StatePatch ops ({ path, op }) that are not stale.
  filterOps(ops, basis) {
    return this._filterByPath(ops, basis);
  }

  /// StateSnapshot entries with every part under a fresher touch replaced by
  /// `serverValueAt(path)` (the store's own server value; undefined = absent),
  /// so the snapshot's other paths still apply. Afterwards the snapshot is the
  /// latest touch of the whole state at its basis.
  mergeSnapshot(entries, basis, serverValueAt) {
    const seq = toSeq(basis);
    if (seq == null) return entries;
    const fresher = [
      ...[...this._pathTouches.values()].filter((t) => t.seq > seq),
      ...this._localPaths.filter((t) => seq <= t.watermark),
    ];
    let merged = entries;
    if (fresher.length > 0) {
      merged = entries.filter((e) => !fresher.some((t) => isPrefixOf(t.path, e.path)));
      for (const t of fresher) {
        const value = serverValueAt(t.path);
        if (value === undefined) continue;
        if (t.path.length > 0) {
          merged.push({ path: t.path, value });
        } else if (value && typeof value === 'object') {
          // A whole-state touch cannot be one entry (an entry needs a path):
          // its top-level keys carry the same state.
          for (const key of Object.keys(value)) {
            merged.push({ path: [{ kind: 'key', value: key }], value: value[key] });
          }
        }
      }
    }
    this._raisePath([], seq);
    return merged;
  }

  _filterByPath(items, basis) {
    const seq = toSeq(basis);
    if (seq == null || !Array.isArray(items)) return items;
    const kept = items.filter((item) => !this._pathIsStale(item.path, seq));
    for (const item of kept) this._raisePath(item.path, seq);
    return kept;
  }

  _pathIsStale(path, seq) {
    if (this._floor != null && seq < this._floor) return true;
    for (const t of this._pathTouches.values()) {
      if (t.seq > seq && (isPrefixOf(t.path, path) || isPrefixOf(path, t.path))) return true;
    }
    for (const t of this._localPaths) {
      if (seq <= t.watermark && (isPrefixOf(t.path, path) || isPrefixOf(path, t.path))) return true;
    }
    return false;
  }

  _raiseSlot(slotId, seq) {
    const last = this._slotTouches.get(slotId);
    if (last == null || seq > last) this._slotTouches.set(slotId, seq);
  }

  _raisePath(path, seq) {
    for (const t of this._pathTouches.values()) {
      if (t.seq >= seq && isPrefixOf(t.path, path)) return;
    }
    for (const [key, t] of this._pathTouches) {
      if (t.seq <= seq && isPrefixOf(path, t.path)) this._pathTouches.delete(key);
    }
    this._pathTouches.set(pathKey(path), { path, seq });
    if (this._pathTouches.size > MAX_PATH_TOUCHES) this._foldOldest();
  }

  _foldOldest() {
    let oldestKey = null;
    let oldest = null;
    for (const [key, t] of this._pathTouches) {
      if (oldest == null || t.seq < oldest.seq) {
        oldest = t;
        oldestKey = key;
      }
    }
    this._pathTouches.delete(oldestKey);
    if (this._floor == null || oldest.seq > this._floor) this._floor = oldest.seq;
  }
}
