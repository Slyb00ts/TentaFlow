// =============================================================================
// File: modules/tentabus/bridge-gaps.test.js
// Description: What the backend supports and the screens must show and keep:
// every host of a connection (a save of another setting leaves them as they
// are, a changed host says the secrets go), the destination expression, the
// added headers, the provenance switch and the lowest TLS version; plus the
// words of the places step, the node's environment, the MQTT key "none", the
// resume line of a switched-on route, the queues a delete leaves in RabbitMQ,
// the wizard's stale test result and its half-filled route.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, resolve } from 'node:path';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const M = await import('./bridge-model.js');
const W = await import('./bridge-windows.js');
const { openBridgeWizard } = await import('./bridge-wizard.js');
const { drawBridgeDetail, attentionAlerts } = await import('./bridge-detail.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); el.dispatchEvent(new window.Event('change', { bubbles: true })); };
const change = (el, detail) => el.dispatchEvent(new window.CustomEvent('change', { detail }));
const tick = () => new Promise((r) => setTimeout(r, 5));
const closeWindows = () => document.querySelectorAll('tf-window, .tb-delete-window').forEach((w) => w.remove());
const impactText = (win) => norm(win.querySelector('[data-role="impact"]').textContent);

const HOSTS3 = '{"hosts":["mqtt.a","mqtt.b:1884","mqtt.c"],"port":8883,"version":"auto","keepalive_s":30}';
const route = (o = {}) => ({ routeId: 'r1', direction: 'out', topic: 'wyniki', enabled: true, externalJson: '{"topic":"a/b","qos":1,"retain":"never"}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '', ...o });
const detail = (config = {}) => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, updatedAtMs: 7_000, secretNames: ['password'], secrets: [{ name: 'password', setAtMs: 1_000, setByLabel: 'Anna Kowalska' }],
  config: { name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', endpointJson: HOSTS3, tlsJson: '{"mode":"server","min_version":"1.3"}', authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '', routes: [route()], ...config },
});

function fakeApi() {
  const calls = [];
  return {
    calls,
    api: {
      update: async (d, override, confirm) => { calls.push(['update', override, confirm]); return { bridge: d, secretsCleared: false }; },
      secretSet: async (id, name, value) => { calls.push(['secret', name, value]); return []; },
      routeSet: async (d, r) => { calls.push(['routeSet', r]); return { bridge: d }; },
    },
  };
}

// ---------------------------------------------------------------------------
// Several hosts
// ---------------------------------------------------------------------------

test('a connection with three hosts goes through the draft and back unchanged', () => {
  const d = detail();
  const draft = M.connectionDraftFromConfig(d.config);
  assert.equal(draft.host, 'mqtt.a');
  assert.deepEqual(draft.extraHosts, ['mqtt.b:1884', 'mqtt.c']);
  assert.deepEqual(M.connectionSections(draft, d.config).endpoint, JSON.parse(HOSTS3));
  assert.deepEqual(M.draftAddresses(draft), ['mqtt.a:8883', 'mqtt.b:1884', 'mqtt.c:8883']);
});

test('the hosts compare as the server compares them: by host and port, case and order aside', () => {
  const stored = JSON.parse(HOSTS3);
  assert.equal(M.hostsChanged(stored, { ...stored, hosts: ['MQTT.C', 'mqtt.a', 'mqtt.b:1884'] }), false, 'order and case are no change');
  assert.equal(M.hostsChanged({ hosts: ['h:8883'], port: 1 }, { hosts: ['h'], port: 8883 }), false, 'a port written in the host is the same port');
  assert.equal(M.hostsChanged(stored, { ...stored, hosts: ['mqtt.a', 'mqtt.b:1884'] }), true, 'a host dropped');
  assert.equal(M.hostsChanged(stored, { ...stored, hosts: ['mqtt.a', 'mqtt.b:1885', 'mqtt.c'] }), true, 'another port of one host');
  assert.equal(M.hostsChanged(stored, { ...stored, port: 1883 }), true, 'the default port of the others moved');
});

test('each extra host is checked like the first one, and at most 16 servers are allowed', () => {
  const draft = Object.assign(M.newConnectionDraft('mqtt'), { host: 'a', username: 'u', secrets: { password: 'p' } });
  assert.deepEqual(M.connectionProblems(draft), {});
  draft.extraHosts = ['b', ''];
  assert.equal(M.connectionProblems(draft).extraHosts, 'empty');
  draft.extraHosts = ['b', 'mqtt://c'];
  assert.equal(M.connectionProblems(draft).extraHosts, 'invalid');
  draft.extraHosts = ['b', 'user:pw@c'];
  assert.equal(M.connectionProblems(draft).extraHosts, 'invalid');
  draft.extraHosts = Array.from({ length: M.MAX_HOSTS - 1 }, (_, i) => `h${i}`);
  assert.deepEqual(M.connectionProblems(draft), {});
  draft.extraHosts.push('one-too-many');
  assert.equal(M.connectionProblems(draft).extraHosts, 'too_many');
});

test('editing only the heartbeat keeps all three hosts and does not say the secrets go', async () => {
  const { api, calls } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  const save = win.querySelector('[data-act="save"]');
  assert.equal(save.hasAttribute('disabled'), true, 'nothing changed yet');
  assert.equal(win.querySelectorAll('[data-extra-host]').length, 2);
  typeInto(win.querySelector('[data-field="keepaliveS"]'), '45');
  assert.doesNotMatch(impactText(win), /zostaną usunięte/);
  assert.equal(save.hasAttribute('disabled'), false, 'the password is held and the servers are the same');
  save.click();
  await tick();
  assert.deepEqual(calls[0][1].endpoint, { ...JSON.parse(HOSTS3), keepalive_s: 45 });
  assert.equal(calls.some((c) => c[0] === 'secret'), false);
  closeWindows();
});

test('a changed host says the stored secrets go and asks for the password again', async () => {
  const { api, calls } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  const save = win.querySelector('[data-act="save"]');
  typeInto(win.querySelector('[data-extra-host="1"]'), 'mqtt.zmieniony');
  assert.match(impactText(win), /Podaj hasło/);
  assert.equal(save.hasAttribute('disabled'), true, 'the password has to be typed again');
  typeInto(win.querySelector('[data-field="password"]'), 'nowe');
  assert.match(impactText(win), /zapisane dane zostaną usunięte: hasło\./);
  assert.doesNotMatch(impactText(win), /klucz|ponownie/, 'only the password is held, and it was just typed');
  assert.equal(save.hasAttribute('disabled'), false);
  save.click();
  await tick();
  assert.deepEqual(calls[0][1].endpoint.hosts, ['mqtt.a', 'mqtt.b:1884', 'mqtt.zmieniony']);
  assert.deepEqual(calls[1], ['secret', 'password', 'nowe']);
  closeWindows();
});

test('a changed or dropped extra host no longer says the stored password can be left empty', () => {
  const { api } = fakeApi();
  const hint = (win) => win.querySelector('[data-field="password"]').getAttribute('hint');
  const changed = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  assert.match(hint(changed), /Zostaw puste/);
  typeInto(changed.querySelector('[data-extra-host="0"]'), 'mqtt.inny');
  assert.doesNotMatch(hint(changed), /Zostaw puste/, 'the new server clears the password');
  typeInto(changed.querySelector('[data-extra-host="0"]'), 'mqtt.b:1884');
  assert.match(hint(changed), /Zostaw puste/, 'back to the stored servers, the password stays');
  closeWindows();
  const dropped = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  dropped.querySelector('[data-host-remove="1"]').click();
  assert.doesNotMatch(hint(dropped), /Zostaw puste/);
  closeWindows();
});

test('dropping a host is a change of the servers too', () => {
  const { api } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  win.querySelector('[data-host-remove="0"]').click();
  assert.equal(win.querySelectorAll('[data-extra-host]').length, 1);
  assert.match(impactText(win), /Podaj hasło/);
  typeInto(win.querySelector('[data-field="password"]'), 'nowe');
  assert.match(impactText(win), /zapisane dane zostaną usunięte: hasło\./);
  assert.doesNotMatch(impactText(win), /klucz|ponownie/, 'only the password is held, and it was just typed');
  closeWindows();
});

test('the host list editor adds and removes rows up to 16, and a bad row holds the save', () => {
  const { api } = fakeApi();
  const one = detail({ endpointJson: '{"hosts":["mqtt.a"],"port":8883,"version":"auto"}' });
  const win = W.openConnectionWindow({ api, detail: one, describeError: String, onDone: () => {} });
  const add = win.querySelector('[data-role="host-add"]');
  const rows = () => win.querySelectorAll('[data-extra-host]');
  assert.equal(rows().length, 0);
  add.click();
  assert.equal(rows().length, 1);
  assert.equal(rows()[0].getAttribute('label'), 'Serwer zapasowy 2');
  typeInto(rows()[0], 'mqtt://zle');
  assert.match(rows()[0].getAttribute('error'), /bez mqtt:\/\//);
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), true, 'an invalid server');
  typeInto(rows()[0], 'mqtt.b');
  assert.equal(rows()[0].hasAttribute('error'), false);
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), false);
  for (let i = 0; i < 20; i += 1) add.click();
  assert.equal(rows().length, M.MAX_HOSTS - 1);
  assert.equal(add.hasAttribute('disabled'), true);
  win.querySelector('[data-host-remove="3"]').click();
  assert.equal(rows().length, M.MAX_HOSTS - 2);
  assert.equal(add.hasAttribute('disabled'), false);
  closeWindows();
});

