// =============================================================================
// File: modules/events.js
// Description: Zdarzenia - the browser over the run event log (§2.10). Three
//   bands: filters, <tf-run-timeline>, and the turn-grouped ledger next to the
//   record inspector.
//
//   The server returns STORED ROWS, not bars. Turning them into spans is
//   `lib/run-events.js`, shared with the Code Studio session tab so both hosts
//   plot the same numbers; this module owns only the screen: filters, the
//   grouped ledger and the inspector.
//
//   Filtering and paging are the SERVER's: every filter goes into the request
//   and the next page is the keyset cursor from the previous response. Arriving
//   with `?correlation=<id>` (the audit deep link) preselects that filter and
//   shows it as a clearable chip - nothing else is narrowed. The same filter is
//   typed into the visible "Korelacja" input of the filter bar, and the
//   inspector of a run offers its correlation section (copy, the bus record
//   that triggered it, "show everything with this correlation").
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, fmtMs, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { createVirtualList } from '/js/lib/virtual-list.js';
import {
  normalizeRow, plotFrom, actorLabel, rowName, rowDetail, runOutcome, finishStatusLabel,
} from '/js/lib/run-events.js';
import {
  busRecordHref, busSourceOf, normalizeCorrelation,
} from '/js/lib/correlation.js';
import '/js/components/tf-run-timeline.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';

const PAGE_SIZE = 200;
// Loading the next page this far from the bottom keeps the list ahead of the
// scroll instead of stalling at the last row.
const LOAD_MORE_PX = 600;

// Every FlowOrigin slug (flow_engine/dispatcher.rs). The list is closed on the
// server - an unknown slug is a bad request - so it is spelled out here rather
// than collected from the rows: a chip must be offerable before any row of that
// origin has been seen.
const ORIGINS = [
  'chat', 'dashboard', 'project', 'code_studio', 'api', 'addon',
  'camera', 'meeting', 'scheduler', 'mesh', 'agent', 'system', 'bus', 'process',
];

// Origin → colour class in events.css. Two slugs are abbreviated there
// (code_studio → o-code, scheduler → o-sched), so the mapping is explicit.
const ORIGIN_CLASS = {
  chat: 'o-chat',
  dashboard: 'o-dashboard',
  project: 'o-project',
  code_studio: 'o-code',
  api: 'o-api',
  addon: 'o-addon',
  camera: 'o-camera',
  meeting: 'o-meeting',
  scheduler: 'o-sched',
  mesh: 'o-mesh',
  agent: 'o-agent',
  system: 'o-system',
  bus: 'o-bus',
  process: 'o-process',
};

// Time windows offered by the range control; `all` sends no lower bound.
const RANGES = { '15m': 900_000, '1h': 3_600_000, '24h': 86_400_000, all: null };

// Item heights for the virtualizer. Two sets because under 720px events.css
// lays a row out on two lines.
const ROW_H = 33;
const HEAD_H = 37;
const ROW_H_NARROW = 52;
const HEAD_H_NARROW = 45;

// TentaBus instance names by id, for the run inspector; empty until (or unless) the roster loads.
const busInstanceNames = new Map();

async function loadBusInstanceNames() {
  try {
    const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' });
    for (const app of Array.isArray(apps) ? apps : []) {
      if (app.packageId !== 'tentabus' || !app.addonId) continue;
      const name = (app.titleKey && I18n.t(app.titleKey)) || app.title;
      if (name) busInstanceNames.set(String(app.addonId), String(name));
    }
  } catch { /* the inspector falls back to the instance id */ }
}

const state = {
  origins: new Set(ORIGINS),
  actorId: null,
  // Set only by the audit deep link (`#/events?correlation=<id>`). It is a
  // server-side filter like every other one, and it is shown as a clearable
  // chip so an operator can tell a narrowed page from a full one.
  correlationId: null,
  range: 'all',
  search: '',
  rows: [],
  records: [],
  items: [],
  epoch: 0,
  cursor: null,
  hasMore: false,
  loading: false,
  loadError: null,
  scopedToSelf: false,
  selectedKey: null,
  hotBandId: null,
  // Guards against a slower answer to an older filter overwriting a newer one.
  requestSeq: 0,
};

let list = null;
let timeline = null;
let narrowQuery = null;
let onNarrowChange = null;

function t(key, vars) { return I18n.t(`events.${key}`, vars ?? null); }

function lang() { return I18n.getLanguage ? I18n.getLanguage() : 'pl'; }

/** Wall clock of one event. */
function clock(ms) {
  return new Date(ms).toLocaleTimeString(lang(), { hour12: false });
}

function originClass(origin) { return ORIGIN_CLASS[origin] ?? 'o-system'; }

// -----------------------------------------------------------------------------
// Ledger grouping
// -----------------------------------------------------------------------------

/**
 * Runs newest-first (the order the cursor pages in, so scrolling down goes
 * back in time); inside a run its groups and rows oldest-first.
 */
