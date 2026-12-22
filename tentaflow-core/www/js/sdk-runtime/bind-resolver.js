// =============================================================================
// File: sdk-runtime/bind-resolver.js
// Description: Binding resolver for addon UI. Turns a `BindRef` (literal,
// bound path, i18n text, a collection reference: `collection_count` /
// `collection_field`, §10.7, a `match` that picks one of several references
// by a value, or a `record` that builds a map) into a value, subscribes to its changes, scopes
// `__item` reads for templates and applies `ValueFormat` for display
// (`tentaflow-sdk-spec/src/protocol/ui/bind.rs` §1.4, `value_format.rs` §1.3).
// Collection references read the panel's collections that a render store
// carries under `COLLECTIONS_CONTEXT`.
//
// Boundary contract: BindRef i ValueFormat są już-zdekodowanymi JS
// obiektami od dispatcher'a (snake_case + bare arrays per chunk 3.1).
// =============================================================================

import { cloneStateValue, isPrefixOf, stateValuesEqual } from './state-store.js';
import { dateTimeFormat } from '../lib/intl-cache.js';
import { checkLimits, DisplayError, UI_BIND_LIMITS } from './ui-limits.js';
import { guarded, isPlanned, plannedSubscriber } from './display-guard.js';

// =============================================================================
// BindRef
// =============================================================================

const QUERY_OPS = new Set(['eq', 'ne', 'lt', 'lte', 'gt', 'gte', 'in', 'contains', 'prefix']);

function assertPlainRef(v, ctx) {
  if (!v || (v.kind !== 'literal' && v.kind !== 'bound')) {
    throw new TypeError(`${ctx}: expected a literal or bound BindRef`);
  }
  _assertBindRef(v, ctx);
}

/// Checks a query condition value (List.query, collection_count, derive,
/// palette source): a literal, a bound path or a `collection_field` whose
/// id is read from `__ui` (spec `validate_condition_value`).
export function assertConditionValue(v, ctx) {
  if (!v || (v.kind !== 'literal' && v.kind !== 'bound' && v.kind !== 'collection_field')) {
    throw new TypeError(`${ctx}: expected a literal, bound or collection_field BindRef`);
  }
  _assertBindRef(v, ctx);
  if (v.kind === 'collection_field') {
    const root = v.id_path[0];
    const key = root && typeof root === 'object' ? root.value : root;
    if (key !== '__ui') throw new TypeError(`${ctx}: collection_field.id_path must start with __ui`);
  }
}

function assertOnlyKeys(bindRef, keys, ctx) {
  for (const k of Object.keys(bindRef)) {
    if (!keys.includes(k)) throw new TypeError(`${ctx}: BindRef.${bindRef.kind} unexpected key '${k}'`);
  }
}

function assertCollectionRef(bindRef, ctx) {
  if (typeof bindRef.collection_id !== 'string' || bindRef.collection_id.length === 0) {
    throw new TypeError(`${ctx}: BindRef.${bindRef.kind}.collection_id must be non-empty string`);
  }
  if (bindRef.kind === 'collection_count') {
    assertOnlyKeys(bindRef, ['kind', 'collection_id', 'conditions'], ctx);
    if (bindRef.conditions != null) {
      if (!Array.isArray(bindRef.conditions)) {
        throw new TypeError(`${ctx}: BindRef.collection_count.conditions must be Array`);
      }
      bindRef.conditions.forEach((c, i) => {
        if (!c || typeof c.field !== 'string' || !QUERY_OPS.has(c.op)) {
          throw new TypeError(`${ctx}: collection_count.conditions[${i}] must be { field, op, value }`);
        }
        assertConditionValue(c.value, `${ctx}.conditions[${i}].value`);
      });
    }
    return;
  }
  assertOnlyKeys(bindRef, ['kind', 'collection_id', 'id_path', 'field'], ctx);
  if (!Array.isArray(bindRef.id_path) || bindRef.id_path.length === 0) {
    throw new TypeError(`${ctx}: BindRef.collection_field.id_path must be a non-empty StatePath`);
  }
  if (typeof bindRef.field !== 'string' || bindRef.field.length === 0) {
    throw new TypeError(`${ctx}: BindRef.collection_field.field must be non-empty string`);
  }
}

function isCollectionRef(bindRef) {
  return bindRef.kind === 'collection_count' || bindRef.kind === 'collection_field';
}

const { MATCH_MAX_CASES, MATCH_MAX_DEPTH, RECORD_MAX_FIELDS } = UI_BIND_LIMITS;

function isMatchWhen(v) {
  return v === null || typeof v === 'boolean' || typeof v === 'string'
    || typeof v === 'bigint' || Number.isInteger(v);
}

// `when` equality: an absent value equals null, and an integer is the same
// whether it arrived as a Number or a BigInt.
function matchEquals(value, when) {
  if (when === null) return value === null || value === undefined;
  if ((typeof value === 'bigint' || typeof value === 'number')
    && (typeof when === 'bigint' || typeof when === 'number')) {
    if (typeof value === 'number' && !Number.isInteger(value)) return false;
    return BigInt(value) === BigInt(when);
  }
  return value === when;
}

