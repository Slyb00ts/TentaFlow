// ===== File: modules/tentabus/bridge-detail.js - a bridge's page (mockups x03-*) =====
//
// Back, title with the state and the actions, a section picker (a select on a
// narrow screen) and a vertical menu: Stan, Połączenie, Trasy, Dane i dostęp,
// Nieprzetworzone, Dziennik, Zaawansowane. The skeleton is drawn once per
// bridge; every poll only patches what it shows (`paintDetail`): the tiles, the
// rows, the chart (it only appends the newest quarter of an hour). A secret is
// never shown: "ustawione <data> przez <kto>" and "Zmień…". Changes go to
// `bridge-windows.js` through `ctx.go`.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { setAttr, setText, patchHtml, paintStatCards } from '/js/lib/dom-patch.js';
import { I18n } from '/js/i18n.js';
import { T, fmtCount, fmtDayTime, fmtSince, fmtDate } from '/js/modules/tentabus/format.js';
import { BRIDGE_SECTIONS } from '/js/modules/tentabus/routes.js';
import * as M from '/js/modules/tentabus/bridge-model.js';
import { loadErrorHtml } from '/js/modules/tentabus/overview.js';
import { labelCells } from '/js/modules/tentabus/bridge-forms.js';
import { isMllp, peersText } from '/js/modules/tentabus/mllp-bridge.js';
import { isJournal, journalSections, paintJournalTable, paintJournalTopics, journalFile } from '/js/modules/tentabus/journal-bridge.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-select.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-stat-card.js';
import '/js/components/tf-stream-chart.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-empty-state.js';

const { TB } = M;
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const chip = (tone, label) => `<span class="tf-chip tf-chip--outline ${tone}">${escapeHtml(label)}</span>`;
const HISTORY_WINDOW_SECS = 86_400;

const SECTION_ICONS = { state: 'gauge', connection: 'network', table: 'database', topics: 'list', routes: 'share', access: 'shield', dlq: 'inbox', log: 'file-text', advanced: 'settings' };
/** The sections a bridge of another kind has: the journal's two are not among them. */
const sectionsOf = (detail) => (isJournal(detail) ? journalSections(detail) : BRIDGE_SECTIONS.filter((id) => id !== 'table' && id !== 'topics'));

function sectionLabel(id, detail) {
  // A file journal has a file where the others have a table.
  if (id === 'table' && M.connectionDraftFromConfig(detail.config).backend === 'sqlite') return TB('detail.section.file');
  return TB(`detail.section.${id}`);
}

const skeleton = (view) => `
  <div class="tb-detail">
    <div class="tb-back"><tf-button variant="ghost" icon="chevron-left" data-act="back">${escapeHtml(TB('detail.back_all'))}</tf-button></div>
    <div class="tb-title-row">
      <div class="tb-title-main">
        <h1 class="tb-title mono" data-role="title"></h1>
        <div class="tb-title-desc"><span data-role="subtitle"></span> <span data-role="state"></span></div>
      </div>
      <div class="tb-bridge-actions" data-role="actions"></div>
    </div>
    <div data-role="notice"></div>
    <tf-select class="tb-section-pick" data-role="pick" aria-label="${escapeAttr(TB('detail.sections'))}"></tf-select>
    <div class="tb-drill">
      <tf-tabs class="tb-section-nav" orientation="vertical" data-role="nav" value="${escapeAttr(view.section)}">
        ${sectionsOf(view.detail).map((id) => `<tf-tab id="${id}" icon="${SECTION_ICONS[id]}">${escapeHtml(sectionLabel(id, view.detail))}</tf-tab>`).join('')}
      </tf-tabs>
      <div class="tb-section">
        ${sectionsOf(view.detail).map((id) => `<div data-section="${id}" ${id === view.section ? '' : 'hidden'}></div>`).join('')}
      </div>
    </div>
  </div>`;

/** The card frame of a section block. */
const card = (icon, title, body, actions = '') => `
  <div class="section-card">
    <div class="section-card-head"><div class="title">${sprite(icon)} ${escapeHtml(title)}</div><div class="actions">${actions}</div></div>
    ${body}
  </div>`;

const vrow = (label, value, hint = '', action = '') => `
  <div class="tb-vrow"><div class="tb-vr-label">${escapeHtml(label)}</div>
    <div><div class="tb-vr-value">${value}</div>${hint ? `<div class="tb-vr-hint">${escapeHtml(hint)}</div>` : ''}</div>
    ${action ? `<div class="tb-vr-action">${action}</div>` : ''}</div>`;

const button = (act, label, { variant = 'secondary', icon = '', data = '', disabled = false } = {}) =>
  `<tf-button variant="${variant}" size="sm" ${icon ? `icon="${icon}"` : ''} data-act="${act}" ${data} ${disabled ? 'disabled' : ''}>${escapeHtml(label)}</tf-button>`;

/** "MQTT · mqtt.szpital.local:8883 · 3 trasy" (or "... :8883 +2 · ..." with more servers): what the bridge is, under its name. */
export function subtitleText(view) {
  const d = view.detail;
  if (!d) return '';
  const c = M.connectionDraftFromConfig(d.config);
  const routes = (d.config.routes || []).length;
  // The first server and how many more, as the list row says it ("127.0.0.1:1 +2"): the card names them all.
  const addresses = M.draftAddresses(c);
  const address = addresses.length > 1 ? `${addresses[0]} +${addresses.length - 1}` : M.hostPort(c.host, c.port);
  if (isJournal(d)) return [M.kindLabel(d.config.kind), c.backend === 'sqlite' ? TB('journal.file_address') : `PostgreSQL · ${address}`, TB('journal.subtitle_topics', { count: routes, n: routes })].join(' · ');
  if (isMllp(d)) return [M.kindLabel(d.config.kind), address, TB(`mllp.role_${c.role}`)].join(' · ');
  return [M.kindLabel(d.config.kind), address, TB('detail.subtitle_routes', { count: routes, n: routes })].filter(Boolean).join(' · ');
}

function titleActions(view) {
  const d = view.detail;
  if (!d || !view.canWrite) return '';
  return [
    button('test', TB('detail.act_test'), { icon: 'refresh' }),
    d.enabled ? button('pause', TB('detail.act_pause'), { icon: 'pause' }) : button('enable', TB('detail.act_enable'), { icon: 'play', variant: 'primary' }),
  ].join('');
}

