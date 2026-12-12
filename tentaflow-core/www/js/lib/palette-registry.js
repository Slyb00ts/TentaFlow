// =============================================================================
// File: lib/palette-registry.js
// Purpose: Providers of the dashboard command palette (Mod+K). A provider is
// registered under a scope ('platform' for the shell, one scope per open addon
// panel) and is either LOCAL (items held in the browser, matched here on text
// folded with the spec's diacritic table, so "lodz" finds "Łódź") or ASYNC
// (answered by a backend; cancellable, latest wins). `PaletteSearch` runs one
// typed text over every provider: local sections are computed synchronously,
// async sections follow with a loading state. `registerPanelPalette` turns a
// panel's `PanelShell.palette` (ADDON_BINARY_PROTOCOL §10.10) into providers.
// Example:
//   const off = registerPaletteProvider('platform', {
//     id: 'nav', label: () => I18n.t('palette.section_navigation'),
//     items: () => screens, run: (screen) => Router.navigate(screen.id),
//   });
//   const search = new PaletteSearch({ onUpdate: (sections) => render(sections) });
//   render(search.setQuery('lodz'));
// =============================================================================

import { foldText } from '/js/sdk-runtime/collection-query.js';
import { I18n } from '/js/i18n.js';

export const PLATFORM_SCOPE = 'platform';
export const DEFAULT_MAX_RESULTS = 8;
// PALETTE_MAX_RESULTS of the spec: the most an addon backend may answer.
export const MAX_RESULTS = 50;
// PALETTE min_query_chars bound of the spec.
export const MAX_MIN_QUERY_CHARS = 32;
// The most characters of a text a panel backend is sent: addons answer with
// the trimmed query cut to this many characters (the Notes cap), so the echo
// is compared with the same cut.
export const MAX_BACKEND_QUERY_CHARS = 256;
const DEFAULT_DEBOUNCE_MS = 120;
const BACKEND_TIMEOUT_MS = 10000;

// scope -> Map(id -> entry)
const scopes = new Map();
const listeners = new Set();
let registrationSeq = 0;

function notify() {
  for (const fn of [...listeners]) {
    try {
      fn();
    } catch (e) {
      console.warn('[palette] listener failed:', e);
    }
  }
}

function clampInt(value, min, max, fallback) {
  const n = Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(min, Math.trunc(n)));
}

function normalize(scope, provider) {
  if (typeof scope !== 'string' || scope === '') {
    throw new TypeError('registerPaletteProvider: scope must be a non-empty string');
  }
  if (!provider || typeof provider !== 'object') {
    throw new TypeError('registerPaletteProvider: provider must be an object');
  }
  const { id, label, items, search, run } = provider;
  if (typeof id !== 'string' || id === '') {
    throw new TypeError('registerPaletteProvider: provider.id must be a non-empty string');
  }
  if (typeof label !== 'string' && typeof label !== 'function') {
    throw new TypeError(`registerPaletteProvider(${id}): label must be a string or a function`);
  }
  if ((typeof items === 'function') === (typeof search === 'function')) {
    throw new TypeError(`registerPaletteProvider(${id}): exactly one of items() or search() is required`);
  }
  if (typeof run !== 'function') {
    throw new TypeError(`registerPaletteProvider(${id}): run(item) is required`);
  }
  const kind = typeof items === 'function' ? 'local' : 'async';
  return {
    key: `${scope}\u0000${id}`,
    scope,
    id,
    kind,
    seq: ++registrationSeq,
    source: provider,
    order: Number.isFinite(provider.order) ? provider.order : 0,
    maxResults: clampInt(provider.maxResults, 1, MAX_RESULTS, DEFAULT_MAX_RESULTS),
    minQueryChars: clampInt(provider.minQueryChars, 0, MAX_MIN_QUERY_CHARS, 1),
    debounceMs: clampInt(provider.debounceMs, 0, 2000, DEFAULT_DEBOUNCE_MS),
    showWhenEmpty: provider.showWhenEmpty !== false,
  };
}

