// ===== File: modules/tentabus/alerts.js - the Przegląd alerts, computed from the stats snapshot, the lag history trend and the replica state =====
//
// Pure functions (PLAN-UI-20260923 U0, thresholds P4 as decided 23.09):
//   - a consumer "nie nadąża" when its lag has been growing for at least
//     10 minutes AND more than 1 000 messages wait;
//   - "przybywa nieprzetworzonych" when at least one message of a topic
//     entered its unprocessed store in the last hour;
//   - a paused consumer is an alert only while something waits for it;
//   - every replica the leader reports as lagging is an alert, one per node;
//   - a topic whose partitions hold fewer copies than it is configured with
//     (placed while nodes were out of reach) is an alert, one per topic (R1);
//   - replication that does not run on this node although its mesh is
//     configured (the mesh or the instance's replication failed to start and
//     is being retried) is an alert: its replicated partitions refuse reads
//     and writes until it runs (B1, B2).
// A lag the node could not measure (`lagTotal == null`) never raises or
// clears anything: an unknown is not a zero. The group of an API key that no
// longer exists (`keyGone`) waits for nobody: it raises nothing and counts
// toward no delay.

import { consumerLabel } from '/js/modules/tentabus/format.js';
import { nodeNamer, nodeLabel } from '/js/modules/tentabus/node-label.js';

export const LAGGING_MIN_RISE_MS = 10 * 60_000;
export const LAGGING_MIN_WAITING = 1000;
export const DLQ_MIN_LAST_HOUR = 1;
/// How recent the last growth of a lag must be to say it "rośnie" (grows):
/// one sampling round plus slack, the same window the history treats as one
/// continuous run.
export const RISING_RECENT_MS = 3 * 60_000;

const measured = (v) => v != null && Number.isFinite(Number(v));

/** A consumer whose lag grows for ≥ 10 min with more than 1 000 waiting. */
export function isLagging(group, nowMs) {
  if (!group || group.keyGone || group.paused || !measured(group.lagTotal) || !measured(group.lagRisingSinceMs)) return false;
  return Number(group.lagTotal) > LAGGING_MIN_WAITING && nowMs - Number(group.lagRisingSinceMs) >= LAGGING_MIN_RISE_MS;
}

export const lagSeriesKey = (group, topic) => `${group}\u0000${topic}`;

/**
 * Whether a lag is still growing, from its per-minute history (oldest
 * first, `{ atMs, lagTotal }`): the newest sample is recent and above the one
 * before it. A backlog that stopped growing has been "waiting" since the
 * growth began, not "rising" - the wording has to say which.
 */
export function lagWording(samples, nowMs) {
  const list = samples || [];
  if (list.length < 2) return 'waiting';
  const last = list[list.length - 1];
  const prev = list[list.length - 2];
  const recent = nowMs - Number(last.atMs) <= RISING_RECENT_MS;
  return recent && Number(last.lagTotal) > Number(prev.lagTotal) ? 'rising' : 'waiting';
}

/** A paused consumer that has messages waiting. */
export function isPausedWithBacklog(group) {
  return Boolean(group?.paused) && !group.keyGone && measured(group.lagTotal) && Number(group.lagTotal) > 0;
}

/** Consumers with anything waiting - the "Odbiorcy z opóźnieniem" tile. */
export function delayedGroups(groups) {
  return (groups || []).filter((g) => !g.keyGone && measured(g.lagTotal) && Number(g.lagTotal) > 0);
}

/**
 * Flattens per-topic replica snapshots into one lag entry per lagging
 * replica. `perTopic` is `[{ topic, partitions }]` (a `ReplicaListResponse`
 * asked for that topic: the wire partition carries no topic name of its own),
 * `nodes` names the node ids.
 */
export function laggingReplicas(perTopic, nodes) {
  const name = nodeNamer(nodes);
  const out = [];
  for (const { topic, partitions } of perTopic || []) {
    for (const p of partitions || []) {
      for (const l of p.lagging || []) {
        out.push({
          nodeId: l.nodeId,
          nodeLabel: name(l.nodeId),
          topic,
          partition: Number(p.partition),
          lagBytes: Number(l.lagBytes) || 0,
          lagMs: Number(l.lagMs) || 0,
        });
      }
    }
  }
  return out;
}

/** The replication states that leave this node's replicated partitions unavailable. */
export const REPLICATION_DOWN_STATES = ['mesh_failed', 'init_failed'];

/**
 * The partitions of each topic that hold fewer copies than the topic is
 * configured with: `[{ topic, partitions: [{ partition, copies, configured,
 * leaderNodeId, leaderEpoch, replicas }] }]`, topics in name order, internal
 * (`__`) topics left out. A partition with no assignment at all comes with no
 * copy and no leader. A partition from a node that does not report the
 * configured count (`configuredReplicas` 0 or missing) is never short: an
 * unknown is not a shortage. Neither is a partition of a node whose own
 * replication has not started (`seesOnlyItself`): it knows only its own copy.
 */
export function shortOfCopies(perTopic) {
  const out = [];
  for (const { topic, partitions } of perTopic || []) {
    if (String(topic || '').startsWith('__')) continue;
    const short = (partitions || [])
      .filter((p) => p.unavailableReason !== 'replication_not_started')
      .filter((p) => Number(p.configuredReplicas) > 0 && (p.replicas || []).length < Number(p.configuredReplicas))
      .map((p) => ({
        partition: Number(p.partition),
        copies: (p.replicas || []).length,
        configured: Number(p.configuredReplicas),
        leaderNodeId: p.leaderNodeId || null,
        leaderEpoch: Number(p.leaderEpoch) || 0,
        replicas: [...(p.replicas || [])],
      }));
    if (short.length) out.push({ topic, partitions: short });
  }
  return out.sort((a, b) => a.topic.localeCompare(b.topic));
}

