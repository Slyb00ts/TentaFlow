// =============================================================================
// File: modules/addon-app.js
// Purpose: SDK-runtime-based addon panel host. Sends PanelOpen/PanelClose and
// actions via binary WS, receives the connection's ordered UiChannelEnvelope
// stream (PanelShell, SlotContent, StatePatch, ActionAck, CollectionDelta,
// Command, ...) and feeds it through the freshness gate
// (sdk-runtime/ui-freshness.js) into ComponentRenderer + StateStore +
// SlotManager. Handlers run through sdk-runtime/local-actions.js: local
// actions in the browser, Backend/Both actions over the wire with their
// optimistic ops. A gap in the stream, a rejected patch, a collection gap,
// Core's PanelReset and a reconnect all resync the panel by closing and
// reopening it; `__ui` and the collections outlive that, and every reopen
// sends the collection cursors (the last consistently applied seq), so the
// addon sends only what changed or decides to reset. The collections also
// outlive the panel session: they are kept per (server, user, addon, panel)
// for the page lifetime. Only logout / another user, a collection the shell
// no longer declares, or the addon's own reset delta discard kept rows.
// Actions are timed by sdk-runtime/action-perf.js (K14).
// A debounced edit is never lost to the panel going away: teardown and page
// hide flush the executor's waiting debounces, a teardown delays its
// PanelClose until Core acknowledged what the flush sent, and a debounced
// save that fires while the panel reopens waits for the new shell.
// =============================================================================
//
// Renderer context (P2b contract): ComponentRenderer gets, beside the store
// and `eventDispatcher.emit`,
//   runLocal(handler, eventDetail, opts?)  -> Promise<void>; a Handler of any
//                                          kind or a bare LocalAction (inline
//                                          `local_action` field); opts.target
//                                          is the firing element
//   collections.get(collectionId)          -> collection view (subscribe,
//                                          query, item, version)
//   i18n                                   { locale, texts } of the shell
//   templates                              PanelShell.templates

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, byId, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { wireRevRefusalText } from '/js/modules/addons/wire-rev.js';
import { Router } from '/js/router.js';
import { codecReady } from '/js/protocol/codec.js';
import { bootstrapSdkRuntime, SlotManager } from '/js/sdk-runtime/bootstrap.js';
import { ComponentRenderer } from '/js/sdk-runtime/component-renderer.js';
import { StateStore, UiState } from '/js/sdk-runtime/state-store.js';
import { UiFreshness, toSeq } from '/js/sdk-runtime/ui-freshness.js';
import { actionPerf } from '/js/sdk-runtime/action-perf.js';
import { CollectionPartitions } from '/js/sdk-runtime/collection-store.js';
import { installFoldTable, foldTableInstalled } from '/js/sdk-runtime/collection-query.js';
import { LocalActionExecutor, confirmWithModal, isTruthy } from '/js/sdk-runtime/local-actions.js';
import { resolveAppLayout, applyWorkspaceLayout, setFocusMode } from '/js/lib/addon-workspace.js';
import { mountPerfPanelIfEnabled } from '/js/modules/addon-app-perf-panel.js';
import { bindPanelPalette } from '/js/sdk-runtime/panel-palette.js';

const VIEW_ID = 'addon-app';

// Module-level session state; reset on each show().
let _session = null;
// Guards show(): a second show() started while the first awaited the codec or
// the transport must win.
let _showSeq = 0;
// Release of the applied page layout (addon-workspace.js); runs on teardown.
let _layoutRelease = null;
let _layout = 'default';
// Collections of closed panels, kept for this page only: a full reload
// starts empty and the addon sends each collection whole again.
const _partitions = new CollectionPartitions();
if (typeof ApiBinary.onSessionChange === 'function') {
  // Logout or another user: the open panel belongs to the previous user. It
  // is torn down while that user's token still names the storage key (the
  // listeners run before the token is replaced), so its `__ui` is flushed
  // under the right key, no cursor of it reaches the next user's PanelOpen
  // and the focus-mode sidebar override is released. No rows of the previous
  // user stay in memory.
  ApiBinary.onSessionChange(() => {
    _showSeq += 1;
    teardown();
    _partitions.clear();
  });
}

// Tags from UiPayload spec
const TAG_PANEL_SHELL      = 0x0102;
const TAG_PANEL_READY      = 0x0103;
const TAG_PANEL_ERROR      = 0x0104;
const TAG_PANEL_RESET      = 0x0106;
const TAG_SLOT_CONTENT     = 0x0110;
const TAG_SLOT_CLEAR       = 0x0111;
const TAG_SLOT_SHOW        = 0x0112;
const TAG_SLOT_HIDE        = 0x0113;
const TAG_STATE_SNAPSHOT   = 0x0120;
const TAG_STATE_PATCH      = 0x0121;
const TAG_STATE_RESET      = 0x0122;
const TAG_COLLECTION_DELTA = 0x0124;
const TAG_ACTION_ACK       = 0x0131;
const TAG_COMMAND          = 0x0140;
const TAG_BATCH            = 0x0160;

// ErrorCode carried by a `rejected` ActionAck when a newer call of the same
// action on a `latest` / `stream` lane replaced this one. The user's edits are
// not reverted: the newer action carries them on.
const ERROR_ACTION_SUPERSEDED = 0x1207;

// ErrorCode of an action Core cut off at its hard time limit:
// `AddonTimeout` in tentaflow-sdk-spec error_code.rs. The limit depends on the
// action's lane (2 s for `serial` / `latest`, NOTATKI_PLAN decision D1; 120 s
// for `stream`) and the ack does not say which, so the notice names the cause
// and the code, not a number of seconds.
const ERROR_ACTION_TIME_LIMIT = 0x1F03;

// Names of the codes a failure notice may carry; any other code is shown as
// its number only.
const ERROR_CODE_NAMES = Object.freeze({
  [ERROR_ACTION_SUPERSEDED]: 'ActionSuperseded',
  [ERROR_ACTION_TIME_LIMIT]: 'AddonTimeout',
});

// How long a panel may take from PanelOpen to its PanelShell.
const PANEL_OPEN_TIMEOUT_MS = 10000;

// How long an action's ack is waited for before its timing is recorded as
// `no_ack`. Its optimistic edits stay: a later server value settles them.
const ACTION_ACK_TIMEOUT_MS = 30000;

// ActionAck statuses that mean the action did not take effect. Anything else
// (ok, redirected) keeps the user's edit.
const FAILED_ACK_STATUSES = new Set([
  'error', 'rejected', 'permission_denied', 'rate_limited', 'validation_failed',
]);

// `validation_failed` reverts the edit but is not a failure for the handler's
// FailurePolicy: the addon answers it with field errors of its own.
const POLICY_SILENT_STATUSES = new Set(['validation_failed']);

// `__ui` path an addon uses to ask for focus mode (plan G13).
const FOCUS_MODE_PATH = Object.freeze([
  { kind: 'key', value: '__ui' }, { kind: 'key', value: '__focus_mode' },
]);

// localStorage key prefix of persisted `__ui` paths.
const UI_PERSIST_PREFIX = 'tentaflow_addon_ui';

// SlotSemantics values whose content is rendered into a dynamic overlay
// container (Modal/Drawer/Sheet/Popover) created by the overlay renderer
// *inside* the host slot, not into a static slot container. The SlotDecl spec
// (tentaflow-sdk-spec) defines `modal`, `drawer`, `popover`; `sheet` is kept
// here for forward compatibility with an SDK-level sheet variant.
const OVERLAY_SEMANTICS = new Set(['modal', 'drawer', 'sheet', 'popover']);

