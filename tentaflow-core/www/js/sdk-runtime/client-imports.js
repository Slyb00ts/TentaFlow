// =============================================================================
// File: sdk-runtime/client-imports.js
// Purpose: The `tentaflow_client` imports of an addon client module (SPEC
// §4.2, §4.4, K11). Every import charges its fuel before doing any work
// (base cost plus one per byte in and out; `collection_query` also per
// element of the searched collection); without fuel it refuses and the
// segment traps after it returns. Nothing an import does reaches the page
// at once: writes, renders, local handlers, server calls, timers and
// watches are collected as the segment's effects and applied together by
// the host when the segment ends (client-host.js), so a trapped segment
// leaves no trace. What the module hands over is checked before it is
// collected: render payloads and `run_local` handlers by the validator
// wasm (fragment validation, the declared-actions mirror, local
// capabilities), state writes against the K11 roots.
// Example:
//   const imports = createImports(instance);
//   await WebAssembly.instantiate(module, imports);
// =============================================================================

import {
  IMPORT_BASE_COST, COLLECTION_QUERY_ELEMENT_COST, CLIENT_IMPORT_MODULE,
  MAX_QUERIES_PER_SEGMENT, MAX_QUERY_ITEMS, MAX_TIMERS, MIN_TIMER_MS, MAX_TIMER_MS,
  MAX_WATCHES, MAX_RANDOM_BYTES, MAX_LOG_BYTES, MAX_LOG_LINES_PER_SECOND, MAX_PENDING_CALLS,
  RETRYABLE_OUTCOMES,
  IMPORT_OK, IMPORT_REFUSED, IMPORT_NOT_FOUND, IMPORT_INVALID, IMPORT_OUTPUT_TOO_SMALL, IMPORT_LIMIT,
} from './client-limits.js';
import { formatI18nText, resolveBindRef } from './bind-resolver.js';

const utf8 = new TextDecoder('utf-8', { fatal: true });
const LOG_METHODS = ['debug', 'info', 'warn', 'error'];

/// Charges `cost` (BigInt) to the running segment. Without enough fuel the
/// counter goes negative, so the module's next instrumented block calls
/// `fuel_exhausted`, and the segment is marked trapped in any case.
export function charge(inst, cost) {
  const seg = inst.segment;
  if (!seg || seg.fuelExhausted) return false;
  const left = inst.exports.__tf_fuel_get() - cost;
  if (left < 0n) {
    seg.fuelExhausted = true;
    inst.exports.__tf_fuel_set(-1n);
    return false;
  }
  inst.exports.__tf_fuel_set(left);
  return true;
}

function u32(v) {
  return v >>> 0;
}

// A copy of `len` bytes at `ptr`, or null when the range is outside memory.
function readBytes(inst, ptr, len) {
  const p = u32(ptr);
  const n = u32(len);
  const buffer = inst.memory.buffer;
  if (p + n > buffer.byteLength) return null;
  return new Uint8Array(buffer, p, n).slice();
}

// Output of a reading import: the bytes and their length at `outLenPtr`,
// or only the length the module must retry with.
function writeOutput(inst, bytes, out, cap, outLenPtr) {
  const buffer = inst.memory.buffer;
  const lenAt = u32(outLenPtr);
  if (lenAt + 4 > buffer.byteLength) return IMPORT_INVALID;
  const view = new DataView(buffer);
  view.setUint32(lenAt, bytes.length, true);
  if (bytes.length > u32(cap)) return IMPORT_OUTPUT_TOO_SMALL;
  const at = u32(out);
  if (at + bytes.length > buffer.byteLength) return IMPORT_INVALID;
  new Uint8Array(buffer, at, bytes.length).set(bytes);
  return IMPORT_OK;
}

// A refusal of something the module handed over: logged, and the segment
// shows one `addon.client_error` toast when it ends.
function refuse(inst, what, e) {
  inst.segment.refused = true;
  console.warn(`[addon-client ${inst.addonId}] ${what} refused:`, String(e?.message ?? e));
  return IMPORT_INVALID;
}

// Imports that issue an id answer the negated code on refusal.
const negated = (code) => -code;

