// ===== File: modules/tentabus/topic-state.js - a topic's Stan section: its traffic, what needs attention and who reads it =====
//
// Read only. Four tiles from the live stats snapshot and the topic's own
// partitions (the time of the oldest message kept), the alerts of this topic
// with a button to the place where each is dealt with - the same rules as
// the overview's alerts (missing copies and replication that does not run
// too), so a topic flagged here is the one Przegląd names - and the
// consumers reading it, each leading to its page. Everything here is
// painted in place on every poll: the skeleton never changes for a given set
// of alerts and consumers.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { patchHtml, patchKeyedList, paintStatCards, setAttr, setText } from '/js/lib/dom-patch.js';
import { T, fmtCount, fmtBytes, fmtDate, fmtSince, fmtLagSeconds, consumerLabel, isKeyGroup } from '/js/modules/tentabus/format.js';
import { computeAlerts, isLagging, seesOnlyItself, shortOfCopies } from '/js/modules/tentabus/alerts.js';
import { allClearKey, userRate } from '/js/modules/tentabus/model.js';
import { nodeNamer } from '/js/modules/tentabus/node-label.js';
import { fillPlan } from '/js/modules/tentabus/partitions.js';
import { replicaNoteHtml } from '/js/modules/tentabus/replica-note.js';
import { storageFacts } from '/js/modules/tentabus/topic-settings.js';
import { isHalted, haltedText } from '/js/modules/tentabus/topic-protection.js';
import '/js/components/tf-stat-card.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-progress-bar.js';

const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

/**
 * The four tiles, from the topic's stats row (`null` before the snapshot
 * lists it - a topic created a moment ago has no traffic yet), the whole
 * snapshot and the topic's partitions.
 */
export function stateKpis({ topicStats, stats, partitions, groups, nowMs }) {
  const rate = Number(topicStats?.msgsInPerSec) || 0;
  const all = userRate(stats);
  const lagging = groups.filter((g) => isLagging(g, nowMs)).map(consumerLabel).sort();
  const facts = storageFacts(partitions);
  return {
    rate,
    share: all > 0 ? Math.round((rate / all) * 100) : null,
    waiting: Number(topicStats?.totalLag) || 0,
    lagging,
    dlq: Number(topicStats?.dlqDepth) || 0,
    dlqLastHour: Number(topicStats?.dlqLastHour) || 0,
    bytes: Number(topicStats?.totalBytesOnDisk) || 0,
    oldestMs: facts.oldestMs,
  };
}

/** The consumers of this topic, most waiting first, with the share of the longest queue. */
export function topicConsumers(groups) {
  const rows = [...groups]
    .filter((g) => !String(g.group || '').startsWith('tf-'))
    .sort((a, b) => (Number(b.lagTotal) || 0) - (Number(a.lagTotal) || 0) || a.group.localeCompare(b.group));
  const max = rows.reduce((m, g) => Math.max(m, Number(g.lagTotal) || 0), 0);
  return rows.map((g) => ({
    group: g.group,
    label: consumerLabel(g),
    keyGroup: isKeyGroup(g),
    keyGone: Boolean(g.keyGone),
    paused: Boolean(g.paused),
    waiting: g.lagTotal == null ? null : Number(g.lagTotal),
    share: max > 0 && g.lagTotal != null ? Math.round((Number(g.lagTotal) / max) * 100) : 0,
  }));
}

/**
 * The alerts of one topic: replication that does not run on this node, the
 * copies its partitions lack, its consumers that fall behind or wait paused,
 * its unprocessed messages of the last hour, and replicas of its partitions
 * behind their leader. The copies alert says where the copies are now and
 * where the missing ones would go (`fillPlan`, the plan of "Uzupełnij
 * kopie"), so this page, Przegląd and the window tell one story. When this
 * node sees only its own copies, or the copies could not be read, that comes
 * first: nothing else here says whether copies are missing.
 */
