// =============================================================================
// File: sdk-runtime/client-host.js
// Purpose: The browser host of an addon client module (SPEC §4, K11, K14).
// `ClientCode` belongs to one addon panel session: it keeps the panel's
// declared-actions mirror (every accepted envelope of the epoch, before the
// render freshness filter), creates the client instance of each shell that
// carries `client`, and delivers `Handler::Client` events to it. An instance
// goes fetching -> compiling -> initializing -> ready, or ends failed,
// trapped or destroyed; events wait for `init` in a queue of 16, the
// renderer never waits. Every entry into the module is one segment: fuel is
// set before it, its effects are applied together after it, and a trap, a
// fuel or memory overrun or three slow segments in a row disable the module
// (`trapped`). Server calls of the module are tasks with the K14 states
// queued / sent / dropped / done / abandoned, ended exactly once by their
// reply, a protocol failure, the watchdog or the end of the instance.
// Example:
//   const code = new ClientCode({ addonId, panelId, host, codec });
//   code.absorb(env.payload, bytes);       // every envelope, in order
//   code.shellApplied(shell);              // after a shell is on screen
//   code.dispatch(handler, detail, state); // a Handler::Client event
//   code.epochEnded();                     // resync, PanelReset, teardown
// =============================================================================
//
// The host (addon-app.js; a fake in tests):
//   captureIncludeState(handler) __ui snapshot of the shell event
//   store()                     StateStore of the current shell
//   renderStore()               the store the renderers read (it resolves
//                               collection references in query conditions)
//   collection(id)              the panel's collection `id`
//   i18n()                      { locale, texts } of the shell
//   locale()                    page locale handed to `init`
//   visible()                   the panel is on screen (instance eviction)
//   recordLocalTouch(touches)   a client write / visibility change
//   renderSlot(slotId, fragment) / clearSlot(slotId)
//   showSlot(slotId) / hideSlot(slotId)
//   runCommand(command) / runLocal(handler)
//   sendServerCall(call, { onReply(reply), onFailure(protocolError) })
//                               -> intent, or null when nothing was sent
//   cancelRead(intent)          ask Core to stop a supersedable read
//   abandonServerCall(intent)   the call is given up: its intent settles
//                               and a later reply is ignored
//   toast(key, tone)            an `addon.*` notice

import {
  CLIENT_FUEL_PER_SEGMENT, SLOW_SEGMENT_MS, SLOW_SEGMENTS_TO_TRAP, MAX_INSTANCES_PER_PAGE,
  MAX_QUEUED_EVENTS, MAX_CHAINED_WATCH_WAKES, KEPT_FINISHED_CALLS, SERVER_CALL_WATCHDOG_MS, STREAM_SERVER_CALL_WATCHDOG_MS,
  CLIENT_FN_EXPORT_PREFIX, FN_RC_OK, OUTCOME, WAKE_REPLY, WAKE_TIMER, WAKE_WATCH, LANE_STREAM,
} from './client-limits.js';
import { createImports } from './client-imports.js';
import { loadClientModule } from './client-module-loader.js';
import { actionPerf } from './action-perf.js';

const TAG_PANEL_SHELL = 0x0102;
const TAG_SLOT_CONTENT = 0x0110;
const TAG_BATCH = 0x0160;

// ErrorCode numbers the outcome table reads.
const ERR_ACTION_SUPERSEDED = 0x1207;
const ERR_STALE_IDEMPOTENCY_KEY = 0x1209;
const ERR_QUEUE_WAIT_EXPIRED = 0x120A;
const ERR_UNKNOWN_ACTION = 0x1305;
const ERR_CAPABILITY_NOT_GRANTED = 0x1402;
const ERR_QUEUE_OVERFLOWED = 0x1602;
const ERR_ADDON_UNLOADED = 0x1F04;

const FIXED_EXPORTS = [
  'tentaflow_client_alloc', 'tentaflow_client_free', 'tentaflow_client_init',
  'tentaflow_client_wake', '__tf_fuel_set', '__tf_fuel_get',
];

const now = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());

