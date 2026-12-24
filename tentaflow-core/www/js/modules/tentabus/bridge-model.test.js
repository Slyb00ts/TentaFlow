// =============================================================================
// File: modules/tentabus/bridge-model.test.js
// Description: The bridge model: state filters, blockers, the refusal codes,
// the UI draft to config mapping (PLAN-M5-MOSTKI.md 16.7), the loop rule,
// route ids on update and the lock rules of a bridge's key and consumers.
// =============================================================================

import './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
const M = await import('./bridge-model.js');

const bridge = (o) => ({ bridgeId: 'b1', name: 'mqtt-a', kind: 'mqtt', enabled: true, state: 'running', address: 'h:1883', extraHosts: 0, routesOut: 1, routesIn: 0, keyUid: 'K1', ...o });

test('connection draft maps to endpoint, tls and auth; secrets stay out', () => {
  const d = M.newConnectionDraft();
  Object.assign(d, { host: 'mqtt.local', port: '8883', version: 'v5', security: 'mutual', certPem: 'CERT', caPem: 'CA', login: 'external', keepaliveS: '60' });
  d.secrets.clientKeyPem = 'KEY';
  const s = M.connectionSections(d);
  assert.deepEqual(s.endpoint, { hosts: ['mqtt.local'], port: 8883, version: 'v5', keepalive_s: 60 });
  assert.deepEqual(s.tls, { mode: 'mutual', ca_pem: 'CA', client_cert_pem: 'CERT' });
  assert.deepEqual(s.auth, { mechanism: 'external' });
  assert.equal(JSON.stringify(s).includes('KEY'), false);
  assert.deepEqual(M.draftSecrets(d), [{ name: 'client_key_pem', value: 'KEY' }]);
});

// ---------------------------------------------------------------------------
// TB-08: the leave to connect a journal without TLS, the names of the statistics
// ---------------------------------------------------------------------------

