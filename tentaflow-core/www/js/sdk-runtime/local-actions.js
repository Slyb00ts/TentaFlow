// =============================================================================
// File: sdk-runtime/local-actions.js
// Purpose: Executes handlers in the browser (ADDON_BINARY_PROTOCOL §10.3):
// all 22 LocalAction variants (with the list operations list_add /
// list_remove / list_move / list_replace on client arrays, e.g. tabs in `__ui`, and
// flush_debounce firing every waiting Debounce at once), the
// optimistic part and the FailurePolicy of
// Backend/Both handlers, and the server's `Command` messages (§6.6) that act
// on the page (ShowModal, HideModal, Focus, Scroll, Copy, Confirm, Toast,
// ResetForm). Every state or slot write of a local action is recorded as a
// local touch, so the freshness gate keeps a server message computed before
// it from undoing it (sdk-runtime/ui-freshness.js, rule `recordLocalTouch`).
// Example:
//   const exec = new LocalActionExecutor(host);
//   await exec.run({ kind: 'local', action: { kind: 'toggle', path } }, null);
//   await exec.runCommand({ kind: 'toast', tone: 'success', title: 'Saved' });
//   exec.flush();
//   exec.dispose();
// =============================================================================
//
// The host (addon-app.js; a fake in tests) owns the page:
//   store                          StateStore of the panel (read / applyLocal)
//   recordLocalTouch(touches)      UiFreshness.recordLocalTouch with the
//                                  actions still waiting for their ack
//   sendAction(handler, detail, opts)
//                                  sends a Backend/Both action, applying its
//                                  optimistic ops under its intent; calls
//                                  opts.onOutcome({ failed, hardLimit }) once.
//                                  opts.debounced marks the `then` of a
//                                  Debounce (fired or flushed): an edit the
//                                  user already made, which the host may hold
//                                  while the panel reopens instead of dropping.
//                                  opts.includeState: Map handler -> the
//                                  `include_state` values taken when the
//                                  Debounce was triggered (sent instead of
//                                  the values at send time)
//   captureIncludeState(handler)   the handler's `include_state` values now
//   dispatchClient(handler, detail, state, token, paintPending)
//                                  a Handler::Client event for the panel's
//                                  client module, with its `include_state`
//                                  values taken when the event happened;
//                                  `token` is clientToken() at the run's start
//   clientToken()                  which client module the panel runs now
//   showSlot(id, target?) / hideSlot(id, target?) / isSlotShown(id)
//                                  target: a queued command's binding
//                                  `{ el }` (default: the slot looked up now)
//   navigate(panelId)              another panel of the same addon
//   findComponent(id)              element rendered for Component.id or null
//   copy(text)                     Promise; clipboard write
//   confirm({ title, message, destructive, confirmLabel?, cancelLabel? })
//                                  Promise<boolean>
//   toast({ tone, title, body?, durationMs? })
//   failureToast(outcome)          the FailurePolicy::Toast message
//   recordLocalTiming(kind, ms)    K14
//
// Semantics the spec leaves to the client:
//   - A Validate that fails runs its `on_invalid` and stops the enclosing
//     Sequence, so a "validate, then submit" chain never submits bad input.
//   - Debounce is keyed by the Debounce node itself: a newer trigger of the
//     same handler cancels the older pending one, which then resolves without
//     running. FlushDebounce fires every waiting one of this executor now,
//     so its `then` runs once, as if its delay had just passed.
//   - A failed Backend/Both action is reverted by the host (its optimistic
//     ops and bound edits, whatever the policy); `toast` then shows the
//     failure and `custom` runs its LocalAction. `validation_failed` is not a
//     failure here: the addon answers it with field errors of its own.
//   - A Handler::Client takes its `include_state` values at once, before it
//     waits anywhere (the module's init, its queue, a Debounce trigger), and
//     consumes no intent: the module decides what reaches the server.
//   - A list operation's `value` BindRef is read from `opts.scope` (the
//     render store of the component or palette entry that fired it, so
//     `__item` names its element), otherwise from the panel store.

import '../components/tf-modal.js';
import '../components/tf-button.js';
import { I18n } from '../i18n.js';
import { LOCAL_WRITABLE_ROOTS, stateValuesEqual } from './state-store.js';
import { setOwn } from './bind-resolver.js';

export const LOCAL_ACTION_KINDS = Object.freeze([
  'show_modal', 'hide_modal', 'toggle_slot',
  'set_state', 'delete_state', 'toggle', 'increment',
  'navigate', 'focus', 'scroll', 'copy',
  'confirm', 'validate', 'debounce', 'sequence', 'conditional', 'noop',
  'list_add', 'list_remove', 'list_move', 'flush_debounce', 'list_replace',
]);

// Command kinds this runtime executes; the rest of §6.6 is ignored.
export const EXECUTED_COMMAND_KINDS = Object.freeze([
  'show_modal', 'hide_modal', 'focus', 'scroll', 'copy', 'confirm', 'toast', 'reset_form', 'download',
]);

// §10.3 limits, enforced by Core; the client only refuses to recurse deeper.
const MAX_DEPTH = 8;
const MAX_DEBOUNCE_MS = 5000;