/// The `ServerReplyBody` of a `ServerReply` (codec projection: `status`,
/// `errorCode?`, `retryAfterMs?`, `result?`): one table for every reply
/// (SPEC §4.2). The codes owned by an outcome never travel beside another.
export function serverReplyOutcome(reply) {
  const code = reply.errorCode == null ? null : Number(reply.errorCode);
  if (code === ERR_ADDON_UNLOADED) return { outcome: OUTCOME.AddonUnloaded };
  if (code === ERR_ACTION_SUPERSEDED) return { outcome: OUTCOME.Superseded };
  if (code === ERR_QUEUE_OVERFLOWED) return { outcome: OUTCOME.QueueOverflowed };
  if (code === ERR_STALE_IDEMPOTENCY_KEY) return { outcome: OUTCOME.StaleKey };
  if (code === ERR_QUEUE_WAIT_EXPIRED) return { outcome: OUTCOME.QueueExpired };
  switch (reply.status) {
    case 'ok':
      return reply.result instanceof Uint8Array
        ? { outcome: OUTCOME.Ok, result: reply.result }
        : { outcome: OUTCOME.Protocol };
    case 'rate_limited':
      return {
        outcome: OUTCOME.RateLimited,
        retryAfterMs: reply.retryAfterMs == null ? null : Number(reply.retryAfterMs),
      };
    case 'rejected':
      if (code === ERR_CAPABILITY_NOT_GRANTED || code === ERR_UNKNOWN_ACTION) return { outcome: OUTCOME.Unavailable };
      return { outcome: OUTCOME.Rejected, error: code };
    case 'permission_denied':
    case 'validation_failed':
      return { outcome: OUTCOME.Rejected, error: code };
    case 'redirected':
      return { outcome: OUTCOME.Protocol };
    default:
      return { outcome: OUTCOME.Error, error: code };
  }
}

let validatorModule = null;

/// The fragment validator wasm, loaded once per page and only for panels
/// with a client module. A failed load is retried by the next caller.
export function loadValidator() {
  if (!validatorModule) {
    validatorModule = import('./ui_validate_glue.js')
      .then(async (glue) => {
        await glue.default();
        return glue;
      })
      .catch((e) => {
        validatorModule = null;
        throw e;
      });
  }
  return validatorModule;
}

// Instances alive on this page, oldest first (SPEC §4.1: at most 8).
const liveInstances = new Set();

function ownShell(payload, addonId, panelId) {
  if (!payload) return null;
  if (payload.tag === TAG_PANEL_SHELL) {
    return payload.addonId === addonId && payload.panelId === panelId ? payload : null;
  }
  if (payload.tag === TAG_BATCH && Array.isArray(payload.members)) {
    return payload.members.find((m) => m && m.tag === TAG_PANEL_SHELL
      && m.addonId === addonId && m.panelId === panelId) ?? null;
  }
  return null;
}

// Messages that move the declared-actions set: the rest never reaches the
// validator (a collection reset may be many large chunks).
function movesDeclared(payload) {
  return payload && (payload.tag === TAG_PANEL_SHELL || payload.tag === TAG_SLOT_CONTENT || payload.tag === TAG_BATCH);
}

/// The declared-actions mirror of one epoch (SPEC §4.3). Envelopes that come
/// before the validator is loaded wait in order and are absorbed when it is.
class DeclaredMirror {
  constructor(addonId, panelId, shell, validator) {
    this.epoch = Number(shell.panelEpoch);
    this.panel = null;
    this.backlog = [];
    this.ready = validator().then((vm) => {
      if (!this.backlog) return vm;
      this.panel = new vm.ClientPanel(
        addonId, panelId, BigInt(shell.panelEpoch),
        shell.client.clientFns.map(String), shell.client.localCaps.map(Number),
      );
      for (const bytes of this.backlog) this._absorb(bytes);
      this.backlog = [];
      return vm;
    }, (e) => {
      this.backlog = null;
      throw e;
    });
    // A load failure surfaces through the instance that waits on it.
    this.ready.catch(() => {});
  }

  absorb(bytes) {
    if (this.panel) this._absorb(bytes);
    else if (this.backlog) this.backlog.push(bytes);
  }

  _absorb(bytes) {
    try {
      this.panel.absorb(bytes);
    } catch (e) {
      console.warn('[addon-client] declared-actions mirror skipped an envelope:', String(e?.message ?? e));
    }
  }

