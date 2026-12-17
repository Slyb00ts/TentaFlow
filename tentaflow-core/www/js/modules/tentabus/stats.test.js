// =============================================================================
// File: modules/tentabus/stats.test.js
// Description: the Statystyki tab and its CSV window: the live question is
// stated once per change, the switches show what the screen does, the flow of
// the step view is the reader's choice and is named only as the answer names
// it, no file is made from an answer that holds no figures, a stream that
// fell silent marks the figures stale at once, and a stream a server older
// than the page refused says to reload instead of waiting.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { createStatsView } = await import('./stats.js');
const { openStatsExport } = await import('./stats-export.js');

const tick = () => new Promise((r) => setTimeout(r, 0));
const settle = async () => { for (let i = 0; i < 6; i += 1) await tick(); };

const names = { topic: () => '', consumer: () => '', trigger: (c) => c, direction: (k) => k, other: 'other' };
const figures = (o) => ({ calls: 1, records: 1, errors: 0, bytes: 1, ...o });
const answerOf = (rows, o = {}) => ({ fromMs: 0, toMs: 3_600_000, resolutionMs: 60_000, rows, series: [], nodesAnswered: [{ nodeId: 'n1' }], nodesMissing: [], topicsVisible: 1, topicsTotal: 1, ...o });

function mount({ rows = [figures({ kind: 'publish', subject: ['a'] }), figures({ kind: 'publish', subject: ['b'] })], flowRows = [], flowExtra = {}, extra = {}, stale = () => false, outdated = () => false } = {}) {
  const asked = [];
  const live = [];
  const csv = [];
  const view = createStatsView({
    query: async (scope) => {
      asked.push(scope);
      return scope.kinds[0] === 'flow' ? answerOf(flowRows, flowExtra) : answerOf(rows, extra);
    },
    setLive: (question) => live.push(question),
    view: () => ({ names, knownNodes: [], canSeeSettings: false, stale: stale(), outdated: outdated() }),
    nodeName: (id, label) => label || id,
    span: (ms) => `${ms} ms`,
    describeError: (e) => e.message,
    alarmText: () => '',
    openCsv: (what) => csv.push(what),
    openSettings: () => {},
  });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  const change = (role, detail) => q(role).dispatchEvent(new window.CustomEvent('change', { detail, bubbles: true }));
  return { view, host, q, change, asked, live, csv };
}

test('the live question is stated once per change, and the switch and export follow the period', async () => {
  const m = mount();
  m.view.draw(m.host);
  await settle();
  assert.equal(m.live.length, 1, 'one subscription for the first draw');
  assert.ok(m.live[0]);
  m.view.onEvent({ live: answerOf([figures({ kind: 'publish', subject: ['a'] })]), atMs: 1 });
  assert.equal(m.q('csv').hasAttribute('disabled'), false);
  assert.equal(m.q('live').checked, true);

  m.change('period', { value: '7d' });
  await settle();
  assert.equal(m.live.at(-1), null);
  assert.equal(m.q('live').hasAttribute('disabled'), true);
  assert.equal(m.q('live').checked, false);
  assert.equal(m.q('csv').hasAttribute('disabled'), false);

  m.change('period', { value: '1h' });
  await settle();
  assert.equal(m.q('live').hasAttribute('disabled'), false);
  assert.equal(m.q('live').checked, true);
  assert.ok(m.live.at(-1));
});

test('rows picked for the chart are asked for by subject', async () => {
  const m = mount();
  m.view.draw(m.host);
  await settle();
  m.view.onEvent({ live: answerOf([figures({ kind: 'publish', subject: ['a'] }), figures({ kind: 'publish', subject: ['b'] })]), atMs: 1 });
  const table = m.q('table');
  const row = table.rows.find((r) => r._label === 'b');
  table.rowActions(row, 0).click();
  await settle();
  assert.deepEqual(m.live.at(-1).scope.seriesOf, [{ kind: 'publish', subject: ['b'] }]);
});