const RECORD_FIELD_NAME_RE = /^[a-z0-9_]{1,32}$/;

/// Sets `name` as an own, enumerable data property. Validation refuses `__`
/// names, but a plain assignment of `__proto__` would swap the object's
/// prototype instead of adding a key, so records never assign.
export function setOwn(obj, name, value) {
  Object.defineProperty(obj, name, { value, enumerable: true, writable: true, configurable: true });
}

function assertRecordRef(bindRef, ctx) {
  assertOnlyKeys(bindRef, ['kind', 'fields'], ctx);
  if (!Array.isArray(bindRef.fields) || bindRef.fields.length === 0
    || bindRef.fields.length > RECORD_MAX_FIELDS) {
    throw new TypeError(`${ctx}: BindRef.record.fields must hold 1..=${RECORD_MAX_FIELDS} fields`);
  }
  const names = new Set();
  bindRef.fields.forEach((f, i) => {
    if (!f || typeof f.name !== 'string' || !RECORD_FIELD_NAME_RE.test(f.name) || names.has(f.name)) {
      throw new TypeError(`${ctx}: record.fields[${i}].name must be a unique [a-z0-9_]{1,32}`);
    }
    // `BindRef::validate_record`: `__` names are reserved (`__proto__`).
    if (f.name.startsWith('__')) {
      throw new TypeError(`${ctx}: record.fields[${i}].name must not start with __`);
    }
    names.add(f.name);
    assertPlainRef(f.value, `${ctx}.fields.${f.name}`);
  });
}

function assertMatchRef(bindRef, ctx, depth) {
  if (depth > MATCH_MAX_DEPTH) {
    throw new TypeError(`${ctx}: BindRef.match nests deeper than ${MATCH_MAX_DEPTH}`);
  }
  assertOnlyKeys(bindRef, ['kind', 'on', 'cases', 'otherwise'], ctx);
  if (!bindRef.on || bindRef.on.kind === 'i18n' || bindRef.on.kind === 'match') {
    throw new TypeError(`${ctx}: BindRef.match.on must be a literal, bound or collection BindRef`);
  }
  _assertBindRef(bindRef.on, `${ctx}.on`);
  if (!Array.isArray(bindRef.cases) || bindRef.cases.length === 0
    || bindRef.cases.length > MATCH_MAX_CASES) {
    throw new TypeError(`${ctx}: BindRef.match.cases must hold 1..=${MATCH_MAX_CASES} cases`);
  }
  bindRef.cases.forEach((c, i) => {
    if (!c || typeof c !== 'object' || !('when' in c) || !isMatchWhen(c.when)) {
      throw new TypeError(`${ctx}: match.cases[${i}].when must be null, bool, integer or text`);
    }
    _assertBindRef(c.then, `${ctx}.cases[${i}].then`, depth);
  });
  _assertBindRef(bindRef.otherwise, `${ctx}.otherwise`, depth);
}

/// Checks the `BindRef` shape: `{ kind: 'literal', value }`,
/// `{ kind: 'bound', path }`, `{ kind: 'i18n', key, args? }`,
/// `{ kind: 'collection_count', collection_id, conditions? }` or
/// `{ kind: 'collection_field', collection_id, id_path, field }` or
/// `{ kind: 'match', on, cases: [{ when, then }], otherwise }` or
/// `{ kind: 'record', fields: [{ name, value }] }`. Expects the decoded JS
/// object, not raw CBOR.
export function assertBindRef(bindRef, ctx) { return _assertBindRef(bindRef, ctx); }
// `depth` counts the `match` references above this one.
function _assertBindRef(bindRef, ctx, depth = 0) {
  if (!bindRef || typeof bindRef !== 'object') {
    throw new TypeError(`${ctx}: BindRef must be object`);
  }
  if (bindRef.kind === 'literal') {
    if (!('value' in bindRef)) {
      throw new TypeError(`${ctx}: BindRef.literal missing value`);
    }
    for (const k of Object.keys(bindRef)) {
      if (k !== 'kind' && k !== 'value') {
        throw new TypeError(`${ctx}: BindRef.literal unexpected key '${k}'`);
      }
    }
  } else if (bindRef.kind === 'bound') {
    if (!Array.isArray(bindRef.path)) {
      throw new TypeError(`${ctx}: BindRef.bound.path must be Array<PathSegment>`);
    }
    for (const k of Object.keys(bindRef)) {
      if (k !== 'kind' && k !== 'path') {
        throw new TypeError(`${ctx}: BindRef.bound unexpected key '${k}'`);
      }
    }
  } else if (bindRef.kind === 'i18n') {
    if (typeof bindRef.key !== 'string' || bindRef.key.length === 0) {
      throw new TypeError(`${ctx}: BindRef.i18n.key must be non-empty string`);
    }
    for (const k of Object.keys(bindRef)) {
      if (k !== 'kind' && k !== 'key' && k !== 'args') {
        throw new TypeError(`${ctx}: BindRef.i18n unexpected key '${k}'`);
      }
    }
    if (bindRef.args != null) {
      if (!Array.isArray(bindRef.args)) {
        throw new TypeError(`${ctx}: BindRef.i18n.args must be Array<I18nArg>`);
      }
      for (const arg of bindRef.args) {
        if (!arg || typeof arg !== 'object' || typeof arg.name !== 'string') {
          throw new TypeError(`${ctx}: I18nArg must be { name, value }`);
        }
        // One level only: an argument is a literal, a path or a collection
        // reference ("Kosz {count}"), never another i18n text or a match.
        if (!arg.value || ['i18n', 'match', 'record'].includes(arg.value.kind)) {
          throw new TypeError(`${ctx}: I18nArg.value must be a literal, bound or collection BindRef`);
        }
        _assertBindRef(arg.value, `${ctx}.args.${arg.name}`);
      }
    }
  } else if (isCollectionRef(bindRef)) {
    assertCollectionRef(bindRef, ctx);
  } else if (bindRef.kind === 'match') {
    assertMatchRef(bindRef, ctx, depth + 1);
  } else if (bindRef.kind === 'record') {
    assertRecordRef(bindRef, ctx);
  } else {
    throw new TypeError(
      `${ctx}: BindRef.kind must be 'literal', 'bound', 'i18n', 'collection_count', 'collection_field', 'match' or 'record'`
    );
  }
}