// A step is ONE ledger entry: the closing row, which already carries the
// duration. Its opening row and its stored content (`step_io`) are folded into
// it instead of being listed as rows of their own.
function foldSteps(rows) {
  const byRun = new Map();
  for (const row of rows) {
    if (!byRun.has(row.runId)) byRun.set(row.runId, []);
    byRun.get(row.runId).push(row);
  }
  for (const runRows of byRun.values()) {
    runRows.sort((a, b) => a.seq - b.seq);
    const lastClosing = new Map();
    for (const row of runRows) {
      if (row.kind === 'step_end' || (row.kind === 'error' && row.nodeId)) {
        lastClosing.set(row.nodeId, row);
        row.io = null;
      } else if (row.kind === 'step_io') {
        const closing = lastClosing.get(row.nodeId);
        if (closing) {
          closing.io = {
            seq: row.seq,
            inputBytes: row.payload?.input_bytes ?? 0,
            outputBytes: row.payload?.output_bytes ?? 0,
            truncated: row.payload?.truncated === true,
            model: row.payload?.model ?? null,
            servedModel: row.payload?.served_model ?? null,
            promptTokens: row.payload?.prompt_tokens ?? null,
            completionTokens: row.payload?.completion_tokens ?? null,
          };
        }
      }
    }
  }
  return rows.filter((row) => row.kind !== 'step_start' && row.kind !== 'step_io');
}

function buildItems(allRows) {
  const rows = foldSteps(allRows);
  const groups = new Map();
  for (const row of rows) {
    // One group per stretch of a run: before its turns, each turn, after them.
    const key = `${row.runId}#${row.segment}`;
    let group = groups.get(key);
    if (!group) {
      group = { key, runId: row.runId, segment: row.segment, turn: row.turn, rows: [], newestMs: row.atMs, first: row };
      groups.set(key, group);
    }
    group.rows.push(row);
    if (row.atMs > group.newestMs) group.newestMs = row.atMs;
    if (row.seq < group.first.seq) group.first = row;
  }

  // Runs newest-first, but the stretches of ONE run in the order they
  // happened: a run cut into turns must read top to bottom like its flow.
  const runNewest = new Map();
  for (const group of groups.values()) {
    runNewest.set(group.runId, Math.max(runNewest.get(group.runId) ?? 0, group.newestMs));
  }
  const ordered = [...groups.values()].sort((a, b) => (
    a.runId === b.runId
      ? a.segment - b.segment
      : runNewest.get(b.runId) - runNewest.get(a.runId) || (a.runId < b.runId ? -1 : 1)));
  const items = [];
  for (const group of ordered) {
    group.rows.sort((a, b) => a.seq - b.seq);
    items.push({ type: 'head', group });
    for (const row of group.rows) items.push({ type: 'row', row });
  }
  return items;
}

function rowDuration(row) {
  return row.durationMs === null ? '-' : fmtMs(row.durationMs, lang());
}

// -----------------------------------------------------------------------------
// The API key ↔ user binding - the finding this screen exists to surface
// -----------------------------------------------------------------------------

/** A bound key names its user; an unbound one is a service key and says so. */
function bindingTag(row) {
  if (row.actorKind !== 'api_key') return '';
  // A bus_consume flow reads as its service account on purpose: no user behind
  // the key is the design there, not the gap this screen looks for.
  if (!row.actorUserId && row.origin === 'bus') {
    return `<span class="tag bound">${escapeHtml(t('key_service_account'))}</span>`;
  }
  return row.actorUserId
    ? `<span class="tag bound">${escapeHtml(t('key_bound'))}</span>`
    : `<span class="tag unbound">${escapeHtml(t('key_unbound'))}</span>`;
}

function bindingText(row) {
  if (!row.actorUserId && row.origin === 'bus') return t('key_service_account_text');
  if (row.actorUserId) return t('key_bound_to', { user: row.actorUserId });
  return t('key_service_no_binding');
}

// -----------------------------------------------------------------------------
// Rendering
// -----------------------------------------------------------------------------

function originChips() {
  return ORIGINS.map((origin) => `
    <tf-chip class="ev-chip" clickable variant="outline" status="accent"
             data-origin="${escapeAttr(origin)}"
             label="${escapeAttr(t(`origin_${origin}`))}">
      <span slot="lead" class="dot ${originClass(origin)}"></span>
    </tf-chip>
  `).join('');
}

function rangeOptions() {
  return Object.keys(RANGES)
    .map((key) => `<option value="${escapeAttr(key)}">${escapeHtml(t(`range_${key}`))}</option>`)
    .join('');
}

// Wall-clock span of the loaded rows of one run: the number a person compares
// with how long the answer took, which no single step or turn shows.
function runTotal(runId) {
  let first = Infinity;
  let last = -Infinity;
  for (const r of state.rows) {
    if (r.runId !== runId) continue;
    first = Math.min(first, r.atMs);
    last = Math.max(last, r.atMs);
  }
  return fmtMs(Math.max(0, last - first), lang());
}

