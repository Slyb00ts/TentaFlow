// =============================================================================
// File: modules/tentabus/schema-refusals.test.js
// Description: Refusals about message patterns whose topics the user may not
// see: the server leaves the names out, the screen says whom to ask.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
const { busRefusalText } = await import('./schemas.js');
const { boundTopics } = await import('./schema-windows.js');

test('a delete refused over a topic the user may not see says whom to ask', () => {
  const message = "bus.invalid_argument: schema subject 'visit' is bound by topics the caller may not see";
  assert.equal(boundTopics(message), null);
  assert.equal(
    busRefusalText(message),
    'Nie można usunąć wzoru visit: używa go topik, do którego nie masz dostępu. Poproś administratora, który widzi ten topik, o wybranie innego wzoru w jego ustawieniach.',
  );
});

test('the topics the user may see are named also when others are left out', () => {
  assert.deepEqual(boundTopics("schema subject 'visit' is bound by topics: a, b"), ['a', 'b']);
  assert.deepEqual(boundTopics("schema subject 'visit' is bound by topics the caller may not see, and is bound by topics: a"), ['a']);
});

test('a version that drops a field required in a topic the user may not see names the field', () => {
  const head = 'bus.invalid_argument: the new version lacks a field that a write rule of a topic bound to this pattern requires';
  assert.match(
    busRefusalText(`${head}: field 'b' is required by a write rule of a topic the caller may not see; change the rule first`),
    /nie ma pola „b”, a wymaga go zasada zapisu topiku, do którego nie masz dostępu/,
  );
  assert.match(busRefusalText(`${head}: field 'b' is required by a write rule of topic 'wizyty'; change the rule first`), /topiku wizyty/);
});
