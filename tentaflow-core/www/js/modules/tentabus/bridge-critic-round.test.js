// =============================================================================
// File: modules/tentabus/bridge-critic-round.test.js
// Description: The second GUI critic pass: an inbound route's stored filter in
// its form, journal tokens in words, the address refusal, the connection window's
// stored consent and pin, route errors in "Wymaga uwagi", consumers of deleted
// routes, and where an unprocessed message came from.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const M = await import('./bridge-model.js');
const W = await import('./bridge-windows.js');
const { attentionAlerts, drawBridgeDetail } = await import('./bridge-detail.js');
const { consumerRows, filterConsumerRows } = await import('./consumers.js');
const { unprocessedRecord, sourceText } = await import('./unprocessed.js');
const { openBridgeWizard } = await import('./bridge-wizard.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const closeWindows = () => document.querySelectorAll('tf-window').forEach((w) => w.remove());
const tick = () => new Promise((r) => setTimeout(r, 5));
const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); el.dispatchEvent(new window.Event('change', { bubbles: true })); };
const route = (o) => ({ routeId: 'r1', direction: 'out', topic: 'wyniki', enabled: true, externalJson: '{"topic":"a/b","qos":1,"retain":"never"}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '', ...o });
const detail = (o = {}, tls = '{"mode":"server"}') => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, updatedAtMs: 7_000, secretNames: ['password'], secrets: [{ name: 'password', setAtMs: 1 }],
  config: { name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', endpointJson: '{"hosts":["mqtt.a"],"port":8883,"version":"auto"}', tlsJson: tls, authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '', routes: [route()] },
  ...o,
});
const summary = (o = {}) => ({ bridgeId: 'b1', name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', enabled: true, keyUid: 'K1', state: 'running', stateSinceMs: 1_000, ...o });

test('"Zmień trasę" of an inbound route fills the filters from the stored route', () => {
  const stored = route({ direction: 'in', externalJson: '{"filters":["lab/odczyty/#"],"qos":1,"retained":"deliver"}' });
  const d = detail();
  d.config.routes = [stored];
  const api = { routeSet: async () => ({ bridge: d }) };
  const win = W.openRouteWindow({ api, detail: d, route: stored, topics: ['wyniki'], describeError: String, onDone: () => {} });
  const field = win.querySelector('[data-field="filters"]');
  assert.equal(field.getAttribute('value'), 'lab/odczyty/#', 'the textarea is given the stored filter as its value');
  assert.equal(field.value, 'lab/odczyty/#');
  const single = route({ direction: 'in', externalJson: '{"filter":"a/b"}' });
  assert.equal(M.routeToDraft(single).filters, 'a/b');
});

test('journal facts name states, secrets, reasons and last errors in words, and keep an unknown token as it is', () => {
  const text = M.journalFacts([
    { key: 'from', value: 'running' }, { key: 'to', value: 'key_disabled' }, { key: 'from', value: 'none' }, { key: 'to', value: 'bridge_disabled' },
    { key: 'secret', value: 'password' }, { key: 'reason', value: 'hosts_changed' }, { key: 'last', value: 'auth_refused' }, { key: 'reason', value: 'brand_new_reason' },
  ]);
  assert.equal(text, 'z Działa, na Klucz mostka wyłączony, z brak, na Wstrzymany, sekret hasło, powód zmiana adresu, ostatnia: Serwer odmówił logowania, powód brand_new_reason');
});

test('an address the security rules refuse is not told as an address the node cannot see', () => {
  const [row] = M.testRows([{ step: 'address', ok: false, ms: 1, messageCode: 'address_not_allowed', hintCode: 'check_address', detail: 'hosts=1' }]);
  assert.match(row.hint, /zablokowany przez zasady bezpieczeństwa/);
  assert.doesNotMatch(row.hint, /czy node go widzi/);
});

test('the connection window keeps the stored plain-text consent, hides the pin without TLS, and says a saved password stays', async () => {
  const calls = [];
  const api = { update: async (d, o, confirm) => { calls.push(['update', confirm]); return { bridge: d }; }, secretSet: async () => [] };
  const plain = detail({}, '{"mode":"off"}');
  const win = W.openConnectionWindow({ api, detail: plain, describeError: String, onDone: () => {} });
  assert.equal(win.querySelector('[data-role="plain-ok"]').hasAttribute('checked'), true, 'consent is pre-checked');
  assert.equal(win.querySelector('[data-field="pin"]').hidden, true, 'nothing to pin without TLS');
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), true, 'keeping the consent is no change');
  typeInto(win.querySelector('[data-field="username"]'), 'inny');
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), false);
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls, [['update', true]]);
  const held = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  assert.match(held.querySelector('[data-field="password"]').getAttribute('hint'), /Zostaw puste/);
  typeInto(held.querySelector('[data-field="host"]'), 'mqtt.b');
  assert.doesNotMatch(held.querySelector('[data-field="password"]').getAttribute('hint'), /Zostaw puste/, 'the new address clears the password');
});

