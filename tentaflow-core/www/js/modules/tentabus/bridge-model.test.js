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

test('filters and counts: problems and paused are separate sets', () => {
  const list = [bridge({ name: 'a' }), bridge({ name: 'b', state: 'access_refused' }), bridge({ name: 'c', enabled: false, state: 'bridge_disabled' })];
  const { rows, counts } = M.filterBridges(list, { filter: 'problems' });
  assert.deepEqual(rows.map((r) => r.name), ['b']);
  assert.deepEqual(counts, { all: 3, problems: 1, paused: 1 });
  assert.deepEqual(M.filterBridges(list, { query: 'C' }).rows.map((r) => r.name), ['c']);
});

test('unchecked blockers never hold the add button; the others do', () => {
  const blockers = [{ nodeId: 'n1', reason: 'unchecked' }, { nodeId: 'n2', reason: 'lacks_bridge_support' }];
  assert.deepEqual(M.blockingBlockers(blockers).map((b) => b.nodeId), ['n2']);
  assert.deepEqual(M.uncheckedBlockers(blockers).map((b) => b.nodeId), ['n1']);
});

test('create refusal lists the nodes that are not ready', () => {
  const got = M.parseNodesNotReady('bus.bridge_nodes_not_ready: serwer-b=lacks_bridge_support,n3=not_answering');
  assert.deepEqual(got.map((b) => [b.nodeId, b.reason]), [['serwer-b', 'lacks_bridge_support'], ['n3', 'not_answering']]);
});

test('error codes are recognised only for bridge screens', () => {
  assert.equal(M.bridgeErrorCode('bus.bridge_changed: x'), 'bridge_changed');
  assert.equal(M.bridgeErrorCode("bus.topic_used_by_bridge: 'a' by 'b'"), 'topic_used_by_bridge');
  assert.equal(M.bridgeErrorCode('bus.topic_not_found'), null);
  assert.equal(M.bridgeErrorText('network down'), null);
});

test('names and hosts follow the server rules', () => {
  assert.equal(M.bridgeNameProblem(''), 'empty');
  assert.equal(M.bridgeNameProblem('-a'), 'invalid');
  assert.equal(M.bridgeNameProblem('A'), 'invalid');
  assert.equal(M.bridgeNameProblem('a', ['a']), 'taken');
  assert.equal(M.bridgeNameProblem('mqtt-1'), null);
  assert.equal(M.hostProblem('user@host'), 'invalid');
  assert.equal(M.hostProblem('mqtt://h'), 'invalid');
  assert.equal(M.hostProblem('mqtt.local'), null);
  assert.equal(M.portValue('70000'), null);
  assert.equal(M.portValue('8883'), 8883);
});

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

test('connection problems: plain needs a name and a password, external needs mutual', () => {
  const d = M.newConnectionDraft();
  d.host = 'h';
  assert.deepEqual(Object.keys(M.connectionProblems(d)).sort(), ['password', 'username']);
  assert.equal(M.connectionProblems(d, { secretsSet: ['password'] }).password, undefined);
  d.login = 'external';
  assert.equal(M.connectionProblems(d).login, 'needs_mutual');
  d.keepaliveS = '1';
  assert.equal(M.connectionProblems(d).keepaliveS, 'range');
});

test('connection round trip from a stored config', () => {
  const draft = M.connectionDraftFromConfig({ kind: 'mqtt', endpointJson: '{"hosts":["h"],"port":1883,"version":"v3","max_inflight":5}', tlsJson: '{"mode":"off"}', authJson: '{"mechanism":"plain","username":"u"}', limitsJson: '' });
  assert.equal(draft.version, 'v3');
  assert.equal(draft.maxInflight, '5');
  assert.equal(draft.login, 'plain');
  assert.equal(M.configUnencrypted({ tlsJson: '{"mode":"off"}' }), true);
  assert.equal(M.hostsChanged({ hosts: ['a'], port: 1 }, { hosts: ['A'], port: 1 }), false);
  assert.equal(M.hostsChanged({ hosts: ['a'], port: 1 }, { hosts: ['b'], port: 1 }), true);
});

test('out route and in route map confirmations, retain and on_reject as JSON text', () => {
  const d = M.newRouteDraft('both');
  Object.assign(d, { topic: 'wyniki', place: 'szpital/wyniki', filters: 'ext/in\next/in2', confirmOut: 'exact', retain: 'header', confirmIn: 'none', retained: 'ignore', onReject: 'drop' });
  const [out, inn] = M.routesFromDraft(d);
  assert.equal(out.external.qos, 2);
  assert.equal(out.external.retain, 'from_header');
  assert.deepEqual(inn.external, { filters: ['ext/in', 'ext/in2'], qos: 0, retained: 'ignore' });
  assert.equal(inn.onReject, '"drop"');
  assert.equal(out.onReject, undefined);
  assert.deepEqual(out.loopGuard, { hops_max: 3, allow_echo: false });
});