// How the run ended when the log says so (`request_finished`); otherwise the
// wall-clock span of what is loaded, which claims nothing about an end.
function runSpanText(runId) {
  const outcome = runOutcome(state.rows, runId);
  if (!outcome) return t('run_total', { time: runTotal(runId) });
  const status = finishStatusLabel(outcome.status);
  return outcome.durationMs === null
    ? status
    : t('run_outcome', { status, time: fmtMs(outcome.durationMs, lang()) });
}

function renderHead(item) {
  const g = item.group;
  const row = g.first;
  const named = g.rows.find((r) => r.sessionLabel)?.sessionLabel
    ?? g.rows.find((r) => r.flowName)?.flowName
    ?? t('group_run');
  const title = g.turn === null ? named : `${named} · ${t('group_turn', { turn: g.turn })}`;
  const sub = [
    t(`origin_${row.origin}`),
    actorLabel(row),
  ].filter(Boolean).map(escapeHtml).join(' · ');
  return `<div class="ev-turnhead" data-run="${escapeAttr(g.runId)}" title="${escapeAttr(t('focus_run'))}">${escapeHtml(title)}
    <span class="sub">${sub} ${bindingTag(row)} · ${escapeHtml(clock(g.first.atMs))} · ${escapeHtml(runSpanText(g.runId))}</span>
  </div>`;
}

function renderRow(item) {
  const row = item.row;
  const selected = state.selectedKey === row.key ? ' data-sel' : '';
  const hot = state.hotBandId && row.bandId === state.hotBandId ? ' hot' : '';
  const band = row.bandId ? ` data-band="${escapeAttr(row.bandId)}"` : '';
  return `<div class="ev-row${hot}" data-key="${escapeAttr(row.key)}"${band}${selected}>
    <span class="ix">${escapeHtml(String(row.seq).padStart(4, '0'))}</span>
    <span class="kind"><span class="dot ${originClass(row.origin)}"></span>${escapeHtml(t(`kind_${row.kind}`))}</span>
    <span class="who">${escapeHtml(rowName(row))}</span>
    <span class="what">${escapeHtml(rowDetail(row))}</span>
    <span class="ms">${escapeHtml(rowDuration(row))}</span>
  </div>`;
}

function renderItem(_index, item) {
  return item.type === 'head' ? renderHead(item) : renderRow(item);
}

function itemHeight(_index, item) {
  const narrow = narrowQuery ? narrowQuery.matches : false;
  if (item.type === 'head') return narrow ? HEAD_H_NARROW : HEAD_H;
  return narrow ? ROW_H_NARROW : ROW_H;
}

function kv(label, value, muted = false) {
  const cls = muted ? ' class="muted"' : '';
  return `<dt>${escapeHtml(label)}</dt><dd${cls}>${value}</dd>`;
}

// What an llm step ran on. The requested name is often an alias, so the model
// the backend reports serving is shown beside it when they differ.
function modelKv(row) {
  const io = row.io;
  if (!io || (!io.model && !io.servedModel)) return '';
  const parts = [];
  if (io.model) parts.push(kv(t('llm_model'), escapeHtml(io.model)));
  if (io.servedModel && io.servedModel !== io.model) {
    parts.push(kv(t('llm_served'), escapeHtml(io.servedModel)));
  }
  if (io.promptTokens !== null || io.completionTokens !== null) {
    parts.push(kv(t('llm_tokens'), escapeHtml(t('llm_tokens_value', {
      prompt: io.promptTokens ?? 0,
      completion: io.completionTokens ?? 0,
    }))));
  }
  return parts.join('\n      ');
}

function inspectorKeySection(row) {
  if (row.actorKind !== 'api_key') return '';
  const serviceAccount = !row.actorUserId && row.origin === 'bus';
  const binding = row.actorUserId
    ? `${escapeHtml(row.actorUserName ?? t('actor_unresolved', { kind: t('actor_kind_user') }))} <span class="tag bound">${escapeHtml(t('key_bound'))}</span>`
    : serviceAccount
      ? `<span class="tag bound">${escapeHtml(t('key_service_account'))}</span> ${escapeHtml(t('key_service_account_text'))}`
      : `<span class="tag unbound">${escapeHtml(t('key_unbound'))}</span> ${escapeHtml(t('key_service'))}`;
  return `<div class="ev-sec">
    <h4>${escapeHtml(t('key_section'))}</h4>
    <dl class="ev-kv">
      ${kv(t('key_name'), escapeHtml(actorLabel(row)))}
      ${kv(t('key_binding'), binding)}
    </dl>
    <div class="ev-sec-actions">
      <tf-button variant="ghost" size="sm" id="events-filter-actor">${escapeHtml(t('key_show_runs'))}</tf-button>
    </div>
  </div>`;
}

