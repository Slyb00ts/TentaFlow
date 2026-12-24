// =============================================================================
// File: tf-agent-activity.js - agent run activity widget (Harness plan §3.9)
// Description: <tf-agent-activity> - a compact, drill-in activity surface fed by
//   AgentRunEvent frames (§3.11 C). Three levels:
//     0 collapsed bar  : pulsing dot + current step line + background-run badge.
//                         Auto-hides when nothing runs. variant="chat-audio" is
//                         narrower (dot + badge only).
//     1 run tree        : parent → spawned/map children, per run status/agent/
//                         elapsed/tokens + cancel.
//     2 run timeline    : iterations, tool calls, compactions, router decisions,
//                         child spawns. The renderer is reused by Agents → Runs.
//   Question / permission cards surface when a run enters waiting_user.
//   Light DOM, i18n-agnostic (host passes a `labels` dict; only a tool's name
//   comes from lib/tool-names.js unless `labels.tool` knows a better one).
//   tf-* primitives only.
//
//   A run row shows the time it really took and the tokens it really spent, so
//   the widget must be hydratable from persisted rows (`setRunInfo`) and not
//   only from live events: a page opened after the fact saw no event at all,
//   and a run created by replay would otherwise date itself from the moment the
//   client happened to look.
//
//   Attributes: variant (chat|chat-audio), level (bar|tree|detail - pins the
//     surface to a level instead of forcing the host to synthesise a click on
//     the internal expand control; when present it also tracks internal
//     navigation, when absent the widget behaves exactly as before),
//     cards ("off" suppresses the question/permission cards for hosts that own
//     a single answering surface elsewhere - the waiting state still shows,
//     the amber dot and the waiting line stay),
//     background-only (the bar shows only while a delegated run works or a
//     card is pending - for a host that words the foreground run itself).
// Example: const w = document.createElement('tf-agent-activity');
//          w.labels = { ... }; w.applyEvent(runEvent);
//          w.addEventListener('agent-cancel', e => cancel(e.detail.runId));
// =============================================================================

import { I18n } from '/js/i18n.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-option-row.js';
import '/js/components/tf-tooltip.js';
import { describeTool, keyedNameHtml } from '/js/lib/tool-names.js';