// Returned by a step that stops the rest of its Sequence.
const HALT = Symbol('halt');

// How a Debounce wait ended.
const FIRED = Symbol('fired');
const SUPERSEDED = Symbol('superseded');
const FLUSHED = Symbol('flushed');

const HANDLER_KINDS = new Set(['local', 'backend', 'both', 'client']);

function isThenable(v) {
  return v != null && typeof v.then === 'function';
}

// Runs `next` after the step result `r`: at once for a plain value, after it
// settles for a Promise.
function afterStep(r, next) {
  return isThenable(r) ? r.then(next) : next(r);
}

const now = () => (typeof performance !== 'undefined' ? performance.now() : Date.now());

// ----- values -----

function isTruthy(v) {
  if (v == null || v === false || v === '' || v === 0 || v === 0n) return false;
  if (typeof v === 'number' && Number.isNaN(v)) return false;
  if (Array.isArray(v)) return v.length > 0;
  return true;
}

/// Evaluates a StateCondition (§10.3) against `read(path)`. The path pair
/// conditions compare two state values (the Notes create gate compares the
/// spent id with the reserved one); still O(1) reads.
function evaluateCondition(when, read) {
  if (!when || typeof when !== 'object') return false;
  const v = read(when.path);
  switch (when.kind) {
    case 'is_truthy': return isTruthy(v);
    case 'is_falsy': return !isTruthy(v);
    case 'equals': return stateValuesEqual(v ?? null, when.value ?? null);
    case 'not_equals': return !stateValuesEqual(v ?? null, when.value ?? null);
    case 'equals_path': return stateValuesEqual(v ?? null, read(when.other) ?? null);
    case 'not_equals_path': return !stateValuesEqual(v ?? null, read(when.other) ?? null);
    default: return false;
  }
}

// Increment keeps the stored kind: a Number stays a Number while the result
// is a safe integer, BigInt (i64 from the wire) stays BigInt.
function addDelta(current, delta) {
  const base = current == null ? 0 : current;
  if (typeof base !== 'number' && typeof base !== 'bigint') return null;
  if (typeof base === 'number' && !Number.isInteger(base)) return null;
  const sum = BigInt(base) + BigInt(delta);
  if (typeof base === 'bigint') return sum;
  return sum >= BigInt(Number.MIN_SAFE_INTEGER) && sum <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(sum) : sum;
}

/// `Copy` text: a literal, with `<bind:a.b.0>` replaced by the state value at
/// that path (dotted; an all-digit segment is an index).
function expandBindTemplate(text, read) {
  return String(text ?? '').replace(/<bind:([^<>\s]+)>/g, (_m, dotted) => {
    const path = dotted.split('.').filter(Boolean).map((seg) => (
      /^\d+$/.test(seg) ? { kind: 'index', value: Number(seg) } : { kind: 'key', value: seg }
    ));
    let v;
    try {
      v = read(path);
    } catch {
      v = undefined;
    }
    if (v == null) return '';
    return typeof v === 'object' ? JSON.stringify(v, (_k, x) => (typeof x === 'bigint' ? x.toString() : x)) : String(v);
  });
}

// ----- list operations (§10.3, N3) -----

function asList(v) {
  return Array.isArray(v) ? v.slice() : [];
}

// A map carrying a text `id` is identified by it (a tab `{id, kind}`).
function idOf(v) {
  return v !== null && typeof v === 'object' && !Array.isArray(v) && !(v instanceof Uint8Array)
    && typeof v.id === 'string' ? v.id : undefined;
}

/// Whether two list elements are the same element: two maps with a text
/// `id` when the ids are equal, any other two values when deeply equal.
export function sameListElement(a, b) {
  const ia = idOf(a);
  const ib = idOf(b);
  if (ia !== undefined && ib !== undefined) return ia === ib;
  return stateValuesEqual(a, b);
}

/// What `select_path` holds for an element: its `id` for a map carrying
/// one, else the element itself - what a List with that `selected_path`
/// reads.
export function selectionIdOf(v) {
  const id = idOf(v);
  return id === undefined ? v : id;
}

function indexOfEqual(list, value) {
  return list.findIndex((x) => sameListElement(x, value));
}

/// `list_add`: `value` appended unless the same element is there, oldest
/// elements dropped beyond `maxLen`. Returns the new array, or null when
/// nothing changed.
export function listAdd(current, value, maxLen) {
  const list = asList(current);
  if (indexOfEqual(list, value) >= 0) return null;
  list.push(value);
  const max = Math.max(1, Number(maxLen) || 1);
  while (list.length > max) list.shift();
  return list;
}

/// `list_replace`: `value` already there moves nothing; otherwise it takes
/// the place of the first element the same as `old`; with no such element
/// (or a null `old`) it is `list_add`. Returns the new array, or null when
/// nothing changed.
export function listReplace(current, old, value, maxLen) {
  const list = asList(current);
  if (indexOfEqual(list, value) >= 0) return null;
  const at = old === null ? -1 : indexOfEqual(list, old);
  if (at < 0) return listAdd(current, value, maxLen);
  list[at] = value;
  return list;
}

