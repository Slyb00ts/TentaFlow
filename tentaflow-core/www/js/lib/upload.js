// ===== File: lib/upload.js - a file sent to the server in parts, for one request that names it =====
//
// Whoever takes it over takes it once. The server forgets a file that nobody took over when the
// connection it came over ends.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';

const PART_BYTES = 512 * 1024;

/** The file was changed or removed on the disk since it was picked. */
export class UnreadableFile extends Error {}

/**
 * Sends the file and resolves to the id a request names it by. `onPart` hears how much of it is
 * there (0 to 1). Aborted or failed, the server is told to forget what it got.
 */
export async function sendFile(file, { signal, onPart } = {}) {
  const uploadId = crypto.randomUUID();
  const totalChunks = Math.max(1, Math.ceil(file.size / PART_BYTES));
  try {
    for (let seq = 0; seq < totalChunks; seq += 1) {
      signal?.throwIfAborted();
      const part = file.slice(seq * PART_BYTES, (seq + 1) * PART_BYTES);
      const buffer = await part.arrayBuffer().catch(() => { throw new UnreadableFile(file.name); });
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