test('the connection card lists every server in order, the lowest TLS version and what a route adds', () => {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const mapping = '{"destination":{"cel":"\'a/\' + key"},"headers":{"copy":"all","extra":{"source":{"cel":"\'tf\'"}}},"include_provenance":true}';
  const d = detail({ routes: [route({ mappingJson: mapping })] });
  const view = (section) => ({ detail: d, summary: { state: 'running' }, nodes: [], figures: new Map(), history: null, journal: null, policies: new Map(), section, canWrite: true, rate: 0, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 });
  drawBridgeDetail(body, { view: () => view('connection'), go: () => {} });
  const text = norm(body.textContent);
  assert.match(text, /Adresy/);
  for (const a of ['mqtt.a:8883', 'mqtt.b:1884', 'mqtt.c:8883']) assert.ok(text.includes(a), a);
  assert.ok(text.indexOf('mqtt.a:8883') < text.indexOf('mqtt.b:1884') && text.indexOf('mqtt.b:1884') < text.indexOf('mqtt.c:8883'));
  assert.match(text, /Najniższa wersja TLS Tylko TLS 1\.3/);
  drawBridgeDetail(body, { view: () => view('routes'), go: () => {} });
  const routes = norm(body.textContent);
  assert.match(routes, /Miejsce docelowe: 'a\/' \+ key/);
  assert.match(routes, /Dodane nagłówki: source/);
  assert.match(routes, /Wysyła nagłówki pochodzenia/);
  // The expression replaces the stored topic a/b, which is never used: the line names the expression.
  assert.match(routes, /↑ wyniki → \(wg wyrażenia miejsca docelowego\)/);
  assert.doesNotMatch(routes, /a\/b/);
  body.remove();
});

