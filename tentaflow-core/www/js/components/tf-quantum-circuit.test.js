// =============================================================================
// File: components/tf-quantum-circuit.test.js
// Description: The parts of <tf-quantum-circuit> that must not drift: the ASAP
// schedule that turns the IR into a grid (and back), the edits that rewrite the
// IR, the undo stack, the angle grammar, the SVG export, and the DOM layer that
// carries focus and ARIA - the canvas is a picture, so nothing is asserted on it.
// =============================================================================

import '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { window } = await import('../sdk-runtime/_dom-test-harness.js');
if (typeof globalThis.MutationObserver !== 'function' && window.MutationObserver) {
  globalThis.MutationObserver = window.MutationObserver;
}

const { circuitToSvg, makeGate } = await import('./tf-quantum-circuit.js');

// ---- fixtures --------------------------------------------------------------

function circuit(numQubits, numClbits, ops) {
  return {
    qubitRegisters: [{ name: 'q', start: 0, size: numQubits }],
    clbitRegisters: numClbits ? [{ name: 'c', start: 0, size: numClbits }] : [],
    numQubits,
    numClbits,
    ops,
  };
}

const gate = (id, qubits, params) => ({
  kind: { Gate: { gate: makeGate(id, params || []), qubits } },
  conditions: [],
});
const measure = (qubit, clbit) => ({ kind: { Measure: { qubit, clbit } }, conditions: [] });

// h q[0]; cx q[0], q[1]; c = measure q;
const BELL = circuit(2, 2, [
  gate('H', [0]),
  gate('Cx', [0, 1]),
  measure(0, 0),
  measure(1, 1),
]);

// ---- grid ------------------------------------------------------------------

// ---- edits -----------------------------------------------------------------

// ---- undo ------------------------------------------------------------------

// ---- angles ----------------------------------------------------------------

// ---- descriptions and export ----------------------------------------------

test('circuitToSvg escapes the text it puts in a title', () => {
  const svg = circuitToSvg(BELL, { labels: { circuit: '<script>' } });
  assert.ok(!svg.includes('<script>'));
  assert.match(svg, /&lt;script&gt;/);
});

// ---- the element -----------------------------------------------------------

