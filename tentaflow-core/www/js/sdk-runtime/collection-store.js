// =============================================================================
// File: sdk-runtime/collection-store.js
// Purpose: The panel's keyed collections (ADDON_BINARY_PROTOCOL §6.9), held
// apart from the state store so a StateSnapshot, StateReset, a new PanelShell
// or a resync never clears them. Applies CollectionDelta (upserts, removes,
// reset, chunks until `final_chunk`) under the continuity rule of
// `CollectionDelta::continuity` (a window reaching back to the cursor
// applies, one already held is skipped, one starting after the cursor is a
// gap; a chunked reset is a transaction only its own next chunk continues),
// answers List queries (collection-query.js) with a result cached per
// collection version and counts items matching conditions, kept up to date
// per delta. A derived collection (`CollectionDecl.derive`) is computed here
// from its source: the distinct values of one field with their counts.
// CollectionPartitions keeps each panel's registry for the page lifetime, so
// reopening the panel resumes from its cursors instead of loading the
// collection again.
// Example:
//   const registry = new CollectionRegistry({ onGap: () => resyncPanel() });
//   registry.declare(shell.collections);
//   registry.bindValues(store);          // bound values of derive conditions
//   registry.applyDelta(decodedDelta);
//   const notes = registry.get('notes');
//   const off = notes.subscribe(() => render(notes.query(list.query, resolve)));
//   const trashed = notes.count(conditions, resolve);   // null while loading
//   encodeUiPanelOpen(..., JSON.stringify({ cursors: registry.reportCursors() }));
//   const kept = new CollectionPartitions();
//   const reg = kept.acquire({ owner: 'origin|user', panel: 'notes|main' }, onGap);
//   kept.release(reg);   // panel closed: rows and cursors stay
// =============================================================================

import {
  compileQuery, compileConditions, queryKey, sortIds, filterIds, foldText, foldField, matchesAll,
} from './collection-query.js';

// §6.9: CollectionDecl.max_items is 1..=10000.
const MAX_ITEMS_LIMIT = 10000;
// Query results kept per collection version (several lists may show one
// collection with different queries).
const QUERY_CACHE_SIZE = 8;
// Counts kept per collection, each updated by every delta. A folder tree
// binds one count per folder, so this is larger than the query cache; the
// least recently read go first.
const COUNT_CACHE_SIZE = 64;
// §6.9: a derived item id is a text of at most 128 bytes.
const DERIVED_ID_MAX_BYTES = 128;
const DERIVED_COUNT_FIELD = 'count';

/// What a receiver does with a delta (`CollectionDelta::continuity`, §6.9):
/// 'apply', 'held' (skipped, cursor kept) or 'gap' (changes are missing).
/// `cursor` mirrors the spec's `DeltaCursor` - `{ seq, resetting, reported }`
/// - or is null when the browser holds nothing, so only a reset can start.
/// A chunked reset is one transaction: while it is in progress only its next
/// chunk (`base_seq == cursor`) continues, any other newer window is a gap
/// and can never commit the half-built copy with its `final_chunk`. A reset
/// at or below the cursor (a late one of another sender) is held, except as
/// the first delta after the PanelOpen that reported the cursor.
export function deltaContinuity(delta, cursor) {
  const { reset, baseSeq, seq } = delta;
  if (cursor === null) return reset ? 'apply' : 'gap';
  if (reset && cursor.reported) return 'apply';
  if (seq <= cursor.seq) return 'held';
  if (reset) return 'apply';
  const continues = cursor.resetting ? baseSeq === cursor.seq : baseSeq <= cursor.seq;
  return continues ? 'apply' : 'gap';
}

/// The cursor after applying `delta` on top of `before`
/// (`CollectionDelta::cursor_after`): only a reset opens the transaction and
/// its `final_chunk` closes it.
export function deltaCursorAfter(delta, before) {
  return {
    seq: delta.seq,
    resetting: !delta.finalChunk && (delta.reset || (before !== null && before.resetting)),
    reported: false,
  };
}

function utf8Length(text) {
  let n = 0;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xd800 && c <= 0xdbff) {
      n += 4;
      i += 1;
    } else n += 3;
  }
  return n;
}

function itemId(item) {
  return item && typeof item === 'object' && !Array.isArray(item) && typeof item.id === 'string' && item.id
    ? item.id
    : null;
}

