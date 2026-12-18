// ===== File: lib/generated-documents.js - generated files (DOCX/PPTX/XLSX/PDF) in the browser =====
//
// A generated document lives on the node that made it; the browser reads it in
// 512 KiB ranges (one binary frame each) and hands it over as a download, or
// opens a PDF in a new tab. Shared by the chat card and the Dokumenty screen.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { downloadBytes } from '/js/lib/download.js';
import { escapeHtml } from '/js/utils.js';
import '/js/components/tf-chip.js';

const CHUNK = 512 * 1024;
const FORMAT_TONE = { docx: 'info', pdf: 'critical', pptx: 'warning', xlsx: 'success' };

/** Bytes and mime of a generated document. */
export async function readGenerated(id) {
  const parts = [];
  let offset = 0;
  let total = Infinity;
  let mime = 'application/octet-stream';
  while (offset < total) {
    const body = await ApiBinary.action('documentsGeneratedReadRequest', { id, offset, length: CHUNK });
    const bytes = body.bytes instanceof Uint8Array ? body.bytes : new Uint8Array(body.bytes || []);
    total = Number(body.totalSize) || 0;
    mime = body.mime || mime;
    if (bytes.length === 0) break;
    parts.push(bytes);
    offset += bytes.length;
  }
  const out = new Uint8Array(offset);
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return { bytes: out, mime };
}

export async function downloadGenerated(doc) {
  const { bytes, mime } = await readGenerated(doc.id);
  downloadBytes(doc.fileName, bytes, mime);
}

/** Opens a PDF in a new tab; the blob URL outlives the tab's first load. */
export async function openGeneratedPdf(doc) {
  // Opened before the read: a tab opened after an await is a blocked pop-up.
  const tab = window.open('', '_blank');
  let bytes;
  try {
    ({ bytes } = await readGenerated(doc.id));
  } catch (err) {
    tab?.close();
    throw err;
  }
  const url = URL.createObjectURL(new Blob([bytes], { type: 'application/pdf' }));
  if (tab) tab.location.href = url;
  else window.location.assign(url);
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

/** Format badge (DOCX, PDF, ...) as a static tag. */
export function formatTag(format) {
  const f = String(format || '').toLowerCase();
  return `<tf-chip variant="tag" size="sm" tone="${FORMAT_TONE[f] || 'neutral'}" label="${escapeHtml(f.toUpperCase())}"></tf-chip>`;
}

/** File size as people read it (184 KB, 2,3 MB). */
export function formatSize(bytes, locale) {
  const n = Number(bytes) || 0;
  if (n < 1024) return `${n} B`;
  const fmt = (v) => new Intl.NumberFormat(locale, { maximumFractionDigits: v < 10 ? 1 : 0 }).format(v);
  if (n < 1024 * 1024) return `${fmt(n / 1024)} KB`;
  return `${fmt(n / 1024 / 1024)} MB`;
}
