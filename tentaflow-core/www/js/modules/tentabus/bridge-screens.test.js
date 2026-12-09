// =============================================================================
// File: modules/tentabus/bridge-screens.test.js
// Description: The bridge screens as the reader sees them: the list in each
// state (denied, empty, blocked, list), the page's attention alerts and
// secret lines, the requests the API module builds, and the places bridges
// show up on other screens (Dostęp of a topic, Odbiorcy, the overview tile).
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const M = await import('./bridge-model.js');
const { drawBridges, addBlocker, bridgesMode, bridgesFooter } = await import('./bridges.js');
const { drawBridgeDetail, attentionAlerts } = await import('./bridge-detail.js');
const { bridgeApi, setRoutesSequentially } = await import('./bridge-api.js');
const { bridgeRows, keyRows } = await import('./topic-access.js');
const { consumerRows } = await import('./consumers.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const bridge = (o = {}) => ({ bridgeId: 'b1', name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', enabled: true, keyUid: 'K1', address: 'mqtt.szpital.local:8883', extraHosts: 0, tlsMode: 'server', routesOut: 1, routesIn: 1, state: 'running', stateSinceMs: 1_000, stateDetail: '', hostingNodes: 2, lagTotal: 0, msgsTotal: 10, reportedAtMs: 1000, lastError: null, ...o });

function mount(view) {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const moves = [];
  drawBridges(body, { view: () => ({ blockers: [], kinds: ['mqtt'], rates: new Map(), nodeName: (id) => id, instanceLabel: 'Produkcja', nowMs: 2_000_000, ...view }), go: (a) => moves.push(a) });
  return { body, moves };
}

test('a reader without the right sees the explanation and no buttons', () => {
  const { body } = mount({ bridges: null, denied: true });
  assert.equal(bridgesMode({ denied: true }), 'denied');
  assert.match(norm(body.textContent), /Mostki są dla administratorów/);
  assert.equal(body.querySelector('[data-go="add"]'), null);
  assert.equal(body.querySelector('tf-table'), null);
});

test('no bridges: the empty page with "Dodaj mostek"', () => {
  const { body, moves } = mount({ bridges: [] });
  const add = body.querySelector('[data-go="add"]');
  assert.ok(add);
  assert.equal(add.hasAttribute('disabled'), false);
  add.click();
  assert.deepEqual(moves, [{ kind: 'add' }]);
});

test('an older node blocks "Dodaj mostek", an unchecked one does not, and no driver does', () => {
  assert.equal(addBlocker({ kinds: ['mqtt'], blockers: [{ nodeId: 'n1', reason: 'unchecked' }] }), null);
  assert.equal(addBlocker({ kinds: ['mqtt'], blockers: [{ nodeId: 'n1', reason: 'lacks_bridge_support' }] }), 'blockers');
  assert.equal(addBlocker({ kinds: [], blockers: [] }), 'no_driver');
  const blocked = mount({ bridges: [], blockers: [{ nodeId: 'n2', nodeLabel: 'Serwer B', reason: 'lacks_bridge_support' }] });
  assert.equal(blocked.body.querySelector('[data-role="add"]').hasAttribute('disabled'), true);
  assert.match(norm(blocked.body.textContent), /Serwer B ma starszą wersję/);
  const unchecked = mount({ bridges: [], blockers: [{ nodeId: 'n3', nodeLabel: 'Serwer C', reason: 'unchecked' }] });
  assert.equal(unchecked.body.querySelector('[data-role="add"]').hasAttribute('disabled'), false);
});

test('the list: a row per bridge with its state, the rate from counters, a click opens it, a problem is said above', () => {
  const rates = new Map([['b1', 4.2]]);
  const { body, moves } = mount({ bridges: [bridge(), bridge({ bridgeId: 'b2', name: 'mqtt-lab', state: 'access_refused', lastError: { code: 'auth_refused', ms: 1_900_000 } })], rates });
  const table = body.querySelector('[data-role="table"]');
  assert.equal(table.rows.length, 2);
  const lab = table.rows.find((r) => r._name === 'mqtt-lab');
  assert.match(lab.state, /Odmowa logowania/);
  assert.match(lab.err, /Serwer odmówił logowania/);
  assert.match(table.rows.find((r) => r._name === 'mqtt-szpital').rate, /4,2/);
  assert.match(norm(body.textContent), /1 mostek wymaga uwagi/);
  table.dispatchEvent(new window.CustomEvent('row-click', { detail: { row: lab } }));
  assert.deepEqual(moves.at(-1), { kind: 'open', name: 'mqtt-lab' });
  assert.deepEqual(bridgesFooter([bridge(), bridge({ bridgeId: 'b3', lagTotal: 5 })], rates), { bridges: 2, rate: 4, waiting: 5 });
});

const detail = (o = {}) => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, createdAtMs: 1_000, updatedAtMs: 5_000, generation: 3, createdByLabel: 'Anna',
  secretNames: ['password'], secrets: [{ name: 'password', setAtMs: 1_700_000_000_000, setBy: 'u1', setByLabel: 'Anna Kowalska' }],
  config: {
    name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', endpointJson: '{"hosts":["mqtt.szpital.local"],"port":8883,"version":"auto"}', tlsJson: '{"mode":"server"}', authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '',
    routes: [{ routeId: 'r1', direction: 'out', topic: 'wyniki', enabled: true, externalJson: '{"topic":"szpital/wyniki","qos":1,"retain":"never"}', mappingJson: '{"headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '' }],
  },
  ...o,
});

function page(view) {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const moves = [];
  const base = { detail: detail(), summary: bridge(), nodes: [], figures: new Map(), history: null, journal: null, policies: new Map(), section: 'state', canWrite: true, rate: 3, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 };
  drawBridgeDetail(body, { view: () => ({ ...base, ...view }), go: (a) => moves.push(a) });
  return { body, moves };
}