function inspectorLinks(row) {
  const links = [
    [t('link_run'), row.runId],
    [t('link_session'), row.sessionId],
    [t('link_node'), row.nodeId],
    [t('link_call'), row.callId],
    [t('link_org'), row.orgId],
  ].filter(([, v]) => v);
  if (!links.length) return '';
  const text = links.map(([label, value]) => `${label}  ${value}`).join('\n');
  return `<div class="ev-sec">
    <h4>${escapeHtml(t('links'))}</h4>
    <div class="ev-pre">${escapeHtml(text)}</div>
  </div>`;
}

/** The run's opening row, when the loaded pages hold it. */
function startRowOf(row) {
  return state.rows.find((r) => r.runId === row.runId && r.kind === 'request_started') ?? null;
}

function inspectorCorrelation(row) {
  if (!row.correlationId) return '';
  const start = startRowOf(row);
  const source = busSourceOf(start);
  // Only a run that came from the bus has a triggering record to point at.
  let coordinates = '';
  if (row.origin === 'bus') {
    coordinates = source
      ? `<dl class="ev-kv">
          ${source.instanceId ? kv(t('corr_instance'), `<span>${escapeHtml(busInstanceNames.get(source.instanceId) || source.instanceId)}</span>`) : ''}
          ${kv(t('corr_topic'), `<span class="ev-mono">${escapeHtml(source.topic)}</span>`)}
          ${kv(t('corr_partition_number'), `<span class="ev-mono">${escapeHtml(`${source.partition} / ${source.offset}`)}</span> <a class="ev-link" id="events-open-bus" href="${escapeAttr(busRecordHref(source, row.correlationId))}">${escapeHtml(t('corr_open_bus'))}</a>`)}
        </dl>`
      : `<div class="ev-corr-note muted">${escapeHtml(t(start ? 'corr_no_coordinates' : 'corr_coordinates_not_loaded'))}</div>`;
  }
  return `<div class="ev-sec" id="events-correlation-section">
    <h4>${escapeHtml(t('correlation_label'))}</h4>
    <div class="ev-corr-id">
      <span class="ev-mono ev-corr-chip" title="${escapeAttr(row.correlationId)}">${escapeHtml(row.correlationId)}</span>
      <tf-button variant="ghost" size="sm" icon="copy" id="events-copy-correlation">${escapeHtml(t('corr_copy'))}</tf-button>
    </div>
    ${coordinates}
    <div class="ev-sec-actions">
      <tf-button variant="secondary" size="sm" icon="filter" id="events-show-correlation">${escapeHtml(t('corr_show_all'))}</tf-button>
    </div>
  </div>`;
}

async function copyCorrelation(correlationId) {
  try {
    await navigator.clipboard.writeText(correlationId);
    toast(t('corr_copied'), 'success');
  } catch {
    toast(t('corr_copy_failed'), 'error');
  }
}

function chronometry(row) {
  const band = state.records.find((r) => r.id === row.bandId);
  if (!band || band.duration === null || band.ttft === null) return '';
  const waitPct = Math.min(90, (band.ttft / Math.max(1, band.duration)) * 100);
  return `<div class="ev-track-bar">
    <span class="ttft" style="width:${waitPct.toFixed(1)}%"></span>
    <span class="decode" style="width:${(100 - waitPct).toFixed(1)}%"></span>
  </div>`;
}

function renderInspector() {
  const insp = byId('events-inspector');
  const body = byId('events-body');
  if (!insp || !body) return;
  const row = state.rows.find((r) => r.key === state.selectedKey);
  if (!row) {
    insp.hidden = true;
    insp.innerHTML = '';
    body.classList.remove('with-inspector');
    return;
  }
  insp.hidden = false;
  body.classList.add('with-inspector');

  const band = state.records.find((r) => r.id === row.bandId) ?? null;
  const name = rowName(row);
  const heading = name ? `${t(`kind_${row.kind}`)} · ${name}` : t(`kind_${row.kind}`);
  const subParts = [
    t('seq_label', { seq: String(row.seq).padStart(4, '0') }),
    row.turn === null ? t('turn_unknown') : t('detail_turn', { turn: row.turn }),
    clock(row.atMs),
  ];

  const timing = [];
  if (band) {
    timing.push(kv(
      t('duration'),
      band.duration === null
        ? `<span class="muted">${escapeHtml(t('in_flight'))}</span>`
        : escapeHtml(fmtMs(band.duration, lang())),
    ));
    if (band.ttft !== null) {
      timing.push(kv(t('ttft'), escapeHtml(fmtMs(band.ttft, lang()))));
      if (band.duration !== null) {
        timing.push(kv(t('decoding'), escapeHtml(fmtMs(Math.max(0, band.duration - band.ttft), lang()))));
      }
    }
  } else if (row.durationMs !== null) {
    timing.push(kv(t('duration'), escapeHtml(fmtMs(row.durationMs, lang()))));
  }

  if (row.kind === 'request_finished') {
    timing.unshift(kv(t('status'), escapeHtml(finishStatusLabel(row.payload?.status))));
  }

  insp.innerHTML = `
    <div class="ev-insp-head">
      <div class="ev-insp-title">${escapeHtml(heading)}</div>
      <div class="ev-insp-sub">${escapeHtml(subParts.join(' · '))}</div>
    </div>
    <dl class="ev-kv">
      ${kv(t('origin'), `<span class="ev-origin"><span class="dot ${originClass(row.origin)}"></span>${escapeHtml(t(`origin_${row.origin}`))}</span>`)}
      ${kv(t('actor'), `${escapeHtml(actorLabel(row))} <span class="muted">(${escapeHtml(t(`actor_kind_${row.actorKind}`))})</span>`)}
      ${modelKv(row)}
      ${timing.join('\n      ')}
    </dl>
    ${inspectorKeySection(row)}
    ${inspectorCorrelation(row)}
    ${row.io ? '<div class="ev-sec" id="events-io"></div>' : `<div class="ev-sec">
      <h4>${escapeHtml(t('details'))}</h4>
      ${chronometry(row)}
      <div class="ev-pre">${escapeHtml(prettyPayload(row))}</div>
    </div>`}
    ${inspectorLinks(row)}
  `;

  if (row.io) loadStepIo(row);

  byId('events-filter-actor')?.addEventListener('click', () => {
    setActor(row.actorId ?? null);
  });
  byId('events-copy-correlation')?.addEventListener('click', () => copyCorrelation(row.correlationId));
  byId('events-show-correlation')?.addEventListener('click', () => setCorrelation(row.correlationId));
}

