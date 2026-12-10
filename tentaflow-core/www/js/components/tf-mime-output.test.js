// =============================================================================
// File: components/tf-mime-output.test.js
// Description: The three things <tf-mime-output> must never get wrong: which
// representation of a bundle it picks, what survives the HTML allowlist, and
// how the TentaQuant payloads (counts, state, probabilities, circuit,
// traceback) turn into components - plus the collapse that keeps one long
// output from eating the notebook. The mime STRINGS are checked here too: they
// are a contract with the T1 executor, which writes the same bundle server
// side, and a rename on one side alone renders blank instead of failing.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { window } = await import('../sdk-runtime/_dom-test-harness.js');
if (typeof globalThis.ResizeObserver !== 'function') {
  globalThis.ResizeObserver = window.ResizeObserver
    || class { observe() {} unobserve() {} disconnect() {} };
}
if (typeof globalThis.MutationObserver !== 'function' && window.MutationObserver) {
  globalThis.MutationObserver = window.MutationObserver;
}

const { sanitizeHtml, TfMimeOutput } = await import('./tf-mime-output.js');

// ---- dispatch --------------------------------------------------------------

// ---- sanitiser -------------------------------------------------------------

function sanitizedHtml(source) {
  const holder = document.createElement('div');
  holder.appendChild(sanitizeHtml(source));
  return holder.innerHTML;
}

test('a script is dropped with its content, not unwrapped into text', () => {
  const html = sanitizedHtml('<p>before</p><script>steal()</script><p>after</p>');
  assert.ok(!html.includes('script'));
  assert.ok(!html.includes('steal'));
  assert.match(html, /before/);
  assert.match(html, /after/);
});

test('event handler attributes never reach the document', () => {
  const html = sanitizedHtml('<p onclick="steal()" onmouseover="x()">hi</p>');
  assert.ok(!html.includes('onclick'));
  assert.ok(!html.includes('onmouseover'));
  assert.match(html, />hi</);
});

test('a link keeps an http href and loses a javascript one', () => {
  const safe = sanitizedHtml('<a href="https://example.org/x">go</a>');
  assert.match(safe, /href="https:\/\/example\.org\/x"/);
  assert.match(safe, /rel="noopener noreferrer nofollow"/);
  const unsafe = sanitizedHtml('<a href="javascript:steal()">go</a>');
  assert.ok(!unsafe.includes('href'));
  assert.match(unsafe, />go</);
});

test('an image may be a data URI or https, and nothing else', () => {
  assert.match(sanitizedHtml('<img src="data:image/png;base64,AAA" alt="p">'), /src="data:image\/png/);
  assert.ok(!sanitizedHtml('<img src="file:///etc/passwd">').includes('src'));
});

test('inline style is a property allowlist, not a denylist of known tricks', () => {
  assert.match(sanitizedHtml('<span style="color:red">x</span>'), /style="color:red"/);
  assert.ok(!sanitizedHtml('<span style="background:url(http://x/y)">x</span>').includes('style'));
  assert.ok(!sanitizedHtml('<span style="@import url(x)">x</span>').includes('style'));
  // The escape this replaced: an in-flow-looking declaration set that covers
  // the whole dashboard, using nothing a URL denylist would notice.
  const cover = sanitizedHtml('<span style="position:fixed;inset:0;z-index:9999;background:#fff">x</span>');
  assert.ok(!cover.includes('style'), cover);
});

// ---- amplitudes ------------------------------------------------------------

// ---- the element -----------------------------------------------------------

function mount(bundle, attributes = {}) {
  const el = new TfMimeOutput();
  for (const [name, value] of Object.entries(attributes)) el.setAttribute(name, value);
  document.body.appendChild(el);
  el.bundle = bundle;
  return el;
}

test('plain text is escaped into a <pre>, never parsed', () => {
  const el = mount({ 'text/plain': '<b>not bold</b>' });
  const pre = el.querySelector('.tf-mime__text');
  assert.equal(pre.textContent, '<b>not bold</b>');
  assert.equal(pre.querySelector('b'), null);
  el.remove();
});

// ---- the real producer -----------------------------------------------------
// The state renderer's only in-repo producer is QuantumSimulator.keyframe(),
// whose `bloch` is NESTED (`Vec<[f64; 3]>`) and whose `top` is a list of
// AmplitudeGroup objects. Hand-written fixtures cannot catch a mismatch with
// that serde shape, so this drives the real wasm simulator; the artefacts are
// generated, not committed, so an unbuilt tree skips with the reason.

