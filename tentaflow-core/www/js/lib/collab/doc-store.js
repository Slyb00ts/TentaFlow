// =============================================================================
// File: lib/collab/doc-store.js
// Purpose: Collab documents of this tab, outside the component tree and only
//          in its memory. An entry holds the Y.Doc of one note, its presence
//          and the local updates Core has not confirmed (`Saved`). It speaks
//          the room protocol over the page's CollabClient: after `Hello` it
//          takes Core's client id (a new one whenever the copy was built
//          anew: Reset, NoteFull, another generation), sends `Join` (with `prior_client_id` /
//          `prior_client_ids` when reconnects left updates of earlier ids
//          unsaved) and resends the unsaved updates; `Resync` repeats the same. Opening a note sends
//          nothing but the Join: remote state is applied with a remote origin.
//          Task frames of the tab (attachment grants, images, the markdown
//          source) go through `request`, which pairs Core's answer with the
//          request by handle and a matcher. Source-mode text not yet
//          confirmed by Core (`sourceDraft`) lives here too, not in the view:
//          switching notes or closing the editor keeps it until Core took it
//          or the user discarded it, and both keep the handle and guard the
//          page like unsaved updates. A draft is written against the source
//          hash it was read with; a refused one keeps that hash, and only the
//          user's explicit restore moves it to a fresh one. Editing a note
//          (`editable`) needs a Write handle Core has not closed, not a live
//          connection: offline edits wait in `pending` and go on the rejoin.
//          A rejoin that comes back `Read` while edits wait cannot send them:
//          the entry sets that doc aside (`syncRefused`, for the user to copy
//          or discard) and shows Core's document read-only. A change of the
//          signed-in user drops every entry (`endSession`); a lost connection
//          keeps them. A bulk batch of remote updates (the sync of a large
//          note, one large write of Core) is applied as one Yjs transaction
//          once its last piece came: the editor never sees half of it, so it
//          never "repairs" a quote whose paragraph is still on its way. An
//          update the room refuses because the note is full sets the tab's
//          version aside (`syncRefused`, reason `note_full`) and starts over
//          from Core's document. `full` / `unindexed` mirror `DocState`.
//          `Reset` (the store refused a change the room had applied) drops
//          the Y.Doc, which may hold that change, and the next Hello builds a
//          new one; unsaved edits of the tab are set aside (`syncRefused`,
//          reason `reset`), never merged. A reset is heard before anything
//          else of its handle and nothing is sent until that Hello. Every
//          Hello names the room's rebuild generation (`epoch`), and a
//          document of another generation is dropped the same way, so a tab
//          that missed the `Reset` (offline, its outbox overflowed) never
//          merges the refused change back. After a process crash only, a
//          fresh full snapshot can prove this tab's queued edits are the
//          only missing changes and allow them to be resent. Joins and updates carry the
//          generation, and Core takes neither from an older one; updates
//          and source text carry the generation they were read from, and
//          one of another generation is dropped. `Closed`
//          reaches the entry also before its first Hello (Core refused the
//          handle's access); edits set aside stay for the user to copy or
//          discard after the handle closed.
//          Documents the browser opens itself (`RichEditor.doc_id`, §2.5)
//          keep only the shown document and those with unsaved changes: no
//          retention. Each such entry is keyed (user, addon, document),
//          belongs to one panel (`doc-panel.js`) or, after that panel
//          closed, to none until the next shell of the same addon takes it
//          over, and has three separate dimensions - visibility (`shown`),
//          transport (live / opening / none) and saving (clean / pending) -
//          plus at most one version set aside (`syncRefused`, a refused
//          source draft). Unsaved bytes are counted at every change: past
//          `PENDING_EDIT_MAX_BYTES` or `PENDING_HIDDEN_MAX` hidden entries
//          editing pauses until both fall below the resume marks.
// Example: const store = await docStore();
//          const entry = store.acquire(addonId, noteId, handle);
//          entry.subscribe((e) => render(e.status, e.ready));
//          const src = await entry.request({ kind: 'get_source' }, (f) => f.kind === 'source');
//          store.release(entry);
// =============================================================================

import { collabClient } from './collab-client.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { PresenceBridge } from './presence.js';
import { RICHDOC_SCHEMA_VERSION } from '/js/generated/richdoc-schema.js';
import { applySource } from './doc-tasks.js';
import { plainTextOf } from '/js/lib/editor/schema.js';

/// Origin of everything Core sent; updates with it are never sent back.
const REMOTE_ORIGIN = Symbol('collab-remote');

// An entry nobody shows is closed after this delay; a re-render of the same
// editor within it keeps the handle.
const RELEASE_DELAY_MS = 2000;
// Unsent local updates are merged beyond this count (offline typing).
const PENDING_MERGE_AT = 512;
// Earlier client ids a `Join` names beside `prior_client_id`
// (`COLLAB_PRIOR_CLIENTS_MAX`).
const PRIOR_CLIENTS_MAX = 2;
// Rejoins after a sync this tab could not take (a lost `Part` message), in a
// row with no update arriving: at this count the same sync would only be lost
// again, so the handle is given up instead of joining forever.
const LOST_REJOINS_MAX = 3;
// Backpressure (§2.5): unsaved bytes (Yjs updates, source drafts, versions
// set aside) or hidden entries with unsaved changes at which new edits
// pause, and the marks both must fall below before editing resumes.
export const PENDING_EDIT_MAX_BYTES = 16 * 1024 * 1024;
export const PENDING_HIDDEN_MAX = 16;
export const PENDING_RESUME_BYTES = 12 * 1024 * 1024;
export const PENDING_RESUME_HIDDEN = 12;

