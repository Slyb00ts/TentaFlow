// =============================================================================
// File: modules/tentabus/bridge-wire-round.test.js
// Description: The request the bridge API module builds to move the read
// position of a Kafka in route.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { bridgeApi } = await import('./bridge-api.js');

test('the read-position move is one call that names the route, the target and the time', async () => {
  const sent = [];
  const call = async (kind, request) => { sent.push([kind, request]); return { routeId: 'r1', epoch: 2, positions: [] }; };
  const api = bridgeApi({ call, instanceId: () => 'inst' });
  const answer = await api.cursorReset('b1', 'r1', 'timestamp', 1_700_000_000_000);
  await api.cursorReset('b1', 'r1', 'earliest');
  assert.equal(answer.epoch, 2);
  assert.deepEqual(sent, [
    ['busBridgeCursorResetRequest', { instanceId: 'inst', bridgeId: 'b1', routeId: 'r1', to: 'timestamp', atMs: 1_700_000_000_000, preview: false }],
    ['busBridgeCursorResetRequest', { instanceId: 'inst', bridgeId: 'b1', routeId: 'r1', to: 'earliest', atMs: null, preview: false }],
  ]);
});
