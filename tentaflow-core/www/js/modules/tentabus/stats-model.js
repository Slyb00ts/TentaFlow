// ===== File: modules/tentabus/stats-model.js - what the Statystyki tab computes from an answer: periods, the question, table rows, chart series, CSV =====
//
// Pure functions only (no DOM, no transport). An answer is `BusStatsAnswerWire`
// as the codec decodes it; names a row does not carry (a consumer, a node) come
// from the caller through `names`.

const HOUR_MS = 3_600_000;

export const PERIODS = [
  { id: '15m', ms: 15 * 60_000 },
  { id: '1h', ms: HOUR_MS },
  { id: '6h', ms: 6 * HOUR_MS },
  { id: '24h', ms: 24 * HOUR_MS },
  { id: '7d', ms: 7 * 24 * HOUR_MS },
  { id: '30d', ms: 30 * 24 * HOUR_MS },
  { id: 'range', ms: null },
];
export const DEFAULT_PERIOD = '1h';
/// The stream repeats a question over a window of at most a day.
const LIVE_PERIODS = new Set(['15m', '1h', '6h', '24h']);
export const isLivePeriod = (period) => LIVE_PERIODS.has(period);

export const KINDS = [
  { id: 'publish', wire: ['publish'], icon: 'broadcast' },
  { id: 'consume', wire: ['consume'], icon: 'users' },
  { id: 'fetch', wire: ['fetch'], icon: 'download' },
  { id: 'flow', wire: ['flow'], icon: 'flow' },
  { id: 'step', wire: ['step'], icon: 'branch' },
  { id: 'bridge', wire: ['bridge_out', 'bridge_in'], icon: 'network' },
];
export const DEFAULT_KIND = 'publish';
export const kindOf = (id) => KINDS.find((k) => k.id === id) || KINDS[0];
/** The tab's kind a row of the wire belongs to. */
export const kindOfWire = (wire) => (KINDS.find((k) => k.wire.includes(wire)) || KINDS[0]).id;

/** `[fromMs, toMs)` of the chosen period; `null` for a custom range that is not filled in or runs backwards. */
export function rangeOf({ period, fromMs, toMs }, nowMs) {
  const preset = PERIODS.find((p) => p.id === period);
  if (preset?.ms) return { fromMs: nowMs - preset.ms, toMs: nowMs };
  if (!Number.isFinite(fromMs) || !Number.isFinite(toMs) || toMs <= fromMs) return null;
  return { fromMs, toMs };
}

/**
 * Whether the retention cut the start off the asked range: `null` when the whole
 * range is kept, else since when (`sinceMs`) and whether nothing of it is (`none`).
 */
export function coverageOf(answer) {
  if (answer?.coveredFromMs == null) return null;
  const sinceMs = Number(answer.coveredFromMs);
  if (!(sinceMs > Number(answer.fromMs))) return null;
  return { sinceMs, none: sinceMs >= Number(answer.toMs) };
}

/** The most lines a chart draws, so the most rows that can be chosen for it. */
export const MAX_CHART_ROWS = 8;

// A chosen entry is `{ kind, subject, nodeId? }`: with a node it is that node's
// row of the split table, without one it is the row on every node.

/** A row of the table regardless of the node it was counted on. */
const chartKey = (row) => subjectKey(row.kind, row.subject, '');

export const subjectKey = (kind, subject, nodeId) => [kind, ...(subject || []), nodeId || ''].join('\u0001');

export const isChosen = (row, chosen) => chosen.some((c) => chartKey(c) === chartKey(row) && (!c.nodeId || c.nodeId === row.nodeId));

/** The rows the chart draws: the chosen ones, or all when none is chosen. */
export const chosenRows = (rows, chosen) => (chosen.length ? rows.filter((row) => isChosen(row, chosen)) : rows);

/** The chosen entries without their nodes, except where `keeps(nodeId)`; each row once. */
export function foldChosen(chosen, keeps = () => false) {
  const entries = chosen.map(({ kind, subject, nodeId }) => (nodeId && keeps(nodeId) ? { kind, subject, nodeId } : { kind, subject }));
  const whole = new Set(entries.filter((e) => !e.nodeId).map(chartKey));
  const byKey = new Map(entries.filter((e) => !e.nodeId || !whole.has(chartKey(e))).map((e) => [subjectKey(e.kind, e.subject, e.nodeId), e]));
  return [...byKey.values()];
}

