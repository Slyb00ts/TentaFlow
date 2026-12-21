// =============================================================================
// File: sdk-runtime/collection-query.js
// Purpose: Client-side filtering, sorting and text search of a collection
// (List.query, ADDON_BINARY_PROTOCOL §10.7). Conditions are ANDed, a
// condition whose value resolves to null is off, sort keys end with an
// implicit `id` tie-breaker, a sort preset named by the value at
// `sort_preset_path` replaces `sort`, and text comparisons, `contains`,
// `prefix` and the text search run on text folded with the spec's diacritic
// table (`foldTable()` of protocol-wasm, installed once), so "zolw" finds
// "Żółw". The same condition rules serve collection counts, derived
// collections and palette sources (`compileConditions` / `matchesAll`).
// Example:
//   installFoldTable(wasm.foldTable());
//   const plan = compileQuery(list.query, (ref) => resolveBindRef(ref, store));
//   const ids = filterIds(plan, sortIds(plan.sort, items, foldCache), items, foldCache);
//   const { conditions } = compileConditions(decl.conditions, resolve);
//   const counted = matchesAll(conditions, item, foldCache);
// =============================================================================

const QUERY_OPS = new Set(['eq', 'ne', 'lt', 'lte', 'gt', 'gte', 'in', 'contains', 'prefix']);

/// Longest `In` list a condition takes (spec `QUERY_MAX_IN_VALUES`); a
/// longer one matches nothing.
export const QUERY_MAX_IN_VALUES = 2048;

// char -> folded text, from the spec table; null until installed.
let foldMap = null;

/// Installs the fold table `[[letter, folded], ...]` from protocol-wasm.
/// The first table wins: the browser holds exactly one, read once.
export function installFoldTable(pairs) {
  if (foldMap) return;
  if (!Array.isArray(pairs) || pairs.length === 0) {
    throw new TypeError('installFoldTable: expected [[letter, folded], ...]');
  }
  const map = new Map();
  for (const pair of pairs) {
    if (Array.isArray(pair) && typeof pair[0] === 'string' && typeof pair[1] === 'string') {
      map.set(pair[0], pair[1]);
    }
  }
  foldMap = map;
}

export function foldTableInstalled() {
  return foldMap !== null;
}

/// Lowercase text with the covered diacritics removed, exactly like
/// `tentaflow_sdk_spec::fold::fold`: ASCII is lowercased, a table letter is
/// replaced, anything else is lowercased.
export function foldText(text) {
  if (!foldMap) throw new Error('collection-query: fold table not installed');
  const s = String(text);
  let ascii = true;
  for (let i = 0; i < s.length; i++) {
    if (s.charCodeAt(i) > 0x7f) {
      ascii = false;
      break;
    }
  }
  if (ascii) return s.toLowerCase();
  let out = '';
  for (const ch of s) {
    if (ch.charCodeAt(0) <= 0x7f) {
      out += ch.toLowerCase();
      continue;
    }
    const folded = foldMap.get(ch);
    out += folded !== undefined ? folded : ch.toLowerCase();
  }
  return out;
}

// ----- descriptor -----

// A FieldMap (`[[key, value], ...]`, the projection of an inline struct) or
// a plain object: reads field `key` / `name` from either.
function field(source, key, name) {
  if (Array.isArray(source)) {
    for (const entry of source) {
      if (Array.isArray(entry) && entry[0] === key) return entry[1];
    }
    return undefined;
  }
  if (source && typeof source === 'object') return source[name];
  return undefined;
}

function isBindRef(v) {
  return v != null && typeof v === 'object' && !Array.isArray(v)
    && (v.kind === 'literal' || v.kind === 'bound' || v.kind === 'collection_field');
}

// A condition value: a BindRef resolved through `resolve` (once per
// compile, never per item), or a plain value a caller already resolved.
function resolveValue(v, resolve) {
  if (!isBindRef(v)) return v;
  if (v.kind === 'literal') return v.value;
  return typeof resolve === 'function' ? resolve(v) : undefined;
}

