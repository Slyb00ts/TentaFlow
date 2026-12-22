// ============ File: attachment.test.js - A file of the reader is told from the attached one by the rules Core records it under. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.MutationObserver ??= window.MutationObserver;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
globalThis.fetch = async (url) => (String(url).startsWith('file:')
  ? new Response(readFileSync(new URL(url)), { headers: { 'Content-Type': 'application/wasm' } })
  : new Response(readFileSync(new URL(`../../..${url}`, import.meta.url)), { headers: { 'Content-Type': 'application/json' } }));
localStorage.setItem('tentaflow_lang', 'en');
const { I18n } = await import('/js/i18n.js');
await I18n.init();
const { attachmentDigest, comparePicked, comparison } = await import('./attachment.js');

/// Digests of `fingerprint` in material.rs for a file from a chat, counted apart from this code.
const plan = 'd0d1a0692b82259f9fbff2a37e5f3e48655aec0d986ac3116a3460b25fb2d231';
const known = [
  ['Plan prac\n', plan],
  ['Plan prac\r\n', 'fea998bb3249f95f1b061246a8f00dd6354fbe90d6217f9a2ba3680d4a51d25e'],
  ['\ufeffPlan prac\n', '328e22b5c092956b2fe0e7c8d78f0ad43bc09a5c0d7c821a871debe7362d0285'],
  ['Zażółć gęślą jaźń 🦊\n', '2fee5b38cc988013d32d486e4c73a80f3bd81f79d8632e09a5a416827d7c10b1'],
];
const utf8 = (text) => new TextEncoder().encode(text);
const file = (read, size = 10) => ({ name: 'Jan Kowalski.txt', size, arrayBuffer: read });
const holding = (text) => file(async () => utf8(text).buffer);

test('the digest of a file is the one Core records, down to its line ends and encoding mark', async () => {
  for (const [text, digest] of known) assert.equal(await attachmentDigest(utf8(text)), digest, JSON.stringify(text));
});

test('the answer is about the file picked last and names no file', async () => {
  document.body.innerHTML = comparison({ digest: plan });
  const input = document.querySelector('tf-file-input');
  const answer = () => document.querySelector('[role="status"]').textContent.trim();
  const says = (key) => assert.ok(answer().startsWith(I18n.t('governance.' + key)), `${key}: ${answer()}`);
  let done;
  input.addEventListener('change', (event) => { done = comparePicked(event); });
  const pick = (...files) => {
    input.dispatchEvent(new window.CustomEvent('change', { bubbles: true, detail: { files } }));
    return done;
  };

  await pick(holding('Plan prac\n'));
  says('compare_same');
  // A picker closed without a choice changes nothing.
  await pick();
  says('compare_same');
  await pick(holding('Plan prac\r\n'));
  says('compare_different');
  await pick(file(async () => { throw new DOMException('gone', 'NotReadableError'); }));
  says('compare_failed');
  await pick(file(() => assert.fail('a file the chat refuses is not read'), 256 * 1024 + 1));
  says('compare_different');
  assert.match(answer(), /256 KB/);

  let slow;
  const first = pick(file(() => new Promise((resolve) => { slow = resolve; })));
  says('compare_running');
  await pick(holding('Plan prac\r\n'));
  slow(utf8('Plan prac\n').buffer);
  await first;
  says('compare_different');
  assert.doesNotMatch(document.body.innerHTML, /Kowalski|Plan prac/);
});