test('the lowest TLS version is a choice in the connection window, kept when untouched and removed when set back', async () => {
  const { api, calls } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  assert.equal(M.connectionDraftFromConfig(detail().config).minVersion, '1.3');
  typeInto(win.querySelector('[data-field="keepaliveS"]'), '40');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal(calls[0][1].tls.min_version, '1.3');
  closeWindows();
  const again = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  change(again.querySelector('[data-role="minVersion"]'), { value: 'default' });
  again.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal('min_version' in calls.at(-1)[1].tls, false);
  closeWindows();
  assert.equal(M.buildTls({ ...M.newConnectionDraft('mqtt'), security: 'off', minVersion: '1.2' }).min_version, '1.2', 'a stored value is not lost with the encryption off');
});

// ---------------------------------------------------------------------------
// Destination, added headers, provenance
// ---------------------------------------------------------------------------

test('an out route keeps and writes the destination expression, the added headers and the provenance switch', () => {
  const stored = route({ mappingJson: '{"headers":{"copy":"all","extra":{"source":{"cel":"\'tf\'"},"ward":{"cel":"payload.ward"}}},"destination":{"cel":"\'a/\' + key"},"include_provenance":true}' });
  const draft = M.routeToDraft(stored);
  assert.equal(draft.destination, "'a/' + key");
  assert.equal(draft.extraHeaders, "source = 'tf'\nward = payload.ward");
  assert.equal(draft.includeProvenance, true);
  const [out] = M.routesFromDraft(draft, { out: stored });
  assert.deepEqual(out.mapping, { ...JSON.parse(stored.mappingJson), content_type: 'from_topic' });
  Object.assign(draft, { destination: '', extraHeaders: '', includeProvenance: false });
  const [cleared] = M.routesFromDraft(draft, { out: stored });
  assert.deepEqual(cleared.mapping, { headers: { copy: 'all' }, content_type: 'from_topic', include_provenance: false });
});

