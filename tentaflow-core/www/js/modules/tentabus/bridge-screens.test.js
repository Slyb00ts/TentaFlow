// =============================================================================
// File: modules/tentabus/bridge-screens.test.js
// Description: The page of a Kafka bridge as the reader sees it: the
// read-position card and the counters of an in route, rewritten in place.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { drawBridgeDetail, attentionAlerts } = await import('./bridge-detail.js');
const M = await import('./bridge-model.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const bridge = (o = {}) => ({ bridgeId: 'b1', name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', enabled: true, keyUid: 'K1', address: 'mqtt.szpital.local:8883', extraHosts: 0, tlsMode: 'server', routesOut: 1, routesIn: 1, state: 'running', stateSinceMs: 1_000, stateDetail: '', hostingNodes: 2, lagTotal: 0, msgsTotal: 10, reportedAtMs: 1000, lastError: null, ...o });
const detail = (o = {}) => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, createdAtMs: 1_000, updatedAtMs: 5_000, generation: 3, createdByLabel: 'Anna',
  secretNames: ['password'], secrets: [{ name: 'password', setAtMs: 1_700_000_000_000, setBy: 'u1', setByLabel: 'Anna Kowalska' }],
  config: {
    name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', endpointJson: '{"hosts":["mqtt.szpital.local"],"port":8883,"version":"auto"}', tlsJson: '{"mode":"server"}', authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '',
    routes: [{ routeId: 'r1', direction: 'out', topic: 'wyniki', enabled: true, externalJson: '{"topic":"szpital/wyniki","qos":1,"retain":"never"}', mappingJson: '{"headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '' }],
  },
  ...o,
});

test('the read-position card writes its cells in place on every poll and keeps its rows', () => {
  const d = detail({ config: { ...detail().config, name: 'kafka-lab', kind: 'kafka', endpointJson: '{"hosts":["k1:9092"],"port":9092}', authJson: '{"mechanism":"none"}', routes: [{ routeId: 'k1', direction: 'in', topic: 'wyniki', enabled: true, externalJson: '{"topics":["lab.in"],"start":"latest"}', mappingJson: '{"key":"record_key","headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '"quarantine"' }] } });
  const figure = (next) => new Map([['k1', { positions: [{ topic: 'lab.in', partition: 0, nextOffset: next, highWatermark: 100, lastTsMs: 1_900_000 }] }]]);
  const body = document.createElement('div');
  document.body.appendChild(body);
  let current = figure(40);
  drawBridgeDetail(body, { view: () => ({ detail: d, summary: bridge({ kind: 'kafka' }), nodes: [], figures: current, history: null, journal: null, policies: new Map(), section: 'advanced', canWrite: true, rate: 0, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 }), go: () => {} });
  const row = body.querySelector('tr[data-cursor-route="k1"]');
  assert.ok(row);
  assert.match(norm(row.querySelector('[data-cell="waiting"]').textContent), /60/);
  const button = row.querySelector('[data-act="cursor-move"]');
  assert.ok(button);
  current = figure(90);
  drawBridgeDetail(body, { view: () => ({ detail: d, summary: bridge({ kind: 'kafka' }), nodes: [], figures: current, history: null, journal: null, policies: new Map(), section: 'advanced', canWrite: true, rate: 0, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 }), go: () => {} });
  assert.equal(body.querySelector('tr[data-cursor-route="k1"]'), row, 'the row is the same element');
  assert.equal(row.querySelector('[data-act="cursor-move"]'), button, 'the button is the same element');
  assert.match(norm(row.querySelector('[data-cell="waiting"]').textContent), /10/);
});

test('the routes table says how many messages an in route skipped, and rewrites that cell in place', () => {
  const d = detail({ config: { ...detail().config, kind: 'kafka', endpointJson: '{"hosts":["k1:9092"],"port":9092}', authJson: '{"mechanism":"none"}', routes: [{ routeId: 'k1', direction: 'in', topic: 'wyniki', enabled: true, externalJson: '{"topics":["lab.in"],"start":"latest"}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '"quarantine"' }] } });
  const body = document.createElement('div');
  document.body.appendChild(body);
  const draw = (deduplicated, fenced) => drawBridgeDetail(body, { view: () => ({ detail: d, summary: bridge({ kind: 'kafka' }), nodes: [], figures: new Map([['k1', { routeId: 'k1', direction: 'in', topic: 'wyniki', state: 'running', msgs: 5, lag: 0, rejected: 0, deduplicated, fenced, positions: [] }]]), history: null, journal: null, policies: new Map(), section: 'state', canWrite: true, rate: 0, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 }), go: () => {} });
  draw(0, 0);
  assert.match(norm(body.textContent), /Pominięto jako powtórki: 0/, 'an in route always says it');
  draw(12, 3);
  assert.match(norm(body.textContent), /Pominięto jako powtórki: 12/);
  assert.match(norm(body.textContent), /Pominięto po przesunięciu miejsca czytania: 3/);
});

test('a bridge waiting for its password says so and does not ask for a new one', () => {
  const summary = M.rowAsShown(bridge({ state: 'idle', stateDetailCode: 'secret_awaited', stateDetail: 'secret=password' }));
  const alerts = attentionAlerts({ detail: detail(), summary, figures: new Map(), nowMs: 2_000_000 });
  assert.deepEqual(alerts.map((a) => [a.tone, a.title, a.actions.length]), [['info', 'Mostek czeka na sekret', 0]]);
  assert.equal(alerts[0].text, 'Sekret „hasło” jeszcze nie dotarł na ten węzeł. Sekrety docierają na pozostałe węzły chwilę po mostku. Mostek połączy się sam, gdy sekret dotrze.');
});
