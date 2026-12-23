// ===== File: modules/s3/uploads.js - sending files from the browser straight to the storage =====
//
// One queue for the whole application: a transfer belongs to the person's
// session and not to the page that started it, so a change of language or a
// step into another folder does not stop it. Leaving the screen does, after
// a question (`s3.js`, `canUnmount`).
//
// The bytes go to the S3 address with links the server signs for this page
// (`ObjectPresign` with `origin`). A file is never read into memory: every
// request gets a slice of it, which the browser streams from the disk. The
// links live in the request that uses them and nowhere else.
//
// Every request with bytes carries their SHA-256, so the storage refuses what
// changed on the way, and that much is sent again.
//
// Nobody's file is replaced unasked: every request that puts a file in place
// carries a condition (`guard`), "only a new name" or "only instead of the
// file the person agreed to replace". The storage checks it at the moment of
// the write, so a name taken in the meantime comes back as a question.

import { localError, reasonCode } from '/js/modules/s3/errors.js';
import { planTransfer, partRange, uploadIdOf, storageError, completeXml } from '/js/modules/s3/transfer-plan.js';

const FILES_AT_ONCE = 2;
const PARTS_AT_ONCE = 3;
/** Links signed ahead; a link lives an hour, so a slow network does not let many of them expire unused. */
const LINK_BATCH = 16;
const LINK_SECS = 3600;
const TRIES = 4;
/** How many times a transfer looks at the name again by itself before it says it cannot get through. */
const ROUNDS = 4;
const ACTIVE = new Set(['waiting', 'checking', 'sending', 'finishing']);

/** Whether the person may agree to replace what is there: only a file they were shown. */
export const canReplace = (item) => item.state === 'exists' && !item.there.hidden;

const cancelled = () => Object.assign(new Error('cancelled'), { cancelled: true });

/** One request with progress. `fetch` cannot report how much of a body has gone. */
export function sendBytes({ url, method, headers, body, onProgress, signal }) {
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    const stop = () => xhr.abort();
    const done = () => signal?.removeEventListener('abort', stop);
    xhr.open(method, url);
    for (const h of headers || []) xhr.setRequestHeader(h.name, h.value);
    if (onProgress) xhr.upload.onprogress = (e) => onProgress(e.loaded);
    xhr.onload = () => { done(); resolve({ status: xhr.status, text: xhr.responseText, etag: xhr.getResponseHeader('ETag'), stored: xhr.getResponseHeader('x-tentaflow-stored-key'), example: xhr.getResponseHeader('x-tentaflow-name-example') }); };
    xhr.onerror = () => { done(); reject(localError('storage_unreachable')); };
    xhr.onabort = () => { done(); reject(cancelled()); };
    signal?.addEventListener('abort', stop);
    if (signal?.aborted) { reject(cancelled()); return; }
    xhr.send(body ?? null);
  });
}

/** A file's name as the storage writes it in a header. */
function nameIn(value) {
  try { return decodeURIComponent(value || ''); } catch { return ''; }
}

/** A browser computes checksums only on a page that came through https or from this very computer. */
const canSum = () => Boolean(globalThis.crypto?.subtle);
let summing = Promise.resolve();
/** The SHA-256 of a slice, base64. One slice at a time is read into memory: parts of a large file are large too. */
function sumOf(body) {
  const sum = summing.then(async () => {
    const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', await body.arrayBuffer()));
    return btoa(String.fromCharCode(...digest));
  });
  summing = sum.catch(() => {});
  return sum;
}

/** What the storage's own refusal means in the words of the console's. */
function refusalOf({ status, text, stored, example }) {
  const e = storageError(text);
  const code = e?.code || '';
  const message = `${status} ${code} ${e?.message || ''}`.trim();
  if (code === 'AccessDenied') return localError('access_denied', { operation: 'PutObject' }, message);
  if (code === 'QuotaExceeded') return localError('quota_exceeded', {}, message);
  if (code === 'SlowDown' || code === 'ServiceUnavailable' || status === 503) return localError('busy', {}, message);
  if (code === 'NoSuchBucket') return localError('no_such_bucket', {}, message);
  if (code === 'BadDigest') return localError('file_damaged', {}, message);
  if (code === 'ObjectAlreadyStored') return localError('already_stored', { name: nameIn(stored) }, message);
  if (code === 'InvalidObjectName') return localError('name_refused', { example: nameIn(example) }, message);
  if (code === 'InvalidRequest' && !canSum()) return localError('checksum_missing', {}, message);
  return Object.assign(localError('storage_refused', {}, message), { status, storageCode: code });
}