/// Returns the current value of a `BindRef`. Literal → `value`. Bound →
/// `store.read(path)` (`undefined` when the path is missing). I18n → the text
/// from the panel's i18n table carried by a render store (`I18N_CONTEXT`).
/// `collection_count` → the number of matching items, null while the
/// collection loads; `collection_field` → the field of the item whose id is
/// at `id_path`, null when that item is not held; `match` → the `then` of the
/// first case whose `when` equals the value of `on`, else `otherwise`;
/// `record` → a map of its fields (an absent bound value is null).
export function resolveBindRef(bindRef, store) {
  assertBindRef(bindRef, 'resolveBindRef');
  return resolveChecked(bindRef, store);
}

function resolveChecked(bindRef, store) {
  switch (bindRef.kind) {
    case 'literal': return bindRef.value;
    case 'bound': return store.read(bindRef.path);
    case 'i18n': return resolveI18n(bindRef, store);
    case 'collection_count': return resolveCollectionCount(bindRef, store);
    case 'match': return resolveMatch(bindRef, store);
    case 'record': {
      const out = {};
      for (const f of bindRef.fields) setOwn(out, f.name, resolveChecked(f.value, store) ?? null);
      return out;
    }
    default: return resolveCollectionField(bindRef, store);
  }
}

/// Marks an SDK re-emit of a bound form control as a user edit of `bindPath`
/// with the event's `detail.value`, which already has the store shape for that
/// path. The dispatcher writes it into the store before the action goes out,
/// so the control never bounces back while the addon catches up.
export function tagBoundEdit(event, bindPath) {
  return tagBoundEdits(event, [[bindPath, event.detail.value]]);
}

/// `tagBoundEdit` for a control bound to several paths at once (a range with
/// separate min/max or from/to paths): `edits` is `[[path, value], ...]`.
export function tagBoundEdits(event, edits) {
  event.__tfBoundEdits = edits.map(([path, value]) => ({ path, value }));
  return event;
}

/// Subscribes to changes under a `BindRef`. A literal never changes, so it
/// gets a no-op unsubscribe. A bound ref delegates to
/// `store.subscribe(path, callback)`. An i18n ref follows the paths of its
/// bound arguments (the table itself is fixed for the life of a shell).
export function subscribeBindRef(bindRef, store, callback) {
  assertBindRef(bindRef, 'subscribeBindRef');
  if (typeof callback !== 'function') {
    throw new TypeError('subscribeBindRef: callback must be function');
  }
  if (bindRef.kind === 'literal') {
    return () => {};
  }
  if (bindRef.kind === 'bound') {
    return store.subscribe(bindRef.path, callback);
  }
  const offs = [];
  subscribeInto(bindRef, store, callback, offs);
  return () => { for (const off of offs) off(); };
}

// Collects the subscriptions of a checked reference. A match follows `on`
// and every branch, not only the one shown now, so switching branches needs
// no resubscription.
function subscribeInto(bindRef, store, callback, offs) {
  switch (bindRef.kind) {
    case 'literal':
      return;
    case 'bound':
      offs.push(store.subscribe(bindRef.path, callback));
      return;
    case 'i18n':
      for (const arg of bindRef.args || []) subscribeInto(arg.value, store, callback, offs);
      return;
    case 'record':
      for (const f of bindRef.fields) subscribeInto(f.value, store, callback, offs);
      return;
    case 'match':
      subscribeInto(bindRef.on, store, callback, offs);
      for (const c of bindRef.cases) subscribeInto(c.then, store, callback, offs);
      subscribeInto(bindRef.otherwise, store, callback, offs);
      return;
    default:
      subscribeCollectionRef(bindRef, store, callback, offs);
  }
}

