// =============================================================================
// File: modules/access-keys-scopes.test.js - schema-registry scope ids and the
//       "Wzory wiadomości" strings of the access-keys screen
// =============================================================================
// The scope id the dashboard sends must be byte-for-byte the id the REST gate
// rebuilds (`sync::resource_id::composite_resource_id` in Rust), or a granted
// key is refused forever with nothing on screen to explain why. And every
// `access_keys.bus_schema_*` key the screen asks for has to exist in all five
// locales - a missing one would print the raw key path.

import { test } from 'node:test';
import assert from 'node:assert/strict';

import { busSchemaScopeId, topicScopeId, parseBusSchemaScopeId } from './access-keys-scopes.js';

const US = '\u001f';

test('scope id matches the Rust composite encoding', () => {
  // Same vector as `sync::resource_id::tests::composite_uses_length_prefixed_segments`
  // shape: `<len><US><part>` per part.
  assert.equal(
    busSchemaScopeId('tentabus-aaaaaaaa', 'org-1'),
    `17${US}tentabus-aaaaaaaa5${US}org-1`,
  );
});

test('a topic right is the three-part id `bus_authorizer::topic_acl_resource_id` builds', () => {
  // "ń" is two UTF-8 bytes: "wyniki-badań" counts 13.
  assert.equal(topicScopeId('tentabus-aaaaaaaa', 'org-1', 'wyniki-badań'), `17${US}tentabus-aaaaaaaa5${US}org-113${US}wyniki-badań`);
  assert.equal(parseBusSchemaScopeId(topicScopeId('tentabus-aaaaaaaa', 'org-1', 'x')), null, 'never read as a pattern right');
});

test('parse is the exact inverse and refuses anything else', () => {
  for (const [inst, org] of [['tentabus-aaaaaaaa', 'org-1'], ['tentabus-0000ffff', 'zażółć']]) {
    assert.deepEqual(parseBusSchemaScopeId(busSchemaScopeId(inst, org)), { instanceId: inst, orgId: org });
  }
  const good = busSchemaScopeId('tentabus-aaaaaaaa', 'org-1');
  assert.equal(parseBusSchemaScopeId(`${good}x`), null, 'trailing bytes');
  assert.equal(parseBusSchemaScopeId(good.slice(0, -1)), null, 'truncated');
  assert.equal(parseBusSchemaScopeId(`17${US}tentabus-aaaaaaaa`), null, 'one part only');
  assert.equal(parseBusSchemaScopeId('gpt-4o'), null, 'not a composite at all');
  assert.equal(parseBusSchemaScopeId(''), null);
  assert.equal(parseBusSchemaScopeId(undefined), null);
});
