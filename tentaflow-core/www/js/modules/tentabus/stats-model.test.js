// =============================================================================
// File: modules/tentabus/stats-model.test.js
// Description: the CSV export of the statistics is opened in spreadsheets, so a
// name must not run there as a formula or break a column.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { coverageOf, csvLines, fmtSizes, matchesSearch, scopeOf, splitChosen, stamp, MAX_CHART_ROWS } = await import('./stats-model.js');

test('names are neutralised and quoted, decimals follow the separator', () => {
  const row = (name) => ({ kind: 'publish', subject: [name], calls: 2, records: 2, errors: 0, bytes: 10, durP95Us: 1500 });
  const lines = csvLines({ fromMs: 0, toMs: 60_000, rows: [row('=1+1'), row('-2+3'), row('a;b')] },
    { header: ['h'], separator: ';', names: { topic: () => '' }, nodeName: String, allNodes: 'all', kindName: String });
  const body = lines.slice(1).join('\n');
  assert.match(body, /;'=1\+1;/);
  assert.match(body, /;'-2\+3;/);
  assert.match(body, /;"a;b";/);
  assert.match(body, /;1,500;/);
});

const csvOptions = (separator, extra = {}) => ({
  header: ['h'], separator, names: { topic: () => '', consumer: () => '', trigger: (c) => c, direction: (k) => k, other: 'other' },
  nodeName: (id) => `name-${id}`, allNodes: 'all', kindName: String, ...extra,
});
const figures = (o) => ({ calls: 1, records: 1, errors: 0, bytes: 1, ...o });

test('both separators quote what would break a column: the separator, quotes and line breaks', () => {
  const rows = [figures({ kind: 'publish', subject: ['say "a", then;\nb'] })];
  for (const separator of [';', ',']) {
    const [, line] = csvLines({ fromMs: 0, toMs: 60_000, rows }, csvOptions(separator));
    assert.ok(line.includes(`${separator}"say ""a"", then;\nb"${separator}`), line);
  }
});

test('the node column names the filtered node, and two flows with a step of one name stay apart', () => {
  const step = (flow, label) => figures({ kind: 'step', subject: [flow, 'n-llm'], detail: 'LLM', label });
  const answer = { fromMs: 0, toMs: 60_000, rows: [step('f1', 'Triage'), step('f2')], nodesAnswered: [{ nodeId: 'x' }], nodesMissing: [{ nodeId: 'y' }] };
  const lines = csvLines(answer, csvOptions(';', { node: 'x' }));
  const cells = lines.slice(1).map((line) => line.split(';'));
  assert.deepEqual(cells.map((c) => c[2]), ['name-x', 'name-x']);
  assert.deepEqual(cells.map((c) => [c[5], c[6], c[7]]).sort(), [['Triage', 'f1', 'n-llm'], ['f2', 'f2', 'n-llm']]);
  assert.deepEqual(cells[0].slice(-2), ['1', '2'], 'how many nodes the figures come from');
});

test('rows chosen for the chart are asked for by subject, and the search matches any part of a name', () => {
  const chosen = [{ kind: 'publish', subject: ['b'] }];
  assert.deepEqual(scopeOf({ kind: 'publish', node: '', split: false, chosen }).seriesOf, chosen);
  assert.equal('seriesOf' in scopeOf({ kind: 'publish', chosen: [] }), false);
  assert.equal('seriesOf' in scopeOf({ kind: 'publish', chosen }, { series: false }), false);
  const names = { topic: () => 'HL7 · 3 partycje', other: 'other' };
  const row = { kind: 'publish', subject: ['Wyniki'] };
  assert.equal(matchesSearch(row, names, 'wyn', 'pl'), true);
  assert.equal(matchesSearch(row, names, 'hl7', 'pl'), true);
  assert.equal(matchesSearch(row, names, 'kadry', 'pl'), false);
});

test('every formula prefix a spreadsheet runs is neutralised', () => {
  for (const prefix of ['=', '+', '-', '@', '\t', '\r']) {
    const [, line] = csvLines({ fromMs: 0, toMs: 60_000, rows: [figures({ kind: 'publish', subject: [`${prefix}cmd`] })] }, csvOptions(';'));
    assert.ok(line.includes(`'${prefix}cmd`), JSON.stringify(prefix));
  }
});

test('retention that cut the start of the range, or all of it, is told apart from a covered one', () => {
  const range = { fromMs: 1_000_000, toMs: 5_000_000 };
  assert.equal(coverageOf(range), null);
  assert.equal(coverageOf({ ...range, coveredFromMs: 1_000_000 }), null, 'kept from the start asked for');
  assert.deepEqual(coverageOf({ ...range, coveredFromMs: 3_000_000 }), { sinceMs: 3_000_000, none: false });
  assert.deepEqual(coverageOf({ ...range, coveredFromMs: 5_000_000 }), { sinceMs: 5_000_000, none: true });
  assert.deepEqual(coverageOf({ ...range, coveredFromMs: 9_000_000 }), { sinceMs: 9_000_000, none: true });
  const [, line] = csvLines({ ...range, coveredFromMs: 3_000_000, rows: [figures({ kind: 'publish', subject: ['a'] })] }, csvOptions(';'));
  assert.ok(line.startsWith(`${stamp(3_000_000)};${stamp(5_000_000)};`), 'the file speaks of the time it has figures for');
});

test('a step row is exported under the flow name it carries, without a flow row', () => {
  const row = figures({ kind: 'step', subject: ['f1', 's1'], label: 'Triage', detail: 'Save' });
  const [, line] = csvLines({ fromMs: 0, toMs: 60_000, rows: [row] }, csvOptions(';'));
  assert.deepEqual(line.split(';').slice(4, 8), ['Save', 'Triage', 'f1', 's1']);
});

test('a flow the server names only by its ids is exported by its ids, and by its names when it sends them', () => {
  // What `bus_stats::answer_wire` sends a reader of the public topic before and
  // after the flow moved to a topic the reader may not see
  // (`a_flow_is_named_only_for_a_caller_who_may_see_its_definition_as_it_is_now`).
  const answer = (named) => ({
    fromMs: 0, toMs: 60_000,
    rows: [
      figures({ kind: 'flow', subject: ['flow-1', 'manual'], calls: 3, ...(named ? { label: 'Faktury' } : {}) }),
      figures({ kind: 'step', subject: ['flow-1', 'in'], calls: 2, ...(named ? { label: 'Faktury', detail: 'Odbiór' } : {}) }),
    ],
  });
  // What a caller that kept the names of an earlier answer would hand over: never used.
  const remembered = { flowNames: new Map([['flow-1', 'Faktury']]) };
  const columns = (answer) => csvLines(answer, csvOptions(';', remembered)).slice(1).map((line) => line.split(';').slice(4, 8));
  assert.deepEqual(columns(answer(true)), [['Faktury', 'manual', 'flow-1', ''], ['Odbiór', 'Faktury', 'flow-1', 'in']]);
  assert.deepEqual(columns(answer(false)), [['flow-1', 'manual', 'flow-1', ''], ['in', 'flow-1', 'flow-1', 'in']]);
  // The steps alone (Kroki przepływu): no flow row in the answer either.
  const steps = { ...answer(false), rows: answer(false).rows.filter((r) => r.kind === 'step') };
  assert.deepEqual(columns(steps), [['in', 'flow-1', 'flow-1', 'in']]);
});

test('split by node, every chosen row keeps a line, the busiest nodes first, and what did not fit is counted', () => {
  const onNodes = (subject, count) => Array.from({ length: count }, (_, i) => figures({ kind: 'publish', subject: [subject], nodeId: `${subject}${i}`, calls: 100 - i }));
  const rows = [...onNodes('a', 9), ...onNodes('b', 3)];
  const chosen = [{ kind: 'publish', subject: ['a'] }, { kind: 'publish', subject: ['b'] }];
  const split = splitChosen(chosen, rows);
  assert.equal(split.chosen.length, MAX_CHART_ROWS);
  const nodesOf = (subject) => split.chosen.filter((c) => c.subject[0] === subject).map((c) => c.nodeId);
  assert.deepEqual(nodesOf('a'), ['a0', 'a1', 'a2', 'a3', 'a4']);
  assert.deepEqual(nodesOf('b'), ['b0', 'b1', 'b2']);
  assert.equal(split.dropped, 12 - MAX_CHART_ROWS);
  // Lines already named fit as they are.
  assert.deepEqual(splitChosen(split.chosen, rows), { chosen: split.chosen, dropped: 0 });
});

// The row `bus_stats::a_refused_larger_publish_lifts_the_mean_above_the_maximum_of_the_taken`
// answers: 1024 B and 3072 B taken, 8192 B refused on a topic with a 4096 B limit.
const refusedLarger = figures({ kind: 'publish', subject: ['orders'], calls: 3, records: 3, errors: 1, bytes: 12_288, sizeAvg: 4096, sizeMax: 3072, sizeP50: 1024, sizeP95: 3072 });

test('a mean above the maximum is shown as the server counted it, marked, and exported unchanged', () => {
  // The old cap showed 3,0 / 3,0 KB, which is neither mean.
  assert.equal(fmtSizes(4096, 3072, 'pl'), '4,0 / 3,0 KB *');
  assert.equal(fmtSizes(2048, 3072, 'pl'), '2,0 / 3,0 KB', 'no marker while the mean is within the maximum');
  assert.equal(fmtSizes(3072, 3072, 'pl'), '3,0 / 3,0 KB');
  assert.equal(fmtSizes(null, null, 'pl'), '-');
  const [header, line] = csvLines({ fromMs: 0, toMs: 60_000, rows: [refusedLarger] }, csvOptions(';'));
  assert.equal(header, 'h');
  // from, to, node, kind, subject, detail, flow_id, step_id, calls, records, errors, bytes, size_avg_kb, size_max_kb, size_p50_kb, size_p95_kb
  assert.deepEqual(line.split(';').slice(8, 16), ['3', '3', '1', '12288', '4,0', '3,0', '1,0', '3,0']);
});

test('a node that refused for its version is named with both versions, older or newer than this one', async () => {
  const { missingNodeLine } = await import('./stats-model.js');
  const { T } = await import('./format.js');
  assert.equal(
    missingNodeLine({ nodeId: 'b', reason: 'refused', peerVersion: 4, requiredVersion: 5 }, 'Serwer B', T),
    'Serwer B odmówił odpowiedzi: ma wersję 4 protokołu statystyk, a węzeł, z którego patrzysz, ma 5. Wersje muszą być takie same. Zaktualizuj wszystkie węzły tej instancji.',
  );
  assert.match(missingNodeLine({ reason: 'refused', peerVersion: 6, requiredVersion: 5 }, 'Serwer B', T), /nowszą wersję 6.* ma 5\./);
  // A node of a build before TB-08 sends no number: the reason alone.
  assert.equal(missingNodeLine({ reason: 'refused', peerVersion: null, requiredVersion: null }, 'Serwer B', T), 'Serwer B: Węzeł odmówił odpowiedzi.');
  assert.equal(missingNodeLine({}, 'Serwer B', T), 'Serwer B: Węzeł jest nieosiągalny.');
});