test('the extra headers are read as "name = expression" and refused when they cannot work', () => {
  assert.deepEqual(M.parseExtraHeaders("a = 'x'\nb = payload.a == 1").headers, { a: { cel: "'x'" }, b: { cel: 'payload.a == 1' } });
  assert.equal(M.parseExtraHeaders('a').problem, 'format');
  assert.equal(M.parseExtraHeaders('a =').problem, 'format');
  assert.equal(M.parseExtraHeaders('= x').problem, 'format');
  assert.equal(M.parseExtraHeaders('tf.actor = 1').problem, 'reserved');
  assert.equal(M.parseExtraHeaders('TF-Hops = 1').problem, 'reserved');
  assert.equal(M.parseExtraHeaders('a = 1\na = 2').problem, 'duplicate');
  assert.equal(M.parseExtraHeaders('').problem, null);
});

test('with a destination expression the route line names the expression, never the topic or key it replaces', () => {
  const stored = (external, mapping) => ({ direction: 'out', topic: 'wyniki', externalJson: JSON.stringify(external), mappingJson: JSON.stringify(mapping) });
  const dest = { destination: { cel: "'dest.' + payload.ward" } };
  assert.equal(M.routePlace(stored({ exchange: 'tf.out', routing_key: 'static.key' }, dest)), 'tf.out → (wg wyrażenia miejsca docelowego)');
  assert.equal(M.routePlace(stored({ exchange: '', routing_key: '' }, dest)), '(giełda domyślna) → (wg wyrażenia miejsca docelowego)');
  assert.equal(M.routePlace(stored({ exchange: 'tf.out', routing_key: 'static.key' }, {})), 'tf.out → static.key');
  assert.equal(M.routePlace(stored({ topic: 'szpital/stale', qos: 1 }, dest)), '(wg wyrażenia miejsca docelowego)');
  assert.equal(M.routePlace({ ...stored({ queue: 'in.q' }, dest), direction: 'in' }), 'in.q');
  const amqp = Object.assign(M.newRouteDraft('out', 'amqp'), { topic: 'wyniki', exchange: 'tf.out', routingKey: 'static.key', destination: "'a.' + key" });
  assert.equal(M.routeDraftPlace(amqp), 'tf.out → (wg wyrażenia miejsca docelowego)');
  const mqtt = Object.assign(M.newRouteDraft('out', 'mqtt'), { topic: 'wyniki', place: 'szpital/stale', destination: "'a/' + key" });
  assert.equal(M.routeDraftPlace(mqtt), '(wg wyrażenia miejsca docelowego)');
});

test('with a destination expression the place of an out route may stay empty, and only an out route has these fields', () => {
  const mqtt = Object.assign(M.newRouteDraft('out', 'mqtt'), { topic: 'wyniki' });
  assert.equal(M.routeProblems(mqtt).place, 'empty');
  mqtt.destination = "'a/' + key";
  assert.equal(M.routeProblems(mqtt).place, undefined);
  assert.equal(M.routeDraftPlace(mqtt), '(wg wyrażenia miejsca docelowego)');
  const amqp = Object.assign(M.newRouteDraft('out', 'amqp'), { topic: 'wyniki' });
  assert.equal(M.routeProblems(amqp).routingKey, 'empty');
  amqp.destination = "'a.' + key";
  assert.equal(M.routeProblems(amqp).routingKey, undefined);
  mqtt.extraHeaders = 'tf-hops = 1';
  assert.equal(M.routeProblems(mqtt).extraHeaders, 'reserved');
  const inn = Object.assign(M.newRouteDraft('in', 'mqtt'), { topic: 'wyniki', filters: 'a/#', extraHeaders: 'tf-hops = 1', destination: 'x' });
  assert.deepEqual(M.routeProblems(inn), {});
  const [written] = M.routesFromDraft(inn);
  assert.equal('destination' in written.mapping, false);
  assert.equal('extra' in written.mapping.headers, false);
});

test('a destination expression can land on anything an in route reads, except with MQTT 5 headers', () => {
  const out = route({ externalJson: '{"qos":1}', mappingJson: '{"destination":{"cel":"key"}}' });
  const inn = route({ routeId: 'r2', direction: 'in', externalJson: '{"filters":["x/#"],"qos":1}' });
  assert.ok(M.routeLoop([out, inn], 'auto'));
  assert.equal(M.routeLoop([out, inn], 'v5'), null);
  assert.equal(M.routeLoop([{ ...out, loopGuardJson: '{"allow_echo":true}' }, inn], 'auto'), null);
  const both = Object.assign(M.newRouteDraft('both', 'mqtt'), { filters: 'x/#', destination: 'key' });
  assert.equal(M.draftLoop(both, 'auto'), true);
  assert.equal(M.draftLoop(both, 'v5'), false);
  assert.equal(M.routeLoop([route({ externalJson: '{"routing_key":"q"}', mappingJson: '{"destination":{"cel":"key"}}' }), route({ routeId: 'r2', direction: 'in', externalJson: '{"queue":"q"}' })], 'auto'), null, 'AMQP is not checked through an expression');
});