/**
 * Under the split by node an entry without a node stands for one line per node:
 * names those of `rows`, so that one entry is one line, as many as the chart
 * draws. `{ chosen, dropped }`: the lines are taken in turns, the busiest node
 * of every entry first, so each chosen row keeps a line; `dropped` lines did
 * not fit.
 */
export function splitChosen(chosen, rows) {
  const lines = chosen.map((entry) => {
    const own = entry.nodeId ? [] : rows.filter((row) => row.nodeId && chartKey(row) === chartKey(entry));
    return own.length ? own.map(({ kind, subject, nodeId }) => ({ kind, subject, nodeId })) : [entry];
  });
  const picked = [];
  for (let turn = 0; picked.length < MAX_CHART_ROWS && lines.some((own) => turn < own.length); turn += 1) {
    for (const own of lines) if (turn < own.length && picked.length < MAX_CHART_ROWS) picked.push(own[turn]);
  }
  return { chosen: picked, dropped: lines.reduce((sum, own) => sum + own.length, 0) - picked.length };
}

/** The scope (`BusStatsScopeWire` in the builder's names) of the tab's filters; `chosen` = the rows picked for the chart. */
export function scopeOf({ kind, node, split, flowId, chosen = [] }, { series = true } = {}) {
  return {
    kinds: kindOf(kind).wire,
    subjectPrefix: kind === 'step' && flowId ? [flowId] : [],
    nodes: node ? [node] : [],
    groupByNode: Boolean(split),
    series,
    // The server draws every node of a kind and subject, so each pair is asked once.
    ...(series && chosen.length ? { seriesOf: foldChosen(chosen) } : {}),
  };
}

/**
 * How a row is named: `{ name, sub, tag }`. `names` gives what the answer does
 * not carry: `consumer(group, topic)`, `topic(name)` (its format and partition
 * count), `trigger(code)`, `direction(wireKind)`.
 */
export function rowName(row, names) {
  const [first = '', second = ''] = row.subject || [];
  if (first === '__other') return { name: names.other, sub: '', tag: '' };
  switch (row.kind) {
    case 'publish': return { name: first, sub: names.topic(first), tag: '' };
    case 'consume':
    case 'fetch': return { name: first, sub: names.consumer(second, first), tag: '' };
    case 'flow': return { name: row.label || first, sub: '', tag: names.trigger(second) };
    case 'step': return { name: row.detail || second, sub: '', tag: '' };
    default: return { name: row.label || first, sub: `${names.direction(row.kind)}${row.detail ? ` · ${row.detail}` : ''}`, tag: '' };
  }
}

/** One name for a chart legend. */
export function seriesName(row, names, node) {
  const { name, sub, tag } = rowName(row, names);
  const parts = row.kind === 'consume' || row.kind === 'fetch' || row.kind === 'bridge_out' || row.kind === 'bridge_in' ? [name, sub] : [name, tag];
  const text = parts.filter(Boolean).join(' · ');
  return node ? `${text} (${node})` : text;
}

/** Whether a row carries what was typed into the table's search. */
export function matchesSearch(row, names, search, lang) {
  const needle = String(search || '').trim().toLocaleLowerCase(lang);
  if (!needle) return true;
  const { name, sub, tag } = rowName(row, names);
  return [name, sub, tag].some((text) => String(text || '').toLocaleLowerCase(lang).includes(needle));
}

/** The rows of an answer in the order they are listed first: most calls on top. */
/** An answer without the broker's own topics, which no other TentaBus screen shows. */
export function withoutInternal(answer) {
  if (!answer) return answer;
  return { ...answer, rows: (answer.rows || []).filter((row) => !(row.subject || []).some((part) => String(part).startsWith('__bus.'))) };
}

export function sortedRows(answer) {
  return [...(answer?.rows || [])].sort((a, b) => b.calls - a.calls || subjectKey(a.kind, a.subject, a.nodeId).localeCompare(subjectKey(b.kind, b.subject, b.nodeId)));
}

