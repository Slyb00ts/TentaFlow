// =============================================================================
// File: sdk-runtime/action-perf.js
// Purpose: Always-on timing of addon actions (K14). Backend actions get two
// metrics: `ack` = sendAction -> ActionAck, `render` = sendAction -> the first
// render-bearing update (SlotContent / StatePatch / StateSnapshot) applied to
// the DOM after the action left. Local actions get `local` = executor start ->
// their writes applied to the DOM (waits for a Debounce or a Confirm dialog
// excluded). A client module gets `client` = export entry -> the segment's
// effects applied, and `reply` = a ServerReply's wake segment with its
// effects (SPEC §2.9). `firstInteraction` is the time from the panel's first shell to
// the user's first action. Fixed-bucket histograms plus small rings of recent
// samples; only action ids / kinds, timings and byte lengths are kept.
// Example:
//   const token = actionPerf.beginAction('save', frame.length);
//   actionPerf.ackAction(token, 'ok');
//   actionPerf.renderApplied(bytes.length);
//   actionPerf.recordLocal('set_state', 0.4);
//   actionPerf.recordClient('event', 'pick', 1.2);
//   window.__tfAddonPerf.snapshot().metrics.local.p95;
// =============================================================================

// Why "first update after send": the action's own messages reach the browser
// BEFORE its ack (the ack closes the action's ordered stream), so "first
// update after the ack" would skip the very render the action caused. One
// applied update closes every action still waiting for its render; an
// unrelated push that lands in that window is counted too. The ack side is
// keyed by addon-app's pending-ack map (the envelope's correlation id).

// Upper bounds (ms) of the histogram buckets; one extra overflow bucket holds
// everything above the last bound. Edges follow the budgets of NOTATKI_PLAN §3.
const BUCKET_BOUNDS_MS = Object.freeze([
  1, 2, 4, 8, 16, 25, 33, 50, 75, 100, 150, 200, 300, 400, 600, 800,
  1000, 1500, 2000, 3000, 5000, 10000, 30000,
]);

// Actions waiting for their render at once; a burst beyond this drops the
// oldest wait, which then simply records no render sample.
const PENDING_CAPACITY = 32;
// Recent samples kept for the developer panel and tests.
const RECENT_CAPACITY = 64;
const RECENT_LOCAL_CAPACITY = 32;
const RECENT_CLIENT_CAPACITY = 32;
// A render arriving later than this is not attributed to the action; it
// matches the ack timeout of addon-app.js.
const RENDER_WINDOW_MS = 30000;

const METRIC_NAMES = Object.freeze(['ack', 'render', 'local', 'client', 'reply']);

// performance.mark name of the first user interaction with a panel.
const FIRST_INTERACTION_MARK = 'tf-addon-first-interaction';

// Outcomes that are not an ActionAck: no ack arrived, the server answered with
// an error frame, or the response was something else. They stay in `recent`
// with their status but never enter the ack histogram.
const NON_ACK_OUTCOMES = new Set(['no_ack', 'protocol_error', 'unexpected']);

const now = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());

class Histogram {
  constructor() {
    this.counts = new Uint32Array(BUCKET_BOUNDS_MS.length + 1);
    this.reset();
  }

  reset() {
    this.counts.fill(0);
    this.count = 0;
    this.sum = 0;
    this.min = Infinity;
    this.max = 0;
  }

  record(ms) {
    let i = 0;
    while (i < BUCKET_BOUNDS_MS.length && ms > BUCKET_BOUNDS_MS[i]) i += 1;
    this.counts[i] += 1;
    this.count += 1;
    this.sum += ms;
    if (ms < this.min) this.min = ms;
    if (ms > this.max) this.max = ms;
  }

  // Estimate by linear interpolation inside the bucket that holds the rank,
  // clamped to the observed min/max so a lone sample reports itself.
  percentile(q) {
    if (this.count === 0) return null;
    const rank = q * this.count;
    let seen = 0;
    for (let i = 0; i < this.counts.length; i += 1) {
      const c = this.counts[i];
      if (c === 0) continue;
      if (seen + c >= rank) {
        const lo = i === 0 ? 0 : BUCKET_BOUNDS_MS[i - 1];
        const hi = i < BUCKET_BOUNDS_MS.length ? BUCKET_BOUNDS_MS[i] : this.max;
        const v = lo + ((rank - seen) / c) * (hi - lo);
        return Math.min(this.max, Math.max(this.min, v));
      }
      seen += c;
    }
    return this.max;
  }