// Whether a condition over a field sees the same value: equal scalars, or
// arrays with equal elements (tags). Anything else counts as changed.
function sameFieldValue(a, b) {
  if (Object.is(a, b)) return true;
  if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (!Object.is(a[i], b[i])) return false;
  return true;
}

// Kept counts grouped for `_moveCounts`: `byEq` field -> folded text ->
// counts with a text `eq` condition on that field (each count under one
// field only), `scan` the rest, `watched` every field a condition reads.
function buildCountIndex(entries) {
  const byEq = new Map();
  const scan = [];
  const watched = new Set();
  for (const entry of entries) {
    for (const name of entry.fields) watched.add(name);
    const eq = entry.conditions.find((c) => c.op === 'eq' && typeof c.value === 'string' && c.folded !== null);
    if (!eq) {
      scan.push(entry);
      continue;
    }
    let byValue = byEq.get(eq.field);
    if (!byValue) {
      byValue = new Map();
      byEq.set(eq.field, byValue);
    }
    const list = byValue.get(eq.folded);
    if (list) list.push(entry);
    else byValue.set(eq.folded, [entry]);
  }
  return { byEq, scan, watched };
}

// Calls `fn(entry)` for every count `item` may match: the scanned ones and
// those whose text `eq` value is the item's (a text `eq` never matches a
// value that is not text).
function forCountCandidates(index, item, folded, fn) {
  for (const entry of index.scan) fn(entry);
  for (const [name, byValue] of index.byEq) {
    if (typeof item[name] !== 'string') continue;
    const list = byValue.get(folded(item, name));
    if (list) for (const entry of list) fn(entry);
  }
}

function touchesFields(entry, changed) {
  for (const name of entry.fields) if (changed.has(name)) return true;
  return false;
}

function toSeqNumber(v) {
  if (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0) return v;
  if (typeof v === 'bigint' && v >= 0n && v <= BigInt(Number.MAX_SAFE_INTEGER)) return Number(v);
  return null;
}

// `resolve(bindRef)` from a resolver function or a store with `read(path)`.
function toResolver(uiValues) {
  if (typeof uiValues === 'function') return uiValues;
  if (uiValues && typeof uiValues.read === 'function') {
    return (ref) => (ref.kind === 'literal' ? ref.value : uiValues.read(ref.path));
  }
  return null;
}

class Collection {
  constructor(id, maxItems) {
    this.id = id;
    this.maxItems = maxItems;
    this._items = new Map();
    // Last applied seq; null = never received (the next delta must reset).
    this.seq = null;
    // A chunked reset (a reset delta without `final_chunk`) is built here
    // and replaces the rows only with its final chunk, so the rows on screen
    // never shrink to the first chunk: { items, folded, seq } or null.
    this._staged = null;
    // `seq` is the cursor the last PanelOpen reported and no delta applied
    // since: its answer may restart the collection from a lower seq.
    this._reported = false;
    this._version = 0;
    // True from a delta without `final_chunk` until the one that has it.
    this._loading = true;
    // A gap was reported; deltas that do not continue the cursor are ignored
    // until the resync answers with a continuation or a reset.
    this.stalled = false;
    this._listeners = new Set();
    // item id -> { field: folded text }, for the current element of each id:
    // rewritten on every upsert, dropped on remove / reset.
    this._folded = new Map();
    // Fields some query compared as text. They are folded when an item
    // arrives, so a keystroke never folds 10 000 titles on its own.
    this._foldFields = new Set();
    // sort key text -> { version, ids }: every id in that order. Sorting is
    // per data version; a filter change only walks the cached order.
    this._orders = new Map();
    // Bumped when an id is added or removed (the id order changes).
    this._structural = 0;
    this._queryCache = new Map();
    // condition key -> { conditions, count }, current for the committed rows.
    this._counts = new Map();
    // The kept counts grouped for `_moveCounts`; rebuilt when one comes or goes.
    this._countIndex = null;
    // Internal observers of committed changes (derived collections):
    // fn({ reset, changes: [{ prev, next }] }). Unlike `_listeners` they
    // outlive the renderers of a panel session.
    this._observers = new Set();
  }

  /// True until the rows of a reset are complete (`final_chunk`).
  get loading() {
    return this._loading;
  }

  /// Whether the client computes this collection (never sent deltas).
  get derived() {
    return false;
  }

  /// Bumped by every applied delta; a renderer compares it to skip work.
  get version() {
    return this._version;
  }