export function totalsOf(rows) {
  return rows.reduce((sum, r) => ({ calls: sum.calls + r.calls, records: sum.records + r.records, errors: sum.errors + r.errors }), { calls: 0, records: 0, errors: 0 });
}

const TONES = ['primary', 'accent', 'success', 'warning', 'info', 'critical', 'neutral', 'muted'];

/**
 * The chart's lines: the series of the answer with their names and tones, in
 * the order of the table. `metric` is `rate` (calls per second, empty buckets
 * are zero) or `p95` (milliseconds, only buckets that timed a call).
 */
export function chartSeries(answer, metric, { names, nodeName, rows = sortedRows(answer) }) {
  const resolution = Number(answer?.resolutionMs) || 0;
  const byKey = new Map();
  let firstAt = Infinity;
  for (const p of answer?.series || []) {
    const key = subjectKey(p.kind, p.subject, p.nodeId);
    if (!byKey.has(key)) byKey.set(key, new Map());
    byKey.get(key).set(p.atMs, p);
    if (p.atMs < firstAt) firstAt = p.atMs;
  }
  // The last bucket of a live range is still being counted: its rate would read low.
  const complete = (at) => at + resolution <= Number(answer.toMs);
  const out = [];
  for (const row of rows) {
    const key = subjectKey(row.kind, row.subject, row.nodeId);
    const buckets = byKey.get(key);
    if (!buckets || out.length >= TONES.length) continue;
    let points;
    if (metric === 'rate') {
      points = [];
      if (resolution > 0) {
        for (let at = firstAt; complete(at); at += resolution) points.push({ x: at, y: (buckets.get(at)?.calls || 0) / (resolution / 1000) });
      }
    } else {
      points = [...buckets.values()].filter((p) => p.durP95Us != null).sort((a, b) => a.atMs - b.atMs).map((p) => ({ x: p.atMs, y: p.durP95Us / 1000 }));
    }
    out.push({ id: key, name: seriesName(row, names, row.nodeId ? nodeName(row.nodeId) : ''), tone: TONES[out.length], style: 'solid', showInLegend: true, points });
  }
  return out;
}

const decimals = (value, digits, lang) => new Intl.NumberFormat(lang, { minimumFractionDigits: digits, maximumFractionDigits: digits, useGrouping: 'always' }).format(value);

/** The key (under `stats`) of the text naming what the figures of an answer were read from. */
export const sourceKey = (answer) => {
  if (answer.history === 'shared') return 'source.shared';
  return answer.resolutionMs >= 3_600_000 ? 'source.hours' : 'source.minutes';
};

/** A call's time: "0,9 ms", "453 ms", "5,40 s"; `-` when nothing was timed. */
export function fmtLatency(us, lang) {
  if (us == null) return '-';
  const ms = Number(us) / 1000;
  if (ms >= 1000) return `${decimals(ms / 1000, 2, lang)} s`;
  return `${decimals(ms, ms < 100 ? 1 : 0, lang)} ms`;
}

const kbText = (bytes, lang) => {
  const kb = Number(bytes) / 1024;
  return decimals(kb, kb < 100 ? 1 : 0, lang);
};

/**
 * Whether the mean of a row lies above its maximum. The mean covers every
 * publish counted, refused ones included, while the maximum covers accepted
 * records only, so a row that refused a larger publish can have both.
 */
export const meanAboveMax = (avg, max) => avg != null && max != null && Number(avg) > Number(max);

/**
 * "average / largest KB" of a row; `-` when no call carried a size. A mean
 * above the maximum is marked with `*`, which the legend under the table explains.
 */
export function fmtSizes(avg, max, lang) {
  if (avg == null || max == null) return '-';
  return `${kbText(avg, lang)} / ${kbText(max, lang)} KB${meanAboveMax(avg, max) ? ' *' : ''}`;
}

const two = (n) => String(n).padStart(2, '0');
export const stamp = (ms) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
};

