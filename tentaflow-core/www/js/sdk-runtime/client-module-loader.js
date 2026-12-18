// =============================================================================
// File: sdk-runtime/client-module-loader.js
// Purpose: Delivery of an addon client module (SPEC §4.1, §4.2): download
// over the binary protocol (`AddonClientModuleRequest` -> a stream of
// `AddonClientModuleChunk`), SHA-256 of the bytes BEFORE compiling them,
// `WebAssembly.compile`, and the `tentaflow.wire_rev` section read before any
// instance exists. Compiled modules are kept only in this page's memory, by
// SHA-256 (no IndexedDB, no Cache API): a new tab or a reload downloads again.
// Example:
//   const module = await loadClientModule('notes', shell.client, {
//     onCompiling: () => instance.state = 'compiling',
//   });
// =============================================================================

import { ApiBinary } from '../protocol/api-binary-shim.js';
import { CLIENT_MODULE_IDLE_MS, WIRE_REV_SECTION } from './client-limits.js';

/// Why a module could not be used; `stage` is 'fetch', 'sha256', 'compile'
/// or 'wire_rev' (each leaves the instance `failed`, K14).
export class ClientModuleError extends Error {
  constructor(stage, message) {
    super(message);
    this.name = 'ClientModuleError';
    this.stage = stage;
  }
}

// sha256 hex -> Promise<WebAssembly.Module>. A failure is not kept, so the
// next shell tries again.
const modules = new Map();

export function sha256Hex(bytes) {
  let out = '';
  for (const b of bytes) out += b.toString(16).padStart(2, '0');
  return out;
}

/// The compiled module of `ref` (a shell's `ClientModuleRef`): from this
/// page's memory, or downloaded, checked and compiled. `onCompiling` is
/// called when the downloaded bytes passed their SHA-256 and compilation
/// starts. The wire revision is checked against `ref` on every call.
export async function loadClientModule(addonId, ref, { onCompiling = null, download = downloadClientModule } = {}) {
  const key = sha256Hex(ref.sha256);
  let entry = modules.get(key);
  if (!entry) {
    entry = fetchAndCompile(addonId, ref, download, onCompiling);
    modules.set(key, entry);
    entry.catch(() => {
      if (modules.get(key) === entry) modules.delete(key);
    });
  }
  const module = await entry;
  checkWireRev(module, ref.wireRev);
  return module;
}

async function fetchAndCompile(addonId, ref, download, onCompiling) {
  const bytes = await download(addonId, ref.sha256);
  if (bytes.length !== Number(ref.size)) {
    throw new ClientModuleError('fetch', `module is ${bytes.length} bytes, the shell announced ${ref.size}`);
  }
  const digest = new Uint8Array(await globalThis.crypto.subtle.digest('SHA-256', bytes));
  if (sha256Hex(digest) !== sha256Hex(ref.sha256)) {
    throw new ClientModuleError('sha256', 'module bytes do not match their SHA-256');
  }
  onCompiling?.();
  const compiled = await WebAssembly.compile(bytes).then((module) => ({ module }), (error) => ({ error }));
  if (compiled.error) throw new ClientModuleError('compile', String(compiled.error?.message ?? compiled.error));
  return compiled.module;
}

/// Exactly one `tentaflow.wire_rev` section of 4 bytes (u32 LE) equal to
/// the revision Core approved; read before instantiation.
export function checkWireRev(module, expected) {
  const sections = WebAssembly.Module.customSections(module, WIRE_REV_SECTION);
  if (sections.length !== 1 || sections[0].byteLength !== 4) {
    throw new ClientModuleError('wire_rev', `expected one ${WIRE_REV_SECTION} section of 4 bytes`);
  }
  const rev = new DataView(sections[0]).getUint32(0, true);
  if (rev !== Number(expected)) {
    throw new ClientModuleError('wire_rev', `module wire_rev ${rev}, the shell announced ${expected}`);
  }
}

/// Downloads the module `sha256` of `addonId`: chunks in order, each naming
/// the same hash and total; the last one may come as the stream's end body.
/// A refusal (`Unavailable`), a lost connection, a malformed stream, a
/// stream silent for `idleMs` or a session change rejects with a 'fetch'
/// error, so a failed download never stays shared under its SHA-256.
export function downloadClientModule(addonId, sha256, {
  subscribe = (kind, payload, handlers) => ApiBinary.subscribe(kind, payload, handlers),
  onSessionChange = (cb) => ApiBinary.onSessionChange(cb),
  idleMs = CLIENT_MODULE_IDLE_MS,
} = {}) {
  return new Promise((resolve, reject) => {
    const parts = [];
    let received = 0;
    let total = null;
    let done = false;
    let unsubscribe = null;
    let stopWatchingSession = null;
    let idle = null;
    const finish = (error, bytes, release) => {
      if (done) return;
      done = true;
      clearTimeout(idle);
      stopWatchingSession?.();
      if (release && unsubscribe) unsubscribe();
      if (error) reject(error);
      else resolve(bytes);
    };
    const fail = (message) => finish(new ClientModuleError('fetch', message), null, true);
    // Renewed by every chunk that adds bytes: a slow transfer that keeps
    // moving finishes, a stalled one fails.
    const armIdle = () => {
      clearTimeout(idle);
      idle = setTimeout(() => fail('module download stalled'), idleMs);
    };
    armIdle();
    // The next user must not wait on, or be handed, what another session asked for.
    stopWatchingSession = onSessionChange(() => fail('session ended while downloading'));
    const take = (body) => {
      if (!body || body._variant !== 'AddonClientModuleChunk' || !(body.data instanceof Uint8Array)) {
        fail('unexpected message in the module stream');
        return;
      }
      if (!(body.sha256 instanceof Uint8Array) || sha256Hex(body.sha256) !== sha256Hex(sha256)) {
        fail('chunk of another module');
        return;
      }
      const chunkTotal = Number(body.total);
      if (total == null) total = chunkTotal;
      if (chunkTotal !== total || Number(body.offset) !== received || received + body.data.length > total) {
        fail('chunk out of order');
        return;
      }
      parts.push(body.data);
      received += body.data.length;
      if (body.data.length > 0) armIdle();
      if (!body.last) return;
      if (received !== total) {
        fail('module stream ended short');
        return;
      }
      const bytes = new Uint8Array(total);
      let at = 0;
      for (const part of parts) {
        bytes.set(part, at);
        at += part.length;
      }
      finish(null, bytes, false);
    };
    subscribe('addonClientModuleRequest', { addonId, sha256 }, {
      onChunk: take,
      onEnd: (body) => {
        if (body && body._variant === 'AddonClientModuleChunk') take(body);
        if (!done) {
          const closed = body && body._variant === 'StreamBody.Closed';
          finish(new ClientModuleError('fetch', closed ? 'connection lost while downloading' : 'module stream ended early'), null, false);
        }
      },
      onError: (body) => fail(String(body?.message ?? 'module unavailable')),
    }).then(
      (unsub) => {
        unsubscribe = unsub;
        if (done) unsub();
      },
      (e) => fail(String(e?.message ?? e)),
    );
  });
}