function esc(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

// Run status → tf-chip status tone. Spans both vocabularies the widget receives:
// `agent_runs`'s CHECK set plus the `session_runs` states it alone has
// (`cancelling`, `timed_out`).
// `cancelling` is still in flight - the request has been made, the CLI has not
// acknowledged it - so it reads as active (`accent`), not as `info` beside
// `queued`/`cancelled` and not as `warn`, which would ask the operator for
// something that is already handled. `timed_out` is a terminal end that no
// error describes, which is `warn` - the same tone `interrupted` takes.
const STATUS_TONE = {
  queued: 'info',
  running: 'accent',
  waiting: 'warn',
  waiting_user: 'warn',
  completed: 'ok',
  failed: 'err',
  cancelled: 'info',
  cancelling: 'accent',
  interrupted: 'warn',
  timed_out: 'warn',
};

// A run with no agent name is named by when it started: an id prefix means
// nothing to the person looking at the list.
function runLabel(run) {
  return run.agent || new Date(run.startedAt).toLocaleTimeString(I18n.getLanguage());
}

// child_finished status → run status (the run row updates from lifecycle events).
// A timed-out run has ENDED: it must not be counted as activity, kept in a badge
// or offered a Cancel button. `cancelling` is deliberately absent - a requested
// cancellation is not a finished one.
const TERMINAL_STATUSES = new Set(['completed', 'failed', 'cancelled', 'interrupted', 'timed_out']);

// Run status → the word the chip states. English, like every other default here:
// the widget carries no locale of its own. It is the FLOOR under a host's map,
// not a replacement for it - a host that words one run family's states must not
// blank the widget's word for the other's. A status in NEITHER map is printed
// exactly as it arrived: a wire id is a fact the operator can look up, a
// `run_status.*` key is a translation nobody asked for.
const DEFAULT_RUN_STATUS = {
  queued: 'queued',
  running: 'running',
  waiting: 'waiting',
  waiting_user: 'waiting for user',
  completed: 'completed',
  failed: 'failed',
  cancelled: 'cancelled',
  cancelling: 'cancelling',
  interrupted: 'interrupted',
  timed_out: 'timed out',
};

// The status word for a run, resolved through the host's dictionary, over the
// widget's own. Merged rather than replaced: `labels` arrives spread over
// DEFAULT_LABELS, so a host that supplies a `run_status` map hands over ONE key
// of a nested dict and would otherwise take the whole default with it.
function runStatusText(status, labels) {
  const id = String(status ?? '');
  const map = { ...DEFAULT_RUN_STATUS, ...((labels && labels.run_status) || {}) };
  const text = map[id];
  return typeof text === 'string' && text ? text : id;
}

// Default English-ish fallbacks so the component is usable without a host that
// wires labels (tests, isolated usage). A host MUST override these via `labels`.
const DEFAULT_LABELS = {
  background_one: '{n} in background',
  background_many: '{n} in background',
  iteration: 'iteration',
  idle: 'idle',
  thinking: 'thinking…',
  bar_aria: 'agent activity',
  runs_title: 'Active runs',
  no_runs: 'No active runs',
  timeline_title: 'Timeline',
  no_steps: 'No steps yet',
  cancel: 'Cancel',
  elapsed: 'elapsed',
  tokens: 'tokens',
  asks: 'asks…',
  assistant: 'Assistant',
  ask_head: 'Agent asks',
  question_placeholder_choices: '…or type your own answer',
  answer: 'Answer',
  question_send: 'Send',
  question_placeholder: 'Type an answer…',
  perm_wants: 'wants to use',
  perm_of: 'of',
  perm_deny: 'Deny',
  perm_allow_once: 'Allow once',
  perm_allow_run: 'Allow for run',
  perm_always: 'Always',
  back: 'Back',
  step_node: 'node',
  step_iteration: 'iteration',
  step_tool: 'tool',
  // Tool key → { name, key }; `key` is empty when the name is the key itself.
  tool: describeTool,
  step_compaction: 'context compaction',
  step_without_tools: 'answers without tools',
  step_router: 'router',
  step_child: 'sub-agent',
  step_child_many: '{count} sub-agents',
  step_question: 'question',
  step_permission: 'permission',
  step_resolved: 'resolved',
  run_status: DEFAULT_RUN_STATUS,
};

// A block added in the builder has a generated id and an installed addon a hash
// behind its package name: neither says anything to a reader, so a block is
// named only by an id somebody gave it and an addon only by its package.
const GENERATED_NODE_ID = /^n_(?=[0-9a-z]*\d)[0-9a-z]{8,}/;
const nodeText = (id) => (GENERATED_NODE_ID.test(id ?? '') ? '' : id ?? '');
const addonText = (id) => String(id ?? '').replace(/-[0-9a-f]{8}$/, '');

// A flat AgentRunEvent → a per-run step the timeline renders. Pure: shared by
// the widget AND Agents → Runs so both contexts render an identical step.
function eventToStep(ev, labels) {
  const l = { ...DEFAULT_LABELS, ...(labels || {}) };
  switch (ev.kind) {
    case 'iteration_started':
      return { tone: 'accent', kind: l.step_iteration, detail: ev.max ? `${ev.n}/${ev.max}` : String(ev.n) };
    case 'iteration_finished':
      return { tone: 'ok', kind: l.step_iteration, detail: `#${ev.n} ✓` };
    case 'tool_call_started': {
      const { name, key } = l.tool(ev.name);
      return { tone: 'accent', kind: l.step_tool, detail: name, key };
    }
    case 'tool_call_finished': {
      const { name, key } = l.tool(ev.name);
      return { tone: ev.status === 'ok' ? 'ok' : 'err', kind: l.step_tool, detail: `${name} · ${ev.status}`, key };
    }
    case 'map_element':
      return { tone: ev.status === 'ok' ? 'ok' : 'accent', kind: 'map', detail: `${ev.index + 1}/${ev.total} · ${ev.status}` };
    case 'compaction':
      return { tone: 'info', kind: l.step_compaction, detail: nodeText(ev.nodeId) };
    case 'tools_unavailable':
      return { tone: 'warn', kind: l.step_without_tools, detail: nodeText(ev.nodeId) };
    case 'router_decision':
      return { tone: 'info', kind: l.step_router, detail: `${ev.selected} - ${ev.reason}` };
    case 'child_spawned':
      return { tone: 'accent', kind: l.step_child, detail: ev.agent };
    case 'child_finished':
      return { tone: TERMINAL_STATUSES.has(ev.status) && ev.status !== 'completed' ? 'warn' : 'ok', kind: l.step_child, detail: runStatusText(ev.status, l) };
    case 'user_question':
      return { tone: 'warn', kind: l.step_question, detail: ev.question };
    case 'permission_request': {
      // The key of a tool starts with its addon.
      const { name, key } = l.tool(ev.toolName);
      return { tone: 'warn', kind: l.step_permission, detail: name, key };
    }
    case 'interaction_resolved':
      return { tone: 'info', kind: l.step_resolved, detail: ev.outcome };
    case 'node_started':
      return { tone: 'accent', kind: l.step_node, detail: ev.nodeType || nodeText(ev.nodeId) };
    case 'node_finished':
      return { tone: ev.status === 'error' ? 'err' : ev.status === 'skipped' ? 'info' : 'ok', kind: l.step_node, detail: [nodeText(ev.nodeId), ev.status].filter(Boolean).join(' · ') };
    default:
      return { tone: 'info', kind: ev.kind, detail: '' };
  }
}

function toMillis(value) {
  if (value == null || value === '') return 0;
  if (typeof value === 'number') return Number.isFinite(value) ? value : 0;
  const parsed = Date.parse(value);
  return Number.isNaN(parsed) ? 0 : parsed;
}

// A run row states how long it took, so it has to state it the way a person
// reads a duration: 74 seconds is "1m 14s", not "74s".
function formatElapsed(ms) {
  const secs = Math.max(0, Math.round(ms / 1000));
  if (secs < 60) return `${secs}s`;
  return `${Math.floor(secs / 60)}m ${String(secs % 60).padStart(2, '0')}s`;
}

// Public names for the three internal levels.
const LEVEL_NAMES = ['bar', 'tree', 'detail'];
const LEVEL_INDEX = { bar: 0, tree: 1, detail: 2 };

class TfAgentActivity extends HTMLElement {
  // `variant` stays constructor-read (property-driven, as before); only the two
  // new attributes are observed, so no existing host changes behaviour.
  static get observedAttributes() {
    return ['level', 'cards', 'background-only'];
  }

  constructor() {
    super();
    // runId → { runId, agent, status, parentRunId, promptTokens,
    //           completionTokens, model, accountLabel, startedAt, finishedAt,
    //           steps[], question?, permission?, currentStep }
    this._runs = new Map();
    this._labels = { ...DEFAULT_LABELS };
    this._level = 0; // 0 collapsed | 1 tree | 2 detail
    this._detailRunId = null;
    this._variant = this.getAttribute('variant') || 'chat';
    this._built = false;
    this._reflectingLevel = false;
    this._clock = null;
    const initial = LEVEL_INDEX[(this.getAttribute('level') || '').toLowerCase()];
    if (initial !== undefined) this._level = initial;
  }

  connectedCallback() {
    if (!this._built) this._build();
    this._render();
  }

  attributeChangedCallback(name, oldVal, newVal) {
    if (oldVal === newVal) return;
    if (name === 'level') {
      if (this._reflectingLevel) return;
      const n = LEVEL_INDEX[String(newVal || '').toLowerCase()];
      if (n === undefined) return;
      this._level = n;
    }
    if (this._built) this._render();
  }

  // bar | tree | detail. Setting it drives the attribute, which drives the level.
  get level() { return LEVEL_NAMES[this._level] || 'bar'; }
  set level(val) {
    const name = String(val || '').toLowerCase();
    if (!(name in LEVEL_INDEX)) return;
    this.setAttribute('level', name);
    // happy-dom and some upgrade orders skip attributeChangedCallback; the
    // assignment below is idempotent with it.
    this._level = LEVEL_INDEX[name];
    if (this._built) this._render();
  }

  // Internal navigation. The attribute is only written when the host already
  // opted into it, so an uncontrolled widget keeps its previous DOM exactly.
  _setLevel(n) {
    this._level = n;
    if (this.hasAttribute('level')) {
      this._reflectingLevel = true;
      this.setAttribute('level', LEVEL_NAMES[n]);
      this._reflectingLevel = false;
    }
    this._render();
  }

  // Hosts that own a single answering surface (a composer) set cards="off" so
  // the widget never becomes a second place to answer the same question.
  _cardsEnabled() {
    return (this.getAttribute('cards') || '').toLowerCase() !== 'off';
  }

  set labels(val) {
    this._labels = { ...DEFAULT_LABELS, ...(val || {}) };
    if (this._built) this._render();
  }

  get labels() {
    return this._labels;
  }

  set variant(val) {
    this._variant = val === 'chat-audio' ? 'chat-audio' : 'chat';
    if (this._built) this._render();
  }

  get variant() {
    return this._variant;
  }

  // Shared step renderer - reused by Agents → Runs (one renderer, two contexts).
  // `steps` is an array of { tone, kind, detail, key?, ts? }; `key` is the
  // technical key behind a tool's name in `detail`.
  static renderTimeline(steps, labels) {
    const l = { ...DEFAULT_LABELS, ...(labels || {}) };
    if (!Array.isArray(steps) || !steps.length) {
      return `<div class="tf-aa-empty">${esc(l.no_steps)}</div>`;
    }
    const items = steps.map((s) => {
      const tone = STATUS_TONE[s.tone] ? s.tone : (s.tone || 'info');
      const ts = s.ts ? `<span class="tf-aa-step-ts">${esc(s.ts)}</span>` : '';
      const shown = s.key ? keyedNameHtml(s.detail, s.key, esc(s.detail), -1) : esc(s.detail);
      const detail = s.detail ? `<span class="tf-aa-step-detail">${shown}</span>` : '';
      return `<li class="tf-aa-step">
        <span class="tf-aa-step-dot tone-${esc(tone)}"></span>
        <span class="tf-aa-step-kind">${esc(s.kind)}</span>
        ${detail}${ts}
      </li>`;
    }).join('');
    return `<ol class="tf-aa-timeline">${items}</ol>`;
  }

  // Builds timeline steps from a list of raw AgentRunEvent objects (used by
  // Agents → Runs when reconstructing from run_log-derived events, or live).
  static stepsFromEvents(events, labels) {
    return (Array.isArray(events) ? events : []).map((ev) => eventToStep(ev, labels));
  }

  _newRun(runId, agent) {
    return {
      runId,
      agent: agent || '',
      status: 'running',
      parentRunId: '',
      promptTokens: 0,
      completionTokens: 0,
      model: '',
      accountLabel: '',
      // Observation time, replaced by the row's own `started_at` as soon as one
      // is hydrated - a run replayed from the timeline starts "now" otherwise.
      startedAt: Date.now(),
      finishedAt: 0,
      steps: [],
      question: null,
      permission: null,
      currentStep: '',
      // The tool call still executing, and when the run last showed a sign of
      // life. Together they tell "running a tool" from "the model is thinking"
      // - a run between two events is working, not idle.
      toolInFlight: '',
      lastEventAt: Date.now(),
    };
  }

  // Apply one AgentRunEvent (decoded body). Updates the run model + re-renders.
  applyEvent(ev) {
    if (!ev || !ev.kind) return;
    const runId = ev.runId || ev.scope || '';
    if (!runId) return;
    let run = this._runs.get(runId);
    if (!run) {
      run = this._newRun(runId, ev.agent || '');
      this._runs.set(runId, run);
    }
    // A flow run that is not a managed agent run cannot be cancelled from here.
    if (ev.unmanaged) run.unmanaged = true;

    // The end of the run settles it; it is bookkeeping, not a step.
    if (ev.kind === 'run_finished') {
      run.status = TERMINAL_STATUSES.has(ev.status) ? ev.status : 'completed';
      run.toolInFlight = '';
      run.finishedAt = Date.now();
      run.lastEventAt = run.finishedAt;
      if (this._built) this._render();
      return;
    }

    if (ev.kind === 'child_spawned') {
      // The child row is created above by the generic path (it is keyed by
      // ev.runId), so the parent link has to be written onto the EXISTING
      // entry - the previous "create if missing" branch never fired and every
      // spawned run stayed a root, flattening the tree.
      const childId = ev.runId;
      const parentId = ev.scope || '';
      const child = childId ? this._runs.get(childId) : null;
      // Delegated whether or not its parent is on the surface: a conversation
      // sees the child of a run it never held a row for.
      if (child) child.delegated = true;
      // Only link to a run we already hold: the tree renders from roots down, so
      // pointing at an unknown id would drop the child off the surface entirely.
      // ChildSpawned is published on the parent's own scope, so in practice the
      // parent row already exists; when it does not, the child stays a root -
      // exactly what it was before.
      if (child && parentId && parentId !== childId && !child.parentRunId
        && this._runs.has(parentId)) {
        child.parentRunId = parentId;
      }
    }

    if (ev.kind === 'child_finished') {
      const child = this._runs.get(ev.runId);
      if (child) child.status = ev.status || 'completed';
    }

    if (ev.kind === 'user_question') {
      run.status = 'waiting_user';
      run.question = {
        interactionId: ev.interactionId,
        question: ev.question || '',
        choices: Array.isArray(ev.choices) ? ev.choices : [],
      };
    } else if (ev.kind === 'permission_request') {
      run.status = 'waiting_user';
      run.permission = {
        interactionId: ev.interactionId,
        addonId: ev.addonId || '',
        toolName: ev.toolName || '',
        permission: ev.permission || '',
      };
    } else if (ev.kind === 'interaction_resolved') {
      const iid = ev.interactionId;
      if (run.question && run.question.interactionId === iid) run.question = null;
      if (run.permission && run.permission.interactionId === iid) run.permission = null;
      if (run.status === 'waiting_user') run.status = 'running';
    }

    if (ev.kind === 'tool_call_started') run.toolInFlight = this._labels.tool(ev.name).name || this._labels.step_tool;
    else if (ev.kind === 'tool_call_finished') run.toolInFlight = '';
    run.lastEventAt = Date.now();

    const step = eventToStep(ev, this._labels);
    step.ts = new Date().toLocaleTimeString(I18n.getLanguage());
    run.steps.push(step);
    run.currentStep = step.detail ? `${step.kind} · ${step.detail}` : step.kind;

    if (this._built) this._render();
  }

  // Forgets every run: the widget follows one conversation at a time.
  clearRuns() {
    this._runs.clear();
    if (this._built) this._render();
  }

  // Mark a run terminal (e.g. after a cancel ack) and re-render.
  setRunStatus(runId, status) {
    this.setRunInfo(runId, { status });
  }

  // Hydrate a run from a persisted row: `{ agent, status, parentRunId,
  // startedAt, finishedAt, promptTokens, completionTokens, model, accountLabel }`,
  // timestamps as epoch milliseconds (a string is parsed, which only works for a
  // form `Date.parse` reads unambiguously - the host owns naive server
  // timestamps). `accountLabel` is the account the run's CLI ran on, ALREADY
  // translated by the host: this widget holds no engine or scope vocabulary of
  // its own, and an empty label is a run with no account behind it.
  //
  // A row is CREATED only when it comes with a `startedAt`: that is what tells
  // a real run apart from a bare status update about a run this widget never
  // saw, which must not invent a row the tree would then count.
  setRunInfo(runId, info) {
    if (!runId || !info) return;
    let run = this._runs.get(runId);
    if (!run) {
      if (info.startedAt == null) return;
      run = this._newRun(runId, info.agent);
      this._runs.set(runId, run);
    }
    if (info.agent) run.agent = String(info.agent);
    if (info.status && info.status !== run.status) {
      run.status = String(info.status);
      run.lastEventAt = Date.now();
    }
    if (info.parentRunId && info.parentRunId !== runId) run.parentRunId = String(info.parentRunId);
    if (info.model) run.model = String(info.model);
    // Set, not merged: '' is the answer for a run the host says has no account.
    if (info.accountLabel != null) run.accountLabel = String(info.accountLabel);
    const started = toMillis(info.startedAt);
    const finished = toMillis(info.finishedAt);
    if (started) run.startedAt = started;
    if (finished) run.finishedAt = finished;
    if (info.promptTokens != null) run.promptTokens = Number(info.promptTokens) || 0;
    if (info.completionTokens != null) run.completionTokens = Number(info.completionTokens) || 0;
    if (this._built) this._render();
  }

  // How many runs the expanded tree lists. A host that puts a badge next to this
  // widget has to read the number off the widget itself - deriving it from a
  // second source is how a badge ends up disagreeing with the list under it.
  get runCount() { return this._runs.size; }

  // True when any run is still in-flight (drives auto-hide).
  hasActivity() {
    for (const run of this._runs.values()) {
      if (!TERMINAL_STATUSES.has(run.status)) return true;
    }
    return false;
  }

  // True when any run is waiting on the operator (question/grant).
  hasWaiting() {
    for (const run of this._runs.values()) {
      if (run.status === 'waiting_user') return true;
    }
    return false;
  }

  _build() {
    this.innerHTML = '';
    this._root = document.createElement('div');
    this._root.className = 'tf-agent-activity';
    this.appendChild(this._root);
    this._root.addEventListener('click', (e) => this._onClick(e));
    this._root.addEventListener('keydown', (e) => {
      const reply = e.target.closest('[data-question-input]');
      if (reply && e.key === 'Enter') {
        e.preventDefault();
        this._submitQuestion(reply.closest('[data-run]')?.dataset.run, reply.value);
      }
    });
    this._built = true;
  }

  _activeRuns() {
    return [...this._runs.values()];
  }

  _backgroundCount() {
    let n = 0;
    for (const run of this._runs.values()) {
      if ((run.parentRunId || run.delegated) && !TERMINAL_STATUSES.has(run.status)) n += 1;
    }
    return n;
  }

  // The most recently active in-flight run drives the collapsed line.
  _driver() {
    let best = null;
    for (const run of this._runs.values()) {
      if (TERMINAL_STATUSES.has(run.status)) continue;
      if (!best || run.startedAt >= best.startedAt) best = run;
    }
    return best;
  }

  // What the driving run is doing NOW, with how long it has been at it. A run
  // that is running but has no tool in flight is waiting on its model - that is
  // work, so it reads "thinking", never "idle", and the clock keeps moving so a
  // long generation is visibly alive.
  _currentLine() {
    const best = this._driver();
    if (!best) return this._labels.idle;
    const agent = best.agent ? `${best.agent} · ` : '';
    const since = formatElapsed(Date.now() - best.lastEventAt);
    if (best.toolInFlight) return `${agent}${this._labels.step_tool} · ${best.toolInFlight} · ${since}`;
    if (best.status === 'running') return `${agent}${this._labels.thinking} · ${since}`;
    return `${agent}${best.currentStep || this._labels.idle}`;
  }

  // The account chip of a run. The label is the host's, already translated -
  // this widget renders the fact and holds no engine or scope vocabulary.
  _accountChip(run) {
    return run && run.accountLabel
      ? `<tf-chip size="sm" variant="outline">${esc(run.accountLabel)}</tf-chip>`
      : '';
  }

  // Re-renders the collapsed line once a second while something runs, so its
  // clock advances between events. Not while an operator card is open: a
  // re-render would wipe what they are typing into it.
  _syncClock(active, waiting) {
    const want = active && !waiting && this._level === 0 && this.isConnected;
    if (want && !this._clock) {
      this._clock = setInterval(() => this._render(), 1000);
    } else if (!want && this._clock) {
      clearInterval(this._clock);
      this._clock = null;
    }
  }

  disconnectedCallback() {
    if (this._clock) {
      clearInterval(this._clock);
      this._clock = null;
    }
  }

  _render() {
    this._paint();
    this._announceQuestion();
  }

  _paint() {
    const active = this.hasActivity();
    const waiting = this.hasWaiting();
    this._syncClock(active, waiting);
    // A host that already shows the foreground run in its own surface (the
    // chat does, beside the answer's waiting dots) asks for the bar only while
    // a delegated run works in the background or an operator card is pending.
    const foregroundOnly = this.hasAttribute('background-only') && this._backgroundCount() === 0;
    // Auto-hide: zero footprint when nothing runs and no card is pending.
    if ((!active || foregroundOnly) && !waiting && this._level === 0) {
      this._root.hidden = true;
      this._root.innerHTML = '';
      return;
    }
    this._root.hidden = false;
    this._root.dataset.variant = this._variant;
    this._root.dataset.level = String(this._level);

    if (this._level === 2 && this._detailRunId) {
      this._root.innerHTML = this._renderDetail(this._detailRunId);
      return;
    }
    if (this._level === 1) {
      this._root.innerHTML = this._renderTree();
      return;
    }
    this._root.innerHTML = this._renderBar(waiting);
  }

  _renderBar(waiting) {
    const bg = this._backgroundCount();
    const badge = bg
      ? `<span class="tf-aa-badge">${esc((bg === 1 ? this._labels.background_one : this._labels.background_many).replace('{n}', String(bg)))}</span>`
      : '';
    if (this._variant === 'chat-audio') {
      // Narrowest variant: dot + badge only.
      return `<button class="tf-aa-bar tf-aa-bar-audio ${waiting ? 'is-waiting' : ''}" data-action="expand" aria-label="${esc(this._labels.bar_aria)}">
        <span class="tf-aa-dot ${waiting ? 'is-waiting' : 'is-active'}"></span>
        ${badge}
      </button>`;
    }
    const line = waiting ? this._waitingLine() : this._currentLine();
    const waitingCard = waiting ? this._renderWaitingCards() : '';
    // A question card says who asks and what; the bar line above it would say
    // the first half again.
    if (waitingCard && this._hasQuestionCard()) {
      return `<div class="tf-aa-bar-wrap">${waitingCard}</div>`;
    }
    // The account belongs to the run the line is about - the same run, read
    // once, so the chip can never name one agent and the text another.
    const account = waiting ? '' : this._accountChip(this._driver());
    return `<div class="tf-aa-bar-wrap">
      <button class="tf-aa-bar ${waiting ? 'is-waiting' : ''}" data-action="expand">
        <span class="tf-aa-dot ${waiting ? 'is-waiting' : 'is-active'}"></span>
        <span class="tf-aa-line">${esc(line)}</span>
        ${account}
      </button>
      ${waitingCard}
    </div>`;
  }

  _waitingLine() {
    for (const run of this._runs.values()) {
      if (run.status === 'waiting_user') {
        return `${this._askerLabel(run)} ${this._labels.asks}`;
      }
    }
    return this._labels.idle;
  }

  _renderWaitingCards() {
    if (!this._cardsEnabled()) return '';
    const cards = [];
    for (const run of this._runs.values()) {
      if (run.question) cards.push(this._renderQuestionCard(run));
      if (run.permission) cards.push(this._renderPermissionCard(run));
    }
    return cards.join('');
  }

  _hasQuestionCard() {
    return this._cardsEnabled() && [...this._runs.values()].some((run) => run.question);
  }

  // Who asks the user. A conversation's own run carries no agent name, and
  // its start time (what a run row falls back to) says nothing to the person asked.
  _askerLabel(run) {
    return run.agent || this._labels.assistant;
  }

  _renderQuestionCard(run) {
    const q = run.question;
    // Laid out like the question of Code Studio: what is asked, then the
    // suggested answers as numbered rows. The suggestions may all miss what
    // the user means, so an answer of their own is always possible - in the
    // card, or in the host's own composer when the host says it takes it.
    const rows = (q.choices || []).slice(0, 4).map((c, i) =>
      `<tf-option-row class="tf-aa-ask-opt" marker="${i + 1}" label="${esc(c)}" data-choice="${esc(c)}"></tf-option-row>`,
    ).join('');
    const own = this._hostTakesAnswer()
      ? ''
      : `<div class="tf-aa-q-free">
          <tf-input data-question-input placeholder="${esc(rows ? this._labels.question_placeholder_choices : this._labels.question_placeholder)}"></tf-input>
          <tf-button variant="primary" size="sm" data-action="send-question" label="${esc(this._labels.answer)}"></tf-button>
        </div>`;
    return `<div class="tf-aa-ask tf-aa-card-question" data-run="${esc(run.runId)}" data-interaction="${esc(q.interactionId)}">
      <div class="tf-aa-ask-head"><svg class="icon" aria-hidden="true"><use href="#i-message"/></svg><span>${esc(this._labels.ask_head)}</span><span class="tf-aa-ask-who">${esc(this._askerLabel(run))}</span></div>
      <div class="tf-aa-ask-q">${esc(q.question)}</div>
      ${rows ? `<div class="tf-aa-ask-opts">${rows}</div>` : ''}
      ${own}
    </div>`;
  }

  // `answer-in="host"`: the host's composer takes the user's own answer (the
  // chat does, as Code Studio's composer does), so the card offers none.
  _hostTakesAnswer() {
    return (this.getAttribute('answer-in') || '') === 'host';
  }

  /// The question waiting for the user, if any: { runId, interactionId, choices }.
  pendingQuestion() {
    for (const run of this._runs.values()) {
      if (run.question) {
        return { runId: run.runId, interactionId: run.question.interactionId, choices: [...(run.question.choices || [])] };
      }
    }
    return null;
  }

  /// Answers the waiting question with the host's text (`answer-in="host"`).
  /// False when nothing waits or the text is empty.
  answerQuestion(answer) {
    const pending = this.pendingQuestion();
    const text = String(answer ?? '').trim();
    if (!pending || !text) return false;
    this._submitQuestion(pending.runId, text);
    return true;
  }

  // Tells the host when the waiting question changes, so its composer can
  // turn into the answer field and back.
  _announceQuestion() {
    const pending = this.pendingQuestion();
    const signature = pending ? pending.interactionId : '';
    if (signature === (this._askSignature || '')) return;
    this._askSignature = signature;
    this.dispatchEvent(new CustomEvent('question-change', { detail: pending, bubbles: true }));
  }

  _renderPermissionCard(run) {
    const p = run.permission;
    const { name, key } = this._labels.tool(p.toolName);
    return `<div class="tf-aa-card tf-aa-card-perm" data-run="${esc(run.runId)}" data-interaction="${esc(p.interactionId)}">
      <div class="tf-aa-card-head">${esc(runLabel(run))}</div>
      <div class="tf-aa-card-body">${esc(this._labels.perm_wants)} <strong>${key ? keyedNameHtml(name, key) : esc(name)}</strong> ${esc(this._labels.perm_of)} <strong>${esc(addonText(p.addonId))}</strong></div>
      <div class="tf-aa-perm-actions">
        <tf-button variant="ghost" data-perm="deny">${esc(this._labels.perm_deny)}</tf-button>
        <tf-button variant="ghost" data-perm="allow_once">${esc(this._labels.perm_allow_once)}</tf-button>
        <tf-button variant="ghost" data-perm="allow_for_run">${esc(this._labels.perm_allow_run)}</tf-button>
        <tf-button variant="primary" data-perm="always">${esc(this._labels.perm_always)}</tf-button>
      </div>
    </div>`;
  }

  _renderTree() {
    const runs = this._activeRuns();
    const roots = runs.filter((r) => !r.parentRunId);
    const head = `<div class="tf-aa-panel-head">
      <span class="tf-aa-panel-title">${esc(this._labels.runs_title)}</span>
      <tf-button variant="ghost" size="sm" icon="chevron-down" data-action="collapse" aria-label="${esc(this._labels.runs_title)}"></tf-button>
    </div>`;
    if (!runs.length) {
      return `${head}<div class="tf-aa-empty">${esc(this._labels.no_runs)}</div>`;
    }
    const render = (run, depth) => {
      const children = runs.filter((r) => r.parentRunId === run.runId);
      const tone = STATUS_TONE[run.status] || 'info';
      // A finished run is measured between its own two timestamps; only a run
      // still going is measured against the clock.
      const elapsed = formatElapsed((run.finishedAt || Date.now()) - run.startedAt);
      const tokens = run.promptTokens + run.completionTokens;
      const cancellable = !run.unmanaged && !TERMINAL_STATUSES.has(run.status);
      const row = `<div class="tf-aa-run" data-run="${esc(run.runId)}" style="--depth:${depth}">
        <button class="tf-aa-run-main" data-action="open-run" data-run-id="${esc(run.runId)}"${run.model ? ` title="${esc(run.model)}"` : ''}>
          <tf-chip status="${tone}" dot>${esc(runStatusText(run.status, this._labels))}</tf-chip>
          <span class="tf-aa-run-agent">${esc(runLabel(run))}</span>
          ${this._accountChip(run)}
          <span class="tf-aa-run-meta">${esc(elapsed)}${tokens > 0 || !run.unmanaged ? ` · ${esc(String(tokens))} ${esc(this._labels.tokens)}` : ''}</span>
        </button>
        ${cancellable ? `<tf-button variant="ghost" size="sm" data-action="cancel-run" data-run-id="${esc(run.runId)}">${esc(this._labels.cancel)}</tf-button>` : ''}
      </div>`;
      return row + children.map((c) => render(c, depth + 1)).join('');
    };
    return `${head}<div class="tf-aa-tree">${roots.map((r) => render(r, 0)).join('')}</div>`;
  }

  _renderDetail(runId) {
    const run = this._runs.get(runId);
    if (!run) {
      this._level = 1;
      return this._renderTree();
    }
    const tone = STATUS_TONE[run.status] || 'info';
    const head = `<div class="tf-aa-panel-head">
      <tf-button variant="ghost" size="sm" data-action="to-tree">‹ ${esc(this._labels.back)}</tf-button>
      <span class="tf-aa-panel-title">${esc(runLabel(run))}</span>
      ${this._accountChip(run)}
      <tf-chip status="${tone}" dot>${esc(runStatusText(run.status, this._labels))}</tf-chip>
    </div>`;
    const body = TfAgentActivity.renderTimeline(run.steps, this._labels);
    return `${head}<div class="tf-aa-detail">${body}</div>`;
  }

  _onClick(e) {
    const actionEl = e.target.closest('[data-action]');
    const choiceEl = e.target.closest('[data-choice]');
    const permEl = e.target.closest('[data-perm]');

    if (choiceEl) {
      const card = choiceEl.closest('[data-run]');
      this._submitQuestion(card?.dataset.run, choiceEl.getAttribute('data-choice'));
      return;
    }
    if (permEl) {
      const card = permEl.closest('[data-run]');
      this._submitPermission(card?.dataset.run, card?.dataset.interaction, permEl.getAttribute('data-perm'));
      return;
    }
    if (!actionEl) return;
    const action = actionEl.getAttribute('data-action');
    switch (action) {
      case 'expand':
        this._setLevel(1);
        break;
      case 'collapse':
        this._setLevel(0);
        break;
      case 'open-run':
        this._detailRunId = actionEl.getAttribute('data-run-id');
        this.dispatchEvent(new CustomEvent('agent-open-run', { detail: { runId: this._detailRunId }, bubbles: true }));
        this._setLevel(2);
        break;
      case 'to-tree':
        this._setLevel(1);
        break;
      case 'cancel-run':
        this.dispatchEvent(new CustomEvent('agent-cancel', { detail: { runId: actionEl.getAttribute('data-run-id') }, bubbles: true }));
        break;
      case 'send-question': {
        const card = actionEl.closest('[data-run]');
        const input = card?.querySelector('[data-question-input]');
        this._submitQuestion(card?.dataset.run, input?.value || '');
        break;
      }
      default:
        break;
    }
  }

  _submitQuestion(runId, answer) {
    if (!runId) return;
    const run = this._runs.get(runId);
    const interactionId = run?.question?.interactionId;
    if (!interactionId || answer == null || answer === '') return;
    this.dispatchEvent(new CustomEvent('agent-reply', {
      detail: { runId, interactionId, answer: String(answer) },
      bubbles: true,
    }));
    // Optimistic dismiss - the server confirms via interaction_resolved.
    if (run) run.question = null;
    if (run && run.status === 'waiting_user') run.status = 'running';
    this._render();
  }

  _submitPermission(runId, interactionId, decision) {
    if (!runId || !interactionId || !decision) return;
    this.dispatchEvent(new CustomEvent('agent-permission', {
      detail: { runId, interactionId, decision },
      bubbles: true,
    }));
    const run = this._runs.get(runId);
    if (run) run.permission = null;
    if (run && run.status === 'waiting_user') run.status = 'running';
    this._render();
  }
}

customElements.define('tf-agent-activity', TfAgentActivity);
export { TfAgentActivity, eventToStep };
