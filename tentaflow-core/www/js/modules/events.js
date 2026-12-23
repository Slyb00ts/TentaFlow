// ============ File: events.js - Browse conversations, questions, calls and authorized attempts beside their shared timeline. ============

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml, escapeAttr, fmtMs, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { callSpan, callTree } from '/js/lib/event-lineage.js';
import { whileShown } from '/js/lib/session-rights.js';
import { init as loadManifest } from '/js/modules/catalog/manifest-store.js';
import { busInstances, connectData, runAttempts } from './governance/api.js';
import {
  assetName, assetVersion, bindPage, evidence, glyph, href, label as governed, lasted, modelName, modelVersion, named, operation as operationName, problem, ref, route, sourceName, technical,
} from './governance/widgets.js';
import '/js/components/tf-tree.js';
import {
  normalizeRow, plotFrom, actorLabel, blockTypeName, rowName, rowDetail, closing, closingLabel, failureMessage,
} from '/js/lib/run-events.js';
import {
  busRecordHref, busSourceOf, normalizeCorrelation,
} from '/js/lib/correlation.js';
import '/js/components/tf-run-timeline.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-menu.js';

const PAGE_SIZE = 40;

// A short window keeps one bar above the tree and folds the rest under the Filters button. In a small
// one, narrow as well, the details open in the place of the tree. events.css lays both out.
const SHORT_QUERY = '(max-height: 520px)';
const SMALL_QUERY = '(max-width: 559px) and (max-height: 520px)';

