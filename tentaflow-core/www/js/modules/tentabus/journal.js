// ===== File: modules/tentabus/journal.js - the Dziennik tab: the message journal of a bridge, newest first, with filters and keyset paging =====
//
// The page reads no content: a row's content is asked only when it is opened,
// one row at a time, so the audit trail names what was actually looked at.
// A row says who sent the message and from where in words; the ids and hashes
// the journal keeps stand whole in the fold of the row's window.
// Skeleton built once, answers painted into it.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { setText, setAttr, patchHtml, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { T, fmtCount, fmtBytes, loadErrorKind } from '/js/modules/tentabus/format.js';
import { windowEl } from '/js/modules/tentabus/windows.js';
import { sourceLabel, senderKindLabel, technicalHtml } from '/js/modules/tentabus/message-facts.js';
import { copyText } from '/js/lib/clipboard.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-select.js';
import '/js/components/tf-input.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-table.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-spinner.js';

const J = (key, params) => T(`journal.${key}`, params);
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

const HOUR = 3_600_000;
export const JOURNAL_PERIODS = [
  { id: '15m', ms: HOUR / 4 }, { id: '1h', ms: HOUR }, { id: '24h', ms: 24 * HOUR }, { id: '7d', ms: 7 * 24 * HOUR },
];
const PAGE_SIZES = [25, 50, 100];
const STATES = ['none', 'masked', 'full', 'truncated', 'omitted_binary', 'omitted_error'];
/** Rows whose content the journal holds, so the row offers "Pokaż". */
const WITH_CONTENT = new Set(['masked', 'full', 'truncated']);
const DASH = '-';
/** The largest values the number filters can hold on the wire and in the page. */
/** Why a node gives no rows only for now: its rows are back when it is. */
const PASSING_REASONS = new Set(['unreachable', 'no_answer']);
const NUMBER_MAX = { partition: 4294967295, offset: Number.MAX_SAFE_INTEGER };

const intOrNull = (text) => (/^\d+$/.test(String(text).trim()) ? Number(String(text).trim()) : null);

/** `from`/`to` of the filters, or `null` when the typed range is not a range. */
export function journalRange(filters, nowMs) {
  if (filters.period !== 'custom') {
    return { fromMs: nowMs - JOURNAL_PERIODS.find((p) => p.id === filters.period).ms, toMs: null };
  }
  const fromMs = Date.parse(filters.from);
  const toMs = Date.parse(filters.to);
  return Number.isFinite(fromMs) && Number.isFinite(toMs) && fromMs < toMs ? { fromMs, toMs } : null;
}

/** The request of the filters: an empty field is left out, never sent as a value. */
export function journalQuery(filters, range) {
  return {
    bridgeId: filters.bridgeId,
    topic: filters.topic || null,
    fromMs: range.fromMs,
    toMs: range.toMs,
    partition: intOrNull(filters.partition),
    offset: intOrNull(filters.offset),
    correlationId: filters.correlationId.trim() || null,
    key: filters.key || null,
    payloadState: filters.payloadState || null,
    limit: filters.limit,
  };
}

/** Who sent the message of a row, as its `tf.*` headers say: from where ("Panel") and what kind of account ("użytkownik"), each `''` when they do not. */
export function senderOf(row) {
  let headers = {};
  try {
    headers = JSON.parse(row.headers || '{}') || {};
  } catch {
    // Headers that are no JSON are shown as they are in the row's window; they name no sender here.
  }
  const source = sourceLabel(headers['tf.origin']);
  const kind = senderKindLabel(headers['tf.actor_kind']);
  // An addon that publishes from an addon is said once.
  return { source, kind: kind.toLowerCase() === source.toLowerCase() ? '' : kind };
}

function senderCell(row) {
  const { source, kind } = senderOf(row);
  if (!source && !kind) return DASH;
  return `<span class="tf-table__cell-title">${escapeHtml(source || kind)}</span>${source && kind ? `<div class="tf-table__cell-sub">${escapeHtml(kind)}</div>` : ''}`;
}

const rowKey = (r) => `${r.topic}|${r.generation}|${r.partition}|${r.offset}|${r.sourceId}`;

function when(ms) {
  return new Intl.DateTimeFormat(I18n.getLanguage(), { day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 3, hour12: false }).format(new Date(ms));
}

