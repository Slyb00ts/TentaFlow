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
// or whose leader's environment is not known yet (round 3, blocker 2). Copies
// are added one at a time, the next one of a partition once the one before it
// is in sync, with the progress on screen (round 5, blocker B2).
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { shortOfCopies, computeAlerts } = await import('./alerts.js');
const { busHealth, busStatus } = await import('./model.js');
const { fillPlan, openFillCopies, runFill } = await import('./partitions.js');
const { shortCopiesHtml } = await import('./topic-detail.js');
const { paintStateSection } = await import('./topic-state.js');
const { drawOverview } = await import('./overview.js');
const { drawReplication } = await import('./replication.js');
const { T } = await import('./format.js');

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

test('Przegląd shows both alerts in words, the topic one opening the topic where its copies are added', () => {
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
  assert.match(text, /2 nieudane próby, węzeł próbuje dalej/);
  assert.match(text, /Topik hl7-adt ma mniej kopii, niż ustawiono/);
  assert.match(text, /2 partycje: 1 z 3 kopii/);
  body.querySelector('[data-alert="short:hl7-adt"] tf-button').click();
  assert.deepEqual(went, [{ kind: 'topic', topic: 'hl7-adt', section: 'partitions' }]);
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
    { partition: 0, copies: 1, configured: 3, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] },
    { partition: 1, copies: 2, configured: 5, leaderNodeId: 'B', leaderEpoch: 9, replicas: ['B', 'A'] },
  ], nodes);
  assert.deepEqual(plan, [
    { partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'], added: ['C', 'B'], missing: 0, blocked: null },
    { partition: 1, leaderNodeId: 'B', leaderEpoch: 9, replicas: ['B', 'A'], added: ['C'], missing: 2, blocked: null },
  ]);
});

// The leading node of a fake partition: adds one copy per request against the
// epoch it is at, and has a new copy in sync from the moment `catchUp` names it.
function fakeCluster(rows) {
  const state = new Map(rows.map((r) => [r.partition, { ...r, isr: [...r.replicas] }]));
  const sent = [];
  return {
    state,
    sent,
    catchUp: (partition) => { const row = state.get(partition); row.isr = [...row.replicas]; },
    fill: async (step) => {
      const row = state.get(step.partition);
      sent.push([step.partition, step.leaderNodeId, step.leaderEpoch, step.replicas.join('')]);
      if (step.leaderNodeId !== row.leaderNodeId) throw new Error('bus.not_leader');
      if (step.leaderEpoch !== row.leaderEpoch) throw new Error('bus.replica_plan_stale');
      if (step.replicas.length > row.replicas.length + 1) throw new Error('bus.replica_add_too_many');
      row.replicas = [...step.replicas];
      row.leaderEpoch += 64;
    },
    readRow: async (run) => structuredClone(state.get(run.partition)),
  };
}

test('copies are added one at a time, the next one only once the leading node has the one before it in sync', async () => {
  const cluster = fakeCluster([
    { partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] },
    { partition: 1, leaderNodeId: 'B', leaderEpoch: 9, replicas: ['B', 'A'] },
  ]);
  const phases = [];
  const running = runFill({
    plan: [
      { partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'], added: ['B', 'C'] },
      { partition: 1, leaderNodeId: 'B', leaderEpoch: 9, replicas: ['B', 'A'], added: ['C'] },
    ],
    fill: cluster.fill,
    readRow: cluster.readRow,
    onProgress: (run, phase) => phases.push(`${run.partition}:${phase}:${run.done}`),
    pollMs: 5,
  });
  await tick(40);
  assert.deepEqual(cluster.sent, [[0, 'A', 4, 'AB'], [1, 'B', 9, 'BAC']], 'every partition gets its first copy, none its second before B is in sync');
  cluster.catchUp(0);
  const runs = await running;
  assert.deepEqual(cluster.sent.at(-1), [0, 'A', 68, 'ABC'], 'the second copy goes against the row the first one made');
  assert.deepEqual(runs.map((r) => [r.partition, r.done, r.failure]), [[0, 2, null], [1, 1, null]]);
  assert.deepEqual(phases, ['0:adding:0', '0:waiting:1', '1:adding:0', '1:done:1', '0:waiting:1', '0:adding:1', '0:done:2']);
});