test('no flow is chosen for the reader, and the chosen one stays over another period', async () => {
  const m = mount({ flowRows: [figures({ kind: 'flow', subject: ['f1', 'bus'], label: 'Triage' })], rows: [] });
  m.view.draw(m.host);
  await settle();
  m.change('kind', { value: 'step' });
  await settle();
  assert.equal(m.q('flow').value, '', 'the choice is left to the reader');
  assert.equal(m.asked.filter((s) => s.kinds[0] === 'step').length, 0);
  assert.equal(m.live.at(-1), null);
  m.change('flow', { value: 'f1' });
  await settle();
  assert.deepEqual(m.live.at(-1).scope.subjectPrefix, ['f1']);
  m.change('period', { value: '6h' });
  await settle();
  assert.equal(m.q('flow').value, 'f1');
});

async function exportWindow(queryAll, answer = answerOf([figures({ kind: 'publish', subject: ['a'] })])) {
  const win = openStatsExport({
    answer, filters: { kind: 'publish', node: '', split: false }, instanceLabel: 'i', names, nodeName: (id, label) => label || id,
    queryAll, describeError: (e) => e.message,
  });
  await settle();
  return win;
}

test('the export makes no file from an answer that holds an error', async () => {
  const win = await exportWindow(async () => answerOf([], { error: 'too_many_series' }));
  const what = win.querySelector('[data-role="what"]');
  what.value = 'all';
  what.dispatchEvent(new window.CustomEvent('change', { detail: { value: 'all' }, bubbles: true }));
  await settle();
  assert.equal(win.querySelector('[data-act="go"]').hasAttribute('disabled'), true);
  assert.equal(win.querySelector('[data-role="preview"]').textContent, '');
  assert.ok(win.querySelector('[data-role="error"] tf-alert'));
  win.remove();
});

test('the export says which nodes its figures lack', async () => {
  const win = await exportWindow(async () => answerOf([]), answerOf([figures({ kind: 'publish', subject: ['a'] })], { nodesMissing: [{ nodeId: 'n2', nodeLabel: 'lab-2' }] }));
  assert.match(win.querySelector('[data-role="error"] tf-alert').getAttribute('message'), /lab-2/);
  assert.equal(win.querySelector('[data-act="go"]').hasAttribute('disabled'), false);
  win.remove();
});

test('a range older than the kept data says since when, not that nothing happened', async () => {
  const m = mount({ rows: [] });
  m.view.draw(m.host);
  await settle();
  m.view.onEvent({ live: answerOf([], { coveredFromMs: 9_000_000 }), atMs: 1 });
  const state = m.q('state').querySelector('tf-empty-state');
  assert.match(state.getAttribute('title'), /starszy niż przechowywane dane/);
  assert.equal(m.q('alerts').querySelectorAll('tf-alert[tone="warning"]').length, 1);
  m.view.onEvent({ live: answerOf([figures({ kind: 'publish', subject: ['a'] })], { coveredFromMs: 60_000 }), atMs: 2 });
  assert.equal(m.q('alerts').querySelector('tf-alert').getAttribute('tone'), 'info');
});

async function stepView(options) {
  const m = mount({ rows: [], ...options });
  m.view.draw(m.host);
  await settle();
  m.change('kind', { value: 'step' });
  await settle();
  return m;
}
const alertsOf = (m) => [...m.q('alerts').querySelectorAll('tf-alert')].map((a) => ({ tone: a.getAttribute('tone'), title: a.getAttribute('title'), message: a.getAttribute('message') }));
const emptyTitle = (m) => m.q('state').querySelector('tf-empty-state').getAttribute('title');

test('a list of flows that retention or a missing node cut does not say that no flow ran', async () => {
  const gone = await stepView({ flowExtra: { coveredFromMs: 9_000_000 } });
  assert.match(emptyTitle(gone), /starszy niż przechowywane dane/);
  assert.deepEqual(alertsOf(gone).map((a) => a.tone), ['warning']);

  const cut = await stepView({ flowExtra: { coveredFromMs: 60_000 } });
  assert.equal(emptyTitle(cut), 'Brak przepływów w dostępnych danych');
  assert.match(alertsOf(cut)[0].title, /^Dane są przechowywane od/);

  const short = await stepView({ flowExtra: { nodesMissing: [{ nodeId: 'a', nodeLabel: 'lab-a', reason: 'unreachable' }] } });
  assert.equal(emptyTitle(short), 'Brak przepływów w dostępnych danych');
  assert.match(alertsOf(short)[0].message, /lab-a/);

  const whole = await stepView();
  assert.equal(emptyTitle(whole), 'Brak danych w tym okresie');
});

