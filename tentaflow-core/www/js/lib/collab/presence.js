// =============================================================================
// File: lib/collab/presence.js
// Purpose: Bridge between collab room presence frames and the y-protocols
//          `Awareness` object that `yCursorPlugin` reads. There is no Yjs
//          network provider: remote participants are written straight into
//          `awareness.states` / `awareness.meta` and announced with a `change`
//          event of origin `remote`; the local cursor is read from the local
//          awareness state and sent as binary relative positions.
// Example: const p = new PresenceBridge({ Y, awarenessLib, ydoc, send });
//          p.peer(frame); p.gone([id]); p.clearRemote(); p.destroy();
// =============================================================================

// Core sends a tone number; y-prosemirror accepts only `#rrggbb` colours.
// The person palette of the Notatki design (N08): light enough to read as
// text and a tint on the dark surfaces. No grey, which would read as
// "nobody" next to the coloured authors, and no red, which a comparison
// uses for removed text.
const PRESENCE_COLORS = [
  '#38bdf8', '#34d399', '#fbbf24', '#f472b6',
  '#a78bfa', '#a3e635', '#2dd4bf', '#fb923c',
];

/// Colour of a person's tone: the same in their caret and in the history.
export function presenceColor(tone) {
  return PRESENCE_COLORS[(Number(tone) || 0) % PRESENCE_COLORS.length];
}

// Coalesces cursor moves; the awareness refresh every 15 s also goes out
// through the same path, which keeps the presence alive in Core (30 s TTL).
const SEND_INTERVAL_MS = 50;

export class PresenceBridge {
  /**
   * @param {object} o
   * @param {object} o.Y - yjs module
   * @param {object} o.awarenessLib - y-protocols/awareness module
   * @param {object} o.ydoc - Y.Doc whose clientID is already Core's id
   * @param {(anchor: Uint8Array|null, head: Uint8Array|null, clock: number) => void} o.send
   */
  constructor({ Y, awarenessLib, ydoc, send }) {
    this.Y = Y;
    this.lib = awarenessLib;
    this.send = send;
    this.clock = 0;
    this.timer = null;
    this.awareness = new awarenessLib.Awareness(ydoc);
    this.onUpdate = (_changes, origin) => {
      if (origin === 'local') this.schedule();
    };
    this.awareness.on('update', this.onUpdate);
  }

  /// Moves the local state to the client id Core issued for a new handle, so
  /// the cursor plugin never mistakes the old local state for a remote one.
  rekey(clientId) {
    const aw = this.awareness;
    if (aw.clientID === clientId) return;
    const local = aw.getLocalState();
    aw.states.delete(aw.clientID);
    aw.meta.delete(aw.clientID);
    aw.clientID = clientId;
    if (local !== null) aw.setLocalState(local);
  }

  /// A `peer_presence` frame: one remote participant.
  peer(frame) {
    const aw = this.awareness;
    const id = frame.clientId;
    if (id === aw.clientID) return;
    const known = aw.states.has(id);
    let cursor = null;
    if (frame.anchor && frame.head) {
      try {
        cursor = {
          anchor: this.Y.decodeRelativePosition(frame.anchor),
          head: this.Y.decodeRelativePosition(frame.head),
        };
      } catch {
        cursor = null;
      }
    }
    const color = presenceColor(frame.tone);
    aw.states.set(id, { user: { name: frame.name, color, colorLight: `${color}33` }, cursor });
    // Awareness drops remote states whose lastUpdated is older than 30 s, so
    // every frame refreshes it.
    aw.meta.set(id, { clock: frame.clock, lastUpdated: Date.now() });
    const changes = known
      ? { added: [], updated: [id], removed: [] }
      : { added: [id], updated: [], removed: [] };
    aw.emit('change', [changes, 'remote']);
    aw.emit('update', [changes, 'remote']);
  }

  /// A `presence_gone` frame.
  gone(clientIds) {
    const present = clientIds.filter((id) => id !== this.awareness.clientID && this.awareness.states.has(id));
    if (present.length) this.lib.removeAwarenessStates(this.awareness, present, 'remote');
  }

  /// Drops every remote participant (the handle is gone).
  clearRemote() {
    const ids = [...this.awareness.states.keys()].filter((id) => id !== this.awareness.clientID);
    if (ids.length) this.lib.removeAwarenessStates(this.awareness, ids, 'remote');
  }

  /// Sends the local cursor now (after a Join, the room knows nothing yet).
  announce() {
    this.schedule(0);
  }

  schedule(delay = SEND_INTERVAL_MS) {
    if (this.timer !== null) return;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.flush();
    }, delay);
  }

  flush() {
    const state = this.awareness.getLocalState();
    const cursor = state && state.cursor;
    let anchor = null;
    let head = null;
    if (cursor && cursor.anchor && cursor.head) {
      const { Y } = this;
      anchor = Y.encodeRelativePosition(Y.createRelativePositionFromJSON(cursor.anchor));
      head = Y.encodeRelativePosition(Y.createRelativePositionFromJSON(cursor.head));
    }
    this.clock = (this.clock + 1) >>> 0;
    this.send(anchor, head, this.clock);
  }

  destroy() {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.awareness.off('update', this.onUpdate);
    // Awareness keeps a setInterval until destroyed.
    this.awareness.destroy();
  }
}