export function topicAlerts({ topic, stats, replicaLags, lagSeries, replicaTopics, replicasUnread, replication, nodes, nowMs }) {
  const own = (replicaTopics || []).filter((r) => r.topic === topic);
  const short = shortOfCopies(own)[0]?.partitions || [];
  const alerts = computeAlerts({
    groups: (stats?.groups || []).filter((g) => g.topic === topic),
    topics: (stats?.topics || []).filter((t) => t.topic === topic),
    replicaLags: (replicaLags || []).filter((r) => r.topic === topic),
    lagSeries: lagSeries || new Map(),
    replicaTopics: own,
    replication: replication || null,
    nowMs,
  }).map((a) => (a.kind === 'short-of-copies' ? { ...a, ...copiesPlace(short, nodes) } : a));
  if (alerts.some((a) => a.kind === 'replication-down')) return alerts;
  if (seesOnlyItself(own)) return [{ key: 'cut-off', kind: 'cut-off', tone: 'warning' }, ...alerts];
  const unread = own.length ? own.some((t) => t.unread) : replicasUnread;
  return unread ? [{ key: 'copies-unknown', kind: 'copies-unknown', tone: 'warning' }, ...alerts] : alerts;
}

/** Where the copies of the short partitions are now, and the nodes "Uzupełnij kopie" would add them on. */
function copiesPlace(short, nodes) {
  const name = nodeNamer(nodes);
  const plan = fillPlan(short, nodes);
  const names = (ids) => [...new Set(ids)].map(name).sort((a, b) => a.localeCompare(b));
  return {
    holders: names(short.flatMap((p) => p.replicas)),
    targets: names(plan.flatMap((e) => e.added)),
  };
}

function tiles(host, k) {
  paintStatCards(host, [
    {
      key: 'rate',
      attrs: {
        label: T('detail.state.kpi_rate'),
        icon: 'activity',
        value: fmtCount(k.rate),
        suffix: T('overview.rate_suffix'),
        delta: k.share == null ? T('detail.state.kpi_rate_idle') : T('detail.state.kpi_rate_share', { percent: fmtCount(k.share) }),
        'delta-position': 'under-value',
      },
    },
    {
      key: 'waiting',
      attrs: {
        label: T('detail.state.kpi_waiting'),
        icon: 'users',
        value: fmtCount(k.waiting),
        accent: k.lagging.length ? 'warning' : null,
        'delta-type': k.lagging.length ? 'warn' : 'neutral',
        delta: k.lagging.length
          ? T('detail.state.kpi_waiting_lagging', { names: k.lagging.join(', '), n: k.lagging.length })
          : T('detail.state.kpi_waiting_ok'),
        'delta-position': 'under-value',
      },
    },
    {
      key: 'dlq',
      attrs: {
        label: T('detail.state.kpi_dlq'),
        icon: 'inbox',
        value: fmtCount(k.dlq),
        accent: k.dlq > 0 ? 'warning' : null,
        delta: T('detail.state.kpi_dlq_hour', { count: fmtCount(k.dlqLastHour), n: k.dlqLastHour }),
        'delta-position': 'under-value',
      },
    },
    {
      key: 'disk',
      attrs: {
        label: T('detail.state.kpi_disk'),
        icon: 'database',
        value: fmtBytes(k.bytes),
        delta: k.oldestMs != null ? T('detail.state.kpi_disk_oldest', { date: fmtDate(k.oldestMs) }) : T('detail.state.kpi_disk_empty'),
        'delta-position': 'under-value',
      },
    },
  ]);
}

function alertSkeleton(a, canAdmin) {
  let go;
  let action;
  if (a.kind === 'lagging' || a.kind === 'paused') {
    go = `data-go="group" data-group="${escapeAttr(a.group)}"`;
    action = T('alerts.act_group');
  } else if (a.kind === 'schema') {
    go = `data-go="schema" data-subject="${escapeAttr(a.subject)}"`;
    action = T('schemas.hidden.stan_button');
  } else if (a.kind === 'protection') {
    go = `data-go="${a.state === 'detector' ? 'protection-settings' : 'protection-open'}"`;
    action = T(a.state === 'detector' ? 'protection.settings' : 'protection.open');
  } else if (a.kind === 'dlq') {
    go = 'data-go="dlq"';
    action = T(canAdmin ? 'detail.state.act_dlq_admin' : 'detail.state.act_dlq');
  } else if (a.kind === 'short-of-copies' && canAdmin) {
    // The same window the partitions section and Przegląd lead to.
    go = 'data-go="fill-copies"';
    action = T('partitions.fill_button');
  } else {
    go = 'data-go="section" data-section="partitions"';
    action = T('detail.state.act_partitions');
  }
  return `
    <div class="tb-alert ${a.tone}" data-alert="${escapeAttr(a.key)}">
      <div class="tb-alert-main">
        <div class="tb-alert-title" data-role="title"></div>
        <div class="tb-alert-meta"><span data-role="m1"></span><span data-role="m2"></span></div>
      </div>
      <tf-button variant="secondary" size="sm" ${go}>${escapeHtml(action)}</tf-button>
    </div>`;
}

