// =============================================================================
// File: modules/tentabus/unprocessed.test.js
// Description: "Ponów", "Ponów wszystkie" and "Odrzuć" reach the node that
// leads the unprocessed messages: a node that does not lead them refuses
// (`bus.not_leader`, naming the leader) and the action is sent on to the
// named node, each named node at most once, never in a loop.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { atPartitionLeader, refusalLeader, plainCheckError } = await import('./unprocessed.js');
const { readFileSync } = await import('node:fs');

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

test('a refusal naming no leader, another error and a leader that refuses in turn end with the error, each named node sent to at most once', async () => {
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

  // Partitions led by two nodes, the page served by node-a: each one names the other. The first send carries no id,
  // so node-a is asked once more by its id. The bound is the set of explicit targets: three sends, then the refusal.
  const split = calls((node) => refusal('not_leader', node === 'node-b' ? 'node-a' : 'node-b'));
  await assert.rejects(split.run(), /leader_node_id=node-b/);
  assert.deepEqual(split.sent, [null, 'node-b', 'node-a']);
});

test('the leader is read from the refusals that come before any change, not from other messages', () => {
  assert.equal(refusalLeader(refusal('not_leader', LEADER)), LEADER);
  assert.equal(refusalLeader(new Error(`protocol error Conflict: bus.dlq_retry_source_not_leader: 'wyniki'/2 leader_node_id=${LEADER}`)), LEADER);
  assert.equal(refusalLeader(new Error('protocol error Conflict: bus.not_leader: epoch=4')), null);
  assert.equal(refusalLeader(new Error(`bus.not_enough_replicas: leader_node_id=${LEADER}`)), null);
  // The HTTP-style shim throws the server's message as it is.
  assert.equal(refusalLeader(new Error(`bus.not_leader: leader_node_id=${LEADER} leader_epoch=4`)), LEADER);
});

test('a leader code quoted later in the message, as the cause of a change already made, is never sent on', async () => {
  const quoted = [
    `protocol error Internal: bus.partial_publish: 1 partition(s) already applied, 0 in doubt, before failing: bus.not_leader: leader_node_id=${LEADER} leader_epoch=4`,
    `protocol error Conflict: retry of 'wyniki'/2 failed: bus.dlq_retry_source_not_leader: 'wyniki'/2 leader_node_id=${LEADER}`,
    `bus.partial_publish: before failing: bus.not_leader: leader_node_id=${LEADER} leader_epoch=4`,
  ];
  for (const message of quoted) assert.equal(refusalLeader(new Error(message)), null, message);

  const sent = [];
  await assert.rejects(atPartitionLeader(async (node) => { sent.push(node); throw new Error(quoted[0]); }), /partial_publish/);
  assert.deepEqual(sent, [null]);
});

test('whatever makes a message no HL7 message is said in plain words', () => {
  const rules = readFileSync(new URL('../../../../../tentaflow-health/src/hl7v2/problem.rs', import.meta.url), 'utf8');
  const said = (rule) => new RegExp(`Self::${rule} => (?:\\{\\s*)?"([^"]+)"`).exec(rules)[1];
  for (const [rule, place] of [['NotAMessage', ''], ['Segment', ': #4'], ['Separators', ': MSH-2'], ['CharacterSet', ': MSH-18'], ['Letters', ': MSH-18'], ['TooLarge', '']]) {
    const plain = plainCheckError(`hl7: ${said(rule)}${place}`);
    assert.ok(plain && !plain.includes('unprocessed.plain'), `${rule}: ${plain}`);
  }
  assert.ok(plainCheckError('hl7: segment id is not valid'), 'kept by an earlier version');
});