const PASSING = new Set(['ExpiredToken', 'RequestExpired', 'ExpiredRequest', 'RequestTimeTooSkewed', 'ConditionalRequestConflict']);
/** Whether the same bytes may pass a moment later. */
const passing = (err) => ['busy', 'storage_unreachable', 'offline', 'node_unreachable', 'bucket_unreachable', 'file_damaged'].includes(reasonCode(err))
  || (reasonCode(err) === 'storage_refused' && (err.status >= 500 || PASSING.has(err.storageCode)));
/** The name holds another file than the guard says, or none. */
const unmet = (err) => err.status === 412 || err.storageCode === 'PreconditionFailed' || err.storageCode === 'NoSuchKey';
/** The parts sent so far are gone: the bucket's cleanup took them, or the upload has already ended. */
const partsGone = (err) => err.storageCode === 'NoSuchUpload';

const NEW = { onlyNew: true };
const bare = (etag) => String(etag || '').replace(/^"|"$/g, '');
const hex = (bytes) => [...bytes].map((b) => b.toString(16).padStart(2, '0')).join('');
async function md5(bytes) {
  // The browser's own digests have no MD5, and only a rare retry needs it.
  const { MD5 } = await import('/js/vendor/novnc/core/crypto/md5.js');
  return MD5(bytes);
}
/** The ETag the storage gives to this very transfer: of the bytes, or of its parts. */
async function ownEtag(item) {
  if (!item.plan.parts) return hex(await md5(new Uint8Array(await item.file.arrayBuffer())));
  const parts = [...item.etags].sort((a, b) => a[0] - b[0]).map(([, etag]) => bare(etag));
  if (parts.length !== item.plan.parts || parts.some((p) => !/^[0-9a-f]{32}$/.test(p))) return '';
  return `${hex(await md5(Uint8Array.from(parts.join('').match(/../g), (h) => parseInt(h, 16))))}-${parts.length}`;
}

/**
 * The queue. `presign(target, fields)` answers with the links. `head(target)`
 * says what stands under the name: `null` (nothing), `{ versionId, etag, when,
 * size, by }`, or `{ hidden: true }` for somebody who may not look. `send` and
 * `wait` are replaced in tests. `origin` is the page's own.
 */
