// =============================================================================
// File: modules/tentabus/unprocessed.test.js
// Description: "Ponów", "Ponów wszystkie" and "Odrzuć" reach the node that
// leads the unprocessed messages: a node that does not lead them refuses
// (`bus.not_leader`, naming the leader) and the action is sent on to the
// named node, once per node, never in a loop.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { atPartitionLeader, refusalLeader } = await import('./unprocessed.js');

const LEADER = 'a1b2c3d4e5f60718';
const refusal = (code, leader) => new Error(`protocol error Conflict: bus.${code}: ${leader ? `leader_node_id=${leader} ` : ''}leader_epoch=4`);

test('a refusal of a node that does not lead the messages sends the action on to the leader it names', async () => {
  const sent = [];
  const answer = await atPartitionLeader(async (node) => {
    sent.push(node);
    if (node === null) throw refusal('not_leader', LEADER);
    return { retried: 7, failed: 0, skippedRejected: 0 };
  });
  assert.deepEqual(sent, [null, LEADER]);
  assert.deepEqual(answer, { retried: 7, failed: 0, skippedRejected: 0 });
});

test('a refusal naming no leader, another error and a leader that refuses in turn end with the error, sent at most once per node', async () => {
  const calls = (fail) => {
    const sent = [];
    return { sent, run: () => atPartitionLeader(async (node) => { sent.push(node); throw fail(node); }) };
  };
  const unknown = calls(() => refusal('not_leader', null));
  await assert.rejects(unknown.run(), /bus\.not_leader/);
  assert.deepEqual(unknown.sent, [null]);

  const denied = calls(() => new Error('protocol error PolicyDenied: bus.permission_denied: admin on __dlq.wyniki'));
  await assert.rejects(denied.run(), /permission_denied/);
  assert.deepEqual(denied.sent, [null]);

  // Partitions led by two nodes: each one names the other.
  const split = calls((node) => refusal('not_leader', node === 'node-b' ? 'node-a' : 'node-b'));
  await assert.rejects(split.run(), /leader_node_id=node-b/);
  assert.deepEqual(split.sent, [null, 'node-b', 'node-a']);
});

test('the leader is read from the refusals that come before any change, not from other messages', () => {
  assert.equal(refusalLeader(refusal('not_leader', LEADER)), LEADER);
  assert.equal(refusalLeader(new Error(`protocol error Conflict: bus.dlq_retry_source_not_leader: 'wyniki'/2 leader_node_id=${LEADER}`)), LEADER);
  assert.equal(refusalLeader(new Error('protocol error Conflict: bus.not_leader: epoch=4')), null);
  assert.equal(refusalLeader(new Error(`bus.not_enough_replicas: leader_node_id=${LEADER}`)), null);
});
