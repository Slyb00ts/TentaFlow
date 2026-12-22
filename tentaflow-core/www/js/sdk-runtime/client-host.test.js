// ============ File: client-host.test.js - the browser host of an addon client module (SPEC §4, K11, K14) ============
// Client modules here are built byte by byte (`clientModule`): the same ABI an SDK build exports, with
// behaviour per handler (a server call, a fuel-burning loop, a memory grow, a trap), so the limits and
// the K14 transitions run against real WebAssembly. The validator and the codec are the generated Wasm
// artifacts; time is mocked (setTimeout, performance.now).

import { test, mock, beforeEach, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';

import { ClientCode, serverReplyOutcome } from './client-host.js';
import { loadClientModule, downloadClientModule, ClientModuleError } from './client-module-loader.js';
import { createImports } from './client-imports.js';
import { CollectionRegistry } from './collection-store.js';
import { createStoreScope } from './bind-resolver.js';
import { installFoldTable } from './collection-query.js';
import { OUTCOME, WAKE_REPLY, WAKE_WATCH, MAX_CHAINED_WATCH_WAKES } from './client-limits.js';

const validatorArtifact = new URL('./ui_validate_glue_bg.wasm', import.meta.url);
const codecArtifact = new URL('../protocol/wasm_glue_bg.wasm', import.meta.url);
const skip = existsSync(validatorArtifact) && existsSync(codecArtifact)
  ? false
  : 'the validator or codec Wasm is missing: build tentaflow-core to generate them';
const vm = skip ? null : await import('./ui_validate_glue.js');
const codec = skip ? null : await import('../protocol/wasm_glue.js');
if (!skip) {
  await vm.default({ module_or_path: readFileSync(validatorArtifact) });
  await codec.default({ module_or_path: readFileSync(codecArtifact) });
}

const VECTORS = new Map(
  readFileSync(new URL('../../../../tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt', import.meta.url), 'utf8')
    .split('\n').filter(Boolean).map((line) => line.split(' ')),
);
const vector = (name) => Uint8Array.from(VECTORS.get(name).match(/../g), (p) => parseInt(p, 16));

// ---- CBOR (canonical, integer-keyed maps in the order given) ----

class Raw {
  constructor(bytes) { this.bytes = bytes; }
}
const utf8 = new TextEncoder();
function head(major, n) {
  if (n < 24) return [(major << 5) | n];
  if (n < 0x100) return [(major << 5) | 24, n];
  if (n < 0x10000) return [(major << 5) | 25, n >> 8, n & 0xff];
  return [(major << 5) | 26, (n >>> 24) & 0xff, (n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff];
}
function cbor(v) {
  if (v instanceof Raw) return [...v.bytes];
  if (v === true) return [0xf5];
  if (typeof v === 'number') return head(0, v);
  if (typeof v === 'string') {
    const b = [...utf8.encode(v)];
    return [...head(3, b.length), ...b];
  }
  if (Array.isArray(v)) return [...head(4, v.length), ...v.flatMap(cbor)];
  if (v instanceof Map) return [...head(5, v.size), ...[...v].flatMap(([k, x]) => [...cbor(k), ...cbor(x)])];
  throw new TypeError(`cbor: ${v}`);
}
const map = (...entries) => new Map(entries);
const encode = (v) => Uint8Array.from(cbor(v));

// ---- a client module, byte by byte ----

const I32 = 0x7f;
const I64 = 0x7e;
function uleb(n) {
  const out = [];
  do {
    let b = n & 0x7f;
    n >>>= 7;
    if (n) b |= 0x80;
    out.push(b);
  } while (n);
  return out;
}
function sleb(n) {
  let v = BigInt(n);
  const out = [];
  for (;;) {
    let b = Number(v & 0x7fn);
    v >>= 7n;
    const done = (v === 0n && !(b & 0x40)) || (v === -1n && (b & 0x40));
    if (!done) b |= 0x80;
    out.push(b);
    if (done) return out;
  }
}
const name = (s) => {
  const b = [...utf8.encode(s)];
  return [...uleb(b.length), ...b];
};
const vec = (items) => [...uleb(items.length), ...items.flat()];
const section = (id, body) => [id, ...uleb(body.length), ...body];
const i32 = (n) => [0x41, ...sleb(n)];

// Imports the fixtures call, in index order.
const IMPORTS = [
  { name: 'server_call', params: [I32, I32, I32, I32, I32], results: [I32] },
  { name: 'server_call_drop', params: [I32], results: [] },
  { name: 'fuel_exhausted', params: [], results: [] },
  { name: 'watch', params: [I32, I32], results: [I32] },
  { name: 'state_write', params: [I32, I32], results: [I32] },
  { name: 'watch_item', params: [I32, I32], results: [I32] },
];
const CALL = { server_call: 0, server_call_drop: 1, fuel_exhausted: 2, watch: 3, state_write: 4, watch_item: 5 };
const FN = { params: [I32, I32], results: [I32] };
// `server_call("load", {})`: the name at 0, the argument bytes at 4; the
// path `__ui.n` at 16 and a patch setting it to "x" at 32.
const N_PATH = [0x82, 0x64, ...utf8.encode('__ui'), 0x61, ...utf8.encode('n')];
const SET_N = [0x81, 0xa2, 0x00, ...N_PATH, 0x01, 0xa2, 0x00, 0x00, 0x01, 0x61, 0x78];
const WATCH_ITEM = encode(map([0, 'records'], [1, 'a'], [2, ['role', 'labels']]));
const DATA = [
  { offset: 0, bytes: [...utf8.encode('load'), 0xa0] },
  { offset: 16, bytes: N_PATH },
  { offset: 32, bytes: SET_N },
  { offset: 64, bytes: [...WATCH_ITEM] },
];
const BODY = {
  ok: [...i32(0)],
  fail: [...i32(1)],
  call_load: [...i32(0), ...i32(4), ...i32(4), ...i32(1), ...i32(0), 0x10, CALL.server_call, 0x1a, ...i32(0)],
  drop_first: [...i32(1), 0x10, CALL.server_call_drop, ...i32(0)],
  // What fuel instrumentation emits: every block pays, and a negative
  // counter calls `fuel_exhausted`.
  spin: [
    0x03, 0x40,
    0x23, 0x00, 0x42, ...sleb(1), 0x7d, 0x24, 0x00,
    0x23, 0x00, 0x42, ...sleb(0), 0x53, 0x04, 0x40, 0x10, CALL.fuel_exhausted, 0x0b,
    0x0c, 0x00, 0x0b,
    ...i32(0),
  ],
  grow: [...i32(40), 0x40, 0x00, 0x1a, ...i32(0)],
  watch_item: [...i32(64), ...i32(WATCH_ITEM.length), 0x10, CALL.watch_item, 0x1a, ...i32(0)],
  watch_n: [...i32(16), ...i32(N_PATH.length), 0x10, CALL.watch, 0x1a, ...i32(0)],
  write_n: [...i32(32), ...i32(SET_N.length), 0x10, CALL.state_write, 0x1a, ...i32(0)],
  trap: [0x00],
};
BODY.call_then_spin = [...i32(0), ...i32(4), ...i32(4), ...i32(1), ...i32(0), 0x10, CALL.server_call, 0x1a, ...BODY.spin];

function clientModule({ init = 'ok', wake = 'ok', handlers = [], wireRevs = [3] } = {}) {
  const funcs = [
    { exp: 'tentaflow_client_alloc', params: [I32], results: [I32], body: i32(1024) },
    { exp: 'tentaflow_client_free', params: [I32, I32], results: [], body: [] },
    { exp: 'tentaflow_client_init', ...FN, body: BODY[init] },
    { exp: 'tentaflow_client_wake', ...FN, body: BODY[wake] },
    { exp: '__tf_fuel_set', params: [I64], results: [], body: [0x20, 0x00, 0x24, 0x00] },
    { exp: '__tf_fuel_get', params: [], results: [I64], body: [0x23, 0x00] },
    ...handlers.map((h) => ({ exp: `tf_cli__${h}`, ...FN, body: BODY[h] })),
  ];
  const types = [];
  const typeOf = (f) => {
    const key = `${f.params}|${f.results}`;
    let at = types.findIndex((t) => t.key === key);
    if (at < 0) at = types.push({ key, bytes: [0x60, ...vec(f.params.map((p) => [p])), ...vec(f.results.map((r) => [r]))] }) - 1;
    return at;
  };
  const imports = IMPORTS.map((imp) => [...name('tentaflow_client'), ...name(imp.name), 0x00, ...uleb(typeOf(imp))]);
  const funcTypes = funcs.map((f) => uleb(typeOf(f)));
  const exports = [
    [...name('memory'), 0x02, 0x00],
    ...funcs.map((f, i) => [...name(f.exp), 0x00, ...uleb(IMPORTS.length + i)]),
  ];
  const code = funcs.map((f) => {
    const body = [0x00, ...f.body, 0x0b];
    return [...uleb(body.length), ...body];
  });
  return Uint8Array.from([
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
    ...section(1, vec(types.map((t) => t.bytes))),
    ...section(2, vec(imports)),
    ...section(3, vec(funcTypes)),
    ...section(5, vec([[0x00, 0x01]])),
    ...section(6, vec([[I64, 0x01, 0x42, 0x00, 0x0b]])),
    ...section(7, vec(exports)),
    ...section(10, vec(code)),
    ...section(11, vec(DATA.map((d) => [0x00, ...i32(d.offset), 0x0b, ...uleb(d.bytes.length), ...d.bytes]))),
    ...wireRevs.flatMap((rev) => section(0, [...name('tentaflow.wire_rev'), rev & 0xff, (rev >> 8) & 0xff, 0, 0])),
  ]);
}

async function sha256(bytes) {
  return new Uint8Array(await globalThis.crypto.subtle.digest('SHA-256', bytes));
}

// ---- a panel around one ClientCode ----

const settle = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((r) => setImmediate(r));
};

async function panel({
  init = 'ok', wake = 'ok', handlers = ['call_load'], lane = 'serial', mutates = false, maxMemoryMb = 1, loader = null, bytes = null, store = null,
  serverNames = ['load'], collections = null,
} = {}) {
  const module = bytes ?? clientModule({ init, wake, handlers });
  const ref = {
    sha256: await sha256(module),
    size: module.length,
    wireRev: 3,
    generation: 1,
    localCaps: [],
    maxMemoryMb,
    serverFns: serverNames.map((name) => ({ name, lane, mutates, maxArgBytes: 1024, maxReplyBytes: 65536 })),
    clientFns: handlers,
  };
  const world = { toasts: [], calls: [], cancelled: [], abandoned: [], wakes: [], inits: 0, events: [] };
  let intent = 500;
  const host = {
    captureIncludeState: () => ({ '__ui.tab': 'note' }),
    store: () => store,
    renderStore: () => store,
    collection: (id) => collections?.get(id),
    i18n: () => ({ locale: 'en', texts: {} }),
    locale: () => 'en',
    visible: () => true,
    recordLocalTouch() {},
    renderSlot() {},
    clearSlot() {},
    showSlot() {},
    hideSlot() {},
    runCommand() {},
    runLocal() {},
    sendServerCall(call, callbacks) {
      intent += 1;
      world.calls.push({ call, callbacks, intent });
      return intent;
    },
    cancelRead(i) { world.cancelled.push(i); },
    abandonServerCall(i) { world.abandoned.push(i); },
    toast(key) { world.toasts.push(key); },
  };
  // The validator, with the host's encodings observed.
  const spy = {
    ...vm,
    encodeClientInit: (...args) => {
      world.inits += 1;
      return vm.encodeClientInit(...args);
    },
    encodeClientEvent: (...args) => {
      world.events.push(args);
      return vm.encodeClientEvent(...args);
    },
    encodeClientWake: (...args) => {
      const [wakeId, kind, outcome] = args;
      world.wakes.push({ wakeId, kind, outcome });
      return vm.encodeClientWake(...args);
    },
  };
  const code = new ClientCode({
    addonId: 'a',
    panelId: 'p',
    host,
    codec,
    validator: async () => spy,
    loader: loader ?? ((addonId, r, opts) => loadClientModule(addonId, r, { ...opts, download: async () => module })),
  });
  world.code = code;
  world.open = (layout, declarations = []) => code.shellApplied({ layout, addonId: 'a', panelId: 'p', panelEpoch: 7, client: ref, slots: [], collections: declarations });
  // Opens the panel and waits until the instance left fetch, compile and
  // init (real compilation takes a varying number of event-loop turns).
  world.loaded = async () => {
    for (let i = 0; i < 10_000 && ['fetching', 'compiling', 'initializing'].includes(code.state); i += 1) {
      await new Promise((r) => setImmediate(r));
    }
    await settle();
  };
  world.start = async (declarations) => {
    world.open(undefined, declarations);
    await world.loaded();
  };
  world.fire = (handler) => code.dispatch({ kind: 'client', handler, params: {} }, null, {});
  return world;
}

test('the shell Loaded sequence precedes queued clicks and grants no user gesture', { skip }, async () => {
  const w = await panel();
  const load = (target) => ({ kind: 'client', handler: 'call_load', params: { target } });
  w.open({ handlers: [['loaded', {
    kind: 'local', action: { kind: 'sequence', steps: [load('context'), load('search')] },
  }]] });
  w.fire('call_load');
  await w.loaded();
  assert.deepEqual(w.calls.map(({ call }) => call.userGesture), [false, false, true]);
  assert.deepEqual(w.events.map(([params]) => params.target), ['context', 'search', undefined]);
  assert.deepEqual(w.events[0][2], { '__ui.tab': 'note' });
  w.code.epochEnded();
});

const OK_REPLY = { status: 'ok', result: Uint8Array.of(0xf6) };

beforeEach(() => mock.timers.enable({ apis: ['setTimeout'] }));
afterEach(() => mock.timers.reset());

// ---- the status table and the validator (K11) ----

test('a ServerReply status maps to one ServerOutcome', () => {
  const cases = [
    [OK_REPLY, OUTCOME.Ok],
    [{ status: 'ok' }, OUTCOME.Protocol],
    [{ status: 'rejected', errorCode: 0x1207 }, OUTCOME.Superseded],
    [{ status: 'rate_limited', retryAfterMs: 900 }, OUTCOME.RateLimited],
    [{ status: 'rejected', errorCode: 0x1402 }, OUTCOME.Unavailable],
    [{ status: 'rejected', errorCode: 0x1305 }, OUTCOME.Unavailable],
    [{ status: 'error', errorCode: 0x1F04 }, OUTCOME.AddonUnloaded],
    [{ status: 'rejected', errorCode: 0x1602 }, OUTCOME.QueueOverflowed],
    [{ status: 'rejected', errorCode: 0x1209 }, OUTCOME.StaleKey],
    [{ status: 'rejected', errorCode: 0x120A }, OUTCOME.QueueExpired],
    [{ status: 'permission_denied', errorCode: 0x1401 }, OUTCOME.Rejected],
    [{ status: 'validation_failed' }, OUTCOME.Rejected],
    [{ status: 'redirected' }, OUTCOME.Protocol],
    [{ status: 'error', errorCode: 0x1F03 }, OUTCOME.Error],
  ];
  for (const [reply, outcome] of cases) assert.equal(serverReplyOutcome(reply).outcome, outcome, JSON.stringify(reply));
  assert.equal(serverReplyOutcome({ status: 'rate_limited', retryAfterMs: 900 }).retryAfterMs, 900);
});

test('client state writes stay under __ui, __draft and __optimistic', { skip }, () => {
  const set = (path) => encode([map([0, path], [1, map([0, 0], [1, 1])])]);
  vm.checkStateWrite(set(['__ui', 'tree']));
  vm.checkStateWrite(set(['__draft', 'title']));
  assert.throws(() => vm.checkStateWrite(set(['notes', 'title'])), /outside __ui/);
  assert.throws(() => vm.checkStateWrite(set(['__system', 'user'])), /outside __ui/);
});

test('render and run_local follow the shell, the client slots and the declared-actions mirror', { skip }, () => {
  const p = new vm.ClientPanel('hello-dotnet', 'main', 7n, ['toggle_tree'], []);
  const envelope = (payload) => Uint8Array.from([0xa1, 0x0a, ...payload]);
  p.absorb(envelope(vector('panel_shell_client_slot')));
  const slotContent = (slot, fragment) => encode([0x0110, map([0, 'hello-dotnet'], [1, 'main'], [2, 7], [3, slot], [4, new Raw(fragment)])]);
  const backend = encode(map([0, 1], [1, 'do-it'], [2, map()], [4, map([0, 0])]));

  assert.deepEqual({ ...p.checkRender(slotContent('tree', vector('text_component'))) }, { kind: 'slot_content', slotId: 'tree' });
  assert.throws(() => p.checkRender(slotContent('content', vector('text_component'))), /not owned by the client/);
  // History reads handles issued by the server, but only the browser
  // may hold the picked version. Both paths occur in the same fragment.
  const history = (version) => encode(map([0, 0x0614], [1, 'history'], [2, map(
    [0, ['ed', 'doc']], [1, version], [3, ['ed', 'handles']],
  )]));
  p.checkRender(slotContent('tree', history(['__ui', 'version'])));
  assert.throws(() => p.checkRender(slotContent('tree', history(['ed', 'version']))), /version_path/);
  // Core refuses a template or a collection the shell does not declare.
  assert.throws(() => p.checkRender(slotContent('tree', vector('list_horizontal'))), /template "tab" is not declared/);
  const counted = encode(map([0, 0x0201], [1, 'txt-1'], [2, map([0, new Raw(vector('bind_ref_collection_count'))], [1, 7], [2, 1], [5, 3])]));
  assert.throws(() => p.checkRender(slotContent('tree', counted)), /collection "notes" is not declared/);
  assert.throws(() => p.checkRender(encode([0x0110, map([0, 'hello-dotnet'], [1, 'main'], [2, 8], [3, 'tree'], [4, new Raw(vector('text_component'))])])), /another panel or epoch/);
  assert.throws(() => p.checkRunLocal(vector('handler_client')), /Client handler/);
  // An action is runnable once a server fragment declared it, never from a client fragment.
  assert.throws(() => p.checkRunLocal(backend), /not declared/);
  assert.throws(() => p.checkRender(slotContent('tree', vector('heading_with_handler'))), /not declared/);
  p.absorb(envelope(slotContent('content', vector('heading_with_handler'))));
  p.checkRunLocal(backend);
  p.free();
});

// ---- delivery ----

test('a module whose bytes miss their SHA-256 or carry another wire_rev is never instantiated', { skip }, async () => {
  const bytes = clientModule();
  const ref = { sha256: await sha256(clientModule({ init: 'fail' })), size: bytes.length, wireRev: 3 };
  await assert.rejects(loadClientModule('a', ref, { download: async () => bytes }), (e) => e instanceof ClientModuleError && e.stage === 'sha256');

  for (const [wireRevs, rev] of [[[], 3], [[3, 3], 3], [[4], 3]]) {
    const module = clientModule({ wireRevs, handlers: ['trap'] });
    const r = { sha256: await sha256(module), size: module.length, wireRev: rev };
    await assert.rejects(loadClientModule('a', r, { download: async () => module }), (e) => e instanceof ClientModuleError && e.stage === 'wire_rev', String(wireRevs));
  }
});

test('a download fails after 60 s without a chunk, not after 60 s in all; a session change ends one; neither stays shared', { skip }, async () => {
  const bytes = clientModule();
  const ref = { sha256: await sha256(bytes), size: bytes.length, wireRev: 3 };
  const streams = [];
  let sessionChanged = null;
  const download = (addonId, sha) => downloadClientModule(addonId, sha, {
    subscribe: async (kind, payload, handlers) => { streams.push(handlers); return () => {}; },
    onSessionChange: (cb) => { sessionChanged = cb; return () => { sessionChanged = null; }; },
  });
  const isFetch = (e) => e instanceof ClientModuleError && e.stage === 'fetch';
  // Five chunks 40 s apart: 200 s in all, never 60 s silent.
  const slow = loadClientModule('a', ref, { download });
  const step = Math.ceil(bytes.length / 5);
  for (let offset = 0; offset < bytes.length; offset += step) {
    mock.timers.tick(40_000);
    const data = bytes.slice(offset, offset + step);
    streams[0].onChunk({
      _variant: 'AddonClientModuleChunk', sha256: ref.sha256, total: bytes.length, offset, data,
      last: offset + data.length === bytes.length,
    });
  }
  await slow;

  const stalled = { ...ref, sha256: await sha256(clientModule({ init: 'fail' })) };
  const first = loadClientModule('a', stalled, { download });
  mock.timers.tick(60_000);
  await assert.rejects(first, isFetch);
  const second = loadClientModule('a', stalled, { download });
  assert.equal(streams.length, 3, 'the failed download was not handed to the next load');
  sessionChanged();
  await assert.rejects(second, isFetch);
  assert.equal(sessionChanged, null);
});

test('collection_query resolves a CollectionField condition like a List does', { skip }, () => {
  installFoldTable(codec.foldTable());
  const reg = new CollectionRegistry({ onGap() {} });
  reg.declare([{ id: 'folders', maxItems: 10 }, { id: 'notes', maxItems: 10 }]);
  const reset = (collectionId, upserts) => reg.applyDelta({ collectionId, baseSeq: 0, seq: 1, upserts, removes: [], reset: true, finalChunk: true });
  reset('folders', [{ id: 'f1', name: 'work' }]);
  reset('notes', [{ id: 'a', folder: 'work' }, { id: 'b', folder: 'home' }]);
  const ui = { read: (path) => (path.length === 2 && path[1].value === 'folder' ? 'f1' : undefined), subscribe: () => () => {} };
  const folderName = map([0, 4], [1, 'folders'], [2, ['__ui', 'folder']], [3, 'name']);
  const query = encode(map([0, 'notes'], [1, map([0, [map([0, 'folder'], [1, 0], [2, folderName])]], [1, []], [2, []])], [2, 10]));
  const memory = new WebAssembly.Memory({ initial: 1 });
  new Uint8Array(memory.buffer).set(query, 0);
  let fuel = 20_000_000n;
  const inst = {
    addonId: 'a',
    memory,
    codec,
    vm,
    exports: { __tf_fuel_get: () => fuel, __tf_fuel_set: (v) => { fuel = v; } },
    segment: { queries: 0, effects: [] },
    ctx: { collection: (id) => reg.get(id), renderStore: () => createStoreScope(ui, { collections: reg }).store },
  };
  assert.equal(createImports(inst).tentaflow_client.collection_query(0, query.length, 4096, 60000, 8192), 0);
  // ClientCollectionResult {0: items, 1: total}: one item, the note in folder `work`.
  const out = new Uint8Array(memory.buffer, 4096, 4);
  assert.deepEqual([...out.slice(0, 3)], [0xa2, 0x00, 0x81]);

  // A direct id lookup must not match a case variant or expose unselected fields.
  const readItem = (id) => {
    const input = encode(map([0, 'notes'], [1, id], [2, ['folder', 'absent', 'toString']]));
    new Uint8Array(memory.buffer).set(input);
    assert.equal(createImports(inst).tentaflow_client.collection_item(0, input.length, 4096, 4096, 8192), 0);
    const length = new DataView(memory.buffer).getUint32(8192, true);
    return new Uint8Array(memory.buffer, 4096, length);
  };
  assert.deepEqual(readItem('a'), encode(map(['folder', 'work'])));
  assert.deepEqual([...readItem('A')], [0xf6]);
});

// ---- limits (§4.4) ----

test('fuel exhaustion traps the segment and nothing it did is applied', { skip }, async () => {
  const w = await panel({ handlers: ['call_then_spin'] });
  await w.start();
  assert.equal(w.code.state, 'ready');
  w.fire('call_then_spin');
  assert.equal(w.code.state, 'trapped');
  assert.equal(w.calls.length, 0, 'the server call of the trapped segment never left');
  assert.deepEqual(w.toasts, ['addon.client_disabled']);
  w.fire('call_then_spin');
  assert.deepEqual(w.toasts, ['addon.client_disabled', 'addon.client_unavailable']);
});

test('memory beyond max_memory_mb traps the module', { skip }, async () => {
  const w = await panel({ handlers: ['grow'], maxMemoryMb: 1 });
  await w.start();
  w.fire('grow');
  assert.equal(w.code.state, 'trapped');
});

test('three segments over 50 ms in a row trap the module', { skip }, async () => {
  const w = await panel({ handlers: ['call_load'] });
  await w.start();
  let t = 0;
  const now = mock.method(performance, 'now', () => (t += 60));
  try {
    w.fire('call_load');
    w.fire('call_load');
    assert.equal(w.code.state, 'ready');
    w.fire('call_load');
    assert.equal(w.code.state, 'trapped');
  } finally {
    now.mock.restore();
  }
  assert.deepEqual(w.abandoned, w.calls.map((c) => c.intent), 'the calls in flight were abandoned');
});

// ---- K14 ----

test('an init error drops the queued events with one notice', { skip }, async () => {
  const w = await panel({ init: 'fail' });
  w.open();
  w.fire('call_load');
  w.fire('call_load');
  await w.loaded();
  assert.equal(w.code.state, 'failed');
  assert.equal(w.events.length, 0, 'no queued event reached the module');
  assert.deepEqual(w.toasts, ['addon.client_unavailable']);
});

test('a resync during compilation destroys the instance before init', { skip }, async () => {
  let release;
  const gate = new Promise((r) => { release = r; });
  const bytes = clientModule({ handlers: ['call_load'] });
  const w = await panel({
    bytes,
    loader: async (addonId, ref, opts) => {
      opts.onCompiling();
      await gate;
      return WebAssembly.compile(bytes);
    },
  });
  w.open();
  w.fire('call_load');
  await settle();
  assert.equal(w.code.state, 'compiling');
  const instance = w.code.instance;
  w.code.epochEnded();
  release();
  await settle();
  assert.equal(instance.state, 'destroyed');
  assert.equal(w.inits, 0);
  assert.equal(w.events.length, 0);
  assert.deepEqual(w.toasts, ['addon.client_event_dropped']);

  w.toasts.length = 0;
  w.open({ handlers: [['loaded', { kind: 'client', handler: 'call_load' }]] });
  w.fire('call_load');
  w.code.epochEnded();
  assert.deepEqual(w.toasts, []);
  w.open({ handlers: [['loaded', { kind: 'client', handler: 'call_load' }]] });
  w.code.dispatch({ kind: 'client', handler: 'call_load', include_state: ['__ui.query'] }, null, { '__ui.query': 'draft' });
  w.code.epochEnded();
  assert.deepEqual(w.toasts, ['addon.client_event_dropped']);
  w.toasts.length = 0;
  w.open();
  w.fire('call_load');
  w.code.host.visible = () => false;
  w.code.epochEnded();
  assert.deepEqual(w.toasts, []);

  w.code.host.visible = () => true;
  w.open();
  for (let i = 0; i < 18; i += 1) w.fire('call_load');
  w.code.epochEnded();
  assert.deepEqual(w.toasts, ['addon.client_event_dropped']);
});

test('a lost epoch warns when a mutation may already have run', { skip }, async () => {
  const w = await panel({ mutates: true });
  await w.start();
  w.fire('call_load');
  w.code.epochEnded();
  assert.deepEqual(w.cancelled, [], 'abandonment never cancels a write');
  assert.deepEqual(w.toasts, ['addon.client_uncertain']);
});

test('a server call made by init is sent once init succeeded', { skip }, async () => {
  const w = await panel({ init: 'call_load' });
  await w.start();
  assert.equal(w.code.state, 'ready');
  assert.equal(w.calls.length, 1);
});

test('watch_item wakes WASM only for committed changes to the chosen fields or membership', { skip }, async () => {
  const collections = new CollectionRegistry({ onGap() { assert.fail('unexpected gap'); } });
  const declarations = [{ id: 'records', maxItems: 10 }];
  collections.declare(declarations);
  const a = { id: 'a', role: 'read', labels: [{ name: 'shared', ranks: [1, 2] }] };
  const b = { id: 'b', role: 'read' };
  const apply = async (seq, upserts, removes = [], reset = false, finalChunk = true) => {
    collections.applyDelta({ collectionId: 'records', baseSeq: reset ? 0 : seq - 1, seq, upserts, removes, reset, finalChunk });
    await settle();
  };
  await apply(1, [a, b], [], true);
  const w = await panel({ init: 'watch_item', handlers: [], collections });
  await w.start(declarations);
  await apply(2, [{ ...a, labels: [{ ranks: [1, 2], name: 'shared' }], title: 'edited' }, { ...b, role: 'write' }]);
  assert.deepEqual(w.wakes, []);
  await apply(3, [{ ...a, role: 'write' }]);
  assert.equal(w.wakes.length, 1);
  await apply(4, [b], [], true, false);
  assert.equal(w.wakes.length, 1);
  await apply(5, [a]);
  assert.equal(w.wakes.length, 2);
  await apply(6, [], ['a']);
  assert.equal(w.wakes.length, 3);
  assert.ok(w.wakes.every(({ kind }) => kind === WAKE_WATCH));
  w.code.epochEnded();
  await apply(7, [a]);
  assert.equal(w.wakes.length, 3);
});

test('a watch rewriting its own path yields to the event loop', { skip }, async () => {
  const subs = new Set();
  const store = {
    applyLocal() { for (const cb of [...subs]) cb(); return true; },
    subscribe(_path, cb) { subs.add(cb); return () => subs.delete(cb); },
  };
  const w = await panel({ init: 'watch_n', wake: 'write_n', handlers: [], store });
  await w.start();
  store.applyLocal();
  await settle();
  const watchWakes = () => w.wakes.filter((x) => x.kind === WAKE_WATCH).length;
  assert.equal(watchWakes(), MAX_CHAINED_WATCH_WAKES, 'the chain stops before the next task');
  mock.timers.tick(0);
  await settle();
  assert.equal(watchWakes(), 2 * MAX_CHAINED_WATCH_WAKES + 1);
  w.code.epochEnded();
  mock.timers.tick(0);
  await settle();
  assert.equal(subs.size, 0);
});

test('a client event after the epoch ended (a lost connection) gets the unavailable notice once', { skip }, async () => {
  const w = await panel();
  await w.start();
  w.code.epochEnded();
  w.fire('call_load');
  w.fire('call_load');
  assert.deepEqual(w.toasts, ['addon.client_unavailable']);
  w.code.shellApplied({
    clientUnavailable: 'not_admitted',
    layout: { handlers: [['loaded', { kind: 'client', handler: 'refresh' }]] },
  });
  w.fire('refresh');
  assert.equal(w.toasts.length, 1);
  w.code.dispatch({ kind: 'client', handler: 'refresh', include_state: ['__ui.query'] }, null, { '__ui.query': 'draft' });
  assert.equal(w.toasts.length, 2);
  w.fire('call_load');
  w.fire('call_load');
  assert.deepEqual(w.toasts, ['addon.client_unavailable', 'addon.client_unavailable']);
  assert.equal(w.calls.length, 0);
});

test('a reply after the watchdog abandoned the call wakes nothing', { skip }, async () => {
  const w = await panel({ lane: 'latest' });
  await w.start();
  w.fire('call_load');
  assert.equal(w.calls.length, 1);
  mock.timers.tick(30_000);
  assert.deepEqual(w.wakes, [{ wakeId: 1, kind: WAKE_REPLY, outcome: OUTCOME.Disconnected }]);
  assert.deepEqual(w.cancelled, [w.calls[0].intent]);
  assert.deepEqual(w.abandoned, [w.calls[0].intent]);
  w.calls[0].callbacks.onReply(OK_REPLY);
  assert.equal(w.wakes.length, 1);
});

test('a stream function is not abandoned at 30 s, only at 150 s', { skip }, async () => {
  const w = await panel({ lane: 'stream' });
  await w.start();
  w.fire('call_load');
  mock.timers.tick(30_000);
  assert.equal(w.wakes.length, 0);
  mock.timers.tick(119_999);
  assert.equal(w.wakes.length, 0);
  mock.timers.tick(1);
  assert.deepEqual(w.wakes, [{ wakeId: 1, kind: WAKE_REPLY, outcome: OUTCOME.Disconnected }]);
});

test('a reply to a dropped call settles without a wake; a kept one wakes with its result', { skip }, async () => {
  const w = await panel({ handlers: ['call_load', 'drop_first'], lane: 'latest' });
  await w.start();
  w.fire('call_load');
  w.fire('call_load');
  w.fire('drop_first');
  assert.deepEqual(w.cancelled, [w.calls[0].intent]);
  w.calls[0].callbacks.onReply(OK_REPLY);
  w.calls[1].callbacks.onReply(OK_REPLY);
  assert.deepEqual(w.wakes, [{ wakeId: 2, kind: WAKE_REPLY, outcome: OUTCOME.Ok }]);
  mock.timers.tick(30_000);
  assert.equal(w.wakes.length, 1, 'no watchdog outlives a settled call');
  assert.deepEqual(w.abandoned, []);
});

test('a trap with a call in flight abandons it and ignores its reply', { skip }, async () => {
  const w = await panel({ lane: 'latest', handlers: ['call_load', 'trap'] });
  await w.start();
  w.fire('call_load');
  w.fire('trap');
  assert.equal(w.code.state, 'trapped');
  assert.deepEqual(w.cancelled, [w.calls[0].intent]);
  assert.deepEqual(w.abandoned, [w.calls[0].intent]);
  w.calls[0].callbacks.onReply(OK_REPLY);
  mock.timers.tick(30_000);
  assert.deepEqual(w.wakes, []);
});

test('a lost connection ends a sent call as Disconnected', { skip }, async () => {
  const w = await panel();
  await w.start();
  w.fire('call_load');
  w.calls[0].callbacks.onFailure(false);
  w.calls[0].callbacks.onReply(OK_REPLY);
  assert.deepEqual(w.wakes, [{ wakeId: 1, kind: WAKE_REPLY, outcome: OUTCOME.Disconnected }]);
});

const notesArtifact = new URL('../../../../target-addon-client-wasm/notes.instrumented.wasm', import.meta.url);
test('Notes retries only the current intent and releases a terminal unknown outcome', {
  skip: skip || (!existsSync(notesArtifact) && 'build tentaflow-core to generate the Notes module'),
}, async () => {
  const w = await panel({
    bytes: readFileSync(notesArtifact), handlers: ['pin', 'empty'], maxMemoryMb: 16,
    serverNames: ['set_pinned', 'empty_trash'], mutates: true,
  });
  const texts = JSON.parse(readFileSync(new URL('../../../addons/notes/i18n/en.json', import.meta.url)));
  const notices = [];
  w.code.host.i18n = () => ({ locale: 'en', texts });
  w.code.host.runCommand = (command) => notices.push(command.title);
  await w.start();
  const ok = { status: 'ok', result: encode(map([0, 0], [1, []])) };
  const pin = (pinned) => w.code.dispatch({ kind: 'client', handler: 'pin', params: { pinned } }, null, { '__ui.active_tab': 'note_a' });
  try {
    w.fire('empty');
    w.fire('empty');
    w.calls[0].callbacks.onReply({ status: 'error', errorCode: 0x1F03 });
    assert.equal(w.calls.length, 1, 'a queued double click predates the warning');
    w.fire('empty');
    assert.deepEqual(notices, [texts['notes.client.unknown']]);
    assert.notDeepEqual(w.calls[1].call.key, w.calls[0].call.key);
    w.calls[1].callbacks.onReply(ok);

    pin(false);
    w.calls[2].callbacks.onFailure(false);
    pin(false);
    assert.deepEqual(w.calls[3].call.key, w.calls[2].call.key);
    w.calls[3].callbacks.onReply({ status: 'rejected', errorCode: 0x1208 });
    pin(false);
    assert.deepEqual(w.calls[4].call.key, w.calls[2].call.key);
    w.calls[4].callbacks.onFailure(false);
    pin(true);
    w.calls[5].callbacks.onReply(ok);
    pin(false);
    assert.notDeepEqual(w.calls[6].call.key, w.calls[2].call.key);
    w.calls[6].callbacks.onReply(ok);
    assert.deepEqual(w.toasts, []);
  } finally {
    w.code.epochEnded();
  }
});
