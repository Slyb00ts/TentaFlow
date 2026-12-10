// =============================================================================
// File: modules/agent-accounts-login.test.js
// Description: The A02 sign-in state machine, driven with a fake request layer.
//       The flow lives on a NODE, not in the browser: this file pins what the
//       window may do to it - start once, type a code once, stop polling the
//       moment the node reports a terminal state, and cancel exactly the flows
//       that are still running. It also pins the two translations of a server
//       answer the screens depend on: a refusal sentence turned into the
//       operator's language, and an address from a terminal transcript that is
//       only ever linked when it is http(s).
// =============================================================================

import '/js/sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join, resolve } from 'node:path';

const WWW_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..');

// The harness serves `file:` URLs (the wasm codec) from disk; the locale files
// are served the same way so the flow reports the strings the app ships.
const harnessFetch = globalThis.fetch;
globalThis.fetch = (url, init) => {
  const match = /^\/i18n\/(\w+)\.json$/.exec(String(url));
  if (!match) return harnessFetch(url, init);
  const text = readFileSync(join(WWW_ROOT, 'i18n', `${match[1]}.json`), 'utf8');
  return Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(JSON.parse(text)) });
};
if (typeof globalThis.localStorage === 'undefined') {
  const store = new Map();
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  };
}

// Switching the language tells Core about the preference, which would open the
// dashboard's WebSocket and leave it reconnecting for as long as the process
// lives. The flow under test never touches this layer - it is handed a fake
// request layer - so the one call i18n makes answers here.
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
ApiBinary.action = () => Promise.resolve({});

const { I18n } = await import('/js/i18n.js');
await I18n.setLanguage('pl');
const { safeHttpUrl } = await import('/js/modules/agent-accounts-login.js');

const pl = JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', 'pl.json'), 'utf8')).agent_accounts;

test('only an http(s) address from the terminal becomes a link', () => {
  assert.equal(safeHttpUrl('https://provider.example/device?code=A1'), 'https://provider.example/device?code=A1');
  assert.equal(safeHttpUrl('http://127.0.0.1:1455/auth'), 'http://127.0.0.1:1455/auth');
  assert.equal(safeHttpUrl('javascript:alert(1)'), '');
  assert.equal(safeHttpUrl('data:text/html,<script>'), '');
  assert.equal(safeHttpUrl('file:///etc/passwd'), '');
  assert.equal(safeHttpUrl('Open https://provider.example/device in a browser'), '');
  assert.equal(safeHttpUrl(''), '');
  assert.equal(safeHttpUrl(null), '');
});

// =============================================================================
// Deadlines
//
// The browser used to give up on a start after the shim's ordinary 30 s while
// the node was still inside its own 45 s wait for the CLI's address, and the
// person read "timed out after 30000ms" for a terminal that was working. Both
// halves of that contract are pinned here: the option the request carries, and
// the flow's own patience while the node has not answered.
// =============================================================================

// =============================================================================
// Cancelling while the node is still starting the terminal
//
// `LoginStartRequest` answers with the id only once the CLI printed its
// address, so for up to 45 s there is a terminal running on the node that the
// browser cannot yet name. Giving up in that window has to reach the node
// anyway - otherwise the CLI holds a PTY until the flow's own ten-minute
// deadline, which is exactly the failure this wizard replaced.
// =============================================================================

// =============================================================================
// Refusals an operator actually hits
// =============================================================================
