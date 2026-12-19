// ===== File: modules/s3/transfer-plan.js - how a file is cut into parts, and the XML of a transfer in parts =====
//
// S3-7-KOMUNIKATY.md §3: a small file goes in one request, a large one in
// parts. S3 takes 1-10000 parts of at least 5 MiB (the last may be smaller)
// and at most 5 GiB each.

const MIB = 1024 ** 2;
export const ONE_REQUEST_MAX = 16 * MIB;
export const PART_SIZE = 16 * MIB;
export const MAX_PARTS = 10_000;
export const MAX_FILE = 5 * 1024 ** 4;

/** `{ parts: 0 }` for one request, else `{ partSize, parts }`; `null` for a file larger than S3 keeps. */
export function planTransfer(size) {
  if (size > MAX_FILE) return null;
  if (size <= ONE_REQUEST_MAX) return { partSize: size, parts: 0 };
  const least = Math.ceil(size / MAX_PARTS / MIB) * MIB;
  const partSize = Math.max(PART_SIZE, least);
  return { partSize, parts: Math.ceil(size / partSize) };
}

/** The bytes of part `n` (from 1) as `{ from, to }` for `File.slice`. */
export function partRange(plan, n, size) {
  const from = (n - 1) * plan.partSize;
  return { from, to: Math.min(from + plan.partSize, size) };
}

const unescape = (s) => s.replace(/&(lt|gt|quot|apos|amp|#(\d+));/g, (m, name, code) => (code ? String.fromCodePoint(Number(code)) : { lt: '<', gt: '>', quot: '"', apos: "'", amp: '&' }[name]));
const tag = (xml, name) => {
  const m = new RegExp(`<${name}>([\\s\\S]*?)</${name}>`).exec(String(xml || ''));
  return m ? unescape(m[1]) : '';
};

export const uploadIdOf = (xml) => tag(xml, 'UploadId');

/** The storage's refusal in an answer, also in one that came with 200 (S3 answers so when putting parts together fails). */
export function storageError(xml) {
  return /<Error[\s>]/.test(String(xml || '')) ? { code: tag(xml, 'Code'), message: tag(xml, 'Message') } : null;
}

const escapeXml = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));

/** The body that puts the parts together; `etags` is `Map(number -> ETag)`. */
export function completeXml(etags) {
  const parts = [...etags].sort((a, b) => a[0] - b[0]).map(([n, etag]) => `<Part><PartNumber>${n}</PartNumber><ETag>${escapeXml(etag)}</ETag></Part>`);
  return `<CompleteMultipartUpload>${parts.join('')}</CompleteMultipartUpload>`;
}
