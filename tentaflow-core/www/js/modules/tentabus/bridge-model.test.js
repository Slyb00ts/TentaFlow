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
  const stored = { routeId: 'r-1', direction: 'out', topic: 't', enabled: true, externalJson: '{"topic":"a","qos":1,"retain":"never"}', mappingJson: '{"key":"expr","headers":{"copy":"all","extra":{"x":{"cel":"1"}}}}', loopGuardJson: '{}', onRejectJson: '' };
  const d = M.routeToDraft(stored);
  assert.equal(d.routeId, 'r-1');
  d.headers = 'none';
  const [route] = M.routesFromDraft(d, { out: stored });
  assert.equal(route.routeId, 'r-1');
  assert.equal(route.mapping.key, 'expr');
  assert.deepEqual(route.mapping.headers, { copy: 'none', extra: { x: { cel: '1' } } });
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

test('the places step words a missing place, a refused one, a queue to create and a kind with no places', () => {
  assert.equal(M.TEST_STEPS.at(-1), 'places');
  const row = (over) => M.testRows([{ step: 'places', ok: true, ms: 3, messageCode: 'ok', detail: '', ...over }])[0];
  const missing = row({ ok: false, messageCode: 'place_missing', hintCode: 'check_places', detail: 'route=r1' });
  assert.equal(missing.result, 'err');
  assert.equal(missing.text, M.TB('test.msg.place_missing'));
  assert.equal(missing.hint, M.TB('test.hint.check_places'));
  assert.equal(missing.label, M.TB('test.step.places'));
  const refused = row({ ok: false, messageCode: 'place_refused', hintCode: 'check_places', detail: 'route=r1' });
  assert.equal(refused.text, M.TB('test.msg.place_refused'));
  assert.notEqual(refused.text, M.TB('test.msg.unknown'));
  for (const [detail, key] of [['places=2', 'test.ok.places'], ['create', 'test.ok.places_create']]) {
    const ok = row({ detail });
    assert.equal(ok.result, 'ok');
    assert.equal(ok.text, M.TB(key));
  }
  const none = row({ detail: 'none' });
  assert.equal(none.result, 'skip');
  assert.notEqual(none.text, M.TB('test.ok.places'));
  assert.equal(M.testSummary({ ok: false, steps: [{ step: 'connect', ok: true }, { step: 'places', ok: false, messageCode: 'place_missing' }] }).step, 'places');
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

// ---------------------------------------------------------------------------
// RabbitMQ (AMQP 0-9-1)
// ---------------------------------------------------------------------------

const amqpDraft = (over = {}) => Object.assign(M.newConnectionDraft('amqp'), { host: 'rabbit.lab.local', username: 'tentaflow', ...over });

test('a RabbitMQ draft starts on 5671 with the virtual host "/" and a name and password login', () => {
  const d = M.newConnectionDraft('amqp');
  assert.deepEqual([d.kind, d.port, d.vhost, d.login, d.version], ['amqp', '5671', '/', 'plain', '']);
  assert.deepEqual(M.loginModes('amqp'), ['plain', 'external']);
  assert.deepEqual(M.loginModes('mqtt'), ['none', 'plain', 'external']);
  assert.deepEqual(M.advancedEndpoint('amqp').map((a) => a[0]), ['heartbeat_s', 'connect_timeout_ms', 'request_timeout_ms']);
  assert.equal(M.newConnectionDraft('mqtt').port, '8883');
});

test('the port follows the security: 5671 and 5672 for RabbitMQ, 8883 and 1883 for MQTT, a typed port stays', () => {
  assert.equal(M.portAfterSecurity('amqp', 'off', '5671'), '5672');
  assert.equal(M.portAfterSecurity('amqp', 'server', '5672'), '5671');
  assert.equal(M.portAfterSecurity('amqp', 'mutual', '5672'), '5671');
  assert.equal(M.portAfterSecurity('amqp', 'off', '8883'), null);
  assert.equal(M.portAfterSecurity('amqp', 'off', '5700'), null);
  assert.equal(M.portAfterSecurity('mqtt', 'off', '8883'), '1883');
  assert.equal(M.portAfterSecurity('mqtt', 'off', '5671'), null);
});

test('RabbitMQ endpoint: the virtual host, the heartbeat, and never a protocol version', () => {
  const d = amqpDraft({ vhost: '/lab', keepaliveS: '15', connectTimeoutMs: '5000', requestTimeoutMs: '20000' });
  const s = M.connectionSections(d);
  assert.deepEqual(s.endpoint, { hosts: ['rabbit.lab.local'], port: 5671, vhost: '/lab', heartbeat_s: 15, connect_timeout_ms: 5000, request_timeout_ms: 20000 });
  assert.equal('version' in s.endpoint, false);
  assert.deepEqual(s.auth, { mechanism: 'plain', username: 'tentaflow' });
  assert.deepEqual(M.connectionSections(amqpDraft()).endpoint, { hosts: ['rabbit.lab.local'], port: 5671, vhost: '/' });
});

test('RabbitMQ connection problems: the virtual host, the heartbeat range, no MQTT-only setting is judged', () => {
  const d = amqpDraft({ secrets: { password: 'p', clientKeyPem: '', clientKeyPassword: '' } });
  assert.deepEqual(M.connectionProblems(d), {});
  assert.equal(M.connectionProblems({ ...d, vhost: '' }).vhost, 'invalid');
  assert.equal(M.connectionProblems({ ...d, vhost: 'a\nb' }).vhost, 'invalid');
  assert.equal(M.connectionProblems({ ...d, vhost: 'é'.repeat(128) }).vhost, 'invalid', '256 bytes');
  assert.equal(M.connectionProblems({ ...d, keepaliveS: '4' }).keepaliveS, 'range');
  assert.equal(M.connectionProblems({ ...d, sessionExpiryS: '1' }).sessionExpiryS, undefined);
  assert.equal(M.connectionProblems({ ...d, login: 'external' }).login, 'needs_mutual');
  assert.equal(M.hostProblem('amqp://h'), 'invalid');
  assert.equal(M.hostProblem('guest@h'), 'invalid');
});

test('a RabbitMQ connection round-trips through the stored config and back', () => {
  const d = amqpDraft({ vhost: '/lab', security: 'mutual', certPem: 'CERT', caPem: 'CA', login: 'external', username: '', keepaliveS: '20', maxMsgBytes: '1048576' });
  const s = M.connectionSections(d);
  const config = { kind: 'amqp', endpointJson: JSON.stringify(s.endpoint), tlsJson: JSON.stringify(s.tls), authJson: JSON.stringify(s.auth), limitsJson: JSON.stringify(s.limits) };
  const back = M.connectionDraftFromConfig(config);
  for (const field of ['kind', 'host', 'port', 'vhost', 'security', 'certPem', 'caPem', 'login', 'username', 'keepaliveS', 'maxMsgBytes']) assert.equal(back[field], d[field], field);
  assert.equal(back.version, '');
  assert.deepEqual(M.connectionSections(back, config), s);
  const plain = M.connectionDraftFromConfig({ kind: 'amqp', endpointJson: '{"hosts":["h:5672"]}', tlsJson: '{"mode":"off"}', authJson: '{"mechanism":"plain","username":"u"}' });
  assert.deepEqual([plain.host, plain.port, plain.vhost, plain.login], ['h', '5672', '/', 'plain']);
  assert.equal(M.connectionDraftFromConfig({ kind: 'amqp', endpointJson: '{"hosts":["h"]}', authJson: '{"mechanism":"none"}' }).login, 'plain', 'AMQP has no login-less mode');
});

const amqpRoute = (over = {}) => Object.assign(M.newRouteDraft('out', 'amqp'), { topic: 'wyniki', ...over });

test('RabbitMQ out and in routes map to exchange, key, mandatory, queue, prefetch and queue type', () => {
  const d = amqpRoute({ direction: 'both', exchange: ' orders ', routingKey: 'created', mandatory: false, queue: 'in.q', createQueue: true, queueType: 'classic', prefetch: '200', onReject: 'drop' });
  const [out, inn] = M.routesFromDraft(d);
  assert.deepEqual(out.external, { exchange: 'orders', routing_key: 'created', mandatory: false });
  assert.deepEqual(inn.external, { queue: 'in.q', prefetch: 200, create_queue: true, queue_type: 'classic' });
  assert.equal(inn.onReject, '"drop"');
  assert.deepEqual(out.loopGuard, { hops_max: 3, allow_echo: false });
  const [plain] = M.routesFromDraft(amqpRoute({ direction: 'in', queue: 'q', queueType: 'classic' }));
  assert.deepEqual(plain.external, { queue: 'q', prefetch: 500, create_queue: false }, 'a type is sent only with the creation');
  assert.deepEqual(M.routesFromDraft(amqpRoute({ routingKey: 'k' }))[0].external, { exchange: '', routing_key: 'k', mandatory: true });
});

test('a stored RabbitMQ route becomes a draft and back without losing the rest of its mapping', () => {
  const inn = { routeId: 'r-2', direction: 'in', topic: 't', enabled: true, externalJson: '{"queue":"in.q","prefetch":50,"create_queue":true,"queue_type":"classic"}', mappingJson: '{"key":"record_key","headers":{"copy":"none"}}', loopGuardJson: '{"hops_max":5}', onRejectJson: '"drop"' };
  const d = M.routeToDraft(inn, 'amqp');
  assert.deepEqual([d.kind, d.queue, d.prefetch, d.createQueue, d.queueType, d.onReject, d.hopsMax, d.headers], ['amqp', 'in.q', '50', true, 'classic', 'drop', '5', 'none']);
  d.prefetch = '60';
  const [route] = M.routesFromDraft(d, { in: inn });
  assert.equal(route.routeId, 'r-2');
  assert.equal(route.mapping.key, 'record_key');
  assert.deepEqual(route.external, { queue: 'in.q', prefetch: 60, create_queue: true, queue_type: 'classic' });
  const out = M.routeToDraft({ routeId: 'r-3', direction: 'out', topic: 't', externalJson: '{"exchange":"","routing_key":"q","mandatory":false}' }, 'amqp');
  assert.deepEqual([out.exchange, out.routingKey, out.mandatory], ['', 'q', false]);
  assert.equal(M.routeToDraft({ direction: 'out', externalJson: '{"routing_key":"q"}' }, 'amqp').mandatory, true, 'unroutable messages are set aside unless switched off');
});

test('RabbitMQ route problems: names, the default exchange, reserved and duplicate queues, prefetch range', () => {
  const problems = (over, ctx) => M.routeProblems(amqpRoute(over), ctx);
  assert.deepEqual(problems({}), { routingKey: 'empty' });
  assert.deepEqual(problems({ exchange: 'orders' }), {}, 'a named exchange may take an empty key');
  assert.deepEqual(problems({ routingKey: 'q' }), {});
  assert.equal(problems({ exchange: 'x'.repeat(256) }).exchange, 'invalid');
  assert.equal(problems({ exchange: 'é'.repeat(128) }).exchange, 'invalid', 'bytes, not characters');
  assert.equal(problems({ routingKey: 'a\tb' }).routingKey, 'invalid');
  assert.equal(problems({ routingKey: 'q', topic: '' }).topic, 'empty');
  const inbound = (over, ctx) => problems({ direction: 'in', queue: 'q', ...over }, ctx);
  assert.deepEqual(inbound({}), {});
  assert.equal(inbound({ queue: ' ' }).queue, 'empty');
  assert.equal(inbound({ queue: 'q\nx' }).queue, 'invalid');
  assert.equal(inbound({ queue: 'amq.x', createQueue: true }).queue, 'reserved');
  assert.equal(inbound({ queue: 'amq.x' }).queue, undefined, 'reading an existing broker queue is fine');
  assert.equal(inbound({}, { queues: ['q'] }).queue, 'duplicate');
  for (const bad of ['0', '2001', '1.5', '', 'x']) assert.equal(inbound({ prefetch: bad }).prefetch, 'range', bad);
  for (const good of ['1', '2000', '500']) assert.equal(inbound({ prefetch: good }).prefetch, undefined, good);
  assert.deepEqual(Object.keys(inbound({ queue: '', prefetch: '0', hopsMax: '0' })), ['queue', 'prefetch', 'hopsMax']);
  assert.equal(problems({ direction: 'in', queue: 'q', routingKey: '' }).routingKey, undefined, 'an in route has no routing key to judge');
});

test('RabbitMQ route errors name the field in words', () => {
  const draft = amqpRoute();
  assert.equal(M.routeErrorKey('routingKey', 'empty'), 'routing_key_empty');
  assert.equal(M.routeErrorKey('queue', 'invalid'), 'name_invalid');
  assert.equal(M.routeErrorKey('hopsMax', 'range'), 'hopsMax_range');
  assert.equal(M.routeErrorKey('place', 'invalid'), 'place_invalid');
  assert.equal(M.routeLackText(draft, 'routingKey', 'empty'), 'Podaj klucz trasowania.');
  assert.equal(M.routeLackText(draft, 'queue', 'empty'), 'Podaj kolejkę.');
  assert.match(M.routeLackText(draft, 'queue', 'duplicate'), /Inna trasa tego mostka/);
  assert.match(M.routeLackText(draft, 'queue', 'reserved'), /amq\./);
  assert.match(M.routeLackText(draft, 'exchange', 'invalid'), /255 bajtów/);
  assert.equal(M.routeLackText(draft, 'prefetch', 'range'), 'Podaj liczbę od 1 do 2000.');
  assert.equal(M.routeLackText(M.newRouteDraft('out'), 'place', 'empty'), 'Podaj miejsce w drugim systemie.');
  assert.deepEqual(M.routeFieldNames('amqp').slice(0, 5), ['topic', 'exchange', 'routingKey', 'queue', 'prefetch']);
});

test('RabbitMQ loop: only the default exchange sending to a queue another route reads', () => {
  const out = (external, guard = '{}') => ({ direction: 'out', enabled: true, externalJson: JSON.stringify(external), loopGuardJson: guard });
  const inn = (queue, guard = '{}') => ({ direction: 'in', enabled: true, externalJson: JSON.stringify({ queue }), loopGuardJson: guard });
  assert.ok(M.routeLoop([out({ exchange: '', routing_key: 'q' }), inn('q')], 'v5'));
  assert.equal(M.routeLoop([out({ exchange: '', routing_key: 'q' }), inn('other')]), null);
  assert.equal(M.routeLoop([out({ exchange: 'orders', routing_key: 'q' }), inn('q')]), null, 'a named exchange: the headers stop a real loop at run time');
  assert.equal(M.routeLoop([out({ exchange: '', routing_key: 'q' }, '{"allow_echo":true}'), inn('q')]), null);
  assert.equal(M.routeLoop([out({ exchange: '', routing_key: 'q' }), { ...inn('q'), enabled: false }]), null);
  assert.equal(M.routeLoop([out({ exchange: '', routing_key: '' }), inn('')]), null);
  assert.equal(M.draftLoop(amqpRoute({ direction: 'both', routingKey: 'q', queue: 'q' })), true);
  assert.equal(M.draftLoop(amqpRoute({ direction: 'both', exchange: 'e', routingKey: 'q', queue: 'q' })), false);
  assert.equal(M.draftLoop(amqpRoute({ direction: 'both', routingKey: 'q', queue: 'q', allowEcho: true })), false);
  assert.equal(M.draftLoop(amqpRoute({ direction: 'out', routingKey: 'q', queue: 'q' })), false);
});

test('RabbitMQ places, confirmations and protocol are said in words', () => {
  const route = (direction, external) => ({ direction, topic: 't', externalJson: JSON.stringify(external) });
  assert.equal(M.routePlace(route('out', { exchange: 'orders', routing_key: 'created' })), 'orders → created');
  assert.equal(M.routePlace(route('out', { exchange: '', routing_key: 'q' })), '(giełda domyślna) → q');
  assert.equal(M.routePlace(route('out', { exchange: 'fanout', routing_key: '' })), 'fanout');
  assert.equal(M.routePlace(route('in', { queue: 'in.q' })), 'in.q');
  assert.equal(M.routePlace({ direction: 'in', external: { queue: 'q2' } }), 'q2', 'a wire route too');
  assert.equal(M.routePlace(route('out', { topic: 'a/b' })), 'a/b');
  assert.equal(M.routeLine(route('in', { queue: 'in.q' })), '↓ t ← in.q');
  assert.equal(M.confirmText(route('out', { exchange: 'e', routing_key: 'k' })), 'co najmniej raz');
  assert.equal(M.confirmText(route('in', { queue: 'q' })), 'po zapisie w topiku');
  assert.equal(M.protocolLabel('amqp 0-9-1'), 'AMQP 0-9-1');
  assert.equal(M.protocolLabel('mqtt 3.1.1'), 'MQTT 3.1.1');
  assert.equal(M.routeDraftPlace(amqpRoute({ direction: 'both', exchange: 'orders', routingKey: 'created', queue: 'in.q' })), 'orders → created / in.q');
});

test('the new broker refusals are known error codes with their own words', () => {
  for (const code of ['exchange_not_found', 'queue_not_found', 'declare_mismatch', 'vhost_not_allowed', 'queue_locked', 'broker_blocked']) {
    assert.ok(M.KNOWN_ERRORS.has(code), code);
    assert.notEqual(M.errorText(code), M.errorText('something_new'), code);
  }
  assert.equal(M.errorText('exchange_not_found'), 'Serwer nie ma takiej giełdy');
});

test('an MQTT draft and its routes are unchanged by the RabbitMQ fields', () => {
  const d = M.newRouteDraft('out');
  assert.equal(d.kind, 'mqtt');
  d.topic = 't'; d.place = 'a/b';
  assert.deepEqual(M.routeProblems(d), {});
  assert.deepEqual(M.routesFromDraft(d)[0].external, { topic: 'a/b', qos: 1, retain: 'never' });
  assert.deepEqual(M.connectionSections(Object.assign(M.newConnectionDraft('mqtt'), { host: 'h' })).endpoint, { hosts: ['h'], port: 8883, version: 'auto' });
});

test('the key of an in route: absent is the default, none and an expression are written, and they come back', () => {
  for (const kind of ['mqtt', 'amqp']) {
    const base = Object.assign(M.newRouteDraft('in', kind), { topic: 't', queue: 'q', filters: 'a/b' });
    assert.equal(base.keyMode, 'record', `${kind}: the default is what the server does without the setting`);
    assert.equal('key' in M.routesFromDraft(base)[0].mapping, false, `${kind}: the default is not written`);
    const cel = M.routesFromDraft({ ...base, keyMode: 'cel', keyExpr: ' payload.patient ' })[0];
    assert.deepEqual(cel.mapping.key, { cel: 'payload.patient' });
    const stored = { routeId: 'r', direction: 'in', topic: 't', externalJson: JSON.stringify(cel.external), mappingJson: JSON.stringify(cel.mapping), loopGuardJson: '{}', onRejectJson: '"quarantine"' };
    const back = M.routeToDraft(stored, kind);
    assert.deepEqual([back.keyMode, back.keyExpr], ['cel', 'payload.patient']);
    assert.deepEqual(M.routesFromDraft(back, { in: stored })[0].mapping.key, { cel: 'payload.patient' });
  }
  const none = M.routesFromDraft(Object.assign(M.newRouteDraft('in', 'amqp'), { topic: 't', queue: 'q', keyMode: 'none' }))[0];
  assert.equal(none.mapping.key, 'none');
  assert.equal(M.routeToDraft({ direction: 'in', externalJson: '{"queue":"q"}', mappingJson: '{"key":"none"}' }, 'amqp').keyMode, 'none');
  assert.equal(M.routeToDraft({ direction: 'in', externalJson: '{"queue":"q"}', mappingJson: '{"key":"record_key"}' }, 'amqp').keyMode, 'record');
  assert.deepEqual(M.keyModes('mqtt'), ['record', 'cel'], 'MQTT messages have no key: "record" already means none');
  assert.deepEqual(M.keyModes('amqp'), ['record', 'none', 'cel']);
});

test('an expression key needs the expression, and an out route has no key to judge', () => {
  const draft = Object.assign(M.newRouteDraft('in', 'amqp'), { topic: 't', queue: 'q', keyMode: 'cel' });
  assert.equal(M.routeProblems(draft).keyExpr, 'empty');
  assert.equal(M.routeProblems({ ...draft, keyExpr: 'payload.id' }).keyExpr, undefined);
  assert.equal(M.routeProblems({ ...draft, direction: 'out', routingKey: 'k' }).keyExpr, undefined);
  assert.equal(M.routeLackText(draft, 'keyExpr', 'empty'), 'Podaj wyrażenie klucza.');
  assert.equal(M.routeProblems({ ...M.newRouteDraft('in', 'mqtt'), topic: 't', filters: 'a', keyMode: 'cel' }).keyExpr, 'empty');
});

test('the places step says a queue to be created is not an existing place', () => {
  const rows = M.testRows([
    { step: 'places', ok: true, ms: 1, messageCode: 'ok', detail: 'places=2' },
    { step: 'places', ok: true, ms: 1, messageCode: 'ok', detail: 'create' },
    { step: 'places', ok: true, ms: 1, messageCode: 'ok', detail: 'none' },
  ]);
  // The test looks at the switched-on routes only: the sentence must not vouch for the place of a route that is off.
  assert.equal(rows[0].text, 'Miejsca włączonych tras istnieją.');
  assert.match(rows[1].text, /^Miejsca włączonych tras są gotowe\./);
  assert.match(rows[1].text, /Brakującą kolejkę mostek utworzy/);
  assert.equal(rows[2].result, 'skip');
  assert.equal(rows[2].text, 'Nie ma miejsc do sprawdzenia.', 'not "skipped because a step failed"');
});

test('a changed address names only the secrets the bridge holds, and asks again only for those not typed in this window', () => {
  const mutual = (secrets) => ({ ...M.connectionDraftFromConfig({ kind: 'mqtt', endpointJson: '{"hosts":["h"],"port":8883}', tlsJson: '{"mode":"mutual"}', authJson: '{"mechanism":"plain","username":"u"}' }), secrets });
  const plain = (secrets) => ({ ...mutual(secrets), security: 'server' });
  const text = (lines) => lines.join(' | ');
  // Only a password held and typed again: nothing is left to set, and no key is named.
  const onlyPassword = M.connectionClearLines(['password'], plain({ password: 'x', clientKeyPem: '', clientKeyPassword: '' }));
  assert.equal(onlyPassword.length, 1);
  assert.match(onlyPassword[0], /: hasło\.$/);
  assert.doesNotMatch(text(onlyPassword), /klucz/);
  // Password and key held, only the password typed: the key is named as the one to set again.
  const keyLeft = M.connectionClearLines(['password', 'client_key_pem'], mutual({ password: 'x', clientKeyPem: '', clientKeyPassword: '' }));
  assert.match(keyLeft[0], /: hasło, klucz klienta\.$/);
  assert.equal(keyLeft[1], 'Po zapisaniu ustaw ponownie: klucz klienta.');
  // Both typed: both removed, nothing to set again.
  assert.equal(M.connectionClearLines(['password', 'client_key_pem'], mutual({ password: 'x', clientKeyPem: '-----BEGIN PRIVATE KEY-----', clientKeyPassword: '' })).length, 1);
  // A key held but no longer used (security dropped to server-only): removed, not asked for again.
  assert.equal(M.connectionClearLines(['password', 'client_key_pem'], plain({ password: 'x', clientKeyPem: '', clientKeyPassword: '' })).length, 1);
});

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