// A slot is overlay-owned when its semantics is an overlay kind OR its
// visibility is Hidden. The intended pattern (host ownership test
// addon/host_functions/ui.rs) is: an overlay slot is declared in PanelShell
// with overlay semantics + Hidden visibility so it passes Rust slot-ownership,
// but its real DOM container is produced dynamically by the overlay renderer.
// Such slots MUST NOT get a static container nor a static registerSlot - the
// dynamic container is auto-registered by SlotManager.observe() and SlotContent
// is buffered until then.
//
// `slotDecl.semantics` decodes to a string enum (e.g. 'modal').
// `slotDecl.visibility` decodes to an object `{ kind: 'always'|'hidden'|... }`
// per SlotVisibility; a bare string is tolerated defensively.
function isOverlaySlot(slotDecl) {
  if (!slotDecl || typeof slotDecl !== 'object') return false;
  if (typeof slotDecl.semantics === 'string'
      && OVERLAY_SEMANTICS.has(slotDecl.semantics)) {
    return true;
  }
  const vis = slotDecl.visibility;
  if (typeof vis === 'string') return vis === 'hidden';
  if (vis && typeof vis === 'object') return vis.kind === 'hidden';
  return false;
}

const AddonAppScreen = {
  async show(params = {}) {
    teardown();
    const showSeq = ++_showSeq;

    const addonId = String(params.addonId ?? params.addon_id ?? '');
    const panelId = String(params.panelId ?? params.panel_id ?? '');
    const main = byId('main');
    if (!main) return;

    if (!addonId || !panelId) {
      main.innerHTML = `<div class="addon-app-shell"><p class="error">Missing addonId / panelId.</p></div>`;
      return;
    }

    main.innerHTML = `
      <div class="addon-app-shell" data-addon="${escapeHtml(addonId)}" data-panel="${escapeHtml(panelId)}">
        <div class="addon-app-loading">Loading panel...</div>
      </div>`;

    // The layout is known before the panel renders, so a workspace app never
    // jumps from the padded page into the full-screen shell.
    const [wasm, layout] = await Promise.all([
      codecReady,
      resolveAppLayout({ addonId, layout: params.layout }),
    ]);
    if (showSeq !== _showSeq) return;
    const shellEl = main.querySelector('.addon-app-shell');
    _layout = layout;
    _layoutRelease = applyWorkspaceLayout(shellEl, layout, {
      onFocusModeChange: (on) => {
        if (!on && _session) _session.ui.delete(FOCUS_MODE_PATH);
      },
    });
    bootstrapSdkRuntime();

    let client;
    try {
      client = await ApiBinary.client();
    } catch (e) {
      if (showSeq === _showSeq) showError(errorMessage(e));
      return;
    }
    if (showSeq !== _showSeq) return;
    startSession({ addonId, panelId, wasm, client });
  },

  unmount() {
    _showSeq += 1;
    teardown();
  },
};

// Opens the panel on a connected client and starts listening to the
// connection's UI stream and its lifecycle.
function startSession({ addonId, panelId, wasm, client }) {
  if (!foldTableInstalled() && typeof wasm.foldTable === 'function') installFoldTable(wasm.foldTable());
  const s = {
    addonId,
    panelId,
    panelEpoch: 0,
    wasm,
    client: null,
    store: null,
    renderer: null,
    // The rendered PanelShell.layout: its listeners and subscriptions (a
    // Split's document listeners, Tabs templates) are freed through the
    // renderer that drew it.
    layoutEl: null,
    slotManager: null,
    freshness: null,
    // Client-owned `__ui` and the keyed collections: both outlive a new
    // shell, a resync and a reconnect. `__ui` ends with the session; the
    // collections stay in `_partitions` for the next session of the panel.
    ui: new UiState(),
    collections: null,
    executor: null,
    i18n: { locale: null, texts: {} },
    // Actions waiting for their ActionAck: Map<intent string, PendingAck>.
    acks: new Map(),
    openIntent: null,
    // True from a PanelOpen until its PanelShell: the panel shown is either a
    // loading placeholder or the previous shell, kept on screen meanwhile.
    awaitingShell: false,
    shown: false,
    initialCommandsRun: false,
    // Slots whose visibility the user changed in this session (a local
    // action or a dialog's own close): a new shell keeps what they see.
    localSlots: new Set(),
    unlistenModalClose: null,
    shellTimer: null,
    unsubFrames: null,
    unsubLifecycle: null,
    unsubPatchRejected: null,
    unsubFocus: null,
    unbindShortcuts: null,
    // Unregisters the panel's PanelShell.palette providers (§10.10).
    unbindPalette: null,
    // Removes the page-hide listener that flushes waiting debounces.
    unbindPageHide: null,
    // Debounced actions fired while the panel is reopening or offline, by
    // handler (the newest edit of each wins): sent after the next shell.
    heldActions: new Map(),
    // The user was told about the current hold episode (one toast per
    // episode, not one per keystroke).
    holdToastShown: false,
    // Set while the panel is being left (teardown, page unload): nothing can
    // be held then, since no later shell will send it.
    leaving: false,
    // A debounced edit could not be sent while leaving.
    unsentOnLeave: false,
    perfPanel: mountPerfPanelIfEnabled(),
  };
  s.freshness = new UiFreshness({ resync: () => resync(s) });
  s.collections = _partitions.acquire(collectionPartitionKey(addonId, panelId), () => resync(s));
  s.executor = new LocalActionExecutor(createHost(s));
  s.unbindPageHide = bindPageHideFlush(s);
  s.unsubFocus = s.ui.subscribe((path) => {
    if (path.length <= FOCUS_MODE_PATH.length && path.every((seg, i) => seg.value === FOCUS_MODE_PATH[i].value)) {
      setFocusMode(isTruthy(s.ui.read(FOCUS_MODE_PATH.slice(1))));
    }
  });
  _session = s;
  attachClient(s, client);
  s.unsubLifecycle = ApiBinary.onLifecycle((event) => onLifecycle(s, event));
  openPanel(s);
  return s;
}

// Listens on `client` (login and logout replace the shared client).
function attachClient(s, client) {
  if (s.client === client) return;
  if (s.unsubFrames) s.unsubFrames();
  s.client = client;
  s.unsubFrames = client.addUnsolicitedListener(({ body }) => {
    if (_session === s && body && body._variant === 'UiChannelEnvelope') handleEnvelope(body.value);
  });
}

function onLifecycle(s, event) {
  if (_session !== s || !event || event.type !== 'open') return;
  // The session started on a live connection, so every `open` is a new
  // connection: its msg_id sequence starts over and Core kept no panel for it.
  s.freshness.beginConnection();
  ApiBinary.client()
    .then((client) => {
      if (_session !== s) return;
      attachClient(s, client);
      resync(s);
    })
    .catch((e) => console.warn('[addon-app] reconnect resync skipped:', errorMessage(e)));
}

// A reload, a closed tab or a mobile browser killing a hidden tab would end
// the 300 ms wait of a debounced save with the edit unsent. The same events
// flush the persisted `__ui` (UiState).
function bindPageHideFlush(s) {
  // A page kept in the back/forward cache, like a hidden tab, lives on and
  // may still send what it holds; an unloaded page will not.
  const onPageHide = (e) => {
    if (_session !== s) return;
    if (e && e.persisted) s.executor.flush();
    else flushForLeave(s);
  };
  const onVisibility = () => {
    if (document.visibilityState === 'hidden' && _session === s) s.executor.flush();
  };
  window.addEventListener('pagehide', onPageHide);
  document.addEventListener('visibilitychange', onVisibility);
  return () => {
    window.removeEventListener('pagehide', onPageHide);
    document.removeEventListener('visibilitychange', onVisibility);
  };
}

// Sends the waiting debounced edits of a panel that is going away. What
// cannot leave (no connection, shell pending) is not held - no later shell
// will send it - and edits held earlier die with the panel too, so the user
// is told the change was not saved instead of being promised a send.
function flushForLeave(s) {
  s.leaving = true;
  try {
    s.executor.flush();
  } finally {
    s.leaving = false;
  }
  const lost = s.unsentOnLeave || s.heldActions.size > 0;
  s.unsentOnLeave = false;
  s.heldActions.clear();
  s.holdToastShown = false;
  if (lost) toast(I18n.t('addon.edit_not_saved'), 'warning');
}