  get size() {
    return this._items.size;
  }

  item(id) {
    return this._items.get(id);
  }

  /// `fn(collection)` after every applied delta; returns the unsubscribe.
  subscribe(fn) {
    this._listeners.add(fn);
    return () => this._listeners.delete(fn);
  }

  /// `{ ids, total }`: ids matching the List query in its order, and the
  /// number of items in the collection. `resolve(bindRef)` reads the current
  /// value of a bound condition / search reference (or `uiValues` is a store
  /// with `read(path)`).
  query(descriptor, uiValues) {
    const plan = compileQuery(descriptor ?? {}, toResolver(uiValues));
    const key = queryKey(plan);
    const cached = this._queryCache.get(key);
    if (cached && cached.version === this._version) return { ids: cached.ids, total: this._items.size };
    for (const name of plan.fields) this._foldFields.add(name);
    const folded = (item, name) => this._foldedField(item, name);
    const ids = filterIds(plan, this._order(plan.sort, folded), this._items, folded);
    this._queryCache.delete(key);
    this._queryCache.set(key, { version: this._version, ids });
    if (this._queryCache.size > QUERY_CACHE_SIZE) {
      this._queryCache.delete(this._queryCache.keys().next().value);
    }
    return { ids, total: this._items.size };
  }

  /// Items matching every condition (`[{ field, op, value }]`, a null value
  /// switches its condition off), or null while the collection loads, so a
  /// counter never shows a partial number. A chunked reset staged behind
  /// complete rows keeps counting those rows. Kept per condition set and
  /// moved by each delta's changed items, not recounted.
  count(conditions, uiValues) {
    if (!this._countable()) return null;
    const compiled = compileConditions(conditions, toResolver(uiValues));
    const key = queryKey(compiled.conditions);
    const hit = this._counts.get(key);
    if (hit) {
      this._counts.delete(key);
      this._counts.set(key, hit);
      return hit.count;
    }
    for (const name of compiled.fields) this._foldFields.add(name);
    const folded = (item, name) => this._foldedField(item, name);
    let count = 0;
    if (compiled.conditions.length === 0) count = this._items.size;
    else {
      for (const item of this._items.values()) {
        if (matchesAll(compiled.conditions, item, folded)) count += 1;
      }
    }
    const fields = [...new Set(compiled.conditions.map((cond) => cond.field))];
    this._counts.set(key, { conditions: compiled.conditions, fields, count });
    if (this._counts.size > COUNT_CACHE_SIZE) this._counts.delete(this._counts.keys().next().value);
    this._countIndex = null;
    return count;
  }

  // Moves every kept count by the changed items: the replaced element is
  // matched on fresh folds (the cache already holds the new element's). Two
  // shortcuts keep a large delta from matching every item against all 64
  // counts: a count whose condition fields all kept their values is left as
  // it was, and a count with a text `eq` condition (one per folder) is only
  // matched by items holding that value.
  _moveCounts(changes) {
    if (this._counts.size === 0 || changes.length === 0) return;
    const index = this._countIndex ?? (this._countIndex = buildCountIndex(this._counts.values()));
    const folded = (item, name) => this._foldedField(item, name);
    for (const { prev, next } of changes) {
      // null: the item came or went, every count may move.
      let changed = null;
      if (prev !== undefined && next !== undefined) {
        changed = new Set();
        for (const name of index.watched) {
          if (!sameFieldValue(prev[name], next[name])) changed.add(name);
        }
        if (changed.size === 0) continue;
      }
      if (prev !== undefined) {
        // The old element's folds, made once for all counts.
        const prevFolds = new Map();
        const foldedPrev = (item, name) => {
          if (!prevFolds.has(name)) prevFolds.set(name, foldField(item, name));
          return prevFolds.get(name);
        };
        forCountCandidates(index, prev, foldedPrev, (entry) => {
          if (changed !== null && !touchesFields(entry, changed)) return;
          if (matchesAll(entry.conditions, prev, foldedPrev)) entry.count -= 1;
        });
      }
      if (next !== undefined) {
        forCountCandidates(index, next, folded, (entry) => {
          if (changed !== null && !touchesFields(entry, changed)) return;
          if (matchesAll(entry.conditions, next, folded)) entry.count += 1;
        });
      }
    }
  }

  // The committed rows are a complete set: received, and not in the middle
  // of a chunked update applied chunk by chunk.
  _countable() {
    return this.seq !== null && !(this._loading && this._staged === null);
  }