  free() {
    this.backlog = null;
    if (this.panel) this.panel.free();
    this.panel = null;
  }
}

// Loaded can start several independent client tasks before any real input.
// Never flatten a conditional or execute part of a mixed action as startup.
function loadedClients(handler) {
  const handlers = [];
  const collect = (step) => {
    if (step?.kind === 'client') {
      handlers.push(step);
      return true;
    }
    const action = step?.kind === 'local' && step.action;
    return action?.kind === 'sequence' && Array.isArray(action.steps) && action.steps.every(collect);
  };
  return collect(handler) ? handlers : [];
}

export class ClientCode {
  constructor({ addonId, panelId, host, codec, validator = loadValidator, loader = loadClientModule }) {
    this.addonId = addonId;
    this.panelId = panelId;
    this.host = host;
    this.codec = codec;
    this.validator = validator;
    this.loader = loader;
    this.mirror = null;
    this.instance = null;
    // The shell carried `client_unavailable` (K9): client handlers are valid
    // declarations that cannot run.
    this.unavailable = false;
    this.loadedHandlers = new Set();
    this.unavailableShown = false;
    // The shell on screen names a client module: while it has no instance
    // (its epoch ended: a lost connection, a resync) a client event gets the
    // same notice until the next shell starts one.
    this.declared = false;
    // Which module the panel runs: a new shell or the end of an epoch
    // changes it, so an event that waited (a dialog, a debounce) is never
    // delivered to the module of a later shell.
    this.token = 0;
  }

  /// One accepted envelope of the stream, in msg_id order, before it is
  /// rendered: `payload` is the codec's decode, `bytes` the envelope.
  absorb(payload, bytes) {
    const shell = ownShell(payload, this.addonId, this.panelId);
    if (shell && (!this.mirror || Number(shell.panelEpoch) > this.mirror.epoch)) {
      if (this.mirror) this.mirror.free();
      this.mirror = shell.client ? new DeclaredMirror(this.addonId, this.panelId, shell, this.validator) : null;
    }
    if (this.mirror && movesDeclared(payload)) this.mirror.absorb(bytes);
  }

  /// The shell `shell` is on screen: the previous epoch's instance ends and
  /// the client of this one starts, when it has one.
  shellApplied(shell) {
    this.token += 1;
    this.destroyInstance();
    this.unavailable = shell.clientUnavailable !== undefined;
    this.declared = !!shell.client;
    this.unavailableShown = false;
    const handler = shell.layout?.handlers?.find(([event]) => event === 'loaded')?.[1];
    const loaded = loadedClients(handler);
    this.loadedHandlers = new Set(loaded.map((h) => h.handler));
    if (!shell.client) return;
    if (!this.mirror || this.mirror.epoch !== Number(shell.panelEpoch)) {
      if (this.mirror) this.mirror.free();
      this.mirror = new DeclaredMirror(this.addonId, this.panelId, shell, this.validator);
    }
    this.instance = new ClientInstance(this, shell, this.mirror);
    // A shell has no DOM loadeddata event. Deliver its root Loaded once,
    // before queued clicks, without granting a user gesture.
    this.instance.start(loaded.map((step) => ({
      handler: step, state: this.host.captureIncludeState(step), loaded: true,
    })));
  }

  /// A `Handler::Client` event with the `include_state` values taken when it
  /// happened (`state`, keyed by dotted path); `token` is `this.token` when
  /// the user acted (null: now).
  dispatch(handler, detail, state, token = null, paintPending = false) {
    if (token != null && token !== this.token) {
      console.info('[addon-client] an event of an earlier panel state was dropped:', handler.handler);
      return;
    }
    if (this.instance) {
      this.instance.dispatch(handler, detail, state, paintPending);
      return;
    }
    if (this.unavailable || this.declared) {
      this.notifyUnavailable(handler);
      return;
    }
    console.warn('[addon-client] a client handler on a panel without client code:', handler.handler);
  }

  // A passive refresh can accompany local navigation. Submitting input
  // to the same entry point still needs feedback if the module is down.
  isRefresh(handler) {
    return !handler.include_state?.length && this.loadedHandlers.has(handler.handler);
  }