function teardown() {
  if (_session) {
    const s = _session;
    // Sent while the session still owns the panel: leaving without a blur
    // (Back, another panel, logout) must not cancel the last keystrokes.
    const before = new Set(s.acks.keys());
    flushForLeave(s);
    const flushed = [...s.acks.values()]
      .filter((pending) => !before.has(pending.intent.toString()))
      .map((pending) => pending.intent);
    _session = null;

    if (s.unsubFrames) s.unsubFrames();
    if (s.unsubLifecycle) s.unsubLifecycle();
    if (s.unsubPatchRejected) s.unsubPatchRejected();
    if (s.unsubFocus) s.unsubFocus();
    if (s.unbindShortcuts) s.unbindShortcuts();
    if (s.unbindPalette) s.unbindPalette();
    if (s.unlistenModalClose) s.unlistenModalClose();
    if (s.unbindPageHide) s.unbindPageHide();
    s.heldActions.clear();
    s.executor.dispose();
    s.ui.dispose();
    _partitions.release(s.collections);
    clearTimeout(s.shellTimer);
    dropPendingAcks(s);
    forgetOpenRequest(s);
    if (s.slotManager) s.slotManager.destroy();
    destroyLayout(s);
    if (s.perfPanel) s.perfPanel.close();

    if (s.panelEpoch > 0) closePanelAfter(s, flushed);
  }

  if (_layoutRelease) {
    const release = _layoutRelease;
    _layoutRelease = null;
    release();
  }

  // Remove overlay portals
  document.querySelectorAll('[data-sdk-overlay-portal]').forEach((n) => {
    if (typeof n.__popoverCleanup === 'function') {
      try { n.__popoverCleanup(); } catch {}
    }
    n.remove();
  });
}

// Rebuilds the panel from the addon: Core keeps neither slot content nor
// state for it, so the only way back to a consistent view is a fresh
// PanelShell. The current DOM stays until that shell arrives; actions still
// waiting for an ack are abandoned (never replayed: their epoch is gone).
function resync(s) {
  if (_session !== s) return;
  dropPendingAcks(s);
  forgetOpenRequest(s);
  s.awaitingShell = true;
  if (!s.client || !s.client.connected) return; // the next `open` resyncs
  if (s.panelEpoch > 0) {
    sendPanelClose(s);
    s.panelEpoch = 0;
  }
  openPanel(s);
}

function openPanel(s) {
  const intent = s.client.nextCorrelationId();
  s.openIntent = toSeq(intent);
  s.awaitingShell = true;
  // The addon continues each collection from the seq this browser holds,
  // and renders the view the kept `__ui` values describe (the active tab).
  // Half-built chunked resets are dropped: the cursors are the committed ones.
  const resume = {};
  const cursors = s.collections.reportCursors();
  if (cursors.length > 0) resume.cursors = cursors;
  const kept = s.ui.keptValues(uiPersistKey(s.addonId, s.panelId));
  if (Object.keys(kept).length > 0) resume.ui = kept;
  const body = s.wasm.encodeUiPanelOpen(
    s.addonId, s.panelId, navigator.language || 'en', 'dark',
    window.innerWidth, window.innerHeight,
    Object.keys(resume).length > 0 ? JSON.stringify(resume) : undefined
  );
  sendRequestFrame(s, intent, encodeRequestFrame(s, intent, body), (err) => {
    const message = errorMessage(err);
    if (_session === s && message.startsWith('protocol error')) showError(message);
  });
  clearTimeout(s.shellTimer);
  s.shellTimer = setTimeout(() => {
    if (_session === s && s.awaitingShell) showError('Panel open timed out');
  }, PANEL_OPEN_TIMEOUT_MS);
}

function forgetOpenRequest(s) {
  if (s.openIntent != null && s.client) s.client.pending.delete(s.openIntent.toString());
}

// Core refuses an action whose panel closed while it waited in its lane, so
// the PanelClose of a torn-down panel waits for the acks of the actions its
// teardown flushed (or the ack timeout). The session is gone by then: the
// acks are watched on the raw stream.
function closePanelAfter(s, intents) {
  if (intents.length === 0 || !s.client || !s.client.connected) {
    sendPanelClose(s);
    return;
  }
  const waiting = new Set(intents.map(String));
  let timer = null;
  let unsub = null;
  const finish = () => {
    if (!unsub) return;
    unsub();
    unsub = null;
    clearTimeout(timer);
    sendPanelClose(s);
  };
  unsub = s.client.addUnsolicitedListener(({ body }) => {
    if (!body || body._variant !== 'UiChannelEnvelope') return;
    let env;
    try {
      env = s.wasm.decodeUiEnvelope(body.value);
    } catch {
      return;
    }
    const payload = env && env.payload;
    if (!payload) return;
    const members = payload.tag === TAG_BATCH && Array.isArray(payload.members) ? payload.members : [payload];
    if (!members.some((m) => m && m.tag === TAG_ACTION_ACK)) return;
    const intent = toSeq(env.correlationId);
    if (intent != null) waiting.delete(intent.toString());
    if (waiting.size === 0) finish();
  });
  timer = setTimeout(finish, ACTION_ACK_TIMEOUT_MS);
}

function sendPanelClose(s) {
  const intent = s.client.nextCorrelationId();
  const body = s.wasm.encodeUiPanelClose(s.addonId, s.panelId, BigInt(s.panelEpoch));
  s.client._send(encodeRequestFrame(s, intent, body));
}

function encodeRequestFrame(s, intent, body) {
  return s.wasm.encodeEnvelopeDirect(
    BigInt(intent), BigInt(s.client.takeSequence()),
    s.wasm.messageKind().META_HEARTBEAT, body
  );
}

// The UI stream arrives unsolicited, but a frame the transport matched to the
// request's own correlation id (an error frame, or an envelope Core sent on
// it) lands in the client's pending map instead. Both routes feed the same
// ordered handler, so no envelope bypasses the sequence check.
function sendRequestFrame(s, intent, frame, onFailure) {
  s.client.pending.set(intent.toString(), {
    resolve: ({ body }) => {
      if (_session === s && body && body._variant === 'UiChannelEnvelope') handleEnvelope(body.value);
    },
    reject: (err) => {
      if (_session === s) onFailure(err);
    },
  });
  s.client._send(frame);
}

function sameSeq(a, b) {
  const x = toSeq(a);
  const y = toSeq(b);
  return x != null && y != null && x === y;
}

function isCurrentEpoch(s, epoch) {
  return epoch == null || !s.panelEpoch || sameSeq(epoch, s.panelEpoch);
}

function handleEnvelope(bytes) {
  if (!_session) return;
  const s = _session;

  let env;
  try {
    env = s.wasm.decodeUiEnvelope(bytes);
  } catch (e) {
    console.error('[addon-app] decodeUiEnvelope failed:', errorMessage(e), 'bytes:', bytes?.length ?? 0);
    return;
  }
  if (!s.freshness.checkSequence(env.msgId)) return;
  const decoded = env.payload;
  if (!decoded) return;
  const rendered = decoded.tag === TAG_BATCH ? handleBatch(s, env, decoded) : dispatchPayload(s, env, decoded);
  if (rendered) actionPerf.renderApplied(bytes.length);
}

// A Batch (§6.8) carries one envelope for all its members: each member gets
// the envelope's correlation id and freshness basis and goes through the same
// switch, in order. An atomic batch is all-or-nothing: it is checked first,
// and when a member would be rejected (a broken revision chain, a patch that
// does not fit the state, a collection delta off its cursor) nothing of it is
// applied and the panel resyncs - the state the addon assumed is not the one
// this browser holds. Returns true when a member reached the DOM.
function handleBatch(s, env, batch) {
  const members = Array.isArray(batch.members)
    ? batch.members.filter((m) => m && typeof m === 'object' && m.tag !== TAG_BATCH)
    : [];
  if (batch.atomic === true) {
    const verdict = preflightBatch(s, env, members);
    if (verdict === 'drop') return false;
    if (verdict === 'reject') {
      console.warn('[addon-app] atomic batch rejected; resyncing the panel');
      resync(s);
      return false;
    }
  }
  let rendered = false;
  for (const member of members) {
    if (_session !== s) break;
    if (dispatchPayload(s, env, member)) rendered = true;
  }
  return rendered;
}