test('the nodes the list of flows lacks and those the steps lack are both named, each with its stage', async () => {
  const m = await stepView({
    flowRows: [figures({ kind: 'flow', subject: ['f1', 'bus'], label: 'Triage' })],
    flowExtra: { nodesMissing: [{ nodeId: 'a', nodeLabel: 'lab-a', reason: 'unreachable' }] },
  });
  m.change('flow', { value: 'f1' });
  await settle();
  m.view.onEvent({ live: answerOf([], { nodesMissing: [{ nodeId: 'b', nodeLabel: 'lab-b', reason: 'no_answer' }] }), atMs: 1 });
  const [listing, steps, ...rest] = alertsOf(m);
  assert.equal(rest.length, 0);
  assert.equal(listing.title, 'Lista przepływów może być niepełna');
  assert.match(listing.message, /lab-a/);
  assert.match(steps.title, /^Kroki przepływu/);
  assert.match(steps.message, /lab-b/);
});

test('a flow the steps answer names by its id only is titled and exported by its id, whatever the list of flows called it', async () => {
  const flowRows = [figures({ kind: 'flow', subject: ['f1', 'bus'], label: 'Old name' })];
  const m = await stepView({ flowRows });
  m.change('flow', { value: 'f1' });
  await settle();
  // The flow moved to a topic the reader may not see since the list was read:
  // its steps come by their ids alone.
  m.view.onEvent({ live: answerOf([figures({ kind: 'step', subject: ['f1', 's1'] })]), atMs: 1 });
  assert.equal(m.q('table-title').textContent, 'Kroki przepływu: f1');
  m.q('csv').click();
  const win = openStatsExport({ ...m.csv.at(-1), instanceLabel: 'i', names, nodeName: (id, label) => label || id, queryAll: async () => answerOf([]), describeError: (e) => e.message });
  await settle();
  const [, line] = win.querySelector('[data-role="preview"]').textContent.split('\n');
  assert.deepEqual(line.split(';').slice(4, 8), ['s1', 'f1', 'f1', 's1']);
  win.remove();

  // A period whose list lacks the chosen flow offers it by its id.
  flowRows.length = 0;
  m.change('period', { value: '6h' });
  await settle();
  const options = [...m.q('flow').querySelectorAll('option')].map((o) => [o.value, o.textContent]);
  assert.deepEqual(options, [['f1', 'f1']]);
  assert.equal(m.q('table-title').textContent, 'Kroki przepływu: f1');
});

const NINE = Array.from({ length: 9 }, (_, i) => `n${i}`);
const onNodes = () => answerOf(NINE.map((nodeId, i) => figures({ kind: 'publish', subject: ['orders'], nodeId, calls: 90 - i })), {
  series: NINE.map((nodeId) => ({ kind: 'publish', subject: ['orders'], nodeId, atMs: 0, calls: 6, durP95Us: 1000 })),
});
/** The nodes of the table rows the chart has a line for. */
const drawn = (m) => m.q('table').rows.filter((r) => String(r.name.display).includes('tf-table__swatch--tone-')).map((r) => r.node);
const pick = (m, node) => {
  const table = m.q('table');
  table.rowActions(table.rows.find((r) => r.node === node), 0).click();
};

async function splitView() {
  const m = mount();
  m.view.draw(m.host);
  await settle();
  m.change('split', { checked: true });
  await settle();
  m.view.onEvent({ live: onNodes(), atMs: 1 });
  return m;
}