  snapshot() {
    const empty = this.count === 0;
    return {
      count: this.count,
      min: empty ? null : this.min,
      max: empty ? null : this.max,
      mean: empty ? null : this.sum / this.count,
      p50: this.percentile(0.5),
      p95: this.percentile(0.95),
      p99: this.percentile(0.99),
      counts: Array.from(this.counts),
    };
  }
}

function newSample() {
  return {
    seq: 0, actionId: '', sentAt: 0, ackMs: null, renderMs: null,
    status: null, requestBytes: 0, renderBytes: null,
  };
}

class ActionPerf {
  constructor() {
    this._metrics = {};
    for (const name of METRIC_NAMES) this._metrics[name] = new Histogram();
    this._recentLocal = [];
    this._recentClient = [];
    // Time the current panel's first shell was applied; null until one is.
    this._panelShownAt = null;
    this._firstInteraction = null;
    // Recent ring: preallocated sample objects reused in place.
    this._recent = Array.from({ length: RECENT_CAPACITY }, newSample);
    this._recentNext = 0;
    this._recentSize = 0;
    // Pending-render ring of sequence numbers, oldest first.
    this._pending = new Float64Array(PENDING_CAPACITY);
    this._pendingHead = 0;
    this._pendingSize = 0;
    this._seq = 0;
    this._listeners = new Set();
  }

  /// Starts timing one backend action and returns its token for ackAction.
  beginAction(actionId, requestBytes) {
    this._seq += 1;
    const sample = this._recent[this._recentNext];
    sample.seq = this._seq;
    sample.actionId = String(actionId ?? '');
    sample.sentAt = now();
    sample.ackMs = null;
    sample.renderMs = null;
    sample.status = null;
    sample.requestBytes = Number(requestBytes) || 0;
    sample.renderBytes = null;
    this._recentNext = (this._recentNext + 1) % RECENT_CAPACITY;
    if (this._recentSize < RECENT_CAPACITY) this._recentSize += 1;

    if (this._pendingSize === PENDING_CAPACITY) {
      this._pendingHead = (this._pendingHead + 1) % PENDING_CAPACITY;
      this._pendingSize -= 1;
    }
    this._pending[(this._pendingHead + this._pendingSize) % PENDING_CAPACITY] = this._seq;
    this._pendingSize += 1;
    return this._seq;
  }

  /// Records the ack of the action `token`; `status` is the ack status or one
  /// of NON_ACK_OUTCOMES when no ack arrived.
  ackAction(token, status) {
    const sample = this._find(token);
    if (!sample) return;
    sample.status = String(status ?? '');
    if (NON_ACK_OUTCOMES.has(sample.status)) {
      this._notify();
      return;
    }
    sample.ackMs = now() - sample.sentAt;
    this._metrics.ack.record(sample.ackMs);
    this._notify();
  }

  /// Called after a render-bearing update has been applied to the DOM.
  renderApplied(byteLength) {
    if (this._pendingSize === 0) return;
    const t = now();
    let recorded = false;
    while (this._pendingSize > 0) {
      const seq = this._pending[this._pendingHead];
      this._pendingHead = (this._pendingHead + 1) % PENDING_CAPACITY;
      this._pendingSize -= 1;
      const sample = this._find(seq);
      if (!sample) continue;
      const ms = t - sample.sentAt;
      if (ms > RENDER_WINDOW_MS) continue;
      sample.renderMs = ms;
      sample.renderBytes = Number(byteLength) || 0;
      this._metrics.render.record(ms);
      recorded = true;
    }
    if (recorded) this._notify();
  }

  /// Records one local action: `kind` is its LocalAction kind (or `both` for
  /// the optimistic part of a Both handler), `ms` the time to its DOM update.
  recordLocal(kind, ms) {
    const value = Math.max(0, Number(ms) || 0);
    this._metrics.local.record(value);
    this._recentLocal.push({ kind: String(kind ?? ''), ms: value });
    if (this._recentLocal.length > RECENT_LOCAL_CAPACITY) this._recentLocal.shift();
    this._notify();
  }