// The route errors that put a bridge in "Błędna konfiguracja" although its settings are fine: the other system lacks a
// route's place or refuses it to the bridge's login. The fix is the route or the rights, not the connection.
const PLACE_ERRORS = new Set(['exchange_not_found', 'queue_not_found', 'topic_not_authorized', 'declare_mismatch', 'route_invalid', 'topic_not_found', 'partition_not_found', 'too_many_partitions']);
const routePlaceRefused = (figures) => [...(figures || new Map()).values()].some((f) => PLACE_ERRORS.has(f.lastError?.code));

/** What the page's alerts say: the state that needs a person, with what to do. */
export function attentionAlerts(view, nodeName = (id) => id) {
  const d = view.detail;
  if (!d) return [];
  const out = [];
  const state = view.summary?.state;
  const since = view.summary?.stateSinceMs ? fmtDayTime(view.summary.stateSinceMs, view.nowMs) : '';
  const coded = M.detailSentence(view.summary?.stateDetailCode, view.summary?.stateDetail);
  // A journal's routes are its topics, and its page calls them so.
  const routesAction = TB(isJournal(d) ? 'attention.act_topics' : 'attention.act_routes');
  // A state that has no start time yet is said without "od ...", and a free-text detail is never printed (only a coded sentence).
  const add = (tone, key, params = {}, actions = []) => out.push({ tone, title: TB(`attention.${key}_title`, params), text: TB(`attention.${key}_text${'since' in params && !params.since ? '_now' : ''}`, params).trim(), actions });
  if (state === 'access_refused' && view.summary?.stateDetailCode === 'secret_missing') add('danger', 'secret_missing', { detail: coded }, [['password', TB('attention.act_password')]]);
  else if (state === 'access_refused') add('danger', 'refused', { since }, [['password', TB('attention.act_password')], ['connection', TB('attention.act_connection')]]);
  else if (state === 'key_disabled') add('danger', 'key_disabled', {}, [['key-enable', TB('attention.act_enable_key')]]);
  else if (state === 'key_missing') add('danger', 'key_missing', {}, []);
  else if (state === 'reconnecting' && M.listens(M.connectionDraftFromConfig(d.config))) add('warning', 'port', { since }, [['test', TB('detail.act_test')], ['connection', TB('attention.act_connection')]]);
  else if (state === 'reconnecting') add('warning', 'reconnecting', { since, detail: coded || '' }, [['test', TB('detail.act_test')]]);
  else if (state === 'config_invalid' && routePlaceRefused(view.figures)) add('danger', 'config_route', {}, [['goto-routes', routesAction]]);
  else if (state === 'config_invalid') add('danger', 'config_invalid', {}, [['connection', TB('attention.act_connection')]]);
  else if (state === 'driver_unavailable') add('danger', 'driver', {}, []);
  else if (state === 'environment_mismatch') {
    // A route's topic of another environment stops that route only; a bridge of another environment does not start at all.
    const topicOnly = view.summary?.stateDetailCode === 'topic_environment_mismatch';
    add('warning', topicOnly ? 'environment_topic' : 'environment', {}, topicOnly ? [['goto-routes', routesAction]] : []);
    if (coded) out[out.length - 1].text = `${out[out.length - 1].text} ${coded}`;
  }
  else if (state === 'waiting_for_replication') add('info', 'replication', {}, []);
  else if (state === 'waiting_for_secret') add('info', 'secret_awaited', { detail: coded }, []);
  else if (state === 'paused_by_admin') add('warning', 'admin', {}, [['open_consumers', TB('attention.act_consumers')]]);
  else if (!d.enabled) add('info', 'disabled', {}, [['enable', TB('detail.act_enable')]]);
  if (view.staleSinceMs) out.unshift({ tone: 'warning', title: TB('attention.stale_title'), text: TB('attention.stale_text', { ago: fmtSince(view.staleSinceMs, view.nowMs) }), actions: [] });
  if (view.statusComplete === false) out.push({ tone: 'info', title: TB('attention.partial_title'), text: TB('attention.partial_text'), actions: [] });
  // What a route says about itself: the last error it reported and the messages its topic refused.
  const sick = [...(view.figures || new Map()).values()].filter((f) => f.lastError || f.rejected > 0);
  if (sick.length) {
    const lines = sick.map((f) => {
      const route = (d.config.routes || []).find((r) => r.routeId === f.routeId);
      const what = [f.lastError ? M.errorText(f.lastError.code) : '', f.rejected > 0 ? TB('state.routes_rejected', { count: fmtCount(f.rejected), n: f.rejected }) : ''].filter(Boolean).join(', ');
      return `${route ? M.routeLine(route, d.config.kind) : f.topic}: ${what}`;
    });
    out.push({ tone: 'warning', title: TB('attention.routes_title', { count: sick.length, n: sick.length }), text: lines.join('; '), actions: [['goto-routes', routesAction]] });
  }
  if (view.unprocessedTotal > 0) {
    out.push({ tone: 'info', title: TB('attention.unprocessed_title'), text: TB('attention.unprocessed_text', { count: fmtCount(view.unprocessedTotal), n: view.unprocessedTotal }), actions: [['goto-dlq', TB('attention.act_dlq')]] });
  }
  const drops = M.totalOf(view.figures || new Map(), 'dropped');
  if (drops > 0) out.push({ tone: 'warning', title: TB('attention.dropped_title', { count: fmtCount(drops), n: drops }), text: TB('attention.dropped_text'), actions: [] });
  return out;
}