test('the chart draws the chosen node row, the ninth one too, and asks the server for its pair once', async () => {
  const m = await splitView();
  assert.equal(drawn(m).length, 8, 'the chart holds eight lines');
  pick(m, 'n8');
  await settle();
  m.view.onEvent({ live: onNodes(), atMs: 2 });
  assert.deepEqual(drawn(m), ['n8']);
  assert.deepEqual(m.q('rate')._series.map((s) => s.id.endsWith('n8')), [true], 'one line, the chosen node');
  assert.deepEqual(m.live.at(-1).scope.seriesOf, [{ kind: 'publish', subject: ['orders'] }]);

  pick(m, 'n0');
  await settle();
  m.view.onEvent({ live: onNodes(), atMs: 3 });
  assert.deepEqual(drawn(m), ['n0', 'n8']);
  assert.deepEqual(m.live.at(-1).scope.seriesOf, [{ kind: 'publish', subject: ['orders'] }]);
  assert.deepEqual(m.q('table').rows.filter((r) => r._chosen).map((r) => r.node), ['n0', 'n8'], 'only the picked rows are marked');
});

test('a row chosen across the split stays one choice per line', async () => {
  const m = mount({ rows: [figures({ kind: 'publish', subject: ['orders'] })] });
  m.view.draw(m.host);
  await settle();
  m.view.onEvent({ live: answerOf([figures({ kind: 'publish', subject: ['orders'] })]), atMs: 1 });
  const table = m.q('table');
  table.rowActions(table.rows[0], 0).click();
  await settle();
  m.change('split', { checked: true });
  await settle();
  m.view.onEvent({ live: onNodes(), atMs: 2 });
  assert.equal(m.q('table').rows.filter((r) => r._chosen).length, 8, 'the row on every node, as many as the chart draws');
  pick(m, 'n0');
  await settle();
  m.view.onEvent({ live: onNodes(), atMs: 3 });
  assert.equal(drawn(m).includes('n0'), false, 'one node can be taken off');
  assert.equal(drawn(m).length, 7);
  m.change('split', { checked: false });
  await settle();
  assert.deepEqual(m.live.at(-1).scope.seriesOf, [{ kind: 'publish', subject: ['orders'] }]);
});

const sourceText = (win) => win.querySelector('[data-role="source"]').textContent;
const choose = (win, value) => {
  const what = win.querySelector('[data-role="what"]');
  what.value = value;
  what.dispatchEvent(new window.CustomEvent('change', { detail: { value }, bubbles: true }));
};
const measuredAnswer = (history) => answerOf([figures({ kind: 'publish', subject: ['a'] })], { history });

test('the export names the source of the figures it is about to write, for every kind of source', async () => {
  for (const [history, source] of [['nodes', 'statystyki minutowe'], ['shared', 'wspólna baza PostgreSQL'], ['shared_unavailable', 'statystyki minutowe'], ['shared_slow', 'statystyki minutowe']]) {
    const win = await exportWindow(async () => answerOf([]), measuredAnswer(history));
    assert.equal(sourceText(win), `Źródło: ${source}`, history);
    const warning = win.querySelector('[data-role="error"] tf-alert')?.getAttribute('message') || '';
    assert.equal(/Wspólna baza/.test(warning), history.startsWith('shared_'), history);
    win.remove();
  }
});

test('the source follows a change of choice, also while the other one is still being read', async () => {
  let release = null;
  const queryAll = () => new Promise((resolve) => { release = () => resolve(measuredAnswer('shared')); });
  const win = await exportWindow(queryAll, measuredAnswer('nodes'));
  choose(win, 'all');
  await settle();
  assert.equal(sourceText(win), '', 'the previous source is not left standing');
  choose(win, 'view');
  await settle();
  release();
  await settle();
  assert.equal(sourceText(win), 'Źródło: statystyki minutowe', 'a late answer does not rename the view');
  choose(win, 'all');
  await settle();
  release();
  await settle();
  assert.equal(sourceText(win), 'Źródło: wspólna baza PostgreSQL');
  win.remove();
});

test('an answer whose chart was left out says so, over its complete figures', async () => {
  const m = mount({ extra: { seriesError: 'series_unavailable', history: 'shared' } });
  m.view.draw(m.host);
  await settle();
  m.change('period', { value: '7d' });
  await settle();
  assert.deepEqual(m.q('table').rows.map((r) => r._label).filter((l) => l === 'a' || l === 'b').sort(), ['a', 'b']);
  assert.deepEqual(alertsOf(m).map((a) => [a.tone, a.title]), [['warning', 'Wykres niedostępny']]);
  assert.match(alertsOf(m)[0].message, /Liczby w tabeli są pełne/);
});