/// The import object of one instance (`inst`: see ClientInstance in
/// client-host.js). Every import runs only inside a segment.
export function createImports(inst) {
  const outside = () => !inst.segment;
  const watch = (kind, inPtr, inLen) => {
    if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(inLen)))) return negated(IMPORT_LIMIT);
    if (inst.watches.size >= MAX_WATCHES) return negated(IMPORT_LIMIT);
    const input = readBytes(inst, inPtr, inLen);
    if (!input) return negated(IMPORT_INVALID);
    let subscribe;
    try {
      if (kind === 'watch_item') {
        const { collection, id, fields } = inst.vm.decodeItemFields(input);
        const source = inst.ctx.collection(collection);
        if (!source) return negated(IMPORT_NOT_FOUND);
        subscribe = (fn) => source.subscribeItem(id, fields, fn);
      } else {
        const path = inst.vm.decodeStatePath(input);
        if (path.length === 0) return negated(IMPORT_INVALID);
        subscribe = (fn) => inst.ctx.store().subscribe(path, fn);
      }
    } catch (e) {
      return negated(refuse(inst, kind, e));
    }
    const watchId = inst.nextWatchId();
    const entry = { watchId, subscribe, unsubscribe: null };
    inst.watches.set(watchId, entry);
    inst.segment.effects.push({ kind: 'watch', entry });
    return watchId;
  };
  const readValue = (kind, inPtr, inLen, out, cap, outLenPtr) => {
    if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(inLen)))) return IMPORT_LIMIT;
    const input = readBytes(inst, inPtr, inLen);
    if (!input) return IMPORT_INVALID;
    let bytes;
    try {
      let value;
      if (kind === 'collection_item') {
        const { collection, id, fields } = inst.vm.decodeItemFields(input);
        const source = inst.ctx.collection(collection);
        if (!source) return IMPORT_NOT_FOUND;
        if (!charge(inst, COLLECTION_QUERY_ELEMENT_COST)) return IMPORT_LIMIT;
        const row = source.item(id);
        value = row == null ? null : Object.fromEntries(
          fields.filter((key) => Object.hasOwn(row, key)).map((key) => [key, row[key]]),
        );
      } else {
        value = inst.ctx.store().read(inst.vm.decodeStatePath(input));
        if (value === undefined) return IMPORT_NOT_FOUND;
      }
      bytes = inst.vm.encodeValue(value);
    } catch (e) {
      return refuse(inst, kind, e);
    }
    if (!charge(inst, BigInt(bytes.length))) return IMPORT_LIMIT;
    return writeOutput(inst, bytes, out, cap, outLenPtr);
  };
  const t = {
    state_read(inPtr, inLen, out, cap, outLenPtr) {
      return readValue('state_read', inPtr, inLen, out, cap, outLenPtr);
    },

    collection_item(inPtr, inLen, out, cap, outLenPtr) {
      return readValue('collection_item', inPtr, inLen, out, cap, outLenPtr);
    },

    state_write(inPtr, inLen) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(inLen)))) return IMPORT_LIMIT;
      const input = readBytes(inst, inPtr, inLen);
      if (!input) return IMPORT_INVALID;
      try {
        inst.vm.checkStateWrite(input);
        inst.segment.effects.push({ kind: 'state_write', ops: inst.codec.decodeUiPatchOps(input) });
      } catch (e) {
        return refuse(inst, 'state_write', e);
      }
      return IMPORT_OK;
    },

    collection_query(inPtr, inLen, out, cap, outLenPtr) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(inLen)))) return IMPORT_LIMIT;
      const seg = inst.segment;
      if (seg.queries >= MAX_QUERIES_PER_SEGMENT) return IMPORT_LIMIT;
      seg.queries += 1;
      const input = readBytes(inst, inPtr, inLen);
      if (!input) return IMPORT_INVALID;
      let query;
      try {
        query = inst.codec.decodeClientCollectionQuery(input);
      } catch (e) {
        return refuse(inst, 'collection_query', e);
      }
      const limit = Number(query.limit);
      if (!Number.isInteger(limit) || limit < 1 || limit > MAX_QUERY_ITEMS) return IMPORT_INVALID;
      const collection = inst.ctx.collection(query.collection);
      if (!collection) return IMPORT_NOT_FOUND;
      // Sorting and filtering walk the whole collection: paid before the work.
      if (!charge(inst, COLLECTION_QUERY_ELEMENT_COST * BigInt(collection.size))) return IMPORT_LIMIT;
      let bytes;
      try {
        // Conditions resolve like a List's: a `CollectionField` value reads
        // the panel's collections through the render store.
        const renderStore = inst.ctx.renderStore();
        const { ids } = collection.query(query.query, (ref) => resolveBindRef(ref, renderStore));
        const items = ids.slice(0, limit).map((id) => collection.item(id));
        bytes = inst.vm.encodeCollectionResult(items, ids.length);
      } catch (e) {
        return refuse(inst, 'collection_query', e);
      }
      if (!charge(inst, BigInt(bytes.length))) return IMPORT_LIMIT;
      return writeOutput(inst, bytes, out, cap, outLenPtr);
    },

    render(inPtr, inLen) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(inLen)))) return IMPORT_LIMIT;
      const input = readBytes(inst, inPtr, inLen);
      if (!input) return IMPORT_INVALID;
      try {
        const what = inst.panel.checkRender(input);
        inst.segment.effects.push({ kind: 'render', what, payload: inst.codec.decodeUiPayload(input) });
      } catch (e) {
        return refuse(inst, 'render', e);
      }
      return IMPORT_OK;
    },

    run_local(inPtr, inLen) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(inLen)))) return IMPORT_LIMIT;
      const input = readBytes(inst, inPtr, inLen);
      if (!input) return IMPORT_INVALID;
      try {
        inst.panel.checkRunLocal(input);
        inst.segment.effects.push({ kind: 'run_local', handler: inst.codec.decodeUiHandler(input) });
      } catch (e) {
        return refuse(inst, 'run_local', e);
      }
      return IMPORT_OK;
    },

    server_call(namePtr, nameLen, argsPtr, argsLen, retryOf) {
      if (outside()) return negated(IMPORT_LIMIT);
      if (!charge(inst, IMPORT_BASE_COST + BigInt(u32(nameLen)) + BigInt(u32(argsLen)))) return negated(IMPORT_LIMIT);
      const nameBytes = readBytes(inst, namePtr, nameLen);
      const args = readBytes(inst, argsPtr, argsLen);
      if (!nameBytes || !args) return negated(IMPORT_INVALID);
      let name;
      try {
        name = utf8.decode(nameBytes);
      } catch {
        return negated(IMPORT_INVALID);
      }
      const fn = inst.serverFns.get(name);
      if (!fn) return negated(IMPORT_NOT_FOUND);
      if (args.length > Number(fn.maxArgBytes)) return negated(IMPORT_LIMIT);
      if (inst.tasks.size >= MAX_PENDING_CALLS) return negated(IMPORT_LIMIT);
      let key = null;
      const retry = u32(retryOf);
      if (retry !== 0) {
        // The same function, the same argument bytes, only after an
        // outcome that left the first attempt unknown or not run (§4.2).
        const prior = inst.finished.get(retry);
        if (!prior || prior.name !== name || !RETRYABLE_OUTCOMES.has(prior.outcome) || !sameBytes(prior.args, args)) {
          return negated(IMPORT_REFUSED);
        }
        key = prior.key;
      } else if (fn.mutates) {
        key = inst.newIdempotencyKey();
      }
      const wakeId = inst.nextWakeId();
      const task = {
        wakeId, name, args, key, fn, state: 'queued', intent: null, timer: null,
        userGesture: inst.segment.userGesture,
      };
      inst.tasks.set(wakeId, task);
      inst.segment.effects.push({ kind: 'server_call', task });
      return wakeId;
    },

    server_call_drop(wakeId) {
      if (!outside()) charge(inst, IMPORT_BASE_COST);
      inst.dropCall(u32(wakeId));
    },

    timer(ms) {
      if (outside() || !charge(inst, IMPORT_BASE_COST)) return negated(IMPORT_LIMIT);
      const delay = ms | 0;
      if (delay < MIN_TIMER_MS || delay > MAX_TIMER_MS) return negated(IMPORT_INVALID);
      if (inst.timers.size >= MAX_TIMERS) return negated(IMPORT_LIMIT);
      const wakeId = inst.nextWakeId();
      const entry = { wakeId, ms: delay, handle: null };
      inst.timers.set(wakeId, entry);
      inst.segment.effects.push({ kind: 'timer', entry });
      return wakeId;
    },

    timer_drop(wakeId) {
      if (!outside()) charge(inst, IMPORT_BASE_COST);
      inst.dropTimer(u32(wakeId));
    },

    now_ms() {
      if (!outside()) charge(inst, IMPORT_BASE_COST);
      return BigInt(Date.now());
    },

    local_date() {
      if (!outside()) charge(inst, IMPORT_BASE_COST);
      const today = new Date();
      return today.getFullYear() * 10000 + (today.getMonth() + 1) * 100 + today.getDate();
    },

    random_bytes(out, len) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(len)))) return IMPORT_LIMIT;
      const n = u32(len);
      if (n > MAX_RANDOM_BYTES) return IMPORT_INVALID;
      const at = u32(out);
      if (at + n > inst.memory.buffer.byteLength) return IMPORT_INVALID;
      globalThis.crypto.getRandomValues(new Uint8Array(inst.memory.buffer, at, n));
      return IMPORT_OK;
    },

    watch(inPtr, inLen) {
      return watch('watch', inPtr, inLen);
    },

    watch_item(inPtr, inLen) {
      return watch('watch_item', inPtr, inLen);
    },

    unwatch(watchId) {
      if (outside() || !charge(inst, IMPORT_BASE_COST)) return IMPORT_LIMIT;
      return inst.unwatch(u32(watchId)) ? IMPORT_OK : IMPORT_NOT_FOUND;
    },

    i18n(keyPtr, keyLen, argsPtr, argsLen, out, cap, outLenPtr) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(keyLen)) + BigInt(u32(argsLen)))) return IMPORT_LIMIT;
      const keyBytes = readBytes(inst, keyPtr, keyLen);
      const argBytes = readBytes(inst, argsPtr, argsLen);
      if (!keyBytes || !argBytes) return IMPORT_INVALID;
      let text;
      try {
        const key = utf8.decode(keyBytes);
        const table = inst.ctx.i18n();
        const template = table && Object.prototype.hasOwnProperty.call(table.texts, key) ? table.texts[key] : null;
        if (typeof template !== 'string') return IMPORT_NOT_FOUND;
        const vars = argBytes.length > 0 ? inst.vm.decodeCborMap(argBytes) : {};
        text = new TextEncoder().encode(formatI18nText(template, vars, table.locale));
      } catch (e) {
        return refuse(inst, 'i18n', e);
      }
      if (!charge(inst, BigInt(text.length))) return IMPORT_LIMIT;
      return writeOutput(inst, text, out, cap, outLenPtr);
    },

    log(level, msgPtr, msgLen) {
      if (outside() || !charge(inst, IMPORT_BASE_COST + BigInt(u32(msgLen)))) return IMPORT_LIMIT;
      const method = LOG_METHODS[level];
      if (!method || u32(msgLen) > MAX_LOG_BYTES) return IMPORT_INVALID;
      const bytes = readBytes(inst, msgPtr, msgLen);
      if (!bytes) return IMPORT_INVALID;
      const now = Date.now();
      const window = inst.logWindow;
      if (now - window.start >= 1000) {
        window.start = now;
        window.count = 0;
      }
      if (window.count >= MAX_LOG_LINES_PER_SECOND) return IMPORT_LIMIT;
      window.count += 1;
      console[method](`[addon-client ${inst.addonId}]`, new TextDecoder().decode(bytes));
      return IMPORT_OK;
    },

    fuel_exhausted() {
      if (inst.segment) inst.segment.fuelExhausted = true;
      throw new Error('client module ran out of fuel');
    },
  };
  return { [CLIENT_IMPORT_MODULE]: t };
}

function sameBytes(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}