test('a refused login is the first alert and offers the password and the connection', () => {
  const alerts = attentionAlerts({ detail: detail(), summary: bridge({ state: 'access_refused', stateSinceMs: 1_000 }), nowMs: 2_000_000, statusComplete: true, figures: new Map() });
  assert.equal(alerts[0].tone, 'danger');
  assert.deepEqual(alerts[0].actions.map((a) => a[0]), ['password', 'connection']);
  assert.ok(attentionAlerts({ detail: detail({ enabled: false }), summary: bridge({ enabled: false, state: 'bridge_disabled' }), figures: new Map() })[0].actions.some((a) => a[0] === 'enable'));
  assert.equal(attentionAlerts({ detail: detail(), summary: bridge(), figures: new Map(), statusComplete: false }).at(-1).title, 'Nie wszystkie nody odpowiedziały');
});

test('the page shows secrets only as "ustawione ... przez ...", never a value, and the actions move through go()', () => {
  const { body, moves } = page({ section: 'connection' });
  const text = norm(body.textContent);
  assert.match(text, /ustawione .* przez Anna Kowalska/);
  assert.doesNotMatch(body.innerHTML, /hunter2|password":/);
  body.querySelector('[data-act="password"]').click();
  body.querySelector('[data-act="connection"]').click();
  assert.deepEqual(moves.map((m) => m.kind), ['password', 'connection']);
});

test('a reader who cannot change sees no change buttons; the routes list carries each route id', () => {
  const read = page({ section: 'routes', canWrite: false });
  assert.equal(read.body.querySelector('[data-act="route-add"]'), null);
  const write = page({ section: 'routes' });
  const edit = write.body.querySelector('[data-act="route-edit"]');
  edit.click();
  assert.deepEqual(write.moves[0], { kind: 'route-edit', routeId: 'r1', topic: undefined });
});

test('Dane i dostęp marks a rule for a direction the bridge does not have', () => {
  const policies = new Map([['wyniki', [{ subjectType: 'api_key', direction: 'write', fields: ['pesel'] }]]]);
  const { body } = page({ section: 'access', policies });
  assert.match(norm(body.textContent), /nieużywana/);
  assert.ok(body.querySelector('[data-act="preview"]'), 'an outbound topic has the preview');
});

test('API requests carry the instance, the stored updatedAtMs and every route id', async () => {
  const calls = [];
  const api = bridgeApi({ instanceId: () => 'i-1', call: async (kind, request) => { calls.push([kind, request]); return { bridge: { updatedAtMs: calls.length + 10 }, routeId: 'r' }; } });
  const d = detail();
  await api.update(d, { tls: { mode: 'off' } }, true);
  const [kind, request] = calls[0];
  assert.equal(kind, 'busBridgeUpdateRequest');
  assert.equal(request.instanceId, 'i-1');
  assert.equal(request.expectedUpdatedAtMs, 5_000);
  assert.equal(request.confirmUnencrypted, true);
  assert.equal(request.config.routes[0].routeId, 'r1');
  assert.deepEqual(request.config.tls, { mode: 'off' });
  await api.test({ draft: { name: 'x' }, secrets: [{ name: 'password', value: 'p' }] });
  assert.deepEqual(calls.at(-1)[1].secrets, [{ name: 'password', value: 'p' }]);
  calls.length = 0;
  await setRoutesSequentially(api, d, M.routesFromDraft(Object.assign(M.newRouteDraft('both'), { topic: 't', place: 'a/b', filters: 'c/d' })));
  assert.equal(calls.length, 2);
  assert.equal(calls[1][1].expectedUpdatedAtMs, 11, 'the second route is sent against the detail the first one returned');
});

test('Dostęp of a topic names the bridge by its key; its key is not a plain key row', () => {
  const acl = [
    { subjectType: 'api_key', subjectId: 'K1', subjectLabel: 'most', accessLevel: 'allow', action: 'read' },
    { subjectType: 'api_key', subjectId: 'K2', subjectLabel: 'Portal', accessLevel: 'allow', action: 'read' },
  ];
  const rows = bridgeRows({ aclEntries: acl, bridges: [bridge()], details: new Map([['b1', detail()]]), topic: 'wyniki' });
  assert.equal(rows.length, 1);
  assert.deepEqual([rows[0].read, rows[0].write, rows[0].routes.length], [true, false, 1]);
  const keys = keyRows({ aclEntries: acl, keys: null, instanceId: 'i', orgId: 'o', bridges: [bridge()] });
  assert.deepEqual(keys.map((k) => k.keyId), ['K1', 'K2']);
  assert.deepEqual(keys.map((k) => Boolean(k.bridge)), [true, false]);
});

test('a consumer group of a bridge is recognised and can still be paused', () => {
  const groups = [{ group: 'k:K1.br-0123456789abcdef', topic: 'wyniki', keyName: 'most', canAdmin: true }, { group: 'plain', topic: 'wyniki', canAdmin: true }];
  const rows = consumerRows({ groups, stats: null, bridges: [bridge()] });
  assert.equal(rows[0].bridge.bridge.name, 'mqtt-szpital');
  assert.equal(rows[0].canAdmin, true);
  assert.equal(rows[1].bridge, null);
  assert.equal(rows[1].canAdmin, true);
});

test('the overview tile counts what runs and what needs a person', () => {
  const t = M.overviewTile([bridge(), bridge({ bridgeId: 'b2', state: 'access_refused' }), bridge({ bridgeId: 'b3', enabled: false, state: 'bridge_disabled' })]);
  assert.deepEqual([t.total, t.running, t.problems, t.paused], [3, 1, 1, 1]);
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
