// =============================================================================
// File: lib/addon-files.js
// Purpose: Browser side of addon files (ADDON_BINARY_PROTOCOL_v1 §21): the
//          chunked upload into an addon's document or file store and the
//          piecewise read of a file through a read grant. One implementation
//          for every caller - panel file inputs, microphone capture and the
//          rich note editor (attachments of a collab document).
//          Bytes travel only over the binary protocol; nothing here builds a
//          URL a page could fetch.
// Example: const fileId = await uploadAddonFile({ addonId, blob: file,
//            filename: file.name, mime: file.type, collabHandle: handle,
//            onProgress: (sent, total, chunk, chunks) => {}, signal });
//          const { mime, bytes } = await readAddonFile(grant);
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { serverText } from '/js/protocol/server-words.js';

/// The largest piece one read returns (ADDON_FILE_READ_MAX_BYTES) and the
/// upload piece of the editor: a binary WebSocket frame holds 1 MiB with its
/// envelope.
export const ADDON_FILE_CHUNK_BYTES = 512 * 1024;

// A file the node still fetches from another node is asked for again after
// these delays (ms); the last one repeats until the budget runs out.
const FETCH_RETRY_MS = [500, 1000, 2000, 4000];
const FETCH_BUDGET_MS = 120_000;

/// Error of an upload or read. `code` is the protocol error code
/// (`RateLimited`, `PolicyDenied`, `BadRequest`, ...) or, for a read, the
/// availability that holds no bytes (`Remote`, `Offline`, `Deleted`,
/// `NotFound`), `aborted`, `read_failed` (the local file could not be read)
/// or `no_reference` (an upload the server took without answering a
/// reference).
export class AddonFileError extends Error {
  constructor(code, message) {
    super(message || code);
    this.code = code;
  }
}

/// `promise`, or an `aborted` error as soon as `signal` aborts: the user who
/// cancels does not wait for the piece in flight.
function untilAborted(promise, signal) {
  if (!signal) return promise;
  return new Promise((resolve, reject) => {
    const onAbort = () => reject(new AddonFileError('aborted'));
    if (signal.aborted) {
      onAbort();
      return;
    }
    signal.addEventListener('abort', onAbort, { once: true });
    promise.then(resolve, reject).finally(() => signal.removeEventListener('abort', onAbort));
  });
}

// Fire and forget: the user who cancelled does not wait, and a release that
// fails leaves the upload to its TTL as before.
function releaseUpload(addonId, uploadId, lastPiece) {
  lastPiece
    .catch(() => {})
    .then(() => ApiBinary.one('addonDocumentUploadAbortRequest', { addonId, uploadId }))
    .catch(() => {});
}

function uploadId() {
  return globalThis.crypto?.randomUUID?.() || `up-${Date.now()}-${Math.floor(Math.random() * 1e9)}`;
}

/// Short reason of a failed upload for the user: `rate_limited`,
/// `too_large`, `denied` or `failed`.
export function uploadErrorReason(error) {
  const code = typeof error?.code === 'string' ? error.code : '';
  if (code === 'RateLimited') return 'rate_limited';
  if (/too large/i.test(serverText(error))) return 'too_large';
  if (code === 'PolicyDenied' || code === 'AuthRequired') return 'denied';
  return 'failed';
}

/**
 * Uploads `blob` in pieces of `chunkBytes` (read one at a time, never the
 * whole file in memory) and resolves with the `doc_ref` of the last piece:
 * a document id, a staged reference (`fileStore`) or, with `collabHandle`,
 * the file id of the new attachment of the handle's document.
 * @param {object} o
 * @param {string} o.addonId
 * @param {Blob|Uint8Array} o.blob
 * @param {string} o.filename
 * @param {string} o.mime
 * @param {string} [o.source] - trusted source marker (`audio_capture`)
 * @param {string} [o.fileStore]
 * @param {number} [o.collabHandle]
 * @param {number} [o.chunkBytes]
 * @param {(sent: number, total: number, chunk: number, chunks: number) => void} [o.onProgress]
 *        - after every piece: bytes and pieces sent so far
 * @param {AbortSignal} [o.signal] - stops the upload at once and tells the
 *        server to drop what it holds of it, so a cancelled upload does not
 *        keep one of the user's upload slots until its TTL
 */