// 'apply', 'reject' (a member would fail: resync) or 'drop' (the batch is
// for another panel or an older epoch, or the panel is reopening - its
// shell rebuilds everything, so nothing of the batch may land half-way).
function preflightBatch(s, env, members) {
  if (s.awaitingShell || !s.store) return 'drop';
  const basis = env.basisSeq;
  const steps = [];
  const deltas = [];
  for (const m of members) {
    if ((m.addonId && m.addonId !== s.addonId) || (m.panelId && m.panelId !== s.panelId)) return 'drop';
    if (!isCurrentEpoch(s, m.panelEpoch)) return 'drop';
    switch (m.tag) {
      case TAG_STATE_RESET:
        steps.push({ kind: 'reset', new_revision: m.newRevision });
        break;
      case TAG_STATE_SNAPSHOT:
        steps.push({ kind: 'snapshot', entries: m.entries, state_revision: m.stateRevision, truncated: m.truncated });
        break;
      case TAG_STATE_PATCH:
        steps.push({
          kind: 'patch',
          base_revision: m.baseRevision,
          new_revision: m.newRevision,
          ops: s.freshness.filterOps(m.ops, basis),
        });
        break;
      case TAG_SLOT_CONTENT:
        // Its overlay writes the same state, between the patches around it;
        // content the freshness gate drops writes nothing.
        if (m.stateOverlay && s.freshness.admitSlot(m.slotId, basis)) {
          steps.push({ kind: 'overlay', entries: s.freshness.filterEntries(m.stateOverlay, basis) });
        }
        break;
      case TAG_COLLECTION_DELTA:
        deltas.push(m);
        break;
      default:
        break;
    }
  }
  if (steps.length > 0 && !s.store.canApplyAll(steps)) return 'reject';
  if (deltas.length > 0 && !s.collections.canApplyAll(deltas)) return 'reject';
  return 'apply';
}

// One UiPayload of the stream (alone or a Batch member). Returns true when it
// reached the DOM (K14 render timing).
function dispatchPayload(s, env, decoded) {
  // Filter messages for this panel
  if (decoded.addonId && decoded.addonId !== s.addonId) return false;
  if (decoded.panelId && decoded.panelId !== s.panelId) return false;

  if (decoded.tag === TAG_ACTION_ACK) {
    handleActionAck(s, env.correlationId, decoded);
    return false;
  }
  if (decoded.tag === TAG_PANEL_SHELL) {
    // While waiting for our own PanelOpen, a shell answering an older open is
    // already superseded; outside a resync an action may re-shell the panel.
    const own = sameSeq(env.correlationId, s.openIntent) || !toSeq(env.correlationId);
    if (s.awaitingShell && !own) return false;
    s.awaitingShell = false;
    clearTimeout(s.shellTimer);
    forgetOpenRequest(s);
    s.freshness.reset();
    try { handlePanelShell(decoded); } catch (e) { console.error('[addon-app] panel shell failed:', errorMessage(e)); }
    sendHeldActions(s);
    return false;
  }
  if (decoded.tag === TAG_PANEL_ERROR) {
    clearTimeout(s.shellTimer);
    showError(wireRevRefusalText(decoded.message) ?? (decoded.message || 'Panel error'));
    return false;
  }
  if (decoded.tag === TAG_PANEL_RESET) {
    // Checked before the shell/epoch gate: on an outbox overflow Core drops the
    // queued PanelShell, closes the panel and sends exactly one PanelReset
    // (carrying only a new epoch), so dropping it while waiting for that shell
    // would leave the panel to time out instead of recovering. Both ids must
    // match exactly - a reset of another panel on this connection is not ours.
    if (decoded.addonId === s.addonId && decoded.panelId === s.panelId) resync(s);
    return false;
  }
  if (decoded.tag === TAG_COLLECTION_DELTA) {
    // Outside the revision chain and the shell gate: a collection keeps its
    // data across a resync, and its seq (the addon's data version) decides
    // continuity, so a delta that arrives while the panel reopens still fits.
    return isCurrentEpoch(s, decoded.panelEpoch) && s.collections.applyDelta(decoded) === 'applied';
  }
  if (s.awaitingShell || !isCurrentEpoch(s, decoded.panelEpoch)) return false;

  const basis = env.basisSeq;
  switch (decoded.tag) {
    case TAG_PANEL_READY:
      return false;
    case TAG_SLOT_CONTENT:
      if (!s.freshness.admitSlot(decoded.slotId, basis)) return false;
      try {
        // Content for a slot not registered yet is buffered by SlotManager and
        // reaches the DOM later, so only a registered slot counts as a render.
        const rendered = !!s.slotManager && s.slotManager.hasSlot(decoded.slotId);
        const stateOverlay = decoded.stateOverlay
          ? s.freshness.filterEntries(decoded.stateOverlay, basis)
          : decoded.stateOverlay;
        handleSlotContent({ ...decoded, stateOverlay }, basis);
        return rendered;
      } catch (e) {
        console.error('[addon-app] slot content failed, slot:', decoded.slotId, errorMessage(e));
        return false;
      }
    case TAG_SLOT_CLEAR:
      if (s.slotManager && s.freshness.admitSlot(decoded.slotId, basis)) {
        s.slotManager.handleSlotClear({ slot_id: decoded.slotId });
      }
      return false;
    case TAG_SLOT_SHOW:
      if (s.slotManager && s.freshness.admitSlotVisibility(decoded.slotId, basis)) {
        s.slotManager.handleSlotShow({ slot_id: decoded.slotId });
      }
      return false;
    case TAG_SLOT_HIDE:
      if (s.slotManager && s.freshness.admitSlotVisibility(decoded.slotId, basis)) {
        s.slotManager.handleSlotHide({ slot_id: decoded.slotId });
      }
      return false;
    case TAG_STATE_SNAPSHOT:
      return handleStateSnapshot(decoded, basis);
    case TAG_STATE_PATCH:
      return handleStatePatch(decoded, basis);
    case TAG_STATE_RESET:
      if (s.store) s.store.applyReset({ panel_epoch: decoded.panelEpoch, new_revision: decoded.newRevision });
      return false;
    case TAG_COMMAND:
      // Not freshness-gated (NOTATKI_PLAN §4.1, deviation N1).
      if (decoded.command) s.executor.runCommand(decoded.command);
      return false;
    default:
      return false;
  }
}

