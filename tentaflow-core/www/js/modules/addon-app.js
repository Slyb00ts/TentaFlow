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
import { escapeHtml, byId, toast, isMacPlatform } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { wireRevRefusalText } from '/js/modules/addons/wire-rev.js';
import { sentenceOf, worded } from '/js/protocol/server-words.js';
import { technicalDetails } from '/js/lib/technical-details.js';
import { Router } from '/js/router.js';
import { codecReady } from '/js/protocol/codec.js';
import { browserTransport } from '/js/lib/binary-channel.js';
import { startKnowledgeClient } from '/js/lib/knowledge/view-client.js';
import { startCollabClient } from '/js/lib/collab/collab-client.js';
import { PanelDocs } from '/js/lib/collab/doc-panel.js';
import { bootstrapSdkRuntime, SlotManager } from '/js/sdk-runtime/bootstrap.js';
import { parseSlotDecl } from '/js/sdk-runtime/slot-manager.js';
// Renderers never define the components they create (components/index.js does,
// so renderer unit tests keep their stubs); the editor, too heavy for that
// eager bundle, comes with the addon host that can show it.
import '/js/components/tf-rich-editor.js';
import '/js/components/tf-modal.js';
import { topBlocker } from '/js/components/overlay-stack.js';
import { ComponentRenderer } from '/js/sdk-runtime/component-renderer.js';
import { defer, inCommit, onRollback, runCommit, rethrowInCommit } from '/js/sdk-runtime/apply-transaction.js';
import { StateStore, UiState } from '/js/sdk-runtime/state-store.js';
import { UiFreshness, toSeq } from '/js/sdk-runtime/ui-freshness.js';
import { actionPerf } from '/js/sdk-runtime/action-perf.js';
import { CollectionPartitions } from '/js/sdk-runtime/collection-store.js';
import { installFoldTable, foldTableInstalled } from '/js/sdk-runtime/collection-query.js';
import { LocalActionExecutor, confirmWithModal, isTruthy } from '/js/sdk-runtime/local-actions.js';
import { resolveAppLayout, applyWorkspaceLayout, setFocusMode } from '/js/lib/addon-workspace.js';
import { setPanelItem } from '/js/lib/addon-navigation.js';
import { mountPerfPanelIfEnabled } from '/js/modules/addon-app-perf-panel.js';
import { bindPanelPalette } from '/js/sdk-runtime/panel-palette.js';
import { ClientCode } from '/js/sdk-runtime/client-host.js';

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
const TAG_SERVER_REPLY     = 0x0133;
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

// How long a panel may take from PanelOpen to its PanelShell: Core's lane
// queue wait (10 s) plus the addon's work on the open (20 s). An open given
// up is closed by its intent (`PanelClose{open_intent}`): its epoch is not
// known before the shell.
const PANEL_OPEN_TIMEOUT_MS = 30000;

// A panel whose content fails to apply is rebuilt (PanelClose + PanelOpen),
// but an addon that sends the same broken content again would loop. Every
// cause goes through `applyFailed`: a Batch the codec refused or whose state
// does not fit, a member that threw, an effect that threw while the commit
// flushed. A component rendered after its commit never fails the panel: the
// renderer shows a placeholder for it (`degrade`). At most one resync per failed epoch,
// the next after a growing pause (0, 500, 1000 ms), and after
// RENDER_RESYNC_LIMIT of them with no successful apply in between the panel
// stops and offers a manual reload. Any later content that applies resets
// the count - a Batch that committed or a single message that rendered -
// except what answers the reopen itself: that is the content that may fail
// again.
const RENDER_RESYNC_LIMIT = 3;
const RENDER_RESYNC_PAUSE_MS = 500;

// ErrorCode of a terminal PanelError (no correlation id): the addon was
// disabled or uninstalled, so no resync will bring the panel back.
const ERROR_ADDON_UNLOADED = 0x1F04;

