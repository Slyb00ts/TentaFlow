// =============================================================================
// File: lib/read-only.js
// Description: The screens an auditor reads without changing anything. The server
//       refuses their changes; here what would change something is left out:
//       `data-write` on a button takes it away (css), and `lockForReaders`
//       leaves the fields that show a setting, without letting them be changed.
//       The ones that only search or filter stand in a `data-finds`.
// =============================================================================

const FIELDS = 'tf-input, tf-select, tf-toggle, tf-textarea, input, select, textarea';

export const readsOnly = () => document.body.hasAttribute('data-read-only');

/** Keeps the fields under `host` disabled for who only reads, also those drawn later. */
export function lockForReaders(host, fields = FIELDS) {
  if (!host || !readsOnly()) return;
  const lock = () => {
    for (const field of host.querySelectorAll(fields)) if (!field.closest('[data-finds]') && !field.hasAttribute('disabled')) field.setAttribute('disabled', '');
  };
  lock();
  new MutationObserver(lock).observe(host, { childList: true, subtree: true });
}
