// ===== File: modules/tentabus/bridges.js - the Mostki tab (M5-UI-1, mockups x01-*): the list of bridges to outside systems =====
//
// A bridge ("mostek") joins topics to an outside system: Kafka, MQTT or
// RabbitMQ. The list is `BridgeListResponse` (state, address, routes, waiting
// messages, last error per bridge), polled by the shell; the messages per
// second are derived from the counters between two reads (`rateBetween`).
//
// Reading and changing bridges both need `bus.bridge` and the organisation
// Admin role: a reader without them gets no list, no buttons and an
// explanation of what the two things are. "Dodaj mostek" is held back only by
// blockers the server has actually seen (an older node), never by `unchecked`
// ones (the list does not ask nodes; the create does), and by a node with no
// driver for any kind. The shell passes the moves in as `ctx.go`.
//
// Drawn once per state, then painted in place on every poll.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { setAttr, setRowsIfChanged, patchHtml } from '/js/lib/dom-patch.js';
import { T, fmtCount, fmtDayTime, fmtSince } from '/js/modules/tentabus/format.js';
import { TB, kindLabel, addressText, directionOf, DIRECTION_ARROWS, stateTone, stateLabel, filterBridges, BRIDGE_FILTERS, problemBridges, errorText, blockingBlockers, uncheckedBlockers, blockerLine } from '/js/modules/tentabus/bridge-model.js';
import { loadErrorHtml } from '/js/modules/tentabus/overview.js';
import '/js/components/tf-table.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-spinner.js';

const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

const chip = (tone, label) => `<span class="tf-chip tf-chip--outline ${tone}">${escapeHtml(label)}</span>`;

/**
 * What the tab shows: 'loading', 'error:<kind>' (the list could not be read), 'denied' (the reader may not manage
 * bridges: no list, an explanation), 'empty' or 'list'.
 */
export function bridgesMode({ bridges, error, errorKind, denied }) {
  if (denied) return 'denied';
  if (bridges == null) return error ? `error:${errorKind}` : 'loading';
  return bridges.length === 0 ? 'empty' : 'list';
}

/** Why the button cannot add a bridge now, or `null`: `no_driver` (this node has none for any kind) or `blockers`. */
export function addBlocker({ kinds, blockers }) {
  if (!(kinds || []).length) return 'no_driver';
  if (blockingBlockers(blockers).length) return 'blockers';
  return null;
}

function rowOf(b, view) {
  const dir = directionOf(b);
  const tone = stateTone(b.state);
  const since = Number(b.stateSinceMs) > 0 ? TB('list.since', { when: fmtDayTime(b.stateSinceMs, view.nowMs) }) : '';
  const hosting = Number(b.hostingNodes) > 0 ? TB('list.hosting', { count: fmtCount(b.hostingNodes), n: Number(b.hostingNodes) }) : TB('list.hosting_none');
  const rate = view.rates?.get(b.bridgeId);
  const lag = Number(b.lagTotal) || 0;
  const problem = tone === 'err' || tone === 'warn';
  const plain = b.tlsMode === 'off' ? ` ${chip('warn', TB('list.unencrypted'))}` : '';
  const last = b.lastError
    ? `<span class="tb-warn-text">${escapeHtml(errorText(b.lastError.code))}</span><div class="tf-table__cell-sub">${escapeHtml(fmtSince(Number(b.lastError.ms), view.nowMs))}</div>`
    : '<span class="muted">-</span>';
  return {
    name: `<span class="tf-table__cell--mono"><span class="tf-table__cell-title">${escapeHtml(b.name)}</span></span><div class="tf-table__cell-sub">${escapeHtml(kindLabel(b.kind))} · ${escapeHtml(addressText(b))}</div>${plain ? `<div class="tf-table__cell-sub">${plain}</div>` : ''}`,
    direction: dir ? `<span style="white-space:nowrap">${DIRECTION_ARROWS[dir]} ${escapeHtml(TB(`direction.${dir}`))}</span>` : '<span class="muted">-</span>',
    routes: String(Number(b.routesOut) + Number(b.routesIn)),
    state: `${chip(tone, stateLabel(b.state))}<div class="tf-table__cell-sub">${escapeHtml([since, hosting].filter(Boolean).join(' · '))}</div>`,
    rate: b.state === 'running' && rate != null ? escapeHtml(rate < 10 ? rate.toFixed(1).replace('.', ',') : fmtCount(Math.round(rate))) : '-',
    lag: lag ? `<span class="${problem ? 'tb-warn-text' : ''}">${escapeHtml(fmtCount(lag))}</span>` : '0',
    err: last,
    go: '<span class="muted">›</span>',
    _key: b.bridgeId,
    _name: b.name,
  };
}