/// `list_remove`: every same element removed. `selected` is the value at
/// `select_path`; when it was the removed element's selection id the
/// selection moves to the selection id of the element that took its place,
/// else of the previous one, and becomes `undefined` on an empty array.
/// Returns `{ list, selected }` or null when nothing was removed.
export function listRemove(current, value, selected) {
  const before = asList(current);
  const at = indexOfEqual(before, value);
  if (at < 0) return null;
  const list = before.filter((x) => !sameListElement(x, value));
  let next = selected;
  if (selected !== undefined && stateValuesEqual(selected, selectionIdOf(before[at]))) {
    if (list.length === 0) next = undefined;
    else next = selectionIdOf(list[Math.min(at, list.length - 1)]);
  }
  return { list, selected: next };
}

/// `list_move`: the first same element moved by `delta` positions, clamped
/// to the ends. Returns the new array, or null when nothing moved.
export function listMove(current, value, delta) {
  const list = asList(current);
  const from = indexOfEqual(list, value);
  if (from < 0) return null;
  const d = typeof delta === 'bigint'
    ? Number(delta < -0x10000n ? -0x10000n : (delta > 0x10000n ? 0x10000n : delta))
    : Math.trunc(Number(delta) || 0);
  const to = Math.min(list.length - 1, Math.max(0, from + d));
  if (to === from) return null;
  const [moved] = list.splice(from, 1);
  list.splice(to, 0, moved);
  return list;
}

// ----- validation (catalog §1.5 ValidationRule) -----

const EMAIL_RE = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

// A `pattern` rule is an addon's regex run on the main thread: a long pattern
// or a long input could make one backtracking match freeze the page. Past
// these sizes (characters) the rule is not checked here, exactly like a regex
// this browser cannot compile - the addon validates the value again anyway.
const MAX_PATTERN_CHARS = 512;
const MAX_PATTERN_INPUT_CHARS = 4096;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const PHONE_RE = /^\+?[0-9 ()-]{6,20}$/;

function ibanValid(raw) {
  const s = raw.replace(/\s+/g, '').toUpperCase();
  if (!/^[A-Z]{2}[0-9]{2}[A-Z0-9]{10,30}$/.test(s)) return false;
  const moved = s.slice(4) + s.slice(0, 4);
  let rem = 0;
  for (const ch of moved) {
    const code = ch >= 'A' && ch <= 'Z' ? String(ch.charCodeAt(0) - 55) : ch;
    for (const d of code) rem = (rem * 10 + Number(d)) % 97;
  }
  return rem === 1;
}

function urlValid(raw, schemes) {
  let url;
  try {
    url = new URL(raw);
  } catch {
    return false;
  }
  const allowed = Array.isArray(schemes) && schemes.length > 0 ? schemes : ['https'];
  return allowed.includes(url.protocol.replace(/:$/, ''));
}

function isEmpty(v) {
  return v == null || v === '' || v === false || (Array.isArray(v) && v.length === 0);
}

/// True when `value` passes every rule. An empty value passes every rule but
/// `required` (an optional field may stay empty). `custom` rules are checked
/// by the addon, not here.
export function validateValue(rules, value) {
  if (!Array.isArray(rules)) return true;
  const empty = isEmpty(value);
  const text = value == null ? '' : String(value);
  for (const rule of rules) {
    if (!rule || typeof rule !== 'object') continue;
    if (rule.kind === 'required') {
      if (empty) return false;
      continue;
    }
    if (empty) continue;
    switch (rule.kind) {
      case 'min_length': if ([...text].length < Number(rule.value)) return false; break;
      case 'max_length': if ([...text].length > Number(rule.value)) return false; break;
      case 'min': if (!(Number(value) >= Number(rule.value))) return false; break;
      case 'max': if (!(Number(value) <= Number(rule.value))) return false; break;
      case 'pattern': {
        const source = String(rule.regex ?? '');
        if (source.length > MAX_PATTERN_CHARS || text.length > MAX_PATTERN_INPUT_CHARS) break;
        let re;
        try {
          re = new RegExp(`^(?:${source})$`, 'u');
        } catch {
          break;
        }
        if (!re.test(text)) return false;
        break;
      }
      case 'email': if (!EMAIL_RE.test(text)) return false; break;
      case 'url': if (!urlValid(text, rule.schemes)) return false; break;
      case 'iban': if (!ibanValid(text)) return false; break;
      case 'phone': if (!PHONE_RE.test(text)) return false; break;
      case 'uuid': if (!UUID_RE.test(text)) return false; break;
      case 'date_range':
        if (rule.min && text < rule.min) return false;
        if (rule.max && text > rule.max) return false;
        break;
      default: break;
    }
  }
  return true;
}

/// The value a form control holds: `checked` for a checkbox-like control,
/// otherwise `value`.
export function controlValue(el) {
  if (!el) return undefined;
  const tag = String(el.tagName || '').toLowerCase();
  if (tag === 'tf-checkbox' || tag === 'tf-toggle' || el.type === 'checkbox') return !!el.checked;
  return el.value;
}