  _observe(fn) {
    this._observers.add(fn);
    return () => this._observers.delete(fn);
  }

  _foldedField(item, name) {
    let entry = this._folded.get(item.id);
    if (entry === undefined) {
      entry = Object.create(null);
      this._folded.set(item.id, entry);
    }
    let f = entry[name];
    if (f === undefined) {
      f = foldText(item[name]);
      entry[name] = f;
    }
    return f;
  }

  // The folds of the fields queries use, computed when the item arrives.
  _foldItem(item) {
    const entry = Object.create(null);
    for (const name of this._foldFields) {
      const v = item[name];
      if (typeof v === 'string') entry[name] = foldText(v);
    }
    return entry;
  }

  // Every id in the order of `sort`; cached per data version and sort key.
  _order(sort, folded) {
    const key = sort.length === 0 ? '' : JSON.stringify(sort);
    const hit = this._orders.get(key);
    if (hit && hit.version === this._version) return hit.ids;
    let ids;
    if (sort.length === 0 && hit && hit.structural === this._structural) {
      // Id order changes only when an id comes or goes.
      ids = hit.ids;
    } else {
      ids = sortIds(sort, this._items, folded);
    }
    this._orders.set(key, { version: this._version, structural: this._structural, ids });
    return ids;
  }

  /// The seq the next delta must continue: the staged reset's while one is
  /// being built.
  get cursor() {
    return this._staged ? this._staged.seq : this.seq;
  }

  /// The ids a delta builds on (the staged reset's while one is being built).
  get _baseItems() {
    return this._staged ? this._staged.items : this._items;
  }

  /// Forgets a half-built chunked reset (the panel reopens and reports the
  /// committed cursor, or max_items starts the collection over). The committed rows are
  /// complete again; the addon resends the reset after the resync.
  dropStaged() {
    if (this._staged === null) return;
    this._staged = null;
    if (this.seq !== null) this._loading = false;
  }

  /// The spec's `DeltaCursor` of this collection, or null when nothing was
  /// received.
  get deltaCursor() {
    const seq = this.cursor;
    if (seq === null) return null;
    return { seq, resetting: this._staged !== null, reported: this._reported };
  }

  _apply(delta, seq) {
    if (delta.reset) {
      this._staged = delta.finalChunk ? null : { items: new Map(), folded: new Map(), seq: null };
    }
    const staged = this._staged;
    const items = staged ? staged.items : this._items;
    const folded = staged ? staged.folded : this._folded;
    let structural = false;
    // Every committed row replaced: counts and observers start over.
    let replaced = !!(delta.reset && !staged);
    if (replaced) {
      items.clear();
      folded.clear();
      structural = true;
    }
    // [{ prev, next }] of the committed rows this delta changed.
    const changes = staged || replaced ? null : [];
    for (const id of delta.removes) {
      const prev = items.get(id);
      if (items.delete(id)) {
        structural = true;
        if (changes) changes.push({ prev, next: undefined });
      }
      folded.delete(id);
    }
    for (const item of delta.upserts) {
      const id = itemId(item);
      if (id === null) continue;
      const prev = items.get(id);
      if (prev === undefined) structural = true;
      items.set(id, item);
      folded.set(id, this._foldItem(item));
      if (changes) changes.push({ prev, next: item });
    }
    this.stalled = false;
    this._reported = false;
    this._loading = !delta.finalChunk;
    if (staged) {
      staged.seq = seq;
      // Nothing on screen changed yet: no version, no listeners.
      if (!delta.finalChunk) return;
      this._items = staged.items;
      this._folded = staged.folded;
      this._staged = null;
      structural = true;
      replaced = true;
    }
    if (structural) this._structural += 1;
    this.seq = seq;
    this._version += 1;
    this._queryCache.clear();
    if (replaced) {
      this._counts.clear();
      this._countIndex = null;
    }
    else this._moveCounts(changes);
    const change = { reset: replaced, changes: changes ?? [] };
    for (const fn of [...this._observers]) {
      try {
        fn(change);
      } catch (e) {
        console.error('[collection-store] observer threw:', e && e.message);
      }
    }
    for (const fn of [...this._listeners]) {
      try {
        fn(this);
      } catch (e) {
        console.error('[collection-store] listener threw:', e && e.message);
      }
    }
  }
}