function alertHtml(a, canWrite) {
  const actions = a.actions.filter(([act]) => canWrite || act === 'open_consumers' || act.startsWith('goto-')).map(([act, label]) => button(act, label, { variant: 'ghost' })).join('');
  return `<tf-alert tone="${a.tone}" title="${escapeAttr(a.title)}" message="${escapeAttr(a.text)}">${actions}</tf-alert>`;
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

function paintState(root, view) {
  const d = view.detail;
  const s = view.summary || {};
  const figures = view.figures || new Map();
  const running = M.stateTone(s.state) === 'ok';
  const lag = [...figures.values()].reduce((sum, r) => sum + r.lag, 0);
  const unprocessed = view.unprocessedTotal;
  const alerts = attentionAlerts(view, view.nodeName);
  if (!root.__built) {
    root.__built = true;
    root.innerHTML = `
      <div class="tb-kpi" data-role="kpi"></div>
      <div data-role="attention"></div>
      ${'' /* tiles painted in place */}
      <div data-role="where"></div>
      <div data-role="routes"></div>
      <div class="section-card"><div class="section-card-head"><div class="title">${sprite('activity')} ${escapeHtml(TB('state.chart_title'))}</div></div>
        <div class="tb-chart-box"><tf-stream-chart data-role="chart"></tf-stream-chart></div>
        <div class="muted" data-role="chart-lone" hidden></div>
        <div class="muted mt-sm">${escapeHtml(TB('state.chart_note'))}</div></div>`;
    const chart = root.querySelector('[data-role="chart"]');
    chart.height = 150;
    chart.window = HISTORY_WINDOW_SECS;
    chart.legend = { position: 'none' };
    chart.tooltip = { valueFormat: (v) => TB('state.chart_value', { count: fmtCount(Math.round(v)), n: Math.round(v) }) };
    chart.yAxis = { min: 0, ticks: 4, integer: true, format: (v) => fmtCount(v) };
    // A fixed window that ends with the current 15-minute bucket: a bucket stands at its own time and the ticks fall on whole hours.
    // The axis counts seconds back from that end: say the clock time, not "22 h ago".
    root.__chartEnd = chartEnd(Date.now());
    chart.xAxis = chartAxis(root);
    chart.series = [{ id: 'msgs', name: TB('state.chart_series'), tone: 'primary', style: 'solid', showInLegend: false, points: [] }];
    root.__lastX = 0;
    root.__chartSig = null;
    root.__chartPoints = null;
  }
  patchHtml(root.querySelector('[data-role="attention"]'), card('alert', TB('attention.title'), alerts.length
    ? `<div class="tb-bridges-alert">${alerts.map((a) => alertHtml(a, view.canWrite)).join('')}</div>`
    : `<div class="muted">${escapeHtml(TB('attention.none'))}</div>`));
  const rate = view.rate;
  paintStatCards(root.querySelector('[data-role="kpi"]'), [
    { key: 'rate', attrs: { label: TB('state.kpi_rate'), icon: 'activity', value: running && rate != null ? (rate < 10 ? rate.toFixed(1).replace('.', ',') : fmtCount(Math.round(rate))) : '-', suffix: TB('state.kpi_rate_suffix'), delta: running ? TB('state.kpi_rate_running') : TB('state.kpi_rate_stopped') } },
    { key: 'lag', attrs: { label: TB('state.kpi_lag'), icon: 'clock', value: fmtCount(lag), delta: lag ? TB('state.kpi_lag_some') : TB('state.kpi_lag_none'), accent: lag > 1000 ? 'warning' : null } },
    // A journal keeps every record: it has no unprocessed messages of its own.
    ...(isJournal(d) ? [] : [{ key: 'dlq', attrs: { label: TB('state.kpi_dlq'), icon: 'inbox', value: unprocessed == null ? '-' : fmtCount(unprocessed), delta: unprocessed ? TB('state.kpi_dlq_topics') : TB('state.kpi_dlq_none'), accent: unprocessed ? 'warning' : null } }]),
    { key: 'conn', attrs: { label: TB('state.kpi_conn'), icon: 'network', value: M.stateLabel(s.state), delta: [view.protocolText, s.stateSinceMs ? TB('list.since', { when: fmtDayTime(s.stateSinceMs, view.nowMs) }) : ''].filter(Boolean).join(' · '), accent: M.stateTone(s.state) === 'err' ? 'danger' : null } },
  ]);
  // The tables are drawn again only when their rows change (a node or a route came or went); a poll only rewrites the cells.
  const nodes = view.nodes || [];
  const whereEl = root.querySelector('[data-role="where"]');
  patchHtml(whereEl, card('cpu', TB('state.where_title'), nodes.length
    ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('state.where_node'))}</th><th>${escapeHtml(TB('state.where_state'))}</th><th>${escapeHtml(TB('state.where_protocol'))}</th><th>${escapeHtml(TB('state.where_cert'))}</th></tr></thead><tbody>${nodes.map((n) => `
      <tr data-node="${escapeAttr(n.nodeId)}"><td data-cell="node"></td><td data-cell="state"></td><td data-cell="protocol"></td><td data-cell="cert"></td></tr>`).join('')}</tbody></table>`
    : `<div class="muted">${escapeHtml(TB('state.where_none'))}</div>`));
  for (const n of nodes) {
    const tr = [...whereEl.querySelectorAll('tr[data-node]')].find((el) => el.dataset.node === n.nodeId);
    if (!tr) continue;
    setCell(tr.querySelector('[data-cell="node"]'), `${escapeHtml(n.label)}${n.isLocal ? ` <span class="muted">${escapeHtml(TB('state.where_this'))}</span>` : ''}`);
    setCell(tr.querySelector('[data-cell="state"]'), `${chip(M.stateTone(n.state), M.stateLabel(n.state))}${n.stale ? `<div class="muted">${escapeHtml(TB('state.where_stale', { ago: fmtSince(n.tsMs, view.nowMs) }))}</div>` : n.detail ? `<div class="muted">${escapeHtml(n.detail)}</div>` : ''}`);
    setCell(tr.querySelector('[data-cell="protocol"]'), escapeHtml(M.protocolLabel(n.protocol) || '-'));
    setCell(tr.querySelector('[data-cell="cert"]'), n.certExpiresMs ? escapeHtml(TB('state.where_cert_until', { date: fmtDate(n.certExpiresMs) })) : '-');
  }
  const routes = d.config.routes || [];
  const routesEl = root.querySelector('[data-role="routes"]');
  patchHtml(routesEl, card('share', TB(isJournal(d) ? 'journal.topics_title' : 'state.routes_title'), routes.length
    ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('state.routes_route'))}</th><th>${escapeHtml(TB('state.routes_state'))}</th><th class="num">${escapeHtml(TB('state.routes_msgs'))}</th><th class="num">${escapeHtml(TB('state.routes_lag'))}</th><th>${escapeHtml(TB('state.routes_error'))}</th></tr></thead><tbody>${routes.map((r) => `
      <tr data-route="${escapeAttr(r.routeId)}"><td class="mono tb-cell-topic">${escapeHtml(M.routeLine(r, d.config.kind))}</td><td data-cell="state"></td><td class="num" data-cell="msgs"></td><td class="num" data-cell="lag"></td><td data-cell="error"></td></tr>`).join('')}</tbody></table>`
    : `<div class="muted">${escapeHtml(TB('state.routes_none'))}</div>`));
  for (const r of routes) {
    const tr = [...routesEl.querySelectorAll('tr[data-route]')].find((el) => el.dataset.route === r.routeId);
    if (!tr) continue;
    const f = figures.get(r.routeId);
    const st = d.enabled && r.enabled !== false ? (f?.state || 'idle') : 'bridge_disabled';
    setCell(tr.querySelector('[data-cell="state"]'), chip(M.stateTone(st), M.stateLabel(st)));
    setCell(tr.querySelector('[data-cell="msgs"]'), routeCountsHtml(f));
    setCell(tr.querySelector('[data-cell="lag"]'), f ? escapeHtml(fmtCount(f.lag)) : '-');
    setCell(tr.querySelector('[data-cell="error"]'), routeProblemHtml(f));
  }
  paintChart(root, view);
}

