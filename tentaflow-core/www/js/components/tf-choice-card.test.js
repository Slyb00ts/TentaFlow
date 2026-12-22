// =============================================================================
// File: components/tf-choice-card.test.js
// Description: Tests for <tf-choice-card> / <tf-choice-group> - the card that
// presents one option of an irreversible architectural choice. The states that
// matter are the ones a wizard gets wrong: the consequence list, the exclusive
// selection, and the UNAVAILABLE option that must still say what to install.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { window } = await import('../sdk-runtime/_dom-test-harness.js');
if (typeof globalThis.MutationObserver !== 'function' && window.MutationObserver) {
  globalThis.MutationObserver = window.MutationObserver;
}

const { TfChoiceCard } = await import('./tf-choice-card.js');

// ---- helpers ---------------------------------------------------------------

function makeCard(attrs = {}, features = null) {
  const card = new TfChoiceCard();
  for (const [k, v] of Object.entries(attrs)) card.setAttribute(k, v);
  if (features) card._pendingFeatures = features;
  return card;
}

function mountCard(attrs = {}, features = null) {
  const card = makeCard(attrs);
  document.body.appendChild(card);
  if (features) card.features = features;
  return card;
}

const NATIVE = {
  value: 'native', icon: 'zap', heading: 'Native', pill: 'default', 'pill-tone': 'warn',
  description: 'Trusted local execution as the service user.',
};

// ---------------------------------------------------------------------------
// Card content - the mockup's mode-card, part by part
// ---------------------------------------------------------------------------

test('card: an unsafe icon name is rejected (no markup injection)', () => {
  const card = mountCard({ ...NATIVE, icon: '"><script>x</script>' },
    [{ icon: '"><img>', text: 'y' }]);
  assert.equal(card.querySelectorAll('svg').length, 0);
  assert.equal(card.querySelector('script'), null);
});

// ---------------------------------------------------------------------------
// Selected / disabled
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Group - exclusivity, keyboard, ARIA
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// CSS contract
// ---------------------------------------------------------------------------