/// Compiles a condition list (`[{ field, op, value }]` or its FieldMap
/// form) against the current values: a condition whose value resolves to
/// null is dropped. `fields` names every field the list can compare, the
/// switched-off conditions included.
export function compileConditions(list, resolve) {
  const conditions = [];
  const fields = new Set();
  for (const c of Array.isArray(list) ? list : []) {
    const name = field(c, 0, 'field');
    const op = field(c, 1, 'op');
    if (typeof name !== 'string' || !QUERY_OPS.has(op)) continue;
    fields.add(name);
    const value = resolveValue(field(c, 2, 'value'), resolve);
    if (value == null) continue;
    const prepared = prepareConditionValue(op, value);
    conditions.push({
      field: name,
      op,
      value: prepared,
      folded: typeof prepared === 'string' ? foldText(prepared) : null,
      inKeys: op === 'in' ? inKeySet(prepared) : null,
    });
  }
  return { conditions, fields };
}

function compileSortKeys(keys, fields) {
  const sort = [];
  for (const k of Array.isArray(keys) ? keys : []) {
    const name = field(k, 0, 'field');
    if (typeof name !== 'string' || name === 'id') continue;
    sort.push({ field: name, desc: field(k, 1, 'direction') === 'desc' });
    fields.add(name);
  }
  return sort;
}

// The sort keys of the preset whose id is the value at `sort_preset_path`;
// null when the path holds no preset id. Every preset's fields join
// `fields`, so switching presets never folds the collection on the spot.
function presetSort(descriptor, resolve, fields) {
  const presets = field(descriptor, 4, 'sort_presets');
  if (!Array.isArray(presets) || presets.length === 0) return null;
  let chosen = null;
  const path = field(descriptor, 5, 'sort_preset_path');
  if (Array.isArray(path) && typeof resolve === 'function') {
    chosen = resolve({ kind: 'bound', path });
  }
  let sort = null;
  for (const preset of presets) {
    const keys = compileSortKeys(field(preset, 1, 'sort'), fields);
    if (sort === null && typeof chosen === 'string' && field(preset, 0, 'id') === chosen) sort = keys;
  }
  return sort;
}

/// Normalizes a CollectionQuery (wire FieldMap or `{ conditions, sort,
/// text_fields, text, sort_presets, sort_preset_path }`) against the current
/// values: conditions with a null value are dropped, an empty search text is
/// none, and the preset named at `sort_preset_path` (when there is one)
/// replaces `sort`. `resolve(bindRef)` returns the current value of a bound
/// reference (renderers pass their store read; `__ui` paths read the client
/// partition).
export function compileQuery(descriptor, resolve) {
  const { conditions, fields } = compileConditions(field(descriptor, 0, 'conditions'), resolve);
  const plain = compileSortKeys(field(descriptor, 1, 'sort'), fields);
  const sort = presetSort(descriptor, resolve, fields) ?? plain;
  const textFields = (field(descriptor, 2, 'text_fields') ?? []).filter((f) => typeof f === 'string');
  for (const f of textFields) fields.add(f);
  const rawText = resolveValue(field(descriptor, 3, 'text'), resolve);
  const terms = typeof rawText === 'string' && textFields.length > 0
    ? foldText(rawText).split(/\s+/).filter(Boolean)
    : [];
  return { conditions, sort, textFields, terms, fields: [...fields] };
}

/// Stable text of a compiled query: two plans with the same key give the
/// same result over the same items.
export function queryKey(plan) {
  // A text id in an In list can be any string, including a formatted integer.
  return JSON.stringify(plan, (_k, v) => {
    if (typeof v === 'bigint') return `#${v}`;
    return typeof v === 'string' && v.startsWith('#') ? `#${v}` : v;
  });
}

function prepareConditionValue(op, value) {
  if (op === 'in') return Array.isArray(value) ? value : [value];
  return value;
}