export function csvFileName(instance, fromMs, toMs) {
  const part = (ms) => stamp(ms).replace(/[-:]/g, '').replace(' ', '-');
  const slug = String(instance).normalize('NFKD').replace(/[̀-ͯ]/g, '').toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'tentabus';
  return `tentabus-statystyki-${slug}-${part(fromMs)}-${part(toMs)}.csv`;
}

export const CSV_COLUMNS = ['from', 'to', 'node', 'kind', 'subject', 'detail', 'flow_id', 'step_id', 'calls', 'records', 'errors', 'bytes', 'size_avg_kb', 'size_max_kb', 'size_p50_kb', 'size_p95_kb', 'time_avg_ms', 'time_p50_ms', 'time_p95_ms', 'time_p99_ms', 'time_max_ms', 'nodes_answered', 'nodes_total'];

/** The node an export row speaks of: the row's own, else the one the figures were filtered to, else all of them. */
const csvNode = (row, { node, nodeName, allNodes }) => (row.nodeId || node ? nodeName(row.nodeId || node) : allNodes);

/**
 * The lines of the export: every row of `answer`, with the figures the table
 * does not show. `header` names `CSV_COLUMNS` in the reader's language; the
 * decimal mark follows the column separator, as spreadsheets expect. `node` is
 * the node filter of the question. A row of a flow or of a step also carries
 * the identifiers, so two flows with a step of the same name stay apart. A
 * step is named by the flow name its own row carries, and by the flow id when
 * the server left the name out (the caller may not see it now): never by a
 * name another answer gave.
 */
export function csvLines(answer, { header, separator, names, nodeName, allNodes, kindName, node = '' }) {
  const mark = separator === ';' ? ',' : '.';
  const num = (value, scale, digits) => (value == null ? '' : (value / scale).toFixed(digits).replace('.', mark));
  const cell = (value) => {
    let text = String(value ?? '');
    // A spreadsheet would run a name that starts like a formula.
    if (/^[=+\-@\t\r]/.test(text)) text = `'${text}`;
    return text.includes('"') || text.includes(separator) || /[\n\r]/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
  };
  const answered = (answer.nodesAnswered || []).length;
  const total = answered + (answer.nodesMissing || []).length;
  // The figures start where the kept data does, not where the question did.
  const coverage = coverageOf(answer);
  const fromMs = coverage ? Math.min(coverage.sinceMs, Number(answer.toMs)) : answer.fromMs;
  const rows = sortedRows(answer).map((r) => {
    const { name, sub, tag } = rowName(r, names);
    const flowId = r.kind === 'flow' || r.kind === 'step' ? r.subject?.[0] || '' : '';
    const stepId = r.kind === 'step' ? r.subject?.[1] || '' : '';
    return [
      stamp(fromMs), stamp(answer.toMs), csvNode(r, { node, nodeName, allNodes }), kindName(kindOfWire(r.kind)),
      name, r.kind === 'step' ? r.label || flowId : sub || tag, flowId, stepId, r.calls, r.records, r.errors, r.bytes,
      num(r.sizeAvg, 1024, 1), num(r.sizeMax, 1024, 1), num(r.sizeP50, 1024, 1), num(r.sizeP95, 1024, 1),
      num(r.durAvgUs, 1000, 3), num(r.durP50Us, 1000, 3), num(r.durP95Us, 1000, 3), num(r.durP99Us, 1000, 3), num(r.durMaxUs, 1000, 3),
      answered, total,
    ];
  });
  return [header, ...rows].map((line) => line.map(cell).join(separator));
}

/**
 * The line that says why a node is missing from an answer. `name` = the node as the console names it, `t` = a
 * translation under `tentabus.`. A node that refused the question because its version differs from this one
 * (TB-08 #11: `peerVersion` is the refusing node's, `requiredVersion` this node's) is named with both numbers,
 * worded by which of the two is older; any other node by its reason.
 */
export function missingNodeLine(node, name, t) {
  const version = node?.peerVersion;
  const required = node?.requiredVersion;
  if (Number.isInteger(version) && Number.isInteger(required) && version !== required) {
    return t(`connections.node_version.${version < required ? 'older' : 'newer'}`, { node: name, version, required });
  }
  return `${name}: ${t(`stats.node_missing.${node?.reason || 'unreachable'}`)}`;
}