// Every FlowOrigin slug (flow_engine/dispatcher.rs). The list is closed on the
// server - an unknown slug is a bad request - so it is spelled out here rather
// than collected from the rows: a chip must be offerable before any row of that
// origin has been seen.
export const ORIGINS = [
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

const state = {
  // The sources picked by hand. None picked is all of them, not nothing.
  origins: new Set(),
  actorId: null,
  // One row of each account the server has shown this reader here, by account.
  accounts: new Map(),
  // Set only by the audit deep link (`#/events?correlation=<id>`). It is a
  // server-side filter like every other one, and it is shown as a clearable
  // chip so an operator can tell a narrowed page from a full one.
  correlationId: null,
  range: 'all',
  search: '',
  // The run a link named. The page is narrowed to its conversation, where the
  // question keeps its own place and number.
  focusRun: null,
  rows: [],
  records: [],
  roots: [],
  expanded: new Set(),
  entries: new Map(),
  bands: new Map(),
  active: null,
  // The active row was chosen by its own name in the tree, not by a link, the path or the axis.
  picked: false,
  api: null,
  controller: null,
  fromMs: null,
  epoch: 0,
  busNames: new Map(),
  cursor: null,
  hasMore: false,
  loading: false,
  loadError: null,
  scopedToSelf: false,
  selectedKey: null,
  hotBandId: null,
  showTimeline: false,
  // Where the inspector lies under the tree, only its heading stays.
  inspectorFolded: false,
  // In a small window it stays folded until it is asked for, whatever is chosen.
  detailsOpen: false,
  // The filters were opened by a window that got short, not by the reader.
  filtersKept: false,
  // The chosen row was in sight when the list was last scrolled.
  chosenInSight: true,
};

let timeline = null;
// The names of the path above the tree, as they were last written.
let pathHtml = '';
// What watches the room for the path and for the tree.
let sizes = null;
let shortWindow = null;
let smallWindow = null;

function t(key, vars) { return I18n.t(`events.${key}`, vars ?? null); }

function lang() { return I18n.getLanguage ? I18n.getLanguage() : 'pl'; }

/** Wall clock of one event. */
function clock(ms) {
  return new Date(ms).toLocaleTimeString(lang(), { hourCycle: 'h23' });
}

/** The date of one event, with its year only where that is another one. */
function date(ms, time = {}) {
  const at = new Date(ms);
  const year = at.getFullYear() === new Date().getFullYear() ? {} : { year: 'numeric' };
  return at.toLocaleString(lang(), { ...year, day: '2-digit', month: 'short', ...time });
}

/**
 * Both, for a branch that may be from any day. The seconds stay: runs of one
 * flow share its name, and this tells them apart.
 */
const day = (ms) => date(ms, { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23' });

function originClass(origin) { return ORIGIN_CLASS[origin] ?? 'o-system'; }

/** A word of the shared vocabulary where it opens a row or a heading. */
function sentence(text) {
  return text ? text[0].toLocaleUpperCase(lang()) + text.slice(1) : '';
}

// -----------------------------------------------------------------------------
// Event labels
// -----------------------------------------------------------------------------

function rowDuration(row) {
  return row.durationMs === null ? '' : fmtMs(row.durationMs, lang());
}

// -----------------------------------------------------------------------------
// The API key ↔ user binding - the finding this screen exists to surface
// -----------------------------------------------------------------------------

const userName = (row) => row.actorUserName ?? t('actor_unresolved', { kind: t('actor_kind_user') });

function bindingText(row) {
  if (!row.actorUserId && row.origin === 'bus') return t('key_service_account_text');
  if (row.actorUserId) return t('key_bound_to', { user: userName(row) });
  return t('key_service_no_binding');
}

// -----------------------------------------------------------------------------
// Rendering
// -----------------------------------------------------------------------------

function originChips() {
  const chip = (origin, lead) => `
    <tf-chip class="ev-chip" clickable variant="outline" status="neutral"
             data-origin="${escapeAttr(origin)}"
             label="${escapeAttr(t(`origin_${origin || 'all'}`))}">${lead}</tf-chip>`;
  return chip('', '') + ORIGINS
    .map((origin) => chip(origin, `<span slot="lead" class="dot ${originClass(origin)}"></span>`)).join('');
}

function paintOrigins() {
  for (const chip of byId('events-bar').querySelectorAll('[data-origin]')) {
    const { origin } = chip.dataset;
    const on = origin ? state.origins.has(origin) : !state.origins.size;
    chip.toggleAttribute('active', on);
    chip.setAttribute('aria-pressed', String(on));
  }
}

function rangeOptions() {
  return Object.keys(RANGES)
    .map((key) => `<option value="${escapeAttr(key)}">${escapeHtml(t(`range_${key}`))}</option>`)
    .join('');
}

function kv(label, value) {
  return `<dt>${escapeHtml(label)}</dt><dd>${value}</dd>`;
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
    ? `${escapeHtml(userName(row))} <span class="tag bound">${escapeHtml(t('key_bound'))}</span>`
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

/** Identifiers and the stored record: evidence for whoever looks for it, folded. */
function inspectorTechnical(entries, record = '') {
  return `<div class="ev-sec"><tf-disclosure label="${escapeAttr(I18n.t('governance.technical'))}">
    ${evidence(entries.map(([key, value]) => [sentence(t(key)), value]))}
    ${record ? `<div class="ev-pre">${escapeHtml(record)}</div>` : ''}</tf-disclosure></div>`;
}

const rowIds = (row) => [
  ['link_run', row.runId], ['link_session', row.sessionId], ['link_node', row.nodeId], ['link_call', row.callId],
  ['correlation_label', row.correlationId], ['link_org', row.orgId],
];

/** The AI tasks behind a branch. A branch with one call opens the task at that call. */
function inspectorTasks(attempts) {
  const tasks = Map.groupBy(attempts, (attempt) => attempt.taskId);
  if (!tasks.size) return '';
  return `<div class="ev-sec"><h4>${escapeHtml(t('tree_tasks'))}</h4><ul class="dg-linked">${[...tasks].map(([id, calls]) => {
    const single = calls.every((call) => call.operationId === calls[0].operationId);
    const working = calls.filter((call) => call.modelRole !== 'privacy');
    const models = [...new Set((working.length ? working : calls).map((call) => modelName(call.modelId)))];
    return `<li>${glyph('brain')}<div><a class="dg-link" href="${escapeAttr(href({ tab: 'jobs', id, attempt: single ? calls.at(-1).attemptId : '' }))}">${
      escapeHtml(operationName(calls[0].task.operation))}</a><div class="dg-secondary">${escapeHtml(models.join(' · '))}</div></div></li>`;
  }).join('')}</ul></div>`;
}

/** Each version of a data set these calls read, once. */
function inspectorInputs(attempts) {
  const inputs = new Map(attempts.flatMap((attempt) => attempt.inputs).map((input) => [input.assetId + input.versionId, input]));
  if (!inputs.size) return '';
  return `<div class="ev-sec"><h4>${escapeHtml(t('tree_inputs'))}</h4><ul class="dg-linked">${[...inputs.values()].map(({ assetId, versionId, asset }) =>
    `<li>${glyph('file-text')}<div>${asset
      ? `${ref('catalog', assetId, assetName(asset.name, asset.kind), versionId)}<div class="dg-secondary">${
        escapeHtml(`${governed('kind_', asset.kind)} · ${assetVersion(asset.versionNumber)}`)}</div>`
      : `<span class="dg-none">${escapeHtml(named('', 'catalog'))}</span>`}</div></li>`).join('')}</ul></div>`;
}

/** The run's opening row, when the loaded pages hold it. */
function startRowOf(row) {
  return state.rows.find((r) => r.runId === row.runId && r.kind === 'request_started') ?? null;
}

function inspectorCorrelation(row) {
  if (!row.correlationId) return '';
  const start = startRowOf(row);
  const source = busSourceOf(start);
  // The list of instances holds those this reader may open.
  const opens = source?.instanceId ? state.busNames.has(source.instanceId) : state.busNames.size > 0;
  // Only a run that came from the bus has a triggering record to point at.
  let coordinates = '';
  if (row.origin === 'bus') {
    coordinates = source
      ? `<dl class="ev-kv">
          ${source.instanceId ? kv(t('corr_instance'), escapeHtml(named(state.busNames.get(source.instanceId), 'instance'))) : ''}
          ${kv(t('corr_topic'), `<span class="ev-mono">${escapeHtml(source.topic)}</span>`)}
          ${kv(t('corr_partition_number'), `<span class="ev-mono">${escapeHtml(`${source.partition} / ${source.offset}`)}</span>${
            opens ? ` <a class="ev-link" id="events-open-bus" href="${escapeAttr(busRecordHref(source, row.correlationId))}">${escapeHtml(t('corr_open_bus'))}</a>` : ''}`)}
        </dl>`
      : `<div class="ev-corr-note">${escapeHtml(t(start ? 'corr_no_coordinates' : 'corr_coordinates_not_loaded'))}</div>`;
  }
  return `<div class="ev-sec" id="events-correlation-section">
    <h4>${escapeHtml(t('correlation_label'))}</h4>
    ${coordinates}
    <div class="ev-sec-actions">
      <tf-button variant="secondary" size="sm" icon="filter" id="events-show-correlation">${escapeHtml(t('corr_show_all'))}</tf-button>
    </div>
  </div>`;
}

function chronometry(row) {
  const band = state.records.find((r) => r.id === row.bandId);
  if (!band || band.duration === null || band.ttft === null) return '';
  const waitPct = Math.min(90, (band.ttft / Math.max(1, band.duration)) * 100);
  return `<div class="ev-track-bar" aria-hidden="true">
    <span class="ttft" style="width:${waitPct.toFixed(1)}%"></span>
    <span class="decode" style="width:${(100 - waitPct).toFixed(1)}%"></span>
  </div>`;
}

function inspectorHead(title, sub) {
  const close = escapeAttr(t('tree_close'));
  return `<div class="ev-insp-head"><div><div class="ev-insp-title">${escapeHtml(title)}</div>
    <div class="ev-insp-sub">${escapeHtml(sub)}</div></div>
    <tf-button variant="ghost" size="sm" data-fold></tf-button>
    <tf-button variant="ghost" size="sm" icon="x" data-close title="${close}" aria-label="${close}"></tf-button></div>`;
}

/** How a recorded call ended, in the words the steps around it use. */
const callStatus = (status) => (closing(status) ? sentence(t(`status_${closing(status)}`)) : governed('status_', status));

const originKv = (row) => kv(t('origin'), `<span class="ev-origin"><span class="dot ${originClass(row.origin)}"></span>${escapeHtml(t(`origin_${row.origin}`))}</span>`);
const actorKv = (row) => kv(t('actor'), `${escapeHtml(actorLabel(row))}${row.actorKind === 'user' ? ''
  : ` <span class="muted">(${escapeHtml(t(`actor_kind_${row.actorKind}`))})</span>`}`);

/** One recorded call of a model, or one attempt at it. */
function inspectProof(entry, proof) {
  const { taskId, operationId, attemptId, stepId, nodeId, modelId } = proof;
  const { startedAt, finishedAt } = entry.span;
  const own = lasted(proof.startedAt, proof.finishedAt);
  return `${inspectorHead(entry.label, entry.attempt ? operationName(proof.kind) : governed('role_', proof.modelRole))}
    <dl class="ev-kv">
      ${kv(t('llm_model'), escapeHtml(modelName(modelId)))}
      ${kv(t('tree_version'), escapeHtml(modelVersion(modelId, proof.modelVersion, proof.task.versions, true)))}
      ${kv(t('status'), escapeHtml(callStatus(proof.status)))}
      ${kv(t('tree_started'), escapeHtml(new Date(startedAt).toLocaleString(lang())))}
      ${finishedAt ? kv(t('duration'), escapeHtml(lasted(startedAt, finishedAt))) : ''}
      ${entry.checked && own ? kv(t('own_duration'), escapeHtml(own)) : ''}
    </dl>
    ${inspectorTasks([proof])}
    ${inspectorInputs([proof]) || `<div class="ev-sec"><h4>${escapeHtml(t('tree_inputs'))}</h4><div class="ev-note">${escapeHtml(t('tree_no_inputs'))}</div></div>`}
    <div class="ev-sec">${technical([
      ['model_id', modelId], ['model_version', proof.modelVersion], ['task_id', taskId], ['operation_id', operationId],
      ['attempt_id', attemptId], ['step_id', stepId], ['node_id', nodeId],
      ...proof.inputs.flatMap((input) => [['asset_id', input.assetId], ['version_id', input.versionId]]),
    ])}</div>`;
}

/** The runs a question was executed in: itself, or each of its executions when it was asked for again. */
const runsOf = (question) => question.executions ?? [question];

const attemptsOf = (question) => runsOf(question).flatMap((run) => run.attempts);

/** A question or one execution of it: who asked, what answered and the tasks it was recorded under. */
function inspectQuestion(entry) {
  const { group, row } = entry;
  const above = state.entries.get(entry.parent)?.label ?? '';
  const models = questionModels(group, above);
  const attempts = attemptsOf(group);
  const [, status] = groupStatus(group);
  return `${inspectorHead(entry.label, above)}
    <dl class="ev-kv">
      ${actorKv(row)}
      ${originKv(row)}
      ${models.length ? kv(t('llm_model'), escapeHtml(models.join(' · '))) : ''}
      ${kv(t('status'), escapeHtml(sentence(status)))}
      ${kv(t('tree_started'), escapeHtml(new Date(group.firstMs).toLocaleString(lang())))}
      ${worked(group) ? kv(t('duration'), escapeHtml(worked(group))) : ''}
    </dl>
    ${inspectorTasks(attempts)}
    ${inspectorInputs(attempts)}
    ${inspectorKeySection(row)}
    ${inspectorCorrelation(row)}
    ${inspectorTechnical(rowIds({ ...row, nodeId: null, callId: null }))}`;
}

const attemptsUnder = (item) => [...(item.attempt ? [item.attempt] : []), ...item.children.flatMap(attemptsUnder)];

function inspectEvent(entry) {
  const { row } = entry;
  const band = state.records.find((r) => r.id === row.bandId) ?? null;
  const kind = sentence(t(`kind_${row.kind}`));
  const timing = [];
  if (band) {
    timing.push(kv(t('duration'), escapeHtml(band.duration === null ? t('in_flight') : fmtMs(band.duration, lang()))));
    if (band.ttft !== null) {
      timing.push(kv(t('ttft'), escapeHtml(fmtMs(band.ttft, lang()))));
      if (band.duration !== null) {
        timing.push(kv(t('decoding'), escapeHtml(fmtMs(Math.max(0, band.duration - band.ttft), lang()))));
      }
    }
  } else if (row.durationMs !== null) {
    timing.push(kv(t('duration'), escapeHtml(fmtMs(row.durationMs, lang()))));
  }
  const ended = row.kind === 'error' ? 'failed' : row.payload?.ok === false ? 'failed' : row.payload?.ok ? 'completed' : row.payload?.status;
  const attempts = attemptsUnder(entry);
  const heading = [entry.label === kind ? '' : kind, row.turn === null ? '' : t('detail_turn', { turn: row.turn }), clock(row.atMs)];
  return `${inspectorHead(entry.label, sentence(heading.filter(Boolean).join(' · ')))}
    <dl class="ev-kv">
      ${ended ? kv(t('status'), escapeHtml(sentence(closingLabel(ended)))) : ''}
      ${row.kind === 'error' ? kv(t('message'), escapeHtml(failureMessage(row))) : ''}
      ${modelKv(row)}
      ${timing.join('\n      ')}
      ${actorKv(row)}
      ${originKv(row)}
    </dl>
    ${row.kind === 'tool_result' || row.kind === 'assistant_message' ? '' : chronometry(row)}
    ${inspectorTasks(attempts)}
    ${inspectorInputs(attempts)}
    ${row.io ? '<div class="ev-sec" id="events-io"></div>' : ''}
    ${inspectorKeySection(row)}
    ${inspectorCorrelation(row)}
    ${inspectorTechnical([...rowIds(row), ['link_seq', String(row.seq)]], prettyPayload(row))}`;
}

function renderInspector() {
  const insp = byId('events-inspector');
  const body = byId('events-body');
  if (!insp || !body) return;
  const entry = state.entries.get(state.active);
  const proof = entry?.attempt ?? entry?.operation;
  const shown = !!proof || (!!entry?.row && !entry.conversation);
  insp.hidden = !shown;
  body.classList.toggle('with-inspector', shown);
  if (!shown) state.detailsOpen = false;
  insp.innerHTML = !shown ? '' : proof ? inspectProof(entry, proof) : entry.group ? inspectQuestion(entry) : inspectEvent(entry);
  paintFold();
  if (!shown || proof) return;
  const { row } = entry;
  if (row.io) loadStepIo(row);
  byId('events-filter-actor')?.addEventListener('click', () => showAccount(row));
  byId('events-show-correlation')?.addEventListener('click', () => {
    allOrigins();
    setCorrelation(row.correlationId);
  });
}

function paintFold() {
  const small = smallWindow.matches;
  const folded = small ? !state.detailsOpen : state.inspectorFolded;
  byId('events-body').classList.toggle('is-folded', folded);
  const button = byId('events-inspector').querySelector('[data-fold]');
  if (!button) return;
  const name = t(folded ? 'tree_unfold' : 'tree_fold');
  button.setAttribute('icon', folded ? 'chevron-up' : 'chevron-down');
  button.setAttribute('aria-expanded', String(!folded));
  button.setAttribute('aria-label', name);
  button.setAttribute('title', name);
  // There it is the only way to the details and back, so it says so.
  button.setAttribute('label', small ? name : '');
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
  if (row.io.metadataOnly) {
    host.innerHTML = `<h4>${escapeHtml(t('tree_io'))}</h4>
      <div class="ev-io-size">${escapeHtml(t('io_size', { input: fmtBytes(row.io.inputBytes), output: fmtBytes(row.io.outputBytes) }))}</div>
      <div class="ev-note">${escapeHtml(t('tree_metadata'))}</div>`;
    return;
  }
  host.innerHTML = `<h4>${escapeHtml(t('io_input'))} / ${escapeHtml(t('io_output'))}</h4>
    <div class="muted">${escapeHtml(t('io_loading'))}</div>`;
  const key = row.key;
  try {
    const body = await ApiBinary.one('eventsStepIoRequest', { runId: row.runId, seq: row.io.seq });
    if (state.selectedKey !== key || !host.isConnected) return;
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
    if (state.selectedKey !== key || !host.isConnected) return;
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

// What a closing word means to the reader; the tree marks it with a dot of that tone.
const TONES = {
  completed: 'ok', failed: 'bad', rejected: 'bad', running: 'busy', prepared: 'busy', unfinished: 'warn', unknown: 'warn',
};

/**
 * What a row says beside its name. `starts` is what a branch still has to say of
 * its start where the column of starts has no room: it leads the details there.
 * `version` stands beside a model named in the details and never at its expense.
 */
function eventMeta(type, row, { detail = '', version = '', state: ended = '', status = '', time = '', duration = '', starts = '' }) {
  const block = document.createElement('span');
  block.className = `ev-tree-meta ev-tree-${type}`;
  if (row?.bandId) block.dataset.band = row.bandId;
  for (const [part, text] of Object.entries({ detail, status: sentence(status), time, duration })) {
    const field = document.createElement('span');
    field.className = `ev-tree-${part}`;
    field.textContent = field.title = text;
    block.appendChild(field);
  }
  if (version) {
    const beside = document.createElement('span');
    beside.className = 'ev-tree-version';
    beside.textContent = version;
    block.firstChild.title = `${detail} · ${version}`;
    block.firstChild.append(' ', beside);
  }
  if (status) block.children[1].dataset.tone = TONES[ended] ?? 'off';
  if (starts) {
    const start = document.createElement('span');
    start.className = 'ev-tree-when';
    start.textContent = `${starts} · `;
    block.firstChild.prepend(start);
  }
  return block;
}

const ACTIVITIES = new Set(['turn_start', 'step_start', 'tool_call']);

/** A block, a turn or a tool: one line for its start and its end. */
function activityNode({ row, start, children }) {
  const p = start.payload ?? {};
  const turn = start.kind === 'turn_start';
  const failed = row.kind === 'error' || row.payload?.ok === false || closing(row.payload?.status) === 'failed';
  const ended = failed ? 'failed' : row === start ? 'unfinished' : closing(row.payload?.status) ?? 'completed';
  const calls = children.filter((child) => ACTIVITIES.has(child.start?.kind)).length;
  const what = row.io?.servedModel || row.io?.model;
  return {
    label: turn ? t('tree_turn', { n: p.turn }) : rowName({ ...start, parentName: null }),
    metadata: eventMeta('call', row, {
      detail: [
        what && modelName(what),
        row.kind === 'error' && failureMessage(row),
        start.kind === 'tool_call' ? sentence(t('kind_tool_call')) : start.nodeLabel && !what && blockTypeName(p.step),
        calls && t('tree_calls', { count: calls }),
      ].filter(Boolean).join(' · '),
      state: ended, status: ended === 'unfinished' ? t('tree_unfinished') : t(`status_${ended}`),
      time: clock(start.atMs), duration: rowDuration(row),
    }),
  };
}

/** A single moment of the run, or a closing row whose opening is unknown. */
function momentNode({ row }) {
  const ended = row.kind === 'error' ? 'failed' : row.kind === 'request_finished' ? closing(row.payload?.status) : null;
  return {
    label: sentence(row.kind === 'step_io' ? t('tree_io') : t(`kind_${row.kind}`)),
    metadata: eventMeta('log', row, {
      detail: rowDetail(row),
      state: ended, status: ended ? t(`status_${ended}`) : '', time: clock(row.atMs), duration: row.kind === 'request_started' ? '' : rowDuration(row),
    }),
  };
}

/** A recorded call of a model as its last attempt left it, or one of the attempts. */
function proofNode(item) {
  const { attempt, operation, index } = item;
  const last = attempt ?? lastAttempt(item) ?? operation;
  const { startedAt, finishedAt } = callSpan(item);
  return {
    label: operation ? operationName(operation.kind) : t('tree_attempt', { n: index }),
    metadata: eventMeta(operation ? 'operation' : 'attempt', null, {
      // The first attempts of a check and of the call it guards stand next to each
      // other under one name; the model is what tells them apart.
      detail: [modelName(last.modelId), hasChecks(item) && t('tree_checked')].filter(Boolean).join(' · '),
      version: attempt && modelVersion(last.modelId, last.modelVersion, last.task.versions),
      state: last.status, status: callStatus(last.status),
      time: clock(Date.parse(startedAt)), duration: lasted(startedAt, finishedAt),
    }),
  };
}

const lastAttempt = ({ children }) => children.findLast((child) => child.attempt)?.attempt;

/** A call whose time holds more than the model's own: the checks made for it. */
const hasChecks = ({ operation, children }) => operation?.modelRole !== 'privacy'
  && children.some((child) => child.operation?.modelRole === 'privacy');

function treeNode(item, parent = null, depth = 0) {
  const { row, start, attempt, operation } = item;
  const node = { id: item.id, children: [], ...(item.unassigned ? {
    label: t('tree_unassigned'),
    metadata: eventMeta('warning', null, { detail: t('tree_no_relation'), state: 'unknown', status: t('tree_check') }),
  } : row ? (ACTIVITIES.has(start.kind) ? activityNode(item) : momentNode(item)) : proofNode(item)) };
  state.entries.set(item.id, {
    ...item, parent, label: node.label,
    ...((attempt || operation) && { span: callSpan(item), checked: hasChecks(item) }),
    ...(operation && { operation: lastAttempt(item) ?? operation }),
  });
  if (row?.bandId && (!state.bands.has(row.bandId) || row.kind === 'step_end')) state.bands.set(row.bandId, node.id);
  for (const child of item.children) {
    // tf-tree bounds its nesting. Keep a direct route to every deeper call.
    if (depth >= 25) {
      const flat = [child];
      for (let at = 0; at < flat.length; at += 1) {
        const part = flat[at];
        flat.push(...part.children);
        const shallow = treeNode({ ...part, children: [] }, item.id, 0);
        shallow.label = `↳ ${shallow.label}`;
        node.children.push(shallow);
      }
    } else node.children.push(treeNode(child, item.id, depth + 1));
  }
  return node;
}

/** How the questions of a branch ended: the state and the words for it. */
function groupStatus({ questions, failures, cancelled, finished }) {
  if (failures) return ['failed', questions > 1 ? t('tree_errors', { n: failures, total: questions }) : t('status_failed')];
  if (cancelled) return ['cancelled', cancelled < questions ? t('tree_cancelled', { n: cancelled, total: questions }) : t('status_cancelled')];
  return finished === questions ? ['completed', t('status_completed')] : ['unfinished', t('tree_unfinished')];
}

/** A name to read, or nothing where the source holds only an identifier. */
const spoken = (name) => name && named(name, 'model') === name ? name : '';

const askedModel = (row) => spoken(row.payload?.model?.split('/').at(-1));

/**
 * What a conversation goes by; the id of its session is never a part of it. A
 * chat has no name to give and most share one flow, so it goes by its start. A
 * filter can hide its first questions, and with them when it started.
 */
function conversationName({ anchor: row, firstMs, questions, total }) {
  if (row.origin === 'chat') return t(questions < total ? 'tree_chat_part' : 'tree_chat', { time: clock(firstMs) });
  return spoken(row.sessionLabel) || spoken(row.flowName) || askedModel(row) || t('group_run');
}

/** The models that worked on a question; before its calls are read, the one it asked for. */
function questionModels(group, conversation) {
  const { anchor } = group;
  const working = new Set(attemptsOf(group).filter((attempt) => attempt.modelRole !== 'privacy').map((attempt) => modelName(attempt.modelId)));
  if (working.size) return [...working];
  const asked = askedModel(anchor);
  return asked && asked !== conversation ? [asked] : [];
}

/** From the first event of a branch to its last. */
const spanned = ({ firstMs, lastMs }) => lasted(new Date(firstMs).toISOString(), new Date(lastMs).toISOString());

/** How long a question took. Between two executions of it nothing worked on it, so together they have no such time. */
const worked = (group) => (group.finished && !group.executions ? spanned(group) : '');

function conversationNode(group) {
  const { anchor: row, questions, total } = group;
  const chat = row.origin === 'chat';
  const icon = document.createElement('span');
  icon.className = `ev-source ${originClass(row.origin)}`;
  icon.textContent = icon.title = t(`origin_${row.origin}`);
  const [ended, status] = groupStatus(group);
  const count = questions < total ? t(chat ? 'tree_questions_of' : 'tree_runs_of', { n: questions, total })
    : t(chat ? 'tree_questions' : 'tree_runs', { count: questions });
  const label = conversationName(group);
  const flow = chat && spoken(row.flowName);
  const time = day(group.firstMs);
  state.entries.set(group.id, { id: group.id, group, conversation: true, row, label });
  const children = (group.questionsPage ?? []).map((question) => questionNode(question, group));
  if (group.cursor && !group.busy && !group.error) children.push(moreNode(`more/${group.id}`, t('tree_more'), group));
  return {
    label, icon, children,
    metadata: eventMeta('root', row, {
      detail: [...group.sources, count, actorLabel(row), flow && t('tree_flow', { name: flow })].filter(Boolean).join(' · '),
      state: ended, status, time, starts: chat ? date(group.firstMs) : time,
      duration: group.finished ? spanned(group) : '',
    }),
  };
}

function questionNode(group, conversation) {
  return runNode(group, t(group.anchor.origin === 'chat' ? 'tree_question' : 'tree_run', { n: group.position }), conversation, conversation);
}

/** A question with its steps, or with its executions, which then hold the steps. */
function runNode(group, label, above, conversation) {
  const { anchor: row, executions } = group;
  state.entries.set(group.id, { id: group.id, group, row, label, parent: above.id });
  const runs = runsOf(group);
  // The names its calls bring say less than the messages of a topic already told.
  const read = runs.some((run) => run.messages) ? [] : attemptsOf(group).flatMap((attempt) => attempt.inputs).filter((input) => input.asset)
    .map(({ asset }) => assetName(asset.name, asset.kind));
  const [ended, status] = groupStatus(group);
  const children = executions
    ? executions.map((run) => runNode(run, run.repeat ? t('tree_repeat', { n: run.repeat }) : t('tree_first'), group, conversation))
    : callTree(group.rows ?? [], group.attempts).map((child) => treeNode(child, group.id));
  if (group.incomplete) children.push(moreNode(`more-events/${row.runId}`, t('tree_more_events'), group));
  const sameDay = new Date(group.firstMs).toDateString() === new Date(conversation.firstMs).toDateString();
  const time = sameDay ? clock(group.firstMs) : day(group.firstMs);
  return progressive(group, {
    label, children,
    metadata: eventMeta('question', row, {
      detail: [
        ...questionModels(group, state.entries.get(conversation.id).label), ...new Set(read.length ? read : runs.flatMap((run) => run.sources)),
        executions && t('tree_executions', { count: executions.length }), t('tree_calls', { count: group.steps }),
      ].filter(Boolean).join(' · '),
      state: ended, status, time, starts: time,
      duration: worked(group),
    }),
  });
}

function moreNode(id, label, group, disabled = false) {
  state.entries.set(id, { more: group, parent: group.id });
  return { id, label, disabled };
}

/** A branch that is read when it is opened, with the state of that reading. */
function progressive(group, node) {
  if (group.busy) node.children.push(moreNode(`progress/${group.id}`, I18n.t('common.loading'), group, true));
  else if (group.error) node.children.push(moreNode(`progress/${group.id}`, t('tree_retry'), group));
  return { id: group.id, hasChildren: true, ...node };
}

function paintTree() {
  const tree = byId('events-tree');
  if (!tree) return;
  state.entries.clear();
  state.bands.clear();
  const nodes = state.roots.map((root) => progressive(root, conversationNode(root)));
  tree.nodes = nodes;
  tree.expandedIds = state.expanded;
  tree.selectedId = state.active;
  const chosen = state.origins.size || state.actorId;
  const filtered = chosen || state.correlationId;
  // What a link names may be there and only be hidden by what was chosen here.
  const narrowed = chosen || state.search || state.fromMs != null;
  const empty = byId('events-empty');
  empty.hidden = !!nodes.length;
  // The first sentence says what is the case, the rest what can be done about it.
  const [fact, ...advice] = (state.loading ? I18n.t('common.loading') : state.loadError
    ? t('load_failed', { error: state.loadError })
    : t(narrowed ? 'empty' : state.focusRun ? 'run_missing' : state.correlationId ? 'corr_missing' : 'empty_all')).split(/(?<=\.) /);
  empty.setAttribute('icon', state.loading ? '' : state.loadError ? 'alert' : 'clock');
  empty.setAttribute('title', fact.replace(/\.$/, ''));
  empty.setAttribute('message', advice.join(' '));
  byId('events-all').hidden = state.loading || !!nodes.length || !(narrowed || state.focusRun || state.correlationId);
  const more = byId('events-more');
  more.hidden = !state.hasMore;
  more.toggleAttribute('disabled', state.loading);
  const filters = byId('events-filters');
  // The button answers for everything it hides, and in a short window that is the whole header.
  const hides = filtered || (shortWindow.matches && (narrowed || state.focusRun));
  filters.setAttribute('variant', hides || !byId('events-bar').hidden ? 'secondary' : 'ghost');
  filters.setAttribute('label', t(hides ? 'tree_filtered' : 'tree_filters'));
  byId('events-count')?.setAttribute('label', t('tree_groups', { count: nodes.length, n: `${nodes.length}${state.hasMore ? '+' : ''}` }));
  const scope = byId('events-scope');
  if (scope) {
    scope.hidden = !state.scopedToSelf;
    scope.setAttribute('label', t('scoped_to_self'));
  }
  renderPath();
}

function showFilters(open) {
  const filters = byId('events-filters');
  byId('events-bar').hidden = !open;
  filters.setAttribute('aria-expanded', String(open));
  filters.closest('.ev-shell').classList.toggle('is-filtering', open);
  paintTree();
}

/** The window was turned: another part of the page is in sight than before. */
function windowTurned() {
  const short = shortWindow.matches;
  const open = !byId('events-bar').hidden;
  // A keyboard on the screen makes a window short too: the field being typed in stays, and what
  // was opened for its sake closes when the keyboard is gone.
  if (!open) state.filtersKept = short && byId('events-search').contains(document.activeElement);
  showFilters(short ? open || state.filtersKept : open && !state.filtersKept);
  state.detailsOpen = false;
  paintFold();
  const details = byId('events-inspector');
  if (smallWindow.matches && details.contains(document.activeElement)) details.querySelector('[data-fold] button').focus();
  if (state.active) seeNode(state.active);
}

// The end of the path names the chosen row, so it is shown at every width. Before it stand the
// names above it that fit whole, nearest first; the rest wait in the menu of the first button.
function fitPath() {
  const path = byId('events-path');
  if (!path) return;
  const more = byId('events-path-more');
  const parts = [...path.querySelectorAll('li')];
  more.hidden = !parts.length;
  if (!parts.length) return;
  // Everything is laid out at its full width for one measurement, before anything is painted.
  path.classList.add('is-measured');
  for (const part of parts) part.hidden = false;
  const { left: start, width: room } = path.getBoundingClientRect();
  const { right: end } = parts.at(-1).getBoundingClientRect();
  const from = (el) => end - el.getBoundingClientRect().left;
  const button = end - from(parts[0]) - start;
  let first = 0;
  // The first name of a whole path has neither the button nor a divider before it.
  if (from(parts[0].firstElementChild) > room) {
    first = parts.findIndex((part) => button + from(part) <= room);
    if (first < 0) first = parts.length - 1;
  }
  parts.forEach((part, i) => { part.hidden = i < first; });
  more.hidden = !first;
  path.classList.remove('is-measured');
  const focused = document.activeElement;
  if (path.contains(focused) && focused.closest('[hidden]')) focusPathEnd();
}

function focusPathEnd() {
  byId('events-path').querySelector('[aria-current]')?.focus({ preventScroll: true });
}

function openPathMenu() {
  const menu = byId('events-path-menu');
  if (!menu.hasAttribute('open')) {
    menu.innerHTML = [...byId('events-path').querySelectorAll('li[hidden] > [data-to]')].map(({ dataset, title }) =>
      `<tf-menu-item action="${escapeAttr(dataset.to)}" label="${escapeAttr(title)}"></tf-menu-item>`).join('');
  }
  menu.toggle();
}

/** With nothing chosen the bar says what to do next: open a branch, then choose a row in it. */
function pathHint() {
  if (!state.roots.length) return '';
  if (state.roots.some((root) => root.questionsPage && state.expanded.has(root.id))) return t('tree_hint_open');
  return t(state.roots.some(({ anchor }) => anchor.origin === 'chat') ? 'tree_hint' : 'tree_hint_runs');
}

function renderPath() {
  const parts = [];
  let active = state.entries.get(state.active);
  while (active) {
    parts.unshift(active);
    active = state.entries.get(active.parent);
  }
  const html = parts.length ? `<ol>${parts.map((part) =>
    `<li><tf-button variant="ghost" size="sm" data-to="${escapeAttr(part.id)}" title="${escapeAttr(part.label)}">${escapeHtml(part.label)}</tf-button></li>`
  ).join('')}</ol>` : escapeHtml(pathHint());
  if (html !== pathHtml) {
    pathHtml = html;
    const focused = byId('events-path').contains(document.activeElement);
    byId('events-path-menu').close();
    const names = byId('events-path-names');
    names.innerHTML = html;
    names.querySelector('li:last-child button')?.setAttribute('aria-current', 'true');
    fitPath();
    // The button that was pressed is gone; the name it chose stands at the end now.
    if (focused) focusPathEnd();
  }
  const tree = byId('events-tree');
  tree?.querySelectorAll('[data-ancestor]').forEach((el) => el.removeAttribute('data-ancestor'));
  for (const part of parts.slice(0, -1)) tree?.querySelector(`[data-node-id="${CSS.escape(part.id)}"]`)?.setAttribute('data-ancestor', '');
}

const rowOf = (id) => byId('events-tree')?.querySelector(`[data-node-id="${CSS.escape(id)}"] > .tf-tree__row`);

function seeNode(id, block = 'nearest') {
  const row = rowOf(id);
  if (!row) return;
  // A row that does not fit whole under the heading of the list, 34px high, shows its beginning.
  const fits = row.offsetHeight <= byId('events-ledger').clientHeight - 34;
  row.scrollIntoView({ block: fits ? block : 'start' });
  state.chosenInSight = true;
}

function setHot(bandId) {
  if (state.hotBandId === bandId) return;
  state.hotBandId = bandId;
  const tree = byId('events-tree');
  tree?.querySelectorAll('.hot').forEach((el) => el.classList.remove('hot'));
  if (bandId) tree?.querySelectorAll(`[data-band="${CSS.escape(bandId)}"]`)
    .forEach((el) => el.closest('.tf-tree__row')?.classList.add('hot'));
  timeline?.highlight(bandId);
}

function showSelection(id) {
  const entry = state.entries.get(id);
  if (!entry) return;
  let parent = entry.parent;
  while (parent) {
    state.expanded.add(parent);
    parent = state.entries.get(parent)?.parent;
  }
  state.active = id;
  state.picked = false;
  state.selectedKey = entry.row?.key ?? null;
  const tree = byId('events-tree');
  tree.expandedIds = state.expanded;
  tree.selectedId = id;
  if (timeline) timeline.selected = entry.row?.bandId ?? null;
  if (entry.row && !entry.conversation) focusRunIfLost(entry.row.runId);
  renderPath();
  renderInspector();
}

/**
 * Opens a branch on down to where it forks. A question answered in one turn
 * reaches its call through five branches with nothing to choose between.
 */
function expandPassage(id) {
  const below = Map.groupBy(state.entries.keys(), (key) => state.entries.get(key).parent);
  for (let next = id; next;) {
    state.expanded.add(next);
    const ways = (below.get(next) ?? []).filter((key) => below.has(key));
    next = ways.length === 1 ? ways[0] : null;
  }
}

function toggleBranch(id, open) {
  const entry = state.entries.get(id);
  if (!entry) return;
  if (open) expandPassage(id);
  else {
    state.expanded.delete(id);
    let ancestor = state.entries.get(state.active)?.parent;
    while (ancestor) {
      if (ancestor === id) { showSelection(id); break; }
      ancestor = state.entries.get(ancestor)?.parent;
    }
  }
  byId('events-tree').expandedIds = state.expanded;
  renderPath();
  if (open && entry.group && !entry.group.busy && !entry.group.rows && !entry.group.questionsPage && !entry.group.executions) openGroup(entry.group);
  plotVisible();
}

async function openGroup(group) {
  await loadBranch(group);
  // The only question of a conversation is what its reader came for.
  const only = group.questionsPage?.length === 1 && !group.cursor && group.questionsPage[0];
  if (group.error || !state.expanded.has(group.id)) return;
  toggleBranch(only ? only.id : group.id, true);
}

function plotVisible() {
  const rows = [];
  for (const group of state.roots) {
    if (!state.expanded.has(group.id)) continue;
    for (const question of group.questionsPage ?? []) {
      if (!state.expanded.has(question.id)) continue;
      for (const run of runsOf(question)) if (state.expanded.has(run.id)) rows.push(...(run.rows ?? []));
    }
  }
  const host = byId('events-plot');
  if (host) host.hidden = !state.showTimeline || !rows.length;
  const axis = byId('events-axis');
  axis?.toggleAttribute('disabled', !rows.length);
  axis?.setAttribute('title', t(!rows.length ? 'tree_axis_hint' : state.showTimeline ? 'tree_axis_hide' : 'tree_axis_show'));
  axis?.setAttribute('variant', state.showTimeline ? 'secondary' : 'ghost');
  axis?.setAttribute('aria-pressed', String(state.showTimeline));
  if (!timeline) return;
  const plot = plotFrom(rows);
  state.records = plot.records;
  state.epoch = plot.epoch;
  timeline.epoch = state.epoch;
  timeline.records = plot.shifted;
}

function toGroup(data, kind = 'q') {
  const anchor = normalizeRow(data.anchor);
  return { ...data, anchor, firstMs: Number(data.firstMs), lastMs: Number(data.lastMs),
    id: `${kind}/${anchor.runId}`, root: kind === 'g', attempts: [], sources: [], error: false, busy: false,
    executions: data.executions?.length ? data.executions.map(toExecution) : null };
}

/** One execution counts like a question of its own, so it is read and shown the same way. */
const toExecution = ({ failed, ...data }) => toGroup({
  ...data, questions: 1, failures: Number(failed), cancelled: Number(data.cancelled && !failed), finished: Number(data.finished),
}, 'e');

/** Names the data each of these runs worked on, in one question for all of them. */
async function readSources(groups, signal) {
  if (!groups.length || !state.api?.can('jobs.read') || !state.api.can('catalog.read')) return;
  const byRun = new Map(groups.map((group) => [group.anchor.runId, group]));
  const runIds = [...byRun.keys()];
  // The server names this many runs at once.
  for (let at = 0; at < runIds.length; at += 100) {
    const { runs } = await state.api.send('RunLabels', { runIds: runIds.slice(at, at + 100) }, { signal });
    for (const { runId, assets, total, messages } of runs) {
      const group = byRun.get(runId);
      group.messages = messages;
      group.sources = assets.map(([name, kind]) => sourceName({ name, kind, messages }));
      if (total > assets.length) group.sources.push(`+${total - assets.length}`);
    }
  }
}

/**
 * Runs that read a topic start within one second under one name, so a closed
 * branch of a single run already says which messages it was given. The list is
 * whole without that, so it neither waits for the answer nor fails with it.
 */
async function nameReadings(roots, signal) {
  const single = roots.filter(({ anchor, total }) => anchor.origin === 'bus' && total === 1);
  try {
    await readSources(single, signal);
  } catch { return; }
  if (!signal.aborted && single.some(({ sources }) => sources.length)) paintTree();
}

async function loadBranch(group) {
  if (group.busy) return;
  const signal = state.controller.signal;
  group.busy = true;
  group.error = false;
  paintTree();
  const runId = group.anchor.runId;
  try {
    if (group.root) {
      const data = await ApiBinary.one('eventsTreeRequest', { ...buildRequest(group.cursor), parentRunId: runId });
      signal.throwIfAborted();
      const known = new Set((group.questionsPage ?? []).map((q) => q.anchor.runId));
      const extra = data.groups.filter((q) => !known.has(String(q.anchor.runId))).map((q) => toGroup(q));
      await readSources(extra.flatMap(runsOf), signal);
      group.questionsPage = [...(group.questionsPage ?? []), ...extra];
      group.cursor = data.nextCursor;
      if (!group.questionsPage.length) throw new Error(t('tree_changed'));
    } else {
      const rows = group.incomplete ? [...group.rows] : [];
      let afterSeq = group.incomplete ?? 0;
      const limit = rows.length + 4000;
      do {
        const data = await ApiBinary.one('eventsRunRequest', { runId, afterSeq, limit: 500 });
        signal.throwIfAborted();
        if (data.runId !== runId || (data.events ?? []).some((event) => event.runId !== runId)) throw new Error(t('tree_changed'));
        const next = Number(data.nextAfterSeq ?? 0);
        if (next && next <= afterSeq) throw new Error(t('tree_changed'));
        rows.push(...data.events.map(normalizeRow));
        afterSeq = next;
      } while (afterSeq && rows.length < limit);
      if (!rows.length) throw new Error(t('tree_changed'));
      plotFrom(rows);
      group.rows = rows;
      group.incomplete = afterSeq;
      if (!group.evidenceLoaded) {
        group.attempts = await runAttempts(state.api, runId, signal);
        signal.throwIfAborted();
        group.evidenceLoaded = true;
      }
    }
  } catch (error) {
    if (signal.aborted) return;
    group.error = true;
    toast(t('load_failed', { error: error?.code === 'NotFound' ? t('tree_changed') : problem(error) }), 'err');
  } finally {
    if (!signal.aborted) {
      group.busy = false;
      state.rows = state.roots.flatMap((r) => (r.questionsPage ?? []).flatMap(runsOf).flatMap((run) => run.rows ?? []));
      plotVisible();
      paintTree();
      renderInspector();
    }
  }
}

function fromMs() {
  const range = RANGES[state.range];
  return range === null ? null : Date.now() - range;
}

function buildRequest(cursor) {
  return { origins: state.origins.size ? [...state.origins] : null, actorId: state.actorId, correlationId: state.correlationId,
    fromMs: state.fromMs, search: state.search || null, cursor, limit: PAGE_SIZE };
}

/** Takes off the page what was read so far, and turns away what is still on its way. */
function clearPage() {
  state.controller?.abort();
  state.controller = new AbortController();
  state.roots = [];
  state.rows = [];
  state.expanded.clear();
  state.selectedKey = null;
  state.active = null;
  state.cursor = null;
  state.hasMore = false;
  state.loading = true;
  state.loadError = null;
  plotVisible();
  renderInspector();
  byId('events-ledger').scrollTop = 0;
  paintTree();
}

async function loadPage({ reset }) {
  if (reset) {
    state.fromMs = fromMs();
    clearPage();
  } else {
    if (state.loading || !state.hasMore) return;
    state.loading = true;
    state.loadError = null;
    paintTree();
  }
  const signal = state.controller.signal;
  try {
    const page = await ApiBinary.one('eventsTreeRequest', { ...buildRequest(state.cursor), conversationRunId: state.focusRun });
    signal.throwIfAborted();
    const seen = new Set(state.roots.map((group) => group.id));
    const added = page.groups.map((group) => toGroup(group, 'g')).filter((group) => !seen.has(group.id));
    state.roots.push(...added);
    nameReadings(added, signal);
    state.cursor = page.nextCursor;
    state.hasMore = !!state.cursor;
    state.scopedToSelf = !!page.scopedToSelf;
    offerAccounts();
  } catch (err) {
    if (signal.aborted) return;
    // A link can outlive its run, or name one this reader may not see.
    if (state.focusRun && err?.code === 'NotFound') return;
    state.loadError = problem(err);
    if (state.roots.length) toast(t('load_failed', { error: state.loadError }), 'err');
  } finally {
    if (!signal.aborted) {
      state.loading = false;
      paintTree();
      if (reset && (state.focusRun || state.correlationId)) await openLinked(signal);
    }
  }
}

// A link names one run or one recorded cause. The question it stands for opens
// by itself, in its own place among the other questions of the conversation.
async function openLinked(signal) {
  const [root] = state.roots;
  if (!root || state.roots.length > 1 || state.hasMore) return;
  const linked = () => (state.focusRun
    ? root.questionsPage?.find((question) => runsOf(question).some((run) => run.anchor.runId === state.focusRun))
    : root.questionsPage?.length === 1 && !root.cursor && root.questionsPage[0]);
  state.expanded.add(root.id);
  do {
    await loadBranch(root);
    if (signal.aborted || root.error) return;
  } while (state.focusRun && !linked() && root.cursor);
  const question = linked();
  if (!question) return;
  state.expanded.add(question.id);
  const runs = runsOf(question);
  const run = state.focusRun ? runs.find(({ anchor }) => anchor.runId === state.focusRun) : runs.length === 1 && runs[0];
  if (run) {
    state.expanded.add(run.id);
    await loadBranch(run);
    if (signal.aborted) return;
  }
  const { id } = run || question;
  expandPassage(id);
  showSelection(id);
  seeNode(id, 'center');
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

/**
 * The accounts to choose from are those of the branches read here so far. There
 * is no catalogue endpoint, so this is NOT every actor on the node and the label
 * says so. A page narrowed to one account names no other, so they are kept.
 */
function offerAccounts() {
  for (const { anchor: row } of state.roots) if (row.actorId) state.accounts.set(row.actorId, row);
  byId('events-actor').options = [...state.accounts.values()]
    .sort((a, b) => actorLabel(a).localeCompare(actorLabel(b), lang()))
    .map((row) => ({
      value: row.actorId,
      label: actorLabel(row),
      description: row.actorKind === 'api_key'
        ? bindingText(row)
        : t(`actor_kind_${row.actorKind}`),
    }));
}

/** The field says whose events are shown, not what was typed there and left. */
function nameAccount() {
  const chosen = state.accounts.get(state.actorId);
  byId('events-actor').value = chosen ? actorLabel(chosen) : '';
}

function setActor(actorId) {
  if (actorId === state.actorId) return;
  state.actorId = actorId;
  loadPage({ reset: true });
}

/** What narrows the page from outside its own filters, each removable. */
function renderLinkChips() {
  const narrowed = { 'events-focus': [state.focusRun, 'run_filter'], 'events-correlation': [state.correlationId, 'correlation_filter'] };
  for (const [id, [value, label]] of Object.entries(narrowed)) {
    byId(id).hidden = !value;
    byId(id).setAttribute('label', t(label));
  }
}

// Keeps the address in step with the filter (replace, not push) so a reload or a copied link shows what is on screen.
function syncAddress() {
  if (Router.current() !== 'events') return;
  const params = { ...(state.focusRun && { run: state.focusRun }), ...(state.correlationId && { correlation: state.correlationId }) };
  Router.replaceParams(Object.keys(params).length ? params : null);
}

function setCorrelation(correlationId) {
  state.correlationId = normalizeCorrelation(correlationId);
  // A cause can reach beyond the conversation that was open.
  if (state.correlationId) state.focusRun = null;
  syncAddress();
  const input = byId('events-correlation-input');
  if (input && input.value !== (state.correlationId ?? '')) input.value = state.correlationId ?? '';
  renderLinkChips();
  loadPage({ reset: true });
}

/** Back from what a link narrowed the page to, to everything this reader may see. */
function leaveLink() {
  state.focusRun = null;
  state.correlationId = null;
  byId('events-correlation-input').value = '';
  syncAddress();
  renderLinkChips();
  loadPage({ reset: true });
}

/** Every event this reader may see: neither a link nor a filter stays. */
function showAll() {
  state.actorId = null;
  nameAccount();
  byId('events-range').value = state.range = 'all';
  byId('events-search').value = state.search = '';
  allOrigins();
  leaveLink();
}

function allOrigins() {
  state.origins.clear();
  paintOrigins();
}

/** Everything of the account a row names, also beyond the conversation a link opened. */
function showAccount(row) {
  state.accounts.set(row.actorId, row);
  state.actorId = row.actorId;
  nameAccount();
  allOrigins();
  leaveLink();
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
    state.focusRun = params?.run || null;
    return `
      <div class="ev-shell">
        <header class="ev-top">
          <div class="ev-tools">
            <h1>${escapeHtml(t('title'))}</h1>
            <tf-chip id="events-count" variant="tag" tone="muted" size="xs" label=""></tf-chip>
            <tf-chip class="ev-chip" id="events-focus" variant="outline" status="accent" removable label="" hidden></tf-chip>
            <tf-chip class="ev-chip" id="events-correlation" variant="outline" status="accent" removable label="" hidden></tf-chip>
            <tf-chip class="ev-chip" id="events-scope" variant="outline" status="warn" icon="user" label="" hidden></tf-chip>
            <tf-searchbox id="events-search" value="${escapeAttr(state.search)}" debounce="350"
              placeholder="${escapeAttr(t('search_placeholder'))}"></tf-searchbox>
            <tf-segmented id="events-range" value="all" size="sm">${rangeOptions()}</tf-segmented>
            <tf-button variant="ghost" size="sm" id="events-filters" icon="filter" aria-expanded="false"
              aria-controls="events-bar" label="${escapeAttr(t('tree_filters'))}"></tf-button>
          </div>
          <div class="ev-bar" id="events-bar" hidden>
            <div class="ev-origins" role="group" aria-label="${escapeAttr(t('origin_filter'))}">${originChips()}</div>
            <div class="ev-fields">
              <tf-combobox id="events-actor" choice clearable
                label="${escapeAttr(t('actor_picker_label'))}"
                placeholder="${escapeAttr(t('actor_placeholder'))}"></tf-combobox>
              <tf-chip variant="tag" tone="muted" size="xs" label="${escapeAttr(t('actor_scope_note'))}"></tf-chip>
              <tf-input id="events-correlation-input" class="ev-corr-input"
                label="${escapeAttr(t('correlation_label'))}"
                placeholder="${escapeAttr(t('correlation_placeholder'))}"
                value="${escapeAttr(state.correlationId ?? '')}"></tf-input>
            </div>
          </div>
        </header>
        <div class="ev-drill">
          <nav class="ev-path" id="events-path" aria-label="${escapeAttr(I18n.t('components.breadcrumb_aria'))}">
            <tf-button variant="ghost" size="sm" icon="more" id="events-path-more" aria-haspopup="menu" aria-expanded="false"
              aria-label="${escapeAttr(t('path_more'))}" title="${escapeAttr(t('path_more'))}" hidden></tf-button>
            <tf-menu id="events-path-menu" placement="bottom-start" heading="${escapeAttr(t('path_more'))}"></tf-menu>
            <div class="ev-path-names" id="events-path-names"></div>
          </nav>
          <tf-button variant="ghost" size="sm" icon="chart-line" id="events-axis" disabled aria-pressed="false"
            title="${escapeAttr(t('tree_axis_hint'))}">${escapeHtml(t('tree_axis'))}</tf-button>
          <tf-button variant="ghost" size="sm" icon="collapse" id="events-collapse" title="${escapeAttr(t('tree_collapse'))}">${escapeHtml(t('tree_collapse'))}</tf-button>
          <tf-button variant="ghost" size="sm" icon="refresh" id="events-refresh" title="${escapeAttr(t('tree_refresh'))}">${escapeHtml(t('tree_refresh'))}</tf-button>
        </div>
        <div class="ev-timeline" id="events-plot" hidden>
          <tf-run-timeline class="ev-plot" id="events-timeline"></tf-run-timeline>
        </div>

        <div class="ev-body" id="events-body">
          <div class="ev-ledger" id="events-ledger">
            <div class="ev-tree-head">
              <span>${escapeHtml(t('tree_branch'))}</span><span>${escapeHtml(t('tree_info'))}</span>
              <span>${escapeHtml(t('status'))}</span><span>${escapeHtml(t('tree_started'))}</span><span>${escapeHtml(t('duration'))}</span>
            </div>
            <tf-tree lazy id="events-tree" aria-label="${escapeAttr(t('tree_branch'))}"></tf-tree>
            <tf-empty-state class="ev-empty" id="events-empty" role="status" badge title="${escapeAttr(I18n.t('common.loading'))}">
              <tf-button variant="secondary" size="sm" id="events-all" hidden>${escapeHtml(t('show_all'))}</tf-button></tf-empty-state>
            <tf-button id="events-more" variant="ghost" hidden>${escapeHtml(t('tree_more'))}</tf-button>
          </div>
          <aside class="ev-inspector" id="events-inspector" hidden></aside>
        </div>
      </div>
    `;
  },

  async mount() {
    timeline = byId('events-timeline');
    shortWindow = window.matchMedia(SHORT_QUERY);
    smallWindow = window.matchMedia(SMALL_QUERY);
    for (const query of [shortWindow, smallWindow]) query.addEventListener('change', windowTurned);
    byId('events-filters').addEventListener('click', () => {
      state.filtersKept = false;
      showFilters(byId('events-bar').hidden);
    });
    byId('events-axis').addEventListener('click', () => {
      state.showTimeline = !state.showTimeline;
      // Under the tree the inspector would leave no room for it beside the plot.
      state.inspectorFolded = state.showTimeline;
      state.detailsOpen = false;
      plotVisible();
      paintFold();
      if (state.active) seeNode(state.active);
    });
    renderLinkChips();
    paintOrigins();
    busInstances().then((found) => { state.busNames = new Map(found.map(({ id, name }) => [id, name])); }, () => {});
    byId('events-focus').addEventListener('remove', leaveLink);
    byId('events-correlation').addEventListener('remove', leaveLink);
    byId('events-all').addEventListener('click', showAll);
    const correlationInput = byId('events-correlation-input');
    // tf-input exposes its label as plain text, so the field is named on the native input.
    correlationInput?.querySelector('input')?.setAttribute('aria-label', t('correlation_label'));
    const applyCorrelation = () => {
      const next = normalizeCorrelation(correlationInput.value);
      if (next !== state.correlationId) setCorrelation(next);
    };
    correlationInput?.addEventListener('change', applyCorrelation);
    correlationInput?.addEventListener('keydown', (e) => { if (e.key === 'Enter') applyCorrelation(); });
    byId('events-bar')?.addEventListener('click', (e) => {
      const chip = e.target.closest('tf-chip[data-origin]');
      if (!chip) return;
      const { origin } = chip.dataset;
      if (!origin) {
        if (!state.origins.size) return;
        state.origins.clear();
      } else if (!state.origins.delete(origin)) state.origins.add(origin);
      paintOrigins();
      loadPage({ reset: true });
    });

    const account = byId('events-actor');
    account.addEventListener('change', (e) => setActor(e.detail.value));
    // Emptied by hand it asks for everyone, the same as its cross.
    account.addEventListener('input', (e) => { if (!e.detail.query) setActor(null); });
    account.addEventListener('focusout', (e) => { if (!account.contains(e.relatedTarget)) nameAccount(); });

    byId('events-range')?.addEventListener('change', (e) => {
      state.range = e.detail?.value ?? 'all';
      loadPage({ reset: true });
    });

    byId('events-search')?.addEventListener('search', (e) => {
      state.search = e.detail?.value ?? '';
      loadPage({ reset: true });
    });

    const tree = byId('events-tree');
    tree.addEventListener('expand', (event) => toggleBranch(event.detail.id, true));
    tree.addEventListener('collapse', (event) => toggleBranch(event.detail.id, false));
    tree.addEventListener('select', (event) => {
      const id = event.detail.id;
      const entry = state.entries.get(id);
      if (!entry) return;
      if (entry.more) { loadBranch(entry.more); return; }
      // The first choice of a name is for its details: it opens a closed branch and leaves
      // an open one alone. Choosing the same name again closes it, like the arrow does.
      const again = state.picked && state.active === id;
      showSelection(id);
      state.picked = true;
      const open = state.expanded.has(id);
      if ((entry.group || entry.children?.length) && (!open || again)) toggleBranch(id, !open);
      seeNode(id);
    });
    tree.addEventListener('pointerover', (event) => {
      const row = event.target.closest('.tf-tree__row');
      setHot(row?.querySelector('[data-band]')?.dataset.band ?? null);
    });
    tree.addEventListener('pointerleave', () => setHot(null));
    const path = byId('events-path');
    const pathMore = byId('events-path-more');
    const pathMenu = byId('events-path-menu');
    pathHtml = '';
    const ledger = byId('events-ledger');
    ledger.addEventListener('scroll', () => {
      const row = state.active && rowOf(state.active);
      if (!row || !ledger.clientHeight) return;
      const [chosen, list] = [row.getBoundingClientRect(), ledger.getBoundingClientRect()];
      state.chosenInSight = chosen.bottom > list.top && chosen.top < list.bottom;
    }, { passive: true });
    sizes = new ResizeObserver(() => {
      fitPath();
      // Whatever took or gave the list its room, the chosen row stays whole; one the reader
      // scrolled away from is left where it is.
      if (state.active && state.chosenInSight) seeNode(state.active);
    });
    sizes.observe(path);
    sizes.observe(ledger);
    const goUp = (id) => { showSelection(id); seeNode(id); };
    byId('events-path-names').addEventListener('click', (event) => {
      const id = event.target.closest('[data-to]')?.dataset.to;
      if (id) goUp(id);
    });
    pathMenu.anchor = pathMore;
    pathMore.addEventListener('click', openPathMenu);
    pathMenu.addEventListener('action', (event) => goUp(event.detail.action));
    pathMenu.addEventListener('open', () => pathMore.setAttribute('aria-expanded', 'true'));
    pathMenu.addEventListener('close', () => pathMore.setAttribute('aria-expanded', 'false'));
    const inspector = byId('events-inspector');
    const focusRow = (id) => {
      const row = rowOf(id);
      row?.focus({ preventScroll: true });
      // In a short window the axis stands in the place of the tree, whose rows then take no focus.
      if (row && document.activeElement !== row) byId('events-axis').querySelector('button').focus();
    };
    const closeInspector = () => {
      const previous = state.active;
      state.active = state.selectedKey = null;
      tree.selectedId = null;
      timeline.selected = null;
      renderInspector();
      renderPath();
      seeNode(previous);
      focusRow(previous);
    };
    inspector.addEventListener('click', (event) => {
      if (event.target.closest('[data-close]')) closeInspector();
      if (!event.target.closest('[data-fold]')) return;
      const fold = smallWindow.matches ? 'detailsOpen' : 'inspectorFolded';
      state[fold] = !state[fold];
      paintFold();
      seeNode(state.active);
    });
    byId('events-body').addEventListener('keydown', (event) => {
      if (event.key !== 'Escape' || event.defaultPrevented || inspector.hidden) return;
      if (!state.detailsOpen) { closeInspector(); return; }
      state.detailsOpen = false;
      paintFold();
      seeNode(state.active);
      focusRow(state.active);
    });
    bindPage(inspector, (tab, id, { version }) => {
      const { screen, params } = route({ tab, id, version });
      Router.navigate(screen, params);
    });
    byId('events-collapse').addEventListener('click', () => {
      state.expanded.clear();
      state.active = state.selectedKey = null;
      plotVisible();
      paintTree();
      renderInspector();
    });
    byId('events-refresh').addEventListener('click', () => loadPage({ reset: true }));
    byId('events-more').addEventListener('click', () => loadPage({ reset: false }));
    timeline.addEventListener('record-hover', (e) => setHot(e.detail?.id));
    timeline.addEventListener('record-select', (e) => {
      const id = state.bands.get(e.detail?.id);
      if (id) { showSelection(id); seeNode(id); }
    });
    const connect = () => connectData().catch(() => null);
    const open = async (data) => {
      if (!tree.isConnected) return;
      state.api = data;
      await loadPage({ reset: true });
    };
    const [data] = await Promise.all([connect(), loadManifest()]);
    whileShown(tree, data?.me, ['events.read', 'events.read_all', 'compliance.jobs.read', 'compliance.catalog.read'],
      async () => {
        // What the former organization or rights showed is gone before the new ones are asked.
        state.api = null;
        state.actorId = null;
        state.accounts.clear();
        account.options = [];
        account.clear();
        clearPage();
        await open(await connect());
      });
    await open(data);
  },

  unmount() {
    state.controller?.abort();
    state.controller = null;
    state.api = null;
    state.expanded.clear();
    state.entries.clear();
    state.bands.clear();
    state.active = null;
    if (timeline) { timeline.destroy(); timeline = null; }
    sizes?.disconnect();
    for (const query of [shortWindow, smallWindow]) query?.removeEventListener('change', windowTurned);
    state.detailsOpen = false;
    state.filtersKept = false;
    state.rows = [];
    state.records = [];
    state.roots = [];
    state.cursor = null;
    state.hasMore = false;
    state.loading = false;
    state.loadError = null;
    state.selectedKey = null;
    state.hotBandId = null;
    state.showTimeline = false;
    state.epoch = 0;
    state.scopedToSelf = false;
    state.origins.clear();
    state.actorId = null;
    state.accounts.clear();
    state.correlationId = null;
    state.focusRun = null;
    state.range = 'all';
    state.search = '';
  },
};

export default EventsScreen;