// The `In` list as a set of `inKey`s, built once per compile so a 10k-item
// filter does one lookup per item. Null (matches nothing) past the limit.
function inKeySet(list) {
  if (list.length > QUERY_MAX_IN_VALUES) return null;
  const keys = new Set();
  for (const x of list) {
    const k = inKey(x);
    if (k !== null) keys.add(k);
  }
  return keys;
}

// Equality key of a scalar under `equalValues`: text by its fold, numbers by
// value whatever their type (a u64 decodes as BigInt, the same id from
// local state may be a Number), booleans by value. Other kinds never match.
function inKey(v) {
  if (typeof v === 'string') return `s${foldText(v)}`;
  if (typeof v === 'bigint') return `n${v}`;
  if (typeof v === 'number') {
    if (!Number.isFinite(v)) return null;
    return Number.isInteger(v) ? `n${BigInt(v)}` : `n${v}`;
  }
  if (typeof v === 'boolean') return v ? 'b1' : 'b0';
  return null;
}

// ----- comparison -----

function isNumeric(v) {
  return typeof v === 'number' || typeof v === 'bigint';
}

// Numbers numerically (BigInt and Number mix), text by folded code points,
// booleans false < true. Values of different kinds do not compare (null).
function compareValues(a, b) {
  if (isNumeric(a) && isNumeric(b)) {
    if (a < b) return -1;
    if (a > b) return 1;
    return 0;
  }
  if (typeof a === 'string' && typeof b === 'string') {
    const fa = foldText(a);
    const fb = foldText(b);
    if (fa < fb) return -1;
    if (fa > fb) return 1;
    return 0;
  }
  if (typeof a === 'boolean' && typeof b === 'boolean') {
    return a === b ? 0 : (a ? 1 : -1);
  }
  return null;
}

function equalValues(a, b) {
  if (a == null || b == null) return a == null && b == null;
  return compareValues(a, b) === 0;
}

// Ordering of an item field against a condition value; text compares the
// item's cached fold with the condition's fold.
function compareField(item, cond, folded) {
  const v = item[cond.field];
  if (typeof v === 'string' && cond.folded !== null) {
    const f = folded(item, cond.field);
    if (f < cond.folded) return -1;
    if (f > cond.folded) return 1;
    return 0;
  }
  return compareValues(v, cond.value);
}

function matchCondition(item, cond, folded) {
  const v = item[cond.field];
  switch (cond.op) {
    case 'eq': return v == null ? false : compareField(item, cond, folded) === 0;
    case 'ne': return v == null ? true : compareField(item, cond, folded) !== 0;
    case 'lt': { const c = compareField(item, cond, folded); return c !== null && c < 0; }
    case 'lte': { const c = compareField(item, cond, folded); return c !== null && c <= 0; }
    case 'gt': { const c = compareField(item, cond, folded); return c !== null && c > 0; }
    case 'gte': { const c = compareField(item, cond, folded); return c !== null && c >= 0; }
    case 'in':
      if (cond.inKeys === null) return false;
      if (typeof v === 'string') return cond.inKeys.has(`s${folded(item, cond.field)}`);
      return v != null && cond.inKeys.has(inKey(v));
    case 'contains':
      if (Array.isArray(v)) return v.some((x) => equalValues(x, cond.value));
      return typeof v === 'string' && cond.folded !== null
        && folded(item, cond.field).includes(cond.folded);
    case 'prefix':
      return typeof v === 'string' && cond.folded !== null
        && folded(item, cond.field).startsWith(cond.folded);
    default: return false;
  }
}

/// True when `item` meets every compiled condition (`compileConditions`).
/// `folded(item, field)` returns the folded text of a field.
export function matchesAll(conditions, item, folded) {
  for (const cond of conditions) {
    if (!matchCondition(item, cond, folded)) return false;
  }
  return true;
}

/// `folded` for an item no fold cache holds (an element a delta replaced).
export function foldField(item, name) {
  return foldText(item[name]);
}