test('editing a route keeps its id and the mapping keys the form does not show', () => {
  const stored = { routeId: 'r-1', direction: 'out', topic: 't', enabled: true, externalJson: '{"topic":"a","qos":1,"retain":"never"}', mappingJson: '{"key":"expr","headers":{"copy":"all","extra":{"x":"1"}}}', loopGuardJson: '{}', onRejectJson: '' };
  const d = M.routeToDraft(stored);
  assert.equal(d.routeId, 'r-1');
  d.headers = 'none';
  const [route] = M.routesFromDraft(d, { out: stored });
  assert.equal(route.routeId, 'r-1');
  assert.equal(route.mapping.key, 'expr');
  assert.deepEqual(route.mapping.headers, { copy: 'none', extra: { x: '1' } });
});

test('loop rule: v5 only the same place, other versions any matching filter, allow_echo waives', () => {
  const out = { direction: 'out', enabled: true, externalJson: '{"topic":"a/b"}', loopGuardJson: '{}' };
  const inn = (f, guard = '{}') => ({ direction: 'in', enabled: true, externalJson: JSON.stringify({ filters: [f] }), loopGuardJson: guard });
  assert.ok(M.routeLoop([out, inn('a/#')], 'auto'));
  assert.equal(M.routeLoop([out, inn('a/#')], 'v5'), null);
  assert.ok(M.routeLoop([out, inn('a/b')], 'v5'));
  assert.equal(M.routeLoop([out, inn('a/b', '{"allow_echo":true}')], 'auto'), null);
  const d = M.newRouteDraft('both');
  Object.assign(d, { place: 'a/b', filters: '+/b' });
  assert.equal(M.draftLoop(d, 'v3'), true);
  assert.equal(M.draftLoop(d, 'v5'), false);
});

test('route problems: needs a place, a filter list within limits, no shared subscriptions', () => {
  const d = M.newRouteDraft('both');
  d.topic = 'wyniki';
  assert.deepEqual(Object.keys(M.routeProblems(d)).sort(), ['filters', 'place']);
  d.place = 'a/b'; d.filters = '$share/g/x';
  assert.equal(M.routeProblems(d).filters, 'shared');
  d.filters = 'a/#/b';
  assert.equal(M.routeProblems(d).filters, 'invalid');
  assert.equal(M.routeProblems({ ...d, filters: 'a/#', topic: '__x' }).topic, 'reserved');
});

test('update config sends every route with its id and passes stored text through', () => {
  const detail = { config: { name: 'n', kind: 'mqtt', environment: 'prod', endpointJson: '{"a":1}', tlsJson: '{}', authJson: '{}', limitsJson: '', routes: [{ routeId: 'r1', direction: 'out', topic: 't', enabled: true, externalJson: '{}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '' }] } };
  const cfg = M.buildUpdateConfig(detail, { tls: { mode: 'off' } });
  assert.equal(cfg.routes[0].routeId, 'r1');
  assert.equal(cfg.endpoint, '{"a":1}');
  assert.deepEqual(cfg.tls, { mode: 'off' });
});

test('rights of routes: read for out, write for in', () => {
  const rows = M.rightsOf([{ topic: 'a', direction: 'out' }, { topic: 'a', direction: 'in' }, { topic: 'b', direction: 'in' }]);
  assert.deepEqual(rows.map((r) => [r.topic, r.read, r.write]), [['a', true, true], ['b', false, true]]);
});

test('rate comes from counters and is ignored when a counter goes back', () => {
  assert.equal(M.rateBetween({ reportedAtMs: 0, msgsTotal: 0 }, { reportedAtMs: 2000, msgsTotal: 10 }), 5);
  assert.equal(M.rateBetween({ reportedAtMs: 0, msgsTotal: 10 }, { reportedAtMs: 2000, msgsTotal: 1 }), null);
  assert.equal(M.rateBetween(null, {}), null);
});

test('key and group lock rules', () => {
  const list = [bridge()];
  assert.equal(M.bridgeOfGroup('k:K1.br-abc', list).routeId, 'abc');
  assert.equal(M.bridgeOfGroup('k:K2.br-abc', list), null);
  assert.equal(M.bridgeOfGroup('plain', list), null);
  const s = M.scopeTopicsText([1, 2, 3, 4].map((n) => ({ topic: `t${n}`, action: 'read', accessLevel: 'allow' })));
  assert.equal(s.reads, 't1, t2, t3 +1');
});

test('test rows word the steps and skipped ones', () => {
  const rows = M.testRows([{ step: 'config', ok: true, ms: 1, messageCode: 'ok' }, { step: 'address', ok: false, ms: 2, messageCode: 'address_unresolved', hintCode: 'check_address', detail: 'hosts=1 timeout=1' }, { step: 'connect', ok: false, ms: 0, messageCode: 'skipped' }]);
  assert.deepEqual(rows.map((r) => r.result), ['ok', 'err', 'skip']);
  assert.equal(M.testSummary({ ok: false, steps: [{ step: 'address', ok: false, messageCode: 'x' }] }).step, 'address');
});

test('group of figures sums routes of fresh nodes only', () => {
  const f = M.routeFigures([
    { stale: false, routes: [{ routeId: 'r', msgs: 2, lag: 1, state: 'running' }] },
    { stale: false, routes: [{ routeId: 'r', msgs: 3, lag: 0, state: 'idle' }] },
    { stale: true, routes: [{ routeId: 'r', msgs: 100 }] },
  ]);
  assert.equal(f.get('r').msgs, 5);
  assert.equal(f.get('r').state, 'running');
});
