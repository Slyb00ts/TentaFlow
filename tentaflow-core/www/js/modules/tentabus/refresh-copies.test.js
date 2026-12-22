// =============================================================================
// File: modules/tentabus/refresh-copies.test.js
// Description: The copies the page polls (TB-08 F6, second review): a read that
// fails after one that worked takes back what the header, a topic's page,
// Przegląd and "Kopie i nody" said about them, a topic list that could not be
// read is not a list without topics, and an answer that waited longer than a
// later read does not write over what that one found.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { laggingReplicas } = await import('./alerts.js');
const { loadErrorKind, T } = await import('./format.js');
const { markSilent } = await import('./leader-balance.js');
const { busHealth, busStatus, userTopics } = await import('./model.js');
const { rememberNodes } = await import('./node-label.js');
const { drawOverview } = await import('./overview.js');
const { askLeaders, overlayLeaderRows } = await import('./partitions.js');
const { collectFailovers, drawReplication } = await import('./replication.js');
const { paintStateSection } = await import('./topic-state.js');

/** A function of tentabus.js, which cannot be imported here (it defines elements at load time). */
function shellFunction(name, head = 'async function') {
  const source = readFileSync(new URL('../tentabus.js', import.meta.url), 'utf8');
  const start = source.indexOf(`${head} ${name}(`);
  assert.notEqual(start, -1, name);
  let depth = 0;
  let i = source.indexOf('{', start);
  for (; i < source.length; i += 1) {
    if (source[i] === '{') depth += 1;
    else if (source[i] === '}' && --depth === 0) break;
  }
  return source.slice(start, i + 1);
}

const TOPIC = 'zlecenia-rtg';
const nodes = [{ nodeId: 'A', label: 'Serwer A', reachable: true, isLocal: true }, { nodeId: 'B', label: 'Serwer B', reachable: true }];
const partition = { partition: 0, replicas: ['A', 'B'], isr: ['A', 'B'], leaderNodeId: 'A', leaderEpoch: 1, configuredReplicas: 2 };

/** The shell's refresh over a bus whose answers the test fails by hand. */
function shell({ topics, listed = [{ name: TOPIC, partitions: 1 }], view = null, tab = 'overview' }) {
  const fails = new Set();
  // A promise the answers of another node wait for.
  const others = { answer: null };
  const node = { environment: 'test' };
  const state = {
    instanceId: 'i1', topicsLoaded: true, replicaTurns: 0, topics, topicsError: null, nodeEnvironment: node.environment, view, tab,
    shell: {
      nodes: null, replicaTopics: null, replicasUnread: false, replicaTurn: 0, replicaLags: null, replication: null,
      reachableSince: new Map(), leaderAnswers: new Map(), failovers: [], failoversIncomplete: false,
    },
  };
  const seen = { panels: 0 };
  const busCall = async (kind, request, { targetNodeId } = {}) => {
    if (targetNodeId) await others.answer;
    if (!targetNodeId && fails.has(kind)) throw Object.assign(new Error('timeout'), { code: 'timeout' });
    if (kind === 'busTopicListRequest') return { topics: listed };
    return request.topic === TOPIC ? { partitions: [partition] } : { nodes, partitions: [], replication: { state: 'up' }, failovers: [] };
  };
  const deps = {
    state, busCall, nodeEnvironment: async () => node.environment, userTopics, loadErrorKind, markSilent, rememberNodes, laggingReplicas, askLeaders, overlayLeaderRows, collectFailovers,
    requireInstanceId: (id) => id,
    buildReplicaListRequest: (instanceId, topic) => ({ instanceId, topic }),
    paintShell: () => {},
    renderPanel: () => { seen.panels += 1; },
    loadTopicDetail: () => {},
    refreshLagSeries: async () => {},
    refreshLeaderReturn: async () => {},
    rebalanceHandle: null,
    REMOTE_READ_MS: 8000,
  };
  const refresh = new Function(...Object.keys(deps),
    `${shellFunction('syncTopicList')}\n${shellFunction('replicaTurn', 'function')}\n${shellFunction('refreshReplicas')}\nreturn refreshReplicas;`)(...Object.values(deps));
  const header = () => {
    const { replication, replicaTopics, replicasUnread } = state.shell;
    return busStatus({ health: busHealth(state.shell.nodes || nodes, state.shell.replicaLags), replication, replicaTopics, replicasUnread }).key;
  };
  return { state, fails, others, node, seen, refresh, header };
}

