// =============================================================================
// File: modules/tentabus/replica-copies.test.js
// Description: Copies short of the configured count and replication that does
// not run (R1, B1, B2): the partitions a topic holds on fewer nodes than it is
// configured with (an unknown count is no shortage), the Przegląd alerts for
// them and for a failed mesh or replication start, the "Uzupełnij kopie" plan
// (nodes that answer, in the leader's environment, least loaded first) and its
// window (a warning, one change per partition sent to the leading node, a
// failure keeps the window open and says which partition). The plan names the
// leader epoch it was made at, and adds nothing to a partition with no leader
// or whose leader's environment is not known yet (round 3, blocker 2). It adds
// at most as many copies at once as the partition holds, and says how many are
// left for a later fill (round 4, blocker 2).
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { shortOfCopies, computeAlerts } = await import('./alerts.js');
const { fillPlan, openFillCopies } = await import('./partitions.js');
const { shortCopiesHtml } = await import('./topic-detail.js');
const { drawOverview } = await import('./overview.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const tick = (ms = 20) => new Promise((r) => setTimeout(r, ms));
const closeAll = () => document.querySelectorAll('tf-window').forEach((w) => w.remove());

const NOW = new Date(2026, 11, 17, 12, 0, 0).getTime();

const part = (partition, replicas, configuredReplicas, leaderNodeId = replicas[0], leaderEpoch = 1) => ({ partition, replicas, isr: replicas, leaderNodeId, leaderEpoch, configuredReplicas });

const perTopic = [
  { topic: 'hl7-adt', partitions: [part(0, ['A'], 2), part(1, ['A', 'B'], 2), part(2, ['B'], 3, 'B', 7)] },
  { topic: 'orders', partitions: [part(0, ['A', 'B'], 2)] },
  // A node that does not report the configured count: no verdict.
  { topic: 'legacy', partitions: [part(0, ['A'], 0), { partition: 1, replicas: ['A'], leaderNodeId: 'A' }] },
  { topic: '__dlq.hl7-adt', partitions: [part(0, ['A'], 2)] },
];

test('a partition is short of copies only against a configured count the node reports', () => {
  assert.deepEqual(shortOfCopies(perTopic), [{
    topic: 'hl7-adt',
    partitions: [
      { partition: 0, copies: 1, configured: 2, leaderNodeId: 'A', leaderEpoch: 1, replicas: ['A'] },
      { partition: 2, copies: 1, configured: 3, leaderNodeId: 'B', leaderEpoch: 7, replicas: ['B'] },
    ],
  }]);
});

test('a partition with no assignment at all is short of every copy', () => {
  const rowless = { partition: 1, leaderNodeId: null, leaderEpoch: 0, replicas: [], isr: [], unavailableReason: 'no_assignment', configuredReplicas: 3 };
  assert.deepEqual(shortOfCopies([{ topic: 'orders', partitions: [part(0, ['A', 'B', 'C'], 3), rowless] }]), [{
    topic: 'orders',
    partitions: [{ partition: 1, copies: 0, configured: 3, leaderNodeId: null, leaderEpoch: 0, replicas: [] }],
  }]);
});

test('the alerts name a failed replication start first and each topic short of copies', () => {
  const alerts = computeAlerts({
    replicaTopics: perTopic,
    replication: { state: 'mesh_failed', failedAttempts: 4, lastError: 'bind failed', failedSinceMs: NOW - 120_000 },
    nowMs: NOW,
  });
  assert.deepEqual(alerts.map((a) => a.kind), ['replication-down', 'short-of-copies']);
  assert.equal(alerts[0].attempts, 4);
  assert.deepEqual(
    { topic: alerts[1].topic, partitions: alerts[1].partitions, copies: alerts[1].copies, configured: alerts[1].configured },
    { topic: 'hl7-adt', partitions: 2, copies: 1, configured: 3 },
  );
  for (const state of ['up', 'standalone', 'starting']) {
    assert.deepEqual(computeAlerts({ replication: { state }, nowMs: NOW }), [], state);
  }
  assert.deepEqual(computeAlerts({ replication: null, nowMs: NOW }), [], 'an older node reports nothing');
  assert.equal(computeAlerts({ replication: { state: 'init_failed', failedAttempts: 1 }, nowMs: NOW })[0].state, 'init_failed');
});

test('Przegląd shows both alerts in words, the topic one opening the topic', () => {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const went = [];
  drawOverview(body, {
    view: () => ({
      stats: { topics: [{ topic: 'hl7-adt', msgsInPerSec: 1 }], groups: [] },
      error: null,
      errorKind: null,
      topicList: [{ name: 'hl7-adt', partitions: 3 }],
      nodes: [{ nodeId: 'A', label: 'Serwer A', reachable: true, isLocal: true }, { nodeId: 'B', label: 'Serwer B', reachable: true }],
      replicaTopics: perTopic,
      replication: { state: 'init_failed', failedAttempts: 2, lastError: 'x', failedSinceMs: NOW - 60_000 },
      replicaLags: [],
      lagSeries: new Map(),
      instanceLabel: 'i1',
      stale: false,
      ratePoints: [],
      nodesMissing: [],
      bridges: null,
      nowMs: NOW,
    }),
    go: (a) => went.push(a),
  });
  const text = norm(body.querySelector('[data-role="alerts"]').textContent);
  assert.match(text, /Replikacja tej instancji nie wystartowała/);
  assert.match(text, /2 nieudane próby, node próbuje dalej/);
  assert.match(text, /Topik hl7-adt ma mniej kopii, niż ustawiono/);
  assert.match(text, /2 partycje: 1 z 3 kopii/);
  body.querySelector('[data-alert="short:hl7-adt"] tf-button').click();
  assert.deepEqual(went, [{ kind: 'topic', topic: 'hl7-adt' }]);
  body.remove();
});

test('the plan adds copies on answering nodes of the leader\'s environment, least loaded first, at most as many as it holds', () => {
  const nodes = [
    { nodeId: 'A', environment: 'prod', reachable: true, leaderCount: 5, followerCount: 0 },
    { nodeId: 'B', environment: 'prod', reachable: true, leaderCount: 3, followerCount: 4 },
    { nodeId: 'C', environment: 'prod', reachable: true, leaderCount: 0, followerCount: 1 },
    { nodeId: 'D', environment: 'prod', reachable: false, leaderCount: 0, followerCount: 0 },
    { nodeId: 'T', environment: 'test', reachable: true, leaderCount: 0, followerCount: 0 },
  ];
  const plan = fillPlan([
    { partition: 0, copies: 1, configured: 3, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] },
    { partition: 1, copies: 2, configured: 5, leaderNodeId: 'B', leaderEpoch: 9, replicas: ['B', 'A'] },
  ], nodes);
  assert.deepEqual(plan, [
    { partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A', 'C'], added: ['C'], missing: 0, later: 1, blocked: null },
    { partition: 1, leaderNodeId: 'B', leaderEpoch: 9, replicas: ['B', 'A', 'C'], added: ['C'], missing: 1, later: 1, blocked: null },
  ]);
});

test('new copies start empty, so a partition takes at most as many at once as it holds and the window says the rest comes later', async () => {
  closeAll();
  const nodes = ['A', 'B', 'C', 'D', 'E'].map((id, i) => ({ nodeId: id, label: `Serwer ${id}`, environment: 'prod', reachable: true, leaderCount: i, followerCount: 0 }));
  const plan = fillPlan([
    { partition: 0, copies: 1, configured: 3, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] },
    { partition: 1, copies: 2, configured: 4, leaderNodeId: 'A', leaderEpoch: 6, replicas: ['A', 'B'] },
    { partition: 2, copies: 3, configured: 5, leaderNodeId: 'A', leaderEpoch: 2, replicas: ['A', 'B', 'C'] },
  ], nodes);
  assert.deepEqual(plan.map((e) => [e.partition, e.added, e.missing, e.later]), [
    [0, ['B'], 0, 1],
    [1, ['C', 'D'], 0, 0],
    [2, ['D', 'E'], 0, 0],
  ]);
  openFillCopies({ topic: 'hl7-adt', plan, nodes, fill: async () => {}, describeError: (e) => e.message });
  await tick();
  const items = [...document.querySelectorAll('tf-window.tb-fill-window [data-role="plan"] li')].map((li) => norm(li.textContent));
  assert.equal(items[0], 'Partycja 0: nowa kopia na Serwer B; jeszcze 1 kopia - gdy nowe dogonią, uzupełnij kopie ponownie');
  assert.doesNotMatch(items[1], /jeszcze/);
  assert.doesNotMatch(items[2], /jeszcze/);
  closeAll();
});