// How long an action's ack is waited for before its timing is recorded as
// `no_ack`. Its optimistic edits stay: a later server value settles them.
const ACTION_ACK_TIMEOUT_MS = 30000;
// A `stream` lane action may run 120 s after up to 10 s in the queue; its ack
// gets that time plus the transport margin (SPEC §5.3, K14).
const STREAM_ACTION_ACK_TIMEOUT_MS = 150000;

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
      main.innerHTML = `<div class="addon-app-shell"><p class="error">${escapeHtml(I18n.t('addon.panel_missing'))}</p></div>`;
      return;
    }

    main.innerHTML = `
      <div class="addon-app-shell" data-addon="${escapeHtml(addonId)}" data-panel="${escapeHtml(panelId)}">
        <div class="addon-app-loading">${escapeHtml(I18n.t('common.loading'))}</div>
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
      if (showSeq === _showSeq) showError(errorMessage(worded(e)));
      return;
    }
    if (showSeq !== _showSeq) return;
    startSession({ addonId, panelId, wasm, client, itemId: params.itemId });
  },

  unmount() {
    _showSeq += 1;
    teardown();
  },
};

// Opens the panel on a connected client and starts listening to the
// connection's UI stream and its lifecycle.
function startSession({ addonId, panelId, wasm, client, itemId }) {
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
    // The running commit (`commitPanel`) and the ones queued behind it.
    commit: null,
    // True while a commit applies or runs its effects; envelopes wait.
    applying: false,
    waiting: [],
    collections: null,
    executor: null,
    i18n: { locale: null, texts: {} },
    // Actions waiting for their ActionAck: Map<intent string, PendingAck>.
    acks: new Map(),
    // ServerCalls of the client module waiting for their ServerReply:
    // Map<intent string, { intent, onReply, onFailure }>.
    serverCalls: new Map(),
    // Lane of every action the panel declares, as Core keeps it: the
    // declaration read last (shell, then each fragment) wins.
    actionLanes: new Map(),
    // The connection was lost and no shell of the next one arrived yet.
    connectionLost: false,
    // `sendHeldActions` fires waiting Debounces of held handlers into the hold.
    mergingHeld: false,
    // The panel's client module (sdk-runtime/client-host.js).
    clientCode: null,
    // Intent of the pending PanelOpen; null once its shell came or it was
    // given up.
    openIntent: null,
    // Intents of opens given up: every late reply carrying one is ignored.
    abandonedIntents: new Set(),
    // The addon was unloaded (terminal PanelError): no resync any more.
    ended: false,
    // Resyncs caused by render failures (RENDER_RESYNC_LIMIT): how many in a
    // row, whether one is under way for the failed epoch, its pause timer,
    // and whether the panel stopped retrying.
    renderRetry: { count: 0, pending: false, timer: null, stopped: false },
    // The open that produced the current epoch: what answers it never
    // proves a failure gone.
    epochIntent: null,
    // `ctx.onActionSent` / `ctx.onActionOutcome` subscriptions of the
    // current epoch: action id -> Set(cb), intent string -> Set(cb).
    sentListeners: new Map(),
    outcomeListeners: new Map(),
    // Documents the panel's editor opens itself (RichEditor.doc_id).
    docs: null,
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
  setPanelItem(s.ui, itemId);
  s.freshness = new UiFreshness({ resync: () => resync(s) });
  s.collections = _partitions.acquire(collectionPartitionKey(addonId, panelId), () => resync(s));
  s.executor = new LocalActionExecutor(createHost(s));
  s.docs = new PanelDocs({ addonId, panelId, host: createDocsHost(s) });
  s.clientCode = new ClientCode({ addonId, panelId, host: createClientHost(s), codec: wasm });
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
  // Collab rooms greet a handle before the action that opened it is
  // acknowledged, so their frames are listened to from the panel's start.
  startCollabClient(s.wasm, client);
  startKnowledgeClient(s.wasm, client, browserTransport);
  if (s.unsubFrames) s.unsubFrames();
  s.client = client;
  s.unsubFrames = client.addUnsolicitedListener(({ envelope, body }) => {
    if (_session === s && body && body._variant === 'UiChannelEnvelope') handleEnvelope(body.value, envelope?.correlationId);
  });
}

function onLifecycle(s, event) {
  if (_session !== s || !event || s.ended) return;
  if (event.type === 'disconnected') {
    connectionLost(s);
    return;
  }
  if (event.type !== 'open') return;
  // The session started on a live connection, so every `open` is a new
  // connection: its msg_id sequence and epochs start over and Core kept no
  // panel for it.
  s.freshness.beginConnection();
  ApiBinary.client()
    .then((client) => {
      if (_session !== s) return;
      attachClient(s, client);
      resync(s);
    })
    .catch((e) => console.warn('[addon-app] reconnect resync skipped:', errorMessage(e)));
}

// The connection carrying the panel is gone, so is Core's panel: the client
// module ends (K14) before any call it made can wake it, and nothing leaves
// under the old epoch any more, also while the next connection completes its
// handshake (`client.connected` is already true then, and the shell that
// ends `connectionLost` is still to come). The panel stays usable: local
// edits apply and a debounced action is held for the new shell.
function connectionLost(s) {
  s.connectionLost = true;
  s.clientCode.epochEnded();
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
    if (!s.ended) flushForLeave(s);
    const flushed = [...s.acks.values()]
      .filter((pending) => !before.has(pending.intent.toString()))
      .map((pending) => pending.intent);
    _session = null;
    // A pending open is closed by its intent before the request is forgotten.
    const pendingOpen = s.awaitingShell && s.openIntent != null;
    if (pendingOpen) abandonOpen(s);
    s.docs.close();
    s.clientCode.epochEnded();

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
    // A terminal unload can mean revoked access. The next open must
    // not display cached rows while Core checks the new authorization.
    if (s.ended) s.collections.declare([]);
    clearTimeout(s.shellTimer);
    clearTimeout(s.renderRetry.timer);
    dropPendingAcks(s);
    forgetOpenRequest(s);
    if (s.slotManager) s.slotManager.destroy();
    destroyLayout(s);
    if (s.perfPanel) s.perfPanel.close();

    if (!s.ended && !pendingOpen && s.panelEpoch > 0) closePanelAfter(s, flushed);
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
  if (_session !== s || s.ended || s.renderRetry.stopped) return;
  // Inside a commit a resync means the commit cannot hold: it is rolled
  // back, then resynced.
  if (s.commit) {
    s.commit.resync = true;
    return;
  }
  // A resync for any reason replaces one still waiting out its pause.
  clearTimeout(s.renderRetry.timer);
  s.renderRetry.timer = null;
  s.clientCode.epochEnded();
  dropPendingAcks(s);
  s.docs.epochEnded();
  abandonOpen(s);
  s.awaitingShell = true;
  if (!s.client || !s.client.connected) return; // the next `open` resyncs
  if (s.panelEpoch > 0) {
    sendPanelClose(s);
    s.panelEpoch = 0;
  }
  openPanel(s);
}

// Content of the panel failed to apply: resync under the limits of
// RENDER_RESYNC_LIMIT. Inside a commit the commit fails and reports it.
function applyFailed(s) {
  if (_session !== s || s.ended || s.renderRetry.stopped) return;
  if (s.commit) {
    s.commit.failed = true;
    return;
  }
  const retry = s.renderRetry;
  if (retry.pending) return;
  if (retry.count >= RENDER_RESYNC_LIMIT) {
    stopRendering(s);
    return;
  }
  const pause = retry.count === 0 ? 0 : RENDER_RESYNC_PAUSE_MS * 2 ** (retry.count - 1);
  retry.count += 1;
  retry.pending = true;
  if (pause === 0) {
    resync(s);
    return;
  }
  // The failed epoch takes nothing more while it waits.
  s.awaitingShell = true;
  retry.timer = setTimeout(() => {
    retry.timer = null;
    resync(s);
  }, pause);
}

// The panel gave up rebuilding itself: its epoch is closed, nothing more
// applies, and the user may try again.
function stopRendering(s) {
  const retry = s.renderRetry;
  retry.stopped = true;
  clearTimeout(retry.timer);
  retry.timer = null;
  clearTimeout(s.shellTimer);
  s.clientCode.epochEnded();
  dropPendingAcks(s);
  s.docs.epochEnded();
  abandonOpen(s);
  s.awaitingShell = true;
  if (s.client && s.client.connected && s.panelEpoch > 0) sendPanelClose(s);
  s.panelEpoch = 0;
  showError(I18n.t('addon.render_failed'));
  const shell = shellElement();
  if (!shell) return;
  const reload = document.createElement('tf-button');
  reload.setAttribute('variant', 'secondary');
  reload.textContent = I18n.t('connection.btn_reload');
  reload.addEventListener('click', () => {
    if (_session !== s || !retry.stopped) return;
    s.renderRetry = { count: 0, pending: false, timer: null, stopped: false };
    resync(s);
  });
  shell.appendChild(reload);
}

function openPanel(s) {
  // A pending open replaced by this one is closed by its intent.
  abandonOpen(s);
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
    if (_session === s && errorMessage(err).startsWith('protocol error')) showError(errorMessage(worded(err)));
  });
  clearTimeout(s.shellTimer);
  s.shellTimer = setTimeout(() => {
    if (_session !== s || !s.awaitingShell) return;
    abandonOpen(s);
    showError(I18n.t('addon.open_timeout'));
  }, PANEL_OPEN_TIMEOUT_MS);
}

function forgetOpenRequest(s) {
  if (s.openIntent != null && s.client) s.client.pending.delete(s.openIntent.toString());
}

// Gives the pending open up (timeout, teardown, a newer open): Core is told
// by the open's intent, the request is forgotten and any late reply with
// that correlation (shell, PanelError, messages) is ignored. An open whose
// connection is gone needs no close: Core dropped its panels with it.
function abandonOpen(s) {
  if (s.openIntent == null) return;
  const intent = s.openIntent;
  forgetOpenRequest(s);
  s.openIntent = null;
  s.abandonedIntents.add(intent.toString());
  if (s.client && s.client.connected) sendPanelClose(s, intent);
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

// `openIntent` closes an open whose epoch is not known yet (epoch 0).
function sendPanelClose(s, openIntent = null) {
  const intent = s.client.nextCorrelationId();
  const body = openIntent != null
    ? s.wasm.encodeUiPanelClose(s.addonId, s.panelId, 0n, BigInt(openIntent))
    : s.wasm.encodeUiPanelClose(s.addonId, s.panelId, BigInt(s.panelEpoch));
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
// `once` sends now or fails the request: the frame is never kept for the
// next connection.
function sendRequestFrame(s, intent, frame, onFailure, { once = false } = {}) {
  const key = intent.toString();
  s.client.pending.set(key, {
    resolve: ({ body }) => {
      if (_session === s && body && body._variant === 'UiChannelEnvelope') handleEnvelope(body.value, intent);
    },
    reject: (err) => {
      if (_session === s) onFailure(err);
    },
  });
  if (!once) {
    s.client._send(frame);
    return;
  }
  s.client.sendOnce(frame).catch((err) => {
    s.client.pending.delete(key);
    if (_session === s) onFailure(err);
  });
}

function sameSeq(a, b) {
  const x = toSeq(a);
  const y = toSeq(b);
  return x != null && y != null && x === y;
}

function isCurrentEpoch(s, epoch) {
  return epoch == null || !s.panelEpoch || sameSeq(epoch, s.panelEpoch);
}

// `transportCorrelation` is the frame's own correlation id, when known: an
// envelope that cannot be decoded still ends the server call it answers.
function handleEnvelope(bytes, transportCorrelation = null) {
  if (!_session) return;
  const s = _session;
  // A terminal PanelError ended the panel: nothing it sends later applies.
  if (s.ended) return;

  let env;
  try {
    env = s.wasm.decodeUiEnvelope(bytes);
  } catch (e) {
    console.error('[addon-app] decodeUiEnvelope failed:', errorMessage(e), 'bytes:', bytes?.length ?? 0);
    unreadableEnvelope(s, bytes, transportCorrelation);
    return;
  }
  if (!s.freshness.checkSequence(env.msgId)) return;
  // One delivered synchronously by a subscriber or an effect of the commit
  // being applied is checked and applied after it, against its outcome.
  s.waiting.push({ env, bytes });
  if (s.applying) return;
  while (s.waiting.length > 0 && _session === s && !s.ended) {
    const next = s.waiting.shift();
    applyEnvelope(s, next.env, next.bytes);
  }
  s.waiting.length = 0;
}

// An envelope the codec refused. Only a ServerReply whose header names its
// addon, panel and epoch is recognized: it carries no panel state, so skipping it loses nothing but its
// call, which ends as `Protocol`, and the stream order counts it (no gap, no
// resync). Any other message (a SlotContent, a patch) leaves a gap and the
// next message rebuilds the panel: what it carried is lost. Core's outbox
// stream carries correlation 0 outside; the call's id is in the header.
function unreadableEnvelope(s, bytes, transportCorrelation) {
  const head = envelopeHeader(bytes);
  // A reply is recognized only with its whole identity readable and naming
  // this panel: one cut short, or naming another panel or epoch, could be
  // any message, so its msg_id is not taken and the next frame shows the gap.
  if (head.tag !== TAG_SERVER_REPLY || head.msgId == null) return;
  if (head.addonId !== s.addonId || head.panelId !== s.panelId) return;
  if (head.panelEpoch == null || !sameSeq(head.panelEpoch, s.panelEpoch)) return;
  if (!s.freshness.checkSequence(head.msgId)) return;
  const intent = toSeq(transportCorrelation) || head.correlationId;
  const call = intent ? takeServerCall(s, intent.toString()) : null;
  if (call) call.onFailure(true);
}

const HEADER_TEXT = new TextDecoder('utf-8', { fatal: true });

// What the CBOR header of a UI envelope says, read without its payload's
// body: `msgId` (key 2), `correlationId` (key 3), and from the payload (key
// 10, `[tag, body]`) the `tag` and the body's leading `addonId`, `panelId`,
// `panelEpoch` (keys 0-2). A field that cannot be read is null; reading
// stops at the first malformed item.
function envelopeHeader(bytes) {
  const head = { msgId: null, correlationId: null, tag: null, addonId: null, panelId: null, panelEpoch: null };
  if (!(bytes instanceof Uint8Array)) return head;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const r = { at: 0 };
  try {
    const map = cborHead(view, r);
    if (map.major !== 5) return head;
    for (let i = 0n; i < map.value; i += 1n) {
      const key = cborHead(view, r);
      if (key.major !== 0) return head;
      if (key.value === 2n || key.value === 3n) {
        const value = cborHead(view, r);
        if (value.major !== 0) return head;
        if (key.value === 2n) head.msgId = value.value;
        else if (value.value > 0n) head.correlationId = value.value;
      } else if (key.value === 10n) {
        readPayloadHead(view, r, head);
        return head;
      } else {
        cborSkip(view, r);
      }
    }
  } catch {
    // A header that ends early or uses indefinite lengths says no more.
  }
  return head;
}

function readPayloadHead(view, r, head) {
  const pair = cborHead(view, r);
  if (pair.major !== 4 || pair.value !== 2n) return;
  const tag = cborHead(view, r);
  if (tag.major !== 0) return;
  head.tag = Number(tag.value);
  const body = cborHead(view, r);
  if (body.major !== 5) return;
  for (let i = 0n; i < body.value; i += 1n) {
    const key = cborHead(view, r);
    if (key.major !== 0 || key.value > 2n) return;
    if (key.value === 2n) {
      const epoch = cborHead(view, r);
      if (epoch.major === 0) head.panelEpoch = epoch.value;
      return;
    }
    const text = cborHead(view, r);
    if (text.major !== 3) return;
    const end = r.at + Number(text.value);
    if (end > view.byteLength) return;
    const value = HEADER_TEXT.decode(new Uint8Array(view.buffer, view.byteOffset + r.at, Number(text.value)));
    r.at = end;
    if (key.value === 0n) head.addonId = value;
    else head.panelId = value;
  }
}

function cborHead(view, r) {
  const first = view.getUint8(r.at);
  r.at += 1;
  const major = first >> 5;
  const info = first & 0x1f;
  let value;
  if (info < 24) value = BigInt(info);
  else if (info === 24) value = BigInt(view.getUint8(r.at));
  else if (info === 25) value = BigInt(view.getUint16(r.at));
  else if (info === 26) value = BigInt(view.getUint32(r.at));
  else if (info === 27) value = view.getBigUint64(r.at);
  else throw new RangeError('unsupported CBOR length');
  if (info >= 24) r.at += 1 << (info - 24);
  return { major, value };
}

function cborSkip(view, r, depth = 0) {
  if (depth > 16) throw new RangeError('CBOR nested too deep');
  const { major, value } = cborHead(view, r);
  if (major === 2 || major === 3) {
    r.at += Number(value);
    if (r.at > view.byteLength) throw new RangeError('CBOR string past the end');
  } else if (major === 4 || major === 5) {
    const items = major === 5 ? value * 2n : value;
    for (let i = 0n; i < items; i += 1n) cborSkip(view, r, depth + 1);
  } else if (major === 6) {
    cborSkip(view, r, depth + 1);
  }
}

function applyEnvelope(s, env, bytes) {
  const decoded = env.payload;
  if (!decoded) return;
  const corr = toSeq(env.correlationId);
  if (corr != null && s.abandonedIntents.has(corr.toString())) return;
  // Before the render freshness filter: a message the renderer skips still
  // extended Core's declared actions (SPEC §4.3).
  s.clientCode.absorb(decoded, bytes);
  const length = bytes?.length ?? 0;
  const rendered = decoded.tag === TAG_BATCH ? handleBatch(s, env, decoded) : dispatchPayload(s, env, decoded);
  if (rendered) actionPerf.renderApplied(length);
  // A single message that reached the DOM applied (a failing one is logged
  // and renders nothing); a Batch resets the count in `commitPanel`.
  if (rendered && decoded.tag !== TAG_BATCH && !answersOpen(s, env)) s.renderRetry.count = 0;
}

// A Batch (§6.8) carries one envelope for all its members: each member gets
// the envelope's correlation id and freshness basis and goes through the same
// switch, in order. An atomic batch is all-or-nothing (§5.3): the codec has
// already walked its trees (`refused`), its state steps and collection deltas
// are checked against the state it starts from, and then it is applied as one
// commit - a member that throws (a renderer, a slot declaration, a
// subscriber) rolls back everything the batch changed and the panel resyncs.
// Returns true when a member reached the DOM.
function handleBatch(s, env, batch) {
  const members = Array.isArray(batch.members)
    ? batch.members.filter((m) => m && typeof m === 'object' && m.tag !== TAG_BATCH)
    : [];
  if (batch.atomic !== true) {
    let rendered = false;
    for (const member of members) {
      if (_session !== s) break;
      if (dispatchPayload(s, env, member)) rendered = true;
    }
    return rendered;
  }
  const shells = members.filter((m) => m.tag === TAG_PANEL_SHELL
    && (!m.addonId || m.addonId === s.addonId) && (!m.panelId || m.panelId === s.panelId));
  const verdict = shells.length > 0
    ? checkShellBatch(s, env, members, shells)
    : checkBatch(s, env, members);
  if (verdict === 'drop') return false;
  // The answer to the reopen came: whatever it does now is a new attempt.
  if (shells.length > 0) s.renderRetry.pending = false;
  if (verdict === 'reject' || typeof batch.refused === 'string') {
    console.warn('[addon-app] atomic batch rejected; resyncing the panel:', batch.refused ?? 'state does not fit');
    applyFailed(s);
    return false;
  }
  // The rest of a shell batch was checked against the state its shell
  // creates, so the shell goes first.
  const ordered = shells.length === 1 ? [shells[0], ...members.filter((m) => m !== shells[0])] : members;
  let rendered = false;
  const committed = commitPanel(s, () => {
    for (const member of ordered) {
      if (dispatchPayload(s, env, member)) rendered = true;
    }
  }, env);
  return committed && rendered;
}

// Runs `apply` as one commit (apply-transaction.js): state is journaled,
// new DOM is built detached and every effect waits in the commit's queue. A
// failure restores the state, frees what was built, drops the queue and
// resyncs; success runs the queue in order. An effect that throws then has
// left the panel half-applied: it resyncs too. Envelopes that arrive while
// a commit applies or flushes wait for it (`handleEnvelope`). Returns true
// when it committed.
function commitPanel(s, apply, env = null) {
  const commit = { resync: false, failed: false };
  s.commit = commit;
  s.applying = true;
  try {
    let tx;
    try {
      tx = runCommit(apply);
    } finally {
      s.commit = null;
    }
    const failed = tx.error != null || commit.failed;
    const error = tx.error ?? (failed || commit.resync ? new Error('a member asked for a resync') : null);
    if (error) {
      console.warn('[addon-app] batch rolled back; resyncing the panel:', errorMessage(error));
      try {
        tx.rollback();
      } finally {
        if (failed) applyFailed(s);
        else resync(s);
      }
      return false;
    }
    const failure = tx.flush();
    if (failure) {
      console.warn('[addon-app] a committed batch failed to apply; resyncing the panel:', errorMessage(failure));
      applyFailed(s);
    } else if (env && !answersOpen(s, env)) {
      s.renderRetry.count = 0;
    }
    return true;
  } finally {
    s.applying = false;
  }
}

// The envelope is part of the answer to the open of the current epoch.
function answersOpen(s, env) {
  return s.epochIntent != null
    && (sameSeq(env.correlationId, s.epochIntent) || sameSeq(env.basisSeq, s.epochIntent));
}

// An atomic Batch that carries the panel's shell (the answer to a PanelOpen
// may be `PanelShell` + `StateSnapshot` + deltas) is checked against the
// state that shell will create, not against the current one: a temporary
// store seeded with its `initial_state` as revision 0 (without the persisted
// `__ui`), a fresh freshness gate, and the collections as the shell's
// declarations leave them, cursors kept.
// 'apply', 'reject' (resync) or 'drop' (an answer to an open given up or
// replaced - its intent is not the pending one - or of an epoch this
// connection already had).
function checkShellBatch(s, env, members, shells) {
  if (shells.length > 1) return 'reject';
  const shell = shells[0];
  if (s.awaitingShell && !sameSeq(env.correlationId, s.openIntent)) return 'drop';
  // A shell of an epoch this connection already had is late or replayed.
  if (!s.freshness.admitsShellEpoch(shell.panelEpoch)) return 'drop';
  const epoch = shell.panelEpoch;
  const ui = new UiState({ storage: null });
  const store = new StateStore({ addon_id: s.addonId, panel_id: s.panelId, panel_epoch: epoch, ui });
  try {
    if (shell.initialState) {
      const seeded = store.applySnapshot({
        entries: shell.initialState, state_revision: 0, truncated: false, panel_epoch: epoch,
      });
      if (!seeded) return 'reject';
    }
    const freshness = new UiFreshness({ resync: () => {} });
    const basis = env.basisSeq;
    const steps = [];
    const deltas = [];
    for (const m of members) {
      if (m === shell) continue;
      if ((m.addonId && m.addonId !== s.addonId) || (m.panelId && m.panelId !== s.panelId)) return 'reject';
      if (m.panelEpoch != null && !sameSeq(m.panelEpoch, epoch)) return 'reject';
      collectStateStep(m, basis, freshness, steps, deltas);
    }
    if (steps.length > 0 && !store.canApplyAll(steps)) return 'reject';
    if (deltas.length > 0 && !s.collections.canApplyAll(deltas, shell.collections ?? [])) return 'reject';
    return 'apply';
  } catch (e) {
    console.warn('[addon-app] shell batch check failed:', errorMessage(e));
    return 'reject';
  } finally {
    store.destroy();
    ui.dispose();
  }
}

// Adds what member `m` would write to the state and collection checks.
function collectStateStep(m, basis, freshness, steps, deltas) {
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
        ops: freshness.filterOps(m.ops, basis),
      });
      break;
    case TAG_SLOT_CONTENT:
      // Its overlay writes the same state, between the patches around it;
      // content the freshness gate drops writes nothing.
      if (m.stateOverlay && freshness.admitSlot(m.slotId, basis)) {
        steps.push({ kind: 'overlay', entries: freshness.filterEntries(m.stateOverlay, basis) });
      }
      break;
    case TAG_COLLECTION_DELTA:
      deltas.push(m);
      break;
    default:
      break;
  }
}

// 'apply', 'reject' (a member would fail: resync) or 'drop' (the batch is
// for another panel or an older epoch, or the panel is reopening - its
// shell rebuilds everything, so nothing of the batch may land half-way).
function checkBatch(s, env, members) {
  if (s.awaitingShell || !s.store) return 'drop';
  const basis = env.basisSeq;
  const steps = [];
  const deltas = [];
  // The members' touches go to a copy: a Batch skipped or refused here
  // marks nothing, the applied one marks them again inside its commit.
  const freshness = s.freshness.fork();
  for (const m of members) {
    if ((m.addonId && m.addonId !== s.addonId) || (m.panelId && m.panelId !== s.panelId)) return 'drop';
    if (!isCurrentEpoch(s, m.panelEpoch)) return 'drop';
    collectStateStep(m, basis, freshness, steps, deltas);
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
  if (decoded.tag === TAG_SERVER_REPLY) {
    handleServerReply(s, env.correlationId, decoded);
    return false;
  }
  if (decoded.tag === TAG_PANEL_SHELL) {
    // While waiting for our own PanelOpen, a shell answering an older open is
    // already superseded; outside a resync an action may re-shell the panel.
    const own = sameSeq(env.correlationId, s.openIntent) || !toSeq(env.correlationId);
    if (s.awaitingShell && !own) return false;
    // Within one connection a shell's epoch rises strictly: Core registers
    // one shell per epoch, so an equal one is a replay.
    if (!s.freshness.admitsShellEpoch(decoded.panelEpoch)) return false;
    s.awaitingShell = false;
    s.connectionLost = false;
    clearTimeout(s.shellTimer);
    forgetOpenRequest(s);
    s.epochIntent = own ? s.openIntent ?? toSeq(env.correlationId) : null;
    s.openIntent = null;
    // A new epoch: its own failure may resync again.
    s.renderRetry.pending = false;
    s.freshness.reset();
    s.freshness.noteEpoch(decoded.panelEpoch);
    s.actionLanes = new Map(decoded.actionLanes ?? []);
    // A shell alone is a commit of its own: a panel that cannot be built
    // keeps the previous one and resyncs.
    if (s.commit) handlePanelShell(decoded);
    else commitPanel(s, () => handlePanelShell(decoded));
    return false;
  }
  if (decoded.tag === TAG_PANEL_ERROR) {
    const correlated = !!toSeq(env.correlationId);
    // The answer to an older open: the pending one decides.
    if (correlated && !sameSeq(env.correlationId, s.openIntent)) return false;
    const text = wireRevRefusalText(decoded.message) ?? sentenceOf(decoded.message || 'panel error', 'Panel');
    if (!correlated && decoded.code != null && Number(decoded.code) === ERROR_ADDON_UNLOADED) {
      endPanelSession(s, text);
      return false;
    }
    clearTimeout(s.shellTimer);
    showError(text);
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
      // Core extends the panel's actions with every fragment it sent, shown
      // or not; the declaration read last sets an action's lane.
      for (const [actionId, lane] of decoded.actionLanes ?? []) s.actionLanes.set(actionId, lane);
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
        rethrowInCommit(e);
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
      // A command acts on the page: only one of a committed message runs.
      if (decoded.command) {
        const target = commandTarget(s, decoded.command);
        defer(() => s.executor.runCommand(decoded.command, target));
      }
      return false;
    default:
      return false;
  }
}

// Builds the panel of a new shell beside the current one, always inside a
// commit (`commitPanel`): the new store, renderer and slots work on a
// detached tree while the previous panel stays live and untouched. Once the
// commit holds, the new tree takes the previous one's place; a rollback only
// frees what was built and puts the session's references back.
function handlePanelShell(decoded) {
  const s = _session;
  if (!s) return;
  const shell = shellElement();
  if (!shell) return;
  s.panelEpoch = decoded.panelEpoch;

  const prev = {
    store: s.store,
    renderer: s.renderer,
    slotManager: s.slotManager,
    layoutEl: s.layoutEl,
    i18n: s.i18n,
    unsubPatchRejected: s.unsubPatchRejected,
  };
  // Read while the previous DOM is live: the rebuilt shell draws every
  // overlay open.
  const keptVisibility = localSlotVisibility(s);
  const stage = document.createElement('div');
  s.layoutEl = null;
  s.slotManager = null;
  s.unsubPatchRejected = null;

  onRollback(() => {
    if (s.slotManager) s.slotManager.destroy();
    destroyLayout(s);
    if (s.unsubPatchRejected) s.unsubPatchRejected();
    if (s.store && s.store !== prev.store) s.store.destroy();
    s.store = prev.store;
    s.renderer = prev.renderer;
    s.slotManager = prev.slotManager;
    s.layoutEl = prev.layoutEl;
    s.i18n = prev.i18n;
    s.unsubPatchRejected = prev.unsubPatchRejected;
  });
  // The first effect of the commit: everything a later member's effect
  // touches (its slot, the documents' editor) is live by then.
  defer(() => {
    // Requests of the documents and `ctx.onActionSent` / `onActionOutcome`
    // subscriptions belong to the previous epoch.
    s.docs.epochEnded();
    s.sentListeners.clear();
    s.outcomeListeners.clear();
    if (prev.unsubPatchRejected) prev.unsubPatchRejected();
    if (prev.slotManager) prev.slotManager.destroy();
    destroyLayout({ layoutEl: prev.layoutEl }, prev.renderer);
    if (prev.store) prev.store.destroy();
    shell.replaceChildren(...stage.childNodes);
    // Dynamic containers that appear later (an overlay opened) register
    // through the observer; what the commit built is registered already.
    s.slotManager.watch(shell);
  });
  buildPanelShell(s, decoded, stage);
  // At the shell's place in the commit: its initial commands, palette and
  // the documents' recovery come before what later members of its Batch do.
  const commands = (decoded.initialCommands ?? []).map((command) => [command, commandTarget(s, command)]);
  // A new instance has no previous dialog content. Its shell owns the initial visibility.
  const clientSlots = new Set((decoded.slots ?? []).filter((slot) => slot.owner === 'client').map((slot) => slot.id));
  const kept = [...keptVisibility].map(([slotId, shown]) => [
    slotId, shown, { el: clientSlots.has(slotId) ? null : registeredSlot(s, slotId) },
  ]);
  defer(() => finishPanelShell(s, decoded, shell, commands, kept));
}

function buildPanelShell(s, decoded, stage) {
  // `__ui` survives the shell: stored values load once, defaults fill only
  // what is still empty. Only values of their declared shape are kept.
  s.ui.attachPersistence(
    uiPersistKey(s.addonId, s.panelId), decoded.ui?.persist ?? [], decoded.ui?.persistShapes ?? []
  );
  s.ui.applyDefaults(decoded.ui?.defaults ?? []);
  s.collections.declare(decoded.collections ?? []);
  s.collections.clearStalls();
  s.i18n = {
    locale: decoded.i18n?.locale ?? (navigator.language || 'en'),
    texts: decoded.i18n?.texts ?? {},
  };

  s.store = new StateStore({
    addon_id: s.addonId,
    panel_id: s.panelId,
    panel_epoch: decoded.panelEpoch,
    ui: s.ui,
  });
  // The store refused a patch, so its state no longer matches the addon's.
  s.unsubPatchRejected = s.store.onPatchRejected(() => resync(s));
  validateSlotDecls(decoded.slots ?? []);

  if (decoded.initialState) {
    const seeded = s.store.applySnapshot({
      entries: decoded.initialState,
      state_revision: 0,
      truncated: false,
      panel_epoch: decoded.panelEpoch,
    });
    if (!seeded) throw new Error('PanelShell.initial_state does not apply');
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

  s.renderer = new ComponentRenderer({
    store: s.store,
    eventDispatcher,
    locale: navigator.language,
    runLocal: (handler, eventDetail, opts) => runPanelLocal(s, handler, eventDetail, opts),
    collections: s.collections,
    i18n: s.i18n,
    templates: decoded.templates ?? [],
    resyncPanel: () => resync(s),
    degrade: true,
    slotTrees: {
      adopt: (el, into) => s.slotManager?.adoptTree(el, into),
      release: (el) => s.slotManager?.releaseTree(el),
      degraded: (el) => s.slotManager?.degradedTree(el) ?? false,
    },
    docs: committedDocs(s.docs),
    onActionSent: (actionId, cb) => subscribeActionSent(s, actionId, cb),
    onActionOutcome: (intent, cb) => subscribeActionOutcome(s, intent, cb),
  });
  // Derived collections read their bound conditions from this shell's store.
  s.collections.bindValues(s.store);

  // The registry exists before anything renders: a template the layout
  // instantiates while it renders (a tab active in initial_state) is adopted
  // into it, and the later members of the shell's Batch find its slots.
  s.slotManager = new SlotManager({
    store: s.store,
    componentRenderer: s.renderer,
    overlaySlots: (decoded.slots ?? []).filter(isOverlaySlot),
  });
  if (decoded.layout) {
    s.layoutEl = s.renderer.render(decoded.layout);
    stage.appendChild(s.layoutEl);
  }
  for (const slotDecl of decoded.slots ?? []) {
    // Overlay slots (modal/drawer/sheet/popover or Hidden) are filled by an
    // overlay renderer that creates its own dynamic data-slot-id container
    // inside the host slot. Creating a static container here would shadow
    // that dynamic one (same id) and SlotManager would ignore the real one,
    // dropping the overlay body/footer outside the dialog. The manager
    // applies the declared default inside the dynamic container instead.
    if (isOverlaySlot(slotDecl)) continue;

    let slotEl = s.slotManager.findWithin(stage, slotDecl.id);
    // If layout didn't render a slot placeholder, create one and append
    // to the shell. This is the normal case - the layout contains nav
    // chrome, and slots hold the panel content below it.
    if (!slotEl) {
      slotEl = document.createElement('div');
      slotEl.setAttribute('data-slot-id', slotDecl.id);
      slotEl.classList.add('addon-slot');
      stage.appendChild(slotEl);
    }
    s.slotManager.registerSlot(slotDecl.id, slotEl, slotDecl);
  }

  // Dynamic data-slot-id containers the overlay renderers drew (modal /
  // drawer / sheet / popover body+footer) take their content within this
  // commit; the observer picks up the ones that appear later.
  s.slotManager.registerWithin(stage);
}

// Every declared slot, overlay ones included, is a valid declaration with an
// id of its own: a refused one fails the shell's commit.
function validateSlotDecls(decls) {
  const ids = new Set();
  for (const decl of decls) {
    const id = decl && typeof decl === 'object' ? decl.id : undefined;
    if (typeof id !== 'string' || id.length === 0) throw new TypeError('PanelShell: a slot without an id');
    if (ids.has(id)) throw new TypeError(`PanelShell: slot "${id}" declared twice`);
    ids.add(id);
    parseSlotDecl(decl);
  }
}

// The panel's DOM starts nothing while its content is not the committed
// one: during a commit and until the shell of a resync arrives (§6.8).
function panelInert(s) {
  return s.commit !== null || s.awaitingShell;
}

// The documents an editor binds are bound once the commit that rendered it
// holds (`defer`); an editor of a rolled-back render never binds, and the
// panel's current editor stays bound meanwhile. A state change inside a
// commit re-evaluates the documents only once the commit holds, from the
// committed state: a rolled-back one asks Core for nothing and hides nothing.
function committedDocs(docs) {
  return {
    bindEditor(config) {
      let binding = null;
      let disposed = false;
      defer(() => {
        if (!disposed) binding = docs.bindEditor(config);
      });
      return {
        update: () => defer(() => binding?.update()),
        resumePending: () => defer(() => binding?.resumePending()),
        retry: () => defer(() => binding?.retry()),
        dispose: () => {
          disposed = true;
          binding?.dispose();
        },
      };
    },
  };
}

// What only a committed shell does: the palette and shortcuts it declares,
// its initial commands, the documents' recovery and the actions held for it.
function finishPanelShell(s, decoded, shell, commands, keptVisibility) {
  if (s.unbindPalette) s.unbindPalette();
  s.unbindPalette = bindPanelPalette(`panel:${s.addonId}/${s.panelId}`, runnablePalette(decoded), {
    renderStore: () => s.renderer.renderStore,
    store: () => s.store,
    collections: s.collections,
    run: (handler, opts) => runPanelLocal(s, handler, null, opts),
    send: (actionId, params, { onOutcome } = {}) => sendAction(s.addonId, s.panelId, s.panelEpoch, actionId, params, { onOutcome }),
  });
  if (!s.unlistenModalClose) s.unlistenModalClose = listenModalClose(s, shell);
  if (s.unbindShortcuts) s.unbindShortcuts();
  s.unbindShortcuts = bindShortcuts(s, decoded.shortcuts ?? []);

  runInitialCommands(s, commands, keptVisibility);
  s.docs.shellApplied();
  s.clientCode.shellApplied(decoded);
  sendHeldActions(s);

  if (!s.shown) {
    s.shown = true;
    actionPerf.panelShown();
  }
}

// A shell whose client module was not admitted (`client_unavailable`, K9)
// lists no palette command that would only answer "unavailable".
function runnablePalette(decoded) {
  const palette = decoded.palette ?? null;
  if (!palette || decoded.clientUnavailable === undefined || !Array.isArray(palette.commands)) return palette;
  return { ...palette, commands: palette.commands.filter((command) => !usesClientHandler(command.handler)) };
}

function usesClientHandler(node, depth = 0) {
  if (!node || typeof node !== 'object' || depth > 64) return false;
  if (Array.isArray(node)) return node.some((item) => usesClientHandler(item, depth + 1));
  if (node.kind === 'client' && typeof node.handler === 'string') return true;
  return Object.values(node).some((value) => usesClientHandler(value, depth + 1));
}

function runPanelLocal(s, handler, eventDetail = null, opts = {}) {
  if (!handler) return Promise.resolve();
  actionPerf.interaction(handler.kind === 'backend' ? 'backend' : 'local');
  return s.executor.run(handler, eventDetail, opts);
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
  for (const [command, target] of commands) {
    if (first || VISIBILITY_COMMANDS.has(command?.kind)) s.executor.runCommand(command, target);
  }
  for (const [slotId, shown, target] of keptVisibility) {
    if (target.el) setSlotShown(s, slotId, shown, target);
    else s.localSlots.delete(slotId);
  }
}

// The container a visibility command acts on, bound when the command is
// queued: inside a commit the registry already follows later members, and
// one of them may replace the slot - the command still acts on the
// container the messages before it left, as when applied one by one. The
// binding is `{ el }`; `el` null means there was none, and the command then
// acts on nothing, not on a container a later member creates.
function commandTarget(s, command) {
  return VISIBILITY_COMMANDS.has(command?.kind) ? { el: registeredSlot(s, command.slot_id) } : null;
}

function registeredSlot(s, slotId) {
  return s.slotManager?.getSlotElement(slotId) ?? null;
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
    if (accepted !== true && inCommit()) throw new Error('state snapshot refused');
    return accepted === true && !decoded.truncated;
  } catch (e) {
    rethrowInCommit(e);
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
    const applied = s.store.applyPatch({
      base_revision: decoded.baseRevision,
      new_revision: decoded.newRevision,
      ops: s.freshness.filterOps(decoded.ops, basis),
      panel_epoch: decoded.panelEpoch,
      basis,
    }) === true;
    // A refused patch leaves the state the rest of the commit assumed.
    if (!applied && inCommit()) throw new Error('state patch refused');
    return applied;
  } catch (e) {
    rethrowInCommit(e);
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
  return registeredSlot(s, slotId) || findByAttr(shellElement(), 'data-slot-id', slotId);
}

// A modal slot lives inside the tf-modal its overlay renderer created: showing
// the slot opens the dialog. Any other slot shows and hides as a block.
// `target` is the binding of a queued command (`commandTarget`); without one
// the slot is looked up now.
function setSlotShown(s, slotId, show, target = null) {
  const el = target ? target.el : slotElement(s, slotId);
  if (!el) return;
  const modal = el.closest('tf-modal');
  if (modal) {
    if (show) modal.setAttribute('open', '');
    else modal.removeAttribute('open');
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

// The panel as PanelDocs (lib/collab/doc-panel.js) sees it.
function createDocsHost(s) {
  return {
    epoch: () => s.panelEpoch,
    connected: () => _session === s && !!s.client && s.client.connected && !s.awaitingShell,
    sendAction: (actionId, params, { onOutcome } = {}) => (_session === s
      ? sendAction(s.addonId, s.panelId, s.panelEpoch, actionId, params, { onOutcome, quiet: true })
      : null),
    uiValues: (paths) => s.ui.valuesFor(paths),
    onActionSent: (actionId, cb) => subscribeActionSent(s, actionId, cb),
    onActionOutcome: (intent, cb) => subscribeActionOutcome(s, intent, cb),
  };
}

// A terminal PanelError (`AddonUnloaded`): the addon is gone, so the panel
// shows the error and never resyncs; its documents without unsaved changes
// are closed, the rest stay for the session.
function endPanelSession(s, text) {
  if (_session !== s) return;
  s.ended = true;
  teardown();
  showError(text);
}

function createHost(s) {
  return {
    get store() {
      return s.store;
    },
    inert: () => panelInert(s),
    recordLocalTouch: (touches) => {
      for (const slotId of touches.slots ?? []) s.localSlots.add(slotId);
      s.freshness.recordLocalTouch(touches, inFlightIntents(s));
    },
    sendAction: (handler, detail, opts) => sendHandlerAction(s, handler, detail, opts),
    captureIncludeState: (handler) => s.ui.valuesFor(handler.include_state ?? []),
    clientToken: () => s.clientCode.token,
    dispatchClient: (handler, detail, state, token, paintPending) =>
      s.clientCode.dispatch(handler, detail, state, token, paintPending),
    showSlot: (slotId, target) => setSlotShown(s, slotId, true, target),
    hideSlot: (slotId, target) => setSlotShown(s, slotId, false, target),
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

// Intents whose messages may still arrive: actions waiting for their ack
// and server calls waiting for their reply.
function inFlightIntents(s) {
  return [...s.acks.values(), ...s.serverCalls.values()].map((pending) => pending.intent);
}

// The panel as the client module host (sdk-runtime/client-host.js) sees it.
function createClientHost(s) {
  return {
    captureIncludeState: (handler) => s.ui.valuesFor(handler.include_state ?? []),
    store: () => s.store,
    renderStore: () => s.renderer?.renderStore ?? s.store,
    collection: (id) => s.collections.get(id),
    i18n: () => s.i18n,
    locale: () => s.i18n.locale ?? (navigator.language || 'en'),
    visible: () => _session === s,
    recordLocalTouch: (touches) => {
      for (const slotId of touches.slots ?? []) s.localSlots.add(slotId);
      s.freshness.recordLocalTouch(touches, inFlightIntents(s));
    },
    renderSlot: (slotId, fragment) => {
      if (s.slotManager) s.slotManager.handleSlotContent({ slot_id: slotId, fragment, state_overlay: null, basis: null });
    },
    clearSlot: (slotId) => {
      if (s.slotManager) s.slotManager.handleSlotClear({ slot_id: slotId });
    },
    showSlot: (slotId) => setSlotShown(s, slotId, true),
    hideSlot: (slotId) => setSlotShown(s, slotId, false),
    runCommand: (command) => s.executor.runCommand(command, commandTarget(s, command)),
    runLocal: (handler) => s.executor.run(handler, null),
    sendServerCall: (call, callbacks) => sendServerCall(s, call, callbacks),
    cancelRead: (intent) => {
      // Teardown detaches the UI before ending the module. Its pending
      // intent still belongs to this connection until abandonment.
      if (!s.client?.connected || s.connectionLost || !s.serverCalls.has(intent.toString())) return;
      // A late cancellation must never follow the caller onto a new
      // connection. Only the original reply settles the read intent.
      try {
        const body = s.wasm.encodeUiCancelRead(s.addonId, s.panelId, BigInt(s.panelEpoch), BigInt(intent));
        const frame = encodeRequestFrame(s, s.client.nextCorrelationId(), body);
        s.client.sendOnce(frame).catch(() => {});
      } catch (e) {
        console.warn('[addon-app] read cancellation failed', errorMessage(e));
      }
    },
    abandonServerCall: (intent) => {
      if (intent != null) takeServerCall(s, intent.toString());
    },
    toast: (key, tone) => toast(I18n.t(key), tone),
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
  if (debounced && (s.mergingHeld || s.awaitingShell || s.connectionLost || !s.client || !s.client.connected)) {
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
    lane: handler.lane,
    onOutcome,
  });
}

// Sends the debounced actions held while the panel reopened, oldest first,
// now that the shell gave the panel its epoch.
function sendHeldActions(s) {
  if (_session !== s || s.awaitingShell || s.heldActions.size === 0) return;
  // A Debounce of a held handler still waiting carries a newer edit of it:
  // it fires into the hold now, so the handler leaves once, with the newest
  // edit and the include_state of that trigger, instead of the held edit
  // now and the newer one when its timer runs out.
  s.mergingHeld = true;
  try {
    s.executor.flush(new Set(s.heldActions.keys()));
  } finally {
    s.mergingHeld = false;
  }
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

// A key meant for a layer above the panel: any shown dialog, modal window or
// update prompt (the overlay stack's blocker), or a window or a popup menu the
// key comes from (a closed one takes no key). An inline menu is part of the
// panel. The panel's listener may run before theirs.
function aboveThePanel(e) {
  if (topBlocker()) return true;
  const path = typeof e.composedPath === 'function' ? e.composedPath() : [e.target];
  return path.some((n) => n?.localName === 'tf-window'
    || (n?.localName === 'tf-menu' && !n.classList.contains('tf-menu--inline')));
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
    if (!inPanel || aboveThePanel(e)) return;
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
  return ApiBinary.jwtSubject();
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
  edits = [], slotId = null, optimistic = [], onOutcome = null, quiet = false, lane = null,
} = {}) {
  const s = _session;
  if (!s) return null;
  if (!s.client || !s.client.connected || s.awaitingShell || s.connectionLost) {
    if (!quiet) toast(I18n.t('addon.action_not_sent'), 'warning');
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
    // The caller's `onOutcome`, then the `ctx.onActionOutcome` subscribers.
    onOutcome: (outcome) => {
      reportOutcome(onOutcome, outcome);
      notifyActionOutcome(s, key, outcome);
    },
  };
  s.acks.set(key, pending);
  // Before the frame leaves, so no outcome can overtake the notice.
  notifyActionSent(s, actionId, intent, panelEpoch);
  pending.timer = setTimeout(() => {
    if (takePendingAck(s, key)) {
      actionPerf.ackAction(pending.perfToken, 'no_ack');
      reportOutcome(pending.onOutcome, { status: 'no_ack', errorCode: null, superseded: false, failed: false, hardLimit: false });
    }
  }, (s.actionLanes.get(actionId) ?? lane) === 'stream' ? STREAM_ACTION_ACK_TIMEOUT_MS : ACTION_ACK_TIMEOUT_MS);
  sendRequestFrame(s, intent, frame, (err) => onActionFailure(s, key, err));
  return intent;
}

// `ctx.onActionSent(actionId, cb)`: cb hears `{ intent, panelEpoch }` of
// every call of that action sent in the current epoch.
function subscribeActionSent(s, actionId, cb) {
  let set = s.sentListeners.get(actionId);
  if (!set) {
    set = new Set();
    s.sentListeners.set(actionId, set);
  }
  set.add(cb);
  return () => set.delete(cb);
}

// `ctx.onActionOutcome(intent, cb)`: cb hears how that one call ended (ack,
// `no_ack` after the timeout, a transport or protocol failure).
function subscribeActionOutcome(s, intent, cb) {
  const key = String(intent);
  let set = s.outcomeListeners.get(key);
  if (!set) {
    set = new Set();
    s.outcomeListeners.set(key, set);
  }
  set.add(cb);
  return () => set.delete(cb);
}

function notifyActionSent(s, actionId, intent, panelEpoch) {
  const set = s.sentListeners.get(actionId);
  if (!set) return;
  for (const cb of [...set]) {
    try {
      cb({ intent, panelEpoch });
    } catch (e) {
      console.error('[addon-app] action sent listener failed:', errorMessage(e));
    }
  }
}

function notifyActionOutcome(s, key, outcome) {
  const set = s.outcomeListeners.get(key);
  if (!set) return;
  s.outcomeListeners.delete(key);
  for (const cb of set) reportOutcome(cb, outcome);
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

// The epoch ends: no outcome is reported, and every `ctx.onActionSent` /
// `onActionOutcome` subscription of it goes too.
function dropPendingAcks(s) {
  for (const key of [...s.acks.keys()]) {
    const pending = takePendingAck(s, key);
    actionPerf.ackAction(pending.perfToken, 'no_ack');
  }
  for (const key of [...s.serverCalls.keys()]) takeServerCall(s, key);
  s.sentListeners.clear();
  s.outcomeListeners.clear();
}

// A ServerCall of the client module (SPEC §5.1). Its intent is the frame's
// correlation id; it raises no touch, since only its reply wakes the module,
// which then writes what it decides. Returns the intent, or null when the
// panel cannot send now (the module learns `Disconnected`).
function sendServerCall(s, { name, args, key, userGesture }, { onReply, onFailure }) {
  if (_session !== s || !s.client || !s.client.connected || s.awaitingShell || s.connectionLost) return null;
  const intent = s.client.nextCorrelationId();
  let frame;
  try {
    const body = s.wasm.encodeUiServerCall(
      s.addonId, s.panelId, BigInt(s.panelEpoch), name, args, key ?? undefined, userGesture === true,
    );
    frame = encodeRequestFrame(s, intent, body);
  } catch (e) {
    console.error('[addon-app] server call', name, 'not encoded:', errorMessage(e));
    return null;
  }
  const callKey = intent.toString();
  s.serverCalls.set(callKey, { intent, onReply, onFailure });
  s.freshness.recordIntent(intent, {});
  // Never queued for the next connection: a ServerCall runs at most once,
  // and a frame the transport could not write ends the call now.
  sendRequestFrame(s, intent, frame, (err) => {
    // The transport failing every request at once is a lost connection: the
    // module ends first and abandons its calls, so none wakes it. Only one
    // frame failing on a live connection ends that call as Disconnected.
    if (!s.client.connected) connectionLost(s);
    const pending = takeServerCall(s, callKey);
    if (pending) pending.onFailure(errorMessage(err).startsWith('protocol error'));
  }, { once: true });
  return intent;
}

// Ends the call `key`: its intent settles, a later reply finds nothing.
function takeServerCall(s, key) {
  const pending = s.serverCalls.get(key);
  if (!pending) return null;
  s.serverCalls.delete(key);
  if (s.client) s.client.pending.delete(key);
  s.freshness.intentSettled(pending.intent);
  return pending;
}

function handleServerReply(s, correlationId, reply) {
  const intent = toSeq(correlationId);
  const pending = intent == null ? null : takeServerCall(s, intent.toString());
  if (pending) pending.onReply(reply);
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
  const retryAfterMs = ack.retryAfterMs == null ? null : Number(ack.retryAfterMs);
  reportOutcome(pending.onOutcome, {
    status: ack.status,
    errorCode,
    superseded,
    failed,
    hardLimit: failed && isHardLimitCode(errorCode),
    retryAfterMs,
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
    const fold = technicalDetails(message);
    if (fold) shell.appendChild(fold);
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