// A collection reference changes with every delta of its collection and
// with the paths its conditions / id read; a condition valued by another
// collection's field (a folder's subtree) also follows that collection.
function subscribeCollectionRef(bindRef, store, callback, offs) {
  const collection = collectionOf(bindRef, store);
  // Planned callbacks can roll back, so only effects keep a snapshot.
  // A tag edit leaves a trash count unchanged, just as a new folder
  // count leaves a list filtered by the folder's subtree unchanged.
  if (collection && !isPlanned(callback)) {
    let value = resolveChecked(bindRef, store);
    const changed = guarded(() => {
      const next = resolveChecked(bindRef, store);
      if (stateValuesEqual(value, next)) return;
      value = next;
      callback();
    });
    if (bindRef.kind === 'collection_count') {
      offs.push(collection.subscribe(changed));
      for (const c of bindRef.conditions || []) subscribeInto(c.value, store, changed, offs);
      return;
    }
    let currentId;
    let unsubscribe;
    const follow = () => {
      const id = store.read(bindRef.id_path);
      if (id === currentId) return;
      unsubscribe?.();
      currentId = id;
      unsubscribe = typeof id === 'string' ? collection.subscribeItem(id, [bindRef.field], changed) : null;
    };
    follow();
    offs.push(store.subscribe(bindRef.id_path, () => { follow(); changed(); }), () => unsubscribe?.());
    return;
  }
  if (collection) {
    const listener = () => callback();
    if (isPlanned(callback)) plannedSubscriber(listener);
    offs.push(collection.subscribe(listener));
  }
  if (bindRef.kind === 'collection_field') {
    offs.push(store.subscribe(bindRef.id_path, callback));
    return;
  }
  for (const c of bindRef.conditions || []) subscribeInto(c.value, store, callback, offs);
}

// =============================================================================
// Collection references - BindRef::CollectionCount / CollectionField (§10.7)
// =============================================================================

/// Property under which a render store carries the panel's collections
/// (`get(collectionId)` -> collection). `createStoreScope` sets it.
export const COLLECTIONS_CONTEXT = Symbol('tf.sdk.collections');

function collectionOf(bindRef, store) {
  const registry = store != null ? store[COLLECTIONS_CONTEXT] : null;
  return registry && typeof registry.get === 'function' ? registry.get(bindRef.collection_id) ?? null : null;
}

function resolveCollectionCount(bindRef, store) {
  const collection = collectionOf(bindRef, store);
  if (!collection) return null;
  return collection.count(bindRef.conditions || [], (ref) => resolveChecked(ref, store));
}

function resolveCollectionField(bindRef, store) {
  const collection = collectionOf(bindRef, store);
  const id = store.read(bindRef.id_path);
  if (!collection || typeof id !== 'string') return null;
  const item = collection.item(id);
  if (!item || !Object.prototype.hasOwnProperty.call(item, bindRef.field)) return null;
  return item[bindRef.field] ?? null;
}

function resolveMatch(bindRef, store) {
  const value = resolveChecked(bindRef.on, store);
  for (const c of bindRef.cases) {
    if (matchEquals(value, c.when)) return resolveChecked(c.then, store);
  }
  return resolveChecked(bindRef.otherwise, store);
}

// =============================================================================
// i18n - BindRef::I18n against PanelShell.i18n
// =============================================================================

/// Property under which a render store carries the panel's i18n table
/// (`{ locale, texts }`). `createStoreScope` sets it; a plain StateStore has
/// none, so its i18n refs resolve to the key.
export const I18N_CONTEXT = Symbol('tf.sdk.i18n');

const _warnedMissingKeys = new Set();

function resolveI18n(bindRef, store) {
  const table = store != null ? store[I18N_CONTEXT] : null;
  const texts = table && table.texts;
  const template = texts && Object.prototype.hasOwnProperty.call(texts, bindRef.key)
    ? texts[bindRef.key]
    : null;
  if (typeof template !== 'string') {
    if (!_warnedMissingKeys.has(bindRef.key)) {
      _warnedMissingKeys.add(bindRef.key);
      // eslint-disable-next-line no-console
      console.warn('[bind-resolver] missing i18n key', bindRef.key);
    }
    return bindRef.key;
  }
  const vars = {};
  for (const arg of bindRef.args || []) {
    vars[arg.name] = resolveChecked(arg.value, store);
  }
  return formatI18nText(template, vars, table.locale);
}

/// Interpolates `{name}` and the dashboard's plural syntax
/// `{name|one|few|many}` (forms in the language's CLDR order; a missing form
/// takes the last one, so two forms work for every language). Placeholders
/// without a matching argument stay as written.
export function formatI18nText(template, vars, locale) {
  return template
    .replace(/\{(\w+)\|([^}]*)\}/g, (match, name, forms) => (
      Object.prototype.hasOwnProperty.call(vars, name)
        ? pluralForm(vars[name], forms.split('|'), locale)
        : match
    ))
    .replace(/\{(\w+)\}/g, (match, name) => (
      Object.prototype.hasOwnProperty.call(vars, name) ? i18nArgToString(vars[name]) : match
    ));
}

