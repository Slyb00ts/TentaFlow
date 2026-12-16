// =============================================================================
// File: modules/tentabus/stats.test.js
// Description: the Statystyki tab and its CSV window: the live question is
// stated once per change, the switches show what the screen does, the flow of
// the step view is the reader's choice, and no file is made from an answer
// that holds no figures.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { createStatsView } = await import('./stats.js');
const { openStatsExport } = await import('./stats-export.js');

const tick = () => new Promise((r) => setTimeout(r, 0));
const settle = async () => { for (let i = 0; i < 6; i += 1) await tick(); };

const names = { topic: () => '', consumer: () => '', trigger: (c) => c, direction: (k) => k, other: 'other' };
const figures = (o) => ({ calls: 1, records: 1, errors: 0, bytes: 1, ...o });
const answerOf = (rows, o = {}) => ({ fromMs: 0, toMs: 3_600_000, resolutionMs: 60_000, rows, series: [], nodesAnswered: [{ nodeId: 'n1' }], nodesMissing: [], topicsVisible: 1, topicsTotal: 1, ...o });

function mount({ rows = [figures({ kind: 'publish', subject: ['a'] }), figures({ kind: 'publish', subject: ['b'] })], flowRows = [] } = {}) {
  const asked = [];
  const live = [];
  const view = createStatsView({
    query: async (scope) => {
      asked.push(scope);
      return answerOf(scope.kinds[0] === 'flow' ? flowRows : rows);
    },
    setLive: (question) => live.push(question),
    view: () => ({ names, knownNodes: [], canSeeSettings: false, stale: false }),
    nodeName: (id, label) => label || id,
    span: (ms) => `${ms} ms`,
    describeError: (e) => e.message,
    alarmText: () => '',
    openCsv: () => {},
    openSettings: () => {},
  });
  const host = document.createElement('div');
  document.body.appendChild(host);
  const q = (role) => host.querySelector(`[data-role="${role}"]`);
  const change = (role, detail) => q(role).dispatchEvent(new window.CustomEvent('change', { detail, bubbles: true }));
  return { view, host, q, change, asked, live };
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
    flowNames: new Map(), queryAll, describeError: (e) => e.message,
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