/// A collection the client computes from another one (`CollectionDecl.
/// derive`, §6.9): one item `{ id: value, count }` per distinct text value
/// of `field` - each element of an array field, or the text itself - over
/// the source items matching `conditions`. Beyond `maxItems` the values with
/// the highest count are kept, ties by id. Follows its source delta by delta:
/// only the values of changed source items are recounted, so a tag list
/// costs a few map updates per note change, not a pass over 10 000 notes.
class DerivedCollection extends Collection {
  constructor(id, maxItems, derive) {
    super(id, maxItems);
    this.derive = derive;
    this._source = null;
    this._unobserve = null;
    // value -> number of matching source items holding it (> 0 only).
    this._valueCounts = new Map();
    this._conditions = [];
    // `{ read(path), subscribe(path, fn) }` of the panel (bound conditions).
    this._values = null;
    this._valueOffs = [];
    this._changeSeq = 0;
    // The kept set was cut to `maxItems` at the last publish.
    this._cut = false;
    this._sourceLoading = true;
  }

  get derived() {
    return true;
  }

  get loading() {
    return this._source === null || this._source.loading;
  }

  _countable() {
    return this._source !== null && this.seq !== null && this._source._countable();
  }

  /// Follows `source` (a non-derived collection of the same registry).
  attach(source, values) {
    if (this._unobserve) this._unobserve();
    this._source = source;
    this._unobserve = source._observe((change) => this._onSourceChange(change));
    this.bindValues(values);
  }

  /// Bound condition values come from `values`; null drops them (each
  /// bound condition is then off) without recomputing.
  bindValues(values, { rebuild = true } = {}) {
    for (const off of this._valueOffs) off();
    this._valueOffs = [];
    this._values = values ?? null;
    if (this._values) {
      for (const c of Array.isArray(this.derive.conditions) ? this.derive.conditions : []) {
        const v = c && c.value;
        if (v && v.kind === 'bound' && Array.isArray(v.path)) {
          this._valueOffs.push(this._values.subscribe(v.path, () => this._rebuild()));
        }
      }
    }
    if (rebuild && this._source) this._rebuild();
  }

  detach() {
    for (const off of this._valueOffs) off();
    this._valueOffs = [];
    if (this._unobserve) this._unobserve();
    this._unobserve = null;
    this._source = null;
  }

  _resolve(ref) {
    if (ref.kind === 'literal') return ref.value;
    return this._values ? this._values.read(ref.path) : undefined;
  }

  // Distinct valid values of the derive field of one source item.
  _valuesOf(item) {
    const raw = item[this.derive.field];
    const list = Array.isArray(raw) ? raw : [raw];
    const out = new Set();
    for (const v of list) {
      if (typeof v === 'string' && v !== '' && (v.length * 3 <= DERIVED_ID_MAX_BYTES
        || utf8Length(v) <= DERIVED_ID_MAX_BYTES)) out.add(v);
    }
    return out;
  }

  _add(item, by, touched) {
    for (const v of this._valuesOf(item)) {
      const next = (this._valueCounts.get(v) ?? 0) + by;
      if (next > 0) this._valueCounts.set(v, next);
      else this._valueCounts.delete(v);
      if (touched) touched.add(v);
    }
  }

  _rebuild() {
    const source = this._source;
    if (!source) return;
    const compiled = compileConditions(this.derive.conditions, (ref) => this._resolve(ref));
    this._conditions = compiled.conditions;
    for (const name of compiled.fields) source._foldFields.add(name);
    this._valueCounts = new Map();
    const folded = (item, name) => source._foldedField(item, name);
    for (const item of source._items.values()) {
      if (matchesAll(this._conditions, item, folded)) this._add(item, 1, null);
    }
    this._publish(null, true);
  }

  _onSourceChange({ reset, changes }) {
    if (reset) {
      this._rebuild();
      return;
    }
    const source = this._source;
    const folded = (item, name) => source._foldedField(item, name);
    const touched = new Set();
    for (const { prev, next } of changes) {
      if (prev !== undefined && matchesAll(this._conditions, prev, foldField)) this._add(prev, -1, touched);
      if (next !== undefined && matchesAll(this._conditions, next, folded)) this._add(next, 1, touched);
    }
    // A finished chunked update changes `loading` even with no new count.
    this._publish(touched, source.loading !== this._sourceLoading);
  }