function handlePanelShell(decoded) {
  const s = _session;
  if (!s) return;

  s.panelEpoch = decoded.panelEpoch;

  // `__ui` survives the shell: stored values load once, defaults fill only
  // what is still empty.
  s.ui.attachPersistence(uiPersistKey(s.addonId, s.panelId), decoded.ui?.persist ?? []);
  s.ui.applyDefaults(decoded.ui?.defaults ?? []);
  s.collections.declare(decoded.collections ?? []);
  s.collections.clearStalls();
  s.i18n = {
    locale: decoded.i18n?.locale ?? (navigator.language || 'en'),
    texts: decoded.i18n?.texts ?? {},
  };

  const previousStore = s.store;
  const previousRenderer = s.renderer;
  if (s.unsubPatchRejected) s.unsubPatchRejected();
  s.store = new StateStore({
    addon_id: s.addonId,
    panel_id: s.panelId,
    panel_epoch: decoded.panelEpoch,
    ui: s.ui,
  });
  // The store refused a patch, so its state no longer matches the addon's.
  s.unsubPatchRejected = s.store.onPatchRejected(() => resync(s));

  if (decoded.initialState) {
    try {
      s.store.applySnapshot({
        entries: decoded.initialState,
        state_revision: 0,
        truncated: false,
        panel_epoch: decoded.panelEpoch,
      });
    } catch (e) {
      console.error('[addon-app] initial state apply failed:', errorMessage(e));
    }
  }

  const eventDispatcher = {
    emit({ handler, dom_event }) {
      if (!handler) return;
      const detail = dom_event && dom_event.detail && typeof dom_event.detail === 'object'
        ? dom_event.detail
        : null;
      actionPerf.interaction(handler.kind === 'backend' ? 'backend' : 'local');
      s.executor.run(handler, detail, {
        target: dom_event ? dom_event.target : null,
        boundEdits: (dom_event && dom_event.__tfBoundEdits) || [],
      });
    },
  };
  const runLocal = (handler, eventDetail = null, opts = {}) => {
    if (!handler) return Promise.resolve();
    actionPerf.interaction(handler.kind === 'backend' ? 'backend' : 'local');
    return s.executor.run(handler, eventDetail, opts);
  };

  s.renderer = new ComponentRenderer({
    store: s.store,
    eventDispatcher,
    locale: navigator.language,
    runLocal,
    collections: s.collections,
    i18n: s.i18n,
    templates: decoded.templates ?? [],
  });
  // Derived collections read their bound conditions from this shell's store.
  s.collections.bindValues(s.store);
  if (s.unbindPalette) s.unbindPalette();
  s.unbindPalette = bindPanelPalette(`panel:${s.addonId}/${s.panelId}`, decoded.palette ?? null, {
    renderStore: () => s.renderer.renderStore,
    store: () => s.store,
    collections: s.collections,
    run: (handler, opts) => runLocal(handler, null, opts),
    send: (actionId, params, { onOutcome } = {}) => sendAction(s.addonId, s.panelId, s.panelEpoch, actionId, params, { onOutcome }),
  });

  // Render the layout shell
  const shell = shellElement();
  if (!shell) return;

  // Read before the old DOM goes: the rebuilt shell draws every overlay open.
  const keptVisibility = localSlotVisibility(s);
  if (!s.unlistenModalClose) s.unlistenModalClose = listenModalClose(s, shell);

  // Tear down a previous SlotManager (and its MutationObserver) before
  // rebuilding the shell - a resync or panel-navigate replaces it.
  if (s.slotManager) s.slotManager.destroy();
  destroyLayout(s, previousRenderer);
  shell.innerHTML = '';
  if (previousStore) previousStore.destroy();

  if (decoded.layout) {
    try {
      s.layoutEl = s.renderer.render(decoded.layout);
      shell.appendChild(s.layoutEl);
    } catch (e) {
      console.error('[addon-app] layout render failed:', errorMessage(e));
      shell.innerHTML = `<p class="error">Layout render error: ${escapeHtml(String(e.message))}</p>`;
    }
  }

  // Create SlotManager and register declared slots
  s.slotManager = new SlotManager({
    store: s.store,
    componentRenderer: s.renderer,
  });

  if (decoded.slots && decoded.slots.length > 0) {
    for (const slotDecl of decoded.slots) {
      // Overlay slots (modal/drawer/sheet/popover or Hidden) are filled by an
      // overlay renderer that creates its own dynamic data-slot-id container
      // inside the host slot. Creating a static container here would shadow
      // that dynamic one (same id) and SlotManager would ignore the real one,
      // dropping the overlay body/footer outside the dialog. Skip both the
      // static container and registerSlot; observe() picks up the dynamic
      // container and handleSlotContent buffers until it is registered.
      if (isOverlaySlot(slotDecl)) continue;

      let slotEl = shell.querySelector(`[data-slot-id="${slotDecl.id}"]`);
      // If layout didn't render a slot placeholder, create one and append
      // to the shell. This is the normal case - the layout contains nav
      // chrome, and slots hold the panel content below it.
      if (!slotEl) {
        slotEl = document.createElement('div');
        slotEl.setAttribute('data-slot-id', slotDecl.id);
        slotEl.classList.add('addon-slot');
        shell.appendChild(slotEl);
      }
      s.slotManager.registerSlot(slotDecl.id, slotEl, slotDecl);
    }
  }

  // Observe the shell so dynamic data-slot-id containers created by overlay
  // renderers (modal/drawer/sheet/popover body+footer) inside existing slots
  // are auto-registered and can receive later SlotContent messages.
  s.slotManager.observe(shell);

  if (s.unbindShortcuts) s.unbindShortcuts();
  s.unbindShortcuts = bindShortcuts(s, decoded.shortcuts ?? []);

  runInitialCommands(s, decoded.initialCommands ?? [], keptVisibility);

  if (!s.shown) {
    s.shown = true;
    actionPerf.panelShown();
  }
}

// Commands that only set which slots are shown. The rebuilt DOM starts from
// what the overlay renderers draw (a Modal renders open), so these run on
// every shell; without them a reconnect leaves a dialog the panel declared
// closed covering the panel.
const VISIBILITY_COMMANDS = new Set(['show_modal', 'hide_modal']);

// Visibility commands run on every shell, then the visibility the user set
// in this session is restored where its slot still exists. Every other
// command (toast, copy, confirm, focus, scroll, reset_form) acts on the user
// or the page rather than on the shell, so it runs on the first shell of the
// session only: a resync or a reconnect must not repeat a toast, a clipboard
// write, a confirmation dialog or a focus move away from where the user is.
function runInitialCommands(s, commands, keptVisibility) {
  const first = !s.initialCommandsRun;
  s.initialCommandsRun = true;
  for (const command of commands) {
    if (first || VISIBILITY_COMMANDS.has(command?.kind)) s.executor.runCommand(command);
  }
  for (const [slotId, shown] of keptVisibility) {
    if (slotElement(s, slotId)) setSlotShown(s, slotId, shown);
    else s.localSlots.delete(slotId);
  }
}

// What the user sees now of each slot they changed: read from the DOM, so a
// later server SlotShow/SlotHide of the same slot is what is kept.
function localSlotVisibility(s) {
  const kept = new Map();
  for (const slotId of s.localSlots) {
    if (slotElement(s, slotId)) kept.set(slotId, isSlotShown(s, slotId));
  }
  return kept;
}

// A dialog closed by its own X, Escape or backdrop is a local change too.
function listenModalClose(s, shell) {
  const onClose = (e) => {
    const modal = e.target;
    if (!modal || modal.tagName !== 'TF-MODAL') return;
    // tf-modal moves its slotted containers into its own card, so they are
    // not direct children; a nested dialog's slots belong to that dialog.
    for (const el of modal.querySelectorAll('[data-slot-id]')) {
      if (el.closest('tf-modal') === modal) s.localSlots.add(el.getAttribute('data-slot-id'));
    }
  };
  shell.addEventListener('close', onClose);
  return () => shell.removeEventListener('close', onClose);
}

// Frees the shell's layout through the renderer that drew it (the previous
// one when a new shell has already replaced `s.renderer`).
function destroyLayout(s, renderer = s.renderer) {
  const el = s.layoutEl;
  s.layoutEl = null;
  if (!el || !renderer) return;
  try {
    renderer.destroy(el);
  } catch (e) {
    console.error('[addon-app] layout teardown failed:', errorMessage(e));
  }
}

function handleSlotContent(decoded, basis) {
  const s = _session;
  if (!s || !s.slotManager) return;
  s.slotManager.handleSlotContent({
    slot_id: decoded.slotId,
    fragment: decoded.fragment,
    state_overlay: decoded.stateOverlay,
    basis,
  });
}

// Returns true when the snapshot was committed to the store (and so to the
// DOM through its subscribers); a truncated chunk is only buffered.
function handleStateSnapshot(decoded, basis) {
  const s = _session;
  if (!s || !s.store) return false;

  try {
    const store = s.store;
    const entries = s.freshness.mergeSnapshot(decoded.entries, basis, (path) => store.serverValue(path));
    const accepted = store.applySnapshot({
      entries,
      state_revision: decoded.stateRevision,
      truncated: decoded.truncated,
      panel_epoch: decoded.panelEpoch,
      basis,
    });
    return accepted === true && !decoded.truncated;
  } catch (e) {
    console.error('[addon-app] state snapshot apply failed:', errorMessage(e));
    return false;
  }
}