test('the route window shows the stored values in its advanced part and saves what is changed', async () => {
  const { api, calls } = fakeApi();
  const mapping = '{"headers":{"copy":"all","extra":{"source":{"cel":"\'tf\'"}}},"destination":{"cel":"\'a/\' + key"},"include_provenance":true}';
  const d = detail({ routes: [route({ mappingJson: mapping })] });
  const win = W.openRouteWindow({ api, detail: d, route: d.config.routes[0], topics: ['wyniki'], describeError: String, onDone: () => {} });
  assert.equal(win.querySelector('[data-role="route-advanced"]').hasAttribute('open'), true, 'a set value is not hidden');
  assert.equal(win.querySelector('[data-field="destination"]').getAttribute('value'), "'a/' + key");
  assert.equal(win.querySelector('[data-field="extraHeaders"]').getAttribute('value'), "source = 'tf'");
  assert.equal(win.querySelector('[data-role="include-provenance"]').hasAttribute('checked'), true);
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), true, 'nothing changed');
  typeInto(win.querySelector('[data-field="extraHeaders"]'), 'tf.actor = 1');
  assert.match(win.querySelector('[data-field="extraHeaders"]').getAttribute('error'), /zarezerwowane/);
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), true);
  typeInto(win.querySelector('[data-field="extraHeaders"]'), "source = 'tf'\nward = payload.ward");
  typeInto(win.querySelector('[data-field="destination"]'), "'b/' + key");
  change(win.querySelector('[data-role="include-provenance"]'), { checked: false });
  win.querySelector('[data-act="save"]').click();
  await tick();
  const saved = calls[0][1].mapping;
  assert.deepEqual(saved.destination, { cel: "'b/' + key" });
  assert.deepEqual(saved.headers.extra, { source: { cel: "'tf'" }, ward: { cel: 'payload.ward' } });
  assert.equal(saved.include_provenance, false);
  closeWindows();
});

test('an in route has no destination, headers or provenance fields', () => {
  const { api } = fakeApi();
  const d = detail({ routes: [route({ direction: 'in', externalJson: '{"filters":["a/#"],"qos":1}' })] });
  const win = W.openRouteWindow({ api, detail: d, route: d.config.routes[0], topics: ['wyniki'], describeError: String, onDone: () => {} });
  assert.equal(win.querySelector('[data-role="out-advanced"]'), null);
  closeWindows();
  const added = W.openRouteWindow({ api, detail: d, topics: ['wyniki'], describeError: String, onDone: () => {} });
  const part = added.querySelector('[data-role="out-advanced"]');
  assert.equal(part.hidden, false);
  change(added.querySelector('[data-role="direction"]'), { value: 'in' });
  assert.equal(part.hidden, true);
  closeWindows();
});

test('a RabbitMQ route says in its words that the destination is a routing key', () => {
  const { api } = fakeApi();
  const d = detail({ kind: 'amqp', endpointJson: '{"hosts":["r.lab"],"port":5671,"vhost":"/"}', routes: [] });
  const win = W.openRouteWindow({ api, detail: d, topics: ['wyniki'], describeError: String, onDone: () => {} });
  assert.match(win.querySelector('[data-field="destination"]').getAttribute('hint'), /klucz trasowania każdej wiadomości/);
  closeWindows();
});

// ---------------------------------------------------------------------------
// Smaller things
// ---------------------------------------------------------------------------

test('an MQTT in route stored with the key "none" keeps it until the choice is changed', () => {
  const stored = route({ direction: 'in', externalJson: '{"filters":["a/#"],"qos":1}', mappingJson: '{"key":"none"}' });
  const draft = M.routeToDraft(stored, 'mqtt');
  assert.equal(M.routesFromDraft(draft, { in: stored })[0].mapping.key, 'none');
  draft.keyMode = 'cel';
  draft.keyExpr = 'payload.id';
  assert.deepEqual(M.routesFromDraft(draft, { in: stored })[0].mapping.key, { cel: 'payload.id' });
  assert.equal('key' in M.routesFromDraft(M.routeToDraft(route({ direction: 'in', externalJson: '{"filters":["a/#"]}', mappingJson: '{}' })), {})[0].mapping, false, 'an absent key stays absent');
  const amqp = route({ direction: 'in', externalJson: '{"queue":"q"}', mappingJson: '{"key":"none"}' });
  const amqpDraft = M.routeToDraft(amqp, 'amqp');
  assert.equal(amqpDraft.keyMode, 'none');
  amqpDraft.keyMode = 'record';
  assert.equal('key' in M.routesFromDraft(amqpDraft, { in: amqp })[0].mapping, false, 'RabbitMQ has "none" as its own choice');
});

