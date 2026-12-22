// =============================================================================
// Plik: sdk-runtime/state-store.js
// Opis: Reaktywny store stanu addonu (Faza 6 Krok 3.1). Trzyma stan
// pojedynczego (addon_id, panel_id, panel_epoch), aplikuje StateSnapshot,
// StatePatch i StateReset z protocol §6.4, broadcastuje zmiany do
// subskrybentów po StatePath. Renderery komponentów subskrybują pod
// ścieżkami z BindRef::Bound / BindSpec::Text / List itd.
//
// =============================================================================
// Boundary contract - odpowiedzialność dispatcher'a (chunk 3.6)
// =============================================================================
// Wszystkie struktury spec'u używają `#[cbor(map)]` z integer keys
// (`#[n(0)]`, `#[n(1)]`, ...). Dispatcher MUSI zrobić schema-driven
// decode i przekazać do store'a JS object z named fields snake_case
// matchującymi Rust field names. Konkretnie:
//
//   - StateSnapshot { addon_id, panel_id, panel_epoch, state_revision,
//                     entries, truncated }
//   - StatePatch    { addon_id, panel_id, panel_epoch, base_revision,
//                     new_revision, ops }
//   - StateReset    { addon_id, panel_id, panel_epoch, new_revision }
//   - StateEntry    { path, value }
//   - PatchOp       { path, op: PatchOpKind }
//   - StatePath     Array<PathSegment>  - bare CBOR array, BEZ wrappera
//   - PathSegment   { kind: 'key'|'index', value: string|u32 }
//   - PatchOpKind   { kind: '<variant>', ...fields }   (tstr keys per spec)
//
// Numeryka:
//   - u64 / i64 (revisions, msg_id, increment.delta) MUSZĄ być BigInt
//     JS-side. Dispatcher dekoduje CBOR int o szerokości >32 bitów jako
//     BigInt; store akceptuje też safe-integer Number dla wygody testów.
//   - u32 (PathSegment.index, insert_array.index, remove_array.index)
//     pozostają jako JS Number - mieszczą się w safe range Number'a.
//
// Value:
//   - Spec `Value::Map(Vec<(Value, Value)>)` ma arbitralne klucze. Store
//     zakłada że state map'y mają tylko tstr keys, więc dispatcher MUSI
//     odrzucić Value::Map z non-tstr keys (jako TypeMismatch) zanim
//     trafi do store'a. `CborMap` (merge_map.value) ma tstr keys per
//     spec - to bezpieczne.
//
// Store nigdy nie widzi raw CBOR bajtów ani indexowanych map.
// =============================================================================
//
// Partitions (N2): the server-owned state lives in `_root`. The client-owned
// `__ui` root lives in a `UiState` the session keeps across shells, resyncs
// and reconnects; the store reads and subscribes through it under the same
// path API, but snapshots, resets and patches never reach it. A server write
// to `__ui` or `__item` is dropped (Core refuses them on all four paths).
//
// Undo journal: a patch or overlay that fails part-way is rolled back from a
// journal of the slots it changed, so its cost follows the size of the change,
// not the size of the state.
// =============================================================================

const PATCH_OP_KINDS = Object.freeze([
  'set',
  'delete',
  'append_array',
  'prepend_array',
  'insert_array',
  'remove_array',
  'merge_map',
  'increment',
]);

// Reason names mirror `PatchRejectReason` z tentaflow-sdk-spec
// (`protocol/ui/state.rs` §6.4). Trzymamy się dokładnie tych wartości:
// dispatcher serializuje to do `PatchRejected.reason` bez tłumaczenia.
const PATCH_REJECT_REASON = Object.freeze({
  RevisionMismatch: 'revision_mismatch',
  PathOwnershipViolation: 'path_ownership_violation',
  PathOutOfNamespace: 'path_out_of_namespace',
  TypeMismatch: 'type_mismatch',
  ArrayBounds: 'array_bounds',
  DepthExceeded: 'depth_exceeded',
  StructuralLimit: 'structural_limit',
});

import { defer, inCommit, inTransaction, journal as journalCommit } from './apply-transaction.js';
import { guarded, isPlanned } from './display-guard.js';

const MAX_STATE_PATH_SEGMENTS = 32;

// Limity strukturalne do obrony przed DoS przez addon. Każde naruszenie
// emituje `StructuralLimit` w PatchRejected (lub w wypadku snapshotu -
// odrzucenie z console.warn).
const MAX_SNAPSHOT_ENTRIES = 65_536;
const MAX_ARRAY_LEN = 65_536;

// Zarezerwowane root keys - pierwszy segment path nie może być żadnym
// z tych (spec §6.4 ServerLimits / dispatcher boundary). Naruszenie:
// PathOutOfNamespace.
const RESERVED_ROOT_KEYS = Object.freeze(new Set(['__system', '__user']));

// Walidacja w runtime: pojedynczy PathSegment musi mieć kind ∈ {key,index}.
function assertSegment(seg, ctx) {
  if (!seg || typeof seg !== 'object') {
    throw new TypeError(`${ctx}: PathSegment must be object`);
  }
  if (seg.kind === 'key') {
    if (typeof seg.value !== 'string') {
      throw new TypeError(`${ctx}: PathSegment.key.value must be string`);
    }
    if (FORBIDDEN_MAP_KEYS.has(seg.value)) {
      throw rejectError(
        PATCH_REJECT_REASON.TypeMismatch,
        `${ctx}: PathSegment.key '${seg.value}' is forbidden`
      );
    }
  } else if (seg.kind === 'index') {
    if (typeof seg.value === 'bigint') {
      if (seg.value < 0n || seg.value > 0xFFFFFFFFn) {
        throw new TypeError(`${ctx}: PathSegment.index.value must be u32 integer`);
      }
      // CBOR decoder may deliver the index as BigInt - normalize in place
      // so traversal uses a plain Number array index.
      seg.value = Number(seg.value);
    } else if (!Number.isInteger(seg.value) || seg.value < 0 || seg.value > 0xFFFFFFFF) {
      throw new TypeError(`${ctx}: PathSegment.index.value must be u32 integer`);
    }
  } else {
    throw new TypeError(`${ctx}: PathSegment.kind must be 'key' or 'index', got ${seg.kind}`);
  }
}

// Klucze map, których NIGDY nie zapisujemy do JS object'u - `__proto__`
// w literalu obiektu nie modyfikuje prototypu null-prototype map'y, ale
// trzymanie ich jako legalnych state keys i tak otwierałoby surface'y
// w innych enginach. Odrzucamy je defensywnie z TypeMismatch - addon
// wciąż widzi spójny błąd, a dispatcher dostaje wire-stable reject.
const FORBIDDEN_MAP_KEYS = Object.freeze(
  new Set(['__proto__', 'prototype', 'constructor'])
);

// Deep clone głębokiej struktury (mapy + arrayE + skalary) zachowujący
// null-prototype na każdej mapie. `structuredClone` regeneruje
// `Object.prototype` na map'ach, co psuje nasz invariant - używamy
// własnego walker'a. BigInt, string, number, bool, null są kopiowane
// by-value; Value::Bytes (Uint8Array) jest kopiowany jako nowa kopia
// bufora, bo addony mogą oczekiwać że store nie współdzieli buforów.
// Nodes copied by cloneStateValue since the module loaded. Tests read it to
// prove that a write costs the size of the change (cloneNodeCount()).
let clonedNodes = 0;

// A state map has no prototype, so no key an addon writes reaches
// Object.prototype; that also leaves it without a text form, and `String(v)`
// on a map bound to a label threw a TypeError a commit could only resync on.
// Its text is its JSON (integers beyond 2^53 as their digits), given by a
// non-enumerable symbol: keys, JSON and equality do not see it.
function mapText() {
  return JSON.stringify(this, (_k, x) => (typeof x === 'bigint' ? x.toString() : x));
}

function stateMap() {
  const map = Object.create(null);
  Object.defineProperty(map, Symbol.toPrimitive, { value: mapText });
  return map;
}

function cloneStateValue(v) {
  if (v === null || v === undefined) return v;
  clonedNodes += 1;
  const t = typeof v;
  if (t === 'string' || t === 'number' || t === 'boolean' || t === 'bigint') {
    return v;
  }
  if (Array.isArray(v)) {
    const out = new Array(v.length);
    for (let i = 0; i < v.length; i++) out[i] = cloneStateValue(v[i]);
    return out;
  }
  if (v instanceof Uint8Array) {
    return new Uint8Array(v);
  }
  if (t === 'object') {
    const out = stateMap();
    for (const k of Object.keys(v)) out[k] = cloneStateValue(v[k]);
    return out;
  }
  // Defensive: nieoczekiwany typ - zwracamy by-reference, ale to nie
  // powinno się dziać po walidacji w writeAtPath.
  return v;
}

// Normalizuje wartość pochodzącą od addona przed zapisem do state:
// rekursywnie tworzy mapy przez stateMap(), kopiuje tylko own
// enumerable keys, odrzuca `__proto__` / `prototype` / `constructor`
// jako string keys, kopiuje Uint8Array, oraz blokuje funkcje/symbole
// (nie mają sensu w Value). Używana zawsze gdy addon-supplied value
// trafia do storage'u: snapshot entries, overlay entries, set/append/
// prepend/insert_array, merge_map overlay values.
// Helper: czy `v` to map w naszym znaczeniu (plain obiekt, nie array,
// nie Uint8Array, nie null). Używany w writeAtPath/readAtPath żeby
// nie pomylić binary blob'a z map'ą.
export function isStateMap(v) {
  return (
    v != null &&
    typeof v === 'object' &&
    !Array.isArray(v) &&
    !(v instanceof Uint8Array)
  );
}

function normalizeStateValue(v, ctx) {
  // Wire Value używa null jako brak - undefined nie istnieje na wire.
  if (v === undefined) {
    throw rejectError(
      PATCH_REJECT_REASON.TypeMismatch,
      `${ctx}: undefined is not a valid Value (use null)`
    );
  }
  if (v === null) return null;
  const t = typeof v;
  if (t === 'string' || t === 'number' || t === 'boolean' || t === 'bigint') {
    return v;
  }
  if (Array.isArray(v)) {
    if (v.length > MAX_ARRAY_LEN) {
      throw rejectError(
        PATCH_REJECT_REASON.StructuralLimit,
        `${ctx}: array length ${v.length} exceeds MAX_ARRAY_LEN`
      );
    }
    const out = new Array(v.length);
    for (let i = 0; i < v.length; i++) out[i] = normalizeStateValue(v[i], ctx);
    return out;
  }
  if (v instanceof Uint8Array) {
    return new Uint8Array(v);
  }
  if (t === 'object') {
    const out = stateMap();
    for (const k of Object.keys(v)) {
      if (FORBIDDEN_MAP_KEYS.has(k)) {
        throw rejectError(
          PATCH_REJECT_REASON.TypeMismatch,
          `${ctx}: forbidden map key '${k}'`
        );
      }
      out[k] = normalizeStateValue(v[k], ctx);
    }
    return out;
  }
  throw rejectError(
    PATCH_REJECT_REASON.TypeMismatch,
    `${ctx}: unsupported value type ${t}`
  );
}

