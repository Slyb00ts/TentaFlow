// ===== File: lib/picture.js - a picture for one question to a model: checked, shown and sent in parts =====
//
// The model gets the very file that was picked. The server forgets it once it is used, or when the
// connection it came over ends.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';

export const PICTURE_TYPES = 'image/png,image/jpeg,image/webp';
// The server checks the same limits (dispatch/picture.rs); here they spare a needless upload.
const MAX_BYTES = 20 * 1024 * 1024;
const MAX_PIXELS = 64_000_000;
const PART_BYTES = 512 * 1024;
// The longer side of what a conversation keeps to show.
const PREVIEW_PX = 480;
const LIMITS = { mb: MAX_BYTES / 1024 / 1024, mpx: MAX_PIXELS / 1e6 };

export const T = (key, params) => I18n.t(`picture.${key}`, { ...LIMITS, ...params });

/** Its message is what the person reads. */
export class PictureRefused extends Error {
  constructor(reason) {
    super(T(`refused_${reason}`));
    this.reason = reason;
  }
}

// By the first bytes, because a name or a type says only what somebody called the file.
function isPicture(head) {
  const at = (place, ...bytes) => bytes.every((byte, i) => head[place + i] === byte);
  const png = at(0, 0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a);
  const jpeg = at(0, 0xff, 0xd8, 0xff);
  const webp = at(0, 0x52, 0x49, 0x46, 0x46) && at(8, 0x57, 0x45, 0x42, 0x50);
  return png || jpeg || webp;
}

export const looksLikePicture = async (file) => isPicture(new Uint8Array(await file.slice(0, 12).arrayBuffer()));

/** Reads the size of the picture without unpacking it: a browser does that only to paint it. */
function loaded(url) {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => resolve(image);
    image.onerror = () => reject(new PictureRefused('format'));
    image.src = url;
  });
}

function shrunk(image) {
  const scale = Math.min(1, PREVIEW_PX / Math.max(image.naturalWidth, image.naturalHeight));
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
  canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
  const context = canvas.getContext('2d');
  // JPEG has no transparency and would turn it black.
  context.fillStyle = '#fff';
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.drawImage(image, 0, 0, canvas.width, canvas.height);
  return canvas.toDataURL('image/jpeg', 0.8);
}

/**
 * Checks a picked file. Resolves to `{ file, name, width, height, preview }`, where `preview` is a
 * small copy as a data URL; rejects with `PictureRefused`.
 */
export async function openPicture(file) {
  if (file.size > MAX_BYTES) throw new PictureRefused('size');
  const real = await looksLikePicture(file).catch(() => { throw new PictureRefused('read_failed'); });
  if (!real) throw new PictureRefused('format');
  const url = URL.createObjectURL(file);
  try {
    const image = await loaded(url);
    const { naturalWidth: width, naturalHeight: height } = image;
    if (width * height > MAX_PIXELS) throw new PictureRefused('pixels');
    return { file, name: file.name, width, height, preview: shrunk(image) };
  } finally {
    URL.revokeObjectURL(url);
  }
}

/**
 * Sends the file in parts and resolves to the id a question names it by. `onPart` hears how much of
 * it is there (0 to 1). Aborted or failed, the server is told to forget what it got.
 */
export async function sendPicture(file, { signal, onPart } = {}) {
  const uploadId = crypto.randomUUID();
  const totalChunks = Math.ceil(file.size / PART_BYTES);
  try {
    for (let seq = 0; seq < totalChunks; seq += 1) {
      signal?.throwIfAborted();
      const part = file.slice(seq * PART_BYTES, (seq + 1) * PART_BYTES);
      // A file changed or removed on the disk since it was picked can no longer be read.
      const buffer = await part.arrayBuffer().catch(() => { throw new PictureRefused('read_failed'); });
      signal?.throwIfAborted();
      await ApiBinary.action('documentsUploadChunkRequest', { uploadId, seq, totalChunks, bytes: new Uint8Array(buffer) });
      onPart?.((seq + 1) / totalChunks);
    }
    signal?.throwIfAborted();
  } catch (err) {
    // Without a connection it forgets by itself.
    ApiBinary.action('documentsUploadDiscardRequest', { uploadId }).catch(() => {});
    throw err;
  }
  return uploadId;
}

/** Why the server turned a picture down (dispatch/picture.rs); null for any other failure. */
export function pictureStop(raw) {
  const [, reason] = /chat picture refused \((gone|message|size|pixels|format|model)\)/.exec(raw) ?? [];
  return reason ? new PictureRefused(reason) : null;
}

/**
 * Whether a question with a picture gets an answer from this flow and model: `{ reads, models,
 * refusal }`, where `models` are the ones the person may ask instead, the usual choice first, and
 * `refusal` is a sentence when there are none.
 */
export async function pictureReaders({ flowId, modelId } = {}) {
  const { reads, models, refusal } = await ApiBinary.one('imageAppsModelsRequest', { flowId, modelId });
  const [why, about] = typeof refusal === 'string' ? [refusal] : Object.entries(refusal ?? {})[0] ?? [];
  return { reads, models: models.map(({ id }) => id), refusal: why ? T(`none_${why}`, about) : '' };
}