export async function uploadAddonFile({
  addonId, blob, filename, mime, source = '', fileStore = null, collabHandle = null,
  chunkBytes = ADDON_FILE_CHUNK_BYTES, onProgress = null, signal = null,
}) {
  const aborted = () => !!signal?.aborted;
  const total = blob instanceof Uint8Array ? blob.length : Number(blob.size || 0);
  const id = uploadId();
  // An empty file is still one (empty) piece, so the server finalizes it.
  const totalChunks = Math.max(1, Math.ceil(total / chunkBytes));
  let docRef = null;
  // The last piece sent: the release goes after it, so a piece still on its
  // way cannot reopen the upload the release has just dropped.
  let sent = null;
  try {
    for (let seq = 0; seq < totalChunks; seq += 1) {
      if (aborted()) throw new AddonFileError('aborted');
      const start = seq * chunkBytes;
      const end = Math.min(start + chunkBytes, total);
      let bytes;
      try {
        bytes = blob instanceof Uint8Array
          ? blob.subarray(start, end)
          : new Uint8Array(await blob.slice(start, end).arrayBuffer());
      } catch (e) {
        throw new AddonFileError('read_failed', e?.message);
      }
      if (aborted()) throw new AddonFileError('aborted');
      const payload = { addonId, uploadId: id, filename, mime, seq, totalChunks, bytes };
      if (source) payload.source = source;
      if (fileStore) payload.fileStore = fileStore;
      if (collabHandle != null) payload.collabHandle = collabHandle;
      let resp;
      try {
        sent = ApiBinary.one('addonDocumentUploadChunkRequest', payload);
        resp = await untilAborted(sent, signal);
      } catch (e) {
        if (e instanceof AddonFileError) throw e;
        throw new AddonFileError(e?.code || 'failed', e?.message);
      }
      if (typeof onProgress === 'function') onProgress(end, total, seq + 1, totalChunks);
      const ref = resp?.docRef ?? null;
      if (ref != null) docRef = ref;
    }
  } catch (e) {
    if (e?.code === 'aborted' && sent) releaseUpload(addonId, id, sent);
    throw e;
  }
  if (docRef == null) throw new AddonFileError('no_reference', 'upload finished without a reference');
  return docRef;
}

const availabilityOf = (resp) => {
  const a = resp?.availability;
  if (typeof a === 'string') return a;
  return typeof a?._variant === 'string' ? a._variant : '';
};

const sleep = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

/**
 * Reads the whole file a read grant names, piece by piece. A file this node
 * is still fetching from another node is asked for again until it arrives.
 * @param {string} grant
 * @param {object} [o]
 * @param {number} [o.maxBytes] - refuse a larger file (`too_large`)
 * @param {() => boolean} [o.aborted]
 * @returns {Promise<{mime: string, bytes: Uint8Array}>}
 */
export async function readAddonFile(grant, { maxBytes = Infinity, aborted = () => false } = {}) {
  let size = null;
  let mime = '';
  let out = null;
  let offset = 0;
  let waited = 0;
  let attempt = 0;
  while (size === null || offset < size) {
    if (aborted()) throw new AddonFileError('aborted');
    let resp;
    try {
      resp = await ApiBinary.one('addonDocumentFileReadRequest', { grant, offset, len: ADDON_FILE_CHUNK_BYTES });
    } catch (e) {
      throw new AddonFileError(e?.code || 'failed', e?.message);
    }
    const availability = availabilityOf(resp);
    if (availability === 'Fetching') {
      if (waited >= FETCH_BUDGET_MS) throw new AddonFileError('Fetching');
      const delay = FETCH_RETRY_MS[Math.min(attempt, FETCH_RETRY_MS.length - 1)];
      attempt += 1;
      waited += delay;
      await sleep(delay);
      continue;
    }
    if (availability !== 'Local') throw new AddonFileError(availability || 'NotFound');
    if (size === null) {
      size = Number(resp.size ?? 0);
      mime = String(resp.mime ?? '');
      if (!Number.isSafeInteger(size) || size < 0) throw new AddonFileError('failed', 'invalid file size');
      if (size > maxBytes) throw new AddonFileError('too_large');
      out = new Uint8Array(size);
    }
    const piece = resp.bytes instanceof Uint8Array ? resp.bytes : new Uint8Array(resp.bytes ?? []);
    if (offset + piece.length > size || (piece.length === 0 && offset < size)) {
      throw new AddonFileError('failed', 'incomplete file');
    }
    out.set(piece, offset);
    offset += piece.length;
  }
  return { mime, bytes: out ?? new Uint8Array(0) };
}