// Wire shape per `tentaflow-sdk-spec/src/protocol/ui/bind.rs`: `StatePath`
// jest CBOR-arrayem `PathSegment`-ów, nie mapą. Trzymamy się tego: w API
// store'a path TO `Array<PathSegment>` bezpośrednio (dispatcher przekazuje
// to wprost z dekodowanego CBOR-a).
function assertPath(path, ctx) {
  if (!Array.isArray(path)) {
    throw new TypeError(`${ctx}: StatePath must be Array<PathSegment>`);
  }
  if (path.length > MAX_STATE_PATH_SEGMENTS) {
    // `rejectError` z reason'em DepthExceeded - `applyPatch` przechwyci
    // i wpisze do wire'owego PatchRejected. Caller spoza applyPatch
    // (np. subscribe()) zobaczy zwykły Error z `__patchRejectReason`,
    // co jest semantycznie informacyjne.
    throw rejectError(
      PATCH_REJECT_REASON.DepthExceeded,
      `${ctx}: StatePath exceeds MAX_STATE_PATH_SEGMENTS (${MAX_STATE_PATH_SEGMENTS})`
    );
  }
  for (const s of path) assertSegment(s, ctx);
  // Defensive subset §6.4: pierwszy segment nie może być zarezerwowanym
  // root key (`__system`, `__user`). Empty path obsługujemy oddzielnie
  // w writeAtPath / deleteAtPath.
  const first = path[0];
  if (first && first.kind === 'key' && RESERVED_ROOT_KEYS.has(first.value)) {
    throw rejectError(
      PATCH_REJECT_REASON.PathOutOfNamespace,
      `${ctx}: root key '${first.value}' is reserved`
    );
  }
}

// Keys can contain separators, so each segment must delimit itself.
function segmentKey(segment) {
  const value = segment.value;
  return segment.kind === 'key' ? 'k' + value.length + ':' + value : 'i' + value + ':';
}

function pathKey(path) {
  let key = '';
  for (const segment of path) key += segmentKey(segment);
  return key;
}

// Most edits affect a leaf. Counts for strict prefixes let them visit only
// their ancestors without copying the entire subscriber or freshness map.
export class StatePathIndex {
  constructor(from) {
    this._entries = new Map(from?._entries);
    this._branches = new Map(from?._branches);
    this._next = from?._next ?? 0;
  }

  get size() { return this._entries.size; }
  get(key) { return this._entries.get(key); }
  values() { return this._entries.values(); }

  clear() {
    this._entries.clear();
    this._branches.clear();
    this._next = 0;
  }

  _adjust(path, delta) {
    let key = '';
    for (const segment of path) {
      const count = (this._branches.get(key) ?? 0) + delta;
      if (count === 0) this._branches.delete(key);
      else this._branches.set(key, count);
      key += segmentKey(segment);
    }
  }

  set(key, entry) {
    if (!this._entries.delete(key)) this._adjust(entry.path, 1);
    entry.order = this._next++;
    this._entries.set(key, entry);
  }

  delete(key) {
    const entry = this._entries.get(key);
    if (entry && this._entries.delete(key)) this._adjust(entry.path, -1);
  }

  overlapping(path) {
    const matches = [];
    let key = '';
    for (const segment of path) {
      const parent = this._entries.get(key);
      if (parent) matches.push(parent);
      key += segmentKey(segment);
    }
    const exact = this._entries.get(key);
    if (exact) matches.push(exact);
    if (this._branches.has(key)) {
      for (const entry of this._entries.values()) {
        if (entry.path.length > path.length && isPrefixOf(path, entry.path)) matches.push(entry);
      }
    }
    // A listener can detach another one during a notification.
    if (matches.length > 1) matches.sort((a, b) => a.order - b.order);
    return matches;
  }
}

/// Czy `prefix` jest prefiksem ścieżki `path` (równość = prefiks). Używane
/// przez `notifyOverlap`.
function isPrefixOf(prefix, path) {
  if (prefix.length > path.length) return false;
  for (let i = 0; i < prefix.length; i++) {
    const a = prefix[i];
    const b = path[i];
    if (a.kind !== b.kind || a.value !== b.value) return false;
  }
  return true;
}

// An indexed delete shifts the suffix, just like remove_array. Bindings
// and pending edits depend on the position, not just on the removed value.
function deletionScope(path) {
  return path.at(-1)?.kind === 'index' ? path.slice(0, -1) : path;
}

const CHILD_KEYS = Symbol('child subscriber');

/// Only direct child keys (map names or array indices) touched in a patch.
/// A replacement, a reset or an operation that shifts indices requires
/// inspecting the entire value. Coalesce before visiting any mounted rows.
export function subscribeChildren(store, path, callback) {
  const receive = change => callback(change?.changedKeys);
  receive[CHILD_KEYS] = true;
  return store.subscribe(path, receive);
}

function changedChildKeys(path, writes) {
  const keys = new Set();
  for (const { path: at, op } of writes) {
    if (at.length > path.length) {
      if (!isPrefixOf(path, at)) continue;
      const child = at[path.length];
      // Deleting an array element shifts every subsequent item. Deleting
      // one of its fields instead affects only this element.
      if (child.kind === 'index' && at.length === path.length + 1 && op?.kind !== 'set') return undefined;
      keys.add(child.value);
    } else if (isPrefixOf(at, path)) {
      if (at.length !== path.length || op?.kind !== 'merge_map') return undefined;
      for (const id of Object.keys(op.value)) keys.add(id);
    }
  }
  return keys;
}

// =============================================================================
// Roots
// =============================================================================

const UI_ROOT = '__ui';
const ITEM_ROOT = '__item';
// Roots the server never writes: `__ui` is the client's view state, `__item`
// exists only inside a template.
const CLIENT_ONLY_ROOTS = Object.freeze(new Set([UI_ROOT, ITEM_ROOT]));
// Roots a LocalAction may write (§10.3.1).
const LOCAL_WRITABLE_ROOTS = Object.freeze(new Set(['__draft', '__optimistic', UI_ROOT]));
// Optimistic ops of Backend/Both (§10.3): only these kinds, never these roots.
const OPTIMISTIC_OP_KINDS = Object.freeze(new Set(['set', 'delete', 'merge_map']));
const OPTIMISTIC_FORBIDDEN_ROOTS = Object.freeze(new Set(['__system', '__user', UI_ROOT, ITEM_ROOT]));

function rootKey(path) {
  const first = path[0];
  return first && first.kind === 'key' ? first.value : null;
}

function isClientOnlyPath(path) {
  return CLIENT_ONLY_ROOTS.has(rootKey(path));
}

function isUiPath(path) {
  return rootKey(path) === UI_ROOT;
}

// Server writes to a client-only root are dropped, not applied: Core refuses
// them, so one reaching the browser is a protocol fault that must not touch
// the client's state.
function withoutClientRoots(items, ctx) {
  if (!Array.isArray(items)) return items;
  let dropped = 0;
  const kept = items.filter((item) => {
    const keep = !(item && Array.isArray(item.path) && isClientOnlyPath(item.path));
    if (!keep) dropped += 1;
    return keep;
  });
  if (dropped > 0) {
    // eslint-disable-next-line no-console
    console.warn(`[state-store] ${ctx}: dropped ${dropped} server write(s) to a client-only root`);
  }
  return dropped > 0 ? kept : items;
}

// The entries a server message may write (the store drops client roots
// when it applies them, silently here: the real apply warns).
function serverEntries(items) {
  return Array.isArray(items)
    ? items.filter((item) => !(item && Array.isArray(item.path) && isClientOnlyPath(item.path)))
    : [];
}

// Thrown out of a journaled dry run so the journal undoes it.
const DRY_RUN = Symbol('dry-run');

/// A PatchOp as protocol-wasm projects it: `{ path, op }` in a StatePatch, and
/// `{ 0: path, 1: op }` inside a Handler's `optimistic` list (generic decode
/// of the integer-keyed map). Returns `{ path, op }`.
function normalizePatchOp(entry) {
  if (!entry || typeof entry !== 'object') {
    throw new TypeError('PatchOp must be an object');
  }
  const path = entry.path ?? entry[0] ?? entry['0'];
  const op = entry.op ?? entry[1] ?? entry['1'];
  if (!Array.isArray(path) || !op || typeof op !== 'object') {
    throw new TypeError('PatchOp must carry a path and an op');
  }
  return { path, op };
}

/// The user's value of a pending edit: its op applied to the server value it
/// stands in for (undefined = absent).
function pendingValue(entry) {
  const { op } = entry;
  if (op.kind === 'delete') return undefined;
  if (op.kind === 'remove_array') {
    const rows = cloneStateValue(entry.server);
    for (const index of op.indices) rows.splice(index, 1);
    return rows;
  }
  if (op.kind === 'merge_map') {
    const base = isStateMap(entry.server) ? cloneStateValue(entry.server) : stateMap();
    for (const k of Object.keys(op.value)) base[k] = cloneStateValue(op.value[k]);
    return base;
  }
  return op.value;
}

// =============================================================================
// UiState - the client-owned `__ui` root of one panel
// =============================================================================

// How long a burst of writes to persisted paths (a Split drag) is coalesced
// before localStorage is written.
const PERSIST_DELAY_MS = 250;

// The page whose hiding flushes pending writes: `pagehide` fires on reload,
// tab close and navigation away (also into the back/forward cache), and
// `visibilitychange` to hidden is the last event a mobile browser reliably
// delivers before it kills a background tab.
function defaultPage() {
  const win = typeof globalThis.addEventListener === 'function' ? globalThis : null;
  const doc = globalThis.document && typeof globalThis.document.addEventListener === 'function'
    ? globalThis.document
    : null;
  return { win, doc };
}