  // Turns the value counts into upserts / removes of the derived items.
  // `touched` (values whose count moved) narrows the diff while every value
  // fits; a cut to `maxItems` is recomputed whole.
  _publish(touched, force) {
    this._sourceLoading = this._source ? this._source.loading : true;
    const counts = this._valueCounts;
    const over = counts.size > this.maxItems;
    const upserts = [];
    const removes = [];
    const upsertIf = (value, count) => {
      const held = this._items.get(value);
      if (!held || held[DERIVED_COUNT_FIELD] !== count) upserts.push({ id: value, [DERIVED_COUNT_FIELD]: count });
    };
    if (touched && !over && !this._cut) {
      for (const value of touched) {
        const count = counts.get(value);
        if (count === undefined) {
          if (this._items.has(value)) removes.push(value);
        } else upsertIf(value, count);
      }
    } else {
      let kept = counts;
      if (over) {
        const top = [...counts].sort((a, b) => (b[1] - a[1]) || (a[0] < b[0] ? -1 : (a[0] > b[0] ? 1 : 0)));
        kept = new Map(top.slice(0, this.maxItems));
      }
      for (const id of this._items.keys()) if (!kept.has(id)) removes.push(id);
      for (const [value, count] of kept) upsertIf(value, count);
    }
    this._cut = over;
    if (upserts.length === 0 && removes.length === 0 && !force) return;
    this._changeSeq += 1;
    this._apply({ reset: false, upserts, removes, finalChunk: true }, this._changeSeq);
  }
}

function sameDerive(a, b) {
  return queryKey(a) === queryKey(b);
}

export class CollectionRegistry {
  /// `onGap(collectionId)` runs when a delta does not continue the cursor:
  /// the panel resyncs, sending `cursors()` with its PanelOpen.
  constructor({ onGap } = {}) {
    this.setGapHandler(onGap);
    this._collections = new Map();
    // `{ read(path), subscribe(path, fn) }` the derived collections resolve
    // bound conditions through (the panel's state store).
    this._values = null;
  }

  /// A registry kept by CollectionPartitions outlives the panel session that
  /// filled it; the next session takes over the gap reports.
  setGapHandler(onGap) {
    if (typeof onGap !== 'function') throw new TypeError('CollectionRegistry: onGap must be a function');
    this._onGap = onGap;
  }

  /// `PanelShell.collections` (`[{ id, maxItems, derive }]`). A collection
  /// already held keeps its items and cursor; only its limit follows the
  /// shell. A held collection the shell no longer declares is dropped: its
  /// addon stopped sending it, so its rows and cursor would only go stale. A
  /// derived collection follows its declared source; a changed derive
  /// declaration computes it again.
  declare(decls) {
    if (!Array.isArray(decls)) return;
    const declared = new Set();
    const derivedDecls = [];
    for (const decl of decls) {
      const id = decl && typeof decl.id === 'string' ? decl.id : null;
      if (!id) continue;
      declared.add(id);
      const max = Math.min(MAX_ITEMS_LIMIT, Math.max(1, Number(decl.maxItems) || MAX_ITEMS_LIMIT));
      const derive = decl.derive && typeof decl.derive === 'object' ? decl.derive : null;
      if (derive) {
        derivedDecls.push({ id, max, derive });
        continue;
      }
      const existing = this._collections.get(id);
      if (existing && !existing.derived) existing.maxItems = max;
      else this._replace(id, new Collection(id, max));
    }
    for (const id of [...this._collections.keys()]) {
      if (!declared.has(id)) this._replace(id, null);
    }
    for (const { id, max, derive } of derivedDecls) {
      let c = this._collections.get(id);
      const changed = !c || !c.derived || !sameDerive(c.derive, derive) || c.maxItems !== max;
      if (changed) {
        c = new DerivedCollection(id, max, derive);
        this._replace(id, c);
      }
      const source = this._collections.get(derive.source);
      if (!source || source.derived) continue;
      if (c._source !== source) c.attach(source, this._values);
    }
  }

  _replace(id, next) {
    const prev = this._collections.get(id);
    if (prev && prev.derived) prev.detach();
    if (next) this._collections.set(id, next);
    else this._collections.delete(id);
  }

  /// The values bound conditions of derived collections read (the state
  /// store of the panel's current shell); null when the session ends.
  bindValues(values) {
    this._values = values ?? null;
    for (const c of this._collections.values()) {
      if (c.derived && c._source) c.bindValues(this._values, { rebuild: this._values !== null });
    }
  }