export class DocEntry {
  constructor(store, key, addonId, docId) {
    this.store = store;
    this.Y = store.Y;
    this.key = key;
    this.addonId = addonId;
    this.docId = docId;
    this.ydoc = new store.Y.Doc();
    this.handle = null;
    this.claimedHandle = null;
    this.releaseClaim = null;
    this.joined = false;
    this.everJoined = false;
    this.access = null;
    this.clientId = null;
    this.closedReason = null;
    // A `Reset` came: only the next Hello rebuilds the document.
    this.awaitingHello = false;
    // The room's rebuild generation the document was built from (Hello);
    // null before the first Hello.
    this.epoch = null;
    this.lostRejoins = 0;
    this.pending = [];
    // Client ids whose updates sit in `pending`, oldest first: each must be
    // accepted again on a rejoin, also after several drops before `Saved`.
    this.unsavedClients = [];
    this.seq = 0;
    // The document holds all of Core's state: the Hello carried it whole, or
    // the answer to a Join (`sync`) came after a Hello that did not. Never
    // set by any other update, which may come before that answer.
    this.ready = false;
    this.presence = null;
    this.refs = 0;
    this.releaseTimer = null;
    // An addon-bound entry (`doc_path`) was released: it leaves once saved.
    // Doc-mode entries follow `shown` instead (`leaveIfSaved`).
    this.leaveWhenSaved = false;
    // Source-mode text this tab wrote and Core has not confirmed:
    // `{text, base, state: 'editing' | 'saving' | 'refused', outcome}`.
    this.sourceDraft = null;
    // The tab's own Y.Doc with edits Core refused to take (the user lost
    // write access while they waited): kept for the user to copy until they
    // discard it. The entry itself shows Core's document.
    this.syncRefused = null;
    this.refusedReason = null;
    // Title of the version set aside, taken when it was set aside: the
    // current document may hold another one, or none (§2.5).
    this.shelvedTitleText = null;
    // Views holding text not yet handed to the entry (the source editor's
    // debounce): pulled before any decision about the draft (`pullDrafts`).
    this.draftSources = new Set();
    this.pulling = false;
    // The note is at its size limit / its text is not in the addon's index
    // (`DocState`).
    this.full = false;
    this.unindexed = false;
    // Number of the note's newest version (`Versions.head`), asked for on
    // every join and pushed by Core when a version is added; null until known.
    this.versionHead = null;
    // The versions themselves, newest first (`VersionEntry`); Core lists
    // them only to a `Write` handle, a `Read` one sees the head alone.
    this.versions = [];
    // The unfinished bulk batch of remote updates and of source text:
    // `{ id, parts, left }`, applied or joined once the piece with `left: 0`
    // came; the first piece has `left: total - 1` and every next one counts
    // `left` down by one. The id of a batch dropped for a lost piece stays
    // until its last piece, so the rest of it is not taken for a new batch.
    this.incoming = null;
    this.sourceParts = null;
    this.incomingDropped = null;
    this.sourcePartsDropped = null;
    this.destroyed = false;
    this.listeners = new Set();
    // Requests of this tab waiting for Core's answer (attachment grants,
    // images, the markdown source); see `request`.
    this.waiting = new Set();
    this.taskSeq = 0;
    this.status = 'connecting';
    // Documents the browser opens itself (`doc_id`): only these follow the
    // visibility, the panel and the no-retention rules below.
    this.docMode = false;
    this.shown = false;
    // The panel controller the entry belongs to; null while no panel holds
    // it (its panel closed with unsaved changes).
    this.panel = null;
    // When the oldest unsaved change still waiting was made (recovery order).
    this.pendingSince = null;
    // Unsaved bytes of this entry: Yjs updates, the source draft, the
    // version set aside.
    this.yBytes = 0;
    this.shelvedBytes = 0;
    this.bytes = 0;
    // `Open(d, Write)` came back `Read` (§2.6 rule 7): `{handle, token}`.
    this.upgradeBlocked = null;
    // The Write handle an upgrade opened, claimed beside the live Read one
    // until its Hello (`{handle, token, release}`); null otherwise.
    this.upgrading = null;
    this.session = {
      onFrame: (frame) => this.onFrame(frame),
      onConnectionLost: () => this.connectionLost(),
    };
    this.onYUpdate = (update, origin) => this.localUpdate(update, origin);
    // Yjs re-encodes each transaction for 'update' observers, including a
    // whole snapshot from Core. Subscribe on the first local transaction,
    // before it changes the document, so its very first edit is sent too.
    this.onFirstLocal = (transaction, doc) => {
      if (transaction.origin === REMOTE_ORIGIN) return;
      doc.off('beforeTransaction', this.onFirstLocal);
      doc.on('update', this.onYUpdate);
    };
    this.ydoc.on('beforeTransaction', this.onFirstLocal);
  }