/// Registers `provider` under `scope`, replacing a provider with the same id
/// there. Returns a function that removes exactly this registration (a later
/// replacement under the same id stays).
///
/// provider = {
///   id, label: string | () => string, order?: number (lower first),
///   maxResults?: 1..50 (default 8), run(item),
///   // local:
///   items(): object[], showWhenEmpty?: boolean (default true),
///   // async:
///   search(text, { signal }): Promise<object[]> | object[],
///   minQueryChars?: 0..32 (default 1), debounceMs?: number (default 120),
///   // item accessors, default item.title / .subtitle / .keywords / .icon / .shortcut / .id:
///   title?(item), subtitle?(item), keywords?(item), icon?(item), shortcut?(item), itemId?(item),
/// }
export function registerPaletteProvider(scope, provider) {
  const entry = normalize(scope, provider);
  let byId = scopes.get(scope);
  if (!byId) {
    byId = new Map();
    scopes.set(scope, byId);
  }
  byId.set(entry.id, entry);
  notify();
  return () => {
    const current = scopes.get(scope);
    if (current?.get(entry.id) !== entry) return;
    current.delete(entry.id);
    if (current.size === 0) scopes.delete(scope);
    notify();
  };
}

export function unregisterPaletteProvider(scope, id) {
  const byId = scopes.get(scope);
  if (!byId || !byId.delete(id)) return;
  if (byId.size === 0) scopes.delete(scope);
  notify();
}

/// Removes every provider of `scope` (a closed panel, a logout).
export function clearPaletteScope(scope) {
  if (!scopes.delete(scope)) return;
  notify();
}

/// Registered providers in section order: local before async (A.9: local hits
/// first, backend results below), then `order`, then registration order.
export function paletteProviders() {
  const all = [];
  for (const byId of scopes.values()) all.push(...byId.values());
  return all.sort((a, b) => (
    (a.kind === b.kind ? 0 : a.kind === 'local' ? -1 : 1)
    || a.order - b.order
    || a.seq - b.seq
  ));
}