/** What an empty list of things that need attention says on each page that has one. */
function sentences({ state }) {
  const { replicaTopics, replicasUnread, replication } = state.shell;
  const shown = (host, role) => { const el = host.querySelector(`[data-role="${role}"]`); return el.hidden ? null : el.textContent; };
  const common = { replicaTopics, replicasUnread, replication, nodes, replicaLags: [], lagSeries: new Map(), nowMs: Date.now() };
  const stats = { topics: [{ topic: TOPIC, msgsInPerSec: 1 }], groups: [] };
  const overview = document.createElement('div');
  drawOverview(overview, { go: () => {}, view: () => ({ ...common, stats, topicList: state.topics, instanceLabel: 'i1', ratePoints: [], nodesMissing: [], bridges: null }) });
  const copies = document.createElement('div');
  drawReplication(copies, { go: () => {}, view: () => ({ ...common, topics: state.topics, failovers: [], canAdmin: true }) });
  const topic = document.createElement('div');
  paintStateSection(topic, { ...common, topic: { name: TOPIC, partitions: 1 }, stats, partitions: [], access: { canAdmin: true } });
  return {
    overview: shown(overview, 'alerts-none'),
    copies: shown(copies, 'attn-none'),
    topic: shown(topic, 'alerts-none'),
    topicAlerts: [...topic.querySelectorAll('[data-role="alerts"] .tb-alert')].map((el) => el.dataset.alert),
  };
}

test('a failed read of the copies after one that worked: no page says any more that all is well, and the open one is drawn again', async () => {
  for (const open of [{ view: { kind: 'topic-detail', name: TOPIC } }, { tab: 'overview' }, { tab: 'replication' }]) {
    const page = shell({ topics: [{ name: TOPIC, partitions: 1 }], ...open });
    assert.deepEqual(sentences(page), { overview: T('shell.status_checking'), copies: T('shell.status_checking'), topic: T('shell.status_checking'), topicAlerts: [] }, 'before the first answer');

    await page.refresh();
    assert.equal(page.header(), 'ok');
    assert.deepEqual(sentences(page), { overview: T('overview.alerts_none'), copies: T('replication.attention_none'), topic: T('detail.state.attention_none'), topicAlerts: [] });

    page.fails.add('busReplicaListRequest');
    page.seen.panels = 0;
    await page.refresh();
    assert.equal(page.seen.panels, 1, 'the open page is drawn again');
    assert.equal(page.header(), 'copies_unknown');
    assert.deepEqual(page.state.shell.replicaTopics.map((t) => t.partitions.length), [1], 'the last copies stay');
    assert.deepEqual(sentences(page), { overview: T('shell.copies_unread'), copies: T('shell.copies_unread'), topic: null, topicAlerts: ['copies-unknown'] });

    page.fails.clear();
    await page.refresh();
    assert.equal(page.header(), 'ok', 'the next answer settles it');
    assert.deepEqual(sentences(page).topicAlerts, []);
  }
});

test('a topic list that could not be read is not a list without topics', async () => {
  const page = shell({ topics: [] });
  page.state.topicsError = new Error('timeout');
  page.fails.add('busTopicListRequest');
  await page.refresh();
  assert.equal(page.header(), 'copies_unknown');

  page.fails.clear();
  await page.refresh();
  assert.equal(page.header(), 'ok');
  assert.equal(page.state.topicsError, null);
  assert.deepEqual(page.state.topics.map((t) => t.name), [TOPIC]);
});

test('a node moved to another environment draws the topic list again, also when the list could not be read at first', async () => {
  const page = shell({ topics: [{ name: TOPIC, partitions: 1 }], tab: 'topics' });
  await page.refresh();
  assert.equal(page.seen.panels, 0, 'nothing changed');

  page.node.environment = 'prod';
  page.fails.add('busTopicListRequest');
  await page.refresh();
  assert.equal(page.seen.panels, 0);

  page.fails.clear();
  await page.refresh();
  assert.equal(page.state.nodeEnvironment, 'prod');
  assert.equal(page.seen.panels, 1);

  // An environment that could not be read is no change.
  page.node.environment = '';
  await page.refresh();
  assert.equal(page.state.nodeEnvironment, 'prod');
  assert.equal(page.seen.panels, 1);
});

test('an instance without topics is in order once that was read', async () => {
  const page = shell({ topics: [], listed: [] });
  assert.equal(page.header(), 'checking');
  await page.refresh();
  assert.equal(page.header(), 'ok');
});

test('a cycle still waiting for another node does not take back what a later failed read said', async () => {
  const page = shell({ topics: [{ name: TOPIC, partitions: 1 }], tab: 'replication' });
  let answer;
  page.others.answer = new Promise((resolve) => { answer = resolve; });
  const cycle = page.refresh();
  // The cycle has everything but the other node's history.
  await new Promise((resolve) => setTimeout(resolve, 5));

  page.fails.add('busReplicaListRequest');
  await page.refresh();
  assert.equal(page.header(), 'copies_unknown');

  answer();
  await cycle;
  assert.equal(page.header(), 'copies_unknown', 'the older answer is older than the failure');
  assert.equal(sentences(page).copies, T('shell.copies_unread'));

  page.fails.clear();
  await page.refresh();
  assert.equal(page.header(), 'ok');
});

test('of two reads that both worked the later one stays', async () => {
  const page = shell({ topics: [{ name: TOPIC, partitions: 1 }], tab: 'replication' });
  let answer;
  page.others.answer = new Promise((resolve) => { answer = resolve; });
  const cycle = page.refresh();
  await new Promise((resolve) => setTimeout(resolve, 5));
  page.others.answer = null;
  await page.refresh();
  const later = page.state.shell.replicaTopics;
  answer();
  await cycle;
  assert.equal(page.state.shell.replicaTopics, later);
});