// Returns true when the patch was applied. Stale ops are filtered out, but
// the patch itself always applies so the revision chain advances.
function handleStatePatch(decoded, basis) {
  const s = _session;
  if (!s || !s.store) return false;

  try {
    return s.store.applyPatch({
      base_revision: decoded.baseRevision,
      new_revision: decoded.newRevision,
      ops: s.freshness.filterOps(decoded.ops, basis),
      panel_epoch: decoded.panelEpoch,
      basis,
    }) === true;
  } catch (e) {
    console.error('[addon-app] state patch apply failed:', errorMessage(e));
    return false;
  }
}

// ----- the executor's view of the page -----

function shellElement() {
  return byId('main')?.querySelector('.addon-app-shell') ?? null;
}

function findByAttr(root, attr, value) {
  if (!root || typeof value !== 'string' || !value) return null;
  for (const el of root.querySelectorAll(`[${attr}]`)) {
    if (el.getAttribute(attr) === value) return el;
  }
  return null;
}

function slotElement(s, slotId) {
  return (s.slotManager && s.slotManager.getSlotElement(slotId))
    || findByAttr(shellElement(), 'data-slot-id', slotId);
}

// A modal slot lives inside the tf-modal its overlay renderer created: showing
// the slot opens the dialog. Any other slot shows and hides as a block.
function setSlotShown(s, slotId, show) {
  const el = slotElement(s, slotId);
  if (!el) return;
  const modal = el.closest('tf-modal');
  if (modal) {
    if (show) modal.setAttribute('open', '');
    else modal.removeAttribute('open');
    return;
  }
  if (s.slotManager && s.slotManager.hasSlot(slotId)) {
    if (show) s.slotManager.handleSlotShow({ slot_id: slotId });
    else s.slotManager.handleSlotHide({ slot_id: slotId });
    return;
  }
  if (show) el.removeAttribute('hidden');
  else el.setAttribute('hidden', '');
}

function isSlotShown(s, slotId) {
  const el = slotElement(s, slotId);
  if (!el) return false;
  const modal = el.closest('tf-modal');
  return modal ? modal.hasAttribute('open') : !el.hasAttribute('hidden');
}

const TONE_TO_TOAST = Object.freeze({
  critical: 'error', warning: 'warning', success: 'success',
});

function createHost(s) {
  return {
    get store() {
      return s.store;
    },
    recordLocalTouch: (touches) => {
      for (const slotId of touches.slots ?? []) s.localSlots.add(slotId);
      s.freshness.recordLocalTouch(touches, [...s.acks.values()].map((pending) => pending.intent));
    },
    sendAction: (handler, detail, opts) => sendHandlerAction(s, handler, detail, opts),
    captureIncludeState: (handler) => s.ui.valuesFor(handler.include_state),
    showSlot: (slotId) => setSlotShown(s, slotId, true),
    hideSlot: (slotId) => setSlotShown(s, slotId, false),
    isSlotShown: (slotId) => isSlotShown(s, slotId),
    navigate: (panelId) => {
      if (typeof panelId === 'string' && panelId) {
        Router.navigate(VIEW_ID, { addonId: s.addonId, panelId, layout: _layout });
      }
    },
    findComponent: (id) => findByAttr(shellElement(), 'data-component-id', id)
      || [...document.querySelectorAll('[data-sdk-overlay-portal]')]
        .map((portal) => findByAttr(portal, 'data-component-id', id))
        .find(Boolean)
      || null,
    copy: (text) => navigator.clipboard.writeText(text),
    confirm: (opts) => confirmWithModal(opts),
    toast: ({ tone, title, body, durationMs }) => {
      const message = body ? `${title} - ${body}` : String(title ?? '');
      const ms = Number(durationMs);
      toast(message, TONE_TO_TOAST[tone] ?? 'info',
        Number.isFinite(ms) && ms > 0 ? Math.min(30000, Math.max(1000, ms)) : 4000);
    },
    failureToast: (outcome) => toast(failureMessage(outcome), 'error'),
    recordLocalTiming: (kind, ms) => actionPerf.recordLocal(kind, ms),
  };
}

// A Backend/Both handler leaves as one Action: its static params, then the
// event detail, then the `__ui` values it names in `include_state` (keyed by
// dotted path; a debounced send carries the values `includeState` took at
// its trigger). Its optimistic ops are applied under the action's intent.
function sendHandlerAction(s, handler, detail, {
  target = null, boundEdits = [], onOutcome = null, debounced = false, includeState = null,
} = {}) {
  if (typeof handler.action_id !== 'string' || !handler.action_id) return null;
  if (debounced && (s.awaitingShell || !s.client || !s.client.connected)) {
    if (s.leaving) {
      s.unsentOnLeave = true;
      return null;
    }
    // Not a replay: the action was never sent. It leaves under the epoch of
    // the shell that ends the wait, with the edit it carried.
    s.heldActions.delete(handler);
    s.heldActions.set(handler, { detail, target, boundEdits, onOutcome, includeState });
    if (!s.holdToastShown) {
      s.holdToastShown = true;
      toast(I18n.t('addon.edit_held'), 'warning');
    }
    return null;
  }
  const params = { ...(handler.params || {}) };
  if (detail) Object.assign(params, detail);
  if (Array.isArray(handler.include_state) && handler.include_state.length > 0) {
    Object.assign(params, includeState?.get(handler) ?? s.ui.valuesFor(handler.include_state));
  }
  const slotEl = target && typeof target.closest === 'function' ? target.closest('[data-slot-id]') : null;
  return sendAction(s.addonId, s.panelId, s.panelEpoch, handler.action_id, params, {
    edits: boundEdits,
    slotId: slotEl ? slotEl.getAttribute('data-slot-id') : null,
    optimistic: Array.isArray(handler.optimistic) ? handler.optimistic : [],
    onOutcome,
  });
}

// Sends the debounced actions held while the panel reopened, oldest first,
// now that the shell gave the panel its epoch.
function sendHeldActions(s) {
  if (_session !== s || s.awaitingShell || s.heldActions.size === 0) return;
  const held = [...s.heldActions];
  s.heldActions.clear();
  s.holdToastShown = false;
  for (const [handler, { detail, target, boundEdits, onOutcome, includeState }] of held) {
    sendHandlerAction(s, handler, detail, { target, boundEdits, onOutcome, includeState });
  }
}

// ----- keyboard shortcuts (PanelShell.shortcuts, §10.8) -----

// Named keys of the chord grammar (tentaflow_sdk_spec shortcut.rs).
const CHORD_NAMED_KEYS = new Set([
  'Enter', 'Escape', 'Space', 'Tab', 'Backspace', 'Delete',
  'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown',
  'Slash', 'Comma', 'Period', 'BracketLeft', 'BracketRight', 'Backslash',
  'F1', 'F2', 'F3', 'F4', 'F5', 'F6', 'F7', 'F8', 'F9', 'F10', 'F11', 'F12',
]);
const CHORD_MODIFIERS = ['Mod', 'Alt', 'Shift'];

// The spec's RESERVED_CHORDS (dashboard, tab/window management and the
// editing chords every text field needs: select all, copy, cut, paste, undo,
// redo) plus what the browser or the OS keeps for itself (tab switching,
// reload, devtools, find, print, history): a panel never takes these,
// whatever Core accepted.
const RESERVED_CHORDS = new Set([
  'Mod+K', 'Mod+L', 'Mod+N', 'Mod+Q', 'Mod+R', 'Mod+T', 'Mod+W',
  'Mod+Shift+N', 'Mod+Shift+R', 'Mod+Shift+T', 'Mod+Shift+W',
  'Mod+A', 'Mod+C', 'Mod+V', 'Mod+X', 'Mod+Y', 'Mod+Z', 'Mod+Shift+V', 'Mod+Shift+Z',
  'Mod+Tab', 'Mod+Shift+Tab', 'Mod+0', 'Mod+1', 'Mod+2', 'Mod+3', 'Mod+4', 'Mod+5',
  'Mod+6', 'Mod+7', 'Mod+8', 'Mod+9', 'Mod+D', 'Mod+F', 'Mod+H', 'Mod+M', 'Mod+P',
  'Mod+Shift+C', 'Mod+Shift+I', 'Mod+Shift+J', 'Mod+Shift+Delete',
  'Mod+BracketLeft', 'Mod+BracketRight',
  'Alt+ArrowLeft', 'Alt+ArrowRight', 'Alt+Home', 'Alt+F4', 'F5', 'F11', 'F12',
]);