/**
 * Readable text for a stored side. Content is JSON text; printing it through
 * `JSON.stringify` would leave every passage as one line full of `\n` escapes,
 * so strings are written out as they are and only the structure is indented.
 */
function readable(text) {
  let value;
  try { value = JSON.parse(text); } catch { return text; }
  const lines = [];
  const walk = (node, indent) => {
    const pad = '  '.repeat(indent);
    if (Array.isArray(node)) {
      node.forEach((item, i) => {
        lines.push(`${pad}[${i}]`);
        walk(item, indent + 1);
      });
    } else if (node && typeof node === 'object') {
      for (const [key, item] of Object.entries(node)) {
        if (item && typeof item === 'object') {
          lines.push(`${pad}${key}:`);
          walk(item, indent + 1);
        } else if (typeof item === 'string' && item.includes('\n')) {
          lines.push(`${pad}${key}:`);
          item.split('\n').forEach((line) => lines.push(`${pad}  ${line}`));
        } else {
          lines.push(`${pad}${key}: ${item}`);
        }
      }
    } else if (typeof node === 'string') {
      node.split('\n').forEach((line) => lines.push(`${pad}${line}`));
    } else {
      lines.push(`${pad}${node}`);
    }
  };
  walk(value, 0);
  return lines.join('\n');
}

/** Fetches and shows what the selected step received and returned. */
async function loadStepIo(row) {
  const host = byId('events-io');
  if (!host) return;
  host.innerHTML = `<h4>${escapeHtml(t('io_input'))} / ${escapeHtml(t('io_output'))}</h4>
    <div class="muted">${escapeHtml(t('io_loading'))}</div>`;
  const key = row.key;
  try {
    const body = await ApiBinary.one('eventsStepIoRequest', { runId: row.runId, seq: row.io.seq });
    if (state.selectedKey !== key) return;
    const cut = body.truncated
      ? `<div class="ev-io-note">${escapeHtml(t('io_cut'))}</div>`
      : '';
    // The bytes the reply could not carry arrive as a number; the words are ours.
    const section = (label, bytes, text, omitted) => `
      <h4>${escapeHtml(label)} <span class="ev-io-size">${escapeHtml(fmtBytes(bytes))}</span></h4>
      <div class="ev-pre ev-io">${escapeHtml(text ? readable(text) : t('io_none'))}</div>
      ${omitted > 0 ? `<div class="ev-io-note">${escapeHtml(t('io_preview_cut', { size: fmtBytes(omitted) }))}</div>` : ''}`;
    byId('events-io').innerHTML = `${cut}
      ${section(t('io_input'), body.inputBytes, body.input, body.inputOmittedBytes ?? 0)}
      ${section(t('io_output'), body.outputBytes, body.output, body.outputOmittedBytes ?? 0)}`;
  } catch (err) {
    if (state.selectedKey !== key) return;
    const host2 = byId('events-io');
    if (host2) host2.innerHTML = `<div class="muted">${escapeHtml(t('io_failed', { error: err?.message ?? String(err) }))}</div>`;
  }
}