// One table cell rewritten only when its markup changed: a poll never recreates a row or its buttons.
function setCell(cell, html) {
  if (!cell || cell.__cellHtml === html) return;
  cell.__cellHtml = html;
  cell.innerHTML = html;
}

// The last error of a route, what its status says about it (an environment, a missing password) and the messages it refused.
function routeProblemHtml(f) {
  if (!f) return '<span class="muted">-</span>';
  const parts = [];
  if (f.lastError) parts.push(`<span class="tb-warn-text">${escapeHtml(M.errorText(f.lastError.code))}</span>`);
  if (f.detail) parts.push(`<div class="muted">${escapeHtml(f.detail)}</div>`);
  if (f.rejected > 0) parts.push(`<div class="muted">${escapeHtml(TB('state.routes_rejected', { count: fmtCount(f.rejected), n: f.rejected }))}</div>`);
  return parts.length ? parts.join('') : '<span class="muted">-</span>';
}

// The count of messages a route carried, and under it what an in route acknowledged without writing: a replay the topic already held, a message of a position that was moved.
function routeCountsHtml(f) {
  if (!f) return '-';
  const lines = [];
  if (f.direction === 'in' || f.deduplicated > 0) lines.push(TB('state.routes_deduplicated', { count: fmtCount(f.deduplicated) }));
  if (f.direction === 'in' || f.fenced > 0) lines.push(TB('state.routes_fenced', { count: fmtCount(f.fenced) }));
  return `${escapeHtml(fmtCount(f.msgs))}${lines.map((line) => `<div class="muted">${escapeHtml(line)}</div>`).join('')}`;
}

const narrowScreen = () => typeof globalThis.matchMedia === 'function' && globalThis.matchMedia('(max-width: 767px)').matches;
const clockLabel = (ms) => {
  try { return new Intl.DateTimeFormat(I18n.getLanguage(), { hour: '2-digit', minute: '2-digit', hour12: false }).format(new Date(ms)); } catch { return ''; }
};

// The chart appends the buckets that came after the last one drawn and re-seeds only when an earlier bucket changed
// (the open bucket grows until it closes), so a poll that brings nothing new touches nothing.
const chartEnd = (nowMs) => (Math.floor(nowMs / M.HISTORY_STEP_MS) + 1) * M.HISTORY_STEP_MS;
const chartAxis = (root) => ({ ticks: narrowScreen() ? 3 : 6, endMs: root.__chartEnd, roundHours: true, format: (secs) => clockLabel(root.__chartEnd + secs * 1000) });

function paintChart(root, view) {
  const chart = root.querySelector('[data-role="chart"]');
  if (!chart || !view.history) return;
  const end = chartEnd(view.nowMs || Date.now());
  if (end !== root.__chartEnd) {
    // Once per bucket the window moves on by one step.
    root.__chartEnd = end;
    chart.xAxis = chartAxis(root);
  }
  const points = M.historyPoints(view.history, view.nowMs || Date.now());
  const sig = points.map((p) => `${p.x}:${p.y}`).join(',');
  if (root.__chartSig === sig) return;
  const drawn = root.__chartPoints || [];
  const lastX = root.__lastX || 0;
  const appendOnly = drawn.length > 0 && drawn.every((p, i) => points[i] && points[i].x === p.x && points[i].y === p.y);
  root.__chartSig = sig;
  root.__chartPoints = points;
  if (!points.length) return;
  // One bucket cannot draw a line: its two ends are the same point, which the style turns into a dot, and a caption says its value.
  const lone = points.length === 1;
  chart.classList.toggle('tb-chart--lone', lone);
  const caption = root.querySelector('[data-role="chart-lone"]');
  if (caption) {
    caption.hidden = !lone;
    caption.textContent = lone ? TB('state.chart_lone', { count: fmtCount(Math.round(points[0].y)), n: Math.round(points[0].y), time: clockLabel(points[0].x) }) : '';
  }
  if (lone) {
    chart.series = [{ id: 'msgs', name: TB('state.chart_series'), tone: 'primary', style: 'solid', showInLegend: false, points: [{ ...points[0] }, { ...points[0] }] }];
    root.__lastX = points[0].x;
    return;
  }
  if (!appendOnly || typeof chart.push !== 'function') {
    chart.series = [{ id: 'msgs', name: TB('state.chart_series'), tone: 'primary', style: 'solid', showInLegend: false, points: points.map((p) => ({ ...p })) }];
    root.__lastX = points[points.length - 1].x;
    return;
  }
  for (const p of M.newerPoints(points, lastX)) {
    chart.push(p.x, { msgs: p.y });
    root.__lastX = p.x;
  }
}

