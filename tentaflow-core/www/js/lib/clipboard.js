// ===== File: lib/clipboard.js - copying text the reader asked for, shared by every screen =====

/** Copies `text` to the clipboard; resolves `false` when the browser refuses. */
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}
