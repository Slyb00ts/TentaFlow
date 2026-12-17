// =============================================================================
// File: modules/tentabus/replica-copies.test.js
// Description: Copies short of the configured count and replication that does
// not run (R1, B1, B2): the partitions a topic holds on fewer nodes than it is
// configured with (an unknown count is no shortage), the Przegląd alerts for
// them and for a failed mesh or replication start, the "Uzupełnij kopie" plan
// (nodes that answer, in the leader's environment, least loaded first) and its
// window (a warning, one change per partition sent to the leading node, a
// failure keeps the window open and says which partition).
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

const part = (partition, replicas, configuredReplicas, leaderNodeId = replicas[0]) => ({ partition, replicas, isr: replicas, leaderNodeId, configuredReplicas });

const perTopic = [
  { topic: 'hl7-adt', partitions: [part(0, ['A'], 2), part(1, ['A', 'B'], 2), part(2, ['B'], 3)] },
  { topic: 'orders', partitions: [part(0, ['A', 'B'], 2)] },
  // A node that does not report the configured count: no verdict.
  { topic: 'legacy', partitions: [part(0, ['A'], 0), { partition: 1, replicas: ['A'], leaderNodeId: 'A' }] },
  { topic: '__dlq.hl7-adt', partitions: [part(0, ['A'], 2)] },
];

test('a partition is short of copies only against a configured count the node reports', () => {
  assert.deepEqual(shortOfCopies(perTopic), [{
    topic: 'hl7-adt',
    partitions: [
      { partition: 0, copies: 1, configured: 2, leaderNodeId: 'A', replicas: ['A'] },
      { partition: 2, copies: 1, configured: 3, leaderNodeId: 'B', replicas: ['B'] },
    ],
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

test('the plan adds copies on answering nodes of the leader\'s environment, least loaded first', () => {
  const nodes = [
    { nodeId: 'A', environment: 'prod', reachable: true, leaderCount: 5, followerCount: 0 },
    { nodeId: 'B', environment: 'prod', reachable: true, leaderCount: 3, followerCount: 4 },
    { nodeId: 'C', environment: 'prod', reachable: true, leaderCount: 0, followerCount: 1 },
    { nodeId: 'D', environment: 'prod', reachable: false, leaderCount: 0, followerCount: 0 },
    { nodeId: 'T', environment: 'test', reachable: true, leaderCount: 0, followerCount: 0 },
  ];
  const plan = fillPlan([
    { partition: 0, copies: 1, configured: 3, leaderNodeId: 'A', replicas: ['A'] },
    { partition: 1, copies: 2, configured: 5, leaderNodeId: 'B', replicas: ['B', 'A'] },
  ], nodes);
  assert.deepEqual(plan, [
    { partition: 0, leaderNodeId: 'A', replicas: ['A', 'C', 'B'], added: ['C', 'B'], missing: 0 },
    { partition: 1, leaderNodeId: 'B', replicas: ['B', 'A', 'C'], added: ['C'], missing: 2 },
  ]);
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