const CLDR_ORDER = ['zero', 'one', 'two', 'few', 'many', 'other'];
const _pluralRules = new Map();

function pluralRulesFor(locale) {
  const tag = locale ? canonicalLocale(locale) : pickDefaultLocale();
  let entry = _pluralRules.get(tag);
  if (!entry) {
    const rules = new Intl.PluralRules(tag);
    const present = new Set(rules.resolvedOptions().pluralCategories);
    entry = { rules, order: CLDR_ORDER.filter((c) => present.has(c)) };
    _pluralRules.set(tag, entry);
  }
  return entry;
}

function pluralForm(value, forms, locale) {
  const n = typeof value === 'bigint' ? Number(value) : Number(value);
  if (!Number.isFinite(n)) return forms[forms.length - 1];
  const { rules, order } = pluralRulesFor(locale);
  const idx = order.indexOf(rules.select(Math.abs(n)));
  return forms[Math.min(idx < 0 ? forms.length - 1 : idx, forms.length - 1)];
}

function i18nArgToString(v) {
  if (v == null) return '';
  if (typeof v === 'string') return v;
  if (typeof v === 'bigint') return v.toString();
  return String(v);
}

// =============================================================================
// Render store scope - `__item` and the i18n table
// =============================================================================

const ITEM_ROOT = '__item';

/// True when `path` starts with the reserved `__item` key (a read relative to
/// the element a template renders).
export function isItemPath(path) {
  return Array.isArray(path) && path.length > 0 && path[0] != null
    && path[0].kind === 'key' && path[0].value === ITEM_ROOT;
}

function readRelative(value, segments) {
  let cur = value;
  for (const seg of segments) {
    if (cur == null) return undefined;
    if (seg.kind === 'key') {
      if (typeof cur !== 'object' || Array.isArray(cur)) return undefined;
      cur = Object.prototype.hasOwnProperty.call(cur, seg.value) ? cur[seg.value] : undefined;
    } else if (seg.kind === 'index') {
      const i = typeof seg.value === 'bigint' ? Number(seg.value) : seg.value;
      if (!Array.isArray(cur) || !Number.isInteger(i)) return undefined;
      cur = cur[i];
    } else {
      return undefined;
    }
  }
  return cur;
}

/// Wraps a store for rendering. The returned `store` forwards everything to
/// `base`, except that it carries `i18n` under `I18N_CONTEXT`, `collections`
/// under `COLLECTIONS_CONTEXT` and, when the scope has an item (`'item' in
/// opts`), answers `__item` paths from that item.
/// `setItem(next)` swaps the item and notifies only the `__item` subscribers
/// of this scope, so an upserted row updates its own subtree and nothing else.
/// Scopes nest: a template inside a template sees its own `__item`.
export function createStoreScope(base, opts = {}) {
  const hasItem = Object.prototype.hasOwnProperty.call(opts, 'item');
  const hasI18n = Object.prototype.hasOwnProperty.call(opts, 'i18n');
  const hasCollections = Object.prototype.hasOwnProperty.call(opts, 'collections');
  let item = opts.item;
  const itemListeners = new Set();

  const read = (path) => {
    if (hasItem && isItemPath(path)) return readRelative(item, path.slice(1));
    return base.read(path);
  };
  const subscribe = (path, callback) => {
    if (hasItem && isItemPath(path)) {
      // State patches can mutate a row in place. Keep only the bound value,
      // so unrelated fields cannot invalidate a control or its focus.
      const segments = path.slice(1);
      const entry = { callback: guarded(callback), segments, value: cloneStateValue(readRelative(item, segments)) };
      itemListeners.add(entry);
      return () => itemListeners.delete(entry);
    }
    return base.subscribe(path, callback);
  };

  const store = new Proxy(base, {
    get(target, key) {
      if (key === 'read') return read;
      if (key === 'subscribe') return subscribe;
      if (key === I18N_CONTEXT && hasI18n) return opts.i18n;
      if (key === COLLECTIONS_CONTEXT && hasCollections) return opts.collections;
      const v = Reflect.get(target, key);
      return typeof v === 'function' ? v.bind(target) : v;
    },
  });

  return {
    store,
    get item() { return item; },
    setItem(next) {
      item = next;
      for (const entry of [...itemListeners]) {
        if (!itemListeners.has(entry)) continue;
        const value = readRelative(next, entry.segments);
        if (stateValuesEqual(entry.value, value)) continue;
        entry.value = cloneStateValue(value);
        entry.callback({ path: [{ kind: 'key', value: ITEM_ROOT }], store });
      }
    },
  };
}

// =============================================================================
// BindSpec - selektory dla rendererów
// =============================================================================

const BIND_SPEC_KINDS = Object.freeze([
  'text',
  'attr',
  'class_toggle',
  'show',
  'list',
  'two_way',
]);