/** The kind-specific line under the address: where in the server the journal (or the protocol) lives. */
function connectionExtraRows(d, c, protocol) {
  if (d.config.kind === 'amqp') return vrow(TB('form.vhost'), `<span class="mono">${escapeHtml(c.vhost)}</span>`, protocol ? TB('connection.row_version_running', { protocol }) : '');
  if (d.config.kind === 'kafka') return '';
  if (isMllp(d)) return vrow(TB('mllp.role'), escapeHtml(TB(`mllp.role_${c.role}`)), TB(`mllp.role_${c.role}_desc`)) + (M.listens(c) ? vrow(TB('mllp.allow'), `<span class="mono">${escapeHtml(peersText(c))}</span>`) : '');
  if (d.config.kind === 'message_log') return vrow(TB('form.database'), `<span class="mono">${escapeHtml(c.database)}</span>`) + vrow(TB('form.schema'), `<span class="mono">${escapeHtml(c.schema)}</span>`);
  return vrow(TB('connection.row_version'), escapeHtml(TB(`form.version_${c.version}`)), protocol ? TB('connection.row_version_running', { protocol }) : '');
}

/**
 * A PostgreSQL journal's security row (TB-08 #22, mockups t14-mostek-dziennik-pg-polaczenie-*): without TLS it says
 * that the administrator allowed it, and who and when when the bridge's journal is loaded; with TLS, that a
 * connection without it stays off until allowed in "Zmień".
 */
function journalSecurityRow(view, c) {
  if (c.security !== 'off') return vrow(TB('connection.row_security'), escapeHtml(TB(`form.security_${c.security}`)), c.allowPlain ? '' : M.TC('encryption.off_hint'));
  if (!c.allowPlain) return vrow(TB('connection.row_security'), `${escapeHtml(TB('form.security_off'))} ${chip('err', M.TC('encryption.pill_disabled'))}`, M.TC('encryption.not_allowed'));
  const allowed = (view.journal || []).find((e) => String(e.code || e.action || '').replace(/^bus\.bridge\./, '') === 'unencrypted_confirmed');
  const hint = allowed ? M.TC('encryption.off_by', { user: allowed.actorLabel || '-', when: M.journalWhen(allowed, (ms) => fmtDayTime(ms, view.nowMs)) }) : M.TC('encryption.off_allowed');
  return vrow(TB('connection.row_security'), `${escapeHtml(M.TC('encryption.off_value'))} ${chip('warn', M.TC('encryption.off_chip'))}`, hint);
}

function paintConnection(root, view) {
  const d = view.detail;
  const c = M.connectionDraftFromConfig(d.config);
  const secrets = M.secretsByName(d.secrets);
  const w = view.canWrite;
  const protocol = view.protocolText;
  const addresses = M.draftAddresses(c);
  const rows = [
    vrow(TB('connection.row_kind'), escapeHtml(M.kindLabel(d.config.kind))),
    // Every server of the connection, in the order the bridge tries them.
    vrow(TB(addresses.length > 1 ? 'connection.row_addresses' : 'connection.row_address'), addresses.map((a) => `<div class="mono">${escapeHtml(a)}</div>`).join(''), TB(M.listens(c) ? 'mllp.own_address' : addresses.length > 1 ? 'connection.row_addresses_hint' : 'connection.row_address_hint')),
    connectionExtraRows(d, c, protocol),
    d.config.kind === 'message_log' ? journalSecurityRow(view, c) : vrow(TB('connection.row_security'), escapeHtml(M.securityText(c)), c.security === 'off' ? TB('connection.row_security_plain') : ''),
    isMllp(d) ? '' : vrow(TB('connection.row_login'), escapeHtml(M.loginText(c))),
    c.security !== 'off' && c.serverName ? vrow(TB('form.server_name'), `<span class="mono">${escapeHtml(c.serverName)}</span>`) : '',
    c.security !== 'off' && c.pin ? vrow(TB('form.pin'), `<span class="mono">${escapeHtml(c.pin)}</span>`) : '',
    c.security !== 'off' && c.minVersion ? vrow(TB('form.min_version'), escapeHtml(TB(`form.min_version_opt.${c.minVersion.replace('.', '_')}`))) : '',
    // One row per advanced setting that is not the default, so each can be read on its own.
    ...advancedPairs(c).map(([label, value]) => vrow(label, escapeHtml(value))),
    advancedPairs(c).length ? '' : vrow(TB('connection.row_advanced'), escapeHtml(TB('connection.advanced_default'))),
  ].join('');
  const secretRows = [
    M.loginHasPassword(c.login) && d.config.kind !== 'message_log' || d.config.kind === 'message_log' && c.login === 'plain' ? vrow(TB('form.password'), escapeHtml(M.secretLine(secrets.get('password'), (ms) => fmtDate(ms))), TB('connection.secret_hint'), w ? button('password', TB('connection.change_secret')) : '') : '',
    M.hasOwnCertificate(c) ? vrow(TB(isMllp(d) ? 'mllp.own_cert' : 'connection.row_cert'), escapeHtml(c.certPem ? TB('connection.cert_set') : TB('connection.cert_missing')), '', '') : '',
    M.hasOwnCertificate(c) ? vrow(TB(isMllp(d) ? 'mllp.own_key' : 'form.key'), escapeHtml(M.secretLine(secrets.get('client_key_pem'), (ms) => fmtDate(ms))), TB('connection.secret_hint'), w ? button('certificate', TB('connection.change_secret')) : '') : '',
    c.security !== 'off' && c.caPem ? vrow(TB(M.listens(c) ? 'mllp.their_ca' : 'form.ca'), escapeHtml(TB('connection.ca_set')), '', w ? button('certificate', TB('connection.change_secret')) : '') : '',
  ].join('');
  patchHtml(root, `
    ${card('network', TB('connection.card'), `<div class="tb-vrows">${rows}</div>`, w ? button('connection', TB('connection.edit'), { icon: 'edit' }) : '')}
    ${card('lock', TB('connection.secrets_card'), `<div class="tb-vrows">${secretRows || `<div class="muted">${escapeHtml(TB('connection.no_secrets'))}</div>`}</div>`)}`);
}

/** The advanced settings a connection sets ("Sprawdzanie połączenia (s): 60 · ..."), or that it keeps the defaults. */
export function advancedText(c) {
  const pairs = advancedPairs(c);
  return pairs.length ? pairs.map(([label, value]) => `${label}: ${value}`).join(' · ') : TB('connection.advanced_default');
}