test('switching an out route on says it resumes from the last confirmed message', () => {
  const { api } = fakeApi();
  const off = detail({ routes: [route({ enabled: false })] });
  const win = W.openRouteWindow({ api, detail: off, route: off.config.routes[0], topics: ['wyniki'], describeError: String, onDone: () => {} });
  assert.doesNotMatch(impactText(win), /od ostatniej potwierdzonej/);
  change(win.querySelector('[data-role="enabled"]'), { checked: true });
  assert.match(impactText(win), /Włączenie trasy wznawia ją od ostatniej potwierdzonej wiadomości: zostanie wysłane wszystko, co opublikowano w topiku, gdy była wyłączona/);
  closeWindows();
  const inOff = detail({ routes: [route({ direction: 'in', enabled: false, externalJson: '{"filters":["a/#"],"qos":1}' })] });
  const inWin = W.openRouteWindow({ api, detail: inOff, route: inOff.config.routes[0], topics: ['wyniki'], describeError: String, onDone: () => {} });
  change(inWin.querySelector('[data-role="enabled"]'), { checked: true });
  assert.doesNotMatch(impactText(inWin), /od ostatniej potwierdzonej/);
  closeWindows();
});

test('deleting a RabbitMQ bridge says its queues stay in RabbitMQ; an MQTT bridge says nothing of queues', () => {
  const { api } = fakeApi();
  W.openDeleteWindow({ api, detail: detail({ kind: 'amqp', routes: [] }), describeError: String, onDone: () => {} });
  assert.match(norm(document.querySelector('.tb-delete-window').textContent), /Kolejki, które mostek utworzył w RabbitMQ, zostają tam: mostek nigdy nie usuwa kolejek/);
  closeWindows();
  W.openDeleteWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  assert.doesNotMatch(norm(document.querySelector('.tb-delete-window').textContent), /Kolejki/);
  closeWindows();
});

// ---------------------------------------------------------------------------
// The places step and the codes of RabbitMQ
// ---------------------------------------------------------------------------

test('a refused place names its route and says to check the rights', () => {
  const stored = [route({ routeId: 'r-9', externalJson: '{"exchange":"orders","routing_key":"created","mandatory":true}' })];
  const steps = [{ step: 'places', ok: false, ms: 3, messageCode: 'place_refused', hintCode: 'check_rights', detail: 'route=r-9' }];
  const [row] = M.testRows(steps, String, stored);
  assert.equal(row.text, 'Serwer nie pozwala na miejsce trasy. Trasa: ↑ wyniki → orders → created');
  assert.match(row.hint, /Sprawdź w RabbitMQ, czy login ma prawo zapisu do giełdy lub odczytu kolejki/);
  const [unknown] = M.testRows(steps, String, []);
  assert.equal(unknown.text, 'Serwer nie pozwala na miejsce trasy.', 'a route that is not known is not made up');
});

test('the test window and the wizard probe name the failing route', async () => {
  const d = detail({ kind: 'amqp', endpointJson: '{"hosts":["r.lab"],"port":5671,"vhost":"/"}', routes: [route({ routeId: 'r-9', externalJson: '{"exchange":"orders","routing_key":"created"}' })] });
  const api = { test: async () => ({ ok: false, nodeLabel: 'Serwer A', steps: [{ step: 'places', ok: false, ms: 3, messageCode: 'place_missing', hintCode: 'check_places', detail: 'route=r-9' }] }) };
  const win = W.openTestWindow({ api, detail: d, describeError: String });
  await tick();
  assert.match(norm(win.textContent), /Trasa: ↑ wyniki → orders → created/);
  closeWindows();
});

test('queue_locked is a known code with words in the test and the last error', () => {
  const [locked] = M.testRows([{ step: 'places', ok: false, ms: 1, messageCode: 'queue_locked', detail: 'route=x' }]);
  assert.equal(locked.text, 'Kolejkę trzyma na wyłączność inne połączenie.');
  assert.equal(M.errorText('queue_locked'), 'Kolejkę trzyma na wyłączność inne połączenie');
});