export function createUploads({ presign, head, send = sendBytes, wait = (ms) => new Promise((r) => { setTimeout(r, ms); }), origin = () => location.origin }) {
  const items = [];
  const listeners = new Set();
  let seq = 0;
  let pending = false;
  let telling = null;

  const changed = () => {
    if (pending) return;
    pending = true;
    queueMicrotask(() => { pending = false; for (const cb of listeners) cb(); });
  };
  const set = (item, fields) => { Object.assign(item, fields); changed(); };

  const links = (item, operation, fields = {}) => presign(item, { operation, ttlSecs: LINK_SECS, origin: origin(), ...fields });

  async function request(item, link, body, onProgress) {
    const headers = [...(link.headers || [])];
    if (body?.arrayBuffer && canSum()) headers.push({ name: 'x-amz-checksum-sha256', value: await sumOf(body) });
    if (item.abort.signal.aborted) throw cancelled();
    const answer = await send({ url: link.url, method: link.method, headers, body, onProgress, signal: item.abort.signal });
    if (answer.status < 200 || answer.status > 299 || storageError(answer.text)) throw refusalOf(answer);
    return answer;
  }

  /** A network error and a file that was changed or removed look the same to a request. */
  async function readable(item) {
    try { await item.file.slice(0, 1).arrayBuffer(); return true; } catch { return false; }
  }

  async function again(item, work) {
    for (let i = 1; ; i += 1) {
      try {
        return await work(i);
      } catch (err) {
        if (err.cancelled || item.abort.signal.aborted) throw cancelled();
        if (!(await readable(item))) throw localError('file_gone');
        if (i >= TRIES || !passing(err)) throw err;
        await wait(500 * 2 ** i);
        if (item.abort.signal.aborted) throw cancelled();
      }
    }
  }

  const progress = (item) => {
    const flying = [...item.flying.values()].reduce((a, b) => a + b, 0);
    item.sent = Math.min(item.size, item.settled + flying);
    // Progress events come many times a frame; the eye needs a few a second.
    telling ??= setTimeout(() => { telling = null; changed(); }, 100);
  };

  async function sendWhole(item) {
    await again(item, async () => {
      const [link] = await links(item, 'upload', { contentType: item.contentType, ...item.guard });
      try {
        await request(item, link, item.file, (n) => { item.flying.set(0, Math.min(n, item.size)); progress(item); });
      } catch (err) {
        // The file may be in place although the answer is not: the next try can then meet itself.
        if (passing(err)) item.unanswered = true;
        throw err;
      }
    });
  }

  async function sendParts(item) {
    if (!item.uploadId) {
      const [start] = await links(item, 'upload_start', { contentType: item.contentType });
      const id = uploadIdOf((await request(item, start, null)).text);
      if (!id) throw localError('storage_refused', {}, 'no UploadId in the answer');
      item.uploadId = id;
    }
    const { plan } = item;
    const todo = [];
    for (let n = 1; n <= plan.parts; n += 1) if (!item.etags.has(n)) todo.push(n);
    const ready = new Map();
    let signing = null;
    // One question at a time for links; the parts that wait for it share the answer.
    const linkFor = async (n) => {
      while (!ready.has(n)) {
        signing ??= (async () => {
          const wanted = [n, ...todo.filter((x) => !ready.has(x))].slice(0, LINK_BATCH);
          for (const l of await links(item, 'upload_part', { uploadId: item.uploadId, partNumbers: wanted })) ready.set(l.partNumber, l);
        })().finally(() => { signing = null; });
        await signing;
      }
      const link = ready.get(n);
      ready.delete(n);
      return link;
    };
    let failed = null;
    const worker = async () => {
      while (todo.length && !failed) {
        const n = todo.shift();
        const { from, to } = partRange(plan, n, item.size);
        try {
          await again(item, async () => {
            item.flying.set(n, 0);
            const answer = await request(item, await linkFor(n), item.file.slice(from, to), (sent) => { item.flying.set(n, Math.min(sent, to - from)); progress(item); });
            if (!answer.etag) throw localError('storage_refused', {}, 'no ETag in the answer');
            item.etags.set(n, answer.etag);
            item.settled += to - from;
          });
        } catch (err) {
          failed ??= err;
        } finally {
          item.flying.delete(n);
          progress(item);
        }
      }
    };
    await Promise.all(Array.from({ length: Math.min(PARTS_AT_ONCE, todo.length) }, worker));
    if (failed) throw failed;
    set(item, { state: 'finishing' });
    await again(item, async () => {
      const [end] = await links(item, 'upload_complete', { uploadId: item.uploadId, ...item.guard });
      await request(item, end, completeXml(item.etags));
    });
    item.uploadId = null;
  }

  const fromStart = (item) => Object.assign(item, { uploadId: null, etags: new Map(), flying: new Map(), settled: 0, sent: 0, unanswered: false });

  /** The parts already there take up the person's room until they are dropped. */
  async function dropParts(item) {
    const { uploadId } = item;
    if (!uploadId) return;
    fromStart(item);
    try {
      const [link] = await links(item, 'upload_abort', { uploadId });
      await send({ url: link.url, method: link.method, headers: link.headers });
    } catch {
      // The bucket's cleanup takes unfinished uploads after a few days.
    }
  }

  /**
   * Looks at the name and settles the guard; `err` is the refusal that sent us
   * here, none before the first try. Answers `send` when the file may go,
   * `asked` when the person has to say first, `done` when the file that is
   * there is this very transfer, which has only lost its answer.
   */
  async function look(item, err = null) {
    const there = await again(item, () => head(item));
    if (item.abort.signal.aborted) throw cancelled();
    if (!there) { item.guard = NEW; return 'send'; }
    if (there.hidden) {
      // Nobody has said that the name is free, so the storage is asked to see to it.
      if (!err || !unmet(err)) { item.guard ??= NEW; return 'send'; }
    } else {
      if (there.etag === item.guard?.expectedEtag) return 'send';
      if ((item.unanswered || item.etags.size) && there.etag === await ownEtag(item)) return 'done';
    }
    set(item, { state: 'exists', there: { ...there, met: err !== null } });
    return 'asked';
  }

  async function run(item) {
    item.abort = new AbortController();
    item.flying = new Map();
    try {
      let step = 'send';
      if (!item.guard) {
        set(item, { state: 'checking' });
        step = await look(item);
      }
      for (let round = 1; step === 'send'; round += 1) {
        if (item.abort.signal.aborted) throw cancelled();
        set(item, { state: 'sending', error: null });
        try {
          if (item.plan.parts) await sendParts(item);
          else await sendWhole(item);
          step = 'done';
        } catch (err) {
          if (round >= ROUNDS || !(unmet(err) || partsGone(err))) throw err;
          step = await look(item, err);
          if (partsGone(err) && step !== 'done') {
            // Nothing is left to go on from. Once the transfer starts anew by itself, and says so.
            fromStart(item);
            if (step === 'send' && item.restarted) throw err;
            item.restarted = step === 'send';
          }
        }
      }
      if (step === 'done') set(item, { state: 'done', sent: item.size, uploadId: null });
    } catch (err) {
      if (err.cancelled) return;
      set(item, { state: 'failed', error: err });
    }
  }

  function next() {
    const busy = items.filter((i) => ACTIVE.has(i.state) && i.state !== 'waiting').length;
    for (const item of items.filter((i) => i.state === 'waiting').slice(0, Math.max(0, FILES_AT_ONCE - busy))) {
      item.state = 'checking';
      run(item).finally(next);
    }
    changed();
  }

  const remove = (item) => {
    const at = items.indexOf(item);
    if (at >= 0) items.splice(at, 1);
  };

  return {
    /** The transfers of one place, or all of them. */
    list: (filter = {}) => items.filter((i) => Object.entries(filter).every(([k, v]) => i[k] === v)),
    active: () => items.filter((i) => ACTIVE.has(i.state) || i.state === 'exists'),
    subscribe(cb) { listeners.add(cb); return () => listeners.delete(cb); },
    add(target, files) {
      for (const file of files) {
        const plan = planTransfer(file.size);
        seq += 1;
        // A type outside ASCII cannot travel in a signed header.
        const contentType = /^[\x20-\x7e]+$/.test(file.type || '') ? file.type : 'application/octet-stream';
        items.push({
          ...target, id: seq, file, name: file.name, size: file.size, key: target.prefix + file.name, contentType, plan,
          state: plan ? 'waiting' : 'failed', error: plan ? null : localError('storage_refused', {}, 'the file is larger than 5 TiB'),
          guard: null, there: null, unanswered: false, restarted: false, sent: 0, settled: 0, etags: new Map(), flying: new Map(), uploadId: null, abort: new AbortController(),
        });
      }
      next();
    },
    /** Sends a failed file on from the part it stopped at, or replaces the file that was shown, and no other. */
    go(item) {
      if (item.state !== 'failed' && item.state !== 'exists') return;
      if (!item.plan) return;
      if (item.state === 'exists') {
        if (!canReplace(item)) return;
        item.guard = { expectedEtag: item.there.etag };
      }
      item.restarted = false;
      set(item, { state: 'waiting', error: null, there: null });
      next();
    },
    async cancel(item) {
      remove(item);
      item.state = 'cancelled';
      item.abort.abort();
      changed();
      await dropParts(item);
    },
    /** Takes finished rows off the list. */
    forget(filter = {}) {
      for (const i of [...items]) if (i.state === 'done' && Object.entries(filter).every(([k, v]) => i[k] === v)) remove(i);
      changed();
    },
    cancelAll() { return Promise.all([...items].map((i) => this.cancel(i))); },
  };
}