  /// Drops the listeners of the renderers that used the collections; the
  /// rows and cursors stay for the next session of the panel.
  detachListeners() {
    this.bindValues(null);
    for (const c of this._collections.values()) c._listeners.clear();
  }

  /// Number of items held over all collections (the partition cache bound).
  itemCount() {
    let n = 0;
    for (const c of this._collections.values()) n += c.size;
    return n;
  }

  /// The collection `id`; created empty when not held yet, so a list can
  /// subscribe before the first delta.
  get(id) {
    let c = this._collections.get(id);
    if (!c) {
      c = new Collection(id, MAX_ITEMS_LIMIT);
      this._collections.set(id, c);
    }
    return c;
  }

  /// A new shell answered a resync: a collection that is still stalled gets
  /// one more gap report if the next delta does not fit.
  clearStalls() {
    for (const c of this._collections.values()) c.stalled = false;
  }

  /// Applies a decoded CollectionDelta (`{ collectionId, baseSeq, seq,
  /// upserts, removes, reset, finalChunk }`) under the continuity rule
  /// (`deltaContinuity`). Returns 'applied', 'held' (everything up to its
  /// seq is already here: skipped, cursor kept), 'gap', or 'ignored'
  /// (malformed, aimed at a derived collection, or a delta that does not fit
  /// while a gap resync is pending).
  applyDelta(delta) {
    const id = delta && typeof delta.collectionId === 'string' ? delta.collectionId : null;
    const seq = toSeqNumber(delta?.seq);
    const baseSeq = toSeqNumber(delta?.baseSeq);
    if (!id || seq === null || baseSeq === null || seq <= baseSeq) return 'ignored';
    const upserts = Array.isArray(delta.upserts) ? delta.upserts : [];
    const removes = Array.isArray(delta.removes) ? delta.removes.filter((r) => typeof r === 'string') : [];
    const c = this.get(id);
    if (c.derived) return 'ignored';
    const reset = delta.reset === true;
    const finalChunk = delta.finalChunk === true;
    const continuity = deltaContinuity({ reset, baseSeq, seq }, c.deltaCursor);
    if (continuity === 'held') return 'held';
    if (continuity === 'gap') {
      if (c.stalled) return 'ignored';
      // A gap leaves the cursor (and a staged reset) as it was: the reset's
      // own next chunk may still continue it before the resync, whose
      // PanelOpen reports the committed seq (`reportCursors`).
      c.stalled = true;
      this._onGap(id);
      return 'gap';
    }
    const after = this._sizeAfter(c, { reset, upserts, removes });
    if (after > c.maxItems) {
      // The addon broke its own declaration; start the collection over.
      console.warn('[collection-store] delta exceeds max_items of', id);
      c.seq = null;
      c.dropStaged();
      if (!c.stalled) {
        c.stalled = true;
        this._onGap(id);
      }
      return 'gap';
    }
    c._apply({ reset, upserts, removes, finalChunk }, seq);
    return 'applied';
  }

  /// Whether every delta of an atomic Batch, in order, would be applied or
  /// skipped as already held: none is a gap and none breaks max_items.
  /// Changes nothing and reports no gap.
  canApplyAll(deltas) {
    const sim = new Map();
    for (const delta of deltas) {
      const id = delta && typeof delta.collectionId === 'string' ? delta.collectionId : null;
      const seq = toSeqNumber(delta?.seq);
      const baseSeq = toSeqNumber(delta?.baseSeq);
      if (!id || seq === null || baseSeq === null || seq <= baseSeq) return false;
      const held = this._collections.get(id);
      // applyDelta ignores it; Core never routes one (§6.9).
      if (held && held.derived) continue;
      let state = sim.get(id);
      if (!state) {
        state = {
          cursor: held ? held.deltaCursor : null,
          ids: null,
          held,
          maxItems: held ? held.maxItems : MAX_ITEMS_LIMIT,
        };
        sim.set(id, state);
      }
      const reset = delta.reset === true;
      const continuity = deltaContinuity({ reset, baseSeq, seq }, state.cursor);
      if (continuity === 'gap') return false;
      if (continuity === 'held') continue;
      if (reset) state.ids = new Set();
      else if (!state.ids) state.ids = new Set(state.held ? state.held._baseItems.keys() : []);
      for (const r of Array.isArray(delta.removes) ? delta.removes : []) state.ids.delete(r);
      for (const item of Array.isArray(delta.upserts) ? delta.upserts : []) {
        const itemKey = itemId(item);
        if (itemKey !== null) state.ids.add(itemKey);
      }
      if (state.ids.size > state.maxItems) return false;
      state.cursor = deltaCursorAfter({ reset, seq, finalChunk: delta.finalChunk === true }, state.cursor);
    }
    return true;
  }

