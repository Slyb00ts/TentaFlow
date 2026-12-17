// ===== File: modules/tentabus/stats.js - the Statystyki tab: period and filters, two charts, the table of the chosen kind =====
//
// The answer on screen comes from the statistics stream while the period ends
// now and "Na żywo" is on, and from one query otherwise. The skeleton is built
// once; every answer is painted into it: chips by attribute, chart lines in
// place, table cells recycled. Only the reader's own change of kind or split
// rebuilds the table's columns, and only a change of the lines rebuilds a chart.

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { setAttr, setText, patchHtml, setRowsIfChanged, setClass } from '/js/lib/dom-patch.js';
import { T, fmtCount } from '/js/modules/tentabus/format.js';
import {
  PERIODS, KINDS, DEFAULT_PERIOD, DEFAULT_KIND, MAX_CHART_ROWS, isLivePeriod, kindOf, rangeOf, scopeOf, subjectKey, rowName,
  sortedRows, matchesSearch, totalsOf, coverageOf, chartSeries, fmtLatency, fmtSizes, meanAboveMax, stamp, withoutInternal,
  isChosen, chosenRows, foldChosen, splitChosen, sourceKey,
} from '/js/modules/tentabus/stats-model.js';
import { STREAM_INTERVAL_MS } from '/js/modules/tentabus/stats-stream.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-select.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-input.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-table.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-stream-chart.js';

const S = (key, params) => T(`stats.${key}`, params);
const sprite = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;

function skeletonHtml() {
  return `
    <div class="tb-stats">
      <div class="stack" data-role="alerts"></div>
      <div class="section-card tb-stats-filters">
        <div class="tf-toolbar">
          <span class="tb-stats-field"><span class="tb-stats-label">${escapeHtml(S('period'))}</span>
            <tf-segmented data-role="period" value="${DEFAULT_PERIOD}">${PERIODS.map((p) => `<option value="${p.id}">${escapeHtml(S(`periods.${p.id}`))}</option>`).join('')}</tf-segmented></span>
          <span class="tb-stats-field"><span class="tb-stats-label">${escapeHtml(S('kind'))}</span><tf-select data-role="kind"></tf-select></span>
          <span class="tb-stats-field"><span class="tb-stats-label">${escapeHtml(S('node'))}</span><tf-select data-role="node"></tf-select></span>
          <tf-checkbox data-role="split" label="${escapeAttr(S('split'))}"></tf-checkbox>
          <span class="tf-toolbar-spacer"></span>
          <tf-toggle data-role="live" label="${escapeAttr(S('live'))}" checked></tf-toggle>
        </div>
        <div class="tf-toolbar" data-role="range" hidden>
          <tf-input type="datetime-local" data-role="from" label="${escapeAttr(S('from'))}"></tf-input>
          <tf-input type="datetime-local" data-role="to" label="${escapeAttr(S('to'))}"></tf-input>
          <tf-button variant="secondary" icon="search" data-role="apply">${escapeHtml(S('show'))}</tf-button>
          <span class="tb-stats-note" data-role="range-note" hidden>${escapeHtml(S('range_invalid'))}</span>
        </div>
      </div>
      <div class="tb-stats-meta">
        <span class="tb-stats-chips" data-role="chips"></span>
        <span class="tb-stats-note" data-role="refreshed"></span>
        <span class="tf-toolbar-spacer"></span>
        <tf-button variant="secondary" size="sm" icon="download" data-role="csv" disabled>${escapeHtml(S('csv.button'))}</tf-button>
        <tf-button variant="secondary" size="sm" icon="settings" data-role="settings" hidden>${escapeHtml(S('settings.button'))}</tf-button>
      </div>
      <div class="tb-stats-charts">
        ${['rate', 'p95'].map((id) => `
          <div class="section-card">
            <div class="section-card-head">
              <div class="title">${sprite(id === 'rate' ? 'activity' : 'clock')} <span data-role="${id}-title"></span></div>
              <div class="actions"><span class="tb-stats-note" data-role="${id}-note"></span></div>
            </div>
            <tf-stream-chart data-role="${id}"></tf-stream-chart>
          </div>`).join('')}
      </div>
      <div class="section-card">
        <div class="section-card-head">
          <div class="title"><span data-role="table-icon"></span> <span data-role="table-title"></span> <tf-chip size="sm" variant="outline" data-role="count"></tf-chip></div>
        </div>
        <div class="tf-toolbar" data-role="flowpick" hidden>
          <span class="tb-stats-field"><span class="tb-stats-label">${escapeHtml(S('flow'))}</span><tf-select data-role="flow"></tf-select></span>
          <span class="tf-toolbar-spacer"></span>
          <span class="tb-stats-note">${escapeHtml(S('flow_note'))}</span>
        </div>
        <div class="tf-toolbar">
          <tf-input type="search" data-role="search" placeholder="${escapeAttr(S('search'))}" aria-label="${escapeAttr(S('search'))}"></tf-input>
          <span class="tf-toolbar-spacer"></span>
          <span class="tb-stats-note" data-role="chosen-note"></span>
          <tf-button variant="ghost" size="sm" icon="x" data-role="unchoose" hidden>${escapeHtml(S('chart.clear'))}</tf-button>
        </div>
        <tf-table data-role="table" class="tb-stats-table" variant="flush" sortable></tf-table>
        <div data-role="state"></div>
        <div class="tb-stats-note" data-role="foot"></div>
        <div class="tb-stats-note" data-role="sizes"></div>
      </div>
      <tf-alert tone="info" message="${escapeAttr(S('about'))}"></tf-alert>
    </div>`;
}