  notifyUnavailable(handler) {
    if (this.isRefresh(handler) || this.unavailableShown) return;
    this.unavailableShown = true;
    this.host.toast('addon.client_unavailable', 'warning');
  }

  /// The epoch is over (resync, PanelReset, a reconnect, teardown).
  epochEnded() {
    this.token += 1;
    this.destroyInstance();
    if (this.mirror) this.mirror.free();
    this.mirror = null;
  }

  destroyInstance() {
    if (!this.instance) return;
    this.instance.end('destroyed');
    this.instance = null;
  }

  /// State of the current instance, or null (diagnostics and tests).
  get state() {
    return this.instance ? this.instance.state : null;
  }
}

class ClientInstance {
  constructor(code, shell, mirror) {
    this.code = code;
    this.host = code.host;
    this.codec = code.codec;
    this.addonId = code.addonId;
    this.panelId = code.panelId;
    this.ref = shell.client;
    this.epoch = shell.panelEpoch;
    this.mirror = mirror;
    this.serverFns = new Map(this.ref.serverFns.map((fn) => [fn.name, fn]));
    this.clientFns = new Set(this.ref.clientFns);
    // A query reads only what the shell declares; the registry would hand
    // out an empty collection for any other id.
    this.collectionIds = new Set((shell.collections ?? []).map((decl) => decl?.id).filter((id) => typeof id === 'string'));
    this.maxMemoryBytes = Number(this.ref.maxMemoryMb) * 1024 * 1024;
    this.state = 'fetching';
    this.events = [];
    this.dropShown = false;
    this.vm = null;
    this.panel = null;
    this.exports = null;
    this.memory = null;
    this.segment = null;
    // Entries into the module wait here while one runs: a store write of a
    // segment's effects must not start a watch wake inside it.
    this.jobs = [];
    this.draining = false;
    this.slow = 0;
    this.lastWakeId = 0;
    this.lastWatchId = 0;
    this.tasks = new Map();
    this.finished = new Map();
    this.timers = new Map();
    this.watches = new Map();
    // Watch wakes delivered in a row without the event loop turning.
    this.watchChain = 0;
    this.logWindow = { start: 0, count: 0 };
    this.ctx = {
      store: () => this.host.store(),
      renderStore: () => this.host.renderStore(),
      collection: (id) => (this.collectionIds.has(id) ? this.host.collection(id) : null),
      i18n: () => this.host.i18n(),
    };
  }

  async start(loaded) {
    admitInstance(this);
    try {
      // The validator loads meanwhile (the mirror started it with the shell).
      const module = await this.code.loader(this.addonId, this.ref, {
        onCompiling: () => this.advance('fetching', 'compiling'),
      });
      const vm = await this.mirror.ready;
      // The epoch token: an instance ended while it waited stays ended.
      if (this.state === 'destroyed') return;
      this.state = 'initializing';
      this.vm = vm;
      this.panel = this.mirror.panel;
      // Given a Module, instantiate resolves to the Instance itself.
      const instance = await WebAssembly.instantiate(module, createImports(this));
      if (this.state === 'destroyed') return;
      this.bind(instance.exports);
      const rc = this.runSegment({ kind: 'init', name: 'init' }, 'tentaflow_client_init',
        vm.encodeClientInit(this.addonId, this.panelId, BigInt(this.epoch), this.host.locale()));
      if (rc === null) return;
      if (rc !== FN_RC_OK) throw new Error(`init answered ${rc}`);
      // Three slow segments may have trapped it right after `init`.
      if (this.state !== 'ready') return;
      const queued = this.events;
      this.events = [];
      for (const ev of loaded) this.schedule(() => this.runEvent(ev));
      for (const ev of queued) this.schedule(() => this.runEvent(ev));
    } catch (e) {
      if (this.state === 'fetching' || this.state === 'compiling' || this.state === 'initializing') {
        console.warn(`[addon-client ${this.addonId}] module unavailable:`, String(e?.message ?? e));
        this.end('failed');
        this.host.toast('addon.client_unavailable', 'warning');
      }
    }
  }

  advance(from, to) {
    if (this.state === from) this.state = to;
  }