// ---------------------------------------------------------------------------
// The wizard
// ---------------------------------------------------------------------------

function openWizard(over = {}) {
  const calls = [];
  const api = {
    create: async (config, confirm) => { calls.push(['create', config, confirm]); return { bridgeId: 'b9', config: { name: config.name } }; },
    secretSet: async (id, name, value) => { calls.push(['secret', name, value]); return []; },
    setEnabled: async () => ({}),
    test: async () => ({ ok: true, steps: [] }),
  };
  const win = openBridgeWizard({ instanceLabel: 'Produkcja', api, kinds: ['mqtt', 'amqp'], topics: ['wyniki'], existingNames: [], blockers: [], describeError: (e) => String(e.message), onCreated: () => {}, onOpen: () => {}, ...over });
  return { win, calls };
}
const nextBtn = (win) => win.querySelector('[data-act="next"]');
const click = (win, act) => win.querySelector(`[data-act="${act}"]`).click();

function toConnection(win, kind = 'mqtt') {
  typeInto(win.querySelector('[data-role="name"]'), 'most-nowy');
  if (kind !== 'mqtt') change(win.querySelector('[data-role="kind"]'), { value: kind });
  click(win, 'next');
}
function fillConnection(win) {
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.a');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
}

test('the wizard has the host list editor and creates the bridge with every host and the TLS version', async () => {
  const { win, calls } = openWizard();
  toConnection(win);
  fillConnection(win);
  win.querySelector('[data-role="host-add"]').click();
  win.querySelector('[data-role="host-add"]').click();
  assert.equal(nextBtn(win).hasAttribute('disabled'), true, 'two empty rows');
  typeInto(win.querySelector('[data-extra-host="0"]'), 'mqtt.b');
  typeInto(win.querySelector('[data-extra-host="1"]'), 'mqtt.c:1884');
  change(win.querySelector('[data-role="minVersion"]'), { value: '1.3' });
  assert.equal(nextBtn(win).hasAttribute('disabled'), false);
  click(win, 'next');
  change(win.querySelector('[data-role="topic"]'), { value: 'wyniki' });
  typeInto(win.querySelector('[data-field="place"]'), 'a/b');
  click(win, 'route-add');
  click(win, 'next');
  click(win, 'next');
  assert.match(norm(win.textContent), /mqtt\.a:8883, mqtt\.b:8883, mqtt\.c:1884/);
  click(win, 'next');
  await tick();
  await tick();
  const config = calls[0][1];
  assert.deepEqual(config.endpoint.hosts, ['mqtt.a', 'mqtt.b', 'mqtt.c:1884']);
  assert.equal(config.tls.min_version, '1.3');
  win.remove();
});

test('a connection test result goes away with the first change of a connection field, also one still on its way', async () => {
  let release;
  const slow = new Promise((r) => { release = r; });
  const { win } = openWizard({ api: { test: async () => { await slow; return { ok: true, steps: [{ step: 'config', ok: true, ms: 1, messageCode: 'ok' }] }; } } });
  toConnection(win);
  fillConnection(win);
  const out = () => win.querySelector('[data-role="test-result"]');
  click(win, 'test');
  typeInto(win.querySelector('[data-field="port"]'), '1884');
  release();
  await tick();
  await tick();
  assert.equal(norm(out().textContent), '', 'the answer was for another port');
  const { win: win2 } = openWizard();
  toConnection(win2);
  fillConnection(win2);
  click(win2, 'test');
  await tick();
  await tick();
  assert.match(norm(win2.querySelector('[data-role="test-result"]').textContent), /Połączenie działa/);
  win2.querySelector('[data-role="host-add"]').click();
  assert.equal(norm(win2.querySelector('[data-role="test-result"]').textContent), '', 'a server was added');
  typeInto(win2.querySelector('[data-extra-host="0"]'), 'mqtt.b');
  click(win2, 'test');
  await tick();
  await tick();
  assert.match(norm(win2.querySelector('[data-role="test-result"]').textContent), /Połączenie działa/);
  typeInto(win2.querySelector('[data-field="username"]'), 'inny');
  assert.equal(norm(win2.querySelector('[data-role="test-result"]').textContent), '');
  win.remove();
  win2.remove();
});