test('the next copy goes to the node that leads by then, asked itself who is in sync', async () => {
  const cluster = fakeCluster([{ partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] }]);
  const asked = [];
  const running = runFill({
    plan: [{ partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'], added: ['B', 'C'] }],
    fill: async (step) => {
      await cluster.fill(step);
      if (step.replicas.length === 2) Object.assign(cluster.state.get(0), { leaderNodeId: 'B', leaderEpoch: 200, isr: ['A', 'B'] });
    },
    readRow: async (run) => { asked.push(run.leaderNodeId); return cluster.readRow(run); },
    pollMs: 5,
  });
  const [run] = await running;
  assert.equal(run.failure, null);
  assert.deepEqual(asked, ['A', 'B'], 'A only names the new leading node; B says who is in sync');
  assert.deepEqual(cluster.sent.at(-1), [0, 'B', 200, 'ABC']);
});

test('a partition stops at its first failure, also when the leading node never confirms the copy; the others go on', async () => {
  const cluster = fakeCluster([
    { partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] },
    { partition: 1, leaderNodeId: 'A', leaderEpoch: 5, replicas: ['A'] },
    { partition: 2, leaderNodeId: 'A', leaderEpoch: 6, replicas: ['A'] },
  ]);
  const silent = new Error('silent');
  const runs = await runFill({
    plan: [0, 1, 2].map((partition) => ({ partition, leaderNodeId: 'A', leaderEpoch: 4 + partition, replicas: ['A'], added: ['B', 'C'] })),
    fill: async (step) => {
      if (step.partition === 0) throw new Error('bus.replica_add_copies_not_ready');
      await cluster.fill(step);
      cluster.catchUp(step.partition);
    },
    readRow: async (run) => { if (run.partition === 1) throw new Error('timeout'); return cluster.readRow(run); },
    silent,
    pollMs: 5,
    silenceMs: 30,
  });
  assert.deepEqual(runs.map((r) => [r.partition, r.done, r.failure?.message ?? null]), [
    [0, 0, 'bus.replica_add_copies_not_ready'],
    [1, 1, 'silent'],
    [2, 2, null],
  ]);
});

