// =============================================================================
// File: components/tf-org-tree.test.js
// Description: The organization chart component: what is drawn by default (three
//   expanded levels, "+N" on the folded rest), expansion, selection, the ARIA
//   tree and its keyboard, the path highlight, units view, level of detail,
//   drawing only what is near the viewport, pan / zoom, and the standalone SVG.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { window } = await import('../sdk-runtime/_dom-test-harness.js');
await import('./tf-org-tree.js');
const { buildTreeModel } = await import('../modules/org-structure/tree.js');
const { labels, meHex, sampleView, t } = await import('../modules/org-structure/tree-fixture.js');

const model = () => buildTreeModel(sampleView(), { t, meHex });

function mount(m = model()) {
  document.body.innerHTML = '';
  const el = document.createElement('tf-org-tree');
  document.body.appendChild(el);
  el.labels = labels;
  el.model = m;
  el._render();
  return el;
}

function key(el, name, extra = {}) {
  el.querySelector('.tf-orgtree__svg').dispatchEvent(new window.KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...extra }));
}

const card = (el, id) => el.querySelector(`.ot-card[data-node="${id}"]`);

test('the SVG export is standalone, fully expanded and escapes what the data says', () => {
  const view = sampleView();
  view.assignments[0].displayName = '<script>alert(1)</script> & "Co"';
  const el = mount(buildTreeModel(view, { t, meHex }));
  const out = el.toSvg({ theme: 'light' });
  assert.match(out.svg, /^<svg xmlns="http:\/\/www\.w3\.org\/2000\/svg"/);
  assert.match(out.svg, /<style>/);
  assert.equal(out.svg.includes('<script>'), false);
  assert.match(out.svg, /&lt;script&gt;/);
  for (const name of ['Marek Nowak', 'Ewa Wiśniewska', 'Renata Kot']) assert.ok(out.svg.includes(name), name);
  assert.equal((out.svg.match(/class="ot-card[ "]/g) ?? []).length, 16);
  assert.ok(out.width > 500 && out.height > 300);
  assert.equal(out.svg.includes('var(--'), false, 'a file on disk has no theme tokens');
});

// ---- edit mode -------------------------------------------------------------------------------