test('a journal allowed to go without TLS keeps the leave in its endpoint, and a journal without it reads as not allowed', () => {
  const d = M.newConnectionDraft('message_log');
  Object.assign(d, { host: 'pg.local', database: 'logs', security: 'off', allowPlain: true });
  const allowed = M.connectionSections(d).endpoint;
  assert.equal(allowed.allow_unencrypted, true);
  const back = M.connectionDraftFromConfig({ kind: 'message_log', endpointJson: JSON.stringify(allowed), tlsJson: '', authJson: '{"username":"journal"}' });
  assert.equal(back.allowPlain, true);
  // Taken back, the key goes: a journal saved before the setting existed reads the same as one that never had it.
  const taken = M.connectionSections({ ...back, allowPlain: false }, { endpointJson: JSON.stringify(allowed) }).endpoint;
  assert.equal('allow_unencrypted' in taken, false);
  assert.equal(M.connectionDraftFromConfig({ kind: 'message_log', endpointJson: JSON.stringify(taken) }).allowPlain, false);
  // A journal in a file has no connection to allow.
  const file = M.connectionSections({ ...d, backend: 'sqlite' }, { endpointJson: JSON.stringify(allowed) }).endpoint;
  assert.equal('allow_unencrypted' in file, false);
  // The server's refusal names the box that allows it.
  assert.match(M.bridgeErrorText('bus.bridge_invalid: tls: a connection without TLS is off (unencrypted_not_allowed)'), /„Zezwól na połączenie bez szyfrowania"/);
});

test('a table that takes a name of the statistics is a warning row of a test that still works', () => {
  const steps = [
    { step: 'connect', ok: true, messageCode: 'ok', ms: 5, detail: '' },
    { step: 'names', ok: true, messageCode: 'names_taken', ms: 3, detail: 'schema=tentabus table=traffic_stats_minute count=2' },
  ];
  const [, names] = M.testRows(steps, String, [], 'message_log');
  assert.deepEqual([names.label, names.result], ['Nazwy tabel', 'warn']);
  assert.equal(names.text, 'W schemacie „tentabus" istnieje tabela traffic_stats_minute, która nie jest tabelą statystyk ruchu.');
  assert.deepEqual(M.namesTaken({ ok: true, steps }), { schema: 'tentabus', table: 'traffic_stats_minute', count: 2 });
  assert.deepEqual(M.testSummary({ ok: true, steps }), { ok: true, tone: 'success', step: null });
  // Free names, and a check that could not run: neither is a collision.
  const free = [{ step: 'names', ok: true, messageCode: 'ok', ms: 3, detail: '' }];
  assert.equal(M.namesTaken({ steps: free }), null);
  assert.equal(M.testRows(free)[0].result, 'ok');
  const unknown = [{ step: 'names', ok: true, messageCode: 'ok', ms: 3, detail: 'unknown' }];
  assert.equal(M.namesTaken({ steps: unknown }), null);
  assert.equal(M.testRows(unknown)[0].result, 'skip');
});

// ---------------------------------------------------------------------------
// Kafka
// ---------------------------------------------------------------------------

test('a Kafka connection draft builds a strict endpoint and a SCRAM login, and reads back from the config', () => {
  const draft = Object.assign(M.newConnectionDraft('kafka'), { host: 'k1:9092', extraHosts: ['k2:9092'], port: '', clientId: 'tentabus-lab', compression: 'zstd', login: 'scram512', username: 'most', fetchMaxBytes: '2097152' });
  const endpoint = M.buildEndpoint(draft);
  assert.deepEqual(endpoint.hosts, ['k1:9092', 'k2:9092']);
  assert.equal(endpoint.client_id, 'tentabus-lab');
  assert.equal(endpoint.compression, 'zstd');
  assert.equal(endpoint.fetch_max_bytes, 2_097_152);
  assert.equal('version' in endpoint, false);
  assert.deepEqual(M.buildAuth(draft), { mechanism: 'scram_sha_512', username: 'most' });
  const back = M.connectionDraftFromConfig({ kind: 'kafka', endpointJson: JSON.stringify(endpoint), tlsJson: '{"mode":"server"}', authJson: JSON.stringify(M.buildAuth(draft)), limitsJson: '' });
  assert.deepEqual([back.login, back.compression, back.clientId, back.fetchMaxBytes], ['scram512', 'zstd', 'tentabus-lab', '2097152']);
  assert.equal(M.buildEndpoint(Object.assign(M.newConnectionDraft('kafka'), { host: 'k1', port: '9092' })).compression, undefined, 'lz4 is what the server uses when absent');
});

test('a Kafka in route needs topics and a time in range, an out route a partition only when it is fixed', () => {
  const inn = Object.assign(M.newRouteDraft('in', 'kafka'), { topic: 't', filters: 'a\nb', start: 'timestamp', startAt: '', maxPartitions: '300' });
  const problems = M.routeProblems(inn);
  assert.ok(problems.startAt, 'a start time is needed');
  assert.ok(problems.maxPartitions, 'at most 256 partitions');
  const out = Object.assign(M.newRouteDraft('out', 'kafka'), { topic: 't', place: 'wyniki', partitioner: 'fixed', partition: '' });
  assert.ok(M.routeProblems(out).partition);
  const [stored] = M.routesFromDraft(Object.assign(out, { partition: '3' }));
  assert.deepEqual(stored.external, { topic: 'wyniki', partitioner: 'fixed', partition: 3 });
  const [read] = M.routesFromDraft(Object.assign(M.newRouteDraft('in', 'kafka'), { topic: 't', filters: 'a\nb', maxPartitions: '32' }));
  assert.deepEqual(read.external, { topics: ['a', 'b'], start: 'latest', max_partitions: 32 });
});

test('the read position of a route: what waits is the sum over partitions, ordered by topic and partition', () => {
  const figure = { positions: [
    { topic: 'b', partition: 0, nextOffset: 5, highWatermark: 9, lastTsMs: 100 },
    { topic: 'a', partition: 1, nextOffset: 7, highWatermark: 7, lastTsMs: 300 },
    { topic: 'a', partition: 0, nextOffset: 10, highWatermark: 12, lastTsMs: 200 },
  ] };
  const f = M.cursorFigures(figure);
  assert.equal(f.waiting, 6);
  assert.equal(f.lastTsMs, 300);
  assert.deepEqual(f.positions.map((p) => `${p.topic}${p.partition}`), ['a0', 'a1', 'b0']);
  assert.equal(M.positionsText(f.positions), 'a:p0 10 · a:p1 7 · b:p0 5');
  assert.equal(M.cursorFigures(null).waiting, null);
  const many = Array.from({ length: 12 }, (_, i) => ({ topic: 't', partition: i, nextOffset: i, highWatermark: i }));
  assert.match(M.positionsText(many), /\+4$/);
  assert.equal(M.bridgeErrorKey('bridge_cursor_conflict'), 'cursor.err.conflict');
  assert.equal(M.bridgeErrorKey('bridge_not_found'), 'errors.bridge_not_found');
});

test('route figures add up the counters of an in route over the nodes, deduplicated and fenced included', () => {
  const node = (ts, dedup, fenced) => ({ tsMs: ts, routes: [{ routeId: 'r1', direction: 'in', topic: 't', state: 'running', sinceMs: 1, lag: 0, msgs: 5, deduplicated: dedup, fenced }] });
  const f = M.routeFigures([node(1, 3, 1), node(2, 4, 0), { tsMs: 3, routes: [{ routeId: 'r1', direction: 'in', topic: 't', state: 'running' }] }]).get('r1');
  assert.deepEqual([f.deduplicated, f.fenced], [7, 1]);
});

test('a read position from the saved cursor has no end to count from, and a dry run is summed per direction', () => {
  const saved = { state: 'paused_by_admin', positions: [{ topic: 'a', partition: 0, nextOffset: 10, highWatermark: -1, lastTsMs: 0 }] };
  const f = M.cursorFigures(saved);
  assert.equal(f.waiting, null, 'an end of -1 is unknown, never a count');
  assert.equal(f.live, false);
  const preview = M.cursorPreview({
    previous: [{ topic: 'a', partition: 0, nextOffset: 10 }, { topic: 'a', partition: 1, nextOffset: 7 }],
    positions: [{ topic: 'a', partition: 0, nextOffset: 15 }, { topic: 'a', partition: 1, nextOffset: 2 }],
  });
  assert.deepEqual(preview, { skipped: 5, again: 5, partitions: 2, known: true });
  assert.equal(M.cursorPreview({ previous: [], positions: [{ topic: 'a', partition: 0, nextOffset: 3 }] }).known, false);
});

test('the Kafka places check names every bad topic, keeps the good ones and is a warning, not a failed connection', () => {
  const steps = [
    { step: 'connect', ok: true, ms: 5, messageCode: 'ok', hintCode: '', detail: 'login=none' },
    { step: 'places', ok: false, ms: 9, messageCode: 'place_missing', hintCode: 'check_places', detail: 'route=r1 ok=1 place=r1:topic_not_found:finanse.faktury:-:- place=r3:partition_not_found:his.zlecenia:9:6' },
  ];
  const routes = [
    { routeId: 'r1', direction: 'out', topic: 't1', externalJson: '{"topic":"finanse.faktury","partitioner":"key"}' },
    { routeId: 'r2', direction: 'out', topic: 't2', externalJson: '{"topic":"his.przyjecia","partitioner":"key"}' },
    { routeId: 'r3', direction: 'out', topic: 't3', externalJson: '{"topic":"his.zlecenia","partitioner":"fixed","partition":9}' },
  ];
  const rows = M.testRows(steps, String, routes, 'kafka');
  assert.deepEqual(rows.map((r) => r.result), ['ok', 'err', 'err', 'ok']);
  assert.match(rows[1].label, /finanse\.faktury/);
  assert.match(rows[2].text, /ma 6 partycji.*partycji numer 9/);
  assert.match(rows[3].label, /his\.przyjecia/);
  assert.equal(M.testSummary({ steps }, 'kafka').tone, 'warning');
  assert.equal(M.testSummary({ steps }, '').tone, 'danger');
  assert.match(rows[0].text, /bez logowania/);
});

test('a port typed into a host is checked, a date more than a day ahead is its own problem and a duplicate topic too', () => {
  assert.equal(M.hostProblem('k1:99999', 'kafka'), 'port_range');
  assert.equal(M.hostProblem('[::1]:0', 'kafka'), 'port_range');
  assert.equal(M.hostProblem('k1:9092', 'kafka'), null);
  assert.equal(M.startTimeProblem('2099-01-01 10:00', Date.UTC(2026, 0, 1)), 'future');
  assert.equal(M.startTimeProblem('jutro', Date.UTC(2026, 0, 1)), 'invalid');
  const draft = { ...M.newRouteDraft('in', 'kafka'), topic: 't', filters: 'a, a' };
  assert.equal(M.routeProblems(draft, { topics: ['t'] }).filters, 'duplicate');
});

test('a journal route with confirmed full content is named apart from a masked one', () => {
  const route = (external) => ({ topic: 'orders', externalJson: JSON.stringify(external) });
  assert.equal(M.journalContentMode(route({ content_mode: 'content_masked' })), 'content_masked');
  assert.equal(M.journalContentMode(route({ content_mode: 'content_masked', store_full_content_topic: 'orders' })), 'content_full');
  assert.equal(M.journalContentMode(route({ content_mode: 'metadata' })), 'metadata');
});

// ---------------------------------------------------------------------------
// A password on its way to the other nodes
// ---------------------------------------------------------------------------

test('a node whose password has not arrived yet waits for it instead of reporting a refusal', () => {
  const [a, b, quiet] = M.nodeRows([
    { nodeId: 'a', nodeLabel: 'A', state: 'running', sinceMs: 1, tsMs: 2 },
    { nodeId: 'b', nodeLabel: 'B', state: 'idle', detailCode: 'secret_awaited', detail: 'secret=password', sinceMs: 1, tsMs: 2 },
    { nodeId: 'c', nodeLabel: 'C', state: 'idle', sinceMs: 1, tsMs: 2 },
  ]);
  assert.equal(a.state, 'running');
  assert.equal(b.state, 'waiting_for_secret');
  assert.equal(M.stateLabel(b.state), 'Czeka na sekret');
  assert.equal(M.stateTone(b.state), 'warn');
  assert.equal(b.detail, 'Sekret „hasło” jeszcze nie dotarł na ten węzeł. Sekrety docierają na pozostałe węzły chwilę po mostku.');
  assert.equal(M.isProblem(b), false);
  assert.equal(quiet.state, 'idle');
  // The list row of a bridge that no node can start yet reads the same; a refusal stays a refusal.
  assert.equal(M.rowAsShown(bridge({ state: 'idle', stateDetailCode: 'secret_awaited' })).state, 'waiting_for_secret');
  const refused = bridge({ state: 'access_refused', stateDetailCode: 'secret_missing' });
  assert.equal(M.rowAsShown(refused), refused);
});