function alertTexts(a, nowMs, canAdmin) {
  const waiting = (n) => T('alerts.waiting', { count: fmtCount(n), n });
  switch (a.kind) {
    case 'replication-down':
      return {
        title: T(a.state === 'mesh_failed' ? 'alerts.replication_mesh_title' : 'alerts.replication_init_title'),
        m1: T('alerts.replication_meta', { count: fmtCount(a.attempts), n: a.attempts }),
        m2: a.sinceMs ? T('alerts.replication_since', { duration: fmtSince(a.sinceMs, nowMs) }) : '',
      };
    case 'cut-off':
      return { title: T('detail.state.cut_off_title'), m1: T('detail.state.cut_off_text') };
    case 'copies-unknown':
      return { title: T('detail.state.copies_unknown_title'), m1: T('detail.state.copies_unknown_text') };
    case 'short-of-copies':
      return {
        title: T('partitions.short_title'),
        m1: T(a.holders.length ? 'detail.state.short_where' : 'detail.state.short_none', {
          count: fmtCount(a.partitions), n: a.partitions, copies: fmtCount(a.copies), configured: fmtCount(a.configured), nodes: a.holders.join(', '),
        }),
        m2: !canAdmin ? T('detail.state.short_reader')
          : a.targets.length ? T('detail.state.short_fill', { nodes: a.targets.join(', ') })
            : T('detail.state.short_nowhere'),
      };
    case 'lagging':
      return {
        title: T('alerts.lagging_title', { group: a.label }),
        m1: waiting(a.waiting),
        m2: T(a.wording === 'rising' ? 'alerts.rising_since' : 'alerts.waiting_since', { duration: fmtSince(a.risingSinceMs, nowMs) }),
      };
    case 'schema':
      return { title: T('schemas.hidden.stan_title', { subject: a.subject }), m1: T('schemas.hidden.stan_text', { version: fmtCount(a.version) }), m2: a.places };
    case 'protection':
      return { title: T('protection.halted_title'), m1: haltedText(a.state) };
    case 'dlq':
      return {
        title: T('detail.state.alert_dlq_title', { count: fmtCount(a.total), n: a.total }),
        m1: T('detail.state.kpi_dlq_hour', { count: fmtCount(a.lastHour), n: a.lastHour }),
      };
    case 'paused':
      return { title: T('alerts.paused_title', { group: a.label }), m1: waiting(a.waiting) };
    default:
      return {
        title: T('alerts.replica_title', { node: a.nodeLabel }),
        m1: T('detail.state.alert_replica_partitions', { count: fmtCount(a.partitions), n: a.partitions }),
        m2: T('alerts.replica_lag', { size: fmtBytes(a.lagBytes), secs: fmtLagSeconds(a.maxLagMs) }),
      };
  }
}

function consumerSkeleton(c) {
  return `
    <div class="job-row clickable tb-consumer-row" role="link" tabindex="0" data-go="group" data-group="${escapeAttr(c.group)}">
      <div class="job-ico">${sprite(c.keyGroup ? 'key' : 'users')}</div>
      <div class="job-main">
        <div class="job-name">${c.keyGroup || c.label !== c.group ? escapeHtml(c.label) : `<span class="mono">${escapeHtml(c.group)}</span>`}</div>
        <div class="job-sub" data-role="state"></div>
      </div>
      <div class="tb-lag-cell"><span class="v" data-role="waiting"></span><tf-progress-bar data-role="bar" size="sm"></tf-progress-bar></div>
      ${sprite('chevron-right')}
    </div>`;
}