// ----- confirm dialog -----

/// Confirmation on a `tf-modal`: resolves true on the confirm button, false on
/// cancel, ESC, backdrop or close.
export function confirmWithModal({ title, message, destructive = false, confirmLabel, cancelLabel } = {}) {
  return new Promise((resolve) => {
    const modal = document.createElement('tf-modal');
    modal.setAttribute('title', String(title ?? ''));
    modal.setAttribute('variant', 'modal');
    modal.setAttribute('size', 'sm');
    modal.setAttribute('data-sdk-confirm', '');

    const body = document.createElement('div');
    body.setAttribute('slot', 'body');
    body.textContent = String(message ?? '');
    modal.appendChild(body);

    const footer = document.createElement('div');
    footer.setAttribute('slot', 'footer');
    const cancel = document.createElement('tf-button');
    cancel.setAttribute('variant', 'ghost');
    cancel.setAttribute('data-action', 'cancel');
    cancel.textContent = cancelLabel || I18n.t('common.cancel');
    const ok = document.createElement('tf-button');
    ok.setAttribute('variant', destructive ? 'danger-solid' : 'primary');
    ok.setAttribute('data-action', 'confirm');
    ok.textContent = confirmLabel || I18n.t('common.confirm');
    footer.append(cancel, ok);
    modal.appendChild(footer);

    let settled = false;
    const finish = (result) => {
      if (settled) return;
      settled = true;
      modal.removeAttribute('open');
      modal.remove();
      resolve(result);
    };
    cancel.addEventListener('click', () => finish(false));
    ok.addEventListener('click', () => finish(true));
    modal.addEventListener('close', () => finish(false));

    document.body.appendChild(modal);
    modal.setAttribute('open', '');
  });
}

// ----- executor -----

// The ctx a Debounce's `then` runs with; `timing` stays shared, so the K14
// clock of the trigger still measures it.
function debouncedCtx(ctx) {
  return { ...ctx, debounced: true };
}

// Backend/Both/Client handlers under `node` that name `include_state`. Under a
// Debounce's `then` their values are taken at the trigger: a debounced send
// (fired, flushed or held across a reconnect) carries the `__ui` the user
// typed against, not what the panel shows by the time it leaves (another
// tab, another note). A Client handler's values are taken when the run
// starts, wherever it stands in the run (SPEC §3.2).
function includeStateHandlers(node, out = [], depth = 0) {
  if (!node || typeof node !== 'object' || depth > MAX_DEPTH * 4) return out;
  if (Array.isArray(node)) {
    for (const item of node) includeStateHandlers(item, out, depth + 1);
    return out;
  }
  if ((node.kind === 'backend' || node.kind === 'both' || node.kind === 'client')
    && Array.isArray(node.include_state) && node.include_state.length > 0) {
    out.push(node);
  }
  for (const value of Object.values(node)) {
    if (value && typeof value === 'object') includeStateHandlers(value, out, depth + 1);
  }
  return out;
}

// Whether `node` is, or holds, one of the handler nodes in `targets`.
function reaches(node, targets, depth = 0) {
  if (!node || typeof node !== 'object' || depth > MAX_DEPTH * 4) return false;
  if (targets.has(node)) return true;
  return Object.values(node).some((value) => value && typeof value === 'object' && reaches(value, targets, depth + 1));
}

// The waiting Debounce no other waiting one leads to; in a cycle, the first.
function outermost(entries) {
  return entries.find((entry) => !entries.some((other) => other !== entry
    && reaches(other.node.then, new Set([entry.node])))) ?? entries[0];
}

function clientHandlers(node) {
  return includeStateHandlers(node).filter((handler) => handler.kind === 'client');
}

// `ctx` with the `include_state` values of `handlers` taken now; values
// taken earlier in the run stay.
function withCapturedState(ctx, handlers, host) {
  const fresh = handlers.filter((handler) => !ctx.includeState?.has(handler));
  if (fresh.length === 0) return ctx;
  const includeState = new Map(ctx.includeState ?? []);
  for (const handler of fresh) includeState.set(handler, host.captureIncludeState(handler));
  return { ...ctx, includeState };
}

export class LocalActionExecutor {
  constructor(host) {
    if (!host || typeof host !== 'object') throw new TypeError('LocalActionExecutor: host is required');
    this._host = host;
    // Debounce node -> { timer, resolve }.
    this._debounces = new Map();
    this._disposed = false;
  }