  /// The `collection_cursors` of a PanelOpen. Every half-built chunked reset
  /// is dropped first: the addon continues from the committed seq reported
  /// here, so a staged copy kept past it would be compared with deltas that
  /// continue other rows. Each reported cursor accepts a restart from a
  /// lower seq as the answer (`DeltaCursor::reported`).
  reportCursors() {
    for (const c of this._collections.values()) {
      if (c.derived) continue;
      c.dropStaged();
      c._reported = c.seq !== null;
    }
    return this.cursors();
  }

  /// `[{ collectionId, seq }]` for every collection with a cursor - the
  /// `collection_cursors` of the next PanelOpen.
  cursors() {
    const out = [];
    for (const c of this._collections.values()) {
      if (!c.derived && c.seq !== null) out.push({ collectionId: c.id, seq: c.seq });
    }
    return out;
  }

  _sizeAfter(c, { reset, upserts, removes }) {
    if (reset) {
      const ids = new Set();
      for (const item of upserts) {
        const id = itemId(item);
        if (id !== null) ids.add(id);
      }
      return ids.size;
    }
    const base = c._baseItems;
    let size = base.size;
    for (const id of removes) if (base.has(id)) size -= 1;
    for (const item of upserts) {
      const id = itemId(item);
      if (id !== null && !base.has(id)) size += 1;
    }
    return size;
  }
}

// How many panels keep their collections after they close, and how many
// items all kept panels may hold together. A collection holds at most
// 10 000 items, so the bound keeps about three full panels: a few hundred
// bytes per item puts the worst case near 10-20 MB of page memory.
const MAX_KEPT_PARTITIONS = 4;
const MAX_KEPT_ITEMS = 30000;

/// The collections of each (server, user, addon, panel), kept in memory for
/// the page lifetime so a panel opened again sends its cursors and gets only
/// what changed (plan G9). A page reload starts empty: nothing here is
/// written to storage. Least recently used panels go first when a bound is
/// exceeded; the panel in use is never evicted.
export class CollectionPartitions {
  constructor({ maxPartitions = MAX_KEPT_PARTITIONS, maxItems = MAX_KEPT_ITEMS } = {}) {
    this._maxPartitions = maxPartitions;
    this._maxItems = maxItems;
    // key -> { owner, registry, inUse }; Map order is the LRU order.
    this._parts = new Map();
  }

  /// The registry of `key` (`owner` = server + user, `panel` = addon +
  /// panel), created empty when none is kept. Another owner's partitions
  /// are dropped first: a user never reads rows another user received.
  acquire({ owner, panel }, onGap) {
    const key = `${owner}\u0000${panel}`;
    for (const [k, part] of this._parts) {
      if (part.owner !== owner) this._parts.delete(k);
    }
    let part = this._parts.get(key);
    if (part) {
      this._parts.delete(key);
      part.registry.setGapHandler(onGap);
    } else {
      part = { owner, registry: new CollectionRegistry({ onGap }), inUse: false };
    }
    part.inUse = true;
    this._parts.set(key, part);
    this._trim();
    return part.registry;
  }

  /// The session of `registry` ended: its renderers' listeners are dropped,
  /// its rows are kept within the bounds.
  release(registry) {
    for (const part of this._parts.values()) {
      if (part.registry !== registry) continue;
      part.inUse = false;
      registry.detachListeners();
    }
    this._trim();
  }

  /// Drops every kept partition (logout, another user signed in).
  clear() {
    for (const part of this._parts.values()) part.registry.detachListeners();
    this._parts.clear();
  }

  get size() {
    return this._parts.size;
  }

  _trim() {
    let items = 0;
    for (const part of this._parts.values()) items += part.registry.itemCount();
    for (const [key, part] of this._parts) {
      if (this._parts.size <= this._maxPartitions && items <= this._maxItems) break;
      if (part.inUse) continue;
      items -= part.registry.itemCount();
      this._parts.delete(key);
    }
  }
}