const minuteWhen = (ms) => new Intl.DateTimeFormat(I18n.getLanguage(), { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit', hour12: false }).format(new Date(ms));
const fullWhen = (ms) => new Intl.DateTimeFormat(I18n.getLanguage(), { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 3, hour12: false }).format(new Date(ms));

/** Whether a number filter can be sent as typed: empty (left out) or a whole number the query can carry. */
export function numberFilterValid(role, text) {
  const value = String(text).trim();
  return value === '' || (/^\d+$/.test(value) && Number(value) <= NUMBER_MAX[role]);
}

// Strings, punctuation, or a run of anything else (numbers, true, false, null).
const JSON_TOKEN = /"[^"\\]*(?:\\.[^"\\]*)*"|[{}[\]:,]|[^\s{}[\]:,"]+/g;

/**
 * JSON shown indented; anything else as it is stored. Only the white space between tokens is made anew: every
 * string and number is copied as written, so a number a browser cannot hold (2^53+1, 1.10, 1e400) is not changed.
 */
export function prettyContent(text) {
  try {
    JSON.parse(text);
  } catch {
    return text;
  }
  const tokens = String(text).match(JSON_TOKEN) || [];
  let depth = 0;
  let out = '';
  const line = () => `\n${'  '.repeat(depth)}`;
  for (let i = 0; i < tokens.length; i += 1) {
    const token = tokens[i];
    if (token === '{' || token === '[') {
      const close = token === '{' ? '}' : ']';
      if (tokens[i + 1] === close) { out += token + close; i += 1; continue; }
      depth += 1;
      out += token + line();
    } else if (token === '}' || token === ']') {
      depth -= 1;
      out += line() + token;
    } else if (token === ',') out += token + line();
    else if (token === ':') out += ': ';
    else out += token;
  }
  return out;
}

// css/tentabus-cells.css drops the columns of this table by their place in the list as the card gets narrower.
function skeletonHtml() {
  return `
    <div class="tb-journal">
      <div class="tb-title-row">
        <div class="tb-title-main">
          <h1 class="tb-title">${escapeHtml(J('title'))}</h1>
          <div class="tb-title-desc" data-role="lead"></div>
        </div>
      </div>
      <div class="stack" data-role="state"></div>
      <div class="stack" data-role="body" hidden>
        <div data-role="missing"></div>
        <div data-role="gone"></div>
        <tf-alert tone="info" message="${escapeAttr(J('audit_note'))}"></tf-alert>
        <div class="section-card">
          <div class="tb-journal-fields">
            <tf-segmented data-role="period" label="${escapeAttr(J('period'))}" value="1h">${[...JOURNAL_PERIODS.map((p) => p.id), 'custom'].map((id) => `<option value="${id}">${escapeHtml(J(`periods.${id}`))}</option>`).join('')}</tf-segmented>
            <div data-role="range" hidden>
              <tf-input type="datetime-local" data-role="from" label="${escapeAttr(J('from'))}"></tf-input>
              <tf-input type="datetime-local" data-role="to" label="${escapeAttr(J('to'))}"></tf-input>
            </div>
            <tf-select data-role="bridge" label="${escapeAttr(J('bridge'))}" wrap-selected></tf-select>
            <tf-select data-role="topic" label="${escapeAttr(J('topic'))}" wrap-selected></tf-select>
            <tf-input data-role="partition" type="number" min="0" label="${escapeAttr(J('partition'))}" placeholder="${escapeAttr(J('all'))}"></tf-input>
            <tf-input data-role="offset" type="number" min="0" label="${escapeAttr(J('offset'))}"></tf-input>
            <tf-input data-role="correlationId" label="${escapeAttr(J('correlation'))}"></tf-input>
            <tf-input data-role="key" label="${escapeAttr(J('key'))}" placeholder="${escapeAttr(J('key_exact'))}"></tf-input>
            <tf-select data-role="payloadState" label="${escapeAttr(J('content_filter'))}"></tf-select>
            <div class="tb-journal-submit">
              <tf-button variant="primary" icon="search" data-role="search">${escapeHtml(J('search'))}</tf-button>
              <tf-button variant="ghost" data-role="clear">${escapeHtml(J('clear'))}</tf-button>
            </div>
          </div>
          <div class="tb-stats-note" data-role="range-note" hidden>${escapeHtml(J('range_invalid'))}</div>
          <div class="tb-stats-note" data-role="key-state"></div>
        </div>
        <div class="tb-stats-chips" data-role="chips"></div>
        <div class="section-card">
          <tf-table data-role="table" class="tb-journal-table" variant="flush">
            <tf-column key="time" label="${escapeAttr(J('col_time'))}" renderer="html"></tf-column>
            <tf-column key="topic" label="${escapeAttr(J('col_topic'))}" renderer="html"></tf-column>
            <tf-column key="partition" label="${escapeAttr(J('col_partition'))}" renderer="num"></tf-column>
            <tf-column key="offset" label="${escapeAttr(J('col_offset'))}" renderer="num"></tf-column>
            <tf-column key="producer" label="${escapeAttr(J('col_producer'))}" renderer="html"></tf-column>
            <tf-column key="size" label="${escapeAttr(J('col_size'))}" renderer="num"></tf-column>
            <tf-column key="node" label="${escapeAttr(J('col_node'))}" renderer="html"></tf-column>
          </tf-table>
          <div data-role="empty"></div>
          <div class="tb-journal-pager">
            <span class="tb-stats-note" data-role="page-note"></span>
            <tf-select data-role="limit"></tf-select>
            <div class="tb-journal-steps">
              <tf-button variant="secondary" size="sm" icon="chevron-left" data-role="newer" disabled>${escapeHtml(J('newer'))}</tf-button>
              <tf-button variant="secondary" size="sm" icon="chevron-right" data-role="older" disabled>${escapeHtml(J('older'))}</tf-button>
            </div>
          </div>
        </div>
        <tf-alert tone="info" message="${escapeAttr(J('key_note'))}"></tf-alert>
      </div>
    </div>`;
}

/**
 * The tab of one mounted screen. `ctx` = `{ call(kind, request), instanceId(),
 * topics(), describeError(err), canManageBridges(), openBridges(), nodeName(id, label),
 * listNodeName(id, label) }`; the last one never holds an id.
 */
export function createJournalView(ctx) {
  const blank = () => ({ period: '1h', from: '', to: '', bridgeId: '', topic: '', partition: '', offset: '', correlationId: '', key: '', payloadState: '', limit: PAGE_SIZES[0] });
  let filters = blank();
  let body = null;
  let sources = null;
  let denied = false;
  let failure = null;
  let answer = null;
  let loading = false;
  let turn = 0;
  let sourcesTurn = 0;
  let range = null;
  let wanted = null;
  /** The tab was opened for a topic that names no journal: with several of them the reader says which. */
  let choosing = false;
  /** Topics the server lets this person see in the journal; `null` until it says. */
  let readable = null;
  let keySinceMs = null;
  /** The topic the server refused, while the filters still name it. */
  let deniedTopic = '';
  /** A load was dropped because the tab was left: it starts again on return. */
  let stale = false;
  /** The sources are being read, so there is nothing to drop quietly. */
  let listing = false;

  const q = (role) => body?.querySelector(`[data-role="${role}"]`);
  const source = () => (sources || []).find((s) => s.bridgeId === filters.bridgeId) || null;
  const backendName = (backend) => J(backend === 'sqlite' ? 'backend_sqlite' : 'backend_postgres');

  async function loadSources() {
    const mine = ++sourcesTurn;
    listing = true;
    let applied = false;
    try {
      const reply = await ctx.call('busLogSourcesRequest', { instanceId: ctx.instanceId() });
      if (mine !== sourcesTurn) return;
      sources = reply.sources || [];
      readable = reply.readableTopics ? new Set(reply.readableTopics) : null;
      keySinceMs = reply.keySearchSinceMs != null ? Number(reply.keySearchSinceMs) : null;
      denied = false;
      failure = null;
      if (wanted) {
        filters = { ...blank(), ...wanted };
        choosing = !wanted.bridgeId;
        wanted = null;
        applied = true;
      }
      // A journal the person or a topic chose stays chosen when it is gone: the screen says so instead of showing another one's rows.
      if (!filters.bridgeId && (!choosing || sources.length === 1)) filters.bridgeId = sources[0]?.bridgeId || '';
    } catch (err) {
      if (mine !== sourcesTurn) return;
      if (loadErrorKind(err) === 'denied') { denied = true; sources = null; } else failure = err;
      listing = false;
      // Nothing is searched with the list that is left: reading the journal
      // is audited, and a choice still waiting (`wanted`) is not the one it
      // would read. The choice waits for a read of the list that works.
      paint();
      return;
    }
    listing = false;
    paint();
    if (applied) syncControls();
    if (sources?.length && !denied) search();
  }

  // Table rows carry only the key: a reply row holds a BigInt, which the
  // table's change check cannot serialise.
  const rowOf = (key) => (answer?.rows || []).find((r) => rowKey(r) === key);

  /** One page: from the newest (`cursor` null) or beyond `cursor` in `direction`. */
  async function fetchPage(cursor, direction) {
    const mine = ++turn;
    loading = true;
    failure = null;
    deniedTopic = '';
    paint();
    try {
      const reply = await ctx.call('busLogQueryRequest', {
        instanceId: ctx.instanceId(), ...journalQuery(filters, range), cursor, direction, includeContent: false,
      });
      if (mine !== turn) return;
      answer = reply;
      // The range the server applied is kept for the later pages, so they are cut from the same list.
      range = { fromMs: reply.fromMs, toMs: reply.toMs };
    } catch (err) {
      if (mine !== turn) return;
      // Only the chosen topic is refused: the journal and the other filters stay.
      if (/bus\.log_topic_denied/.test(err?.message || '')) { deniedTopic = filters.topic; answer = null; }
      else if (loadErrorKind(err) === 'denied') denied = true;
      else failure = err;
    }
    loading = false;
    paint();
  }

  /** Marks the first number filter that cannot be sent and puts the cursor in it. */
  function numbersValid() {
    let valid = true;
    for (const role of Object.keys(NUMBER_MAX)) {
      const el = q(role);
      if (!el) continue;
      const unreadable = el.querySelector('input')?.validity?.badInput === true;
      const bad = unreadable || !numberFilterValid(role, el.value || '');
      // Writing the error redraws the field from its attribute, so what was typed is stored there first.
      if (!unreadable) el.value = el.value;
      if (bad && valid) el.focus();
      setAttr(el, 'error', bad ? J(`${role}_invalid`, { max: String(NUMBER_MAX[role]) }) : null);
      if (bad) valid = false;
    }
    return valid;
  }

  function search() {
    // A choice still waiting for the list of journals (`wanted`) is not what
    // the form on screen names: reading the journal is audited, so nothing is
    // read until the choice applies.
    if (wanted) { turn += 1; loading = false; paint(); return; }
    range = journalRange(filters, Date.now());
    const note = q('range-note');
    if (note) note.hidden = range != null;
    answer = null;
    failure = null;
    deniedTopic = '';
    const valid = numbersValid();
    if (!valid || !range || !source()) { turn += 1; loading = false; paint(); return; }
    fetchPage(null, 'older');
  }

  function sync() {
    for (const role of ['partition', 'offset', 'correlationId', 'key', 'from', 'to']) {
      const el = q(role);
      if (el) filters[role] = el.value || '';
    }
  }

  /** Writes every filter into its control: what is searched is what the screen shows. */
  function syncControls() {
    if (!body) return;
    for (const role of ['partition', 'offset', 'correlationId', 'key', 'from', 'to']) {
      const el = q(role);
      el.removeAttribute('error');
      el.value = filters[role];
    }
    q('period').value = filters.period;
    q('range').hidden = filters.period !== 'custom';
    q('bridge').value = filters.bridgeId;
    q('topic').value = filters.topic;
    q('payloadState').value = filters.payloadState;
    q('limit').value = String(filters.limit);
  }

  function wire() {
    q('period').addEventListener('change', (e) => {
      filters.period = e.detail?.value;
      q('range').hidden = filters.period !== 'custom';
      sync();
      if (filters.period !== 'custom') search();
    });
    q('bridge').addEventListener('change', (e) => { filters.bridgeId = e.detail?.value || ''; sync(); search(); });
    q('topic').addEventListener('change', (e) => { filters.topic = e.detail?.value || ''; sync(); search(); });
    q('payloadState').addEventListener('change', (e) => { filters.payloadState = e.detail?.value || ''; sync(); search(); });
    q('limit').addEventListener('change', (e) => { filters.limit = Number(e.detail?.value) || PAGE_SIZES[0]; sync(); search(); });
    q('search').addEventListener('click', () => { sync(); search(); });
    q('clear').addEventListener('click', () => {
      filters = { ...blank(), bridgeId: filters.bridgeId, limit: filters.limit };
      syncControls();
      search();
    });
    body.querySelector('.tb-journal').addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && e.target.closest('tf-input')) { sync(); search(); }
    });
    q('older').addEventListener('click', () => { if (answer?.older) fetchPage(answer.older, 'older'); });
    q('newer').addEventListener('click', () => { if (answer?.newer) fetchPage(answer.newer, 'newer'); });
    const table = q('table');
    table.addEventListener('row-click', (e) => openRow(rowOf(e.detail?.row?._key)));
    // Every row has a button: the details of a row without content are reachable from the keyboard too.
    table.rowActionsKey = (row) => `${row._state}|${row._key}`;
    table.rowActions = (row, idx, currentRow) => {
      const live = () => currentRow?.() ?? row;
      const content = WITH_CONTENT.has(row._state);
      const b = document.createElement('tf-button');
      b.setAttribute('variant', content ? 'secondary' : 'ghost');
      b.setAttribute('size', 'sm');
      b.setAttribute('icon', content ? 'eye' : 'info');
      b.setAttribute('aria-label', J(content ? 'show_row' : 'details_row', { time: row._when, offset: row._offset }));
      b.textContent = J(content ? 'show' : 'details');
      b.addEventListener('click', (ev) => {
        ev.stopPropagation();
        // The window gives the focus back to what had it when it opened; a mouse click does not focus a button everywhere.
        b.querySelector('button')?.focus();
        openRow(rowOf(live()._key));
      });
      return b;
    };
    table.setAttribute('actions-label', J('col_content'));
  }

  /** One row in a window; its content is asked for here, and only here. */
  function openRow(row) {
    if (!row) return;
    const bridgeId = filters.bridgeId;
    const win = windowEl({ title: J('row.title'), icon: 'database', width: 720 });
    const line = (label, value) => `<div class="sr"><span class="k">${escapeHtml(label)}</span><span class="v">${value}</span></div>`;
    const sender = senderOf(row);
    const technical = technicalHtml([
      [J('row.key'), row.keyHash],
      [J('correlation'), row.correlationId],
      [J('row.sender_id'), row.producer],
      [J('row.node_id'), row.loggedBy],
    ], { extra: row.headers ? `<div class="tb-stats-label">${escapeHtml(J('row.headers'))}</div><pre data-role="headers">${escapeHtml(prettyContent(row.headers))}</pre>` : '' });
    win.innerHTML = `
      <div slot="body" class="stack">
        <div class="tb-stat-rows">
          ${line(J('row.time'), `<span class="mono">${escapeHtml(fullWhen(row.publishedAtMs))}</span>`)}
          ${line(J('row.place'), escapeHtml(J('row.place_value', { topic: row.topic, partition: fmtCount(row.partition), offset: fmtCount(row.offset) })))}
          ${line(J('col_producer'), escapeHtml([sender.source, sender.kind].filter(Boolean).join(' · ') || DASH))}
          ${line(J('row.node_size'), escapeHtml(`${ctx.listNodeName(row.loggedBy, row.nodeLabel)} · ${fmtBytes(row.sizeBytes)}`))}
          ${line(J('row.content_type'), escapeHtml(row.contentType || DASH))}
          ${line(J('row.stored'), escapeHtml(J(`state.${row.payloadState}`)))}
        </div>
        <div data-role="content"></div>
        ${technical}
      </div>
      <div slot="footer">
        ${row.correlationId ? `<tf-button variant="secondary" icon="branch" data-act="trace">${escapeHtml(J('row.trace'))}</tf-button>` : ''}
        <tf-button variant="primary" data-act="close">${escapeHtml(I18n.t('common.close'))}</tf-button>
      </div>`;
    document.body.appendChild(win);
    win.addEventListener('click', (e) => {
      const btn = e.target.closest('[data-act]');
      if (!btn) return;
      win.close();
      if (btn.dataset.act === 'trace') trace(row);
    });
    if (!WITH_CONTENT.has(row.payloadState)) return;
    loadContent(win, bridgeId, row);
  }

  async function loadContent(win, bridgeId, row) {
    const host = win.querySelector('[data-role="content"]');
    host.innerHTML = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
    const alert = (tone, text) => `<tf-alert tone="${tone}" message="${escapeAttr(text)}"></tf-alert>`;
    try {
      const reply = await ctx.call('busLogQueryRequest', {
        instanceId: ctx.instanceId(), bridgeId, topic: row.topic, partition: row.partition, offset: row.offset,
        fromMs: row.publishedAtMs, toMs: row.publishedAtMs + 1, direction: 'older', limit: PAGE_SIZES[0], includeContent: true,
      });
      const found = (reply.rows || []).find((r) => rowKey(r) === rowKey(row));
      if (!found) host.innerHTML = alert('warning', J('row.gone'));
      else if (found.contentHidden) host.innerHTML = alert('warning', J('row.hidden', { topic: row.topic }));
      else if (found.content == null) host.innerHTML = alert('warning', J('row.no_content'));
      else {
        host.innerHTML = `
          <div class="tb-stats-label">${escapeHtml(J(`row.content_${found.payloadState}`))}</div>
          <pre class="tb-stats-preview" data-role="text"></pre>
          <div class="tb-journal-actions"><tf-button variant="secondary" size="sm" icon="copy" data-role="copy">${escapeHtml(J('row.copy'))}</tf-button></div>
          <div class="tb-stats-note" data-role="copied" role="status"></div>
          <div class="tb-stats-note">${escapeHtml(J(`row.content_note_${found.payloadState}`))}</div>
          ${found.contentCut ? alert('info', J('row.cut')) : ''}
          <div class="tb-stats-note">${escapeHtml(J('row.audited'))}</div>`;
        host.querySelector('[data-role="text"]').textContent = prettyContent(found.content);
        // The copy is the stored text itself, not the indented one.
        host.querySelector('[data-role="copy"]').addEventListener('click', async () => {
          const done = await copyText(found.content);
          setText(host.querySelector('[data-role="copied"]'), J(done ? 'row.copied' : 'row.copy_failed'));
        });
      }
    } catch (err) {
      host.innerHTML = alert('error', ctx.describeError(err));
    }
  }

  /** Every row the journal holds under this correlation id, across the topics. */
  function trace(row) {
    filters = { ...blank(), period: filters.period, from: filters.from, to: filters.to, bridgeId: filters.bridgeId, limit: filters.limit, correlationId: row.correlationId };
    syncControls();
    search();
  }

  function paintState() {
    const host = q('state');
    let html = '';
    if (denied) {
      html = `
        <div class="section-card">
          <tf-empty-state badge icon="lock" title="${escapeAttr(J('denied_title'))}" message="${escapeAttr(J('denied_text'))}"></tf-empty-state>
        </div>
        <div class="section-card">
          <div class="section-card-head"><div class="title">${sprite('info')} ${escapeHtml(J('access_how'))}</div></div>
          <div class="tb-vrows">
            ${['who', 'see', 'audit'].map((k) => `<div class="tb-vrow"><div class="tb-vr-label">${escapeHtml(J(`access.${k}`))}</div><div>${escapeHtml(J(`access.${k}_text`))}</div></div>`).join('')}
          </div>
        </div>`;
    } else if ((!sources || (wanted && !listing)) && failure) {
      html = `<tf-alert tone="error" message="${escapeAttr(ctx.describeError(failure))}"></tf-alert><tf-button variant="secondary" icon="refresh" data-role="retry">${escapeHtml(T('shell.refresh'))}</tf-button>`;
    } else if (!sources || wanted) {
      html = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
    } else if (!sources.length) {
      html = `<div class="section-card"><tf-empty-state badge icon="database" title="${escapeAttr(J('none_title'))}" message="${escapeAttr(J('none_text'))}">${ctx.canManageBridges() ? `<tf-button variant="primary" icon="network" data-role="bridges">${escapeHtml(J('to_bridges'))}</tf-button>` : ''}</tf-empty-state></div>`;
    }
    if (patchHtml(host, html)) {
      host.querySelector('[data-role="retry"]')?.addEventListener('click', () => { failure = null; paint(); loadSources(); });
      host.querySelector('[data-role="bridges"]')?.addEventListener('click', () => ctx.openBridges());
    }
    // The form of the last journal is not offered for a choice still waiting.
    q('body').hidden = denied || !sources?.length || Boolean(wanted);
  }

  function paintFilters() {
    const bridge = q('bridge');
    const bridgeOptions = sources.map((s) => ({ value: s.bridgeId, label: J(s.enabled ? 'bridge_option' : 'bridge_option_paused', { name: s.name, backend: backendName(s.backend) }) }));
    if (filters.bridgeId && !source()) bridgeOptions.unshift({ value: filters.bridgeId, label: J('bridge_gone_option') });
    if (!filters.bridgeId) bridgeOptions.unshift({ value: '', label: J('bridge_choose_option') });
    const bridgeSig = JSON.stringify(bridgeOptions);
    if (bridge.__tbSig !== bridgeSig) { bridge.__tbSig = bridgeSig; bridge.setOptions(bridgeOptions, filters.bridgeId); }
    else if (bridge.value !== filters.bridgeId) bridge.value = filters.bridgeId;
    const topic = q('topic');
    const names = ctx.topics().filter((n) => !readable || readable.has(n));
    if (filters.topic && !names.includes(filters.topic)) names.push(filters.topic);
    const topicOptions = [{ value: '', label: J('all_topics') }, ...names.map((n) => ({ value: n, label: n }))];
    const topicSig = JSON.stringify(topicOptions);
    if (topic.__tbSig !== topicSig) { topic.__tbSig = topicSig; topic.setOptions(topicOptions, filters.topic); }
    else if (topic.value !== filters.topic) topic.value = filters.topic;
    const state = q('payloadState');
    if (!state.__tbSig) {
      state.__tbSig = true;
      state.setOptions([{ value: '', label: J('all') }, ...STATES.map((s) => ({ value: s, label: J(`state.${s}`) }))], filters.payloadState);
    } else if (state.value !== filters.payloadState) state.value = filters.payloadState;
    const limit = q('limit');
    if (!limit.__tbSig) {
      limit.__tbSig = true;
      limit.setOptions(PAGE_SIZES.map((n) => ({ value: String(n), label: J('per_page', { n }) })), String(filters.limit));
    }
    setText(q('key-state'), keySinceMs == null ? J('key_unavailable') : J('key_since', { since: minuteWhen(keySinceMs) }));
    patchHtml(q('gone'), filters.bridgeId && !source() ? `<tf-alert tone="warning" title="${escapeAttr(J('bridge_gone_title'))}" message="${escapeAttr(J('bridge_gone_text'))}"></tf-alert>` : '');
  }

  function paintResult() {
    const src = source();
    setText(q('lead'), src ? J('lead', { name: src.name, backend: backendName(src.backend) }) : J('lead_none'));
    const rows = answer?.rows || [];
    const missing = answer?.nodesMissing || [];
    // A node without an id stands for "which nodes there are is not known".
    const named = missing.filter((n) => n.nodeId).map((n) => ctx.nodeName(n.nodeId, n.nodeLabel));
    const reasons = missing.map((n) => J(`missing.${n.reason || 'no_answer'}`, { node: n.nodeId ? ctx.nodeName(n.nodeId, n.nodeLabel) : '' }));
    const after = missing.every((n) => PASSING_REASONS.has(n.reason || 'no_answer')) ? 'missing_rows' : 'missing_rows_other';
    patchHtml(q('missing'), missing.length
      ? `<tf-alert tone="warning" title="${escapeAttr(named.length ? J('missing_title', { nodes: named.join(', ') }) : J('missing_title_unknown'))}" message="${escapeAttr(`${reasons.join(' ')} ${J(after)}`)}"></tf-alert>`
      : '');
    const chips = [];
    if (answer) {
      chips.push(['neutral', 'clock', J('range_chip', { from: minuteWhen(answer.fromMs), to: minuteWhen(answer.toMs) })]);
      if (answer.backend === 'sqlite') {
        const answered = (answer.nodesAnswered || []).length;
        chips.push([missing.length ? 'warn' : 'success', missing.length ? 'alert' : 'check', J('nodes_chip', { answered: fmtCount(answered), total: fmtCount(answered + missing.length) })]);
      } else chips.push(['success', 'check', J('data_from_pg')]);
      if (filters.correlationId.trim()) {
        const topics = new Set(rows.map((r) => r.topic)).size;
        chips.push(['info', 'branch', J('trace_chip', { rows: fmtCount(rows.length), n: rows.length, topics: fmtCount(topics), t: topics })]);
      }
      if (answer.duplicatesRemoved > 0) chips.push(['neutral', 'layers', J('duplicates', { count: fmtCount(answer.duplicatesRemoved), n: answer.duplicatesRemoved })]);
    }
    const host = q('chips');
    patchHtml(host, chips.map(([tone, icon]) => `<tf-chip size="sm" variant="outline" status="${tone}" icon="${icon}"></tf-chip>`).join(''));
    chips.forEach(([, , label], i) => setAttr(host.children[i], 'label', label));

    const table = q('table');
    table.hidden = !rows.length;
    setRowsIfChanged(table, rows.map((r) => ({
      time: escapeHtml(when(r.publishedAtMs)),
      // Where the time has no column of its own it stands under the topic.
      topic: `<div class="tf-table__cell-title tb-journal-topic">${escapeHtml(r.topic)}</div><div class="tf-table__cell-sub tb-journal-when">${escapeHtml(when(r.publishedAtMs))}</div>`,
      partition: fmtCount(r.partition),
      offset: fmtCount(r.offset),
      producer: senderCell(r),
      size: fmtBytes(r.sizeBytes),
      node: `<div class="tb-journal-node">${escapeHtml(ctx.listNodeName(r.loggedBy, r.nodeLabel))}</div>`,
      _key: rowKey(r),
      _state: r.payloadState,
      _when: when(r.publishedAtMs),
      _offset: fmtCount(r.offset),
    })));
    let empty = '';
    if (deniedTopic) empty = `<tf-alert tone="warning" title="${escapeAttr(J('topic_denied_title', { topic: deniedTopic }))}" message="${escapeAttr(J('topic_denied_text'))}"></tf-alert><tf-button variant="secondary" icon="layers" data-role="all-topics">${escapeHtml(J('all_topics'))}</tf-button>`;
    else if (failure) empty = `<tf-alert tone="error" message="${escapeAttr(ctx.describeError(failure))}"></tf-alert>`;
    else if (!filters.bridgeId) empty = `<tf-empty-state icon="database" title="${escapeAttr(J('choose_title'))}" message="${escapeAttr(J('choose_text'))}"></tf-empty-state>`;
    else if (loading && !answer) empty = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
    else if (answer && !rows.length) empty = `<tf-empty-state icon="database" title="${escapeAttr(J('empty_title'))}" message="${escapeAttr(J('empty_text'))}"></tf-empty-state>`;
    if (patchHtml(q('empty'), empty)) {
      q('empty').querySelector('[data-role="all-topics"]')?.addEventListener('click', () => {
        filters.topic = '';
        sync();
        syncControls();
        search();
      });
    }
    setText(q('page-note'), rows.length ? J('page_note', { count: fmtCount(rows.length), n: rows.length }) : '');
    setAttr(q('older'), 'disabled', loading || !answer?.older);
    setAttr(q('newer'), 'disabled', loading || !answer?.newer);
  }

  function paint() {
    if (!body) return;
    paintState();
    if (!sources?.length || denied) {
      setText(q('lead'), J('lead_none'));
      return;
    }
    paintFilters();
    paintResult();
  }

  return {
    /** Draws the tab into `el`, loading the journal bridges on the first visit. */
    draw(el) {
      if (body !== el) {
        body = el;
        stale = false;
        patchHtml(el, skeletonHtml());
        wire();
        loadSources();
      } else if (stale || denied) {
        // Rights may have changed, and what was being read when the tab was left is read now.
        stale = false;
        loadSources();
      }
      paint();
    },
    /** "Odśwież": the list of bridges and the first page again. */
    refresh() {
      if (!body) return;
      loadSources();
    },
    /**
     * The tab was left: an answer still on the way is dropped, so it starts no
     * search - reading the journal is audited, and nobody is looking at it.
     */
    deactivate() {
      if (!listing && !loading) return;
      turn += 1;
      sourcesTurn += 1;
      listing = false;
      loading = false;
      stale = true;
    },
    /** Opens the tab on the rows of one topic ("Otwórz dziennik tego topiku"). */
    show({ topic, bridgeId }) {
      wanted = { topic, bridgeId: bridgeId || '' };
      // Rows of another journal or topic go at once: they are not what was asked
      // for, whether the new ones come or not.
      if (wanted.topic !== filters.topic || wanted.bridgeId !== filters.bridgeId) {
        answer = null;
        range = null;
        turn += 1;
        loading = false;
      }
      if (!body) return;
      // A read on the way takes the choice when it lands, so the list is asked once.
      if (listing) paint();
      else loadSources();
    },
  };
}