test('lines of the chosen row that do not fit on the chart split by node are said so until the reader chooses again', async () => {
  const m = mount({ rows: [figures({ kind: 'publish', subject: ['orders'] })] });
  m.view.draw(m.host);
  await settle();
  m.view.onEvent({ live: answerOf([figures({ kind: 'publish', subject: ['orders'] })]), atMs: 1 });
  const table = m.q('table');
  table.rowActions(table.rows[0], 0).click();
  await settle();
  m.change('split', { checked: true });
  await settle();
  m.view.onEvent({ live: onNodes(), atMs: 2 });
  assert.match(m.q('chosen-note').textContent, /nie zmieściło się linii: 1 /);
  m.view.onEvent({ live: onNodes(), atMs: 3 });
  assert.match(m.q('chosen-note').textContent, /nie zmieściło się linii: 1 /, 'the next answer finds the lines named and still says it');
  m.q('unchoose').click();
  await settle();
  assert.doesNotMatch(m.q('chosen-note').textContent, /nie zmieściło/);
});

/** A function of tentabus.js, which cannot be imported here (it defines elements at load time). */
function shellFunction(name) {
  const source = readFileSync(new URL('../tentabus.js', import.meta.url), 'utf8');
  const start = source.indexOf(`function ${name}(`);
  let depth = 0;
  let i = source.indexOf('{', start);
  for (; i < source.length; i += 1) {
    if (source[i] === '{') depth += 1;
    else if (source[i] === '}' && --depth === 0) break;
  }
  return source.slice(start, i + 1);
}

test('a live question that fell silent marks the figures stale at once, without asking, and only the parts that fell silent', async () => {
  const state = { tab: 'stats', view: null, shell: { statsError: null, liveError: null }, statsView: null };
  const m = mount({ stale: () => Boolean(state.shell.liveError) });
  state.statsView = m.view;
  const shell = new Function('state', 'paintShell', 'renderPanel',
    `${shellFunction('onStatsError')}\n${shellFunction('onStatsLive')}\nreturn { onStatsError, onStatsLive };`)(state, () => {}, () => {});
  m.view.draw(m.host);
  await settle();
  const stale = () => m.host.firstElementChild.classList.contains('is-stale');
  shell.onStatsLive({ live: answerOf([figures({ kind: 'publish', subject: ['a'] })]), atMs: 1 });
  assert.equal(stale(), false);
  const asked = [m.asked.length, m.live.length];

  shell.onStatsError(Object.assign(new Error('silent'), { parts: ['live'] }));
  assert.equal(stale(), true, 'on the error, not at the next answer');
  assert.equal(state.shell.statsError, null, 'the overview stays fresh');
  assert.deepEqual([m.asked.length, m.live.length], asked, 'nothing is asked for it');

  shell.onStatsLive({ live: answerOf([figures({ kind: 'publish', subject: ['a'] })]), atMs: 2 });
  assert.equal(stale(), false);

  shell.onStatsError(Object.assign(new Error('silent'), { parts: ['overview', 'live'] }));
  assert.ok(state.shell.statsError && state.shell.liveError, 'both parts fell silent, both are stale');
  assert.equal(stale(), true);
});

test('a stream a server older than the page refused: no spinner, the reload message, also after a tab switch and Odśwież', async () => {
  const m = mount({ stale: () => true, outdated: () => true });
  const spinner = () => Boolean(m.q('state').querySelector('tf-spinner'));
  const reload = () => [...m.q('alerts').querySelectorAll('tf-alert')].some((a) => /F5/.test(a.getAttribute('message') || ''));
  m.view.draw(m.host);
  await settle();
  assert.ok(m.live.at(-1), 'the question is still stated');
  assert.equal(spinner(), false, 'no answer is coming');
  assert.equal(reload(), true);

  m.view.deactivate();
  m.view.draw(m.host);
  await settle();
  assert.equal(spinner(), false, 'back on the tab');
  assert.equal(reload(), true);

  m.view.refresh();
  await settle();
  assert.equal(spinner(), false, 'after Odśwież');
  assert.equal(reload(), true);

  // A closed period is one query, which the stream does not answer.
  m.change('period', { value: '7d' });
  await settle();
  assert.equal(reload(), false);
  assert.equal(m.q('table').rows.length > 0, true);
});