  subscribe(fn) {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  notify() {
    const next = this.computeStatus();
    this.status = next;
    this.account();
    for (const fn of [...this.listeners]) fn(this);
    this.store.entryChanged(this);
  }

  /// Brings this entry's share of the store's unsaved-bytes counter up to
  /// date; called after every change of what it holds.
  account() {
    const draft = this.sourceDraft ? draftBytes(this.sourceDraft) : 0;
    const next = this.destroyed ? 0 : this.yBytes + draft + this.shelvedBytes;
    if (next === this.bytes) return;
    this.store.pendingBytes += next - this.bytes;
    this.bytes = next;
  }

  computeStatus() {
    // Edits set aside stay offered (copy, discard) after the handle closed;
    // editing stays off through `closedReason`.
    if (this.syncRefused) return 'sync_refused';
    if (this.closedReason === 'outdated') return 'outdated';
    // Core could not read the store, also after its retries: the note may
    // well exist, so the editor offers to open it again instead of a dead end.
    if (this.closedReason === 'unavailable' || this.closedReason === 'remote_storage') return 'unavailable';
    if (this.closedReason) return 'closed';
    if (!this.joined) return this.everJoined ? 'offline' : 'connecting';
    if (this.pending.length || this.sourceDraft?.state === 'saving') return 'saving';
    return this.sourceDraft ? 'unsaved' : 'saved';
  }

  /// Updates can be sent now: a joined Write handle on a document that
  /// holds all of Core's state.
  get writable() {
    return this.joined && this.ready && this.access === 'write' && !this.syncRefused;
  }

  /// The user may edit: a Write handle Core has not closed, once the
  /// document holds all of Core's state (a rebuild of a note too large for
  /// one Hello comes in pieces after it). Edits made while the connection
  /// is down wait in `pending`.
  get editable() {
    if (this.docMode && (this.handle === null || this.store.editPaused)) return false;
    return this.ready && this.access === 'write' && !this.closedReason && !this.syncRefused;
  }

  /// Unsaved changes that keep the handle: Yjs updates or a source draft
  /// being edited or saved.
  holdsPending() {
    return this.pending.length > 0 || this.sourceDraft?.state === 'editing' || this.sourceDraft?.state === 'saving';
  }

  /// A version set aside for the user's decision.
  hasShelved() {
    return this.syncRefused !== null || this.sourceDraft?.state === 'refused';
  }

  /// The Write handle an upgrade is waiting for, or null.
  get upgradeHandle() {
    return this.upgrading ? this.upgrading.handle : null;
  }

  /// An upgrade to Write (§2.6 rule 7) got `handle`: it is claimed beside
  /// the live Read handle, which keeps showing the note until the new
  /// handle's Hello switches the entry over.
  attachUpgrade(handle, token) {
    this.dropUpgrade(null);
    const upgrading = { handle, token, release: null };
    this.upgrading = upgrading;
    const release = this.store.client.claim(handle, this.session);
    // Buffered frames are heard inside `claim`: the Hello may already have
    // moved the entry over to this handle.
    if (this.upgrading === upgrading) upgrading.release = release;
    else if (this.claimedHandle === handle) this.releaseClaim = release;
    else release();
  }

  /// Gives the waiting upgrade handle up (no Hello in time, closed before
  /// it, the entry let its handle go); `expected` null drops any. The same
  /// token does not ask again.
  dropUpgrade(expected, block = true) {
    const up = this.upgrading;
    if (!up || (expected !== null && up.handle !== expected)) return;
    this.upgrading = null;
    up.release?.();
    this.store.client.leave(up.handle);
    if (block && this.handle !== null) this.upgradeBlocked = { handle: this.handle, token: up.token };
  }

  /// A frame of the waiting upgrade handle: its Hello moves the entry to it
  /// (the Read handle is left then); a Closed ends the upgrade.
  upgradeFrame(frame) {
    const up = this.upgrading;
    if (frame.kind === 'closed') {
      this.upgrading = null;
      up.release?.();
      if (this.handle !== null) this.upgradeBlocked = { handle: this.handle, token: up.token };
      return;
    }
    if (frame.kind !== 'hello') return;
    this.upgrading = null;
    this.detachHandle(true);
    this.claimedHandle = up.handle;
    this.releaseClaim = up.release;
    this.hello(frame);
  }

  /// Transport of the current document on this connection.
  get transport() {
    if (this.handle !== null) return 'live';
    if (this.claimedHandle !== null) return 'opening';
    return 'none';
  }

  /// No handle may write the unsaved changes any more (revoked, gone,
  /// unavailable, no panel can open the note): they become the version set
  /// aside (§2.5), the Yjs part and the source draft together, and the
  /// current document goes with everything read through it. Nothing set
  /// aside syncs by itself.
  setAside(reason) {
    this.pullDrafts();
    if (this.pending.length) this.refuseSync(reason);
    else if (this.sourceDraft && (this.sourceDraft.state === 'editing' || this.sourceDraft.state === 'saving')) {
      this.refuseDraft(reason);
    }
    this.dropCurrent();
    this.notify();
  }

  /// `fn()` hands a view's text not yet given to the entry over (calls
  /// `editSourceDraft`); returns the unregister.
  addDraftSource(fn) {
    this.draftSources.add(fn);
    return () => this.draftSources.delete(fn);
  }

  /// Takes the newest text of every view before a decision about the draft
  /// (hide, panel close, a closed or downgraded handle, a save): the last
  /// keystrokes are never left behind a debounce.
  pullDrafts() {
    if (this.pulling || this.destroyed) return;
    this.pulling = true;
    try {
      for (const fn of [...this.draftSources]) fn();
    } finally {
      this.pulling = false;
    }
  }

  /// The source draft can no longer be written: it becomes the version set
  /// aside (with the note's title at this moment).
  refuseDraft(outcome) {
    if (this.shelvedTitleText === null) this.shelvedTitleText = this.ydoc.getText('title').toString();
    this.sourceDraft.state = 'refused';
    this.sourceDraft.outcome = outcome;
  }

  /// Title of the version set aside (the copy and the list show it).
  shelvedTitle() {
    if (this.syncRefused) return this.syncRefused.getText('title').toString();
    return this.shelvedTitleText ?? this.ydoc.getText('title').toString();
  }

  /// Only the version set aside stays (§2.5): the handle goes, and the
  /// current document with everything read through it, so nothing of it
  /// can be shown while the note is opened again or refused.
  dropCurrent() {
    this.detachHandle(true);
    if (this.pending.length === 0) this.replaceDoc();
    this.epoch = null;
    this.versionHead = null;
    this.versions = [];
    this.full = false;
    this.unindexed = false;
  }

  /// Binds the entry to a handle the addon opened. A new handle replaces the
  /// previous one (reconnect, or the addon reopened the note).
  attach(handle) {
    if (this.claimedHandle === handle) return;
    this.detachHandle(true);
    this.claimedHandle = handle;
    const release = this.store.client.claim(handle, this.session);
    // Buffered frames are heard inside `claim`, and the entry may have left
    // the handle meanwhile (a hidden document with nothing left to save).
    if (this.claimedHandle === handle) this.releaseClaim = release;
    else release();
  }

  detachHandle(leave) {
    this.dropUpgrade(null, false);
    if (this.releaseClaim) this.releaseClaim();
    // A handle claimed before its Hello is left by its own number.
    const old = this.handle ?? this.claimedHandle;
    this.releaseClaim = null;
    this.claimedHandle = null;
    this.handle = null;
    this.joined = false;
    // Left through the client: a Hello or update still buffered or on its
    // way for the handle is discarded with it, never shown later.
    if (leave && old !== null) this.store.client.leave(old);
    if (this.presence) this.presence.clearRemote();
    this.failWaiting('closed');
  }

  onFrame(frame) {
    if (this.upgrading && frame.handle === this.upgrading.handle) {
      this.upgradeFrame(frame);
      return;
    }
    if (frame.kind === 'hello') {
      this.hello(frame);
      return;
    }
    // Core may close a handle before greeting it (its access was not
    // confirmed): the claimed handle hears it too, so the editor leaves
    // `connecting` and shows the refusal.
    if (frame.kind === 'closed' && frame.handle === this.claimedHandle && frame.handle !== this.handle) {
      this.closed(frame);
      return;
    }
    if (frame.handle !== this.handle) return;
    // A reset goes before the lost-piece repair: the half batch belongs to
    // the dropped document, and nothing is joined or sent before the Hello.
    if (frame.kind === 'reset') {
      this.reset();
      return;
    }
    // After a reset only the next Hello (or Closed) means anything.
    if (this.awaitingHello && frame.kind !== 'closed') return;
    // Content read from another generation of the room than this copy (a
    // sync cut off the room lock before a rebuild, a source read before it)
    // never reaches the rebuilt document or a request made on it.
    if ((frame.kind === 'remote_update' || frame.kind === 'source') && frame.epoch !== this.epoch) return;
    // Pieces of one batch come in a row; anything else between them means
    // the rest was lost, and the half that came is not applied.
    if (this.incoming && !(frame.kind === 'remote_update' && frame.batch === this.incoming.id)) {
      this.incoming = null;
      if (frame.kind !== 'resync') this.rejoinAfterLoss();
    }
    if (this.sourceParts && !(frame.kind === 'source' && frame.batch === this.sourceParts.id)) {
      this.sourceParts = null;
    }
    switch (frame.kind) {
      case 'remote_update':
        this.remoteUpdate(frame);
        break;
      case 'source':
        this.sourcePiece(frame);
        break;
      case 'refused':
        if (frame.error === 'note_full') this.noteFull();
        break;
      case 'doc_state':
        this.full = frame.full;
        this.unindexed = frame.unindexed;
        this.notify();
        break;
      case 'saved':
        this.saved(frame.uptoSeq);
        break;
      case 'versions':
        this.versionHead = frame.head;
        this.versions = frame.entries ?? [];
        this.notify();
        this.answer(frame);
        break;
      case 'peer_presence':
        if (this.presence) this.presence.peer(frame);
        break;
      case 'presence_gone':
        if (this.presence) this.presence.gone(frame.clientIds);
        break;
      case 'resync':
        if (frame.lost) {
          this.rejoinAfterLoss();
          break;
        }
        this.join();
        this.answer(frame);
        break;
      case 'closed':
        this.closed(frame);
        break;
      default:
        this.answer(frame);
        break;
    }
  }

  /// `expired`: Core released the room (it is shutting down). The document
  /// stays editable; edits wait in `pending` for the handle the addon opens
  /// after the reconnect, as after a lost connection.
  closed(frame) {
    this.pullDrafts();
    const before = this.handle !== null;
    // The document follows its panel: an expired or revoked handle is opened
    // again by it (§2.4, §2.5), so neither is a dead end here.
    const recoverable = frame.reason === 'expired' || (this.docMode && frame.reason === 'revoked');
    if (!recoverable) this.closedReason = frame.reason;
    this.awaitingHello = false;
    this.detachHandle(false);
    this.upgradeBlocked = null;
    // The access the document was read with is gone: nothing of it may
    // stay on screen while the panel asks again (or is refused).
    if (this.docMode && frame.reason === 'revoked') this.setAside('revoked');
    this.notify();
    if (this.panel) this.panel.handleClosed(this, frame.reason, before);
  }

  /// The store refused part of what the room had applied, and this tab's
  /// document may hold it (Yjs cannot take a deletion back, so merging the
  /// rebuilt state into it would keep the refused change). The document is
  /// dropped and the next Hello builds a new one. The tab's own unsaved
  /// edits are never merged into it: they are set aside for the user to
  /// copy or discard, as on any other refusal.
  reset() {
    if (this.pending.length) {
      this.refuseSync('reset');
    } else {
      this.replaceDoc();
    }
    this.sourceParts = null;
    this.joined = false;
    this.awaitingHello = true;
    this.failWaiting('closed');
    this.notify();
  }

  /// Frames of this handle were lost: join again, unless the same loss
  /// keeps coming back (the sync would only be lost again), in which case
  /// the handle is given up.
  rejoinAfterLoss() {
    if (++this.lostRejoins >= LOST_REJOINS_MAX) {
      this.closedReason = 'too_large';
      this.detachHandle(true);
      this.notify();
      return;
    }
    this.join();
    this.answer({ kind: 'resync', handle: this.handle });
  }

  /// A remote update, or one piece of a batch: the batch is applied in one
  /// transaction when its last piece came. A whole update or batch ends a
  /// run of losses; a piece alone does not (the rest may be lost again).
  /// The whole answer to a Join (`sync`) makes the document ready.
  remoteUpdate(frame) {
    if (frame.batch === undefined || frame.batch === null) {
      this.lostRejoins = 0;
      this.Y.applyUpdate(this.ydoc, frame.data, REMOTE_ORIGIN);
    } else {
      const parts = collectPiece(this, 'incoming', frame, frame.data);
      if (parts === undefined) {
        this.rejoinAfterLoss();
        return;
      }
      if (parts === null) return;
      this.lostRejoins = 0;
      this.Y.transact(this.ydoc, () => {
        for (const data of parts) this.Y.applyUpdate(this.ydoc, data, REMOTE_ORIGIN);
      }, REMOTE_ORIGIN);
    }
    if (frame.sync) this.synced();
  }

  /// The source of the note, whole or in pieces joined before the request
  /// that asked for it hears it. A batch with a piece missing, or whose
  /// text does not have the hash Core sent, answers `resync` (read again).
  sourcePiece(frame) {
    if (frame.batch === undefined || frame.batch === null) {
      this.answer(frame);
      return;
    }
    const parts = collectPiece(this, 'sourceParts', frame, frame.text);
    if (parts === undefined) {
      this.answer({ kind: 'resync', handle: frame.handle });
      return;
    }
    if (parts === null) return;
    const text = parts.join('');
    sha256Of(text).then((digest) => {
      // A new generation greeted while the hash was computed: the text is
      // of the document the tab dropped, so the task sees a resync.
      if (frame.epoch !== this.epoch || frame.handle !== this.handle) {
        this.answer({ kind: 'resync', handle: frame.handle });
        return;
      }
      const reply = sameBytes(digest, frame.sha256)
        ? { kind: 'source', handle: frame.handle, text, sha256: frame.sha256 }
        : { kind: 'resync', handle: frame.handle };
      if (reply.kind === 'resync') console.warn('[collab] source batch does not match its hash');
      this.answer(reply);
    }, () => this.answer({ kind: 'resync', handle: frame.handle }));
  }

  /// The room refused an update: the note is at its size limit. Core drops
  /// the handle's updates until it joins again, so the tab's version is set
  /// aside and the entry starts over from Core's document. Core answers the
  /// Join with a Hello carrying a new client id: the new copy gets back the
  /// structs of the old id, and going on under it would repeat (client,
  /// clock) pairs Core already holds. Nothing else is taken until then.
  noteFull() {
    this.full = true;
    this.refuseSync('note_full');
    this.join();
    this.awaitingHello = true;
    this.notify();
  }

  answer(frame) {
    for (const w of [...this.waiting]) {
      if (w.match(frame)) w.settle(frame, null);
    }
  }

  failWaiting(reason) {
    for (const w of [...this.waiting]) w.settle(null, reason);
  }

  /// Sends a task frame of this tab (`frame` without `handle`) and resolves
  /// with the first frame of the same handle `match` accepts. Core answers a
  /// task it cannot run now with `resync`, which `match` may accept too.
  /// Rejects with `Error(code)`: `offline` (not joined), `timeout`, `closed`,
  /// `connection_lost`, `failed` (the frame could not be encoded).
  request(frame, match, timeoutMs = 60_000) {
    if (!this.joined || this.handle === null) return Promise.reject(new Error('offline'));
    const handle = this.handle;
    return new Promise((resolve, reject) => {
      const w = {
        match: (f) => f.handle === handle && match(f),
        settle: (reply, error) => {
          clearTimeout(w.timer);
          this.waiting.delete(w);
          if (error) reject(new Error(error));
          else resolve(reply);
        },
        timer: setTimeout(() => w.settle(null, 'timeout'), timeoutMs),
      };
      this.waiting.add(w);
      let sent = false;
      try {
        sent = this.store.client.send({ ...frame, handle });
      } catch (e) {
        console.warn('[collab] frame refused by the encoder:', e?.message ?? e);
        w.settle(null, 'failed');
        return;
      }
      if (!sent) w.settle(null, 'offline');
    });
  }

  /// Sequence number of a task whose answer carries it back (`FetchImage`).
  nextTaskSeq() {
    this.taskSeq += 1;
    return this.taskSeq;
  }

  hello(frame) {
    // A Hello buffered for a handle this entry no longer holds (it closed
    // first) greets nothing.
    if (frame.handle !== this.claimedHandle) return;
    if (frame.docId !== this.docId) {
      console.warn('[collab] handle greeted for another document; leaving it');
      this.detachHandle(true);
      this.closedReason = 'invalid';
      this.notify();
      return;
    }
    // A document of another rebuild generation may hold what the store
    // refused. Never merge its state into the room, even after a lost Reset.
    let recovered = null;
    if (this.epoch !== null && frame.epoch !== this.epoch) {
      if (this.pending.length) recovered = this.recoverAfterCrash(frame);
      if (this.pending.length && !recovered) this.refuseSync('reset');
      else this.replaceDoc(recovered);
    }
    this.epoch = frame.epoch;
    this.pullDrafts();
    // Unsaved updates typed under earlier ids need them accepted again.
    let prior = this.pending.length ? this.unsavedClients.filter((id) => id !== frame.clientId) : [];
    if (this.pending.length && frame.access === 'read') {
      this.refuseSync('read');
      prior = [];
    } else if (prior.length > 1 + PRIOR_CLIENTS_MAX) {
      // More earlier ids than one Join may name: Core would refuse the
      // merged updates on every rejoin, so they are set aside instead.
      this.refuseSync('reconnects');
      prior = [];
    }
    // Source text cannot be written back through a Read handle.
    if (frame.access === 'read' && this.sourceDraft?.state === 'editing') this.refuseDraft('read_only');
    if (frame.state && !recovered) this.Y.applyUpdate(this.ydoc, frame.state, REMOTE_ORIGIN);
    // Every Hello decides readiness again, before the Join and any resend:
    // a state too large for the Hello comes as the Join's answer.
    this.ready = Boolean(frame.state);
    this.handle = frame.handle;
    this.awaitingHello = false;
    this.access = frame.access;
    this.clientId = frame.clientId;
    this.closedReason = null;
    this.lostRejoins = 0;
    // Core issues the id, a new one whenever the tab builds its copy anew;
    // inserts under any other id are refused. Set after the state: Yjs
    // draws a random id when an update brings structs of the current one.
    this.ydoc.clientID = frame.clientId;
    this.ensurePresence();
    this.join(prior);
    // A hidden document is opened only to save: when this handle cannot
    // write what it held (it came back `Read` and set it aside), it goes,
    // since a version set aside never pins a handle.
    if (this.docMode && !this.shown) this.leaveIfSaved();
    if (this.panel && !this.destroyed) this.panel.helloReceived(this);
  }

  /// The high half of the epoch counts unclean restarts, the low half
  /// explicit document rebuilds. Only the former admits a proof of replay.
  recoverAfterCrash(frame) {
    if (!frame.state || frame.access !== 'write' || this.awaitingHello
        || !Number.isSafeInteger(frame.epoch) || !Number.isSafeInteger(this.epoch)
        || frame.epoch <= this.epoch || (frame.epoch >>> 0) !== (this.epoch >>> 0)) return null;
    const candidate = new this.Y.Doc();
    let verified = false;
    try {
      this.Y.applyUpdate(candidate, frame.state, REMOTE_ORIGIN);
      for (const { data } of this.pending) this.Y.applyUpdate(candidate, data, REMOTE_ORIGIN);
      // An edit may depend on another participant's uncommitted insertion.
      if (candidate.store.pendingStructs || candidate.store.pendingDs) return null;
      // A vector alone misses deletions. The old copy must add *nothing*
      // to the full state rebuilt from the authority and this tab only.
      const rebuilt = this.Y.encodeStateAsUpdate(candidate);
      this.Y.applyUpdate(candidate, this.Y.encodeStateAsUpdate(this.ydoc), REMOTE_ORIGIN);
      verified = sameBytes(rebuilt, this.Y.encodeStateAsUpdate(candidate));
      return verified ? candidate : null;
    } finally {
      if (!verified) candidate.destroy();
    }
  }

  /// The presence of this tab on the current doc, under Core's client id.
  ensurePresence() {
    if (this.presence) {
      this.presence.rekey(this.clientId);
      return;
    }
    this.presence = new PresenceBridge({
      Y: this.Y,
      awarenessLib: this.store.awarenessLib,
      ydoc: this.ydoc,
      send: (anchor, head, clock) => this.sendPresence(anchor, head, clock),
    });
  }

  /// Sync step 1 (state vector), then the unsaved local updates. Used after
  /// Hello and on Resync; the room ignores updates it already holds.
  join(prior = []) {
    if (this.handle === null) return;
    const frame = {
      kind: 'join',
      handle: this.handle,
      stateVector: this.Y.encodeStateVector(this.ydoc),
      schema: RICHDOC_SCHEMA_VERSION,
      epoch: this.epoch ?? 0,
    };
    if (prior.length) {
      frame.priorClientId = prior[prior.length - 1];
      if (prior.length > 1) frame.priorClientIds = prior.slice(0, -1);
    }
    if (!this.store.client.send(frame)) return;
    this.joined = true;
    this.everJoined = true;
    // Nobody waits for the answer: it only sets the versions, like a push,
    // so it takes seq 0 (Core echoes it) and no task seq.
    this.store.client.send({ kind: 'list_versions', handle: this.handle, seq: 0 });
    if (this.writable) this.resend();
    if (this.presence) this.presence.announce();
    this.notify();
    this.trySaveDraft();
  }

  resend() {
    if (!this.pending.length) return;
    this.compact();
    const last = this.pending[this.pending.length - 1];
    this.store.client.send({ kind: 'update', handle: this.handle, seq: last.seq, data: last.data, epoch: this.epoch });
  }

  compact() {
    if (this.pending.length < 2) return;
    const seq = this.pending[this.pending.length - 1].seq;
    const data = this.Y.mergeUpdates(this.pending.map((p) => p.data));
    this.pending = [{ seq, data }];
    this.yBytes = data.length;
    this.account();
    this.store.entryChanged(this);
  }

  localUpdate(update, origin) {
    if (origin === REMOTE_ORIGIN) return;
    // A read handle never writes; whatever the view did stays local.
    if (this.access === 'read') return;
    this.seq += 1;
    this.pending.push({ seq: this.seq, data: update });
    this.yBytes += update.length;
    if (this.pendingSince === null) this.pendingSince = this.store.now();
    if (this.clientId !== null && !this.unsavedClients.includes(this.clientId)) {
      this.unsavedClients.push(this.clientId);
    }
    if (this.writable) {
      this.store.client.send({ kind: 'update', handle: this.handle, seq: this.seq, data: update, epoch: this.epoch });
    } else if (this.pending.length > PENDING_MERGE_AT) {
      this.compact();
    }
    if (this.pending.length === 1) this.notify();
    else {
      this.account();
      this.store.entryChanged(this);
    }
  }

  saved(uptoSeq) {
    const before = this.pending.length;
    this.pending = this.pending.filter((p) => p.seq > uptoSeq);
    this.yBytes = sumBytes(this.pending);
    if (!this.pending.length) {
      this.unsavedClients = [];
      this.pendingSince = this.sourceDraft ? this.pendingSince : null;
    }
    if (this.pending.length !== before) this.notify();
    this.trySaveDraft();
    this.leaveIfSaved();
  }

  /// Updates or source text Core has not confirmed.
  holdsUnsaved() {
    return this.pending.length > 0 || this.sourceDraft !== null || this.syncRefused !== null;
  }

  /// Edits of this tab Core will not take (`reason`: the handle came back
  /// `Read`, or more reconnects than one Join can vouch for): the doc
  /// holding them is set aside for the user (copy or discard) and the entry
  /// starts over from Core's document. Editing stays off until the user
  /// decided, so a second refusal cannot replace the first version.
  refuseSync(reason) {
    // The source draft is part of the same version (§2.5): it is set aside
    // with the Yjs part, never written on its own later.
    this.pullDrafts();
    if (this.sourceDraft && (this.sourceDraft.state === 'editing' || this.sourceDraft.state === 'saving')) {
      this.refuseDraft(reason);
    }
    this.ydoc.off('beforeTransaction', this.onFirstLocal);
    this.ydoc.off('update', this.onYUpdate);
    if (this.syncRefused) {
      this.ydoc.destroy();
    } else {
      this.syncRefused = this.ydoc;
      this.refusedReason = reason;
      this.shelvedTitleText = this.ydoc.getText('title').toString();
      // Counted once, when set aside: it never changes afterwards.
      this.shelvedBytes = this.Y.encodeStateAsUpdate(this.syncRefused).length;
    }
    this.startDoc();
  }

  /// Drops the old copy before binding the document of a new generation.
  replaceDoc(recovered = null) {
    this.ydoc.off('beforeTransaction', this.onFirstLocal);
    this.ydoc.off('update', this.onYUpdate);
    this.ydoc.destroy();
    this.startDoc(recovered);
  }

  /// The new copy writes nothing until a Hello gives it Core's client id.
  startDoc(recovered = null) {
    this.ydoc = recovered ?? new this.Y.Doc();
    this.ydoc.on('beforeTransaction', this.onFirstLocal);
    this.incoming = null;
    if (!recovered) {
      this.pending = [];
      this.yBytes = 0;
      if (!this.sourceDraft) this.pendingSince = null;
      this.unsavedClients = [];
    }
    this.ready = false;
    if (this.presence) this.presence.destroy();
    this.presence = null;
  }

  /// The user gave the version set aside up: its Yjs part and its source
  /// text go together (§2.5).
  discardShelved() {
    if (!this.hasShelved()) return;
    if (this.syncRefused) this.syncRefused.destroy();
    this.syncRefused = null;
    this.refusedReason = null;
    this.shelvedBytes = 0;
    if (this.sourceDraft?.state === 'refused') {
      this.sourceDraft = null;
      if (!this.pending.length) this.pendingSince = null;
    }
    this.shelvedTitleText = null;
    this.notify();
    this.leaveIfSaved();
    this.store.settle(this);
  }

  /// The version set aside as text to copy: its own title, its document
  /// and its source text.
  shelvedText() {
    const parts = [this.shelvedTitle()];
    if (this.syncRefused) parts.push(plainTextOf(this.Y, this.syncRefused));
    if (this.sourceDraft?.state === 'refused') parts.push(this.sourceDraft.text);
    return parts.map((p) => p.trim()).filter(Boolean).join('\n\n');
  }

  /// A hidden entry whose changes Core confirmed gives its handle up: with
  /// nothing set aside it goes, otherwise only the version set aside stays.
  leaveIfSaved() {
    // A document the browser opened itself leaves whenever it is hidden
    // (§2.5), whoever holds it now; an addon-bound one when it was released.
    const leave = this.docMode ? !this.shown : this.leaveWhenSaved;
    if (!leave || this.holdsPending()) return;
    // An entry an addon handle bound (`doc_path`) keeps that handle while a
    // version is set aside: the addon, not the browser, opens it again.
    if (!this.docMode && this.hasShelved()) return;
    if (!this.hasShelved()) {
      this.store.drop(this);
      return;
    }
    this.leaveWhenSaved = false;
    this.dropCurrent();
    this.notify();
  }

  /// Records the source-mode text read against `base`; text equal to the
  /// source read (`original`) is no draft. A draft being saved is not
  /// touched (the source editor is read-only meanwhile); text of a refused
  /// one stays set aside with it, and only `restoreSourceDraft` reopens it.
  editSourceDraft(text, base, original) {
    const draft = this.sourceDraft;
    if (draft && draft.state === 'saving') return;
    if (draft && draft.state === 'refused') {
      // Typed before the refusal and handed over after it: it belongs to
      // the version set aside, never to a draft that would save itself. A
      // text read from another base is a new session of source mode, which
      // the set-aside version does not follow.
      if (sameBytes(draft.base, base) && draft.text !== text) {
        draft.text = text;
        this.account();
        this.store.entryChanged(this);
      }
      return;
    }
    if (!draft && this.syncRefused && text !== original) {
      // The edits were set aside already: this text joins them.
      this.sourceDraft = { text, base, state: 'editing', outcome: null, wantSave: false };
      this.refuseDraft(this.refusedReason);
      this.notify();
      return;
    }
    if (text === original) {
      if (draft === null) return;
      this.sourceDraft = null;
      this.notify();
      return;
    }
    if (draft === null) {
      this.sourceDraft = { text, base, state: 'editing', outcome: null, wantSave: false };
      if (this.pendingSince === null) this.pendingSince = this.store.now();
      this.notify();
      return;
    }
    // The same draft goes on: a pull must not drop what was decided about
    // it (the user asked to save it, `wantSave`).
    draft.text = text;
    draft.base = base;
    // Typing changes only the text: the counter follows it here, since
    // `notify` runs only when the draft appears or goes.
    this.account();
    this.store.entryChanged(this);
  }

  /// The user chose to restore refused source text: it is edited again
  /// against the source read now (`base`, `original`), so its next save
  /// replaces what the note holds now.
  restoreSourceDraft(base, original) {
    const draft = this.sourceDraft;
    if (!draft || draft.state !== 'refused') return;
    this.sourceDraft = draft.text === original
      ? null
      : { text: draft.text, base, state: 'editing', outcome: null, wantSave: false };
    if (!this.hasShelved()) this.shelvedTitleText = null;
    this.notify();
    this.leaveIfSaved();
  }

  /// Writes the source draft back. Only a confirmed write drops it; any
  /// other outcome keeps it as `refused` with the outcome, for the user to
  /// restore or discard.
  ///
  /// The write starts once every Yjs update sent before it is `Saved` and
  /// the handle is joined for writing (§2.5); until then the draft stays
  /// `editing`. The store, not the view, runs it: after each `Saved` and
  /// each rejoin, also when no editor shows the note any more.
  saveSourceDraft() {
    const draft = this.sourceDraft;
    if (!draft || draft.state !== 'editing') return;
    draft.wantSave = true;
    this.trySaveDraft();
  }

  trySaveDraft() {
    if (!this.sourceDraft || this.sourceDraft.state !== 'editing') return;
    this.pullDrafts();
    const draft = this.sourceDraft;
    if (!draft || draft.state !== 'editing') return;
    // A hidden document is kept only to be saved: leaving the note was the
    // user's commitment to its draft (§2.5), whatever showed it then.
    if (!draft.wantSave && !(this.docMode && !this.shown)) return;
    if (this.pending.length || !this.writable) return;
    draft.state = 'saving';
    this.notify();
    applySource(this, draft.text, draft.base).then((outcome) => {
      if (this.sourceDraft !== draft || this.destroyed) return;
      if (outcome === 'written') {
        this.sourceDraft = null;
        if (!this.pending.length) this.pendingSince = null;
      } else if (draft.state !== 'saving') {
        // Set aside while the write was out (revoked, gone, read-only): it
        // waits for the user, a late outcome never sends it again.
        return;
      } else if (outcome === 'unsent' && this.docMode) {
        // The handle went before the write left: the rejoin writes it.
        draft.state = 'editing';
      } else {
        this.refuseDraft(outcome);
      }
      this.notify();
      this.leaveIfSaved();
      this.store.settle(this);
    });
  }

  /// The user gave the unsaved source text up.
  discardSourceDraft() {
    if (!this.sourceDraft || this.sourceDraft.state === 'saving') return;
    this.sourceDraft = null;
    if (!this.pending.length) this.pendingSince = null;
    if (!this.hasShelved()) this.shelvedTitleText = null;
    this.notify();
    this.leaveIfSaved();
    this.store.settle(this);
  }

  /// Sends a Flush (Mod+S): Core writes the author's batch now.
  flush() {
    if (this.joined) this.store.client.send({ kind: 'flush', handle: this.handle });
  }

  sendPresence(anchor, head, clock) {
    if (!this.joined) return;
    const frame = { kind: 'presence', handle: this.handle, clock };
    if (anchor && head) {
      frame.anchor = anchor;
      frame.head = head;
    }
    this.store.client.send(frame);
  }

  /// Core's answer to a Join came whole: the document holds all of Core's
  /// state. Edits kept meanwhile leave now.
  synced() {
    if (this.ready) return;
    this.ready = true;
    if (this.writable) this.resend();
    this.notify();
    this.trySaveDraft();
  }

  connectionLost() {
    this.releaseClaim = null;
    this.claimedHandle = null;
    this.handle = null;
    this.joined = false;
    this.upgradeBlocked = null;
    this.upgrading = null;
    // The rest of a batch never comes on another connection.
    this.incoming = null;
    this.sourceParts = null;
    this.incomingDropped = null;
    this.sourcePartsDropped = null;
    if (this.presence) this.presence.clearRemote();
    // No frame and no shell follows until the connection is back: without
    // this the note would turn read-only and not say why (§2.5).
    if (this.panel) this.panel.publishView();
    this.notify();
    this.failWaiting('connection_lost');
  }

  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    this.detachHandle(true);
    if (this.releaseTimer !== null) clearTimeout(this.releaseTimer);
    if (this.presence) this.presence.destroy();
    this.listeners.clear();
    this.pending = [];
    this.unsavedClients = [];
    this.sourceDraft = null;
    this.ydoc.destroy();
    if (this.syncRefused) this.syncRefused.destroy();
    this.syncRefused = null;
    this.yBytes = 0;
    this.shelvedBytes = 0;
    this.account();
  }