/** The footer under the table: totals of the rows it shows. */
export function bridgesFooter(rows, rates) {
  let rate = 0;
  for (const b of rows) if (b.state === 'running') rate += rates?.get(b.bridgeId) || 0;
  return { bridges: rows.length, rate: Math.round(rate), waiting: rows.reduce((s, b) => s + (Number(b.lagTotal) || 0), 0) };
}

function loadingHtml() {
  return `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
}

/** What a reader without the right is told: the two things that are needed and where to set them. */
function deniedHtml() {
  const rows = [1, 2, 3].map((n) => `
    <div class="tb-vrow"><div class="tb-vr-label">${escapeHtml(TB(`denied.step${n}_label`))}</div><div><div class="tb-vr-value">${escapeHtml(TB(`denied.step${n}_value`))}</div><div class="tb-vr-hint">${escapeHtml(TB(`denied.step${n}_hint`))}</div></div></div>`).join('');
  return `
    <div class="section-card">
      <tf-empty-state badge icon="lock" title="${escapeAttr(TB('denied.title'))}" message="${escapeAttr(TB('denied.message'))}"></tf-empty-state>
    </div>
    <div class="section-card">
      <div class="section-card-head"><div class="title">${sprite('info')} ${escapeHtml(TB('denied.how'))}</div></div>
      <div class="tb-vrows">${rows}</div>
    </div>`;
}

function whatItDoesHtml() {
  const rows = ['out', 'in', 'access'].map((k) => `
    <div class="tb-vrow"><div class="tb-vr-label">${escapeHtml(TB(`empty.${k}_label`))}</div><div><div class="tb-vr-value">${escapeHtml(TB(`empty.${k}_value`))}</div><div class="tb-vr-hint">${escapeHtml(TB(`empty.${k}_hint`))}</div></div></div>`).join('');
  return `
    <div class="section-card">
      <div class="section-card-head"><div class="title">${sprite('info')} ${escapeHtml(TB('empty.what'))}</div></div>
      <div class="tb-vrows">${rows}</div>
    </div>`;
}

function addButtonHtml(blocker) {
  const title = blocker === 'no_driver' ? TB('list.add_no_driver') : blocker === 'blockers' ? TB('list.add_blocked') : '';
  return `<tf-button variant="primary" icon="plus" data-go="add" data-role="add" ${blocker ? `disabled title="${escapeAttr(title)}"` : ''}>${escapeHtml(TB('list.add'))}</tf-button>`;
}

function emptyHtml() {
  return `
    <div data-role="notice"></div>
    <div data-role="alert"></div>
    <div class="section-card">
      <tf-empty-state badge icon="network" title="${escapeAttr(TB('empty.title'))}" message="${escapeAttr(TB('empty.message'))}">
        <span data-role="add-host"></span>
      </tf-empty-state>
    </div>
    ${whatItDoesHtml()}`;
}

function listHtml() {
  return `
    <div data-role="notice"></div>
    <div data-role="alert"></div>
    <div class="tf-toolbar tb-topics-toolbar">
      <tf-searchbox data-role="search" placeholder="${escapeAttr(TB('list.search'))}" debounce="150"></tf-searchbox>
      <tf-segmented data-role="filter" size="md" value="all"></tf-segmented>
      <span class="tf-toolbar-spacer"></span>
      <span data-role="add-host"></span>
    </div>
    <div class="section-card">
      <div class="section-card-head">
        <div class="title">${sprite('network')} ${escapeHtml(TB('list.title'))} <tf-chip size="sm" variant="outline" status="neutral" data-role="count"></tf-chip></div>
        <div class="actions muted" data-role="row-hint">${escapeHtml(TB('list.row_hint'))}</div>
      </div>
      <tf-table data-role="table">
        <tf-column key="name" label="${escapeAttr(TB('list.col_name'))}" renderer="html"></tf-column>
        <tf-column key="direction" label="${escapeAttr(TB('list.col_direction'))}" renderer="html" hide-below="900"></tf-column>
        <tf-column key="routes" label="${escapeAttr(TB('list.col_routes'))}" align="num" hide-below="700"></tf-column>
        <tf-column key="state" label="${escapeAttr(TB('list.col_state'))}" renderer="html"></tf-column>
        <tf-column key="rate" label="${escapeAttr(TB('list.col_rate'))}" renderer="html" align="num" hide-below="1100"></tf-column>
        <tf-column key="lag" label="${escapeAttr(TB('list.col_lag'))}" renderer="html" align="num" hide-below="900"></tf-column>
        <tf-column key="err" label="${escapeAttr(TB('list.col_error'))}" renderer="html" fill hide-below="1100"></tf-column>
        <tf-column key="go" label="" renderer="html" align="num"></tf-column>
      </tf-table>
      <div class="muted" data-role="no-match" hidden>${escapeHtml(TB('list.no_match'))}</div>
      <div class="tb-table-footer" data-role="footer"></div>
    </div>`;
}

function noticeHtml(notice) {
  return notice ? `<tf-alert tone="${escapeAttr(notice.tone || 'success')}" title="${escapeAttr(notice.title)}" message="${escapeAttr(notice.text || '')}"></tf-alert>` : '';
}

/** The banner over the list: what stops "Dodaj mostek" first, else the bridges that do not work. */
function alertHtml(view, blocker) {
  const nodeName = view.nodeName || ((id) => id);
  if (blocker === 'no_driver') {
    return `<tf-alert tone="info" title="${escapeAttr(TB('list.no_driver_title'))}" message="${escapeAttr(TB('list.no_driver_text'))}"></tf-alert>`;
  }
  if (blocker === 'blockers') {
    const lines = blockingBlockers(view.blockers).map((b) => blockerLine(b, nodeName)).join(' ');
    return `<tf-alert tone="warning" title="${escapeAttr(TB('list.blocked_title'))}" message="${escapeAttr(`${lines} ${TB('list.blocked_text')}`)}"></tf-alert>`;
  }
  const bad = problemBridges(view.bridges);
  if (bad.length) {
    const lines = bad.map((b) => TB('list.problem_line', { name: b.name, state: stateLabel(b.state) })).join(' ');
    return `<tf-alert tone="warning" title="${escapeAttr(TB('list.problems_title', { count: fmtCount(bad.length), n: bad.length }))}" message="${escapeAttr(lines)}"></tf-alert>`;
  }
  const unchecked = uncheckedBlockers(view.blockers);
  if (unchecked.length && view.bridges?.length === 0) {
    return `<tf-alert tone="info" title="${escapeAttr(TB('list.unchecked_title'))}" message="${escapeAttr(unchecked.map((b) => blockerLine(b, nodeName)).join(' '))}"></tf-alert>`;
  }
  return '';
}

/**
 * Draws or repaints the tab from `ctx.view()` = `{ bridges, blockers, kinds,
 * error, errorKind, denied, rates, notice, nodeName, instanceLabel, nowMs }`
 * (`bridges` is `null` until the list answered). `ctx.go(action)`:
 * `{ kind: 'open', name }`, `{ kind: 'add' }`, `{ kind: 'retry' }`,
 * `{ kind: 'permissions' }`. The filter and the search survive a repaint.
 */
export function drawBridges(body, ctx) {
  const view = ctx.view();
  const mode = bridgesMode(view);
  if (body.__tbMode !== mode) {
    body.__tbMode = mode;
    if (mode === 'loading') patchHtml(body, loadingHtml());
    else if (mode.startsWith('error:')) patchHtml(body, loadErrorHtml({ kind: view.errorKind, instanceLabel: view.instanceLabel, titleKey: 'shell.tabs.bridges' }));
    else if (mode === 'denied') patchHtml(body, deniedHtml());
    else if (mode === 'empty') patchHtml(body, emptyHtml());
    else {
      patchHtml(body, listHtml());
      body.__tbFilter = body.__tbFilter || 'all';
      body.__tbQuery = body.__tbQuery || '';
      const table = body.querySelector('[data-role="table"]');
      table.addEventListener('row-click', (e) => ctx.go({ kind: 'open', name: e.detail.row._name }));
      body.querySelector('[data-role="filter"]').addEventListener('change', (e) => { body.__tbFilter = e.detail?.value || 'all'; paintList(body, ctx.view()); });
      const search = body.querySelector('[data-role="search"]');
      search.value = body.__tbQuery;
      search.addEventListener('search', (e) => { body.__tbQuery = e.detail?.value || ''; paintList(body, ctx.view()); });
    }
    if (!body.__tbWired) {
      body.__tbWired = true;
      body.addEventListener('click', (e) => {
        const el = e.target.closest('[data-go]');
        if (!el || !body.contains(el) || el.hasAttribute('disabled')) return;
        if (el.dataset.go === 'add') ctx.go({ kind: 'add' });
        else if (el.dataset.go === 'retry') ctx.go({ kind: 'retry' });
      });
    }
  }
  if (mode === 'empty' || mode === 'list') paintShared(body, view);
  if (mode === 'list') paintList(body, view);
}

// The notice, the banner and the add button: slots that exist in the empty and the list state alike.
function paintShared(body, view) {
  const blocker = addBlocker(view);
  patchHtml(body.querySelector('[data-role="notice"]'), noticeHtml(view.notice));
  patchHtml(body.querySelector('[data-role="alert"]'), alertHtml(view, blocker) ? `<div class="tb-bridges-alert">${alertHtml(view, blocker)}</div>` : '');
  patchHtml(body.querySelector('[data-role="add-host"]'), addButtonHtml(blocker));
}

function paintList(body, view) {
  const { rows, counts } = filterBridges(view.bridges, { filter: body.__tbFilter, query: body.__tbQuery });
  const seg = body.querySelector('[data-role="filter"]');
  const countsSig = JSON.stringify(counts);
  if (seg.__tbCounts !== countsSig) {
    seg.__tbCounts = countsSig;
    seg.setOptions(BRIDGE_FILTERS.map((f) => ({ value: f, label: `${TB(`list.filter_${f}`)} ${fmtCount(counts[f])}` })), body.__tbFilter);
  }
  setAttr(body.querySelector('[data-role="count"]'), 'label', fmtCount(rows.length));
  const table = body.querySelector('[data-role="table"]');
  const next = rows.map((b) => rowOf(b, view));
  setRowsIfChanged(table, next);
  table.hidden = next.length === 0;
  body.querySelector('[data-role="no-match"]').hidden = next.length > 0;
  body.querySelector('[data-role="row-hint"]').hidden = next.length === 0;
  const f = bridgesFooter(rows, view.rates);
  const footer = body.querySelector('[data-role="footer"]');
  footer.hidden = next.length === 0;
  const html = [
    TB('list.footer_bridges', { count: `<b>${escapeHtml(fmtCount(f.bridges))}</b>`, n: f.bridges }),
    TB('list.footer_rate', { count: `<b>${escapeHtml(fmtCount(f.rate))}</b>`, n: f.rate }),
    TB('list.footer_waiting', { count: `<b>${escapeHtml(fmtCount(f.waiting))}</b>` }),
  ].map((part) => `<span>${part}</span>`).join('');
  patchHtml(footer, html);
}
