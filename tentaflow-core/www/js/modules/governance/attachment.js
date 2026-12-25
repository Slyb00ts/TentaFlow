// ============ File: attachment.js - Tell in the browser whether a file the reader holds is the one attached to a chat message. ============

import { bytesToHex, escapeHtml as e, formatBytes } from '/js/utils.js';
import { btn, t, tr } from './widgets.js';
import '/js/components/tf-file-input.js';

// The most the chat takes (LARGEST in tentaflow-console/src/chat/files.rs).
const MAX_FILE_BYTES = 256 * 1024;
const encoder = new TextEncoder();
const sha256 = async (bytes) => new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));

function u64(value) {
  const bytes = new Uint8Array(8);
  new DataView(bytes.buffer).setBigUint64(0, BigInt(value), true);
  return bytes;
}

/// The digest Core gives a file attached to a message: `fingerprint` in material.rs, over the file as
/// its only element. It covers every byte that was sent, also an encoding mark and the ends of lines.
/// Core keeps these rules for as long as it keeps the name of the format.
export async function attachmentDigest(content) {
  const fields = [
    encoder.encode('TentaFlow.DirectInput.1'), encoder.encode('chat_file'), u64(1),
    encoder.encode('file'), u64(content.length), encoder.encode(bytesToHex(await sha256(content))),
  ];
  return bytesToHex(await sha256(Uint8Array.from(fields.flatMap((field) => [...u64(field.length), ...field]))));
}

async function compare(file, digest) {
  // The chat takes nothing bigger, so there is no need to read it.
  if (file.size > MAX_FILE_BYTES) return 'too_big';
  try {
    return await attachmentDigest(new Uint8Array(await file.arrayBuffer())) === digest ? 'same' : 'different';
  } catch {
    return 'failed';
  }
}

const outcomes = {
  same: ['ok', 'compare_same', 'compare_same_text'],
  different: ['', 'compare_different', 'compare_different_text'],
  too_big: ['', 'compare_different', 'compare_too_big'],
  failed: ['', 'compare_failed', 'compare_failed_text'],
};

/// Stands in the version whose digest it holds. The reader knows that the file stays here before picking one.
export const comparison = ({ digest }) => `<div class="dg-compare" data-digest="${e(digest)}">
  <div><p class="dg-hint">${tr('compare_hint')}</p>${btn('compare_file', 'compare', 'secondary', 'icon="diff"')}</div>
  <tf-file-input hidden no-drop></tf-file-input><div role="status"></div></div>`;

export const pickFile = (section) => section.querySelector('.dg-compare tf-file-input').open();

/// Answers in place for the file picked last. Neither its name nor anything read from it is shown or kept.
export async function comparePicked(event) {
  const input = event.target;
  const [file] = event.detail.files;
  // Lets the same file be picked again, changed meanwhile or not.
  input.clear();
  if (!file) return;
  const box = input.closest('.dg-compare');
  const status = box.querySelector('[role="status"]');
  status.innerHTML = `<p class="dg-hint">${tr('compare_running')}</p>`;
  const waiting = status.firstElementChild;
  const [tone, name, text] = outcomes[await compare(file, box.dataset.digest)];
  // Another file was picked meanwhile, or the page is gone.
  if (!waiting.isConnected) return;
  status.innerHTML = `<div class="dg-banner ${tone}"><p><strong>${tr(name)}.</strong> ${e(t(text, { max: formatBytes(MAX_FILE_BYTES) }))}</p></div>`;
}