/// Zwraca listę `StatePath`-ów, które dany `BindSpec` obserwuje. Renderer
/// używa tego do skonfigurowania subskrypcji raz, niezależnie od wariantu
/// BindSpec. Wszystkie warianty w spec'u mają DOKŁADNIE jedną ścieżkę
/// (`path`), więc zwracamy bare array dla spójności z ewentualnymi
/// przyszłymi wariantami multi-path.
export function bindSpecPaths(bindSpec) {
  assertBindSpec(bindSpec, 'bindSpecPaths');
  return [bindSpec.path];
}

function assertBindSpec(bindSpec, ctx) {
  if (!bindSpec || typeof bindSpec !== 'object') {
    throw new TypeError(`${ctx}: BindSpec must be object`);
  }
  if (!BIND_SPEC_KINDS.includes(bindSpec.kind)) {
    throw new TypeError(
      `${ctx}: BindSpec.kind must be one of ${BIND_SPEC_KINDS.join('/')}`
    );
  }
  if (!Array.isArray(bindSpec.path)) {
    throw new TypeError(`${ctx}: BindSpec.path must be Array<PathSegment>`);
  }
}

/// Subskrybuje zmiany pod ścieżką `BindSpec`. Zwraca unsub. Callback
/// dostaje aktualną wartość pod ścieżką (po zmianie); dla wygody renderery
/// dostają ją od razu, bez konieczności drugiego `store.read()`.
export function subscribeBindSpec(bindSpec, store, callback) {
  assertBindSpec(bindSpec, 'subscribeBindSpec');
  if (typeof callback !== 'function') {
    throw new TypeError('subscribeBindSpec: callback must be function');
  }
  return store.subscribe(bindSpec.path, () => {
    callback(store.read(bindSpec.path));
  });
}

/// Synchroniczny odczyt aktualnej wartości pod `BindSpec.path`. Renderer
/// woła to przy pierwszym mount'cie i potem polega na subscribe'ie.
export function readBindSpec(bindSpec, store) {
  assertBindSpec(bindSpec, 'readBindSpec');
  return store.read(bindSpec.path);
}

// =============================================================================
// ValueFormat applier
// =============================================================================

const VALUE_FORMAT_KINDS = Object.freeze([
  'number',
  'currency',
  'percent',
  'bytes',
  'duration',
  'date',
  'time',
  'datetime',
  'relative',
  'plain',
]);

// The keys of each variant (value_format.rs); currency has `code` only.
const VALUE_FORMAT_VARIANT_KEYS = {
  plain: new Set(['kind']),
  number: new Set(['kind', 'decimals', 'thousands_sep']),
  currency: new Set(['kind', 'code']),
  percent: new Set(['kind', 'decimals']),
  bytes: new Set(['kind', 'base']),
  duration: new Set(['kind', 'style']),
  date: new Set(['kind', 'style']),
  time: new Set(['kind', 'style']),
  datetime: new Set(['kind', 'style']),
  relative: new Set(['kind']),
};

function assertFormatShape(fmt, ctx) {
  if (!fmt || typeof fmt !== 'object' || Array.isArray(fmt)) {
    throw new TypeError(`${ctx}: ValueFormat must be object`);
  }
  if (!VALUE_FORMAT_KINDS.includes(fmt.kind)) {
    throw new TypeError(
      `${ctx}: ValueFormat.kind must be one of ${VALUE_FORMAT_KINDS.join('/')}`
    );
  }
}

/// The one check of a component's optional ValueFormat at render: shape,
/// the keys of its variant, and one sample formatted, so a format that
/// cannot work fails where it is declared rather than at the first value.
/// An error of the sample passes unchanged: a DisplayError (a format the
/// catalog allows that this browser cannot apply) must reach the component
/// boundary as itself.
export function assertValueFormat(fmt, ctx, locale) {
  if (fmt == null) return;
  assertFormatShape(fmt, ctx);
  const allowed = VALUE_FORMAT_VARIANT_KEYS[fmt.kind];
  for (const k of Object.keys(fmt)) {
    if (!allowed.has(k)) throw new TypeError(`${ctx}: unexpected key '${k}' for kind=${fmt.kind}`);
  }
  formatValue(0, fmt, locale);
}

/// Aplikuje `ValueFormat` do wartości i zwraca string gotowy do
/// wyświetlenia. `locale` domyślnie z `navigator.language`
/// (lub 'en' w środowiskach non-browser jak Node test runner).
///
/// Konwencje:
///   - `null` / `undefined` → pusty string (renderer wstawia placeholder).
///   - Number formats (number/currency/percent) take any finite Number and
///     any BigInt, formatted exactly; bytes/duration round for display.
///   - Date formats (date/time/datetime/relative) take Unix millis as a
///     Number or BigInt within ±8.64e15 ms (Date TimeClip).
///   - Any other value is a DisplayError: the component degrades, the
///     commit that wrote the value stands.
export function formatValue(value, valueFormat, locale) {
  assertFormatShape(valueFormat, 'formatValue');
  if (value === null || value === undefined) return '';
  const lc = locale ? canonicalLocale(locale) : pickDefaultLocale();
  switch (valueFormat.kind) {
    case 'plain':
      return formatPlain(value);
    case 'number':
      return formatNumber(value, valueFormat, lc);
    case 'currency':
      return formatCurrency(value, valueFormat, lc);
    case 'percent':
      return formatPercent(value, valueFormat, lc);
    case 'bytes':
      return formatBytes(value, valueFormat);
    case 'duration':
      return formatDuration(value, valueFormat);
    case 'date':
      return formatDate(value, valueFormat, lc);
    case 'time':
      return formatTime(value, valueFormat, lc);
    case 'datetime':
      return formatDateTime(value, valueFormat, lc);
    case 'relative':
      return formatRelative(value, lc);
  }
  // Unreachable - assertFormatShape() już to odsiało.
  return '';
}