test('the plan adds nothing while the leader\'s environment is unknown, nor to a partition with no leader', () => {
  const nodes = [
    { nodeId: 'A', environment: 'prod', reachable: true },
    { nodeId: 'T', environment: 'test', reachable: true },
  ];
  const plan = fillPlan([
    // The leading node is not listed yet: any copy could land in the wrong environment.
    { partition: 0, copies: 1, configured: 2, leaderNodeId: 'X', leaderEpoch: 3, replicas: ['X'] },
    // A listed leader that does not report its environment is no better.
    { partition: 1, copies: 1, configured: 2, leaderNodeId: 'B', leaderEpoch: 3, replicas: ['B'] },
    { partition: 2, copies: 0, configured: 2, leaderNodeId: null, leaderEpoch: 0, replicas: [] },
  ], [...nodes, { nodeId: 'B', reachable: true }]);
  assert.deepEqual(plan.map((e) => [e.partition, e.added, e.blocked, e.missing, e.later]), [
    [0, [], 'leader_env_unknown', 1, 0],
    [1, [], 'leader_env_unknown', 1, 0],
    [2, [], 'unplaced', 2, 0],
  ]);
});

test('"Uzupełnij kopie" says why a partition waits and offers nothing to send', async () => {
  closeAll();
  const nodes = [{ nodeId: 'A', label: 'Serwer A', environment: 'prod' }];
  openFillCopies({
    topic: 'hl7-adt',
    plan: [
      { partition: 0, leaderNodeId: 'X', leaderEpoch: 3, replicas: ['X'], added: [], missing: 1, blocked: 'leader_env_unknown' },
      { partition: 1, leaderNodeId: null, leaderEpoch: 0, replicas: [], added: [], missing: 2, blocked: 'unplaced' },
    ],
    nodes,
    fill: async () => { throw new Error('nothing may be sent'); },
    describeError: (e) => e.message,
  });
  await tick();
  const win = document.querySelector('tf-window.tb-fill-window');
  const text = norm(win.textContent);
  assert.match(text, /Partycja 0: nie wiadomo jeszcze, w jakim środowisku jest jej node prowadzący\. Odśwież widok/);
  assert.match(text, /Partycja 1 nie ma przydziału ani node.a prowadzącego/);
  assert.ok(win.querySelector('[data-act="fill"]').hasAttribute('disabled'));
  closeAll();
});