  /// The note title as the document holds it (the logout dialog's list).
  title() {
    const current = this.ydoc.getText('title').toString();
    return current || (this.hasShelved() ? this.shelvedTitle() : '');
  }
}

/// UTF-8 size of a source draft's text (what the wire carries), cached per
/// text: the counter runs on every keystroke.
function draftBytes(draft) {
  if (draft.bytesOf !== draft.text) {
    draft.bytes = utf8Length(draft.text);
    draft.bytesOf = draft.text;
  }
  return draft.bytes;
}

function utf8Length(text) {
  let n = 0;
  for (let i = 0; i < text.length; i += 1) {
    const c = text.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xD800 && c < 0xDC00 && i + 1 < text.length
      && text.charCodeAt(i + 1) >= 0xDC00 && text.charCodeAt(i + 1) < 0xE000) {
      n += 4;
      i += 1;
    } else n += 3;
  }
  return n;
}

function sumBytes(pending) {
  let n = 0;
  for (const p of pending) n += p.data.length;
  return n;
}

/// Adds one piece of a batch to `entry[slot]` (`{ id, parts, left }`).
/// Returns the parts once the last piece came, `null` while more must come
/// (or for the rest of a batch already dropped) and `undefined` when the
/// piece does not continue the batch, or does not start one (a piece was
/// lost): the batch is dropped whole, its remaining pieces with it.
function collectPiece(entry, slot, frame, data) {
  const dropped = `${slot}Dropped`;
  const { left, total } = frame;
  if (entry[dropped] !== null && entry[dropped] === frame.batch) {
    if (!(Number.isInteger(left) && left > 0)) entry[dropped] = null;
    return null;
  }
  entry[dropped] = null;
  let batch = entry[slot];
  const lost = !Number.isInteger(left) || left < 0
    || (batch
      ? batch.id !== frame.batch || left !== batch.left - 1
      : !Number.isInteger(total) || left !== total - 1);
  if (lost) {
    entry[slot] = null;
    if (Number.isInteger(left) && left > 0) entry[dropped] = frame.batch;
    return undefined;
  }
  if (!batch) {
    batch = { id: frame.batch, parts: [], left };
    entry[slot] = batch;
  }
  batch.parts.push(data);
  batch.left = left;
  if (left > 0) return null;
  entry[slot] = null;
  return batch.parts;
}