// JS Date akceptuje TimeClip ±8.64e15 ms. BigInt/Number'y poza tym zakresem
// powodują RangeError w Intl.DateTimeFormat.format() - walidujemy zawczasu.
const MAX_TIME_CLIP_MS = 8_640_000_000_000_000;

function pickDefaultLocale() {
  if (typeof navigator !== 'undefined' && navigator.language) {
    return canonicalLocale(navigator.language);
  }
  return 'en';
}

// Normalizuje BCP 47 tag przez `Intl.getCanonicalLocales`; fallback do
// 'en' przy niepoprawnym tagu. Zabezpiecza Intl.NumberFormat /
// DateTimeFormat / RelativeTimeFormat przed RangeError z user/addon input.
function canonicalLocale(tag) {
  if (typeof tag !== 'string' || tag.length === 0) return 'en';
  try {
    const canonical = Intl.getCanonicalLocales(tag);
    return canonical[0] || 'en';
  } catch {
    return 'en';
  }
}

// A state value is whatever the addon wrote, and Core accepts any: one a
// format cannot show is the component's DisplayError, never a TypeError or a
// RangeError. An integer beyond 2^53 is given to Intl as a BigInt, which
// formats it exactly.
function toNumeric(value, ctx) {
  if (typeof value === 'bigint') return value;
  if (typeof value === 'number' && Number.isFinite(value)) return value;
  throw new DisplayError(`${ctx}: expected a finite number, got ${typeof value}`);
}

// Bytes and durations are scaled and rounded for display: a BigInt is read
// as the nearest Number, which only a value beyond f64 cannot be.
function toScaled(value, ctx) {
  const n = Number(toNumeric(value, ctx));
  if (!Number.isFinite(n)) throw new DisplayError(`${ctx}: value beyond f64`);
  return n;
}

function formatPlain(value) {
  if (typeof value === 'bigint') return value.toString();
  if (value instanceof Uint8Array) return `[${value.length} bytes]`;
  if (typeof value === 'object') {
    try {
      return JSON.stringify(value);
    } catch {
      return String(value);
    }
  }
  return String(value);
}

function formatNumber(value, fmt, locale) {
  const n = toNumeric(value, 'number');
  const decimals = requireDecimals(fmt.decimals);
  checkLimits('ValueFormat.Number', { decimals });
  return new Intl.NumberFormat(locale, {
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
    useGrouping: !!fmt.thousands_sep,
  }).format(n);
}

function formatCurrency(value, fmt, locale) {
  const n = toNumeric(value, 'currency');
  let format;
  try {
    format = new Intl.NumberFormat(locale, { style: 'currency', currency: fmt.code });
  } catch (err) {
    throw new DisplayError(`currency.code is no ISO 4217 code: ${err.name}`);
  }
  return format.format(n);
}

function formatPercent(value, fmt, locale) {
  const n = toNumeric(value, 'percent');
  const decimals = requireDecimals(fmt.decimals);
  checkLimits('ValueFormat.Percent', { decimals });
  return new Intl.NumberFormat(locale, {
    style: 'percent',
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
  }).format(n);
}

function requireDecimals(d) {
  const n = typeof d === 'bigint' ? Number(d) : d;
  if (!Number.isInteger(n) || n < 0 || n > 0xFF) throw new TypeError(`ValueFormat.decimals must be u8, got ${d}`);
  return n;
}

const SI_UNITS = ['B', 'KB', 'MB', 'GB', 'TB', 'PB', 'EB'];
const BIN_UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB', 'EiB'];

function formatBytes(value, fmt) {
  const n = toScaled(value, 'bytes');
  const isBinary = fmt.base === '1024';
  if (fmt.base !== '1000' && fmt.base !== '1024') {
    throw new TypeError(`bytes.base must be '1000' or '1024', got ${fmt.base}`);
  }
  const factor = isBinary ? 1024 : 1000;
  const units = isBinary ? BIN_UNITS : SI_UNITS;
  let v = n;
  let u = 0;
  while (Math.abs(v) >= factor && u < units.length - 1) {
    v /= factor;
    u++;
  }
  const formatted = u === 0 ? v.toFixed(0) : v.toFixed(1);
  return `${formatted} ${units[u]}`;
}