/// Called on every registration change and by `paletteProvidersChanged()`.
export function subscribePaletteProviders(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/// A provider's items changed (a collection delta): an open palette
/// recomputes its local sections. Async sections are not re-sent.
export function paletteProvidersChanged() {
  notify();
}

// ----- matching -----

function text(value) {
  if (value === null || value === undefined) return '';
  return typeof value === 'string' ? value : String(value);
}

function accessor(entry, name) {
  const fn = entry.source[name];
  return typeof fn === 'function' ? fn : (item) => item?.[name];
}

/// `{ text, folded, tokens }` of a typed text: trimmed, folded, split on
/// whitespace. Every token must occur in an item for it to match.
export function prepareQuery(raw) {
  const trimmed = text(raw).trim();
  const folded = trimmed ? foldText(trimmed).replace(/\s+/g, ' ') : '';
  return { text: trimmed, folded, tokens: folded ? folded.split(' ') : [] };
}

// item -> folded strings. Keyed by the item object and checked against the
// raw strings, so an unchanged item is folded once however often it is
// listed, and a mutated one is folded again.
const foldCache = new WeakMap();

function foldedOf(item, title, rest) {
  if (item === null || typeof item !== 'object') {
    return { title, rest, ftitle: foldText(title), frest: foldText(rest) };
  }
  let cached = foldCache.get(item);
  if (cached && cached.title === title && cached.rest === rest) return cached;
  cached = { title, rest, ftitle: foldText(title), frest: rest ? foldText(rest) : '' };
  foldCache.set(item, cached);
  return cached;
}

const WORD_CHAR = /[\p{L}\p{N}]/u;

// Lower is better; -1 = no match. Whole text equal to the title, then a title
// prefix, a word start in the title, anywhere in the title, every token in
// the title, and last a match that needs the subtitle or keywords.
function score(folded, query) {
  const { ftitle, frest } = folded;
  for (const token of query.tokens) {
    if (!ftitle.includes(token) && !frest.includes(token)) return -1;
  }
  const whole = query.folded;
  if (ftitle === whole) return 0;
  const at = ftitle.indexOf(whole);
  if (at === 0) return 1;
  if (at > 0) return WORD_CHAR.test(ftitle[at - 1]) ? 3 : 2;
  for (const token of query.tokens) {
    if (!ftitle.includes(token)) return 5;
  }
  return 4;
}

function better(a, b) {
  return a.score - b.score || a.length - b.length || a.index - b.index;
}

function resultItem(entry, item, index) {
  const id = accessor(entry, 'itemId');
  const rawId = entry.source.itemId ? id(item) : item?.id;
  return {
    key: `${entry.key}\u0000${rawId ?? `#${index}`}`,
    title: text(accessor(entry, 'title')(item)),
    subtitle: text(accessor(entry, 'subtitle')(item)),
    icon: text(accessor(entry, 'icon')(item)),
    shortcut: text(accessor(entry, 'shortcut')(item)),
    run: () => entry.source.run(item),
  };
}

/// Best `entry.maxResults` items of a local provider for `query`, ranked.
/// Keeps only the current best k while scanning, so a 10k-item provider
/// costs one fold-cache lookup and a few substring tests per item.
export function rankLocal(entry, query) {
  let items;
  try {
    items = entry.source.items();
  } catch (e) {
    console.warn(`[palette] provider ${entry.id} items() failed:`, e);
    return [];
  }
  if (!Array.isArray(items) || items.length === 0) return [];
  const max = entry.maxResults;
  if (query.tokens.length === 0) {
    if (!entry.showWhenEmpty) return [];
    return items.slice(0, max).map((item, i) => resultItem(entry, item, i));
  }
  const getTitle = accessor(entry, 'title');
  const getSubtitle = accessor(entry, 'subtitle');
  const getKeywords = accessor(entry, 'keywords');
  const best = [];
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    const title = text(getTitle(item));
    const sub = text(getSubtitle(item));
    const kw = text(getKeywords(item));
    const rest = sub && kw ? `${sub}\n${kw}` : sub || kw;
    const s = score(foldedOf(item, title, rest), query);
    if (s < 0) continue;
    const hit = { score: s, length: title.length, index: i, item };
    if (best.length === max && better(hit, best[max - 1]) >= 0) continue;
    let at = best.length === max ? max - 1 : best.length;
    if (best.length === max) best.pop();
    best.push(hit);
    while (at > 0 && better(best[at], best[at - 1]) < 0) {
      [best[at], best[at - 1]] = [best[at - 1], best[at]];
      at -= 1;
    }
  }
  return best.map((hit) => resultItem(entry, hit.item, hit.index));
}

function labelOf(entry) {
  const { label } = entry.source;
  try {
    return text(typeof label === 'function' ? label() : label);
  } catch (e) {
    console.warn(`[palette] provider ${entry.id} label failed:`, e);
    return '';
  }
}

function abortError() {
  const err = new Error('palette search aborted');
  err.name = 'AbortError';
  return err;
}

// ----- one typed text over every provider -----

/// The palette's search: `setQuery` returns the sections at once (local ones
/// complete, async ones loading) and `onUpdate(sections)` follows when an
/// async section settles. A new text aborts every pending async search, and
/// an answer to an older text is dropped (latest wins).
///
/// section = { key, label, kind: 'local'|'async', status: 'ready'|'loading'|'error',
///             items: [{ key, title, subtitle, icon, shortcut, run }] }
/// Ready sections without items are left out.
export class PaletteSearch {
  constructor({ onUpdate, providers = paletteProviders, setTimer = setTimeout, clearTimer = clearTimeout } = {}) {
    this._onUpdate = typeof onUpdate === 'function' ? onUpdate : () => {};
    this._providers = providers;
    // Called through closures, never as methods: a browser's setTimeout and
    // clearTimeout throw "Illegal invocation" when their receiver is not the
    // window, which `this._setTimer(...)` would make this instance.
    this._setTimer = (fn, ms) => setTimer(fn, ms);
    this._clearTimer = (id) => clearTimer(id);
    this._query = { text: '', folded: '', tokens: [] };
    this._entries = [];
    this._local = new Map();
    // provider key -> { text, status, items, controller, timer }
    this._async = new Map();
    this._disposed = false;
  }

  get query() {
    return this._query.text;
  }

  setQuery(raw) {
    this._query = prepareQuery(raw);
    return this._recompute();
  }