/// True for a chord of the §10.8 grammar that this browser may bind.
function isBindableChord(chord) {
  if (typeof chord !== 'string' || RESERVED_CHORDS.has(chord)) return false;
  const parts = chord.split('+');
  const key = parts.pop();
  let next = 0;
  for (const m of parts) {
    const at = CHORD_MODIFIERS.indexOf(m, next);
    if (at < 0) return false;
    next = at + 1;
  }
  const single = /^[A-Z0-9]$/.test(key);
  if (!single && !CHORD_NAMED_KEYS.has(key)) return false;
  if (parts.length === 0 && !(key === 'Escape' || /^F([1-9]|1[0-2])$/.test(key))) return false;
  return true;
}

const PUNCTUATION_KEYS = Object.freeze({
  '/': 'Slash', ',': 'Comma', '.': 'Period', '[': 'BracketLeft', ']': 'BracketRight', '\\': 'Backslash', ' ': 'Space',
});

function isMacPlatform() {
  const p = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || navigator.userAgent || '';
  return /Mac|iPhone|iPad|iPod/i.test(p);
}

// The character a chord key types without AltGr, for the keys that type one.
const PLAIN_CHARACTER = Object.freeze(Object.fromEntries(
  Object.entries(PUNCTUATION_KEYS).map(([ch, name]) => [name, ch])
));

/// True when a keydown is AltGr typing a character (ą, ę, ś, @, ...). Windows
/// reports AltGr as Ctrl+Alt, so without this a Polish user typing `ś` would
/// spell `Mod+Alt+S`. A browser that knows the AltGraph modifier says so;
/// otherwise Ctrl+Alt counts as AltGr when it typed a character other than
/// the key's own (Ctrl+Alt+S on a US layout still types `s`). A key that types
/// no character (Enter, arrows, F-keys) is never AltGr typing.
function isAltGraph(e, key, mac) {
  if (typeof e.getModifierState === 'function' && e.getModifierState('AltGraph')) return true;
  if (mac || !e.ctrlKey || !e.altKey) return false;
  const typed = typeof e.key === 'string' ? e.key : '';
  if ([...typed].length !== 1) return false;
  if (/^[A-Z]$/.test(key)) return typed.toUpperCase() !== key;
  // Shift changes what a digit or punctuation key types on every layout, so
  // its character proves nothing there.
  if (e.shiftKey) return false;
  const plain = /^[0-9]$/.test(key) ? key : PLAIN_CHARACTER[key];
  return plain == null || typed !== plain;
}

/// The chord a keydown spells, or null. Letters and digits come from
/// `code` (layout-independent, and unchanged by Alt / Shift); named keys from
/// `code` or, for synthetic events, `key`. AltGr typing a character is never
/// a chord.
function chordFromEvent(e, mac = isMacPlatform()) {
  const mod = mac ? e.metaKey : e.ctrlKey;
  const foreign = mac ? e.ctrlKey : e.metaKey;
  if (foreign) return null;
  let key = null;
  const code = typeof e.code === 'string' ? e.code : '';
  if (/^Key[A-Z]$/.test(code)) key = code.slice(3);
  else if (/^Digit[0-9]$/.test(code)) key = code.slice(5);
  else if (CHORD_NAMED_KEYS.has(code)) key = code;
  else if (code === 'NumpadEnter') key = 'Enter';
  else if (typeof e.key === 'string') {
    if (/^[a-z0-9]$/i.test(e.key)) key = e.key.toUpperCase();
    else if (PUNCTUATION_KEYS[e.key]) key = PUNCTUATION_KEYS[e.key];
    else if (CHORD_NAMED_KEYS.has(e.key)) key = e.key;
  }
  if (!key || isAltGraph(e, key, mac)) return null;
  return [mod && 'Mod', e.altKey && 'Alt', e.shiftKey && 'Shift', key].filter(Boolean).join('+');
}

function isEditableEvent(e) {
  const path = typeof e.composedPath === 'function' ? e.composedPath() : [e.target];
  for (const node of path) {
    if (!node || node.nodeType !== 1) continue;
    const tag = node.tagName;
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT' || node.isContentEditable) return true;
  }
  return false;
}

// `ShortcutDecl::validate`: only a chord that cannot type or edit text may
// fire in a field - one with Mod, or ending with Escape or F1-F12.
function mayFireInEditable(chord) {
  const parts = chord.split('+');
  const key = parts.pop();
  return parts.includes('Mod') || key === 'Escape' || /^F([1-9]|1[0-2])$/.test(key);
}

// Binds the shell's chords on the document while the panel is shown; a key
// counts when focus is in the panel or nowhere. In an editable field only
// chords with Mod fire, and those declared `in_editable` (Escape, F-keys),
// so typing never triggers a panel shortcut. The key's default is prevented
// only when the handler acts: an Escape whose Conditional matches nothing
// still reaches the field, the dialog or the browser.
function bindShortcuts(s, shortcuts) {
  const map = new Map();
  for (const sc of shortcuts) {
    if (!sc || !sc.handler || !isBindableChord(sc.chord)) continue;
    if (!map.has(sc.chord)) map.set(sc.chord, { handler: sc.handler, inEditable: sc.inEditable === true && mayFireInEditable(sc.chord) });
  }
  if (map.size === 0) return null;
  const mac = isMacPlatform();
  const onKeyDown = (e) => {
    if (_session !== s || e.defaultPrevented || e.isComposing) return;
    const shell = shellElement();
    const t = e.target;
    const inPanel = shell && t && (t === document.body || t === document.documentElement || shell.contains(t));
    if (!inPanel) return;
    const chord = chordFromEvent(e, mac);
    const entry = chord ? map.get(chord) : null;
    if (!entry) return;
    if (!chord.startsWith('Mod+') && !entry.inEditable && isEditableEvent(e)) return;
    const { handler } = entry;
    if (!s.executor.wouldAct(handler)) return;
    e.preventDefault();
    actionPerf.interaction(handler.kind === 'backend' ? 'backend' : 'local');
    s.executor.run(handler, null, { target: t === document.body || t === document.documentElement ? null : t });
  };
  document.addEventListener('keydown', onKeyDown);
  return () => document.removeEventListener('keydown', onKeyDown);
}

// ----- `__ui` persistence key -----

function jwtSubject() {
  try {
    const token = ApiBinary.getJwt();
    if (!token) return 'anonymous';
    const part = token.split('.')[1] ?? '';
    const json = atob(part.replace(/-/g, '+').replace(/_/g, '/').padEnd(Math.ceil(part.length / 4) * 4, '='));
    const sub = JSON.parse(json).sub;
    return typeof sub === 'string' && sub ? sub : 'anonymous';
  } catch {
    return 'anonymous';
  }
}

function serverOrigin() {
  return typeof location !== 'undefined' ? location.origin : '';
}

/// localStorage key of a panel's persisted `__ui` values: server, user,
/// addon and panel, so two users or two nodes in one browser never share one.
function uiPersistKey(addonId, panelId) {
  return [UI_PERSIST_PREFIX, serverOrigin(), jwtSubject(), addonId, panelId].map(encodeURIComponent).join('|');
}

/// Key of a panel's kept collections: the owner (server, user) and the
/// panel (addon, panel), the same parts as the `__ui` key.
function collectionPartitionKey(addonId, panelId) {
  return {
    owner: [serverOrigin(), jwtSubject()].map(encodeURIComponent).join('|'),
    panel: [addonId, panelId].map(encodeURIComponent).join('|'),
  };
}