function formatDuration(value, fmt) {
  const ms = toScaled(value, 'duration');
  const total = Math.abs(Math.round(ms));
  const sign = ms < 0 ? '-' : '';
  const sec = Math.floor(total / 1000);
  const hh = Math.floor(sec / 3600);
  const mm = Math.floor((sec % 3600) / 60);
  const ss = sec % 60;
  switch (fmt.style) {
    case 'stopwatch':
      return `${sign}${pad2(hh)}:${pad2(mm)}:${pad2(ss)}`;
    case 'short': {
      if (hh > 0) return `${sign}${hh}h ${mm}m`;
      if (mm > 0) return `${sign}${mm}m ${ss}s`;
      return `${sign}${ss}s`;
    }
    case 'long': {
      const parts = [];
      if (hh > 0) parts.push(`${hh} ${plural(hh, 'hour')}`);
      if (mm > 0) parts.push(`${mm} ${plural(mm, 'minute')}`);
      if (ss > 0 || parts.length === 0) parts.push(`${ss} ${plural(ss, 'second')}`);
      return `${sign}${parts.join(' ')}`;
    }
    default:
      throw new TypeError(
        `duration.style must be short/long/stopwatch, got ${fmt.style}`
      );
  }
}

function pad2(n) {
  return n < 10 ? `0${n}` : String(n);
}

function plural(n, root) {
  return n === 1 ? root : `${root}s`;
}

function toDate(value, ctx) {
  let ms;
  if (typeof value === 'bigint') {
    if (
      value > BigInt(MAX_TIME_CLIP_MS) ||
      value < BigInt(-MAX_TIME_CLIP_MS)
    ) {
      throw new DisplayError(`${ctx}: BigInt timestamp out of Date TimeClip range`);
    }
    ms = Number(value);
  } else if (typeof value === 'number' && Number.isFinite(value)) {
    if (Math.abs(value) > MAX_TIME_CLIP_MS) {
      throw new DisplayError(`${ctx}: Number timestamp out of Date TimeClip range`);
    }
    ms = value;
  } else {
    throw new DisplayError(`${ctx}: expected Number/BigInt timestamp, got ${typeof value}`);
  }
  const d = new Date(ms);
  if (!Number.isFinite(d.getTime())) {
    throw new DisplayError(`${ctx}: invalid Date after TimeClip`);
  }
  return d;
}

const DATE_STYLES = new Set(['short', 'medium', 'long', 'full']);
const TIME_STYLES = new Set(['short', 'medium', 'long']);

function formatDate(value, fmt, locale) {
  if (!DATE_STYLES.has(fmt.style)) {
    throw new TypeError(`date.style must be short/medium/long/full, got ${fmt.style}`);
  }
  const d = toDate(value, 'date');
  return dateTimeFormat(locale, { dateStyle: fmt.style }).format(d);
}

function formatTime(value, fmt, locale) {
  if (!TIME_STYLES.has(fmt.style)) {
    throw new TypeError(`time.style must be short/medium/long, got ${fmt.style}`);
  }
  const d = toDate(value, 'time');
  return dateTimeFormat(locale, { timeStyle: fmt.style }).format(d);
}

function formatDateTime(value, fmt, locale) {
  if (fmt.style !== 'compact' && !DATE_STYLES.has(fmt.style)) {
    throw new TypeError(
      `datetime.style must be short/medium/long/full/compact, got ${fmt.style}`
    );
  }
  const d = toDate(value, 'datetime');
  if (fmt.style === 'compact') {
    // A list column: today's moment needs only the hour, an older one only
    // the day (a mail client's date column).
    const now = new Date();
    const today = d.getFullYear() === now.getFullYear()
      && d.getMonth() === now.getMonth()
      && d.getDate() === now.getDate();
    return dateTimeFormat(locale, today ? { timeStyle: 'short' } : { dateStyle: 'short' }).format(d);
  }
  return dateTimeFormat(locale, {
    dateStyle: fmt.style,
    timeStyle: fmt.style === 'full' ? 'long' : fmt.style,
  }).format(d);
}

function formatRelative(value, locale) {
  // Relative format: różnica między teraz a wartością (ms timestamp).
  // Wybieramy największą sensowną jednostkę - sekundy/minuty/godziny/dni.
  const d = toDate(value, 'relative');
  const diffMs = d.getTime() - Date.now();
  const absMs = Math.abs(diffMs);
  const sec = Math.round(diffMs / 1000);
  const min = Math.round(diffMs / 60_000);
  const hr = Math.round(diffMs / 3_600_000);
  const day = Math.round(diffMs / 86_400_000);
  const month = Math.round(diffMs / (30 * 86_400_000));
  const year = Math.round(diffMs / (365 * 86_400_000));
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: 'auto' });
  if (absMs < 60_000) return rtf.format(sec, 'second');
  if (absMs < 3_600_000) return rtf.format(min, 'minute');
  if (absMs < 86_400_000) return rtf.format(hr, 'hour');
  if (absMs < 30 * 86_400_000) return rtf.format(day, 'day');
  if (absMs < 365 * 86_400_000) return rtf.format(month, 'month');
  return rtf.format(year, 'year');
}

// =============================================================================
// Eksporty pomocnicze
// =============================================================================

export {
  BIND_SPEC_KINDS,
  VALUE_FORMAT_KINDS,
  isPrefixOf, // re-eksport dla rendererów
};