/** The advanced settings a connection sets, as [label, value] pairs (none for a connection that keeps the defaults). */
export function advancedPairs(c) {
  const set = [...M.advancedEndpoint(c), ...M.limitKeys(c.kind)].map((a) => a[1]).filter((field) => String(c[field] ?? '').trim() !== '');
  const pairs = set.map((field) => [TB(`form.adv.${field}`), String(c[field]).trim()]);
  if (c.kind === 'kafka') {
    // The two Kafka settings that are not numbers: the name the cluster sees and the compression of what is sent.
    if (String(c.clientId || '').trim()) pairs.unshift([TB('form.client_id'), String(c.clientId).trim()]);
    if (c.compression && c.compression !== M.DEFAULT_COMPRESSION) pairs.unshift([TB('form.compression'), TB(`form.compression_opt.${c.compression}`)]);
  }
  return pairs;
}

function paintRoutes(root, view) {
  const d = view.detail;
  const routes = d.config.routes || [];
  const w = view.canWrite;
  const figures = view.figures || new Map();
  // An MLLP message has no headers, and a port of ours takes messages into one topic.
  const mllp = isMllp(d);
  const single = mllp && M.listens(M.connectionDraftFromConfig(d.config));
  const rows = routes.map((r) => {
    const extras = M.routeExtras(r, d.config.kind).map((line) => `<div class="muted">${escapeHtml(line)}</div>`).join('');
    return `<tr data-route="${escapeAttr(r.routeId)}"><td class="tb-cell-topic"><span class="mono">${escapeHtml(M.routeLine(r, d.config.kind))}</span>${extras}</td>
      <td>${escapeHtml(M.confirmText(r))}</td>
      ${mllp ? '' : `<td>${escapeHtml(M.headersText(r))}</td>`}
      <td>${r.enabled === false ? chip('neutral', TB('routes.off')) : chip('ok', TB('routes.on'))}</td>
      <td class="num" data-cell="msgs"></td>
      <td class="tb-row-actions">${w ? `${button('route-edit', TB('routes.edit'), { data: `data-route-id="${escapeAttr(r.routeId)}"` })} ${single ? '' : button('route-remove', TB('routes.remove'), { variant: 'ghost', data: `data-route-id="${escapeAttr(r.routeId)}"` })}` : ''}</td></tr>`;
  }).join('');
  patchHtml(root, card('share', TB('routes.card'), routes.length
    ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('routes.col_route'))}</th><th>${escapeHtml(TB('routes.col_confirm'))}</th>${mllp ? '' : `<th>${escapeHtml(TB('routes.col_headers'))}</th>`}<th>${escapeHtml(TB('routes.col_on'))}</th><th class="num">${escapeHtml(TB('routes.col_msgs'))}</th><th></th></tr></thead><tbody>${rows}</tbody></table>
       ${single ? '' : `<div class="tb-table-footer">${escapeHtml(TB('routes.footer', { count: routes.length, n: routes.length, max: M.MAX_ROUTES }))}</div>`}`
    : `<div class="muted">${escapeHtml(TB('state.routes_none'))}</div>`,
  w && !(single && routes.length) ? button('route-add', TB('routes.add'), { icon: 'plus', variant: 'primary', disabled: routes.length >= M.MAX_ROUTES }) : ''));
  for (const tr of root.querySelectorAll('tr[data-route]')) {
    const f = figures.get(tr.dataset.route);
    setCell(tr.querySelector('[data-cell="msgs"]'), f ? escapeHtml(fmtCount(f.msgs)) : '-');
  }
}

function paintAccess(root, view) {
  const d = view.detail;
  const rights = M.rightsOf(d.config.routes);
  const keyRows = [
    vrow(TB('access.key_row'), `<span class="mono">${escapeHtml(d.keyUid || '-')}</span>`, TB('access.key_hint')),
    vrow(TB('access.key_active'), escapeHtml(d.keyActive ? TB('access.key_on') : TB('access.key_off')), TB('access.key_managed_here')),
  ].join('');
  const policies = view.policies || new Map();
  const rows = rights.map((r) => {
    const rules = (policies.get(r.topic) || []);
    // The rule of the bridge's own key wins; without one the bridge sees what "Wszyscy" see. A rule lists the fields it SHOWS.
    const ownRules = rules.filter((p) => p.subjectType === 'api_key');
    const readRule = ownRules.find((p) => p.direction === 'read');
    const writeRule = ownRules.find((p) => p.direction === 'write');
    const anyRead = rules.find((p) => p.subjectType === 'any' && p.direction === 'read');
    const unusedRead = readRule && !r.read;
    const unusedWrite = writeRule && !r.write;
    const sees = !r.read ? TB('access.sees_none') : readRule ? TB('access.sees_fields', { count: readRule.fields.length, n: readRule.fields.length }) : anyRead ? TB('access.sees_fields_any', { count: anyRead.fields.length, n: anyRead.fields.length }) : policies.has(r.topic) ? TB('access.sees_all') : TB('access.sees_policy');
    return `<tr><td class="mono">${escapeHtml(r.topic)}</td><td>${r.read ? '✓' : '-'}</td><td>${r.write ? '✓' : '-'}</td>
      <td>${escapeHtml(sees)}${unusedRead || unusedWrite ? ` ${chip('warn', TB('access.unused'))}<div class="muted">${escapeHtml(TB('access.unused_hint'))}</div>` : ''}</td>
      <td class="tb-row-actions">${r.read ? button('preview', TB('access.preview'), { icon: 'eye', data: `data-topic="${escapeAttr(r.topic)}"` }) : ''} ${button('open-hiding', TB('access.rules'), { variant: 'ghost', data: `data-topic="${escapeAttr(r.topic)}"` })}</td></tr>`;
  }).join('');
  patchHtml(root, `
    ${card('key', TB('access.key_card'), `<div class="tb-vrows">${keyRows}</div>`, view.canWrite ? (d.keyActive ? button('key-disable', TB('integ.keys.disable'), { icon: 'pause' }) : button('key-enable', TB('integ.keys.enable'), { icon: 'play', variant: 'primary' })) : '')}
    ${card('shield', TB('access.rights_card'), rights.length
      ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('access.col_topic'))}</th><th>${escapeHtml(TB('access.col_read'))}</th><th>${escapeHtml(TB('access.col_write'))}</th><th>${escapeHtml(TB('access.col_sees'))}</th><th></th></tr></thead><tbody>${rows}</tbody></table>`
      : `<div class="muted">${escapeHtml(TB('state.routes_none'))}</div>`)}
    <tf-alert tone="info" title="${escapeAttr(TB('access.key_title'))}" message="${escapeAttr(TB('access.key_text'))}"></tf-alert>`);
}