// CBOR-decoded handler params may contain BigInt (I64 wire values) which
// JSON.stringify rejects with a TypeError. Serialize them as a Number when
// exactly representable (safe-integer range) and as a decimal string
// otherwise - the addon side parses both forms.
function stringifyWithBigInt(value) {
  return JSON.stringify(value, (_key, v) => {
    if (typeof v !== 'bigint') return v;
    return v >= BigInt(Number.MIN_SAFE_INTEGER) && v <= BigInt(Number.MAX_SAFE_INTEGER)
      ? Number(v)
      : v.toString();
  });
}

// Sends a UiAction as intent number = its transport correlation id. Bound
// edits and the handler's optimistic ops enter the store first, stamped with
// that intent, and the intent becomes the latest touch of the edited paths
// and of the slot the control lives in. Its ActionAck comes through the
// ordered stream after all of its messages; `onOutcome` hears how it ended.
// Without a live connection (or while the panel is being reopened) nothing
// is sent or queued: a queued action would replay against a panel epoch that
// no longer exists. Only a debounced edit, never sent, is held back by
// `sendHandlerAction` until the next shell. Returns the intent, or null when
// not sent.
function sendAction(addonId, panelId, panelEpoch, actionId, params, {
  edits = [], slotId = null, optimistic = [], onOutcome = null,
} = {}) {
  const s = _session;
  if (!s) return null;
  if (!s.client || !s.client.connected || s.awaitingShell) {
    toast(I18n.t('addon.action_not_sent'), 'warning');
    return null;
  }
  const intent = s.client.nextCorrelationId();
  const edited = [];
  if (s.store) {
    for (const { path, value } of edits) {
      try {
        if (s.store.setLocalEdit(path, value, intent)) edited.push(path);
      } catch (e) {
        console.warn('[addon-app] optimistic edit skipped:', errorMessage(e));
      }
    }
    if (optimistic.length > 0) {
      try {
        edited.push(...s.store.applyOptimistic(optimistic, intent));
      } catch (e) {
        console.warn('[addon-app] optimistic ops skipped:', errorMessage(e));
      }
    }
  }
  s.freshness.recordIntent(intent, { slots: slotId ? [slotId] : [], paths: edited });

  let frame;
  try {
    const body = s.wasm.encodeUiAction(
      addonId, panelId, BigInt(panelEpoch), actionId, stringifyWithBigInt(params ?? {})
    );
    frame = encodeRequestFrame(s, intent, body);
  } catch (e) {
    console.error('[addon-app] action', actionId, 'send failed:', errorMessage(e));
    if (s.store) s.store.rejectLocalEdits(intent);
    reportOutcome(onOutcome, { status: 'error', errorCode: null, superseded: false, failed: true, hardLimit: false });
    return null;
  }

  const key = intent.toString();
  const pending = {
    actionId,
    intent,
    perfToken: actionPerf.beginAction(actionId, frame.length),
    timer: null,
    onOutcome,
  };
  s.acks.set(key, pending);
  pending.timer = setTimeout(() => {
    if (takePendingAck(s, key)) {
      actionPerf.ackAction(pending.perfToken, 'no_ack');
      reportOutcome(onOutcome, { status: 'no_ack', errorCode: null, superseded: false, failed: false, hardLimit: false });
    }
  }, ACTION_ACK_TIMEOUT_MS);
  sendRequestFrame(s, intent, frame, (err) => onActionFailure(s, key, err));
  return intent;
}

function reportOutcome(onOutcome, outcome) {
  if (typeof onOutcome !== 'function') return;
  try {
    onOutcome(outcome);
  } catch (e) {
    console.error('[addon-app] action outcome handler failed:', errorMessage(e));
  }
}

function takePendingAck(s, key) {
  const pending = s.acks.get(key);
  if (!pending) return null;
  s.acks.delete(key);
  clearTimeout(pending.timer);
  if (s.client) s.client.pending.delete(key);
  s.freshness.intentSettled(pending.intent);
  return pending;
}

function dropPendingAcks(s) {
  for (const key of [...s.acks.keys()]) {
    const pending = takePendingAck(s, key);
    actionPerf.ackAction(pending.perfToken, 'no_ack');
  }
}

function handleActionAck(s, correlationId, ack) {
  const intent = toSeq(correlationId);
  const pending = intent == null ? null : takePendingAck(s, intent.toString());
  if (!pending) return;
  const errorCode = ack.errorCode == null ? null : Number(ack.errorCode);
  const superseded = ack.status === 'rejected' && errorCode === ERROR_ACTION_SUPERSEDED;
  actionPerf.ackAction(pending.perfToken, superseded ? 'superseded' : ack.status);
  const reverted = !superseded && FAILED_ACK_STATUSES.has(ack.status);
  if (s.store) {
    if (reverted) {
      console.warn('[addon-app] action', pending.actionId, 'failed:', ack.status);
      s.store.rejectLocalEdits(pending.intent);
    } else {
      s.store.settleLocalEdits(pending.intent);
    }
  }
  const failed = reverted && !POLICY_SILENT_STATUSES.has(ack.status);
  reportOutcome(pending.onOutcome, {
    status: ack.status,
    errorCode,
    superseded,
    failed,
    hardLimit: failed && isHardLimitCode(errorCode),
  });
}

function isHardLimitCode(code) {
  return code === ERROR_ACTION_TIME_LIMIT;
}

/// `0x1F03 AddonTimeout`: the code as the spec writes it (4 upper-case hex
/// digits) and its name when known, or null for no code.
function formatErrorCode(code) {
  if (!Number.isSafeInteger(code) || code < 0) return null;
  const hex = `0x${code.toString(16).toUpperCase().padStart(4, '0')}`;
  const name = ERROR_CODE_NAMES[code];
  return name ? `${hex} ${name}` : hex;
}

/// The failure notice of an action outcome. The user sees the error code
/// beside the cause (NOTATKI_PLAN decision D1), so a report names it exactly.
function failureMessage(outcome) {
  if (outcome.hardLimit) {
    return I18n.t('addon.action_time_limit', { code: formatErrorCode(ERROR_ACTION_TIME_LIMIT) });
  }
  const code = formatErrorCode(outcome.errorCode);
  return code ? I18n.t('addon.action_failed_code', { code }) : I18n.t('addon.action_failed');
}

// binary-ws-client rejects a request with `protocol error …` when the server
// answered with an error frame (the action was refused, e.g. a stale epoch);
// any other rejection is the transport, which proves nothing about the action
// and is followed by a resync on reconnect.
function onActionFailure(s, key, err) {
  const pending = takePendingAck(s, key);
  if (!pending) return;
  const protocolError = errorMessage(err).startsWith('protocol error');
  actionPerf.ackAction(pending.perfToken, protocolError ? 'protocol_error' : 'no_ack');
  console.warn('[addon-app] action', pending.actionId, 'got no ack:', errorMessage(err));
  if (protocolError && s.store) s.store.rejectLocalEdits(pending.intent);
  reportOutcome(pending.onOutcome, {
    status: protocolError ? 'protocol_error' : 'no_ack',
    errorCode: null,
    superseded: false,
    failed: protocolError,
    hardLimit: false,
  });
}

// Logs on the action/render path carry the error message only: an Error
// object's own fields or a decoded payload may hold the user's content.
function errorMessage(e) {
  return String((e && e.message) || e || 'unknown error');
}

function showError(message) {
  const shell = shellElement();
  if (shell) {
    shell.innerHTML = `<p class="error">${escapeHtml(message)}</p>`;
  }
}

// Test seam: inject the module-private session so unit tests can drive the
// wire-message handlers without a live WS connection.
function __setSessionForTest(session) {
  _session = session;
}

export default AddonAppScreen;
export {
  VIEW_ID,
  isOverlaySlot,
  startSession,
  handleEnvelope,
  handleSlotContent,
  sendAction,
  stringifyWithBigInt,
  chordFromEvent,
  isBindableChord,
  uiPersistKey,
  _partitions as __collectionPartitionsForTest,
  __setSessionForTest,
};