test('"Uzupełnij kopie" warns, sends one change per partition to its leader and keeps a failure on screen', async () => {
  closeAll();
  const nodes = [{ nodeId: 'A', label: 'Serwer A', environment: 'prod' }, { nodeId: 'B', label: 'Serwer B', environment: 'prod' }];
  const plan = [
    { partition: 0, leaderNodeId: 'A', replicas: ['A', 'B'], added: ['B'], missing: 0 },
    { partition: 2, leaderNodeId: 'B', replicas: ['B', 'A'], added: ['A'], missing: 0 },
    { partition: 3, leaderNodeId: 'A', replicas: ['A'], added: [], missing: 1 },
  ];
  const sent = [];
  let fail = true;
  let done = null;
  openFillCopies({
    topic: 'hl7-adt',
    plan,
    nodes,
    fill: async (entry) => {
      sent.push([entry.partition, entry.leaderNodeId, entry.replicas]);
      if (fail && entry.partition === 2) throw new Error('bus.not_leader');
    },
    describeError: (e) => e.message,
    onDone: (r) => { done = r; },
  });
  await tick();
  const win = document.querySelector('tf-window.tb-fill-window');
  const text = norm(win.textContent);
  assert.match(text, /Partycja 0: nowa kopia na Serwer B/);
  assert.match(text, /Partycja 3: żaden node nie może teraz przyjąć kopii/);
  assert.match(norm(win.querySelector('[data-role="warning"]').getAttribute('message')), /gdy zapiszą wszystkie zgodne kopie/);

  win.querySelector('[data-act="fill"]').click();
  await tick();
  assert.deepEqual(sent, [[0, 'A', ['A', 'B']], [2, 'B', ['B', 'A']]], 'partition 3 has nothing to send');
  assert.equal(win.isConnected, true, 'a failure keeps the window');
  assert.match(norm(win.querySelector('[data-role="error"]').textContent), /Partycja 2: bus.not_leader/);
  assert.equal(done, null);
  closeAll();
});

test('the topic notice offers "Uzupełnij kopie" to an administrator only', () => {
  const short = { topic: 'hl7-adt', partitions: [{ partition: 0, copies: 1, configured: 2, leaderNodeId: 'A', replicas: ['A'] }] };
  const host = document.createElement('div');
  host.innerHTML = shortCopiesHtml(short, true);
  assert.match(norm(host.querySelector('tf-alert').getAttribute('message')), /1 partycja ma tylko 1 z 2 kopii/);
  assert.ok(host.querySelector('[data-go="fill-copies"]'));
  host.innerHTML = shortCopiesHtml(short, false);
  assert.equal(host.querySelector('[data-go="fill-copies"]'), null);
});