  bind(exports) {
    for (const name of FIXED_EXPORTS) {
      if (typeof exports[name] !== 'function') throw new Error(`module lacks the export ${name}`);
    }
    if (!(exports.memory instanceof WebAssembly.Memory)) throw new Error('module exports no memory');
    this.exports = exports;
    this.memory = exports.memory;
    if (this.memory.buffer.byteLength > this.maxMemoryBytes) throw new Error('module memory over its limit');
  }

  dispatch(handler, detail, state, paintPending) {
    const ev = { handler, detail, state, paintPending };
    switch (this.state) {
      case 'fetching':
      case 'compiling':
      case 'initializing':
        this.events.push(ev);
        if (this.events.length > MAX_QUEUED_EVENTS) {
          this.events.shift();
          if (!this.dropShown) this.host.toast('addon.client_event_dropped', 'warning');
          this.dropShown = true;
        }
        return;
      case 'ready':
        this.schedule(() => this.runEvent(ev));
        return;
      default:
        this.code.notifyUnavailable(handler);
    }
  }

  schedule(job) {
    this.jobs.push(job);
    if (this.draining) return;
    this.draining = true;
    try {
      while (this.jobs.length > 0) {
        const next = this.jobs.shift();
        if (this.state === 'ready') next();
      }
    } finally {
      this.draining = false;
    }
  }

  runEvent({ handler, detail, state, loaded, paintPending }) {
    const name = handler.handler;
    if (!this.clientFns.has(name) || typeof this.exports[CLIENT_FN_EXPORT_PREFIX + name] !== 'function') {
      console.warn(`[addon-client ${this.addonId}] the module exports no client handler`, name);
      this.host.toast('addon.client_unavailable', 'warning');
      return;
    }
    let input;
    try {
      input = this.vm.encodeClientEvent(handler.params ?? {}, detail ?? null, state ?? {});
    } catch (e) {
      console.warn(`[addon-client ${this.addonId}] event of ${name} not delivered:`, String(e?.message ?? e));
      this.host.toast('addon.client_error', 'error');
      return;
    }
    this.runSegment({ kind: 'event', name, loaded, paintPending }, CLIENT_FN_EXPORT_PREFIX + name, input);
  }

  wake(meta, wake) {
    let input;
    try {
      input = this.vm.encodeClientWake(
        wake.wakeId, wake.kind, wake.outcome ?? undefined, wake.result ?? undefined,
        wake.error ?? undefined, wake.retryAfterMs ?? undefined, wake.watchId ?? undefined,
      );
    } catch (e) {
      // An error code the client ABI does not know is dropped, not the reply.
      if (wake.error == null) throw e;
      input = this.vm.encodeClientWake(wake.wakeId, wake.kind, wake.outcome, undefined, undefined, undefined, undefined);
    }
    this.runSegment(meta, 'tentaflow_client_wake', input);
  }

  /// One entry into the module: returns its return code, or null when it
  /// trapped (the instance is `trapped` then and nothing it did applies).
  runSegment(meta, exportName, input) {
    const started = now();
    const seg = {
      effects: [], queries: 0, fuelExhausted: false, refused: false,
      userGesture: meta.kind === 'event' && !meta.loaded,
    };
    this.segment = seg;
    let rc = null;
    let trap = null;
    try {
      this.exports.__tf_fuel_set(CLIENT_FUEL_PER_SEGMENT);
      const ptr = input.length > 0 ? this.exports.tentaflow_client_alloc(input.length) >>> 0 : 0;
      if (input.length > 0 && ptr === 0) throw new Error('the module could not allocate its input');
      if (input.length > 0) new Uint8Array(this.memory.buffer, ptr, input.length).set(input);
      rc = this.exports[exportName](ptr, input.length);
      if (input.length > 0) this.exports.tentaflow_client_free(ptr, input.length);
    } catch (e) {
      trap = e;
    } finally {
      this.segment = null;
    }
    if (!trap && seg.fuelExhausted) trap = new Error('fuel exhausted');
    if (!trap && this.memory.buffer.byteLength > this.maxMemoryBytes) trap = new Error('memory over its limit');
    if (trap) {
      console.warn(`[addon-client ${this.addonId}] ${meta.kind} ${meta.name} trapped:`, String(trap?.message ?? trap));
      this.trap();
      return null;
    }
    if (meta.kind === 'init') {
      // What `init` set up (server calls, timers, watches) takes effect only
      // when it succeeded; a failed `init` leaves nothing behind.
      if (rc !== FN_RC_OK) return rc;
      this.state = 'ready';
    }
    // A read-only interaction like submitting a search has no local frame
    // to wait for. Navigation writes may precede the client handler.
    const paintPending = meta.paintPending || seg.effects.some(({ kind }) =>
      kind === 'render' || kind === 'state_write' || kind === 'run_local');
    this.applyEffects(seg.effects, paintPending);
    if (seg.refused || rc !== FN_RC_OK) this.host.toast('addon.client_error', 'error');
    if (rc !== FN_RC_OK) console.warn(`[addon-client ${this.addonId}] ${meta.kind} ${meta.name} answered ${rc}`);
    const ms = now() - started;
    actionPerf.recordClient(meta.kind, meta.name, ms);
    if (ms > SLOW_SEGMENT_MS) {
      this.slow += 1;
      if (this.slow >= SLOW_SEGMENTS_TO_TRAP) {
        console.warn(`[addon-client ${this.addonId}] ${SLOW_SEGMENTS_TO_TRAP} segments over ${SLOW_SEGMENT_MS} ms in a row`);
        this.trap();
      }
    } else {
      this.slow = 0;
    }
    return rc;
  }