  /// Records one client module segment: `kind` is `init`, `event`,
  /// `reply`, `timer` or `watch`, `name` the handler or server function.
  recordClient(kind, name, ms) {
    this._recordClientSample('client', kind, name, ms);
  }

  /// Records the application of one ServerReply: the wake segment of the
  /// server function `name` with its effects.
  recordServerReply(name, ms) {
    this._recordClientSample('reply', 'reply', name, ms);
  }

  _recordClientSample(metric, kind, name, ms) {
    const value = Math.max(0, Number(ms) || 0);
    this._metrics[metric].record(value);
    this._recentClient.push({ metric, kind: String(kind ?? ''), name: String(name ?? ''), ms: value });
    if (this._recentClient.length > RECENT_CLIENT_CAPACITY) this._recentClient.shift();
    this._notify();
  }

  /// A new panel's first shell is on screen: the first-interaction clock
  /// starts over (one mark per opened panel).
  panelShown() {
    this._panelShownAt = now();
    this._firstInteraction = null;
  }

  /// A user interaction (`kind` = 'local' or 'backend'); only the first one
  /// after `panelShown` is recorded, and marked for the Performance timeline.
  interaction(kind) {
    if (this._panelShownAt == null || this._firstInteraction != null) return;
    this._firstInteraction = { kind: String(kind ?? ''), ms: now() - this._panelShownAt };
    try {
      performance.mark(FIRST_INTERACTION_MARK, { detail: { kind: this._firstInteraction.kind } });
    } catch {
      // A runtime without User Timing still has the number in snapshot().
    }
    this._notify();
  }

  snapshot() {
    const metrics = {};
    for (const name of METRIC_NAMES) metrics[name] = this._metrics[name].snapshot();
    const recent = [];
    const start = (this._recentNext - this._recentSize + RECENT_CAPACITY) % RECENT_CAPACITY;
    for (let i = 0; i < this._recentSize; i += 1) {
      const s = this._recent[(start + i) % RECENT_CAPACITY];
      recent.push({
        actionId: s.actionId, ackMs: s.ackMs, renderMs: s.renderMs, status: s.status,
        requestBytes: s.requestBytes, renderBytes: s.renderBytes,
      });
    }
    return {
      bucketBoundsMs: BUCKET_BOUNDS_MS.slice(),
      metrics,
      recent,
      recentLocal: this._recentLocal.map((s) => ({ ...s })),
      recentClient: this._recentClient.map((s) => ({ ...s })),
      firstInteraction: this._firstInteraction ? { ...this._firstInteraction } : null,
      pendingRenders: this._pendingSize,
    };
  }

  reset() {
    for (const name of METRIC_NAMES) this._metrics[name].reset();
    this._recentNext = 0;
    this._recentSize = 0;
    this._recentLocal = [];
    this._recentClient = [];
    this._pendingHead = 0;
    this._pendingSize = 0;
    this._firstInteraction = null;
    this._notify();
  }

  /// Subscribes to "a sample changed"; returns the unsubscribe function.
  subscribe(listener) {
    this._listeners.add(listener);
    return () => this._listeners.delete(listener);
  }

  _find(seq) {
    for (let i = 0; i < this._recentSize; i += 1) {
      const idx = (this._recentNext - 1 - i + RECENT_CAPACITY) % RECENT_CAPACITY;
      const s = this._recent[idx];
      if (s.seq === seq) return s;
      if (s.seq < seq) return null;
    }
    return null;
  }

  _notify() {
    for (const listener of this._listeners) {
      try {
        listener();
      } catch (e) {
        console.error('[action-perf] listener threw:', e && e.message);
      }
    }
  }
}

export const actionPerf = new ActionPerf();

// Read-only test/diagnostic surface: a Playwright spec reads the numbers
// without reaching into module internals.
if (typeof window !== 'undefined' && !Object.prototype.hasOwnProperty.call(window, '__tfAddonPerf')) {
  Object.defineProperty(window, '__tfAddonPerf', {
    value: Object.freeze({
      snapshot: () => actionPerf.snapshot(),
      reset: () => actionPerf.reset(),
    }),
    writable: false,
    configurable: false,
    enumerable: false,
  });
}

export { ActionPerf, BUCKET_BOUNDS_MS, FIRST_INTERACTION_MARK };
