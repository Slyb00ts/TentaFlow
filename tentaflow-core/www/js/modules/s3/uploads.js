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

import { localError, reasonCode } from '/js/modules/s3/errors.js';
import { planTransfer, partRange, uploadIdOf, storageError, completeXml } from '/js/modules/s3/transfer-plan.js';

const FILES_AT_ONCE = 2;
const PARTS_AT_ONCE = 3;
/** Links signed ahead; a link lives an hour, so a slow network does not let many of them expire unused. */
const LINK_BATCH = 16;
const LINK_SECS = 3600;
const TRIES = 4;
const ACTIVE = new Set(['waiting', 'checking', 'sending', 'finishing']);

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
    xhr.onload = () => { done(); resolve({ status: xhr.status, text: xhr.responseText, etag: xhr.getResponseHeader('ETag') }); };
    xhr.onerror = () => { done(); reject(localError('storage_unreachable')); };
    xhr.onabort = () => { done(); reject(cancelled()); };
    signal?.addEventListener('abort', stop);
    if (signal?.aborted) { reject(cancelled()); return; }
    xhr.send(body ?? null);
  });
}

/** What the storage's own refusal means in the words of the console's. */
function refusalOf(status, text) {
  const e = storageError(text);
  const code = e?.code || '';
  const message = `${status} ${code} ${e?.message || ''}`.trim();
  if (code === 'AccessDenied') return localError('access_denied', { operation: 'PutObject' }, message);
  if (code === 'QuotaExceeded') return localError('quota_exceeded', {}, message);
  if (code === 'SlowDown' || code === 'ServiceUnavailable' || status === 503) return localError('busy', {}, message);
  if (code === 'NoSuchBucket') return localError('no_such_bucket', {}, message);
  return Object.assign(localError('storage_refused', {}, message), { status, storageCode: code });
}

const EXPIRED = new Set(['ExpiredToken', 'RequestExpired', 'ExpiredRequest', 'RequestTimeTooSkewed']);
/** Whether the same bytes may pass a moment later. */
const passing = (err) => ['busy', 'storage_unreachable', 'offline', 'node_unreachable', 'bucket_unreachable'].includes(reasonCode(err))
  || (reasonCode(err) === 'storage_refused' && (err.status >= 500 || EXPIRED.has(err.storageCode)));

/**
 * The queue. `presign(target, fields)` answers with the links, `head(target)`
 * says whether a file of that name is there (`true`/`false`); `send` and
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
    const answer = await send({ url: link.url, method: link.method, headers: link.headers, body, onProgress, signal: item.abort.signal });
    if (answer.status < 200 || answer.status > 299 || storageError(answer.text)) throw refusalOf(answer.status, answer.text);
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
      const [link] = await links(item, 'upload', { contentType: item.contentType });
      await request(item, link, item.file, (n) => { item.flying.set(0, Math.min(n, item.size)); progress(item); });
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
      const [end] = await links(item, 'upload_complete', { uploadId: item.uploadId });
      await request(item, end, completeXml(item.etags));
    });
    item.uploadId = null;
  }

  /** The parts already there take up the person's room until they are dropped. */
  async function dropParts(item) {
    const { uploadId } = item;
    if (!uploadId) return;
    item.uploadId = null;
    item.etags.clear();
    item.settled = 0;
    try {
      const [link] = await links(item, 'upload_abort', { uploadId });
      await send({ url: link.url, method: link.method, headers: link.headers });
    } catch {
      // The bucket's cleanup takes unfinished uploads after a few days.
    }
  }

  async function run(item) {
    item.abort = new AbortController();
    item.flying = new Map();
    try {
      if (!item.checked) {
        set(item, { state: 'checking' });
        if (await head(item)) { set(item, { state: 'exists' }); return; }
        item.checked = true;
      }
      if (item.abort.signal.aborted) throw cancelled();
      set(item, { state: 'sending', error: null });
      if (item.plan.parts) await sendParts(item);
      else await sendWhole(item);
      set(item, { state: 'done', sent: item.size });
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
          checked: false, sent: 0, settled: 0, etags: new Map(), flying: new Map(), uploadId: null, abort: new AbortController(),
        });
      }
      next();
    },
    /** Sends a failed file on from the part it stopped at, or replaces the file that is there. */
    go(item) {
      if (item.state !== 'failed' && item.state !== 'exists') return;
      if (!item.plan) return;
      if (item.state === 'exists') item.checked = true;
      set(item, { state: 'waiting', error: null });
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