test('"Dalej" with a half-filled route is held with a message, and goes on once the route is added or cleared', () => {
  const { win } = openWizard();
  toConnection(win);
  fillConnection(win);
  click(win, 'next');
  const form = () => win.querySelector('[data-role="route-form"]');
  change(form().querySelector('[data-role="topic"]'), { value: 'wyniki' });
  typeInto(form().querySelector('[data-field="place"]'), 'a/b');
  click(win, 'route-add');
  assert.equal(nextBtn(win).hasAttribute('disabled'), false);
  typeInto(form().querySelector('[data-field="place"]'), 'x/y');
  click(win, 'next');
  const error = win.querySelector('[data-role="error"]');
  assert.equal(error.hidden, false);
  assert.match(norm(error.textContent), /Trasa jest wpisana, ale jeszcze nie dodana/);
  assert.match(norm(win.textContent), /Dodaj trasę/, 'still on the routes step');
  typeInto(form().querySelector('[data-field="place"]'), '');
  assert.equal(error.hidden, true, 'the message goes with the edit');
  click(win, 'next');
  assert.match(norm(win.textContent), /Co zobaczy mostek/);
  win.remove();
});

test('the wizard names the failing route of the destinations check', async () => {
  const asked = [];
  const api = { test: async (req) => { asked.push(req); return { ok: false, steps: [{ step: 'places', ok: false, ms: 3, messageCode: 'place_refused', hintCode: 'check_rights', detail: `route=${req.draft.routes[0].routeId}` }] }; } };
  const { win } = openWizard({ api });
  toConnection(win, 'amqp');
  fillConnection(win);
  click(win, 'next');
  const form = win.querySelector('[data-role="route-form"]');
  change(form.querySelector('[data-role="topic"]'), { value: 'wyniki' });
  typeInto(form.querySelector('[data-field="exchange"]'), 'orders');
  click(win, 'route-add');
  click(win, 'probe');
  await tick();
  await tick();
  assert.match(asked[0].draft.routes[0].routeId, /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
  assert.match(norm(win.querySelector('[data-role="probe-result"]').textContent), /Trasa: ↑ wyniki → orders/);
  assert.match(norm(win.querySelector('[data-role="probe-result"]').textContent), /Sprawdź w RabbitMQ, czy login ma prawo zapisu/);
  win.remove();
});

test('the protocol version no longer sits right under the host hint, and the key error says encrypted keys are not supported', () => {
  const { win } = openWizard();
  toConnection(win);
  assert.match(win.querySelector('[data-role="version"]').getAttribute('style'), /margin-top:\s*12px/);
  assert.match(norm(win.textContent), /Zaszyfrowane klucze nie są obsługiwane/);
  assert.equal(M.keyFileProblem('-----BEGIN ENCRYPTED PRIVATE KEY-----\nx\n-----END ENCRYPTED PRIVATE KEY-----'), 'encrypted');
  const pl = JSON.parse(readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), '..', '..', '..', 'i18n', 'pl.json'), 'utf8')).tentabus_bridges.form;
  assert.match(pl.file_encrypted, /zaszyfrowane klucze nie są obsługiwane/);
  win.remove();
});

test('a route whose place the other system lacks or refuses is not told as a broken connection setting', () => {
  const view = (code) => ({ detail: detail(), summary: { state: 'config_invalid' }, figures: new Map(code ? [['r1', { routeId: 'r1', topic: 'wyniki', lastError: { code, ms: 1 }, rejected: 0 }]] : []), statusComplete: true, nowMs: 2_000_000, unprocessedTotal: 0 });
  for (const code of ['topic_not_authorized', 'exchange_not_found', 'queue_not_found']) {
    const [first] = attentionAlerts(view(code));
    assert.equal(first.title, 'Trasa nie może użyć swojego miejsca', code);
    assert.match(first.text, /uprawnienia loginu/);
    assert.deepEqual(first.actions.map(([act]) => act), ['goto-routes']);
  }
  const [plain] = attentionAlerts(view(null));
  assert.equal(plain.title, 'Konfiguracja mostka jest błędna', 'a bridge with no route error keeps the settings alert');
  assert.deepEqual(plain.actions.map(([act]) => act), ['connection']);
});

test('the title line of a bridge with several servers says how many more there are, like its list row', () => {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const view = { detail: detail(), summary: { state: 'running' }, nodes: [], figures: new Map(), history: null, journal: null, policies: new Map(), section: 'state', canWrite: true, rate: 0, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 };
  drawBridgeDetail(body, { view: () => view, go: () => {} });
  assert.equal(norm(body.querySelector('[data-role="subtitle"]').textContent), 'MQTT · mqtt.a:8883 +2 · 1 trasa');
  body.remove();
});