// One decimal in the viewer's own separator, like every other number here.
function fmtBytes(n) {
  if (typeof n !== 'number') return '';
  if (n < 1024) return `${n} B`;
  const one = new Intl.NumberFormat(lang(), { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  if (n < 1024 * 1024) return `${one.format(n / 1024)} KB`;
  return `${one.format(n / (1024 * 1024))} MB`;
}

function prettyPayload(row) {
  if (row.payload) return JSON.stringify(row.payload, null, 2);
  return row.payloadJson || t('payload_unreadable');
}

function renderEmpty() {
  const host = byId('events-ledger');
  if (!host) return;
  const message = state.loadError
    ? t('load_failed', { error: state.loadError })
    : state.origins.size === 0
      ? t('empty_no_origin')
      : t('empty');
  host.classList.remove('vlist-host');
  host.innerHTML = `<div class="ev-empty">${escapeHtml(message)}</div>`;
}

// -----------------------------------------------------------------------------
// Coupling: ledger row ↔ timeline band
// -----------------------------------------------------------------------------

function setHot(bandId) {
  const next = bandId ?? null;
  if (next === state.hotBandId) return;
  state.hotBandId = next;
  const host = byId('events-ledger');
  if (host) {
    host.querySelectorAll('.ev-row.hot').forEach((el) => el.classList.remove('hot'));
    if (next) {
      host.querySelectorAll(`.ev-row[data-band="${CSS.escape(next)}"]`)
        .forEach((el) => el.classList.add('hot'));
    }
  }
  timeline?.highlight(next);
}

/**
 * Brings the band's first ledger row into view. A rendered row scrolls itself;
 * one the virtualizer has not materialised is reached by index instead.
 */
function scrollBandIntoView(bandId) {
  if (!bandId) return;
  const host = byId('events-ledger');
  const rendered = host?.querySelector(`.ev-row[data-band="${CSS.escape(bandId)}"]`);
  if (rendered) {
    rendered.scrollIntoView({ block: 'nearest' });
    return;
  }
  const idx = state.items.findIndex((it) => it.type === 'row' && it.row.bandId === bandId);
  if (idx >= 0) list?.scrollToIndex(idx);
}

/** The stretch of the time axis one run occupies, on the timeline's clock. */
function runExtent(runId) {
  let t0 = Infinity;
  let t1 = -Infinity;
  for (const r of state.rows) {
    if (r.runId !== runId) continue;
    t0 = Math.min(t0, r.atMs);
    t1 = Math.max(t1, r.atMs);
  }
  if (!Number.isFinite(t0)) return null;
  const pad = Math.max(50, (t1 - t0) * 0.03);
  return { t0: t0 - state.epoch - pad, t1: t1 - state.epoch + pad };
}

/** Zooms the timeline onto one run: among days of events its bands are slivers. */
function focusRun(runId) {
  const extent = runExtent(runId);
  if (timeline && extent) timeline.range = extent;
}

/**
 * Focuses the run of a selected row when the current view does not show it
 * usefully: it lies outside, or takes less than a tenth of the axis.
 */
function focusRunIfLost(runId) {
  const extent = runExtent(runId);
  if (!timeline || !extent) return;
  const view = timeline.range;
  const inside = extent.t0 >= view.t0 && extent.t1 <= view.t1;
  const share = (extent.t1 - extent.t0) / Math.max(1, view.t1 - view.t0);
  if (!inside || share < 0.1) timeline.range = extent;
}

function select(key) {
  if (state.selectedKey === key) return;
  const host = byId('events-ledger');
  host?.querySelectorAll('.ev-row[data-sel]').forEach((el) => el.removeAttribute('data-sel'));
  state.selectedKey = key;
  if (key) {
    host?.querySelector(`.ev-row[data-key="${CSS.escape(key)}"]`)?.setAttribute('data-sel', '');
  }
  const row = state.rows.find((r) => r.key === key);
  if (timeline) timeline.selected = row?.bandId ?? null;
  if (row) focusRunIfLost(row.runId);
  renderInspector();
}

// -----------------------------------------------------------------------------
// Loading
// -----------------------------------------------------------------------------

function fromMs() {
  const window = RANGES[state.range];
  return window === null ? null : Date.now() - window;
}

function buildRequest(cursor) {
  return {
    // Some([]) is not None: with every chip off NOTHING matches, which is the
    // opposite of no constraint, and the server keeps the two apart.
    origins: [...state.origins],
    actorId: state.actorId,
    correlationId: state.correlationId,
    fromMs: fromMs(),
    search: state.search || null,
    cursor,
    limit: PAGE_SIZE,
  };
}

async function loadPage({ reset }) {
  if (state.loading && !reset) return;
  if (!reset && !state.hasMore) return;
  state.loading = true;
  const ticket = reset ? ++state.requestSeq : state.requestSeq;

  try {
    const body = await ApiBinary.one('eventsBrowseRequest', buildRequest(reset ? null : state.cursor));
    if (ticket !== state.requestSeq) return;
    const rawRows = body.rows ?? [];
    const rows = rawRows.map(normalizeRow);
    state.rows = reset ? rows : state.rows.concat(rows);
    state.cursor = body.nextCursor ?? null;
    state.hasMore = !!state.cursor && rawRows.length > 0;
    state.scopedToSelf = !!body.scopedToSelf;
    state.loadError = null;
    applyRows();
  } catch (err) {
    if (ticket !== state.requestSeq) return;
    state.loadError = err?.message ?? String(err);
    if (reset) {
      state.rows = [];
      state.records = [];
      state.items = [];
      state.cursor = null;
      state.hasMore = false;
      applyRows();
    }
    toast(t('load_failed', { error: state.loadError }), 'err');
  } finally {
    state.loading = false;
  }
}

/** Re-derives everything that follows from the loaded rows and patches the UI. */
function applyRows() {
  const plot = plotFrom(state.rows);
  state.records = plot.records;
  state.epoch = plot.epoch;
  state.items = buildItems(state.rows);

  if (timeline) {
    timeline.epoch = state.epoch;
    timeline.records = plot.shifted;
  }

  if (state.selectedKey && !state.rows.some((r) => r.key === state.selectedKey)) {
    state.selectedKey = null;
  }
  renderLedger();
  renderInspector();
  renderStatus();
  refreshActorOptions();
}

function renderLedger() {
  const host = byId('events-ledger');
  if (!host) return;
  if (!state.items.length) {
    if (list) { list.destroy(); list = null; }
    renderEmpty();
    return;
  }
  if (!list) {
    host.innerHTML = '';
    list = createVirtualList(host, {
      items: state.items,
      getItemHeight: itemHeight,
      renderItem,
      overscan: 8,
      onScroll: (_top, distanceFromBottom) => {
        if (distanceFromBottom < LOAD_MORE_PX) loadPage({ reset: false });
      },
    });
    return;
  }
  list.setItems(state.items);
}

function renderStatus() {
  const count = byId('events-count');
  // A full window is not the whole log: older events exist until the server
  // stops handing out a cursor, so the label says so instead of looking final.
  if (count) {
    count.setAttribute('label', state.hasMore
      ? t('loaded_count_more', { count: state.rows.length })
      : t('loaded_count', { count: state.rows.length }));
  }
  const scope = byId('events-scope');
  if (scope) {
    scope.hidden = !state.scopedToSelf;
    scope.setAttribute('label', t('scoped_to_self'));
  }
}

/**
 * The actor picker is built from the rows on screen. There is no catalogue
 * endpoint, so this is NOT every actor on the node and the label says so.
 */
function refreshActorOptions() {
  const picker = byId('events-actor');
  if (!picker) return;
  const seen = new Map();
  for (const row of state.rows) {
    if (!row.actorId || seen.has(row.actorId)) continue;
    seen.set(row.actorId, row);
  }
  const options = [...seen.values()]
    .sort((a, b) => actorLabel(a).localeCompare(actorLabel(b)))
    .map((row) => ({
      value: row.actorId,
      label: actorLabel(row),
      description: row.actorKind === 'api_key'
        ? bindingText(row)
        : t(`actor_kind_${row.actorKind}`),
    }));
  picker.options = options;
}

/** Paints the deep-link chip. Hidden when nothing narrows the page. */
function renderCorrelationChip() {
  const chip = byId('events-correlation');
  if (!chip) return;
  chip.hidden = !state.correlationId;
  if (state.correlationId) {
    chip.setAttribute('label', t('correlation_filter'));
  }
}

// Keeps the address in step with the filter (replace, not push) so a reload or a copied link shows what is on screen.
function syncCorrelationHash() {
  if (Router.current() !== 'events') return;
  Router.replaceParams(state.correlationId ? { correlation: state.correlationId } : null);
}

function setCorrelation(correlationId) {
  state.correlationId = normalizeCorrelation(correlationId);
  syncCorrelationHash();
  const input = byId('events-correlation-input');
  if (input && input.value !== (state.correlationId ?? '')) input.value = state.correlationId ?? '';
  renderCorrelationChip();
  loadPage({ reset: true });
}

function setActor(actorId) {
  state.actorId = actorId || null;
  const picker = byId('events-actor');
  if (picker && picker.value !== (actorId ?? '')) picker.value = actorId ?? '';
  loadPage({ reset: true });
}

// -----------------------------------------------------------------------------
// Screen
// -----------------------------------------------------------------------------

const EventsScreen = {
  get title() { return I18n.t('events.title'); },

  render(params = null) {
    // The filter is seeded BEFORE the markup so the chip renders narrowed on
    // the very first paint instead of flashing the unfiltered page.
    state.correlationId = params?.correlation || null;
    return `
      <div class="ev-shell">
        <div class="tf-toolbar ev-bar" id="events-bar">
          ${originChips()}
          <tf-combobox id="events-actor" clearable
            label="${escapeAttr(t('actor_picker_label'))}"
            placeholder="${escapeAttr(t('actor_placeholder'))}"></tf-combobox>
          <tf-chip variant="tag" tone="muted" size="xs"
            label="${escapeAttr(t('actor_scope_note'))}"></tf-chip>
          <tf-segmented id="events-range" value="all" size="sm">
            ${rangeOptions()}
          </tf-segmented>
          <tf-input id="events-correlation-input" class="ev-corr-input"
            label="${escapeAttr(t('correlation_label'))}"
            placeholder="${escapeAttr(t('correlation_placeholder'))}"
            value="${escapeAttr(state.correlationId ?? '')}"></tf-input>
          <tf-searchbox id="events-search" debounce="350"
            placeholder="${escapeAttr(t('search_placeholder'))}"></tf-searchbox>
          <tf-chip class="ev-chip" id="events-correlation" status="accent" removable
            label="" hidden></tf-chip>
          <tf-chip id="events-count" variant="tag" tone="muted" size="xs" label=""></tf-chip>
          <tf-chip class="ev-chip" id="events-scope" status="warn" dot label="" hidden></tf-chip>
        </div>

        <div class="ev-timeline">
          <tf-run-timeline class="ev-plot" id="events-timeline"></tf-run-timeline>
        </div>

        <div class="ev-body" id="events-body">
          <div class="ev-ledger" id="events-ledger">
            <div class="ev-empty">${escapeHtml(I18n.t('common.loading'))}</div>
          </div>
          <aside class="ev-inspector" id="events-inspector" hidden></aside>
        </div>
      </div>
    `;
  },

  async mount() {
    timeline = byId('events-timeline');
    renderCorrelationChip();
    loadBusInstanceNames();
    byId('events-correlation')?.addEventListener('remove', () => setCorrelation(null));
    const correlationInput = byId('events-correlation-input');
    // tf-input exposes its label as plain text, so the field is named on the native input.
    correlationInput?.querySelector('input')?.setAttribute('aria-label', t('correlation_label'));
    const applyCorrelation = () => {
      const next = normalizeCorrelation(correlationInput.value);
      if (next !== state.correlationId) setCorrelation(next);
    };
    correlationInput?.addEventListener('change', applyCorrelation);
    correlationInput?.addEventListener('keydown', (e) => { if (e.key === 'Enter') applyCorrelation(); });
    narrowQuery = window.matchMedia('(max-width: 720px)');
    onNarrowChange = () => list?.refresh();
    narrowQuery.addEventListener('change', onNarrowChange);

    byId('events-bar')?.addEventListener('click', (e) => {
      const chip = e.target.closest('tf-chip[data-origin]');
      if (!chip) return;
      const origin = chip.dataset.origin;
      if (state.origins.has(origin)) state.origins.delete(origin);
      else state.origins.add(origin);
      chip.setAttribute('status', state.origins.has(origin) ? 'accent' : 'neutral');
      loadPage({ reset: true });
    });

    byId('events-actor')?.addEventListener('change', (e) => {
      state.actorId = e.detail?.value ?? null;
      loadPage({ reset: true });
    });

    byId('events-range')?.addEventListener('change', (e) => {
      state.range = e.detail?.value ?? 'all';
      loadPage({ reset: true });
    });

    byId('events-search')?.addEventListener('search', (e) => {
      state.search = e.detail?.value ?? '';
      loadPage({ reset: true });
    });

    const ledger = byId('events-ledger');
    ledger?.addEventListener('pointerover', (e) => {
      const row = e.target.closest('.ev-row');
      setHot(row?.dataset.band ?? null);
    });
    ledger?.addEventListener('pointerleave', () => setHot(null));
    ledger?.addEventListener('click', (e) => {
      const row = e.target.closest('.ev-row');
      if (row) { select(row.dataset.key); return; }
      const head = e.target.closest('.ev-turnhead');
      if (head) focusRun(head.dataset.run);
    });

    timeline.addEventListener('record-hover', (e) => {
      const id = e.detail?.id ?? null;
      setHot(id);
      scrollBandIntoView(id);
    });
    timeline.addEventListener('record-select', (e) => {
      // A band id IS the key of the row that opened it. A step is listed in
      // the ledger by its CLOSING row (which carries its content), so a step
      // band selects that one.
      const id = e.detail?.id;
      if (!id) return;
      const closing = state.rows.find((r) => r.bandId === id
        && (r.kind === 'step_end' || (r.kind === 'error' && r.nodeId)));
      select(closing?.key ?? id);
    });

    await loadPage({ reset: true });
  },

  unmount() {
    if (narrowQuery && onNarrowChange) narrowQuery.removeEventListener('change', onNarrowChange);
    narrowQuery = null;
    onNarrowChange = null;
    if (list) { list.destroy(); list = null; }
    if (timeline) { timeline.destroy(); timeline = null; }
    state.rows = [];
    state.records = [];
    state.items = [];
    state.cursor = null;
    state.hasMore = false;
    state.loading = false;
    state.loadError = null;
    state.selectedKey = null;
    state.hotBandId = null;
    state.epoch = 0;
    state.scopedToSelf = false;
    state.origins = new Set(ORIGINS);
    state.actorId = null;
    state.correlationId = null;
    state.range = 'all';
    state.search = '';
  },
};

export default EventsScreen;
