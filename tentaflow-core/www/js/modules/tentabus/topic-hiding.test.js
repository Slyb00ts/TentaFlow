// =============================================================================
// File: modules/tentabus/topic-hiding.test.js
// Description: What "Ukrywanie danych" says about systems with an API key
// matches what the server enforces (`field_policies::resolve`): a key with
// no rule of its own is shut out of a direction only by rules for chosen
// people, groups or addons without a rule for everyone; the rule of one key
// concerns that key alone and closes the topic to no other.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { closesTopicToKeys, directionsClosedToKeys, policyRows } = await import('./topic-hiding.js');
const { removeImpact } = await import('./topic-hiding-windows.js');

const rule = (subjectType, subjectId, direction) => ({ subjectType, subjectId, direction, subjectLabel: subjectId, fields: ['a'] });
const rows = (...rules) => policyRows(rules);

test('the rule of one key closes the topic to no other key, in the section note and in the add window', () => {
  const bridgeKey = rule('api_key', 'K-bridge', 'read');
  assert.deepEqual(directionsClosedToKeys(rows(bridgeKey)), []);
  assert.equal(closesTopicToKeys({ rules: [], subjectType: 'api_key', direction: 'read' }), false);
  // A key rule already there does not stand in for the rule for everyone: the first group rule still shuts other keys out.
  assert.equal(closesTopicToKeys({ rules: rows(bridgeKey), subjectType: 'group', direction: 'read' }), true);
  assert.deepEqual(directionsClosedToKeys(rows(bridgeKey, rule('group', 'G1', 'read'))), ['read']);
});

test('rules for people, groups or addons shut keys without their own rule out until there is a rule for everyone', () => {
  assert.deepEqual(directionsClosedToKeys(rows(rule('user', 'U1', 'write'))), ['write']);
  assert.deepEqual(directionsClosedToKeys(rows(rule('user', 'U1', 'write'), rule('any', '*', 'write'))), []);
  assert.equal(closesTopicToKeys({ rules: [], subjectType: 'addon', direction: 'write' }), true);
  assert.equal(closesTopicToKeys({ rules: rows(rule('group', 'G1', 'write')), subjectType: 'user', direction: 'write' }), false);
  assert.equal(closesTopicToKeys({ rules: rows(rule('any', '*', 'write')), subjectType: 'user', direction: 'write' }), false);
  assert.equal(closesTopicToKeys({ rules: [], subjectType: 'any', direction: 'write' }), false);
});

test('removing the rule for everyone warns about keys only when a rule for people, groups or addons stays', () => {
  const [everyone, keyRule] = rows(rule('any', '*', 'read'), rule('api_key', 'K-bridge', 'read'));
  const onlyKeys = removeImpact(everyone, { mode: 'fields', fields: [] }, 'wyniki', [everyone, keyRule]);
  assert.deepEqual(onlyKeys, ['Każdy, kto nie ma własnej zasady odczytu, zobaczy w topiku wyniki całe wiadomości.']);
  const withGroup = rows(rule('any', '*', 'read'), rule('group', 'G1', 'read'));
  const lines = removeImpact(withGroup[0], { mode: 'fields', fields: [] }, 'wyniki', withGroup);
  assert.equal(lines.length, 2);
  assert.equal(lines[1], 'Zostaną tylko zasady dla wybranych osób, grup lub dodatków, więc systemy zewnętrzne z kluczem API bez własnej zasady nie będą mogły czytać tego topiku.');
});
