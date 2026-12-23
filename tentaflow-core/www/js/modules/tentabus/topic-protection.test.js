// =============================================================================
// File: modules/tentabus/topic-protection.test.js
// Description: What a topic's page says about anonymization before storage.
// The server refuses every write while a rule is off, does not fit the topic
// or has no detector, so none of these may read as "active" or "no rule", nor
// may a rule that could not be read; and the reason of a refused write is told
// only to someone who manages the policy.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { protectableFormat, protectionState, isHalted, protectionRefusal } = await import('./topic-protection.js');

const topic = { name: 'wyniki', contentType: 'application/json', schemaId: '' };
const rule = { target: 'wyniki', format: 'json', enabled: true };
const read = (rules, detector = 'v2') => ({ rules, detector, error: '' });

test('a rule counts as active only when the server would publish through it', () => {
  assert.equal(protectionState(read([rule]), topic), 'active');
  assert.equal(protectionState(read([{ ...rule, target: 'inny' }]), topic), 'none');
  const halted = {
    disabled: protectionState(read([{ ...rule, enabled: false }], null), topic),
    format: protectionState(read([{ ...rule, format: 'text' }]), topic),
    unsupported: protectionState(read([rule]), { ...topic, contentType: 'application/avro' }),
    detector: protectionState(read([rule], null), topic),
  };
  for (const [state, got] of Object.entries(halted)) {
    assert.equal(got, state);
    assert.ok(isHalted(got), state);
  }
  assert.equal(protectionState(null, topic), 'loading');
  assert.equal(protectionState({ rules: [], detector: null, error: 'x' }, topic), 'unknown');
});

test('the format of a rule follows the message type the way the server checks it', () => {
  const format = (contentType, schemaId = '') => protectableFormat({ contentType, schemaId });
  assert.equal(format(''), 'json');
  assert.equal(format('Application/Vnd.Lab+JSON; charset=utf-8'), 'json');
  assert.equal(format('application/fhir+xml'), 'xml');
  assert.equal(format('x-application/hl7-v2+er7'), 'hl7v2');
  assert.equal(format('text/plain'), 'text');
  // Refused by the server: a pattern on text, another charset, bytes of no known kind.
  assert.equal(format('text/plain', 'wzor'), '');
  assert.equal(format('application/xml; charset=latin2'), '');
  assert.equal(format('application/octet-stream'), '');
});

test('why a protected topic refused a message is told only to someone who manages the policy', () => {
  const refused = 'protocol error BadRequest: bus.invalid_argument: protected topic: profile_disabled';
  assert.match(protectionRefusal(refused, true), /jest wyłączona/);
  assert.doesNotMatch(protectionRefusal(refused, false), /anonimiz|reguł/i);
  assert.equal(protectionRefusal('bus.topic_not_found: wyniki', true), '');
  const detected = 'protocol error BadRequest: bus.invalid_argument: protected topic: personal_data_in_public_field';
  assert.match(protectionRefusal(detected, true), /w regule jako jawne.*usuń te dane/);
  assert.equal(protectionRefusal(detected, false), protectionRefusal(refused, false));
  // A reason this screen has no words for is still no raw code.
  assert.doesNotMatch(protectionRefusal('protected topic: residual_data', true), /residual|tentabus\./);
});