/** Builds the section once and paints its numbers; call again on every poll. */
export function paintStateSection(host, view) {
  const { topic, stats, partitions, replicaLags, lagSeries, replicaTopics, replicasUnread, replication, nodes, access, nowMs } = view;
  if (host.__tbState !== 'built') {
    host.__tbState = 'built';
    patchHtml(host, `
      <div class="tb-replica-note" data-role="replica-note" hidden></div>
      <div class="tb-kpi" data-role="kpi"></div>
      <div class="section-card">
        <div class="section-card-head"><div class="title">${sprite('alert')} ${escapeHtml(T('detail.state.attention_title'))} <span data-role="attn-count"></span></div></div>
        <div class="tb-alert-list" data-role="alerts"></div>
        <div class="muted" data-role="alerts-none" hidden></div>
      </div>
      <div class="section-card">
        <div class="section-card-head"><div class="title">${sprite('users')} ${escapeHtml(T('detail.state.consumers_title'))} <span data-role="consumers-count"></span></div></div>
        <div class="section-sub">${escapeHtml(T('detail.state.consumers_sub'))}</div>
        <div data-role="consumers"></div>
        <div class="muted" data-role="consumers-none" hidden>${escapeHtml(T('detail.state.consumers_none'))}</div>
      </div>`);
  }
  const replicaNote = host.querySelector('[data-role="replica-note"]');
  replicaNote.hidden = view.fromReplica !== true;
  patchHtml(replicaNote, replicaNoteHtml('values', view.fromReplica === true));
  const name = topic.name;
  const groups = (stats?.groups || []).filter((g) => g.topic === name);
  const topicStats = (stats?.topics || []).find((t) => t.topic === name) || null;
  tiles(host.querySelector('[data-role="kpi"]'), stateKpis({ topicStats, stats, partitions, groups, nowMs }));

  const alerts = topicAlerts({ topic: name, stats, replicaLags, lagSeries, replicaTopics, replicasUnread, replication, nodes, nowMs });
  // A pattern the registry would refuse today makes every write fail, whatever the traffic says.
  if (view.schemaProblem) {
    const p = view.schemaProblem;
    alerts.unshift({ kind: 'schema', key: `schema:${p.subject}:${p.version}`, tone: 'warning', subject: p.subject, version: p.version, places: p.text });
  }
  // Only someone who manages the policy gets `view.protection`; the topic takes no message until the rule works.
  if (isHalted(view.protection?.state)) {
    alerts.unshift({ kind: 'protection', key: `protection:${view.protection.state}`, tone: 'warning', state: view.protection.state });
  }
  const alertsHost = host.querySelector('[data-role="alerts"]');
  const canAdmin = Boolean(access?.canAdmin);
  patchKeyedList(alertsHost, alerts.map((a) => ({ key: `${a.key}:${canAdmin}`, html: alertSkeleton(a, canAdmin) })));
  alerts.forEach((a, i) => {
    const el = alertsHost.children[i];
    if (!el) return;
    const t = alertTexts(a, nowMs, canAdmin);
    setText(el.querySelector('[data-role="title"]'), t.title);
    setText(el.querySelector('[data-role="m1"]'), t.m1 || '');
    setText(el.querySelector('[data-role="m2"]'), t.m2 || '');
  });
  const count = host.querySelector('[data-role="attn-count"]');
  patchHtml(count, alerts.length ? '<tf-chip size="sm" variant="outline" status="warn"></tf-chip>' : '');
  setAttr(count.firstElementChild, 'label', fmtCount(alerts.length));
  const none = host.querySelector('[data-role="alerts-none"]');
  none.hidden = alerts.length > 0;
  setText(none, T(allClearKey('detail.state.attention_none', { replicaTopics })));

  const consumers = topicConsumers(groups);
  const list = host.querySelector('[data-role="consumers"]');
  patchKeyedList(list, consumers.map((c) => ({ key: `${c.group}|${c.label}`, html: consumerSkeleton(c) })));
  consumers.forEach((c, i) => {
    const el = list.children[i];
    if (!el) return;
    setText(el.querySelector('[data-role="state"]'), T(c.keyGone ? 'detail.state.consumer_key_gone' : c.paused ? 'detail.state.consumer_paused' : 'detail.state.consumer_running'));
    setText(el.querySelector('[data-role="waiting"]'), c.waiting == null ? '-' : T('detail.state.consumer_waiting', { count: fmtCount(c.waiting) }));
    const bar = el.querySelector('[data-role="bar"]');
    setAttr(bar, 'value', String(c.share));
    setAttr(bar, 'tone', isLagging(groups.find((g) => g.group === c.group), nowMs) || c.paused ? 'warning' : 'accent');
  });
  const cCount = host.querySelector('[data-role="consumers-count"]');
  patchHtml(cCount, consumers.length ? '<tf-chip size="sm" variant="outline" status="neutral"></tf-chip>' : '');
  setAttr(cCount.firstElementChild, 'label', fmtCount(consumers.length));
  host.querySelector('[data-role="consumers-none"]').hidden = consumers.length > 0;
}
