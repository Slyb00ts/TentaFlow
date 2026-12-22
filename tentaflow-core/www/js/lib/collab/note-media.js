// =============================================================================
// File: lib/collab/note-media.js
// Purpose: Attachments of a collab document, read inside this tab only.
//          - Attachments (`att:<file_id>`): `ReadAttachment` gives a read grant
//            bound to this connection, the bytes come through
//            lib/addon-files.js and become a `blob:` URL.
//          - Web images (`http(s)`): never requested by the page. "Load" asks
//            Core (`FetchImage`, save=false) for the bytes, which reach only
//            this tab; "save in note" (save=true) stores them as an attachment
//            and answers its file id.
//          Blob URLs live in one per-tab cache with reference counts; one no
//          view uses any more is revoked after a short delay (a re-render of
//          the same note takes it back meanwhile); a change of the signed-in
//          user revokes them all, and a load that finishes after it is
//          dropped (its URL revoked, its reads stopped at the next chunk).
// Example: const lease = attachmentImage(entry, fileId);
//          lease.promise.then((url) => { img.src = url; });
//          lease.release();
// =============================================================================

import { readAddonFile } from '/js/lib/addon-files.js';
import { downloadBytes } from '/js/lib/download.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { isRasterImage } from '/js/lib/external-image.js';
import { EDITOR_IMAGE_MAX_BYTES } from '/js/lib/editor/images.js';

// A blob URL nobody shows is revoked after this delay.
const REVOKE_DELAY_MS = 30_000;
// FetchImage downloads and checks the image on the server; give it time.
const FETCH_TIMEOUT_MS = 90_000;

/// Error of an image task; `code` is a `CollabTaskError` name (`denied`,
/// `private_address`, `not_image`, `too_large`, `failed`, `rate_limited`,
/// `not_found`), `not_displayable`, `offline`, `busy` or a read
/// availability.
class ImageTaskError extends Error {
  constructor(code) {
    super(code);
    this.code = code;
  }
}

// key -> { url, refs, promise, timer }
const cache = new Map();

// Images of the previous user's notes are not the next user's: a change of
// the signed-in user revokes them all.
// A load started in another session than the current one ended with it.
const sessionEnded = (session) => () => ApiBinary.sessionGeneration() !== session;

ApiBinary.onSessionChange(() => {
  for (const item of cache.values()) {
    if (item.timer !== null) clearTimeout(item.timer);
    if (item.url !== null) URL.revokeObjectURL(item.url);
  }
  cache.clear();
});

function lease(key, load) {
  let item = cache.get(key);
  if (!item) {
    item = { url: null, refs: 0, timer: null, promise: null };
    const ended = sessionEnded(ApiBinary.sessionGeneration());
    item.promise = load(ended).then((url) => {
      if (ended()) {
        URL.revokeObjectURL(url);
        throw new ImageTaskError('offline');
      }
      item.url = url;
      // Nobody waited for it any more: drop it like a released one.
      if (item.refs === 0) scheduleRevoke(key, item);
      return url;
    }, (error) => {
      if (cache.get(key) === item) cache.delete(key);
      throw error;
    });
    cache.set(key, item);
  }
  item.refs += 1;
  if (item.timer !== null) {
    clearTimeout(item.timer);
    item.timer = null;
  }
  let released = false;
  return {
    promise: item.promise,
    release: () => {
      if (released) return;
      released = true;
      item.refs -= 1;
      if (item.refs === 0 && item.url !== null) scheduleRevoke(key, item);
    },
  };
}

function scheduleRevoke(key, item) {
  if (item.timer !== null) return;
  item.timer = setTimeout(() => {
    item.timer = null;
    if (item.refs > 0) return;
    if (cache.get(key) === item) cache.delete(key);
    URL.revokeObjectURL(item.url);
  }, REVOKE_DELAY_MS);
  // Under Node (unit tests) a pending revoke must not keep the process up.
  item.timer.unref?.();
}