async function sha256Of(text) {
  const digest = await globalThis.crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return new Uint8Array(digest);
}

function sameBytes(a, b) {
  if (!b || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export class DocStore {
  /**
   * @param {object} o
   * @param {import('./collab-client.js').CollabClient} o.client
   * @param {object} o.Y - yjs module
   * @param {object} o.awarenessLib - y-protocols/awareness module
   * @param {EventTarget|null} [o.window] - receives the beforeunload guard; the store then answers other tabs too
   * @param {() => string} [o.user] - the signed-in user (keys the entries)
   * @param {() => number} [o.now]
   */
  constructor({ client, Y, awarenessLib, window: win = null, user = () => ApiBinary.jwtSubject(), now = () => Date.now() }) {
    this.client = client;
    this.Y = Y;
    this.awarenessLib = awarenessLib;
    this.user = user;
    this.now = now;
    this.entries = new Map();
    // Unsaved bytes over all entries (`DocEntry.account`), and whether new
    // edits are paused by it (with hysteresis).
    this.pendingBytes = 0;
    this.editPaused = false;
    // key -> Set(fn(entry | null)): who shows an entry another view opened.
    this.watchers = new Map();
    // Called when an entry settled (saved, released): handle-limit waits.
    this.settleListeners = new Set();
    if (win) {
      win.addEventListener('beforeunload', (event) => {
        if (!this.hasUnsaved()) return;
        event.preventDefault();
        event.returnValue = '';
      });
      answerOtherTabs(this);
    }
  }

  /// Asked before the page goes: the editors' newest text counts, also
  /// what their debounce has not handed over yet.
  hasUnsaved() {
    this.pullDrafts();
    for (const entry of this.entries.values()) if (entry.holdsUnsaved()) return true;
    return false;
  }

  /// Every view hands its text not yet given to its entry over.
  pullDrafts() {
    for (const entry of [...this.entries.values()]) entry.pullDrafts();
  }

  key(addonId, docId) {
    return `${this.user()}\u0000${addonId}\u0000${docId}`;
  }

  /// The entry of `docId` in `addonId`, bound to `handle`.
  acquire(addonId, docId, handle) {
    const key = this.key(addonId, docId);
    let entry = this.entries.get(key);
    if (!entry) {
      entry = new DocEntry(this, key, addonId, docId);
      this.entries.set(key, entry);
      this.announce(key, entry);
    }
    entry.refs += 1;
    entry.leaveWhenSaved = false;
    if (entry.releaseTimer !== null) {
      clearTimeout(entry.releaseTimer);
      entry.releaseTimer = null;
    }
    entry.attach(handle);
    return entry;
  }

  /// The editor stopped showing `entry`. Unless it is shown again shortly,
  /// the handle is left once Core confirmed every local update and the
  /// source draft; unsaved updates of a tab that is offline, and a refused
  /// source draft, stay until the page goes or the user discards the draft.
  release(entry) {
    if (entry.destroyed) return;
    entry.refs = Math.max(0, entry.refs - 1);
    if (entry.refs > 0 || entry.releaseTimer !== null) return;
    entry.releaseTimer = setTimeout(() => {
      entry.releaseTimer = null;
      if (entry.refs > 0) return;
      if (!entry.holdsUnsaved()) {
        this.drop(entry);
        return;
      }
      entry.leaveWhenSaved = true;
      if (entry.pending.length) entry.flush();
      entry.leaveIfSaved();
    }, RELEASE_DELAY_MS);
  }

  // ---- documents the browser opens itself (`doc_id`, §2.5) ----

  /// The entry of `docId` the editor and the history share, or null.
  resolve(addonId, docId) {
    return this.entries.get(this.key(addonId, docId)) ?? null;
  }

  /// The entry of `docId`, created (empty, without a handle) when absent.
  entryFor(addonId, docId) {
    const key = this.key(addonId, docId);
    let entry = this.entries.get(key);
    if (!entry) {
      entry = new DocEntry(this, key, addonId, docId);
      entry.docMode = true;
      this.entries.set(key, entry);
      this.announce(key, entry);
    }
    return entry;
  }

  /// `fn(entry | null)` now and whenever the entry of `docId` appears or
  /// goes; returns the unsubscribe.
  watch(addonId, docId, fn) {
    const key = this.key(addonId, docId);
    let set = this.watchers.get(key);
    if (!set) {
      set = new Set();
      this.watchers.set(key, set);
    }
    set.add(fn);
    fn(this.entries.get(key) ?? null);
    return () => {
      set.delete(fn);
      if (set.size === 0 && this.watchers.get(key) === set) this.watchers.delete(key);
    };
  }

  announce(key, entry) {
    const set = this.watchers.get(key);
    if (set) for (const fn of [...set]) fn(entry);
  }

  /// The editor shows `entry` (in the panel `panel`).
  show(entry, panel) {
    entry.shown = true;
    entry.panel = panel;
    entry.notify();
  }

  /// The editor stopped showing `entry`, in the same frame (§2.5): its
  /// local cursor goes; clean with nothing set aside it is left and
  /// destroyed, with unsaved changes it keeps its handle until `Saved` (the
  /// source draft is written by the store meanwhile), with only a version
  /// set aside it keeps that version without a handle.
  hide(entry) {
    if (entry.destroyed || !entry.shown) return;
    // The view's newest text first: what decides below is the whole draft.
    entry.pullDrafts();
    entry.shown = false;
    entry.presence?.awareness.setLocalStateField('cursor', null);
    if (entry.holdsPending()) {
      if (entry.pending.length) entry.flush();
      entry.trySaveDraft();
      entry.notify();
      return;
    }
    if (!entry.hasShelved()) {
      this.drop(entry);
      return;
    }
    entry.dropCurrent();
    entry.notify();
  }

  /// The panel `panel` closed (§2.5 "Zamknięcie panelu"): its entries with
  /// unsaved changes stay in this page as entries of no panel, without a
  /// handle and sending nothing, until the next shell of the same addon
  /// takes them over; a version set aside stays too; the rest goes.
  panelClosed(panel) {
    for (const entry of [...this.entries.values()]) {
      if (entry.panel !== panel) continue;
      entry.pullDrafts();
      entry.shown = false;
      if (!entry.holdsPending() && !entry.hasShelved()) {
        this.drop(entry);
        continue;
      }
      entry.panel = null;
      if (entry.holdsPending()) entry.detachHandle(true);
      else entry.dropCurrent();
      entry.notify();
    }
  }

  /// Entries of `addonId` that no panel holds, for the next shell of that
  /// addon in this session.
  unowned(addonId) {
    const prefix = this.key(addonId, '');
    return [...this.entries.values()].filter((e) => e.docMode && e.panel === null && e.key.startsWith(prefix));
  }

  /// Entries with unsaved changes or a version set aside (logout dialog).
  unsavedEntries() {
    this.pullDrafts();
    return [...this.entries.values()].filter((e) => e.holdsUnsaved());
  }

  /// Resolves once no entry holds changes it can still save (every Yjs
  /// update `Saved`, every source draft `Written`), or after `timeoutMs`;
  /// true when everything got saved. Waiting entries are flushed first.
  waitSaved(timeoutMs) {
    this.pullDrafts();
    const live = () => [...this.entries.values()].filter((e) => e.holdsPending() && e.transport === 'live');
    for (const entry of live()) {
      if (entry.pending.length) entry.flush();
      if (entry.sourceDraft?.state === 'editing') entry.saveSourceDraft();
    }
    return new Promise((resolve) => {
      let timer = null;
      const check = () => {
        if (live().length > 0) return;
        clearTimeout(timer);
        this.settleListeners.delete(check);
        resolve(!this.entries.size || [...this.entries.values()].every((e) => !e.holdsPending()));
      };
      timer = setTimeout(() => {
        this.settleListeners.delete(check);
        resolve(false);
      }, timeoutMs);
      this.settleListeners.add(check);
      check();
    });
  }

  /// An entry's unsaved state changed: listeners waiting for a save or a
  /// released handle look again.
  settle(_entry) {
    for (const fn of [...this.settleListeners]) fn();
  }

  /// Hidden entries with unsaved changes.
  hiddenPending() {
    let n = 0;
    for (const e of this.entries.values()) if (e.docMode && !e.shown && e.holdsPending()) n += 1;
    return n;
  }

  /// An entry changed what it holds: the pause follows the counters, and
  /// every shown editor hears when it flips.
  entryChanged(_entry) {
    const hidden = this.hiddenPending();
    const pause = this.editPaused
      ? !(this.pendingBytes < PENDING_RESUME_BYTES && hidden < PENDING_RESUME_HIDDEN)
      : this.pendingBytes >= PENDING_EDIT_MAX_BYTES || hidden >= PENDING_HIDDEN_MAX;
    this.settle(_entry);
    if (pause === this.editPaused) return;
    this.editPaused = pause;
    for (const e of [...this.entries.values()]) {
      if (!e.shown) continue;
      for (const fn of [...e.listeners]) fn(e);
    }
  }

  drop(entry) {
    if (this.entries.get(entry.key) === entry) {
      this.entries.delete(entry.key);
      entry.destroy();
      this.announce(entry.key, null);
    } else {
      entry.destroy();
    }
    this.entryChanged(entry);
  }

  /// The signed-in user changed (logout, another login, a rejected token):
  /// nothing of the previous user may stay in the tab - documents, unsaved
  /// updates, source drafts and versions set aside go. A lost connection is
  /// not this.
  endSession() {
    for (const entry of [...this.entries.values()]) this.drop(entry);
  }
}

let _vendor = null;
let _store = null;

ApiBinary.onSessionChange(() => {
  if (_store) _store.endSession();
});

/// The page's document store if it was started (no vendor load), else null.
export function docStoreIfStarted() {
  return _store;
}

/// The editor vendor bundle (ProseMirror, Yjs, y-prosemirror, awareness).
export function loadEditorVendor() {
  if (!_vendor) _vendor = import('/js/vendor/editor/editor-vendor.js');
  return _vendor;
}

/// The page's document store (after the addon app started the collab client).
export async function docStore() {
  if (_store) return _store;
  const vendor = await loadEditorVendor();
  if (_store) return _store;
  const client = collabClient();
  if (!client) throw new Error('collab client not started');
  _store = new DocStore({ client, Y: vendor.Y, awarenessLib: vendor.awareness, window: globalThis.window ?? null });
  return _store;
}

// A logout ends the session of every tab, so the one it is asked in has to
// know of notes unsaved in the others. The tabs tell each other a number and
// nothing of the notes themselves.
const TABS_CHANNEL = 'tentaflow-unsaved-notes';
const TABS_ANSWER_MS = 250;
const THIS_TAB = Math.random();

function answerOtherTabs(store) {
  const channel = new BroadcastChannel(TABS_CHANNEL);
  channel.onmessage = ({ data }) => {
    // The question of this tab reaches its own store too, which it reads itself.
    if (data.ask === undefined || data.ask === THIS_TAB) return;
    channel.postMessage({ answer: data.ask, unsaved: store.unsavedEntries().length });
  };
  // An open channel must not keep a Node process (tests) alive; browsers have no `unref`.
  channel.unref?.();
}

/// How many notes the other tabs hold unsaved. A tab the browser has frozen
/// does not answer and is not counted.
export function unsavedElsewhere() {
  const channel = new BroadcastChannel(TABS_CHANNEL);
  let unsaved = 0;
  channel.onmessage = ({ data }) => {
    if (data.answer === THIS_TAB) unsaved += data.unsaved;
  };
  channel.postMessage({ ask: THIS_TAB });
  return new Promise((resolve) => {
    setTimeout(() => {
      channel.close();
      resolve(unsaved);
    }, TABS_ANSWER_MS);
  });
}