  /// The provider set or a provider's items changed: local sections are
  /// recomputed, async ones are started only where none runs for this text.
  refresh() {
    return this._recompute();
  }

  sections() {
    const out = [];
    for (const entry of this._entries) {
      if (entry.kind === 'local') {
        const items = this._local.get(entry.key) ?? [];
        if (items.length) out.push({ key: entry.key, label: labelOf(entry), kind: 'local', status: 'ready', items });
        continue;
      }
      const state = this._async.get(entry.key);
      if (!state) continue;
      if (state.status === 'ready' && state.items.length === 0) continue;
      out.push({ key: entry.key, label: labelOf(entry), kind: 'async', status: state.status, items: state.items });
    }
    return out;
  }

  dispose() {
    this._disposed = true;
    for (const state of this._async.values()) this._cancel(state);
    this._async.clear();
    this._local.clear();
  }

  _recompute() {
    if (this._disposed) return [];
    this._entries = this._providers();
    this._local.clear();
    const live = new Set();
    for (const entry of this._entries) {
      live.add(entry.key);
      if (entry.kind === 'local') this._local.set(entry.key, rankLocal(entry, this._query));
      else this._startAsync(entry);
    }
    for (const [key, state] of this._async) {
      if (!live.has(key)) {
        this._cancel(state);
        this._async.delete(key);
      }
    }
    return this.sections();
  }

  _cancel(state) {
    if (state.timer !== null) this._clearTimer(state.timer);
    state.timer = null;
    state.controller.abort();
  }

  _startAsync(entry) {
    const { text: queryText } = this._query;
    const previous = this._async.get(entry.key);
    if (previous && previous.text === queryText && previous.entry === entry) return;
    if (previous) this._cancel(previous);
    if ([...queryText].length < entry.minQueryChars) {
      this._async.delete(entry.key);
      return;
    }
    const state = { entry, text: queryText, status: 'loading', items: [], controller: new AbortController(), timer: null };
    this._async.set(entry.key, state);
    const { signal } = state.controller;
    const settle = (status, items) => {
      if (signal.aborted || this._disposed || this._async.get(entry.key) !== state) return;
      state.status = status;
      state.items = items;
      this._onUpdate(this.sections());
    };
    state.timer = this._setTimer(() => {
      state.timer = null;
      if (signal.aborted) return;
      Promise.resolve()
        .then(() => entry.source.search(queryText, { signal }))
        .then((items) => {
          const list = Array.isArray(items) ? items.slice(0, entry.maxResults) : [];
          settle('ready', list.map((item, i) => resultItem(entry, item, i)));
        })
        .catch((e) => {
          if (signal.aborted || e?.name === 'AbortError') return;
          console.warn(`[palette] provider ${entry.id} search failed:`, e);
          settle('error', []);
        });
    }, entry.debounceMs);
  }
}

// ----- addon panel (PanelShell.palette, §10.10) -----

function isBackendAnswer(value, queryText) {
  return value !== null && typeof value === 'object' && value.query === queryText && Array.isArray(value.items);
}

function backendItems(items) {
  const out = [];
  for (const item of items) {
    if (out.length === MAX_RESULTS) break;
    if (item && typeof item === 'object' && typeof item.id === 'string' && typeof item.title === 'string') out.push(item);
  }
  return out;
}