// Sort order of one key over values prepared by `sortValue` (text already
// folded): absent values last whatever the direction, so an item without
// the field never jumps to the top of a descending list.
function compareForSort(a, b, desc) {
  const aMissing = a == null;
  const bMissing = b == null;
  if (aMissing || bMissing) return aMissing === bMissing ? 0 : (aMissing ? 1 : -1);
  let c;
  if (typeof a === 'string' && typeof b === 'string') c = a < b ? -1 : (a > b ? 1 : 0);
  else c = compareValues(a, b);
  if (c === null) {
    // Different kinds: a fixed kind order keeps the sort total.
    c = kindRank(a) - kindRank(b);
  }
  return desc ? -c : c;
}

function sortValue(item, name, folded) {
  const v = item[name];
  return typeof v === 'string' ? folded(item, name) : v;
}

function kindRank(v) {
  if (typeof v === 'boolean') return 0;
  if (isNumeric(v)) return 1;
  if (typeof v === 'string') return 2;
  return 3;
}

function compareIds(a, b) {
  if (a < b) return -1;
  if (a > b) return 1;
  return 0;
}

function sortKeys(sort, item, folded) {
  return sort.map((k) => sortValue(item, k.field, folded));
}

function compareKeys(sort, a, b) {
  for (let i = 0; i < sort.length; i++) {
    const c = compareForSort(a[i], b[i], sort[i].desc);
    if (c !== 0) return c;
  }
  return 0;
}

// Remove all touched ids before binary search: their old positions are no
// longer ordered by the current values. Readers may still hold the old array.
export function updateQueryIds(plan, previous, changed, items, folded) {
  const present = changed.filter((id) => items.has(id));
  const matches = filterIds(plan, present, items, folded);
  const ids = previous.slice();
  for (const id of changed) {
    const index = ids.indexOf(id);
    if (index >= 0) ids.splice(index, 1);
  }
  const { sort } = plan;
  for (const id of matches) {
    const keys = sortKeys(sort, items.get(id), folded);
    let lo = 0;
    let hi = ids.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      const other = ids[mid];
      const order = compareKeys(sort, keys, sortKeys(sort, items.get(other), folded));
      if ((order || compareIds(id, other)) < 0) hi = mid;
      else lo = mid + 1;
    }
    ids.splice(lo, 0, id);
  }
  return ids.length === previous.length && ids.every((id, i) => id === previous[i]) ? previous : ids;
}

/// Every id of `items` (Map<id, item>) in the order of `sort` (compiled
/// sort keys), ties broken by id. `folded` is `(item, fieldName) -> folded
/// text`. A collection caches this per data version, so a filter change
/// walks a ready order instead of sorting again.
export function sortIds(sort, items, folded) {
  const ids = [...items.keys()].sort(compareIds);
  if (sort.length === 0) return ids;
  const rows = ids.map((id) => {
    const item = items.get(id);
    return { id, keys: sortKeys(sort, item, folded) };
  });
  // Array.prototype.sort is stable and the rows start in id order, so equal
  // keys keep the id tie-breaker without comparing ids again.
  rows.sort((x, y) => compareKeys(sort, x.keys, y.keys));
  return rows.map((row) => row.id);
}

/// The ids of `ordered` (already in query order, see `sortIds`) whose items
/// match the conditions and the text search of `plan`.
export function filterIds(plan, ordered, items, folded) {
  const { conditions, terms, textFields } = plan;
  if (conditions.length === 0 && terms.length === 0) return ordered.slice();
  const out = [];
  for (const id of ordered) {
    const item = items.get(id);
    if (item === undefined) continue;
    // Inline rather than matchesAll: this loop runs per keystroke over
    // 10 000 items and stays monomorphic in its own frame.
    let ok = true;
    for (const cond of conditions) {
      if (!matchCondition(item, cond, folded)) {
        ok = false;
        break;
      }
    }
    if (ok && terms.length > 0) {
      for (const term of terms) {
        let hit = false;
        for (const f of textFields) {
          if (typeof item[f] === 'string' && folded(item, f).includes(term)) {
            hit = true;
            break;
          }
        }
        if (!hit) {
          ok = false;
          break;
        }
      }
    }
    if (ok) out.push(id);
  }
  return out;
}

export { QUERY_OPS };