/** The `view` of the statistics context of tentabus.js: the parenthesised object it returns. */
function shellStatsView() {
  const source = readFileSync(new URL('../tentabus.js', import.meta.url), 'utf8');
  const head = 'view: () => (';
  const start = source.indexOf(head, source.indexOf('const statsContext = {')) + head.length - 1;
  let depth = 0;
  let i = start;
  for (; i < source.length; i += 1) {
    if (source[i] === '(') depth += 1;
    else if (source[i] === ')' && --depth === 0) break;
  }
  return source.slice(start, i + 1);
}

test('the page tells the statistics that a server older than it ended the stream, and a silence that it did not', async () => {
  const { loadErrorKind } = await import('./format.js');
  const { STREAM_OUTDATED } = await import('./stats-stream.js');
  const state = { tab: 'overview', view: null, shell: { statsError: null, liveError: null }, statsView: null };
  const shell = new Function('state', 'paintShell', 'renderPanel', 'statsNames', 'shellNodes', 'canAdmin', 'loadErrorKind',
    `${shellFunction('onStatsError')}\nreturn { onStatsError, view: () => ${shellStatsView()} };`)(
    state, () => {}, () => {}, names, () => [], () => false, loadErrorKind);
  assert.equal(shell.view().stale, false);

  shell.onStatsError(Object.assign(new Error('silent'), { parts: ['live'] }));
  assert.deepEqual([shell.view().stale, shell.view().outdated], [true, false], 'a silence is stale, not the end');

  shell.onStatsError(Object.assign(new Error('older'), { code: STREAM_OUTDATED }));
  assert.deepEqual([shell.view().stale, shell.view().outdated], [true, true]);
});

test('the table shows the mean of every publish counted, marks it above the maximum and says what each figure covers', async () => {
  // 1024 B and 3072 B taken, 8192 B refused: 12 288 B over 3 records, the maximum of the taken is 3072 B.
  const refused = figures({ kind: 'publish', subject: ['orders'], calls: 3, records: 3, errors: 1, bytes: 12_288, sizeAvg: 4096, sizeMax: 3072, sizeP50: 1024, sizeP95: 3072 });
  const plain = figures({ kind: 'publish', subject: ['plain'], calls: 2, records: 2, bytes: 4096, sizeAvg: 2048, sizeMax: 3072, sizeP50: 1024, sizeP95: 3072 });
  const m = mount({ rows: [refused, plain] });
  m.view.draw(m.host);
  await settle();
  m.view.onEvent({ live: answerOf([refused, plain]), atMs: 1 });
  const size = (label) => String(m.q('table').rows.find((r) => r._label === label).size.display);
  assert.equal(size('orders'), '4,0 / 3,0 KB *');
  assert.equal(size('plain').endsWith('*'), false, 'a mean within the maximum has no marker');
  const legend = m.q('sizes').textContent;
  assert.match(legend, /także odrzuconą \(bajty przez rekordy\)\. Maksimum, p50 i p95 dotyczą tylko przyjętych rekordów\./);
  assert.match(legend, /\* Średnia powyżej maksimum/, 'the marker is explained while a marked row is shown');
  // Without a marked row the marker is not explained.
  m.view.onEvent({ live: answerOf([plain]), atMs: 2 });
  assert.equal(m.q('sizes').textContent.includes('* Średnia powyżej maksimum'), false);
  assert.ok(m.q('sizes').textContent.length > 0);
});

test('the export window says which size figures cover refused publishes', async () => {
  const win = await exportWindow(async () => answerOf([]));
  assert.match(win.textContent, /Rozmiar średni KB to bajty wszystkich policzonych publikacji, także odrzuconych, podzielone przez ich liczbę\. Rozmiar maks\., p50 i p95 dotyczą tylko przyjętych rekordów/);
  win.remove();
});