test('a new address with the password typed again reports the secret as replaced, not lost', async () => {
  const api = { update: async (d) => ({ bridge: d, secretsCleared: true }), secretSet: async () => [] };
  let result = null;
  const win = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: (r) => { result = r; } });
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.b');
  typeInto(win.querySelector('[data-field="password"]'), 'nowe');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal(result.secretsCleared, true);
  assert.deepEqual(result.secretsLost, []);
});

test('"Wymaga uwagi" lists route errors and the unprocessed messages of the route topics', () => {
  const figures = new Map([['r1', { routeId: 'r1', topic: 'wyniki', lastError: { code: 'bridge_rejected', ms: 1 }, rejected: 2 }]]);
  const alerts = attentionAlerts({ detail: detail(), summary: summary(), figures, statusComplete: true, nowMs: 2_000_000, unprocessedTotal: 3 });
  const text = alerts.map((a) => `${a.title} ${a.text}`).join(' | ');
  assert.match(text, /1 trasa zgłasza błędy/);
  assert.match(text, /Topik odrzucił wiadomość z zewnątrz, 2 odrzucone/);
  assert.match(text, /3 wiadomości \(ze wszystkich źródeł/);
  assert.equal(attentionAlerts({ detail: detail(), summary: summary(), figures: new Map(), statusComplete: true, nowMs: 2_000_000, unprocessedTotal: 0 }).length, 0);
});

test('the bridge page words its hint, environment and missing-bridge link as the critic asked', () => {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const view = { detail: detail(), summary: summary(), nodes: [], figures: new Map(), history: null, journal: null, policies: new Map(), section: 'access', canWrite: true, rate: 1, nodeName: (i) => i, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 };
  drawBridgeDetail(body, { view: () => view, go: () => {} });
  assert.match(norm(body.textContent), /Wyłączysz go przyciskiem obok/);
  assert.doesNotMatch(norm(body.textContent), /Można go wyłączyć w Dostępie/);
  const adv = document.createElement('div');
  document.body.appendChild(adv);
  drawBridgeDetail(adv, { view: () => ({ ...view, section: 'advanced' }), go: () => {} });
  assert.match(norm(adv.textContent), /Środowisko\s*Prod/);
  const gone = document.createElement('div');
  document.body.appendChild(gone);
  drawBridgeDetail(gone, { view: () => ({ ...view, detail: null, error: new Error('bus.bridge_not_found'), errorKind: 'not_found' }), go: () => {} });
  assert.match(norm(gone.textContent), /Wszystkie mostki/);
});

test('a consumer of a deleted route or bridge is marked, cannot be paused, and a known route is untouched', () => {
  const bridges = [{ bridgeId: 'b1', name: 'mqtt-szpital', keyUid: 'K1', routesKnown: true, routes: [{ routeId: 'live-route', direction: 'out', topic: 'wyniki', externalJson: '{"topic":"a"}' }] }];
  const groups = [
    { group: 'k:K1.br-live-route', topic: 'wyniki', canAdmin: true },
    { group: 'k:K1.br-e01b9247deadbeef', topic: 'wyniki', canAdmin: true },
    { group: 'k:GONE.br-0123456789ab', topic: 'wyniki', canAdmin: true, keyGone: true },
  ];
  const rows = consumerRows({ groups, stats: null, bridges });
  assert.deepEqual(rows.map((r) => Boolean(r.orphan)), [false, true, true]);
  assert.equal(rows[1].label, 'Odbiorca usuniętej trasy e01b9247');
  assert.equal(M.orphanBridgeGroup('k:K1.br-x', null), null, 'nothing is called an orphan before the bridges are known');
  assert.equal(M.orphanBridgeGroup('k:K1.br-x', [{ keyUid: 'K1', routesKnown: false, routes: [] }]), null, 'nor before the routes are');
  const kept = filterConsumerRows(rows, { filter: 'all', query: '' });
  assert.equal(kept.rows.length, 3);
});

test('an unprocessed message of a bridge says "z zewnątrz", the bridge reason in words and the route by where it points', () => {
  const enc = (t) => new TextEncoder().encode(t);
  const headers = (o) => Object.entries(o).map(([key, v]) => ({ key, value: enc(String(v)) }));
  const rec = unprocessedRecord('wyniki', { partition: 0, offset: 1, timestampMs: 1000, headers: headers({ 'dlq.reason': 'bridge_rejected', 'dlq.bridge': 'mqtt-szpital', 'dlq.bridge_route': '0123456789abcdef', 'dlq.bridge_external': 'odczyty/#', 'dlq.bridge_direction': 'in', 'dlq.bridge_reason': 'schema_violation' }) });
  assert.equal(sourceText(rec), 'z zewnątrz (odrzucona przy zapisie)');
  assert.equal(M.TB('dlq_origin.why.schema_violation'), 'Nie pasuje do wzoru wiadomości');
});

test('after a failed connection test the wizard says so next to "Dalej", and still lets the bridge go on', async () => {
  const api = { create: async () => ({}), secretSet: async () => [], setEnabled: async () => ({}), test: async () => ({ ok: false, steps: [{ step: 'connect', ok: false, ms: 1, messageCode: 'connect_failed', hintCode: 'check_server', detail: '' }] }) };
  const win = openBridgeWizard({ instanceLabel: 'P', api, kinds: ['mqtt'], topics: ['wyniki'], existingNames: [], blockers: [], describeError: String, onCreated: () => {}, onOpen: () => {} });
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  win.querySelector('[data-act="next"]').click();
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.local');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  assert.equal(win.querySelector('[data-role="test-warn"]').hidden, true);
  win.querySelector('[data-act="test"]').click();
  await tick();
  assert.equal(win.querySelector('[data-role="test-warn"]').hidden, false);
  assert.match(norm(win.querySelector('[data-role="test-warn"]').textContent), /Test połączenia się nie powiódł/);
  assert.equal(win.querySelector('[data-act="next"]').hasAttribute('disabled'), false);
  assert.ok(win.querySelector('.tb-name-field') === null, 'the name field belongs to step one only');
});

test('the route delete window of a sending route says its consumer goes too; a receiving route has none', () => {
  closeWindows();
  const out = W.openRouteRemoveWindow({ api: {}, detail: detail(), route: route({ direction: 'out' }), describeError: String, onDone: () => {} });
  assert.match(norm(out.textContent), /Usuniemy też odbiorcę tej trasy/);
  closeWindows();
  const inbound = W.openRouteRemoveWindow({ api: {}, detail: detail(), route: route({ direction: 'in' }), describeError: String, onDone: () => {} });
  assert.doesNotMatch(norm(inbound.textContent), /odbiorcę tej trasy/);
  closeWindows();
});

test('the wizard moves the port with the encryption choice until a port is typed, and hides the certificate name without TLS', () => {
  closeWindows();
  const api = { create: async () => ({}), secretSet: async () => [], setEnabled: async () => ({}), test: async () => ({ ok: true, steps: [] }) };
  const win = openBridgeWizard({ instanceLabel: 'P', api, kinds: ['mqtt'], topics: ['wyniki'], existingNames: [], blockers: [], describeError: String, onCreated: () => {}, onOpen: () => {} });
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  win.querySelector('[data-act="next"]').click();
  const port = () => win.querySelector('[data-field="port"]');
  const choose = (value) => win.querySelector('[data-role="security"]').dispatchEvent(new window.CustomEvent('change', { detail: { value }, bubbles: true }));
  assert.equal(String(port().value ?? port().getAttribute('value')), '8883');
  choose('off');
  assert.equal(String(port().value), '1883');
  assert.equal(win.querySelector('[data-field="serverName"]').hidden, true);
  choose('server');
  assert.equal(String(port().value), '8883');
  assert.equal(win.querySelector('[data-field="serverName"]').hidden, false);
  typeInto(port(), '1999');
  choose('off');
  assert.equal(String(port().value), '1999', 'a typed port stays');
  closeWindows();
});

test('the enable and route windows say a new out route starts from the newest messages', () => {
  closeWindows();
  const sentence = /zaczną wychodzić na zewnątrz od najnowszych, a nie od początku topiku/;
  const d = detail();
  d.config.routes = [route({ direction: 'out' })];
  // Enabling again goes on where the routes stood; only a route that never ran starts at the moment it was added.
  const neverRan = /Trasa na zewnątrz, która jeszcze nie działała, wyśle wiadomości zapisane od chwili jej dodania/;
  let win = W.openEnableWindow({ api: {}, detail: d, describeError: String, onDone: () => {} });
  assert.match(norm(win.textContent), /od miejsca, w którym stanęły/);
  assert.match(norm(win.textContent), neverRan);
  assert.doesNotMatch(norm(win.textContent), sentence, 'no "from the newest" next to "where they stood"');
  closeWindows();
  const inOnly = detail();
  inOnly.config.routes = [route({ direction: 'in' })];
  win = W.openEnableWindow({ api: {}, detail: inOnly, describeError: String, onDone: () => {} });
  assert.doesNotMatch(norm(win.textContent), neverRan);
  closeWindows();
  win = W.openRouteWindow({ api: {}, detail: d, topics: ['wyniki', 'inne'], describeError: String, onDone: () => {} });
  win.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'wyniki' } }));
  typeInto(win.querySelector('[data-field="place"]'), 'x/y');
  assert.match(norm(win.textContent), sentence);
  closeWindows();
  const stored = route({ direction: 'out' });
  d.config.routes = [stored];
  win = W.openRouteWindow({ api: {}, detail: d, route: stored, topics: ['wyniki', 'inne'], describeError: String, onDone: () => {} });
  typeInto(win.querySelector('[data-field="place"]'), 'c/d');
  assert.doesNotMatch(norm(win.textContent), sentence, 'a route that keeps its topic keeps no such note');
  win.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'inne' } }));
  assert.match(norm(win.textContent), sentence, 'a route moved to another topic starts from the newest');
  closeWindows();
});