  /// Runs a Handler (`{ kind: 'local' | 'backend' | 'both', ... }`) or a bare
  /// LocalAction (an inline `local_action` field). `detail` is the event
  /// detail merged into backend params; `opts.target` is the element that
  /// fired it (its slot becomes the action's touch), `opts.boundEdits` the
  /// bound-control edits tagged on the DOM event, `opts.clientToken` and
  /// `opts.includeState` the client module and the Client handlers' values of
  /// the run a result handler belongs to (default: the current ones).
  /// Resolves when every step,
  /// including dialogs and debounce waits, is done; backend sends do not wait
  /// for their ack.
  ///
  /// The one entry for what the user does on the panel (component events,
  /// shortcuts, the palette): nothing starts while the host reports the
  /// panel inert (`host.inert()`). A Debounce started earlier still fires
  /// through `_runHandler`, so its edit is held, not lost.
  async run(handler, detail = null, opts = {}) {
    if (this._disposed || !handler || typeof handler !== 'object') return;
    if (this._host.inert?.()) return;
    const timing = { start: now(), kind: timingKind(handler) };
    const ctx = {
      detail,
      target: opts.target ?? null,
      boundEdits: opts.boundEdits ?? [],
      scope: opts.scope ?? null,
      timing,
      // The client module this run belongs to: a client event that waited
      // (a dialog, a debounce) never reaches the module of a later shell.
      clientToken: opts.clientToken !== undefined ? opts.clientToken : this._host.clientToken?.() ?? null,
      includeState: opts.includeState ?? null,
    };
    // Before the first wait (a dialog, a debounce, a Sequence step that
    // waits): every Client handler the run can reach, its result handlers
    // included, carries the values of this moment.
    const started = withCapturedState(ctx, clientHandlers(handler), this._host);
    try {
      await this._runHandler(handler, started, 0);
    } catch (e) {
      console.error('[local-actions] handler failed:', e && e.message);
    } finally {
      if (timing.kind && !this._disposed) this._host.recordLocalTiming?.(timing.kind, now() - timing.start);
    }
  }

  /// Whether running `handler` now would do anything: false for a `noop`, a
  /// `conditional` whose branch for the current state is absent or does
  /// nothing, and a `sequence` of such steps. Read before `run` (a keyboard
  /// shortcut prevents the key's default only when its handler acts); the
  /// conditions read the same store `run` reads in its first step.
  wouldAct(handler, depth = 0) {
    if (this._disposed || !handler || typeof handler !== 'object' || depth > MAX_DEPTH) return false;
    if (HANDLER_KINDS.has(handler.kind)) {
      return handler.kind === 'local' ? this.wouldAct(handler.action, depth + 1) : true;
    }
    switch (handler.kind) {
      case 'noop': return false;
      case 'sequence':
        return (Array.isArray(handler.steps) ? handler.steps : []).some((step) => this.wouldAct(step, depth + 1));
      case 'conditional': {
        const branch = evaluateCondition(handler.when, (p) => this._host.store.read(p)) ? handler.then : handler.else;
        return branch ? this.wouldAct(branch, depth + 1) : false;
      }
      default: return true;
    }
  }

  /// Executes a server `Command` (§6.6). Not gated by freshness (they arrive
  /// in lane order) and takes no intent: it is the server's own message.
  /// `target` is the binding of a queued visibility command (`{ el }`, el null
  /// when no container existed then).
  async runCommand(command, target = null) {
    if (this._disposed || !command || typeof command !== 'object') return;
    const h = this._host;
    try {
      switch (command.kind) {
        case 'show_modal': h.showSlot(command.slot_id, target); break;
        case 'hide_modal': h.hideSlot(command.slot_id, target); break;
        case 'focus': this._focus(command.component_id); break;
        case 'scroll': this._scroll(command.component_id, command.behavior); break;
        case 'copy': await this._copy(String(command.value ?? '')); break;
        case 'download': {
          // A grant belongs to the authenticated binary connection. An
          // addon cannot turn this command into a URL or external fetch.
          const grant = command.signed_url_ref;
          const name = command.filename;
          if (typeof grant !== 'string' || !/^(?:az|fg)-[a-f0-9]{32}$/.test(grant)
            || typeof name !== 'string' || !/^[a-zA-Z0-9._-]{1,128}$/.test(name)
            || (grant.startsWith('az-') && !/\.zip$/i.test(name))) break;
          try {
            const [{ readAddonFile }, { downloadBytes }] = await Promise.all([
              import('../lib/addon-files.js'), import('../lib/download.js'),
            ]);
            const { bytes, mime } = await readAddonFile(grant, {
              maxBytes: 512 * 1024 * 1024, aborted: () => this._disposed,
            });
            if (!this._disposed) downloadBytes(name, bytes, mime);
          } catch {
            if (!this._disposed) h.toast({ tone: 'critical', title: I18n.t('common.error'), body: name });
          }
          break;
        }
        case 'toast':
          h.toast({
            tone: command.tone,
            title: command.title,
            body: command.body ?? null,
            durationMs: command.duration_ms ?? null,
          });
          break;
        case 'confirm': {
          const ok = await h.confirm({
            title: command.title,
            message: command.message,
            destructive: !!command.destructive,
            confirmLabel: command.confirm_label,
            cancelLabel: command.cancel_label,
          });
          if (ok && command.on_confirm_action && !this._disposed) {
            this._send({
              kind: 'backend',
              action_id: command.on_confirm_action,
              params: command.on_confirm_params ?? {},
              on_failure: { kind: 'toast' },
            }, { detail: null, target: null, boundEdits: [] });
          }
          break;
        }
        case 'reset_form': this._resetForm(command.component_id); break;
        default: break;
      }
    } catch (e) {
      console.error('[local-actions] command', command.kind, 'failed:', e && e.message);
    }
  }