function paintDlq(root, view) {
  const topics = M.rightsOf(view.detail.config.routes).filter((r) => r.read || r.write);
  const rows = topics.map((r) => {
    const n = view.dlqDepth?.(r.topic);
    return `<tr><td class="mono">${escapeHtml(r.topic)}</td><td class="num">${n == null ? '-' : escapeHtml(fmtCount(n))}</td><td class="tb-row-actions">${button('open-dlq', TB('dlq.open'), { data: `data-topic="${escapeAttr(r.topic)}"` })}</td></tr>`;
  }).join('');
  patchHtml(root, `${card('inbox', TB('dlq.card'), `<div class="muted">${escapeHtml(TB('dlq.lead'))}</div>
    ${topics.length ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('access.col_topic'))}</th><th class="num">${escapeHtml(TB('dlq.col_count_all'))}</th><th></th></tr></thead><tbody>${rows}</tbody></table>` : `<div class="muted">${escapeHtml(TB('state.routes_none'))}</div>`}`)}
    <tf-alert tone="info" title="${escapeAttr(TB('dlq.reasons_title'))}" message="${escapeAttr(TB('dlq.reasons_text'))}"></tf-alert>`);
}

function paintLog(root, view) {
  const entries = view.journal;
  const rows = (entries || []).map((e) => `<tr><td class="tb-nowrap">${escapeHtml(M.journalWhen(e, (ms) => fmtDayTime(ms, view.nowMs)))}</td><td>${escapeHtml(M.journalTitle(e))}</td><td class="tb-nowrap">${escapeHtml(e.actorLabel || '-')}</td><td class="muted">${escapeHtml(M.journalFacts(e.facts, String(e.code || e.action || '').replace(/^bus\.bridge\./, '')))}</td></tr>`).join('');
  patchHtml(root, card('file-text', TB('log.card'), entries == null
    ? `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`
    : entries.length
      ? `<table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('log.col_when'))}</th><th>${escapeHtml(TB('log.col_what'))}</th><th>${escapeHtml(TB('log.col_who'))}</th><th>${escapeHtml(TB('log.col_details'))}</th></tr></thead><tbody>${rows}</tbody></table>`
      : `<div class="muted">${escapeHtml(TB('log.none'))}</div>`));
}

function paintAdvanced(root, view) {
  const d = view.detail;
  const w = view.canWrite;
  const info = [
    vrow(TB('advanced.id'), `<span class="mono">${escapeHtml(d.bridgeId)}</span>`),
    vrow(TB('advanced.environment'), escapeHtml(d.config.environment ? M.envWord(d.config.environment) : '-')),
    vrow(TB('advanced.created'), escapeHtml(`${fmtDate(d.createdAtMs)}${d.createdByLabel ? ` · ${d.createdByLabel}` : ''}`)),
    vrow(TB('advanced.updated'), escapeHtml(fmtDayTime(d.updatedAtMs, view.nowMs))),
    vrow(TB('advanced.generation'), escapeHtml(String(d.generation ?? '-')), TB('advanced.generation_hint')),
  ].join('');
  // Where MQTT and RabbitMQ keep the read position is said below the cards; a Kafka bridge has its own card for it.
  const gaps = ['kafka', 'mllp'].includes(d.config.kind) ? '' : `<div class="muted">${escapeHtml(TB('advanced.gaps'))}</div>`;
  // Three hosts: the read-position card keeps its table between polls (its cells are written in place), the others are patched as text.
  if (!root.__built) {
    root.__built = true;
    root.innerHTML = '<div data-role="adv-info"></div><div data-role="cursor"></div><div data-role="adv-rest"></div>';
  }
  patchHtml(root.querySelector('[data-role="adv-info"]'), card('settings', TB('advanced.card'), `<div class="tb-vrows">${info}</div>`));
  paintCursor(root.querySelector('[data-role="cursor"]'), view);
  patchHtml(root.querySelector('[data-role="adv-rest"]'), `
    ${w ? `<div class="section-card tb-danger-zone"><div class="section-card-head"><div class="title">${sprite('alert')} ${escapeHtml(TB('advanced.danger'))}</div></div>
      ${vrow(TB('advanced.delete_row'), escapeHtml(TB('advanced.delete_text')), '', button('delete', TB('advanced.delete'), { variant: 'danger', icon: 'trash' }))}</div>` : ''}
    ${gaps}`);
}

/**
 * "Miejsce czytania tras z zewnątrz": a Kafka bridge's in routes with how far each has read and what waits in Kafka, and
 * "Przesuń…"; MQTT and RabbitMQ say why there is nothing to move. The table is written once per set of routes: a poll only
 * rewrites the cells whose text changed (the positions move with every message), never the rows or their buttons.
 */
function paintCursor(host, view) {
  const d = view.detail;
  const kind = d.config.kind;
  const ins = (d.config.routes || []).filter((r) => r.direction === 'in');
  const figures = view.figures || new Map();
  // A hospital system keeps no place to read from: it sends a message again until it hears an answer.
  if (kind === 'mllp') { patchHtml(host, ''); return; }
  if (kind !== 'kafka' || !ins.length) {
    patchHtml(host, card('layers', TB('cursor.title'), `<div class="muted">${escapeHtml(TB(kind === 'mqtt' ? 'cursor.none_mqtt' : kind === 'amqp' ? 'cursor.none_amqp' : 'cursor.none_routes'))}</div>`));
    return;
  }
  const w = view.canWrite;
  patchHtml(host, card('layers', TB('cursor.title'), `<div class="muted">${escapeHtml(TB('cursor.sub'))}</div>
    <table class="tb-table tb-table--cards"><thead><tr><th>${escapeHtml(TB('state.routes_route'))}</th><th>${escapeHtml(TB('cursor.col_at'))}</th><th class="num">${escapeHtml(TB('cursor.col_waiting'))}</th><th></th></tr></thead>
    <tbody>${ins.map((r) => `<tr data-cursor-route="${escapeAttr(r.routeId)}"><td class="mono tb-cell-topic">${escapeHtml(M.routeLine(r))}</td><td data-cell="at"></td><td class="num" data-cell="waiting"></td>
      <td class="tb-row-actions">${w ? button('cursor-move', TB('cursor.move'), { data: `data-route-id="${escapeAttr(r.routeId)}"` }) : ''}</td></tr>`).join('')}</tbody></table>`));
  for (const tr of host.querySelectorAll('tr[data-cursor-route]')) {
    const figure = M.cursorFigures(figures.get(tr.dataset.cursorRoute));
    const moved = figure.reset ? `<div class="muted">${escapeHtml(TB('cursor.moved_by', { when: fmtDayTime(figure.reset.atMs, view.nowMs), user: figure.reset.userLabel || '-' }))}</div>` : '';
    const at = figure.positions.length
      ? `<div>${escapeHtml(M.cursorNowLine(figure, (ms) => fmtDayTime(ms, view.nowMs)))}</div><div class="muted mono">${escapeHtml(M.positionsText(figure.positions, fmtCount))}</div>${moved}`
      : `<span class="muted">-</span>${moved}`;
    setCell(tr.querySelector('[data-cell="at"]'), at);
    const waiting = figure.waiting == null ? '-' : `${escapeHtml(fmtCount(figure.waiting))}${figure.live ? '' : `<div class="muted">${escapeHtml(TB('cursor.waiting_then'))}</div>`}`;
    setCell(tr.querySelector('[data-cell="waiting"]'), waiting);
  }
}

const PAINTERS = { state: paintState, connection: paintConnection, table: paintJournalTable, topics: paintJournalTopics, routes: paintRoutes, access: paintAccess, dlq: paintDlq, log: paintLog, advanced: paintAdvanced };

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/**
 * Draws or patches a bridge's page from `ctx.view()` = `{ detail, summary,
 * status, nodes, figures, history, journal, policies, section, canWrite, rate,
 * protocolText, unprocessedTotal, dlqDepth(topic), error, errorKind, notice,
 * nodeName, instanceLabel, nowMs }`. `detail` is `null` while loading.
 * `ctx.go({ kind, ... })` carries every move and change.
 */
export function drawBridgeDetail(body, ctx) {
  const view = ctx.view();
  if (!view.detail) {
    const mode = view.error ? `error:${view.errorKind}` : 'loading';
    if (body.__tbMode === mode) return;
    body.__tbMode = mode;
    body.__tbBridge = null;
    patchHtml(body, mode === 'loading'
      ? `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`
      : `${view.errorKind === 'gone'
        ? `<div class="section-card"><tf-empty-state badge icon="alert" title="${escapeAttr(TB('detail.gone_title'))}" message="${escapeAttr(TB('detail.gone_text'))}"></tf-empty-state></div>`
        : loadErrorHtml({ kind: view.errorKind, instanceLabel: view.instanceLabel, titleKey: 'shell.tabs.bridges' })}<div class="tb-back-row"><tf-button variant="ghost" icon="chevron-left" data-act="back">${escapeHtml(TB('detail.back_all'))}</tf-button></div>`);
    wire(body, ctx);
    return;
  }
  const key = view.detail.bridgeId;
  if (body.__tbMode !== 'detail' || body.__tbBridge !== key) {
    body.__tbMode = 'detail';
    body.__tbBridge = key;
    body.innerHTML = skeleton(view);
    for (const id of sectionsOf(view.detail)) body.querySelector(`[data-section="${id}"]`).__built = false;
    const pick = body.querySelector('[data-role="pick"]');
    pick.setOptions(sectionsOf(view.detail).map((id) => ({ value: id, label: sectionLabel(id, view.detail) })), view.section);
    pick.addEventListener('change', (e) => ctx.go({ kind: 'section', section: e.detail.value }));
    body.querySelector('[data-role="nav"]').addEventListener('change', (e) => { if (e.detail?.value) ctx.go({ kind: 'section', section: e.detail.value }); });
    wire(body, ctx);
  }
  setText(body.querySelector('[data-role="title"]'), view.detail.config.name);
  patchHtml(body.querySelector('[data-role="subtitle"]'), escapeHtml(subtitleText(view)));
  patchHtml(body.querySelector('[data-role="state"]'), chip(M.stateTone(view.summary?.state), M.stateLabel(view.summary?.state)));
  patchHtml(body.querySelector('[data-role="actions"]'), titleActions(view));
  patchHtml(body.querySelector('[data-role="notice"]'), view.notice ? `<tf-alert tone="${escapeAttr(view.notice.tone || 'success')}" title="${escapeAttr(view.notice.title)}" message="${escapeAttr(view.notice.text || '')}"></tf-alert>` : '');
  const sections = sectionsOf(view.detail);
  // An address may ask for a section this kind of bridge does not have.
  const section = sections.includes(view.section) ? view.section : sections[0];
  const nav = body.querySelector('[data-role="nav"]');
  if (nav.getAttribute('value') !== section) nav.setAttribute('value', section);
  setAttr(body.querySelector('[data-role="pick"]'), 'value', section);
  for (const id of sections) {
    const el = body.querySelector(`[data-section="${id}"]`);
    el.hidden = id !== section;
    if (id === section) { PAINTERS[id](el, view); labelCells(el); }
  }
}

function wire(body, ctx) {
  if (body.__tbWired) return;
  body.__tbWired = true;
  body.addEventListener('click', (e) => {
    const retry = e.target.closest('[data-go="retry"]');
    if (retry && body.contains(retry)) { ctx.go({ kind: 'retry' }); return; }
    const el = e.target.closest('[data-act]');
    if (!el || !body.contains(el) || el.hasAttribute('disabled')) return;
    e.preventDefault();
    const act = el.dataset.act;
    if (act === 'back') ctx.go({ kind: 'back' });
    else ctx.go({ kind: act, routeId: el.dataset.routeId, topic: el.dataset.topic });
  });
}