/**
 * Whether this node reports partitions it cannot serve because its own
 * replication has not started (its mesh is not up): it then sees only itself
 * and its own copies, not the other nodes.
 */
export function seesOnlyItself(perTopic) {
  return (perTopic || []).some(({ partitions }) => (partitions || []).some((p) => p.unavailableReason === 'replication_not_started'));
}

/**
 * Every alert the overview shows, in the order it shows them: consumers
 * that fall behind, topics gaining unprocessed messages, paused consumers
 * with a backlog, then replicas behind their leader. A node that does not
 * answer comes first, one alert per such node whether or not a lag entry names
 * it (it has no lag to measure; the alert states the copies it holds). Each alert carries
 * the facts its card prints and the target its button opens.
 *
 * `groups` = `StatsSnapshot.groups`, `topics` = `StatsSnapshot.topics`
 * (unprocessed-message rows sit on the SOURCE topic), `replicaLags` =
 * `laggingReplicas(...)`, `lagSeries` = recent lag samples per
 * `group\u0000topic` (see `lagSeriesKey`), which decide "rośnie" vs "czeka",
 * `nodes` = the listed nodes (`reachable === false` marks one that is down),
 * `nodeRows` = `nodeRows(...)` of `model.js` (null until the replica lists
 * answered), whose `holds` is the copies a down node keeps.
 */
export function computeAlerts({ groups = [], topics = [], replicaLags = [], lagSeries = new Map(), nodes = [], nodeRows = null, replicaTopics = [], replication = null, nowMs }) {
  const byGroup = (a, b) => a.group.localeCompare(b.group) || a.topic.localeCompare(b.topic);
  const lagging = groups.filter((g) => isLagging(g, nowMs)).sort(byGroup).map((g) => ({
    key: `lagging:${g.group}:${g.topic}`,
    kind: 'lagging',
    tone: 'warning',
    group: g.group,
    label: consumerLabel(g),
    topic: g.topic,
    waiting: Number(g.lagTotal),
    risingSinceMs: Number(g.lagRisingSinceMs),
    wording: lagWording(lagSeries.get(lagSeriesKey(g.group, g.topic)), nowMs),
  }));
  const dlq = topics
    .filter((t) => !String(t.topic || '').startsWith('__') && Number(t.dlqLastHour) >= DLQ_MIN_LAST_HOUR)
    .sort((a, b) => Number(b.dlqLastHour) - Number(a.dlqLastHour) || a.topic.localeCompare(b.topic))
    .map((t) => ({
      key: `dlq:${t.topic}`,
      kind: 'dlq',
      tone: 'warning',
      topic: t.topic,
      lastHour: Number(t.dlqLastHour),
      total: Number(t.dlqDepth) || 0,
    }));
  const paused = groups.filter(isPausedWithBacklog).sort(byGroup).map((g) => ({
    key: `paused:${g.group}:${g.topic}`,
    kind: 'paused',
    tone: 'warning',
    group: g.group,
    label: consumerLabel(g),
    topic: g.topic,
    waiting: Number(g.lagTotal),
  }));
  const downIds = new Set((nodes || []).filter((n) => n.reachable === false).map((n) => n.nodeId));
  const holds = new Map((nodeRows || []).map((r) => [r.nodeId, r.holds]));
  const nodeDown = (nodes || [])
    .filter((n) => n.reachable === false)
    .map((n) => ({
      key: `node-down:${n.nodeId}`,
      kind: 'node-down',
      tone: 'warning',
      nodeId: n.nodeId,
      nodeLabel: nodeLabel(n),
      copies: holds.has(n.nodeId) ? holds.get(n.nodeId) : null,
    }))
    .sort((a, b) => a.nodeLabel.localeCompare(b.nodeLabel));
  const perNode = new Map();
  for (const r of replicaLags) {
    if (downIds.has(r.nodeId)) continue;
    if (!perNode.has(r.nodeId)) perNode.set(r.nodeId, { nodeId: r.nodeId, nodeLabel: r.nodeLabel, entries: [] });
    perNode.get(r.nodeId).entries.push(r);
  }
  const replica = [...perNode.values()]
    .sort((a, b) => a.nodeLabel.localeCompare(b.nodeLabel))
    .map(({ nodeId, nodeLabel, entries }) => ({
      key: `replica:${nodeId}`,
      kind: 'replica',
      tone: 'info',
      nodeId,
      nodeLabel,
      partitions: entries.length,
      topics: [...new Set(entries.map((e) => e.topic))].sort(),
      lagBytes: entries.reduce((s, e) => s + e.lagBytes, 0),
      maxLagMs: entries.reduce((m, e) => Math.max(m, e.lagMs), 0),
    }));
  const replicationDown = replication && REPLICATION_DOWN_STATES.includes(replication.state)
    ? [{
      key: 'replication-down',
      kind: 'replication-down',
      tone: 'warning',
      state: replication.state,
      attempts: Number(replication.failedAttempts) || 0,
      sinceMs: Number(replication.failedSinceMs) || null,
      lastError: String(replication.lastError || ''),
    }]
    : [];
  const short = shortOfCopies(replicaTopics).map(({ topic, partitions }) => ({
    key: `short:${topic}`,
    kind: 'short-of-copies',
    tone: 'warning',
    topic,
    partitions: partitions.length,
    copies: Math.min(...partitions.map((p) => p.copies)),
    configured: Math.max(...partitions.map((p) => p.configured)),
  }));
  return [...replicationDown, ...nodeDown, ...short, ...lagging, ...dlq, ...paused, ...replica];
}