/// Providers of one panel's `PanelShell.palette` projection
/// (`{ sources: [{id, label, collectionId, titleField, subtitleField, conditions, handler}],
///    commands: [{id, label, handler}], backend: {label, actionId, resultsPath, minQueryChars, handler} | null }`).
///
/// host = {
///   label(bindRef): string                 section / command label,
///   sourceItems(source): object[]          items of `source.collectionId` matching `source.conditions`,
///   run(handler, item | null)              runs a handler, `__item` = item (null for a command),
///   sendQuery(backend, text, onOutcome)    sends `backend.actionId` on the `latest` lane, params {"query": text}
///                                          (text cut to MAX_BACKEND_QUERY_CHARS); null = not sent,
///                                          `onOutcome({ failed, superseded })` follows the ack,
///   readResults(backend): any              the state value at `backend.resultsPath`,
///   subscribeResults(backend, fn): unsubscribe   fn(value) on every change of that path,
///   order?: number                         section order (default -10: before the platform's),
/// }
export function panelPaletteProviders(decl, host) {
  if (!decl || typeof decl !== 'object') return [];
  const order = Number.isFinite(host.order) ? host.order : -10;
  const providers = [];
  for (const source of Array.isArray(decl.sources) ? decl.sources : []) {
    const { titleField, subtitleField } = source;
    providers.push({
      id: `source:${source.id}`,
      label: () => host.label(source.label),
      order,
      items: () => host.sourceItems(source),
      title: (item) => item?.[titleField],
      subtitle: (item) => (subtitleField ? item?.[subtitleField] : ''),
      itemId: (item) => item?.id,
      run: (item) => host.run(source.handler, item),
    });
  }
  const commands = Array.isArray(decl.commands) ? decl.commands : [];
  if (commands.length) {
    providers.push({
      id: 'commands',
      label: () => I18n.t('palette.section_panel_commands'),
      order: order + 1,
      maxResults: MAX_RESULTS,
      items: () => commands,
      title: (command) => host.label(command.label),
      run: (command) => host.run(command.handler, null),
    });
  }
  const { backend } = decl;
  if (backend) {
    providers.push({
      id: 'backend',
      label: () => host.label(backend.label),
      order,
      maxResults: MAX_RESULTS,
      minQueryChars: backend.minQueryChars,
      search: (typed, { signal }) => new Promise((resolve, reject) => {
        const queryText = [...typed].slice(0, MAX_BACKEND_QUERY_CHARS).join('');
        const current = host.readResults(backend);
        if (isBackendAnswer(current, queryText)) {
          resolve(backendItems(current.items));
          return;
        }
        let unsubscribe = null;
        let timer = null;
        let done = false;
        const finish = () => {
          done = true;
          unsubscribe?.();
          clearTimeout(timer);
          signal.removeEventListener('abort', onAbort);
        };
        const onAbort = () => {
          finish();
          reject(abortError());
        };
        signal.addEventListener('abort', onAbort, { once: true });
        unsubscribe = host.subscribeResults(backend, (value) => {
          if (done || !isBackendAnswer(value, queryText)) return;
          finish();
          resolve(backendItems(value.items));
        });
        // The ack comes after the action's own messages (§6.5): an addon that
        // wrote nothing for this text by then writes nothing at all, and a
        // failed action answers nothing, so neither waits for the timeout.
        const onOutcome = (outcome) => {
          if (done || !outcome || outcome.superseded) return;
          if (outcome.failed) {
            finish();
            reject(new Error('palette backend action failed'));
            return;
          }
          const value = host.readResults(backend);
          finish();
          resolve(isBackendAnswer(value, queryText) ? backendItems(value.items) : []);
        };
        timer = setTimeout(() => {
          if (done) return;
          finish();
          reject(new Error('palette backend did not answer'));
        }, BACKEND_TIMEOUT_MS);
        Promise.resolve()
          .then(() => host.sendQuery(backend, queryText, onOutcome))
          .then((sent) => {
            if (done || sent !== null) return;
            finish();
            reject(new Error('palette query not sent'));
          })
          .catch((e) => {
            if (done) return;
            finish();
            reject(e);
          });
      }),
      run: (item) => host.run(backend.handler, item),
    });
  }
  return providers;
}

/// Registers the providers of an open panel under `scope` (replacing what
/// the scope held) and returns the function that removes them when the panel
/// closes.
export function registerPanelPalette(scope, decl, host) {
  const hadScope = scopes.has(scope);
  scopes.delete(scope);
  const providers = panelPaletteProviders(decl, host);
  if (providers.length === 0) {
    if (hadScope) notify();
    return () => {};
  }
  const byId = new Map();
  for (const provider of providers) {
    const entry = normalize(scope, provider);
    byId.set(entry.id, entry);
  }
  scopes.set(scope, byId);
  notify();
  return () => {
    if (scopes.get(scope) !== byId) return;
    scopes.delete(scope);
    notify();
  };
}