test('the window says which copy is being added and that it waits for it, and can be closed while it waits', async () => {
  closeAll();
  const nodes = ['A', 'B', 'C'].map((id) => ({ nodeId: id, label: `Serwer ${id}`, environment: 'prod', reachable: true }));
  const cluster = fakeCluster([{ partition: 0, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] }]);
  const plan = fillPlan([{ partition: 0, copies: 1, configured: 3, leaderNodeId: 'A', leaderEpoch: 4, replicas: ['A'] }], nodes);
  let release = null;
  let done = null;
  const open = () => openFillCopies({
    topic: 'hl7-adt',
    plan,
    nodes,
    fill: async (step) => { await new Promise((r) => { release = r; }); await cluster.fill(step); },
    readRow: cluster.readRow,
    describeError: (e) => e.message,
    onDone: (r) => { done = r; },
    pollMs: 5,
  });
  const win = open();
  await tick();
  const progress = () => norm(win.querySelector('li[data-partition="0"] [data-role="progress"]').textContent);
  const cancel = win.querySelector('[data-act="cancel"]');
  assert.match(norm(win.querySelector('[data-role="plan"] li').textContent), /^Partycja 0: nowe kopie na Serwer B i Serwer C$/);
  assert.equal(progress(), '');

  win.querySelector('[data-act="fill"]').click();
  await tick();
  assert.equal(progress(), 'Dodawanie kopii 1 z 2…');
  assert.ok(cancel.hasAttribute('disabled'), 'the outcome of a change being made is not known yet');
  release();
  await tick();
  assert.equal(progress(), 'Dodawanie kopii 1 z 2: nowa kopia pobiera wiadomości…');
  assert.equal(cancel.hasAttribute('disabled'), false);
  assert.equal(cancel.textContent, 'Przerwij');
  cluster.catchUp(0);
  await tick(40);
  assert.equal(progress(), 'Dodawanie kopii 2 z 2…');
  release();
  await tick();
  assert.deepEqual(done, { filled: [0] });
  assert.equal(cluster.state.get(0).replicas.join(''), 'ABC');

  // Closed while the first copy catches up: it stays, the second is not added.
  closeAll();
  done = null;
  Object.assign(cluster.state.get(0), { leaderEpoch: 4, replicas: ['A'], isr: ['A'] });
  const again = open();
  await tick();
  again.querySelector('[data-act="fill"]').click();
  await tick();
  release();
  await tick();
  again.querySelector('[data-act="cancel"]').click();
  await tick();
  assert.deepEqual(done, { filled: [0] });
  cluster.catchUp(0);
  await tick(40);
  assert.equal(cluster.state.get(0).replicas.join(''), 'AB');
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
  assert.deepEqual(plan.map((e) => [e.partition, e.added, e.blocked, e.missing]), [
    [0, [], 'leader_env_unknown', 1],
    [1, [], 'leader_env_unknown', 1],
    [2, [], 'unplaced', 2],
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
  assert.match(text, /Partycja 0: nie wiadomo jeszcze, w jakim środowisku jest jej węzeł prowadzący\. Odśwież widok/);
  assert.match(text, /Partycja 1 nie ma przydziału ani węzła prowadzącego/);
  assert.ok(win.querySelector('[data-act="fill"]').hasAttribute('disabled'));
  closeAll();
});

test('"Uzupełnij kopie" warns, sends one change per partition to its leader and keeps a failure on screen', async () => {
  closeAll();
  const nodes = [{ nodeId: 'A', label: 'Serwer A', environment: 'prod' }, { nodeId: 'B', label: 'Serwer B', environment: 'prod' }];
  const plan = [
    { partition: 0, leaderNodeId: 'A', replicas: ['A'], added: ['B'], missing: 0 },
    { partition: 2, leaderNodeId: 'B', replicas: ['B'], added: ['A'], missing: 0 },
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
  assert.match(text, /Partycja 3: żaden węzeł nie może teraz przyjąć kopii/);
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

test('the notice after filling the copies names the topic in a whole sentence', () => {
  // Regression (TB-08): the topic sat inside the plural forms and the notice showed them raw.
  assert.equal(
    T('partitions.filled_text', { count: '3', n: 3, topic: 'zlecenia-rtg' }),
    '3 partycje topiku zlecenia-rtg dostały nowe kopie. Zaczną chronić zapisy, gdy pobiorą wszystkie wiadomości.',
  );
  assert.match(T('partitions.filled_text', { count: '1', n: 1, topic: 'orders' }), /^1 partycja topiku orders dostała nowe kopie\./);
});

test('a node whose replication has not started raises no copies alert and says it sees only itself', () => {
  // Regression (TB-08): Serwer B with its mesh down showed every topic as short of copies
  // and said the instance had one node, while the other node held the second copies.
  const cut = (partition) => ({ partition, leaderNodeId: null, leaderEpoch: 0, replicas: ['B'], isr: ['B'], unavailableReason: 'replication_not_started', configuredReplicas: 2 });
  const perTopicB = [{ topic: 'skany-rtg', partitions: [cut(0), cut(1)] }];
  const replication = { state: 'mesh_failed', failedAttempts: 5, lastError: 'bind failed', failedSinceMs: NOW - 60_000 };
  const nodes = [{ nodeId: 'B', label: 'Serwer B', reachable: true, isLocal: true }];
  assert.deepEqual(shortOfCopies(perTopicB), []);
  assert.deepEqual(computeAlerts({ replicaTopics: perTopicB, replication, nowMs: NOW }).map((a) => a.kind), ['replication-down']);

  const body = document.createElement('div');
  document.body.appendChild(body);
  drawOverview(body, {
    view: () => ({
      stats: { topics: [{ topic: 'skany-rtg', msgsInPerSec: 0 }], groups: [] },
      error: null,
      errorKind: null,
      topicList: [{ name: 'skany-rtg', partitions: 2 }],
      nodes,
      replicaTopics: perTopicB,
      replication,
      replicaLags: [],
      lagSeries: new Map(),
      instanceLabel: 'i1',
      stale: false,
      ratePoints: [],
      nodesMissing: [],
      bridges: null,
      nowMs: NOW,
    }),
    go: () => {},
  });
  assert.equal(norm(body.querySelector('[data-role="nodes-sub"]').textContent), T('overview.nodes_sub_cut_off'));
  assert.match(norm(body.querySelector('[data-role="alerts"]').textContent), /połączenie z innymi węzłami nie wystartowało/);
  assert.equal(body.querySelector('[data-alert^="short:"]'), null);
  body.remove();

  const tab = document.createElement('div');
  document.body.appendChild(tab);
  const view = { nodes, replicaTopics: perTopicB, topics: [{ name: 'skany-rtg', partitions: 2 }], failovers: [], canAdmin: true, platformAdmin: true, nowMs: NOW };
  drawReplication(tab, { view: () => view, go: () => {} });
  assert.equal(norm(tab.querySelector('[data-role="nodes-sub"]').textContent), T('replication.nodes_sub_cut_off'));
  drawReplication(tab, { view: () => ({ ...view, replicaTopics: [{ topic: 'skany-rtg', partitions: [part(0, ['B'], 1), part(1, ['B'], 1)] }] }), go: () => {} });
  assert.equal(norm(tab.querySelector('[data-role="nodes-sub"]').textContent), T('replication.nodes_sub_single'));
  tab.remove();
});

test('the header never says a plain "Działa" while replication does not run, a node is off or copies are missing', () => {
  // Regression (TB-08): Serwer B with its mesh down said a green "Działa" above the alert that replication does not run.
  const nodes = [{ nodeId: 'A', reachable: true }, { nodeId: 'B', reachable: true }];
  const health = busHealth(nodes, []);
  const cut = { topic: 'skany-rtg', partitions: [{ partition: 0, replicas: ['B'], unavailableReason: 'replication_not_started', configuredReplicas: 2 }] };
  const status = (over) => busStatus({ health, replication: { state: 'up' }, replicaTopics: [], ...over });
  assert.deepEqual(status({}), { tone: 'ok', key: 'ok' });
  assert.deepEqual(status({ replication: null }), { tone: 'ok', key: 'ok' }, 'an older node says nothing worse');
  // Regression (TB-08 F6 review): copies not read yet, or a failed read, still said a green "Działa".
  assert.deepEqual(status({ replicaTopics: null }), { tone: 'neutral', key: 'checking' }, 'not read yet');
  assert.deepEqual(status({ replicaTopics: null, replicasUnread: true }), { tone: 'warn', key: 'copies_unknown' }, 'the first read failed');
  assert.deepEqual(status({ replicasUnread: true }), { tone: 'warn', key: 'copies_unknown' }, 'a later read failed');
  assert.deepEqual(status({ replicaTopics: perTopic, replicasUnread: true }), { tone: 'warn', key: 'short' }, 'what is known comes first');
  for (const state of ['mesh_failed', 'init_failed']) assert.deepEqual(status({ replication: { state } }), { tone: 'err', key: 'replication_down' }, state);
  assert.deepEqual(status({ replication: null, replicaTopics: [cut] }), { tone: 'err', key: 'replication_down' }, 'a node that sees only its own copies');
  assert.deepEqual(status({ replicaTopics: perTopic }), { tone: 'warn', key: 'short' });
  assert.deepEqual(status({ health: busHealth([...nodes, { nodeId: 'C', reachable: false }], []), replicaTopics: perTopic }), { tone: 'warn', key: 'degraded', count: 1 });
  assert.deepEqual(status({ health: busHealth(nodes, [{ nodeId: 'B' }]) }), { tone: 'warn', key: 'catching_up' });
  assert.equal(T('shell.status_replication_down'), 'Replikacja nie działa');
  assert.equal(T('shell.status_short'), 'Działa, brakuje kopii');
  assert.equal(T('shell.status_checking'), 'Sprawdzam kopie…');
  assert.equal(T('shell.status_copies_unknown'), 'Działa, stan kopii nieznany');
});

test('Przegląd of an instance without topics still says that replication does not run', () => {
  // Regression (TB-08): a fresh node with its mesh down showed only "Pierwsze kroki", and creating the topic was refused.
  const body = document.createElement('div');
  document.body.appendChild(body);
  let replication = { state: 'mesh_failed', failedAttempts: 5, lastError: 'bind failed', failedSinceMs: NOW - 60_000 };
  const ctx = {
    view: () => ({
      stats: { topics: [], groups: [] },
      error: null,
      errorKind: null,
      topicList: [],
      nodes: [{ nodeId: 'C', label: 'Serwer C', reachable: true, isLocal: true }],
      replicaTopics: [],
      replication,
      replicaLags: [],
      lagSeries: new Map(),
      instanceLabel: 'i1',
      stale: false,
      ratePoints: [],
      nodesMissing: [],
      bridges: null,
      nowMs: NOW,
    }),
    go: () => {},
  };
  drawOverview(body, ctx);
  const card = body.querySelector('[data-role="alerts-card"]');
  assert.equal(card.hidden, false);
  const text = norm(card.textContent);
  assert.match(text, /Replikacja nie działa: połączenie z innymi węzłami nie wystartowało/);
  assert.match(text, /5 nieudanych prób, węzeł próbuje dalej/);
  assert.match(norm(body.textContent), new RegExp(T('overview.first_steps')));
  replication = { state: 'up' };
  drawOverview(body, ctx);
  assert.equal(card.hidden, true);
  assert.equal(card.querySelectorAll('.tb-alert').length, 0);
  body.remove();
});

test('Stan of a topic short of copies says how many, where they are, where the missing ones go and what to press', () => {
  // Regression (TB-08): the topic's Stan said "Nic nie wymaga uwagi" while Przegląd said the topic lacked copies.
  const nodes = [
    { nodeId: 'A', label: 'Serwer A', reachable: true, isLocal: true, environment: 'prod', leaderCount: 3 },
    { nodeId: 'B', label: 'Serwer B', reachable: true, environment: 'prod' },
    { nodeId: 'C', label: 'Serwer C', reachable: false, environment: 'prod' },
  ];
  const replicaTopics = [{ topic: 'zlecenia-rtg', partitions: [part(0, ['A'], 2), part(1, ['A'], 2), part(2, ['A', 'B'], 2)] }];
  const view = (over) => ({
    topic: { name: 'zlecenia-rtg' }, stats: { topics: [], groups: [] }, partitions: [], replicaLags: [], lagSeries: new Map(),
    replicaTopics, replication: { state: 'up' }, nodes, access: { canAdmin: true }, nowMs: NOW, ...over,
  });
  const texts = (host) => [...host.querySelectorAll('[data-role="alerts"] .tb-alert')].map((card) => ({
    key: card.dataset.alert,
    title: norm(card.querySelector('[data-role="title"]').textContent),
    m1: norm(card.querySelector('[data-role="m1"]').textContent),
    m2: norm(card.querySelector('[data-role="m2"]').textContent),
    go: card.querySelector('tf-button').dataset.go,
    button: norm(card.querySelector('tf-button').textContent),
  }));

  const admin = document.createElement('div');
  paintStateSection(admin, view({}));
  assert.deepEqual(texts(admin), [{
    key: 'short:zlecenia-rtg',
    title: 'Mniej kopii, niż ustawiono',
    m1: '2 partycje mają tylko 1 z 2 kopii. Kopie są teraz na: Serwer A.',
    m2: 'Naciśnij „Uzupełnij kopie”: brakujące kopie powstaną na: Serwer B.',
    go: 'fill-copies',
    button: 'Uzupełnij kopie',
  }]);
  assert.equal(admin.querySelector('[data-role="alerts-none"]').hidden, true);

  const reader = document.createElement('div');
  paintStateSection(reader, view({ access: { canAdmin: false } }));
  const [seen] = texts(reader);
  assert.equal(seen.m2, 'Brakujące kopie może uzupełnić administrator topiku.');
  assert.equal(seen.go, 'section');

  const nowhere = document.createElement('div');
  paintStateSection(nowhere, view({ nodes: nodes.map((n) => (n.nodeId === 'B' ? { ...n, reachable: false } : n)) }));
  assert.equal(texts(nowhere)[0].m2, 'Teraz żaden węzeł nie może przyjąć brakujących kopii. „Uzupełnij kopie” pokaże powód.');

  // A node cut off from the others says that replication does not run, not that copies are missing.
  const cut = document.createElement('div');
  const own = (partition) => ({ partition, leaderNodeId: null, leaderEpoch: 0, replicas: ['A'], isr: ['A'], unavailableReason: 'replication_not_started', configuredReplicas: 2 });
  paintStateSection(cut, view({ replicaTopics: [{ topic: 'zlecenia-rtg', partitions: [own(0), own(1)] }], replication: { state: 'mesh_failed', failedAttempts: 2, failedSinceMs: NOW - 60_000 } }));
  assert.deepEqual(texts(cut).map((a) => a.key), ['replication-down']);
  assert.match(texts(cut)[0].title, /połączenie z innymi węzłami nie wystartowało/);

  // Regression (TB-08 F6 review): with no word on the whole instance's replication the same topic said "Nic nie wymaga uwagi".
  for (const replication of [null, { state: 'up' }]) {
    const alone = document.createElement('div');
    paintStateSection(alone, view({ replicaTopics: [{ topic: 'zlecenia-rtg', partitions: [own(0), own(1)] }], replication }));
    assert.deepEqual(texts(alone).map((a) => [a.key, a.title]), [['cut-off', 'Ten węzeł nie łączy się z innymi węzłami']]);
  }

  // Copies that could not be read are not copies in order: for this topic, or before any read worked.
  for (const over of [
    { replicaTopics: [{ topic: 'zlecenia-rtg', partitions: [], unread: true }] },
    { replicaTopics: null, replicasUnread: true },
  ]) {
    const unread = document.createElement('div');
    paintStateSection(unread, view(over));
    assert.deepEqual(texts(unread).map((a) => [a.key, a.title]), [['copies-unknown', 'Nie udało się sprawdzić kopii tego topiku']]);
  }
  // Another topic's failed read says nothing about this one.
  const other = document.createElement('div');
  paintStateSection(other, view({ replicaTopics: [{ topic: 'zlecenia-rtg', partitions: [part(0, ['A', 'B'], 2)] }, { topic: 'inny', partitions: [], unread: true }], replicasUnread: true }));
  assert.deepEqual(texts(other), []);
});