  /// Fires every waiting Debounce now, as a `flush_debounce` step does. The
  /// host calls it before the panel goes away (teardown, page hide): a
  /// cancelled debounce would drop the user's last keystrokes.
  /// With `handlers` (a Set of handler nodes) only the Debounces whose `then`
  /// reaches one of them fire.
  flush(handlers = null) {
    if (!this._disposed) this._flushDebounces(handlers);
  }

  /// Cancels pending debounces; later calls do nothing. A host that must not
  /// lose them calls `flush` first.
  dispose() {
    this._disposed = true;
    for (const { timer, resolve } of this._debounces.values()) {
      clearTimeout(timer);
      resolve(SUPERSEDED);
    }
    this._debounces.clear();
  }

  // ---- handlers ----

  // Steps run synchronously and return a Promise only when they wait (a
  // dialog, a debounce, the clipboard). A Sequence of plain state writes
  // therefore finishes inside one task with no microtask between its steps,
  // so the subscribers that coalesce writes in a microtask (a collection
  // list re-running its query) see the handler's final state once instead
  // of every intermediate one.
  _runHandler(h, ctx, depth) {
    if (this._disposed) return HALT;
    if (depth > MAX_DEPTH) {
      console.warn('[local-actions] handler nested deeper than', MAX_DEPTH, '- stopped');
      return HALT;
    }
    if (!HANDLER_KINDS.has(h.kind)) return this._runAction(h, ctx, depth);
    if (h.kind === 'local') return this._runAction(h.action, ctx, depth);
    if (h.kind === 'client') {
      const state = ctx.includeState?.get(h) ?? this._host.captureIncludeState(h);
      this._host.dispatchClient(h, ctx.detail, state, ctx.clientToken, !!ctx.paintPending);
      return undefined;
    }
    this._send(h, ctx);
    return undefined;
  }

  _send(h, ctx) {
    this._host.sendAction(h, ctx.detail, {
      target: ctx.target,
      boundEdits: ctx.boundEdits,
      debounced: ctx.debounced === true,
      includeState: ctx.includeState ?? null,
      onOutcome: (outcome) => this._onOutcome(h, outcome, ctx),
    });
  }

  // `source` is the ctx of the run that sent the action: a failure handler
  // belongs to that panel state (client module, Client handler values), not
  // to the shell shown when the outcome arrives.
  _onOutcome(h, outcome, source) {
    // Only the Client handlers' values travel: a Backend/Both handler of the
    // failure run reads the state as it is then, like any run.
    const clientValues = [...(source.includeState ?? [])].filter(([handler]) => handler.kind === 'client');
    const origin = { clientToken: source.clientToken, includeState: new Map(clientValues) };
    if (this._disposed || !outcome || !outcome.failed) return;
    const policy = h.on_failure ?? { kind: h.kind === 'both' ? 'revert_optimistic' : 'toast' };
    if (outcome.hardLimit) {
      // The hard-limit notice names the cause; a generic one would repeat it.
      this._host.failureToast(outcome);
      if (policy.kind === 'custom' && policy.action) this.run(policy.action, null, origin);
      return;
    }
    if (policy.kind === 'toast') this._host.failureToast(outcome);
    else if (policy.kind === 'custom' && policy.action) this.run(policy.action, null, origin);
  }

  _runAction(a, ctx, depth) {
    if (!a || typeof a !== 'object') return undefined;
    const h = this._host;
    switch (a.kind) {
      case 'show_modal': this._slot(ctx, a.slot_id, true); return undefined;
      case 'hide_modal': this._slot(ctx, a.slot_id, false); return undefined;
      case 'toggle_slot': this._slot(ctx, a.slot_id, !h.isSlotShown(a.slot_id)); return undefined;
      case 'set_state': this._write(ctx, a.path, { kind: 'set', value: a.value }); return undefined;
      case 'delete_state': this._write(ctx, a.path, { kind: 'delete' }); return undefined;
      case 'toggle':
        this._write(ctx, a.path, { kind: 'set', value: !isTruthy(h.store.read(a.path)) });
        return undefined;
      case 'increment': {
        const next = addDelta(h.store.read(a.path), a.delta ?? 0);
        if (next === null) {
          console.warn('[local-actions] increment: the value at the path is not an integer');
          return undefined;
        }
        this._write(ctx, a.path, { kind: 'set', value: next });
        return undefined;
      }
      case 'navigate': h.navigate(a.panel_id); return undefined;
      case 'focus': this._focus(a.component_id); return undefined;
      case 'scroll': this._scroll(a.component_id, a.behavior); return undefined;
      case 'copy':
        return this._copy(expandBindTemplate(a.value, (p) => h.store.read(p))).then(() => undefined);
      case 'confirm':
        return this._wait(ctx, () => h.confirm({
          title: a.title, message: a.message, destructive: !!a.destructive,
        })).then((ok) => (!ok || this._disposed ? HALT : this._runHandler(a.then, ctx, depth + 1)));
      case 'validate': {
        const el = h.findComponent(a.field_component_id);
        if (validateValue(a.rules, controlValue(el))) return undefined;
        return afterStep(this._runAction(a.on_invalid, ctx, depth + 1), () => HALT);
      }
      case 'debounce': {
        // Values an outer wait (a Confirm) took at the click stay; the rest
        // are taken at the trigger.
        const trigger = withCapturedState(ctx, includeStateHandlers(a.then), h);
        return this._wait(trigger, () => this._debounce(a, trigger, depth))
          .then((outcome) => {
            // A flush already ran `then` in its own step.
            if (outcome === FLUSHED) return undefined;
            return outcome !== FIRED || this._disposed ? HALT : this._runHandler(a.then, debouncedCtx(trigger), depth + 1);
          });
      }
      case 'sequence':
        return this._runSteps(Array.isArray(a.steps) ? a.steps : [], 0, ctx, depth);
      case 'conditional': {
        const branch = evaluateCondition(a.when, (p) => h.store.read(p)) ? a.then : a.else;
        return branch ? this._runHandler(branch, ctx, depth + 1) : undefined;
      }
      case 'noop': return undefined;
      case 'flush_debounce': this._flushDebounces(); return undefined;
      case 'list_add':
      case 'list_replace':
      case 'list_remove':
      case 'list_move':
        this._listOp(a, ctx);
        return undefined;
      default:
        console.warn('[local-actions] unknown LocalAction kind:', a.kind);
        return undefined;
    }
  }