function blobUrl(mime, bytes) {
  const type = String(mime || '').split(';')[0].trim().toLowerCase();
  if (!isRasterImage(type)) throw new ImageTaskError('not_displayable');
  return URL.createObjectURL(new Blob([bytes], { type }));
}

const offlineAware = (error) => {
  const code = error?.message;
  if (code === 'offline' || code === 'connection_lost' || code === 'closed') throw new ImageTaskError('offline');
  if (code === 'timeout') throw new ImageTaskError('failed');
  throw error;
};

async function readAttachment(entry, fileId, maxBytes, ended) {
  const reply = await entry.request(
    { kind: 'read_attachment', fileId },
    (f) => (f.kind === 'attachment' && f.fileId === fileId) || f.kind === 'resync',
  ).catch(offlineAware);
  if (ended()) throw new ImageTaskError('offline');
  if (reply.kind === 'resync') throw new ImageTaskError('busy');
  if (!reply.grant) throw new ImageTaskError(reply.error || 'not_found');
  let file;
  try {
    file = await readAddonFile(reply.grant, { maxBytes, aborted: ended });
  } catch (e) {
    if (ended()) throw new ImageTaskError('offline');
    throw new ImageTaskError(e?.code === 'RateLimited' ? 'rate_limited' : (e?.code || 'failed'));
  }
  if (ended()) throw new ImageTaskError('offline');
  return { ...file, name: reply.name };
}

export async function downloadAttachment(entry, fileId, canceled) {
  const sessionClosed = sessionEnded(ApiBinary.sessionGeneration());
  const handle = entry.handle;
  const ended = () => sessionClosed() || canceled() || entry.handle !== handle || !entry.joined;
  const file = await readAttachment(entry, fileId, 512 * 1024 * 1024, ended);
  if (ended()) return;
  // A different author can set the filename and MIME type. Keep a single
  // neutral download, even for HTML, SVG or a misleading path.
  const name = String(file.name ?? '').split(/[\\/]/).pop()
    .replace(/[<>:"|?*\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/g, '_')
    .replace(/^[. ]+|[. ]+$/g, '');
  downloadBytes(name || 'attachment', file.bytes);
}

/// The `blob:` URL of attachment `fileId` of `entry`'s document.
export function attachmentImage(entry, fileId) {
  return lease(`att\u0000${entry.addonId}\u0000${entry.docId}\u0000${fileId}`, async (ended) => {
    const file = await readAttachment(entry, fileId, EDITOR_IMAGE_MAX_BYTES, ended);
    return blobUrl(file.mime, file.bytes);
  });
}

function fetchImage(entry, url, save) {
  const seq = entry.nextTaskSeq();
  return entry.request(
    { kind: 'fetch_image', seq, url, save },
    (f) => (f.kind === 'fetched_image' && f.seq === seq) || f.kind === 'resync',
    FETCH_TIMEOUT_MS,
  ).catch(offlineAware).then((reply) => {
    if (reply.kind === 'resync') throw new ImageTaskError('busy');
    if (reply.error) throw new ImageTaskError(reply.error);
    return reply;
  });
}

/// A web image loaded through Core into this tab (never requested by the
/// page itself).
export function externalImage(entry, url) {
  return lease(`web\u0000${entry.addonId}\u0000${entry.docId}\u0000${url}`, async (ended) => {
    const reply = await fetchImage(entry, url, false);
    if (ended()) throw new ImageTaskError('offline');
    if (!(reply.data instanceof Uint8Array)) throw new ImageTaskError('failed');
    return blobUrl(reply.mime, reply.data);
  });
}

/// Stores the web image `url` as an attachment of the document (Write handle)
/// and resolves with the new file id.
export async function saveExternalImage(entry, url) {
  const ended = sessionEnded(ApiBinary.sessionGeneration());
  const reply = await fetchImage(entry, url, true);
  if (ended()) throw new ImageTaskError('offline');
  if (typeof reply.fileId !== 'string' || !reply.fileId) throw new ImageTaskError('failed');
  return reply.fileId;
}
