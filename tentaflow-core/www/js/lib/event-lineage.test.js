// ============ File: event-lineage.test.js - Regression for overlapping calls of the same block in a single question. ============

import test from 'node:test';
import assert from 'node:assert/strict';
import { linkInvocations, callSpan, callTree } from './event-lineage.js';

test('interleaved retries keep their own parent, evidence and I/O, ambiguous legacy rows stay separate', () => {
  const rows = [
    ['step_start', 'a', 'agent'], ['step_start', 'b', 'llm', 'a'],
    ['step_start', 'c', 'llm', 'a'], ['step_end', 'c', 'llm'], ['step_end', 'b', 'llm'],
    ['step_io', 'b', 'llm'], ['step_io', 'c', 'llm'], ['step_end', 'a', 'agent'],
    ['step_start', null, 'old'], ['step_start', null, 'old'], ['step_end', null, 'old'], ['step_io', null, 'old'],
  ].map(([kind, callId, nodeId, parent], seq) => ({
    kind, callId, nodeId, key: 'q#' + seq, runId: 'q', seq, payload: { parent_call_id: parent },
  }));
  linkInvocations(rows);
  const tree = callTree(rows, [
    { taskId: 'q', operationId: 'p', attemptId: '1', stepId: 'b' },
    { taskId: 'q', operationId: 'p', attemptId: '2', stepId: 'b' },
  ]);
  assert.equal(tree[0].row.key, 'q#7');
  assert.deepEqual(tree[0].children.map((node) => [node.row.key, node.row.io.seq]), [['q#4', 5], ['q#3', 6]]);
  assert.equal(tree[0].children[0].children[0].children.length, 2);
  assert.equal(tree[1].unassigned, true);
  assert.equal(tree[1].children.length, 4);
  assert.equal(rows[10].io, null);
});

test('overlapping turns, tool calls and tokens stay under their own execution', () => {
  const rows = [
    ['step_start', 'loop-a', 'loop'], ['step_start', 'loop-b', 'loop'],
    ['turn_start', 't-a', 'loop', 'loop-a'], ['turn_start', 't-b', 'loop', 'loop-b'],
    ['step_start', 'm-a', 'm1', 't-a'], ['step_start', 'm-b', 'm1', 't-b'],
    ['first_token', 'm-a', 'm1'], ['assistant_message', 'm-a', 'm1'],
    ['step_end', 'm-b', 'm1'], ['tool_call', 'tool-b', null, 't-b'],
    ['step_end', 'm-a', 'm1'], ['turn_end', 't-a', 'loop'], ['step_end', 'loop-a', 'loop'],
    ['tool_result', 'tool-b', null], ['turn_end', 't-b', 'loop'], ['step_end', 'loop-b', 'loop'],
    ['step_start', 'late', 'x1', 'loop-b'], ['step_end', 'late', 'x1'],
  ].map(([kind, callId, nodeId, parent], seq) => ({
    kind, callId, nodeId, key: 'q#' + seq, runId: 'q', seq, payload: { parent_call_id: parent, turn: 1 },
  }));
  linkInvocations(rows);
  const tree = callTree(rows, [
    { taskId: 'q', operationId: 'prompt', attemptId: '2', stepId: 'm-b' },
    { taskId: 'q', operationId: 'pii', parentOperationId: 'prompt', attemptId: '3', stepId: 'm-b' },
  ]);
  const [a, b, orphan] = tree;
  assert.equal(a.children[0].row.key, 'q#11');
  assert.deepEqual(a.children[0].children[0].children.map((node) => node.id), ['q#6', 'q#7']);
  assert.deepEqual(b.children[0].children.map((node) => node.row.key), ['q#8', 'q#13']);
  assert.equal(b.children[0].children[0].children[0].children[1].operation.operationId, 'pii');
  assert.equal(orphan.unassigned, true);
  assert.deepEqual(orphan.children.map((node) => node.id), ['q#16']);
});

test('calls nest as deep as they were made, and only a circular or missing parent sets one apart', () => {
  const rows = [{ kind: 'step_start', callId: 'm', nodeId: 'm', key: 'q#0', runId: 'q', seq: 0, payload: {} }];
  linkInvocations(rows);
  const call = (operationId, parentOperationId) => ({ taskId: 'q', operationId, parentOperationId, attemptId: operationId, stepId: 'm' });
  const tree = callTree(rows, [
    call('answer'), call('guard', 'answer'), call('detector', 'guard'), call('again', 'detector'),
    call('x', 'y'), call('y', 'x'), call('lost', 'gone'), call('below', 'lost'),
  ]);
  const path = [];
  for (let node = tree[0].children[0]; node; node = node.children.find((child) => child.operation)) path.push(node.operation.operationId);
  assert.deepEqual(path, ['answer', 'guard', 'detector', 'again']);
  assert.deepEqual(tree[1].children.map((node) => node.operation.operationId), ['x', 'y', 'lost']);
  assert.equal(tree[1].children[2].children[1].operation.operationId, 'below');
});

test('a call lasts until the last check done for it, and one still open keeps it open', () => {
  const part = (startedAt, finishedAt) => ({ attempt: { startedAt, finishedAt }, children: [] });
  const call = (...children) => ({ operation: { startedAt: '2026-12-22T08:00:01Z', finishedAt: '2026-12-22T08:00:03Z' }, children });
  const before = part('2026-12-22T09:00:00+01:00', '2026-12-22T09:00:01+01:00');
  const after = part('2026-12-22T08:00:03Z', '2026-12-22T08:00:05Z');
  assert.deepEqual(callSpan(call(after, before)), { startedAt: '2026-12-22T09:00:00+01:00', finishedAt: '2026-12-22T08:00:05Z' });
  assert.equal(callSpan(call(before, part('2026-12-22T08:00:03Z', null))).finishedAt, null);
});