  // Steps from `from` on; continues asynchronously only after a step that
  // waits.
  _runSteps(steps, from, ctx, depth) {
    for (let i = from; i < steps.length; i++) {
      const r = this._runHandler(steps[i], ctx, depth + 1);
      if (isThenable(r)) {
        return r.then((v) => (v === HALT ? HALT : this._runSteps(steps, i + 1, ctx, depth)));
      }
      if (r === HALT) return HALT;
    }
    return undefined;
  }

  // A wait (dialog, debounce) is the user's or the timer's time, not the
  // executor's: the K14 clock restarts after it.
  async _wait(ctx, fn) {
    const result = await fn();
    ctx.timing.start = now();
    return result;
  }

  // A null value does nothing (§10.3); the BindRef is literal or bound.
  // A literal, a bound value or a record (a map of literals / bound values,
  // absent = null). A map whose `id` is null identifies nothing: no-op.
  _listValue(ref, ctx) {
    if (!ref || typeof ref !== 'object') return null;
    const store = ctx.scope ?? this._host.store;
    const plain = (r) => {
      if (r && r.kind === 'literal') return r.value ?? null;
      if (r && r.kind === 'bound' && Array.isArray(r.path)) return store.read(r.path) ?? null;
      return undefined;
    };
    if (ref.kind !== 'record') return plain(ref) ?? null;
    if (!Array.isArray(ref.fields) || ref.fields.length === 0) return null;
    const out = {};
    for (const f of ref.fields) {
      // `__` names are reserved (`BindRef::validate_record`): no element.
      const v = f && typeof f.name === 'string' && !f.name.startsWith('__') ? plain(f.value) : undefined;
      if (v === undefined) return null;
      setOwn(out, f.name, v);
    }
    if (Object.prototype.hasOwnProperty.call(out, 'id') && out.id === null) return null;
    return out;
  }

  _listOp(a, ctx) {
    const h = this._host;
    const value = this._listValue(a.value, ctx);
    if (value === null) return;
    const current = h.store.read(a.path);
    if (a.kind === 'list_add' || a.kind === 'list_replace') {
      const list = a.kind === 'list_add'
        ? listAdd(current, value, a.max_len)
        : listReplace(current, this._listValue(a.old, ctx), value, a.max_len);
      if (list) this._write(ctx, a.path, { kind: 'set', value: list });
      if (a.select_path) this._write(ctx, a.select_path, { kind: 'set', value: selectionIdOf(value) });
      return;
    }
    if (a.kind === 'list_move') {
      const list = listMove(current, value, a.delta);
      if (list) this._write(ctx, a.path, { kind: 'set', value: list });
      return;
    }
    const selected = a.select_path ? h.store.read(a.select_path) : undefined;
    const result = listRemove(current, value, selected);
    if (!result) return;
    this._write(ctx, a.path, { kind: 'set', value: result.list });
    if (!a.select_path || result.selected === selected) return;
    if (result.selected === undefined) this._write(ctx, a.select_path, { kind: 'delete' });
    else this._write(ctx, a.select_path, { kind: 'set', value: result.selected });
  }

  // Resolves FIRED when the timer runs out, SUPERSEDED when a newer trigger
  // or dispose replaces it, FLUSHED when a flush ran its `then`. The trigger's
  // own ctx (its event's bound edits) and depth are kept for that flush.
  _debounce(node, ctx, depth) {
    const pending = this._debounces.get(node);
    if (pending) {
      clearTimeout(pending.timer);
      pending.resolve(SUPERSEDED);
      // Re-armed, it moves to the end: the map's order is arming order, and
      // a flush runs the most recently armed of two outer Debounces leading
      // to one inner Debounce last, so the inner one leaves with that edit.
      this._debounces.delete(node);
    }
    const ms = Math.min(MAX_DEBOUNCE_MS, Math.max(0, Number(node.ms) || 0));
    return new Promise((resolve) => {
      const entry = {
        node,
        ctx,
        depth,
        resolve,
        timer: setTimeout(() => {
          if (this._debounces.get(node) === entry) this._debounces.delete(node);
          resolve(FIRED);
        }, ms),
      };
      this._debounces.set(node, entry);
    });
  }