  // Everything the segment did reaches the page in one go, in call order.
  applyEffects(effects, paintPending) {
    for (const effect of effects) {
      try {
        this.applyEffect(effect, paintPending);
      } catch (e) {
        console.error(`[addon-client ${this.addonId}] ${effect.kind} failed:`, String(e?.message ?? e));
      }
    }
  }

  applyEffect(effect, paintPending) {
    const h = this.host;
    switch (effect.kind) {
      case 'state_write':
        for (const { path, op } of effect.ops) {
          // The server never writes `__ui`, so its writes need no touch.
          if (path[0].value !== '__ui') h.recordLocalTouch({ paths: [path] });
          if (!h.store().applyLocal(path, op)) console.warn(`[addon-client ${this.addonId}] the state cannot hold a write`);
        }
        return;
      case 'render':
        this.applyRender(effect.what, effect.payload);
        return;
      case 'run_local':
        h.runLocal(effect.handler);
        return;
      case 'server_call':
        if (paintPending) this.dispatchCall(effect.task);
        else this.send(effect.task);
        return;
      case 'timer':
        if (this.timers.get(effect.entry.wakeId) !== effect.entry) return;
        effect.entry.handle = setTimeout(() => this.timerFired(effect.entry), effect.entry.ms);
        return;
      case 'watch':
        if (this.watches.get(effect.entry.watchId) !== effect.entry) return;
        effect.entry.unsubscribe = effect.entry.subscribe(() => this.watchChanged(effect.entry));
        return;
      default:
        break;
    }
  }

  applyRender(what, payload) {
    const h = this.host;
    switch (what.kind) {
      case 'slot_content':
        h.renderSlot(what.slotId, payload.fragment);
        return;
      case 'slot_clear':
        h.clearSlot(what.slotId);
        return;
      case 'slot_show':
      case 'slot_hide':
        h.recordLocalTouch({ slots: [what.slotId] });
        if (what.kind === 'slot_show') h.showSlot(what.slotId);
        else h.hideSlot(what.slotId);
        return;
      case 'command':
        h.runCommand(payload.command);
        return;
      default:
        break;
    }
  }

  // ---- server calls (K14) ----

  nextWakeId() {
    this.lastWakeId = this.lastWakeId >= 0x7fffffff ? 1 : this.lastWakeId + 1;
    while (this.tasks.has(this.lastWakeId) || this.timers.has(this.lastWakeId) || this.finished.has(this.lastWakeId)) {
      this.lastWakeId = this.lastWakeId >= 0x7fffffff ? 1 : this.lastWakeId + 1;
    }
    return this.lastWakeId;
  }

  nextWatchId() {
    this.lastWatchId = this.lastWatchId >= 0x7fffffff ? 1 : this.lastWatchId + 1;
    while (this.watches.has(this.lastWatchId)) this.lastWatchId += 1;
    return this.lastWatchId;
  }