const toLocalInput = (ms) => stamp(ms).replace(' ', 'T');
const clockTime = (ms) => new Intl.DateTimeFormat(I18n.getLanguage(), { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false }).format(new Date(ms));

/** The tab of one mounted screen. `ctx` gives the transport and the names the answer does not carry. */
export function createStatsView(ctx) {
  // `chosen`: the rows picked for the chart, `{ kind, subject, nodeId? }`; none = the busiest.
  const filters = { period: DEFAULT_PERIOD, fromMs: null, toMs: null, kind: DEFAULT_KIND, node: '', split: false, live: true, flowId: '', search: '', chosen: [] };
  let body = null;
  let active = false;
  let answer = null;
  let failure = null;
  let loading = false;
  let refreshedAt = 0;
  let turn = 0;
  let flows = [];
  /** Lines of the chosen rows split by node that did not fit on the chart. */
  let chartCut = 0;
  /** What reading the list of flows said about itself: `{ error, missing, coverage }`. */
  let flowListing = null;
  /** A question is being put together: events still answer the previous one. */
  let asking = false;
  const nodesSeen = new Map();

  const q = (role) => body?.querySelector(`[data-role="${role}"]`);
  const following = () => filters.live && isLivePeriod(filters.period);
  const needsFlow = () => filters.kind === 'step' && !filters.flowId;

  function liveQuestion() {
    if (!active || !following() || needsFlow()) return null;
    return { scope: scopeOf(filters), windowMs: PERIODS.find((p) => p.id === filters.period).ms };
  }

  /** The flows that ran in the period: the choice of "Kroki przepływu". */
  async function loadFlows(range, mine) {
    const listed = await ctx.query(scopeOf({ ...filters, kind: 'flow', split: false }, { series: false }), range.fromMs, range.toMs);
    if (mine !== turn) return false;
    flowListing = { error: listed.error || null, missing: listed.nodesMissing || [], coverage: coverageOf(listed) };
    const byId = new Map();
    for (const row of listed.rows || []) {
      const id = row.subject?.[0];
      if (!id || id === '__other') continue;
      const held = byId.get(id) || { id, name: row.label || id, calls: 0 };
      held.calls += row.calls;
      byId.set(id, held);
    }
    flows = [...byId.values()].sort((a, b) => b.calls - a.calls || a.name.localeCompare(b.name));
    return true;
  }

  /**
   * Asks again for what the filters say: through the stream when it follows the
   * clock, by one query otherwise. The stream is told its question once.
   * `keep` leaves the figures on screen until the new ones are in.
   */
  async function load({ keep = false } = {}) {
    if (!active) return;
    const mine = ++turn;
    if (!keep) { answer = null; refreshedAt = 0; flowListing = null; }
    failure = null;
    asking = true;
    const range = rangeOf(filters, Date.now());
    if (!range) { asking = false; loading = false; ctx.setLive(null); paint(); return; }
    loading = true;
    paint();
    try {
      if (filters.kind === 'step' && !(await loadFlows(range, mine))) return;
      asking = false;
      if (needsFlow()) { ctx.setLive(null); loading = false; paint(); return; }
      if (following()) { ctx.setLive(liveQuestion()); paint(); return; }
      ctx.setLive(null);
      const next = await ctx.query(scopeOf(filters), range.fromMs, range.toMs);
      if (mine !== turn) return;
      take(next, Date.now());
    } catch (err) {
      if (mine !== turn) return;
      asking = false;
      ctx.setLive(null);
      failure = err;
      loading = false;
      paint();
    }
  }

  function take(next, atMs) {
    answer = next;
    failure = null;
    loading = false;
    refreshedAt = atMs;
    if (filters.split && filters.chosen.length) {
      const split = splitChosen(filters.chosen, sortedRows(next));
      filters.chosen = split.chosen;
      // Said until the reader chooses again: the next answers find the lines already named.
      if (split.dropped) chartCut = split.dropped;
    }
    for (const n of [...(next.nodesAnswered || []), ...(next.nodesMissing || [])]) {
      if (n.nodeId) nodesSeen.set(n.nodeId, n.nodeLabel || '');
    }
    paint();
  }

  function onFilter(change, how) {
    if ('chosen' in change || 'split' in change) chartCut = 0;
    Object.assign(filters, change);
    load(how);
  }

  /** Puts a row on the chart or takes it off; the chart is asked for exactly the chosen rows. */
  function choose(key) {
    const row = (answer?.rows || []).find((r) => subjectKey(r.kind, r.subject, r.nodeId) === key);
    if (!row) return;
    const held = filters.chosen.filter((c) => !isChosen(row, [c]));
    if (held.length === filters.chosen.length) {
      if (held.length >= MAX_CHART_ROWS) { toast(S('chart.full', { max: MAX_CHART_ROWS }), 'error'); return; }
      held.push({ kind: row.kind, subject: row.subject, ...(row.nodeId ? { nodeId: row.nodeId } : {}) });
    }
    onFilter({ chosen: held }, { keep: true });
  }

  function wire() {
    q('period').addEventListener('change', (e) => {
      const period = e.detail?.value;
      if (!period || period === filters.period) return;
      if (period === 'range') {
        const now = Date.now();
        const from = filters.fromMs ?? now - 3_600_000;
        const to = filters.toMs ?? now;
        q('from').value = toLocalInput(from);
        q('to').value = toLocalInput(to);
        onFilter({ period, fromMs: from, toMs: to });
      } else onFilter({ period });
    });
    q('apply').addEventListener('click', () => onFilter({ fromMs: new Date(q('from').value).getTime(), toMs: new Date(q('to').value).getTime() }));
    q('kind').addEventListener('change', (e) => { if (e.detail?.value && e.detail.value !== filters.kind) onFilter({ kind: e.detail.value, chosen: [], search: '' }); });
    q('node').addEventListener('change', (e) => {
      const node = e.detail?.value || '';
      // A row chosen on a node that is filtered away stays chosen, on the node shown.
      if (node !== filters.node) onFilter({ node, chosen: foldChosen(filters.chosen, (id) => !node || id === node) });
    });
    q('flow').addEventListener('change', (e) => { const flowId = e.detail?.value || ''; if (flowId && flowId !== filters.flowId) onFilter({ flowId, chosen: [] }); });
    q('search').addEventListener('input', () => { filters.search = q('search').value || ''; paint(); });
    q('unchoose').addEventListener('click', () => onFilter({ chosen: [] }, { keep: true }));
    const table = q('table');
    table.rowActionsKey = (row) => `${row._key}|${row._chosen}`;
    table.rowActions = (row, idx, currentRow) => {
      if (row._key === 'total') return null;
      const b = document.createElement('tf-button');
      b.setAttribute('variant', row._chosen ? 'secondary' : 'ghost');
      b.setAttribute('size', 'sm');
      b.setAttribute('icon', row._chosen ? 'check' : 'activity');
      // Icon only: the column must leave the figures beside it on screen.
      const what = S(row._chosen ? 'chart.remove_row' : 'chart.add_row', { name: row._label });
      b.setAttribute('aria-label', what);
      b.setAttribute('title', what);
      b.addEventListener('click', (ev) => { ev.stopPropagation(); choose((currentRow?.() ?? row)._key); });
      return b;
    };
    q('split').addEventListener('change', (e) => { const split = Boolean(e.detail?.checked ?? e.target.checked); if (split !== filters.split) onFilter({ split, chosen: split ? filters.chosen : foldChosen(filters.chosen) }); });
    q('live').addEventListener('change', (e) => { const live = Boolean(e.detail?.checked ?? e.target.checked); if (live !== filters.live) onFilter({ live }); });
    q('csv').addEventListener('click', () => {
      if (answer) ctx.openCsv({ answer: { ...answer, rows: shownRows() }, filters: { ...filters } });
    });
    q('settings').addEventListener('click', () => ctx.openSettings());
  }

  function paintFilters(view) {
    const kind = q('kind');
    if (!kind.__tbFilled) {
      kind.__tbFilled = true;
      kind.setOptions(KINDS.map((k) => ({ value: k.id, label: S(`kinds.${k.id}`) })), filters.kind);
    }
    for (const n of view.knownNodes) if (n.nodeId && !nodesSeen.has(n.nodeId)) nodesSeen.set(n.nodeId, n.label);
    // Named anew on every paint: a label another node turns out to share gets the short id.
    const nodes = [...nodesSeen].map(([id, label]) => [id, ctx.nodeName(id, label)]).sort((a, b) => a[1].localeCompare(b[1]));
    const node = q('node');
    const sig = JSON.stringify(nodes);
    if (node.__tbSig !== sig) {
      node.__tbSig = sig;
      node.setOptions([{ value: '', label: S('all_nodes') }, ...nodes.map(([value, label]) => ({ value, label }))], filters.node);
    }
    const live = q('live');
    setAttr(live, 'disabled', !isLivePeriod(filters.period));
    // The switch shows what the screen does, not what it would do for another period.
    if (live.checked !== following()) live.checked = following();
    const search = q('search');
    if ((search.value || '') !== filters.search) search.value = filters.search;
    q('range').hidden = filters.period !== 'range';
    q('range-note').hidden = filters.period !== 'range' || rangeOf(filters, Date.now()) != null;
    q('flowpick').hidden = filters.kind !== 'step' || (flows.length === 0 && !filters.flowId);
    const flow = q('flow');
    const options = flows.map((f) => ({ value: f.id, label: f.name }));
    if (!filters.flowId) options.unshift({ value: '', label: S('flow_choose') });
    else if (!flows.some((f) => f.id === filters.flowId)) options.unshift({ value: filters.flowId, label: filters.flowId });
    const flowSig = JSON.stringify(options);
    if (flow.__tbSig !== flowSig) {
      flow.__tbSig = flowSig;
      flow.setOptions(options, filters.flowId);
    } else if (flow.value !== filters.flowId) flow.value = filters.flowId;
    const note = filters.chosen.length ? S('chart.chosen', { count: fmtCount(filters.chosen.length), n: filters.chosen.length }) : S('chart.busiest');
    setText(q('chosen-note'), chartCut ? `${note} ${S('chart.cut', { count: fmtCount(chartCut), n: chartCut, max: MAX_CHART_ROWS })}` : note);
    q('unchoose').hidden = !filters.chosen.length;
  }

  /** The stream that answers the live question stopped for good: a server older than the page. */
  const streamEnded = (view) => following() && Boolean(view.outdated);

  function paintAlerts(view) {
    const out = [];
    const alert = (tone, title, message) => out.push(`<tf-alert tone="${tone}" title="${escapeAttr(title)}" message="${escapeAttr(message)}"></tf-alert>`);
    if (streamEnded(view)) alert('error', T('shell.status_outdated'), T('shell.error.outdated'));
    if (failure) alert('error', S('error.request_title'), ctx.describeError(failure));
    const listing = filters.kind === 'step' ? flowListing : null;
    const error = answer?.error || listing?.error;
    if (error) alert('error', S(`error.${error}_title`), S(`error.${error}`));
    // Before a flow is chosen there is no answer, only what the list of flows said.
    const coverage = answer ? coverageOf(answer) : listing?.coverage;
    if (coverage) {
      const since = { since: stamp(coverage.sinceMs) };
      const key = coverage.none ? 'none' : 'partial';
      alert(coverage.none ? 'warning' : 'info', S(`retention.${key}_title`, since), S(`retention.${key}_text`, since));
    }
    const missing = answer?.nodesMissing || [];
    // The list of flows and the steps are two questions: each says which nodes it lacks.
    if (listing?.missing.length && !listing.error) {
      alert('warning', S('flows_partial_title'), S('flows_partial_text', { nodes: listing.missing.map((n) => ctx.nodeName(n.nodeId, n.nodeLabel)).join(', ') }));
    }
    if (missing.length && !answer?.error) {
      const reasons = missing.map((n) => `${ctx.nodeName(n.nodeId, n.nodeLabel)}: ${S(`node_missing.${n.reason || 'unreachable'}`)}`);
      const title = filters.kind === 'step' ? 'steps_missing_title' : 'missing_title';
      alert('warning', S(title, { count: fmtCount(missing.length), n: missing.length }), [...reasons, S('missing_text')].join(' '));
    }
    if (answer?.history === 'shared_unavailable' || answer?.history === 'shared_slow') alert('warning', S(`history.${answer.history}`), '');
    // The table is complete; the chart was left out rather than drawn from other rows.
    if (answer?.seriesError) alert('warning', S(`history.${answer.seriesError}_title`), S(`history.${answer.seriesError}`));
    if ((answer?.alarms || []).length) {
      const lines = answer.alarms.map((a) => `${ctx.nodeName(a.nodeId, a.nodeLabel)}: ${ctx.alarmText(a)}`);
      alert('warning', S('alarms_title'), lines.join('; '));
    }
    if (answer && answer.topicsVisible < answer.topicsTotal) {
      alert('info', S('partial_title', { visible: fmtCount(answer.topicsVisible), total: fmtCount(answer.topicsTotal), n: answer.topicsTotal }), S('partial_text'));
    }
    patchHtml(q('alerts'), out.join(''));
  }

  function paintMeta(view) {
    const chips = [];
    const chip = (status, icon, label) => chips.push(`<tf-chip size="sm" variant="outline" status="${status}"${icon ? ` icon="${icon}"` : ''} label="${escapeAttr(label)}"></tf-chip>`);
    if (answer) {
      chip('neutral', 'clock', S('range_chip', { from: stamp(answer.fromMs), to: stamp(answer.toMs) }));
      const answered = (answer.nodesAnswered || []).length;
      const total = answered + (answer.nodesMissing || []).length;
      if (total > 0 && (answer.nodesMissing || []).length === 0) chip('ok', 'check', S('nodes_all', { count: fmtCount(total), n: total }));
      else if (total > 0) chip('warn', 'alert', S('nodes_partial', { count: fmtCount(answered), total: fmtCount(total), n: total }));
      if (answer.resolutionMs > 0) chip('neutral', '', S('resolution', { span: ctx.span(answer.resolutionMs) }));
      chip('neutral', '', S(sourceKey(answer)));
    }
    patchHtml(q('chips'), chips.join(''));
    setText(q('refreshed'), refreshedAt ? S('refreshed', { time: clockTime(refreshedAt) }) : '');
    q('settings').hidden = !view.canSeeSettings;
    setAttr(q('csv'), 'disabled', !shownRows().length);
  }

  /** The rows of the answer the table shows: those the search finds. */
  function shownRows() {
    const names = ctx.view().names;
    return sortedRows(answer).filter((r) => matchesSearch(r, names, filters.search, I18n.getLanguage()));
  }

  function paintCharts(view, rows) {
    const lines = {};
    for (const id of ['rate', 'p95']) lines[id] = answer ? chartSeries(answer, id, { names: view.names, nodeName: ctx.nodeName, rows }) : [];
    for (const id of ['rate', 'p95']) {
      const chart = q(id);
      setText(q(`${id}-title`), id === 'rate' ? S(`rate_title.${filters.kind}`) : S('p95_title'));
      setText(q(`${id}-note`), id === 'p95' ? S('p95_note') : following() ? S('live_note', { span: ctx.span(STREAM_INTERVAL_MS) }) : '');
      const series = lines[id];
      const span = answer ? Math.round((answer.toMs - answer.fromMs) / 1000) : 0;
      // A new set of lines, a new window or a new scale of time is another chart; anything else moves the lines.
      const sig = JSON.stringify([span, series.map((s) => [s.id, s.name, s.tone])]);
      if (chart.__tbSig !== sig) {
        chart.__tbSig = sig;
        chart.height = 150;
        chart.fill = false;
        if (span > 0) chart.window = span;
        chart.legend = { position: 'bottom', alignment: 'start' };
        chart.tooltip = { valueFormat: (v) => (id === 'rate' ? `${new Intl.NumberFormat(I18n.getLanguage(), { maximumFractionDigits: 2 }).format(v)} /s` : fmtLatency(v * 1000, I18n.getLanguage())) };
        chart.yAxis = { min: 0, ticks: 4, format: (v) => new Intl.NumberFormat(I18n.getLanguage(), { maximumFractionDigits: 2 }).format(v) };
        chart.xAxis = {
          endMs: answer ? answer.toMs : null,
          ticks: 5,
          // Seconds back from the right edge, shown as the time of day (or the date over days).
          format: (secs) => {
            const at = Number(chart.xAxis?.endMs ?? chart.__tbEnd) + secs * 1000;
            return new Intl.DateTimeFormat(I18n.getLanguage(), span > 2 * 86_400 ? { day: '2-digit', month: '2-digit' } : { hour: '2-digit', minute: '2-digit', hour12: false }).format(new Date(at));
          },
        };
        chart.__tbEnd = answer ? answer.toMs : 0;
        chart.series = series;
      } else if (answer) {
        chart.__tbEnd = answer.toMs;
        chart.replace(new Map(series.map((s) => [s.id, s.points])), answer.toMs);
      }
    }
    return lines.rate.length ? lines.rate : lines.p95;
  }

  function columnsHtml() {
    const col = (key, label, extra = '') => `<tf-column key="${key}" label="${escapeAttr(label)}" sortable ${extra}></tf-column>`;
    const num = 'align="num"';
    const flowLike = filters.kind === 'flow' || filters.kind === 'step';
    return [
      col('name', S(`name_col.${filters.kind}`), 'renderer="html" fill'),
      filters.split ? col('node', S('node')) : '',
      col('calls', S(`calls_col.${filters.kind}`), num),
      flowLike ? '' : col('records', S('col.records'), `${num} priority="low"`),
      col('errors', S('col.errors'), num),
      col('size', S('col.size'), `${num} hide-below="900"`),
      col('p50', S('col.p50'), `${num} hide-below="900"`),
      col('p95', S('col.p95'), `${num} priority="low"`),
      col('max', S('col.max'), `${num} hide-below="640"`),
    ].join('');
  }

  function tableRows(view, rows, lines) {
    const lang = I18n.getLanguage();
    const tone = new Map(lines.map((s) => [s.id, s.tone]));
    const incomplete = !filters.node && (answer?.nodesMissing || []).length > 0;
    const out = rows.map((r) => {
      const key = subjectKey(r.kind, r.subject, r.nodeId);
      const { name, sub, tag } = rowName(r, view.names);
      const swatch = tone.get(key);
      const chips = [tag, incomplete ? S('incomplete') : ''].filter(Boolean)
        .map((text) => `<span class="tf-chip tf-chip--outline ${text === tag ? 'info' : 'warn'}">${escapeHtml(text)}</span>`).join('');
      return {
        _key: key,
        _chosen: isChosen(r, filters.chosen),
        _label: name,
        name: {
          value: name,
          display: `<div class="tf-table__cell-row"><span class="tf-table__swatch${swatch ? ` tf-table__swatch--tone-${swatch}` : ''}"></span><span class="tf-table__cell-title">${escapeHtml(name)}</span>${chips}</div>${sub ? `<div class="tf-table__cell-sub">${escapeHtml(sub)}</div>` : ''}`,
        },
        node: r.nodeId ? ctx.nodeName(r.nodeId) : '',
        calls: { value: r.calls, display: fmtCount(r.calls) },
        records: { value: r.records, display: fmtCount(r.records) },
        errors: { value: r.errors, display: fmtCount(r.errors) },
        size: { value: r.sizeAvg ?? null, display: fmtSizes(r.sizeAvg, r.sizeMax, lang) },
        p50: { value: r.durP50Us ?? null, display: fmtLatency(r.durP50Us, lang) },
        p95: { value: r.durP95Us ?? null, display: fmtLatency(r.durP95Us, lang) },
        max: { value: r.durMaxUs ?? null, display: fmtLatency(r.durMaxUs, lang) },
      };
    });
    if (out.length > 1) {
      const totals = totalsOf(rows);
      out.push({
        _key: 'total',
        _pinned: true,
        _class: 'tf-table__total',
        name: { value: '', display: `<div class="tf-table__cell-row"><span class="tf-table__swatch"></span><span class="tf-table__cell-title">${escapeHtml(S(filters.search.trim() ? 'total_shown' : 'total'))}</span></div>` },
        node: '',
        calls: { value: totals.calls, display: fmtCount(totals.calls) },
        records: { value: totals.records, display: fmtCount(totals.records) },
        errors: { value: totals.errors, display: fmtCount(totals.errors) },
        size: '', p50: '', p95: '', max: '',
      });
    }
    return out;
  }

  /**
   * The flow whose steps the table shows, named as the answer names it: the
   * name its rows carry, or the id when the server left the name out (the
   * caller may not see it now). Without rows, as the list of flows of this
   * period names it, which the choice above shows anyway; never by a name an
   * earlier answer gave.
   */
  function stepsFlowName() {
    const rows = answer?.rows || [];
    if (rows.length) return rows.find((r) => r.label)?.label || filters.flowId;
    return flows.find((f) => f.id === filters.flowId)?.name || filters.flowId;
  }

  /** No flow to choose: said only as far as the list of flows reaches. */
  function noFlowsHtml() {
    const { coverage, missing } = flowListing;
    const empty = (icon, title, message) => `<tf-empty-state icon="${icon}" title="${escapeAttr(title)}"${message ? ` message="${escapeAttr(message)}"` : ''}></tf-empty-state>`;
    if (coverage?.none) return empty('clock', S('retention.none_title', { since: stamp(coverage.sinceMs) }));
    if (coverage || missing.length) return empty('flow', S('no_flows_partial_title'), S('no_flows_partial'));
    return empty('flow', S('empty_title'), S('no_flows'));
  }

  function paintTable(view, rows, lines) {
    patchHtml(q('table-icon'), sprite(kindOf(filters.kind).icon));
    setText(q('table-title'), filters.kind === 'step' && filters.flowId ? S('steps_title', { name: stepsFlowName() }) : S(`kinds.${filters.kind}`));
    setAttr(q('count'), 'label', fmtCount(rows.length));
    const table = q('table');
    const columns = `${filters.kind}|${filters.split}|${I18n.getLanguage()}`;
    if (table.__tbColumns !== columns) {
      table.__tbColumns = columns;
      table.__tfRowsSig = null;
      table.setAttribute('actions-label', S('chart.column'));
      table.innerHTML = columnsHtml();
    }
    setRowsIfChanged(table, tableRows(view, rows, lines));
    table.hidden = rows.length === 0;
    let state = '';
    // No answer is coming for the live question: nothing is being waited for.
    if (loading && !streamEnded(view)) state = `<div class="tb-state"><tf-spinner size="sm"></tf-spinner>${escapeHtml(T('shell.loading'))}</div>`;
    // Nothing kept is not the same as nothing happened: the alert above says since when.
    else if (answer && !(answer.rows || []).length && !answer.error && coverageOf(answer)?.none) state = `<tf-empty-state icon="clock" title="${escapeAttr(S('retention.none_title', { since: stamp(coverageOf(answer).sinceMs) }))}"></tf-empty-state>`;
    else if (answer && !(answer.rows || []).length && !answer.error) state = `<tf-empty-state icon="${kindOf(filters.kind).icon}" title="${escapeAttr(S('empty_title'))}" message="${escapeAttr(S('empty_text'))}"></tf-empty-state>`;
    else if (!loading && !failure && needsFlow() && flowListing && !flowListing.error) {
      state = flows.length
        ? `<tf-empty-state icon="flow" title="${escapeAttr(S('flow_choose_title'))}" message="${escapeAttr(S('flow_choose_text'))}"></tf-empty-state>`
        : noFlowsHtml();
    } else if (answer && !answer.error && answer.rows?.length && !rows.length) state = `<div class="tb-state">${escapeHtml(S('search_none'))}</div>`;
    patchHtml(q('state'), state);
    setText(q('foot'), rows.length ? S(`foot.${filters.kind}`) : '');
    // The mean covers refused publishes too, the maximum only accepted ones: said under the table, and
    // the marker of a row whose mean lies above its maximum is explained only when such a row is shown.
    const marked = rows.some((r) => meanAboveMax(r.sizeAvg, r.sizeMax));
    setText(q('sizes'), rows.length && filters.kind !== 'flow' && filters.kind !== 'step' ? [S('sizes'), marked ? S('sizes_marker') : ''].filter(Boolean).join(' ') : '');
  }

  function paint() {
    if (!body) return;
    const view = ctx.view();
    paintFilters(view);
    paintAlerts(view);
    paintMeta(view);
    // The chart is the answer's, whatever the search hides in the table.
    const lines = paintCharts(view, chosenRows(sortedRows(answer), filters.chosen));
    paintTable(view, shownRows(), lines);
    // Only figures that follow the clock come from the stream and go stale with it.
    setClass(body.firstElementChild, 'is-stale', following() && Boolean(view.stale));
  }

  return {
    draw(host) {
      if (body !== host || !host.firstElementChild) {
        body = host;
        patchHtml(body, skeletonHtml());
        wire();
      }
      if (!active) {
        active = true;
        load();
      } else paint();
    },
    onEvent(event) {
      if (!active || asking || !following() || needsFlow() || !event.live) return;
      take(withoutInternal(event.live), event.atMs);
    },
    /** The tab is left: the stream stops repeating its question. */
    deactivate() {
      if (!active) return;
      active = false;
      turn += 1;
      ctx.setLive(null);
    },
    refresh() { if (active) load(); },
    /** Draws what it holds again (the stream went stale or came back), without asking. */
    repaint() { if (active) paint(); },
  };
}