  // Runs every waiting Debounce's `then` now, inside the flushing step, so
  // whatever the flush precedes in its Sequence happens after it. An addon
  // relies on that order: "flush, then switch the note" must send the
  // pending save of the old note before the switch, or the save's
  // optimistic edit (a newer intent) outlives the switch's answer and the
  // old title shows in the new note. The map is emptied first so a `then`
  // that triggers its Debounce again starts a fresh wait. A `then` that
  // itself waits returns a Promise; the flush does not wait for it.
  //
  // A `then` holding another Debounce starts it, so the outermost waiting
  // Debounce goes first: it re-arms the inner one with its newer edit
  // (superseding the older edit waiting there), and the inner one then
  // leaves once, with that newest edit. Flushing the inner one first would
  // send the older edit and leave the newer one waiting for a timer that a
  // panel being left never sees. Debounces a flushed `then` starts are
  // flushed too, until nothing matching waits. A node runs once per call:
  // one its own `then` starts again keeps its fresh wait.
  _flushDebounces(handlers = null) {
    const flushed = new Set();
    for (;;) {
      const pending = [...this._debounces.values()].filter((entry) => !flushed.has(entry.node)
        && (!handlers || reaches(entry.node.then, handlers)));
      if (pending.length === 0) return;
      const entry = outermost(pending);
      flushed.add(entry.node);
      this._debounces.delete(entry.node);
      clearTimeout(entry.timer);
      try {
        const r = this._runHandler(entry.node.then, debouncedCtx(entry.ctx), entry.depth + 1);
        if (isThenable(r)) r.catch((e) => console.error('[local-actions] flushed debounce failed:', e && e.message));
      } catch (e) {
        console.error('[local-actions] flushed debounce failed:', e && e.message);
      }
      entry.resolve(FLUSHED);
    }
  }

  _write(ctx, path, op) {
    const h = this._host;
    if (!Array.isArray(path) || path.length < 2) return;
    const root = path[0] && path[0].kind === 'key' ? path[0].value : null;
    if (!LOCAL_WRITABLE_ROOTS.has(root)) {
      console.warn('[local-actions] write outside __draft/__optimistic/__ui refused');
      return;
    }
    // The server never writes `__ui`, so its writes need no touch.
    if (root !== '__ui') h.recordLocalTouch({ paths: [path] });
    if (h.store.applyLocal(path, op)) ctx.paintPending = true;
    else console.warn('[local-actions] the state cannot hold the write');
  }

  _slot(ctx, slotId, show) {
    const h = this._host;
    if (typeof slotId !== 'string' || !slotId) return;
    ctx.paintPending = true;
    h.recordLocalTouch({ slots: [slotId] });
    if (show) h.showSlot(slotId);
    else h.hideSlot(slotId);
  }

  _focus(componentId) {
    const el = this._host.findComponent(componentId);
    if (el && typeof el.focus === 'function') el.focus();
  }

  _scroll(componentId, behavior) {
    const el = this._host.findComponent(componentId);
    if (!el || typeof el.scrollIntoView !== 'function') return;
    const b = behavior === 'smooth' ? 'smooth' : (behavior === 'instant' ? 'instant' : 'auto');
    el.scrollIntoView({ behavior: b, block: 'nearest' });
  }

  async _copy(text) {
    try {
      await this._host.copy(text);
    } catch (e) {
      console.warn('[local-actions] copy failed:', e && e.message);
    }
  }

  // ResetForm: a native form resets its inputs; tf-* controls inside it (or
  // the component itself) are cleared, without events - a reset is not an
  // edit to send.
  _resetForm(componentId) {
    const el = this._host.findComponent(componentId);
    if (!el) return;
    if (typeof el.reset === 'function') el.reset();
    const controls = [el, ...el.querySelectorAll('*')].filter((n) => /^tf-/i.test(n.tagName || ''));
    for (const c of controls) {
      const tag = c.tagName.toLowerCase();
      if (tag === 'tf-checkbox' || tag === 'tf-toggle') c.checked = false;
      else if ('value' in c && typeof c.value === 'string') c.value = '';
    }
  }
}

// K14 kind of a top-level run: local actions and the optimistic part of a
// Both handler are timed; a plain backend send is timed by its ack, a client
// event by its module segment instead.
function timingKind(h) {
  if (h.kind === 'local') return h.action && typeof h.action.kind === 'string' ? h.action.kind : 'local';
  if (h.kind === 'both') return 'both';
  if (h.kind === 'backend' || h.kind === 'client') return null;
  return typeof h.kind === 'string' ? h.kind : null;
}

export { HALT, isTruthy };