  /// 8 bytes of issue time (ms, big endian) and 8 random bytes; only the
  /// host issues them, the module never sees one.
  newIdempotencyKey() {
    const key = new Uint8Array(16);
    new DataView(key.buffer).setBigUint64(0, BigInt(Date.now()));
    globalThis.crypto.getRandomValues(key.subarray(8));
    return key;
  }

  dispatchCall(task) {
    // A supersedable read requested by a click must not compete with the
    // local paint. A hidden tab has no rendering opportunity to wait for.
    if (task.state !== 'queued') return;
    if (!task.userGesture || task.fn.mutates || task.fn.lane !== 'latest' || document.hidden) {
      this.send(task);
      return;
    }
    const resume = () => {
      task.cancelPaint?.();
      this.send(task);
    };
    const onVisibility = () => {
      if (document.hidden) resume();
    };
    // A task posted in the first rAF can race presentation in WebKit.
    // Wait for the next rendering opportunity and keep encoding off its path.
    const channel = new MessageChannel();
    channel.port1.onmessage = resume;
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => channel.port2.postMessage(null));
    });
    document.addEventListener('visibilitychange', onVisibility);
    task.cancelPaint = () => {
      document.removeEventListener('visibilitychange', onVisibility);
      cancelAnimationFrame(frame);
      channel.port1.close();
      channel.port2.close();
      task.cancelPaint = null;
    };
  }

  send(task) {
    if (task.state !== 'queued' || this.state !== 'ready') return;
    const intent = this.host.sendServerCall(
      { name: task.name, args: task.args, key: task.key, userGesture: task.userGesture },
      {
        onReply: (reply) => this.replied(task, serverReplyOutcome(reply)),
        onFailure: (protocolError) => this.replied(task, { outcome: protocolError ? OUTCOME.Protocol : OUTCOME.Disconnected }),
      },
    );
    if (intent == null) {
      // Nothing left: the result is known not to exist, the call may be retried.
      task.state = 'sent';
      this.replied(task, { outcome: OUTCOME.Disconnected });
      return;
    }
    task.state = 'sent';
    task.intent = intent;
    const ms = task.fn.lane === LANE_STREAM ? STREAM_SERVER_CALL_WATCHDOG_MS : SERVER_CALL_WATCHDOG_MS;
    task.timer = setTimeout(() => this.watchdog(task), ms);
  }

  // The reply (or a failure) of a sent or dropped task.
  replied(task, outcome) {
    if (task.state !== 'sent' && task.state !== 'dropped') return;
    clearTimeout(task.timer);
    const wakes = task.state === 'sent';
    task.state = 'done';
    this.finish(task, outcome.outcome);
    if (!wakes) return;
    this.schedule(() => this.replyWake(task, outcome));
  }

  replyWake(task, outcome) {
    const started = now();
    this.wake({ kind: 'reply', name: task.name }, {
      wakeId: task.wakeId,
      kind: WAKE_REPLY,
      outcome: outcome.outcome,
      result: outcome.result,
      error: outcome.error,
      retryAfterMs: outcome.retryAfterMs,
    });
    actionPerf.recordServerReply(task.name, now() - started);
  }

  // Nothing came back in time: the result is unknown.
  watchdog(task) {
    if (task.state !== 'sent' && task.state !== 'dropped') return;
    const wakes = task.state === 'sent';
    if (wakes) this.dropCall(task.wakeId);
    task.state = 'abandoned';
    this.host.abandonServerCall(task.intent);
    this.finish(task, OUTCOME.Disconnected);
    if (wakes) this.schedule(() => this.replyWake(task, { outcome: OUTCOME.Disconnected }));
  }

  finish(task, outcome) {
    this.tasks.delete(task.wakeId);
    this.finished.set(task.wakeId, { name: task.name, args: task.args, key: task.key, outcome });
    if (this.finished.size > KEPT_FINISHED_CALLS) this.finished.delete(this.finished.keys().next().value);
  }

  /// `server_call_drop`: a queued call vanishes; a sent one still settles
  /// its intent when its reply comes, but never wakes the module.
  dropCall(wakeId) {
    const task = this.tasks.get(wakeId);
    if (!task) return;
    if (task.state === 'queued') {
      task.cancelPaint?.();
      task.state = 'done';
      this.tasks.delete(wakeId);
    } else if (task.state === 'sent') {
      task.state = 'dropped';
      if (task.fn.lane === 'latest' && !task.fn.mutates) this.host.cancelRead(task.intent);
    }
  }

  // ---- timers and watches ----

  timerFired(entry) {
    if (this.timers.get(entry.wakeId) !== entry) return;
    this.timers.delete(entry.wakeId);
    this.schedule(() => this.wake({ kind: 'timer', name: 'timer' }, { wakeId: entry.wakeId, kind: WAKE_TIMER }));
  }

  dropTimer(wakeId) {
    const entry = this.timers.get(wakeId);
    if (!entry) return;
    clearTimeout(entry.handle);
    this.timers.delete(wakeId);
  }

  // Changes coalesce until the wake runs; the module counts them itself.
  // A module that rewrites what it watches would chain wakes forever, each
  // with fresh fuel and under 50 ms: after MAX_CHAINED_WATCH_WAKES in a row
  // the next one waits for the event loop, so the tab keeps responding.
  watchChanged(entry) {
    if (entry.pending || this.watches.get(entry.watchId) !== entry) return;
    entry.pending = true;
    const deliver = () => {
      entry.pending = false;
      if (this.watches.get(entry.watchId) !== entry) return;
      this.schedule(() => this.wake({ kind: 'watch', name: 'watch' }, {
        wakeId: entry.watchId, kind: WAKE_WATCH, watchId: entry.watchId,
      }));
    };
    if (this.watchChain < MAX_CHAINED_WATCH_WAKES) {
      this.watchChain += 1;
      queueMicrotask(deliver);
      return;
    }
    entry.yieldTimer = setTimeout(() => {
      entry.yieldTimer = null;
      this.watchChain = 0;
      deliver();
    }, 0);
  }

  unwatch(watchId) {
    const entry = this.watches.get(watchId);
    if (!entry) return false;
    this.watches.delete(watchId);
    clearTimeout(entry.yieldTimer);
    if (entry.unsubscribe) entry.unsubscribe();
    return true;
  }

  // ---- the end ----

  trap() {
    this.end('trapped');
    this.host.toast('addon.client_disabled', 'error');
  }

  /// Ends the instance (`failed`, `trapped` or `destroyed`): queued events
  /// and calls vanish, sent calls are abandoned (their intents settle and a
  /// later reply wakes nothing), timers and watches stop.
  end(state) {
    if (this.state === 'failed' || this.state === 'trapped' || this.state === 'destroyed') {
      if (state === 'destroyed') this.state = 'destroyed';
      liveInstances.delete(this);
      return;
    }
    if ([...this.tasks.values()].some((task) => task.fn.mutates && ['sent', 'dropped'].includes(task.state))) {
      this.host.toast('addon.client_uncertain', 'warning');
    } else if (state === 'destroyed' && this.host.visible() && !this.dropShown
      && this.events.some(({ handler }) => !this.code.isRefresh(handler))) {
      this.host.toast('addon.client_event_dropped', 'warning');
    }
    this.state = state;
    this.events = [];
    this.jobs = [];
    for (const task of this.tasks.values()) {
      task.cancelPaint?.();
      clearTimeout(task.timer);
      if (task.state === 'sent') this.dropCall(task.wakeId);
      if (task.state === 'dropped') this.host.abandonServerCall(task.intent);
      task.state = 'abandoned';
    }
    this.tasks.clear();
    this.finished.clear();
    for (const entry of this.timers.values()) clearTimeout(entry.handle);
    this.timers.clear();
    for (const entry of this.watches.values()) {
      clearTimeout(entry.yieldTimer);
      if (entry.unsubscribe) entry.unsubscribe();
    }
    this.watches.clear();
    liveInstances.delete(this);
  }
}

// Keeps at most MAX_INSTANCES_PER_PAGE alive: the oldest instance of a panel
// not on screen goes first, the oldest of all when every one is shown.
function admitInstance(instance) {
  while (liveInstances.size >= MAX_INSTANCES_PER_PAGE) {
    const all = [...liveInstances];
    const victim = all.find((i) => !i.host.visible()) ?? all[0];
    if (victim.code.instance === victim) victim.code.instance = null;
    victim.end('destroyed');
  }
  liveInstances.add(instance);
}