function defaultStorage() {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

// localStorage holds JSON: BigInt (i64 from the wire, Increment) is tagged so
// it comes back as BigInt; byte strings are not persisted.
function persistReplacer(_key, v) {
  if (typeof v === 'bigint') return { $bigint: v.toString() };
  if (v instanceof Uint8Array) return undefined;
  return v;
}

function persistReviver(_key, v) {
  if (v && typeof v === 'object' && !Array.isArray(v) && typeof v.$bigint === 'string'
    && Object.keys(v).length === 1) {
    return BigInt(v.$bigint);
  }
  return v;
}

// Mirrors the spec caps of `PanelOpenContext.ui_state` (panel.rs
// UI_STATE_MAX_ENTRIES / UI_STATE_MAX_BYTES); Core enforces them again.
const UI_STATE_MAX_ENTRIES = 64;
const UI_STATE_MAX_BYTES = 16384;

// JSON for the wire: a BigInt that a Number holds exactly becomes one, a
// larger one rejects the whole value.
function keptReplacer(_key, v) {
  if (typeof v === 'bigint') {
    if (v > BigInt(Number.MAX_SAFE_INTEGER) || v < BigInt(Number.MIN_SAFE_INTEGER)) throw new RangeError('integer beyond 2^53');
    return Number(v);
  }
  if (v instanceof Uint8Array) return undefined;
  return v;
}

// Persisted values of one panel together (§4.6): the JSON written to
// localStorage stays within this, values past it stay in memory only.
const PERSIST_MAX_BYTES = 16384;

// `PersistShape::Id` grammar (§4.6): an addon id (`note_<32 hex>`) or a
// draft reservation id (`note_<32>_<8>_<16 hex>`); no title or sentence fits.
const PERSIST_ID_RE = /^[a-z][a-z0-9]{0,15}_[0-9a-f]{32}(_[0-9a-f]{8}_[0-9a-f]{16})?$/;

// State maps are built with a null prototype (`normalizeStateValue`), JSON
// ones with Object.prototype: both are records, anything else (a class
// instance, a Map) is not.
function isPlainRecord(v) {
  if (v === null || typeof v !== 'object' || Array.isArray(v) || v instanceof Uint8Array) return false;
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null;
}

const utf8 = new TextEncoder();

/// Size of `text` as the bytes storage and the wire hold (UTF-8), not its
/// UTF-16 length.
function utf8Bytes(text) {
  return utf8.encode(text).length;
}

/// Bytes one `"key":value,` member adds to a serialized JSON object: the key
/// as JSON writes it (quotes and escapes included), never its raw length.
function memberBytes(key, valueJson) {
  return utf8Bytes(JSON.stringify(key)) + utf8Bytes(valueJson) + 2;
}

function matchesFields(v, fields) {
  if (!isPlainRecord(v) || !Array.isArray(fields)) return false;
  const keys = Object.keys(v);
  for (const key of keys) {
    if (!fields.some((f) => f.key === key)) return false;
  }
  for (const f of fields) {
    if (!Object.prototype.hasOwnProperty.call(v, f.key)) {
      if (f.optional === true) continue;
      return false;
    }
    if (!matchesPersistShape(v[f.key], f.shape)) return false;
  }
  return true;
}

/// Whether `v` has the declared `PersistShape` (the wasm projection
/// `{kind, ...}`); only such a value may reach localStorage. A list holds
/// no repeated value; a record has exactly its declared keys.
export function matchesPersistShape(v, shape) {
  if (!shape || typeof shape !== 'object') return false;
  switch (shape.kind) {
    case 'bool':
      return typeof v === 'boolean';
    case 'int': {
      let n;
      if (typeof v === 'bigint') {
        if (v > BigInt(Number.MAX_SAFE_INTEGER) || v < BigInt(Number.MIN_SAFE_INTEGER)) return false;
        n = Number(v);
      } else if (Number.isSafeInteger(v)) {
        n = v;
      } else {
        return false;
      }
      return n >= Number(shape.min) && n <= Number(shape.max);
    }
    case 'enum':
      return typeof v === 'string' && Array.isArray(shape.values) && shape.values.includes(v);
    case 'id':
      return typeof v === 'string' && PERSIST_ID_RE.test(v);
    case 'list': {
      if (!Array.isArray(v) || v.length > Number(shape.maxLen)) return false;
      const seen = new Set();
      for (const item of v) {
        if (!matchesPersistShape(item, shape.element)) return false;
        const key = typeof item === 'bigint' ? `n${item}` : `${typeof item}:${String(item)}`;
        if (seen.has(key)) return false;
        seen.add(key);
      }
      return true;
    }
    case 'records':
      return Array.isArray(v) && v.length <= Number(shape.maxLen) && v.every((r) => matchesFields(r, shape.fields));
    case 'record':
      return matchesFields(v, shape.fields);
    case 'one_of':
      return Array.isArray(shape.shapes) && shape.shapes.some((s) => matchesPersistShape(v, s));
    default:
      return false;
  }
}

/// Text form of a state path: segments joined by `.`, an index as its number
/// (`__ui.split.0`). The key of a persisted value and of an `include_state`
/// parameter - the addon SDK's `state_path("a.b")` spells paths the same way.
export function pathToDotted(path) {
  return path.map((seg) => String(seg.value)).join('.');
}

/// A full `__ui` path that has a dotted form of its own: a key holding `.`
/// would spell the same text as two segments (`a.b` vs `a`, `b`), so such a
/// path is neither persisted nor sent by `include_state` - two paths must
/// never share one storage key or one action parameter.
function isDottableUiPath(path) {
  if (!Array.isArray(path) || !isUiPath(path)) return false;
  if (path.some((seg) => seg && seg.kind === 'key' && String(seg.value).includes('.'))) {
    // eslint-disable-next-line no-console
    console.warn(`[state-store] __ui path skipped: a key holds '.' (${pathToDotted(path)})`);
    return false;
  }
  return true;
}

export class UiState {
  /// `page` = `{ win, doc }` whose `pagehide` / `visibilitychange` (to
  /// hidden) flush pending writes; tests pass their own targets.
  constructor({ storage = defaultStorage(), page = defaultPage() } = {}) {
    this._root = stateMap();
    this._listeners = new Set();
    this._storage = storage;
    this._persistKey = null;
    this._persistPaths = [];
    // The declared shape of each persisted path, by its dotted form.
    this._persistShapes = new Map();
    this._loadedKey = null;
    this._saveTimer = null;
    this._page = page && typeof page === 'object' ? page : { win: null, doc: null };
    this._unbindPage = null;
  }

  /// Value at a path INSIDE `__ui` (the `__ui` segment already stripped).
  read(rel) {
    return rel.length === 0 ? this._root : readAtPath(this._root, rel);
  }

  /// Writes `value` at the full `__ui` path, creating missing maps on the way.
  /// Returns false when the path cannot hold it (an index past the end, a
  /// scalar in the way).
  write(path, value) {
    assertPath(path, 'UiState.write');
    if (!isUiPath(path) || path.length < 2) {
      throw new TypeError('UiState.write: path must point inside __ui');
    }
    const safe = normalizeStateValue(value, 'UiState.write.value');
    // Navigation can repeat the active zone and selection. Validate the
    // input first, but don't wake bindings or persist an identical value.
    if (stateValuesEqual(this.read(path.slice(1)), safe)) return true;
    this._journal();
    try {
      writeAtPath(this._root, path.slice(1), safe, true);
    } catch {
      return false;
    }
    this._changed(path);
    return true;
  }

  delete(path) {
    assertPath(path, 'UiState.delete');
    if (!isUiPath(path) || path.length < 2) {
      throw new TypeError('UiState.delete: path must point inside __ui');
    }
    if (readAtPath(this._root, path.slice(1)) === undefined) return;
    this._journal();
    deleteAtPath(this._root, path.slice(1));
    this._changed(deletionScope(path));
  }

  /// `PanelShell.ui.defaults`: fills only paths that hold no value yet, so a
  /// new shell (resync, panel re-shell) never resets what the user chose.
  applyDefaults(entries) {
    if (!Array.isArray(entries)) return;
    for (const entry of entries) {
      if (!entry || !Array.isArray(entry.path) || !isUiPath(entry.path) || entry.path.length < 2) continue;
      if (readAtPath(this._root, entry.path.slice(1)) !== undefined) continue;
      this.write(entry.path, entry.value);
    }
  }

  /// `PanelShell.ui.persist` under `storageKey` (server, user, addon, panel),
  /// each path with its `persist_shapes` entry (§4.6): a path without a
  /// shape is not persisted. The stored values load once per key -
  /// afterwards memory is newer than storage - only for declared paths and
  /// only when they have their shape, so a stale entry of an older addon
  /// version, or any text written there by hand, cannot inject state. A
  /// stored value off its shape is removed from storage.
  attachPersistence(storageKey, paths, shapes) {
    this._journal();
    this._persistKey = storageKey;
    this._persistPaths = [];
    this._persistShapes = new Map();
    const list = Array.isArray(paths) ? paths : [];
    const complete = Array.isArray(shapes) && shapes.length === list.length;
    if (list.length > 0 && !complete) {
      console.warn('[state-store] persist paths without their shapes: nothing is persisted');
    }
    if (complete) {
      list.forEach((p, i) => {
        if (!isDottableUiPath(p) || p.length < 2) return;
        this._persistPaths.push(p);
        this._persistShapes.set(pathToDotted(p), shapes[i]);
      });
    }
    if (this._storage && this._persistPaths.length > 0) this._bindPage();
    if (this._loadedKey === storageKey) return;
    this._loadedKey = storageKey;
    const saved = this._readStorage();
    if (!saved) return;
    let dropped = false;
    for (const path of this._persistPaths) {
      const key = pathToDotted(path);
      if (!Object.prototype.hasOwnProperty.call(saved, key)) continue;
      if (matchesPersistShape(saved[key], this._persistShapes.get(key))) this.write(path, saved[key]);
      else dropped = true;
    }
    if (dropped) {
      console.warn('[state-store] stored __ui values off their shape were dropped');
      this._writeStorage();
    }
  }

  /// The kept `__ui` values of the panel stored under `storageKey`, keyed by
  /// their dotted path, for `PanelOpenContext.ui_state`: what memory holds
  /// for the persisted paths once that key is loaded, otherwise what storage
  /// holds (the first open of a page). At most `UI_STATE_MAX_ENTRIES` values
  /// whose JSON stays within `UI_STATE_MAX_BYTES`; an integer beyond 2^53
  /// is left out, because the JSON the wire takes cannot carry it.
  keptValues(storageKey) {
    let source;
    if (this._loadedKey === storageKey) {
      source = {};
      for (const path of this._persistPaths) {
        const v = this.read(path.slice(1));
        const key = pathToDotted(path);
        if (v !== undefined && matchesPersistShape(v, this._persistShapes.get(key))) source[key] = v;
      }
    } else {
      source = this._readStorage(storageKey) ?? {};
    }
    const out = {};
    let count = 0;
    let bytes = 2;
    for (const [dotted, value] of Object.entries(source)) {
      if (count === UI_STATE_MAX_ENTRIES) break;
      if (!dotted.startsWith('__ui.')) continue;
      let text;
      try {
        text = JSON.stringify(value, keptReplacer);
      } catch {
        continue;
      }
      if (text === undefined) continue;
      const size = memberBytes(dotted, text);
      if (bytes + size > UI_STATE_MAX_BYTES) continue;
      bytes += size;
      count += 1;
      out[dotted] = JSON.parse(text);
    }
    return out;
  }

  /// Current values of `paths` (full `__ui` paths) keyed by their dotted form;
  /// an absent value is sent as null so the addon sees every requested key.
  valuesFor(paths) {
    const out = {};
    for (const path of paths) {
      if (!isDottableUiPath(path)) continue;
      const v = this.read(path.slice(1));
      out[pathToDotted(path)] = v === undefined ? null : cloneStateValue(v);
    }
    return out;
  }

  /// Listener `fn(fullPath)` for every change; returns the unsubscribe.
  subscribe(fn) {
    this._listeners.add(fn);
    return () => this._listeners.delete(fn);
  }

  /// Writes pending persisted values now (teardown, page hide).
  flush() {
    if (this._saveTimer == null) return;
    clearTimeout(this._saveTimer);
    this._saveTimer = null;
    this._writeStorage();
  }

  /// End of the panel session: pending values are written and the page
  /// listeners removed. The values stay readable in memory.
  dispose() {
    this.flush();
    if (this._unbindPage) {
      this._unbindPage();
      this._unbindPage = null;
    }
  }

  // A write still waiting for PERSIST_DELAY_MS would be lost when the page
  // goes away inside that window (a quick reload after a tab switch).
  _bindPage() {
    if (this._unbindPage) return;
    const { win, doc } = this._page;
    if (!win && !doc) return;
    const onPageHide = () => this.flush();
    const onVisibility = () => {
      if (doc && doc.visibilityState === 'hidden') this.flush();
    };
    if (win) win.addEventListener('pagehide', onPageHide);
    if (doc) doc.addEventListener('visibilitychange', onVisibility);
    this._unbindPage = () => {
      if (win) win.removeEventListener('pagehide', onPageHide);
      if (doc) doc.removeEventListener('visibilitychange', onVisibility);
    };
  }

  // Inside an atomic Batch commit the values and the persistence a shell
  // declared are saved once, before the commit's first change.
  _journal() {
    journalCommit(this, () => {
      const root = cloneStateValue(this._root);
      const key = this._persistKey;
      const paths = [...this._persistPaths];
      const shapes = new Map(this._persistShapes);
      const loaded = this._loadedKey;
      return () => {
        this._root = root;
        this._persistKey = key;
        this._persistPaths = paths;
        this._persistShapes = shapes;
        this._loadedKey = loaded;
        this._changed([{ kind: 'key', value: '__ui' }]);
      };
    });
  }

  _changed(path) {
    if (this._persistPaths.some((p) => isPrefixOf(p, path) || isPrefixOf(path, p))) this._scheduleSave();
    for (const fn of [...this._listeners]) {
      try {
        fn(path);
      } catch (e) {
        // eslint-disable-next-line no-console
        console.error('[state-store] __ui listener threw:', e && e.message);
      }
    }
  }

  _scheduleSave() {
    if (!this._storage || !this._persistKey || this._saveTimer != null) return;
    this._saveTimer = setTimeout(() => {
      this._saveTimer = null;
      this._writeStorage();
    }, PERSIST_DELAY_MS);
  }

  _readStorage(key = this._persistKey) {
    if (!this._storage || !key) return null;
    try {
      const text = this._storage.getItem(key);
      if (!text) return null;
      const parsed = JSON.parse(text, persistReviver);
      return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null;
    } catch {
      return null;
    }
  }

  /// Writes the persisted paths whose value has its shape, together within
  /// `PERSIST_MAX_BYTES`; a value off its shape or past the cap stays in
  /// memory only (logged without its content).
  _writeStorage() {
    if (!this._storage || !this._persistKey) return;
    const out = {};
    let bytes = 2;
    let skipped = 0;
    for (const path of this._persistPaths) {
      const v = this.read(path.slice(1));
      if (v === undefined) continue;
      const key = pathToDotted(path);
      if (!matchesPersistShape(v, this._persistShapes.get(key))) {
        skipped += 1;
        continue;
      }
      const size = memberBytes(key, JSON.stringify(v, persistReplacer));
      if (bytes + size > PERSIST_MAX_BYTES) {
        skipped += 1;
        continue;
      }
      bytes += size;
      out[key] = v;
    }
    if (skipped > 0) console.warn(`[state-store] ${skipped} __ui value(s) not persisted: off their shape or past the size cap`);
    try {
      if (Object.keys(out).length === 0) this._storage.removeItem(this._persistKey);
      else this._storage.setItem(this._persistKey, JSON.stringify(out, persistReplacer));
    } catch {
      // Quota or a disabled storage: the values stay in memory for this page.
    }
  }
}

// =============================================================================
// StateStore
// =============================================================================

export class StateStore {
  /// `ui` is the panel's `UiState`, owned by the session so it outlives this
  /// store (a new shell builds a new store over the same `__ui`). Without it
  /// the store keeps a private one.
  constructor({ addon_id, panel_id, panel_epoch, ui } = {}) {
    if (typeof addon_id !== 'string' || !addon_id) {
      throw new TypeError('StateStore: addon_id must be non-empty string');
    }
    if (typeof panel_id !== 'string' || !panel_id) {
      throw new TypeError('StateStore: panel_id must be non-empty string');
    }
    const epochIsBig = typeof panel_epoch === 'bigint';
    const epochIsSafeInt =
      typeof panel_epoch === 'number' && Number.isSafeInteger(panel_epoch);
    if (!epochIsBig && !epochIsSafeInt) {
      throw new TypeError(
        'StateStore: panel_epoch must be BigInt or safe-integer Number'
      );
    }
    if (epochIsBig && panel_epoch < 0n) {
      throw new TypeError('StateStore: panel_epoch must be non-negative');
    }
    if (epochIsSafeInt && panel_epoch < 0) {
      throw new TypeError('StateStore: panel_epoch must be non-negative');
    }
    // Publiczne pola są snake_case zgodne z wire shape z spec §6.4. Caller
    // (dispatcher) inicjuje store wprost z pól zdekodowanego CBOR-a bez
    // tłumaczenia kluczy.
    this.addon_id = addon_id;
    this.panel_id = panel_id;
    this.panel_epoch = epochIsBig ? panel_epoch : BigInt(panel_epoch);
    this._root = stateMap();
    this._revision = 0n;
    this._subscribers = new StatePathIndex();
    // Bufor truncated snapshot chunks: zbieramy entries aż dostaniemy
    // chunk z truncated=false, dopiero wtedy atomowo zamieniamy root.
    this._snapshotBuffer = null;
    this._patchRejectedListeners = new Set();
    // Client writes not yet confirmed by the server: Map<pathKey, PendingEdit>.
    // PendingEdit = { path, op, intent, server, create }. `op` is the user's
    // operation on `path` (set / delete / merge_map); `intent` is the number
    // of the action that carries it; `server` is the server's own value at
    // `path` (undefined = absent) while `_root` holds the op applied to it, so
    // a rollback never reads the merged root. `create` lets the write create
    // missing maps on the way (optimistic ops); a bound edit never does.
    this._pending = new Map();
    this._ui = ui instanceof UiState ? ui : new UiState({ storage: null });
    this._unsubUi = this._ui.subscribe((path) => this._notifyOverlap(path));
    this._destroyed = false;
  }

  revision() {
    return this._revision;
  }

  /// The `__ui` partition this store reads through.
  get ui() {
    return this._ui;
  }

  /// Czyta wartość pod ścieżką. Zwraca `undefined` jeśli ścieżka
  /// niezdefiniowana lub natrafi na typ niezgodny z segmentem (np. Index
  /// na map). Paths under `__ui` read the client partition.
  read(path) {
    this._assertAlive();
    assertPath(path, 'StateStore.read');
    if (isUiPath(path)) return this._ui.read(path.slice(1));
    let node = this._root;
    for (const seg of path) {
      if (node == null) return undefined;
      if (seg.kind === 'key') {
        if (!isStateMap(node)) return undefined;
        node = node[seg.value];
      } else {
        if (!Array.isArray(node)) return undefined;
        if (seg.value >= node.length) return undefined;
        node = node[seg.value];
      }
    }
    return node;
  }

  /// Subskrybuje zmiany w `path` i każdym deskendencie. Wywołanie callbacku
  /// jest synchroniczne wewnątrz applyPatch/applySnapshot/applyReset. Zwraca
  /// funkcję do odsubskrybowania.
  subscribe(path, callback) {
    this._assertAlive();
    assertPath(path, 'StateStore.subscribe');
    if (typeof callback !== 'function') {
      throw new TypeError('StateStore.subscribe: callback must be function');
    }
    const key = pathKey(path);
    let entry = this._subscribers.get(key);
    if (!entry) {
      entry = { path, callbacks: new Set() };
      this._subscribers.set(key, entry);
    }
    const cb = guarded(callback);
    entry.callbacks.add(cb);
    return () => {
      const e = this._subscribers.get(key);
      if (!e) return;
      e.callbacks.delete(cb);
      if (e.callbacks.size === 0) this._subscribers.delete(key);
    };
  }

  /// A local write at `path` under `__draft`, `__optimistic` or `__ui`: a
  /// LocalAction's `set` / `delete` (§10.3.1), or any PatchOp kind of a
  /// client module's `state_write` (SPEC §4.2). Applied at once and kept as
  /// written - ordering against server messages is the freshness gate's job
  /// (the caller records the intent). Returns false when the path is outside
  /// those roots or the state cannot take the op.
  applyLocal(path, op) {
    this._assertAlive();
    assertPath(path, 'StateStore.applyLocal');
    if (path.length < 2 || !LOCAL_WRITABLE_ROOTS.has(rootKey(path))) return false;
    if (op.kind !== 'set' && op.kind !== 'delete') {
      // The op's result becomes a `set`, so `__ui` and the tree take it alike.
      const scratch = stateMap();
      const current = this.read(path);
      if (current !== undefined) scratch.v = cloneStateValue(current);
      try {
        applyOpInPlace(scratch, { path: [{ kind: 'key', value: 'v' }], op });
      } catch {
        return false;
      }
      op = { kind: 'set', value: scratch.v };
    }
    if (isUiPath(path)) {
      if (op.kind === 'delete') {
        this._ui.delete(path);
        return true;
      }
      return this._ui.write(path, op.value);
    }
    if (op.kind === 'delete') {
      if (readAtPath(this._root, path) === undefined) return true;
      deleteAtPath(this._root, path);
    } else {
      const safe = normalizeStateValue(op.value, 'StateStore.applyLocal.value');
      try {
        writeAtPath(this._root, path, safe, true);
      } catch {
        return false;
      }
    }
    this._notifyOverlap(op.kind === 'delete' ? deletionScope(path) : path);
    return true;
  }

  /// Records a user edit of a bound control made by the action `intent`:
  /// writes `value` at `path` at once and keeps it there against server values
  /// based on an older intent. A server value based on `intent` or later
  /// settles it, as do the action's ack (`settleLocalEdits`) and its failure
  /// (`rejectLocalEdits`). There is no expiry: only the server's answer or the
  /// action's outcome decides. Returns false when the path's parent does not
  /// exist (the control is not backed by state the store can hold).
  setLocalEdit(path, value, intent) {
    this._assertAlive();
    assertPath(path, 'StateStore.setLocalEdit');
    const seq = this._toRev(intent, 'StateStore.setLocalEdit.intent');
    const safeValue = normalizeStateValue(value, 'StateStore.setLocalEdit.value');
    return this._addPending(path, { kind: 'set', value: safeValue }, seq, false);
  }

  /// The optimistic ops of a Backend/Both handler sent as action `intent`
  /// (§10.3: `set`, `delete`, `merge_map`; never under `__system`, `__user`,
  /// `__ui`, `__item`). Each becomes a pending edit holding the server value
  /// of the path it touches, settled or reverted exactly like a bound edit.
  /// Returns the paths written; an op the state cannot hold is skipped.
  applyOptimistic(ops, intent) {
    this._assertAlive();
    if (!Array.isArray(ops)) return [];
    const seq = this._toRev(intent, 'StateStore.applyOptimistic.intent');
    const written = [];
    for (const raw of ops) {
      const { path, op } = normalizePatchOp(raw);
      assertPath(path, 'StateStore.applyOptimistic.path');
      if (path.length === 0 || OPTIMISTIC_FORBIDDEN_ROOTS.has(rootKey(path))) continue;
      if (!OPTIMISTIC_OP_KINDS.has(op.kind)) continue;
      let pendingOp;
      if (op.kind === 'delete' && path.at(-1).kind === 'index') {
        // Restoring just the deleted index would overwrite its successor.
        // Keep a reversible operation on the array, including earlier
        // removals by this intent, and replay it over incoming field edits.
        const array = deletionScope(path);
        const index = path.at(-1).value;
        const rows = readAtPath(this._root, array);
        if (!Array.isArray(rows) || index >= rows.length) continue;
        const prev = this._pending.get(pathKey(array));
        const indices = [...(prev?.op.indices ?? []), index];
        if (this._addPending(array, { kind: 'remove_array', indices }, seq, true)) written.push(array);
        continue;
      }
      if (op.kind === 'delete') {
        pendingOp = { kind: 'delete' };
      } else if (op.kind === 'merge_map') {
        if (!isStateMap(op.value)) continue;
        pendingOp = { kind: 'merge_map', value: normalizeStateValue(op.value, 'optimistic.merge_map.value') };
      } else {
        pendingOp = { kind: 'set', value: normalizeStateValue(op.value, 'optimistic.set.value') };
      }
      if (this._addPending(path, pendingOp, seq, true)) written.push(path);
    }
    return written;
  }

  /// The action `intent` took effect (or was superseded by a newer one) and
  /// none of its messages answered for these paths: the user's value stays.
  settleLocalEdits(intent) {
    this._assertAlive();
    for (const entry of this._pendingOf(intent)) this._dropPending(entry);
  }

  /// The action `intent` failed: drop exactly its edits (a newer edit of the
  /// same path belongs to another intent and stays) and show the server value.
  rejectLocalEdits(intent) {
    this._assertAlive();
    for (const entry of this._pendingOf(intent)) {
      this._dropPending(entry);
      this._restoreServerValue(entry.path, entry.server);
    }
  }

  /// The server's own value at `path`: the merged root with every pending
  /// user edit at or under `path` replaced by the server value it stands in
  /// for. Returns a copy (undefined = absent).
  serverValue(path) {
    this._assertAlive();
    assertPath(path, 'StateStore.serverValue');
    for (const entry of this._pending.values()) {
      if (isPrefixOf(entry.path, path)) {
        return cloneStateValue(readAtPath(entry.server, path.slice(entry.path.length)));
      }
    }
    const holder = Object.create(null);
    holder.v = cloneStateValue(readAtPath(this._root, path));
    if (holder.v === undefined) return undefined;
    for (const entry of this._pending.values()) {
      if (!isPrefixOf(path, entry.path)) continue;
      const inHolder = [{ kind: 'key', value: 'v' }, ...entry.path.slice(path.length)];
      if (entry.server === undefined) deleteAtPath(holder, inHolder);
      else writeExisting(holder, inHolder, cloneStateValue(entry.server));
    }
    return holder.v;
  }

  /// Listener dla PatchRejected - addon dispatcher emituje to do backendu.
  onPatchRejected(callback) {
    this._assertAlive();
    if (typeof callback !== 'function') {
      throw new TypeError('StateStore.onPatchRejected: callback must be function');
    }
    this._patchRejectedListeners.add(callback);
    return () => this._patchRejectedListeners.delete(callback);
  }

  /// Aplikuje `StateSnapshot` z §6.4. Obsługuje chunkowanie przez `truncated`:
  /// pierwszy chunk inicjuje bufor, kolejne dokładają entries, ostatni
  /// (truncated=false) atomowo zamienia root i revision. Mid-stream zmiana
  /// `revision` ⇒ porzucamy zarówno bufor jak i bieżący chunk (zgodnie z
  /// §6.4: snapshot musi być spójny per-revision; czekamy aż sender zacznie
  /// od nowa pełną sekwencję dla nowej rewizji). `basis` is the intent the
  /// snapshot is based on (see `_reconcilePending`). `__ui` is not part of
  /// the snapshot and keeps its values.
  applySnapshot({ entries, state_revision, truncated, panel_epoch, basis }) {
    this._assertAlive();
    this._journal();
    if (!this._checkEpoch(panel_epoch, 'applySnapshot')) return false;
    if (!Array.isArray(entries)) {
      throw new TypeError('applySnapshot: entries must be array');
    }
    const rev = this._toRev(state_revision, 'applySnapshot.state_revision');
    if (this._snapshotBuffer != null && this._snapshotBuffer.revision !== rev) {
      // Sender bumped revision mid-stream - dropujemy bufor I bieżący chunk;
      // czekamy na świeży snapshot dla nowej rewizji.
      // eslint-disable-next-line no-console
      console.warn(
        '[state-store] applySnapshot: mid-stream revision change',
        { old: this._snapshotBuffer.revision, new: rev }
      );
      this._snapshotBuffer = null;
      return false;
    }
    if (this._snapshotBuffer == null) {
      this._snapshotBuffer = { revision: rev, entries: [] };
    }
    for (const ent of withoutClientRoots(entries, 'applySnapshot')) {
      assertPath(ent.path, 'applySnapshot.entry.path');
      this._snapshotBuffer.entries.push(ent);
      if (this._snapshotBuffer.entries.length > MAX_SNAPSHOT_ENTRIES) {
        // eslint-disable-next-line no-console
        console.warn(
          '[state-store] applySnapshot: MAX_SNAPSHOT_ENTRIES exceeded - dropping buffer'
        );
        this._snapshotBuffer = null;
        return false;
      }
    }
    if (truncated) return true;

    // Commit: build fresh root from buffered entries, swap atomically.
    const newRoot = stateMap();
    try {
      for (const ent of this._snapshotBuffer.entries) {
        const safeValue = normalizeStateValue(ent.value, 'applySnapshot.entry.value');
        writeAtPath(newRoot, ent.path, safeValue, /*createIntermediates=*/ true);
      }
    } catch (err) {
      // Malformed snapshot - keep current root, abort.
      // eslint-disable-next-line no-console
      console.warn('[state-store] applySnapshot: failed to build root:', err.message);
      this._snapshotBuffer = null;
      return false;
    }
    const oldRoot = this._root;
    this._root = newRoot;
    this._revision = rev;
    this._snapshotBuffer = null;
    // Compare the server lengths. A pending removal has already shortened
    // the displayed list and must not remove its successor on a resync.
    this._reconcilePending(
      () => true,
      (container) => {
        const pending = this._pending.get(pathKey(container));
        const before = pending?.op.kind === 'remove_array' ? pending.server : readAtPath(oldRoot, container);
        return arrayLength(before) !== arrayLength(readAtPath(newRoot, container));
      },
      this._toBasis(basis)
    );
    // Po snapshotcie powiadamiamy wszystkich subskrybentów (cała ścieżka
    // mogła się zmienić) - dispatchujemy single root-level notify.
    this._notifyRoot();
    return true;
  }

  /// Aplikuje `StatePatch` z §6.4 atomowo. Albo wszystkie operacje przejdą
  /// i revision skacze do `newRevision`, albo żadna i emitowany jest
  /// `PatchRejected` (0x0123) zgodny ze spec'em. `msgId` to identyfikator
  /// wire'owy odrzucanego StatePatch - caller go zna z dispatcher'a.
  /// Stale `panelEpoch` jest dropowane bez emisji PatchRejected (spec nie
  /// przewiduje EpochMismatch jako powodu - kontroluje to dispatcher).
  /// `basis` is the intent the patch is based on (see `_reconcilePending`).
  applyPatch({ base_revision, new_revision, ops, panel_epoch, msg_id, basis }) {
    this._assertAlive();
    this._journal();
    if (!this._checkEpoch(panel_epoch, 'applyPatch')) return false;
    if (!Array.isArray(ops)) {
      throw new TypeError('applyPatch: ops must be array');
    }
    const base = this._toRev(base_revision, 'applyPatch.base_revision');
    const next = this._toRev(new_revision, 'applyPatch.new_revision');
    const rejected_msg_id = msg_id == null ? 0n : this._toRev(msg_id, 'applyPatch.msg_id');
    if (base !== this._revision) {
      this._emitRejected({
        rejected_msg_id,
        reason: PATCH_REJECT_REASON.RevisionMismatch,
        current_revision: this._revision,
      });
      return false;
    }
    const changedPaths = [];
    let writes;
    try {
      writes = withoutClientRoots(ops, 'applyPatch');
      // A failing op undoes every write before it (journal), including the
      // server values put back under pending edits.
      journaled(() => {
        // Ops apply to the server's state (an increment must not count from the
        // user's unconfirmed value), so pending edits step aside first.
        this._showServerValues();
        for (const op of writes) {
          assertPath(op.path, 'applyPatch.op.path');
          applyOpInPlace(this._root, op);
          changedPaths.push(op.op.kind === 'delete' ? deletionScope(op.path) : op.path);
        }
      });
    } catch (err) {
      const reason =
        err && err.__patchRejectReason
          ? err.__patchRejectReason
          : PATCH_REJECT_REASON.TypeMismatch;
      this._emitRejected({
        rejected_msg_id,
        reason,
        // §6.4 PatchRejected.current_revision: Option<u64>. Dispatcher
        // (CBOR encoder) musi emitować CBOR `null`, nie absent - explicite
        // ustawiamy null żeby JS-encoder nie pominął klucza.
        current_revision: null,
      });
      return false;
    }
    this._revision = next;
    // A reply merging one key may settle optimistic edits of other keys
    // under the same map. Include them before reconciliation removes them.
    const patch = { writes: this._pending.size ? [...writes, ...this._pending.values()] : writes };
    this._reconcileAfterWrites(changedPaths, this._toBasis(basis));
    for (const p of changedPaths) this._notifyOverlap(p, patch);
    return true;
  }

  /// Whether a run of state messages - an atomic Batch's members, in order -
  /// would all apply, without changing anything. Steps are
  /// `{ kind: 'reset', new_revision }`, `{ kind: 'snapshot', entries,
  /// state_revision, truncated }`, `{ kind: 'patch', base_revision,
  /// new_revision, ops }` and `{ kind: 'overlay', entries }` (a SlotContent's
  /// `state_overlay`, outside the revision chain). The revision chain is
  /// followed across the steps; writes before any reset / snapshot are tried
  /// on the live state inside a journal that is always undone, later ones on
  /// the state that reset or snapshot builds. Every path is checked exactly as
  /// the real apply checks it. Epochs are the caller's check.
  canApplyAll(steps) {
    this._assertAlive();
    let revision = this._revision;
    let buffered = this._snapshotBuffer;
    let scratch = null;
    // Writes to try on the live state, in order: fn(root).
    const live = [];
    const write = (fn) => {
      if (scratch) fn(scratch);
      else live.push(fn);
    };
    try {
      for (const step of steps) {
        if (step.kind === 'reset') {
          revision = this._toRev(step.new_revision, 'canApplyAll.new_revision');
          scratch = stateMap();
          buffered = null;
        } else if (step.kind === 'snapshot') {
          const rev = this._toRev(step.state_revision, 'canApplyAll.state_revision');
          if (buffered != null && buffered.revision !== rev) return false;
          const chunk = serverEntries(step.entries);
          for (const ent of chunk) assertPath(ent.path, 'canApplyAll.entry.path');
          const entries = [...(buffered ? buffered.entries : []), ...chunk];
          if (entries.length > MAX_SNAPSHOT_ENTRIES) return false;
          if (step.truncated) {
            buffered = { revision: rev, entries };
            continue;
          }
          scratch = stateMap();
          for (const ent of entries) {
            writeAtPath(scratch, ent.path, normalizeStateValue(ent.value, 'canApplyAll.entry.value'), true);
          }
          revision = rev;
          buffered = null;
        } else if (step.kind === 'patch') {
          if (this._toRev(step.base_revision, 'canApplyAll.base_revision') !== revision) return false;
          for (const op of serverEntries(step.ops)) {
            write((root) => {
              assertPath(op.path, 'canApplyAll.op.path');
              applyOpInPlace(root, op);
            });
          }
          revision = this._toRev(step.new_revision, 'canApplyAll.new_revision');
        } else if (step.kind === 'overlay') {
          if (!Array.isArray(step.entries)) return false;
          for (const ent of serverEntries(step.entries)) {
            write((root) => {
              assertPath(ent.path, 'canApplyAll.overlay.path');
              writeAtPath(root, ent.path, normalizeStateValue(ent.value, 'canApplyAll.overlay.value'), true);
            });
          }
        } else {
          return false;
        }
      }
      if (live.length > 0) {
        try {
          journaled(() => {
            this._showServerValues();
            for (const fn of live) fn(this._root);
            throw DRY_RUN;
          });
        } catch (err) {
          if (err !== DRY_RUN) return false;
        }
      }
    } catch {
      return false;
    }
    return true;
  }

  /// `StateReset` z §6.4 (0x0122) - czyści cały stan, ustawia revision na
  /// `new_revision`. Wymagane pole zgodnie ze spec - brak go to bug w
  /// dispatcher'ze, nie tryb domyślny. `__ui` is not part of it.
  applyReset({ panel_epoch, new_revision } = {}) {
    this._assertAlive();
    this._journal();
    if (!this._checkEpoch(panel_epoch, 'applyReset')) return false;
    if (new_revision == null) {
      throw new TypeError('applyReset: new_revision is required (§6.4)');
    }
    const next = this._toRev(new_revision, 'applyReset.new_revision');
    this._root = stateMap();
    this._revision = next;
    this._snapshotBuffer = null;
    // A reset starts the panel state over: edits made against the old state
    // have nothing left to stand on.
    for (const entry of [...this._pending.values()]) this._dropPending(entry);
    this._notifyRoot();
    return true;
  }

  /// Atomowy overlay (np. z `SlotContent.state_overlay`) - bez zmiany
  /// revision i bez weryfikacji baseRevision. Stosowane razem z
  /// SlotContent w jednym wire frame. `basis` is the intent the overlay is
  /// based on; absent for writes that do not come from the server.
  applyOverlay(entries, basis) {
    this._assertAlive();
    this._journal();
    if (!Array.isArray(entries)) {
      throw new TypeError('applyOverlay: entries must be array');
    }
    const changed = [];
    journaled(() => {
      this._showServerValues();
      for (const ent of withoutClientRoots(entries, 'applyOverlay')) {
        assertPath(ent.path, 'applyOverlay.entry.path');
        const safeValue = normalizeStateValue(ent.value, 'applyOverlay.entry.value');
        writeAtPath(this._root, ent.path, safeValue, true);
        changed.push(ent.path);
      }
    });
    this._reconcileAfterWrites(changed, this._toBasis(basis));
    for (const p of changed) this._notifyOverlap(p);
    return true;
  }

  destroy() {
    this._destroyed = true;
    this._unsubUi();
    this._pending.clear();
    this._subscribers.clear();
    this._patchRejectedListeners.clear();
    this._root = stateMap();
    this._snapshotBuffer = null;
  }

  // ---- internals ----

  // Inside an atomic Batch commit the server state is saved once, before the
  // commit's first write, so a failed commit puts it back.
  _journal() {
    journalCommit(this, () => {
      const root = cloneStateValue(this._root);
      const revision = this._revision;
      const buffer = this._snapshotBuffer;
      const pending = new Map([...this._pending].map(([k, e]) => [k, { ...e }]));
      return () => {
        if (this._destroyed) return;
        this._root = root;
        this._revision = revision;
        this._snapshotBuffer = buffer;
        this._pending = pending;
        this._notifyRoot();
      };
    });
  }

  _assertAlive() {
    if (this._destroyed) {
      throw new Error('StateStore: instance was destroyed');
    }
  }

  _toRev(v, ctx) {
    if (typeof v === 'bigint') {
      if (v < 0n) {
        throw new TypeError(`${ctx} must be non-negative bigint`);
      }
      return v;
    }
    // u64 z wire'u idealnie przychodzi jako BigInt; dla wygody testów /
    // małych wartości akceptujemy safe-integer Number, ale unsafe Number
    // odrzucamy (cicha utrata precyzji przy konwersji).
    if (typeof v === 'number' && Number.isSafeInteger(v) && v >= 0) {
      return BigInt(v);
    }
    throw new TypeError(
      `${ctx} must be non-negative BigInt or safe-integer Number`
    );
  }

  _checkEpoch(epoch, ctx) {
    if (epoch == null) return true;
    let e;
    if (typeof epoch === 'bigint') {
      e = epoch;
    } else if (typeof epoch === 'number' && Number.isSafeInteger(epoch)) {
      e = BigInt(epoch);
    } else {
      throw new TypeError(
        `${ctx}: panel_epoch must be BigInt or safe-integer Number`
      );
    }
    if (e !== this.panel_epoch) {
      // Stale message for an old panel epoch - silently drop. Spec §6.4 nie
      // przewiduje EpochMismatch jako reason w PatchRejected; filtrowanie
      // po epoch należy do dispatcher'a, store jest tu defensywny.
      // eslint-disable-next-line no-console
      console.debug(
        `[state-store] ${ctx}: stale panel_epoch (${e} vs current ${this.panel_epoch}), dropping`
      );
      return false;
    }
    return true;
  }

  _toBasis(basis) {
    return basis == null ? null : this._toRev(basis, 'basis');
  }

  _pendingOf(intent) {
    const seq = this._toRev(intent, 'intent');
    return [...this._pending.values()].filter((e) => e.intent === seq);
  }

  _dropPending(entry) {
    this._pending.delete(pathKey(entry.path));
  }

  /// Registers `op` at `path` as the edit of `intent` and writes it. A newer
  /// edit of the same path replaces the older one (keeping the server value
  /// it stood in for); a merge over an older edit folds into a set of the
  /// merged value, since only one op per path is remembered.
  _addPending(path, op, intent, create) {
    if (path.length === 0) return false;
    const key = pathKey(path);
    const prev = this._pending.get(key);
    // A speculative shift and another edit based on the old indices
    // cannot safely coexist. Leave the conflicting op to the server.
    for (const pending of this._pending.values()) {
      if (op.kind !== 'remove_array' && pending.op.kind !== 'remove_array') continue;
      if (pending === prev && pending.intent === intent && op.kind === 'remove_array'
        && pending.op.kind === 'remove_array') continue;
      if (isPrefixOf(path, pending.path) || isPrefixOf(pending.path, path)) return false;
    }
    // The merged root holds the user's values of other pending edits (an
    // ancestor's or a descendant's): the server value comes from them.
    const server = prev ? prev.server : this.serverValue(path);
    const effective = prev && op.kind === 'merge_map'
      ? { kind: 'set', value: pendingValue({ op, server: pendingValue(prev) }) }
      : op;
    const entry = { path, op: effective, intent, server, create };
    if (!this._writePending(entry)) return false;
    this._pending.set(key, entry);
    this._notifyOverlap(path, { writes: [entry] });
    return true;
  }

  /// Writes the user's value of `entry` over the root. False when the state
  /// has no room for it (missing parent of a bound edit, index past the end).
  _writePending(entry) {
    const value = pendingValue(entry);
    if (value === undefined) {
      deleteAtPath(this._root, entry.path);
      return true;
    }
    if (!entry.create) return writeExisting(this._root, entry.path, value);
    const last = entry.path[entry.path.length - 1];
    if (last.kind === 'index') return writeExisting(this._root, entry.path, value);
    try {
      writeAtPath(this._root, entry.path, value, true);
      return true;
    } catch {
      return false;
    }
  }

  /// Puts the server's own values back under every pending edit, so a server
  /// write lands on (and is read back from) pure server state.
  _showServerValues() {
    for (const entry of this._pending.values()) {
      if (entry.server === undefined) deleteAtPath(this._root, entry.path);
      else writeExisting(this._root, entry.path, cloneStateValue(entry.server));
    }
  }

  /// After a patch / overlay: edits under a written path learn the server's
  /// new value; an edit inside an array the write touched (the array itself
  /// or an ancestor) is dropped - the index may now name another row.
  _reconcileAfterWrites(changedPaths, basis) {
    const touches = (path) => changedPaths.some((c) => isPrefixOf(c, path) || isPrefixOf(path, c));
    this._reconcilePending(
      (entry) => touches(entry.path),
      (container) => changedPaths.some((c) => isPrefixOf(c, container)),
      basis
    );
  }

  /// Runs on pure server state, before subscribers are notified. For each
  /// edit: drop it when its rows moved (`arrayChanged(containerPath)`) or its
  /// parent is gone. When `covers(entry)`, a server value based on the edit's
  /// own intent or a later one is the answer to it and settles it at once
  /// (even when it differs: clamped, normalised, or another row's value after
  /// navigation); an older or unstamped one only becomes the edit's server
  /// copy. Surviving edits are written back over the server value - the op
  /// applied to the new server value, so a merge keeps the server's other keys.
  _reconcilePending(covers, arrayChanged, basis) {
    for (const entry of [...this._pending.values()]) {
      const { path } = entry;
      let moved = entry.op.kind === 'remove_array' && arrayChanged(path);
      for (let i = 0; i < path.length; i++) {
        if (path[i].kind === 'index' && arrayChanged(path.slice(0, i))) {
          moved = true;
          break;
        }
      }
      if (moved) {
        this._dropPending(entry);
        continue;
      }
      if (covers(entry)) {
        if (basis != null && basis >= entry.intent) {
          this._dropPending(entry);
          continue;
        }
        const serverValue = readAtPath(this._root, path);
        if (serverValue === undefined && entry.server !== undefined) {
          // The server removed the value: nothing for the edit to stand in for.
          this._dropPending(entry);
          continue;
        }
        entry.server = cloneStateValue(serverValue);
      }
      if (!this._writePending(entry)) this._dropPending(entry);
    }
  }

  _restoreServerValue(path, value) {
    if (stateValuesEqual(readAtPath(this._root, path), value)) return;
    if (value === undefined) deleteAtPath(this._root, path);
    else if (!writeExisting(this._root, path, cloneStateValue(value))) return;
    this._notifyOverlap(path);
  }

  _notifyOverlap(changedPath, patch) {
    for (const entry of this._subscribers.overlapping(changedPath)) {
      for (const cb of [...entry.callbacks]) {
        if (patch && cb[CHILD_KEYS]) {
          const notified = patch.notified ??= new Set();
          if (notified.has(cb)) continue;
          notified.add(cb);
          this._call(entry, cb, changedPath, changedChildKeys(entry.path, patch.writes));
        } else {
          this._call(entry, cb, changedPath);
        }
      }
    }
  }

  // Every server-owned path may have changed; `__ui` subscribers are skipped
  // because their values did not.
  _notifyRoot() {
    for (const entry of [...this._subscribers.values()]) {
      if (isUiPath(entry.path)) continue;
      for (const cb of [...entry.callbacks]) this._call(entry, cb, []);
    }
  }

  // A subscriber acts on the page (DOM, devices, collab requests): inside a
  // commit it runs as the commit's effect, at the position of the member
  // that changed the value, and reads the committed state; a rolled-back
  // change reaches no subscriber. One unsubscribed meanwhile is skipped.
  // A planned subscriber (`plannedSubscriber`) runs at once instead: it
  // builds what the change shows (a Tabs template) where the member stands,
  // so later members of the same Batch find its slots; its own DOM writes
  // wait for the commit and an error of it fails the commit.
  _call(entry, cb, path, changedKeys) {
    const run = () => {
      if (entry.callbacks.has(cb)) cb(changedKeys ? { path, store: this, changedKeys } : { path, store: this });
    };
    if (inCommit() && isPlanned(cb)) {
      run();
      return;
    }
    if (inTransaction()) {
      defer(run);
      return;
    }
    try {
      run();
    } catch (e) {
      // eslint-disable-next-line no-console
      console.error('[state-store] subscriber callback threw:', e);
    }
  }

  _emitRejected(payload) {
    // Wire shape per spec `PatchRejected` (0x0123): snake_case keys
    // (addon_id, panel_id, panel_epoch, rejected_msg_id, reason,
    // current_revision). Dispatcher forwarduje payload bezpośrednio
    // do CBOR-encode bez tłumaczenia, więc trzymamy się dokładnie tych
    // nazw i kolejności pól z wire'u.
    const evt = Object.freeze({
      addon_id: this.addon_id,
      panel_id: this.panel_id,
      panel_epoch: this.panel_epoch,
      ...payload,
    });
    for (const cb of this._patchRejectedListeners) {
      try {
        cb(evt);
      } catch (e) {
        // eslint-disable-next-line no-console
        console.error('[state-store] patch_rejected listener threw:', e);
      }
    }
  }
}

// =============================================================================
// PatchOp dispatcher - mutuje in-place, rzuca Error z `__patchRejectReason`
// przy konfliktach typu / index out of bounds / nieznanej operacji.
// =============================================================================

function applyOpInPlace(root, opEntry) {
  const { path, op } = opEntry;
  if (!op || typeof op !== 'object') {
    throw rejectError(PATCH_REJECT_REASON.StructuralLimit, 'PatchOp missing op');
  }
  // Wire shape: `PatchOpKind` ma pole `kind` (§6.4 patch.rs). Trzymamy się
  // tej nazwy bez tłumaczenia, żeby dispatcher mógł podać op surowy z
  // CBOR-decode.
  const { kind } = op;
  if (!PATCH_OP_KINDS.includes(kind)) {
    throw rejectError(
      PATCH_REJECT_REASON.StructuralLimit,
      `unknown PatchOp.kind: ${kind}`
    );
  }
  switch (kind) {
    case 'set': {
      const safe = normalizeStateValue(op.value, 'set.value');
      writeAtPath(root, path, safe, true);
      return;
    }
    case 'delete':
      deleteAtPath(root, path);
      return;
    case 'append_array': {
      const arr = readForArrayMutation(root, path);
      assertArrayCanGrow(arr, 1);
      const safe = normalizeStateValue(op.value, 'append_array.value');
      arrPush(arr, safe);
      return;
    }
    case 'prepend_array': {
      const arr = readForArrayMutation(root, path);
      assertArrayCanGrow(arr, 1);
      const safe = normalizeStateValue(op.value, 'prepend_array.value');
      arrUnshift(arr, safe);
      return;
    }
    case 'insert_array': {
      const arr = readForArrayMutation(root, path);
      const idx = typeof op.index === 'bigint' && op.index >= 0n && op.index <= 0xFFFFFFFFn
        ? Number(op.index)
        : op.index;
      if (!Number.isInteger(idx) || idx < 0 || idx > arr.length) {
        throw rejectError(
          PATCH_REJECT_REASON.ArrayBounds,
          `insert_array index ${idx} out of bounds (len=${arr.length})`
        );
      }
      assertArrayCanGrow(arr, 1);
      const safe = normalizeStateValue(op.value, 'insert_array.value');
      arrInsert(arr, idx, safe);
      return;
    }
    case 'remove_array': {
      const arr = readForArrayMutation(root, path);
      const idx = typeof op.index === 'bigint' && op.index >= 0n && op.index <= 0xFFFFFFFFn
        ? Number(op.index)
        : op.index;
      if (!Number.isInteger(idx) || idx < 0 || idx >= arr.length) {
        throw rejectError(
          PATCH_REJECT_REASON.ArrayBounds,
          `remove_array index ${idx} out of bounds (len=${arr.length})`
        );
      }
      arrRemove(arr, idx);
      return;
    }
    case 'merge_map': {
      const target = readForMapMutation(root, path);
      const overlay = op.value;
      if (!isStateMap(overlay)) {
        throw rejectError(PATCH_REJECT_REASON.TypeMismatch, 'merge_map.value must be map');
      }
      for (const k of Object.keys(overlay)) {
        if (FORBIDDEN_MAP_KEYS.has(k)) {
          throw rejectError(
            PATCH_REJECT_REASON.TypeMismatch,
            `merge_map: forbidden key '${k}'`
          );
        }
        mapSet(target, k, normalizeStateValue(overlay[k], 'merge_map.value'));
      }
      return;
    }
    case 'increment': {
      const current = readAtPath(root, path);
      const delta = op.delta;
      // i64 z wire'u powinno być BigInt; Number akceptujemy tylko jeśli
      // jest safe-integer, żeby nie wpuścić cichej utraty precyzji.
      if (
        typeof delta !== 'bigint' &&
        !(typeof delta === 'number' && Number.isSafeInteger(delta))
      ) {
        throw rejectError(
          PATCH_REJECT_REASON.TypeMismatch,
          'increment.delta must be BigInt or safe-integer Number'
        );
      }
      const next = incrementValue(current, delta);
      writeAtPath(root, path, next, true);
      return;
    }
  }
}

// =============================================================================
// Journaled mutation. Every write to a state tree goes through these helpers;
// while `journal` is an array each one records how to undo itself, so a failed
// patch is rolled back by replaying the records in reverse.
// =============================================================================

let journal = null;

function mapSet(obj, key, value) {
  if (journal) journal.push({ t: 0, o: obj, k: key, had: Object.prototype.hasOwnProperty.call(obj, key), v: obj[key] });
  obj[key] = value;
}

function mapDelete(obj, key) {
  if (!Object.prototype.hasOwnProperty.call(obj, key)) return;
  if (journal) journal.push({ t: 0, o: obj, k: key, had: true, v: obj[key] });
  delete obj[key];
}

function arrSet(arr, idx, value) {
  if (journal) journal.push({ t: 1, o: arr, k: idx, v: arr[idx] });
  arr[idx] = value;
}

function arrPush(arr, value) {
  if (journal) journal.push({ t: 2, o: arr });
  arr.push(value);
}

function arrUnshift(arr, value) {
  if (journal) journal.push({ t: 3, o: arr });
  arr.unshift(value);
}

function arrInsert(arr, idx, value) {
  if (journal) journal.push({ t: 4, o: arr, k: idx });
  arr.splice(idx, 0, value);
}

function arrRemove(arr, idx) {
  if (journal) journal.push({ t: 5, o: arr, k: idx, v: arr[idx] });
  arr.splice(idx, 1);
}

function undoJournal(records) {
  for (let i = records.length - 1; i >= 0; i--) {
    const r = records[i];
    switch (r.t) {
      case 0:
        if (r.had) r.o[r.k] = r.v;
        else delete r.o[r.k];
        break;
      case 1: r.o[r.k] = r.v; break;
      case 2: r.o.pop(); break;
      case 3: r.o.shift(); break;
      case 4: r.o.splice(r.k, 1); break;
      case 5: r.o.splice(r.k, 0, r.v); break;
      default: break;
    }
  }
}

/// Runs `fn` with every state write journaled; on a throw the writes are
/// undone and the error rethrown.
function journaled(fn) {
  const outer = journal;
  const records = [];
  journal = records;
  try {
    return fn();
  } catch (err) {
    undoJournal(records);
    throw err;
  } finally {
    journal = outer;
  }
}

function assertArrayCanGrow(arr, by) {
  if (arr.length + by > MAX_ARRAY_LEN) {
    throw rejectError(
      PATCH_REJECT_REASON.StructuralLimit,
      `array would exceed MAX_ARRAY_LEN (${MAX_ARRAY_LEN})`
    );
  }
}

function rejectError(reason, message) {
  const e = new Error(message);
  e.__patchRejectReason = reason;
  return e;
}

function incrementValue(current, delta) {
  if (current === undefined || current === null) {
    // Brak wartości pod ścieżką: traktujemy jak 0.
    return delta;
  }
  const currentIsBig = typeof current === 'bigint';
  const currentIsSafeInt =
    typeof current === 'number' && Number.isSafeInteger(current);
  if (!currentIsBig && !currentIsSafeInt) {
    // Explicite odrzucamy stringi, booleany, floaty oraz unsafe Number-y
    // - żaden inny typ nie ma sensu liczbowego dla increment.
    throw rejectError(
      PATCH_REJECT_REASON.TypeMismatch,
      `increment expects BigInt or safe-integer Number at path, got ${describeType(current)}`
    );
  }
  if (currentIsBig || typeof delta === 'bigint') {
    const a = currentIsBig ? current : BigInt(current);
    const b = typeof delta === 'bigint' ? delta : BigInt(delta);
    return a + b;
  }
  // Oba operandy są Number. Promotujemy do BigInt, jeśli wynik wypadłby
  // poza safe-integer range - żeby nie tracić cichą precyzję. i64 z wire'u
  // może być spoza Number.MAX_SAFE_INTEGER.
  const sum = current + delta;
  if (!Number.isSafeInteger(sum)) {
    return BigInt(current) + BigInt(delta);
  }
  return sum;
}

function arrayLength(v) {
  return Array.isArray(v) ? v.length : -1;
}

/// Writes `value` at `path` only when the slot already has a home: the parent
/// container exists with the right kind and an index names an existing
/// element. Never creates intermediates or appends - a user edit must not
/// invent rows or map entries the server does not have. Returns success.
function writeExisting(root, path, value) {
  if (path.length === 0) return false;
  const parent = path.length === 1 ? root : readAtPath(root, path.slice(0, -1));
  const last = path[path.length - 1];
  if (last.kind === 'key') {
    if (!isStateMap(parent)) return false;
  } else if (!Array.isArray(parent) || last.value >= parent.length) {
    return false;
  }
  writeAtPath(root, path, value, /*createIntermediates=*/ false);
  return true;
}

/// Structural equality of two state values. BigInt and integral Number compare
/// by value: the wire decodes i64 as BigInt while controls emit Numbers.
function stateValuesEqual(a, b) {
  if (a === b) return true;
  if (typeof a === 'bigint' && typeof b === 'number') return Number.isInteger(b) && a === BigInt(b);
  if (typeof a === 'number' && typeof b === 'bigint') return Number.isInteger(a) && BigInt(a) === b;
  if (a == null || b == null || typeof a !== 'object' || typeof b !== 'object') return false;
  if (a instanceof Uint8Array || b instanceof Uint8Array) {
    if (!(a instanceof Uint8Array && b instanceof Uint8Array) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  if (Array.isArray(a)) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (!stateValuesEqual(a[i], b[i])) return false;
    return true;
  }
  const ka = Object.keys(a);
  if (ka.length !== Object.keys(b).length) return false;
  for (const k of ka) {
    if (!Object.prototype.hasOwnProperty.call(b, k) || !stateValuesEqual(a[k], b[k])) return false;
  }
  return true;
}

function readAtPath(root, path) {
  let node = root;
  for (const seg of path) {
    if (node == null) return undefined;
    if (seg.kind === 'key') {
      if (!isStateMap(node)) return undefined;
      node = node[seg.value];
    } else {
      if (!Array.isArray(node)) return undefined;
      node = node[seg.value];
    }
  }
  return node;
}

function readForArrayMutation(root, path) {
  const v = readAtPath(root, path);
  if (!Array.isArray(v)) {
    throw rejectError(
      PATCH_REJECT_REASON.TypeMismatch,
      `array op requires array at path, got ${describeType(v)}`
    );
  }
  return v;
}

function readForMapMutation(root, path) {
  const v = readAtPath(root, path);
  if (v == null || typeof v !== 'object' || Array.isArray(v)) {
    throw rejectError(
      PATCH_REJECT_REASON.TypeMismatch,
      `map op requires map at path, got ${describeType(v)}`
    );
  }
  return v;
}

function describeType(v) {
  if (v === null) return 'null';
  if (Array.isArray(v)) return 'array';
  if (v === undefined) return 'undefined';
  return typeof v;
}

/// Pisze wartość w `root` pod `path`. Jeśli `createIntermediates`, brakujące
/// kontenery są tworzone na podstawie kindu KOLEJNEGO segmentu (Key → obj,
/// Index → array). Rzuca TypeMismatch jeśli istniejący kontener ma inny typ
/// niż wymaga segment.
function writeAtPath(root, path, value, createIntermediates) {
  if (path.length === 0) {
    throw rejectError(PATCH_REJECT_REASON.TypeMismatch, 'cannot write at empty path');
  }
  let node = root;
  for (let i = 0; i < path.length - 1; i++) {
    const seg = path[i];
    const nextSeg = path[i + 1];
    if (seg.kind === 'key') {
      if (!isStateMap(node)) {
        throw rejectError(
          PATCH_REJECT_REASON.TypeMismatch,
          `path segment ${i}: expected map, got ${describeType(node)}`
        );
      }
      if (!(seg.value in node) || node[seg.value] == null) {
        if (!createIntermediates) {
          throw rejectError(
            PATCH_REJECT_REASON.TypeMismatch,
            'missing intermediate node'
          );
        }
        mapSet(node, seg.value, nextSeg.kind === 'index' ? [] : stateMap());
      }
      node = node[seg.value];
    } else {
      if (!Array.isArray(node)) {
        throw rejectError(
          PATCH_REJECT_REASON.TypeMismatch,
          `path segment ${i}: expected array, got ${describeType(node)}`
        );
      }
      if (seg.value > node.length) {
        // Padding wymagałby wpisania nulli powyżej top - wymagamy ścisłej
        // sekwencji indeksów (write-through dopuszczone wyłącznie na
        // pozycję ≤ length, by uniknąć DoS przez gigantyczny u32 index).
        throw rejectError(
          PATCH_REJECT_REASON.ArrayBounds,
          `path segment ${i}: index ${seg.value} > length ${node.length}`
        );
      }
      if (seg.value === node.length || node[seg.value] == null) {
        if (!createIntermediates) {
          throw rejectError(
            PATCH_REJECT_REASON.ArrayBounds,
            `path segment ${i}: index ${seg.value} not present`
          );
        }
        assertArrayCanGrow(node, seg.value === node.length ? 1 : 0);
        if (seg.value === node.length) arrPush(node, null);
        arrSet(node, seg.value, nextSeg.kind === 'index' ? [] : stateMap());
      }
      node = node[seg.value];
    }
  }
  const last = path[path.length - 1];
  if (last.kind === 'key') {
    if (!isStateMap(node)) {
      throw rejectError(
        PATCH_REJECT_REASON.TypeMismatch,
        `final segment: expected map, got ${describeType(node)}`
      );
    }
    mapSet(node, last.value, value);
  } else {
    if (!Array.isArray(node)) {
      throw rejectError(
        PATCH_REJECT_REASON.TypeMismatch,
        `final segment: expected array, got ${describeType(node)}`
      );
    }
    if (last.value > node.length) {
      throw rejectError(
        PATCH_REJECT_REASON.ArrayBounds,
        `final segment: index ${last.value} > length ${node.length}`
      );
    }
    if (last.value === node.length) {
      assertArrayCanGrow(node, 1);
      arrPush(node, value);
    } else {
      arrSet(node, last.value, value);
    }
  }
}

function deleteAtPath(root, path) {
  if (path.length === 0) {
    throw rejectError(PATCH_REJECT_REASON.TypeMismatch, 'cannot delete at empty path');
  }
  let node = root;
  for (let i = 0; i < path.length - 1; i++) {
    const seg = path[i];
    if (node == null) return; // already absent
    if (seg.kind === 'key') {
      if (!isStateMap(node)) return;
      node = node[seg.value];
    } else {
      if (!Array.isArray(node)) return;
      node = node[seg.value];
    }
  }
  const last = path[path.length - 1];
  if (node == null) return;
  if (last.kind === 'key') {
    if (!isStateMap(node)) return;
    mapDelete(node, last.value);
  } else {
    if (!Array.isArray(node)) return;
    if (last.value < node.length) arrRemove(node, last.value);
  }
}

// =============================================================================
// Eksport pomocniczy - używany przez testy i higher-level renderery.
// =============================================================================

/// Nodes cloned by the store since the module loaded (test probe: a write
/// must clone in proportion to its change, not to the state).
function cloneNodeCount() {
  return clonedNodes;
}

export {
  PATCH_REJECT_REASON,
  PATCH_OP_KINDS,
  MAX_STATE_PATH_SEGMENTS,
  MAX_SNAPSHOT_ENTRIES,
  MAX_ARRAY_LEN,
  LOCAL_WRITABLE_ROOTS,
  pathKey,
  isPrefixOf,
  normalizePatchOp,
  stateValuesEqual,
  cloneStateValue,
  cloneNodeCount,
};
