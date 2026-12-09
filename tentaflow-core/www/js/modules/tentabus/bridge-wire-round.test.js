// =============================================================================
// File: modules/tentabus/bridge-wire-round.test.js
// Description: What the bridge screens say about the answers of the TB-07 wire
// round: the journal's facts and local time, coded details as sentences, the
// bridge an unprocessed message came from, the key switched off and on, the
// consumers that go with a route, and the counters a route refuses.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const M = await import('./bridge-model.js');
const W = await import('./bridge-windows.js');
const { drawBridgeDetail, attentionAlerts } = await import('./bridge-detail.js');
const { bridgeApi } = await import('./bridge-api.js');
const { unprocessedRecord, bridgeOriginText } = await import('./unprocessed.js');
const { recordFacts } = await import('./unprocessed-windows.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const tick = () => new Promise((r) => setTimeout(r, 5));
const detail = (o = {}) => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, updatedAtMs: 7_000, secretNames: ['password'], secrets: [],
  config: { name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', endpointJson: '{"hosts":["mqtt.a"],"port":8883,"version":"auto"}', tlsJson: '{"mode":"server"}', authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '', routes: [{ routeId: 'r1', direction: 'out', topic: 'wyniki', enabled: true, externalJson: '{"topic":"a/b","qos":1,"retain":"never"}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '' }] },
  ...o,
});
const summary = (o = {}) => ({ bridgeId: 'b1', name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', enabled: true, keyUid: 'K1', state: 'running', stateSinceMs: 1_000, stateDetail: '', ...o });

function page(view) {
  const body = document.createElement('div');
  document.body.appendChild(body);
  const moves = [];
  const base = { detail: detail(), summary: summary(), nodes: [], figures: new Map(), history: null, journal: null, policies: new Map(), section: 'state', canWrite: true, rate: 3, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 };
  drawBridgeDetail(body, { view: () => ({ ...base, ...view }), go: (a) => moves.push(a) });
  return { body, moves };
}

test('the journal shows the local time from tsMs, a translated title from the code, and only whitelisted facts', () => {
  const entry = {
    ts: '2026-12-02 10:00:00', tsMs: 1_764_669_600_000, action: 'bus.bridge.route_add', code: 'route_add', actorLabel: 'Anna', details: '{"secret":"hunter2","routeId":"r-77"}',
    facts: [{ key: 'name', value: 'mqtt-szpital' }, { key: 'direction', value: 'out' }, { key: 'routeId', value: 'r-77' }, { key: 'tls_changed', value: 'no' }],
  };
  assert.equal(M.journalTitle(entry), 'Dodano trasę');
  assert.equal(M.journalTitle({ code: 'key_disable' }), 'Wyłączono klucz mostka');
  assert.equal(M.journalTitle({ code: 'something_new' }), 'Zdarzenie mostka');
  assert.equal(M.journalFacts(entry.facts), 'nazwa mqtt-szpital, kierunek na zewnątrz, szyfrowanie zmienione: nie');
  assert.equal(M.journalWhen({ tsMs: 0 }, String), '-');
  assert.equal(M.journalWhen(entry, (ms) => `at ${ms}`), 'at 1764669600000');
  const { body } = page({ section: 'log', journal: [entry] });
  const text = norm(body.textContent);
  assert.match(text, /Dodano trasę/);
  assert.match(text, /kierunek na zewnątrz/);
  assert.doesNotMatch(body.innerHTML, /hunter2|r-77/);
});

test('coded details become sentences, an unknown code a plain line, no code nothing', () => {
  assert.match(M.detailSentence('topic_environment_mismatch', 'topic=prod node=dev'), /Topik jest ze środowiska „Prod”, a ten node działa w środowisku „Dev”/);
  assert.match(M.detailSentence('bridge_environment_mismatch', 'bridge=test node=prod'), /Mostek jest ze środowiska „Test”/);
  assert.match(M.detailSentence('secret_missing', 'secret=password'), /Brakuje sekretu „hasło”/);
  assert.match(M.detailSentence('future_code', 'x=1'), /nie umie opisać/);
  assert.equal(M.detailSentence(null, 'free text from a broker'), null);
});

test('an environment mismatch is an amber state with its sentence; a missing password has its own alert', () => {
  assert.equal(M.stateTone('environment_mismatch'), 'warn');
  assert.equal(M.stateLabel('environment_mismatch'), 'Inne środowisko');
  const env = attentionAlerts({ detail: detail(), summary: summary({ state: 'environment_mismatch', stateDetail: 'topic=prod node=dev', stateDetailCode: 'topic_environment_mismatch' }), figures: new Map(), statusComplete: true, nowMs: 2_000_000 });
  assert.match(env[0].text, /ze środowiska „Prod”/);
  const secret = attentionAlerts({ detail: detail(), summary: summary({ state: 'access_refused', stateDetail: 'secret=password', stateDetailCode: 'secret_missing' }), figures: new Map(), statusComplete: true, nowMs: 2_000_000 });
  assert.equal(secret[0].title, 'Mostek nie ma hasła');
  assert.deepEqual(secret[0].actions.map((a) => a[0]), ['password']);
});

test('a route reports its coded detail, its refusals and the new last errors in words', () => {
  const figures = M.routeFigures([{ stale: false, routes: [{ routeId: 'r1', direction: 'in', topic: 'wyniki', state: 'environment_mismatch', sinceMs: 5, detail: 'topic=prod node=dev', detailCode: 'topic_environment_mismatch', rejected: 3, lastError: { code: 'bridge_rejected', ms: 9 } }] }]);
  const f = figures.get('r1');
  assert.match(f.detail, /ze środowiska „Prod”/);
  assert.equal(M.errorText('bridge_rejected'), 'Topik odrzucił wiadomość z zewnątrz');
  assert.equal(M.errorText('mapping'), 'Nie udało się przepisać pól wiadomości');
  assert.equal(M.errorText('bridge_delivery_failed'), 'Nie dostarczono wiadomości na zewnątrz');
  const { body } = page({ figures, nodes: M.nodeRows([{ nodeId: 'n1', stale: false, state: 'environment_mismatch', routes: [], detail: 'bridge=test node=prod', detailCode: 'bridge_environment_mismatch' }]) });
  const text = norm(body.textContent);
  assert.match(text, /Topik odrzucił wiadomość z zewnątrz/);
  assert.match(text, /3 odrzucone/);
  assert.match(text, /Mostek jest ze środowiska „Test”/);
});

test('the connection page shows the stored version, and the version a node resolved beside it', () => {
  const { body } = page({ section: 'connection', protocolText: 'MQTT 5' });
  const text = norm(body.textContent);
  assert.match(text, /Automatycznie/);
  assert.match(text, /Teraz działa jako MQTT 5/);
});

test('a loopback refusal in the connection test says loopback is for Dev only', () => {
  const rows = M.testRows([{ step: 'address', ok: false, ms: 1, messageCode: 'address_not_allowed', hintCode: 'fix_hosts', detail: 'hosts=1 reason=loopback_dev_only' }]);
  assert.match(rows[0].hint, /loopback i localhost są dozwolone tylko w środowisku Dev/);
  const other = M.testRows([{ step: 'address', ok: false, ms: 1, messageCode: 'address_not_allowed', hintCode: 'fix_hosts', detail: 'hosts=1' }]);
  assert.doesNotMatch(other[0].hint, /loopback/);
});

test('an unprocessed message names the bridge, its route, direction and reason; a bare reason stays a bare reason', () => {
  const enc = (t) => new TextEncoder().encode(t);
  const headers = (o) => Object.entries(o).map(([k, v]) => ({ key: k, value: enc(String(v)) }));
  const rec = unprocessedRecord('wyniki', { partition: 0, offset: 4, timestampMs: 1000, headers: headers({ 'dlq.reason': 'bridge_rejected', 'dlq.bridge': 'mqtt-szpital', 'dlq.bridge_id': 'b1', 'dlq.bridge_route': '0123456789abcdef', 'dlq.bridge_direction': 'in', 'dlq.bridge_reason': 'payload_too_large' }) });
  assert.equal(rec.reason, 'bridge_rejected');
  assert.equal(bridgeOriginText(rec.bridge), 'z mostka mqtt-szpital (trasa 01234567, z zewnątrz) - Wiadomość jest za duża');
  const facts = recordFacts(rec, 3, 2_000_000).find(([k]) => k === 'Mostek');
  assert.match(facts[1], /mqtt-szpital/);
  const bare = unprocessedRecord('wyniki', { partition: 0, offset: 5, timestampMs: 1000, headers: headers({ 'dlq.reason': 'bridge_rejected', 'dlq.bridge_reason': 'field_policy' }) });
  assert.equal(bridgeOriginText(bare.bridge), 'narusza zasadę pól');
  const notJson = unprocessedRecord('wyniki', { partition: 0, offset: 7, timestampMs: 1000, headers: headers({ 'dlq.reason': 'bridge_rejected', 'dlq.bridge_reason': 'invalid_json' }) });
  assert.equal(bridgeOriginText(notJson.bridge), 'Niepoprawny JSON');
  const mismatch = unprocessedRecord('wyniki', { partition: 0, offset: 8, timestampMs: 1000, headers: headers({ 'dlq.reason': 'bridge_rejected', 'dlq.bridge_reason': 'schema_violation', 'dlq.error_message': 'bus.schema_violation: <root>: payload is not valid JSON' }) });
  assert.equal(bridgeOriginText(mismatch.bridge), 'Nie pasuje do wzoru wiadomości', 'the same words as the topic-level reason; the message text is not read');
  const plain = unprocessedRecord('wyniki', { partition: 0, offset: 6, timestampMs: 1000, headers: headers({ 'dlq.reason': 'consumer_error' }) });
  assert.equal(plain.bridge, null);
});

test('the read-position move is one call that names the route, the target and the time', async () => {
  const sent = [];
  const call = async (kind, request) => { sent.push([kind, request]); return { routeId: 'r1', epoch: 2, positions: [] }; };
  const api = bridgeApi({ call, instanceId: () => 'inst' });
  const answer = await api.cursorReset('b1', 'r1', 'timestamp', 1_700_000_000_000);
  await api.cursorReset('b1', 'r1', 'earliest');
  assert.equal(answer.epoch, 2);
  assert.deepEqual(sent, [
    ['busBridgeCursorResetRequest', { instanceId: 'inst', bridgeId: 'b1', routeId: 'r1', to: 'timestamp', atMs: 1_700_000_000_000 }],
    ['busBridgeCursorResetRequest', { instanceId: 'inst', bridgeId: 'b1', routeId: 'r1', to: 'earliest', atMs: null }],
  ]);
});

test('"Wyłącz klucz" asks first, sends active=false, and lands on the page; "Włącz klucz" is offered when the key is off', async () => {
  const sent = [];
  const call = async (kind, request) => { sent.push([kind, request]); return { bridge: { bridgeId: 'b1', keyActive: false } }; };
  const api = bridgeApi({ call, instanceId: () => 'inst' });
  let done = null;
  const win = W.openBridgeKeyDisableWindow({ bridgeName: 'mqtt-szpital', disable: () => api.keySetActive('b1', false), describeError: String, onDone: (r) => { done = r; } });
  assert.match(norm(win.textContent), /Klucz tego mostka przestanie działać od razu/);
  assert.equal(sent.length, 0, 'nothing is sent before the confirmation');
  win.querySelector('[data-act="go"]').click();
  await tick();
  assert.deepEqual(sent, [['busBridgeKeySetActiveRequest', { instanceId: 'inst', bridgeId: 'b1', active: false }]]);
  assert.equal(done.keyActive, false);
  const on = page({ section: 'access' });
  assert.ok(on.body.querySelector('[data-act="key-disable"]'));
  assert.equal(on.body.querySelector('[data-act="key-enable"]'), null);
  const off = page({ section: 'access', detail: detail({ keyActive: false }) });
  off.body.querySelector('[data-act="key-enable"]').click();
  assert.equal(off.moves[0].kind, 'key-enable');
  const refused = attentionAlerts({ detail: detail({ keyActive: false }), summary: summary({ state: 'key_disabled' }), figures: new Map(), statusComplete: true });
  assert.deepEqual(refused[0].actions.map((a) => a[0]), ['key-enable']);
});

test('a refused key switch keeps the window open with the refusal', async () => {
  const win = W.openBridgeKeyDisableWindow({ bridgeName: 'x', disable: async () => { throw new Error('bus.forbidden'); }, describeError: () => 'Brak uprawnień', onDone: () => assert.fail('must not close') });
  win.querySelector('[data-act="go"]').click();
  await tick();
  assert.equal(win.querySelector('[data-role="error"]').hidden, false);
  assert.match(norm(win.querySelector('[data-role="error"]').textContent), /Brak uprawnień/);
});

test('removing a route or a bridge mentions the consumers that went with it, with Polish plural forms', () => {
  assert.equal(M.consumersRemovedText(0), '');
  assert.equal(M.consumersRemovedText(1), 'Usunięto też odbiorców mostka: 1.');
  assert.equal(M.consumersRemovedText(3), 'Usunięto też odbiorców mostka: 3.');
  const calls = [];
  const api = bridgeApi({ call: async (k, r) => { calls.push(k); return { bridge: { bridgeId: 'b1' }, consumersRemoved: 2 }; }, instanceId: () => 'i' });
  return api.routeRemove(detail(), 'r1').then((answer) => assert.equal(answer.consumersRemoved, 2));
});

test('the 24 h chart takes the real sparse sample shape, draws a lone bucket as a visible mark, and never goes negative', () => {
  const now = 1_764_669_600_000 + 100_000;
  const one = M.historyPoints([{ tsMs: 1_764_669_600_000, lag: 0, outMsgs: 4, inMsgs: 1, errors: 0 }], now);
  assert.deepEqual(one.map((p) => p.y), [5], 'no made-up zero before a lone bucket');
  const sparse = M.historyPoints([{ tsMs: now - 3 * 900_000, outMsgs: 2, inMsgs: 0 }, { tsMs: now - 900_000 * 0, outMsgs: 7, inMsgs: 0 }], now);
  assert.ok(sparse.every((p) => p.y >= 0));
  assert.equal(sparse.at(-1).y, 7);
});

// ---------------------------------------------------------------------------
// Review round: what the windows and the page do with the stored state
// ---------------------------------------------------------------------------

const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); el.dispatchEvent(new window.Event('change', { bubbles: true })); };
const withSecrets = (names) => detail({ secretNames: ['password', 'client_key_pem', 'client_key_password'], secrets: names.map((name) => ({ name, setAtMs: 1_000 })) });
const loginPlain = (d) => ({ ...d, config: { ...d.config, authJson: '{"mechanism":"plain","username":"most"}' } });

function fakeApi({ failSecret = false, failRouteAt = -1 } = {}) {
  const calls = [];
  let routeCalls = 0;
  const api = {
    update: async (d, override) => { calls.push(['update', override]); return { bridge: d }; },
    secretSet: async (id, name, value) => { calls.push(['secret', name, value]); if (failSecret) throw new Error('bus.bridge_secret_too_large'); return []; },
    routeSet: async (d, route) => { calls.push(['routeSet', route.direction]); if (routeCalls++ === failRouteAt) throw new Error('bus.bridge_changed'); return { bridge: { ...d, updatedAtMs: d.updatedAtMs + 1 } }; },
  };
  return { api, calls };
}

test('the connection window counts the secrets that are set, not the names a secret can have', () => {
  const { api } = fakeApi();
  // Nothing is set: switching to a plain login asks for the password at once, and a host change has nothing to clear.
  const none = W.openConnectionWindow({ api, detail: { ...detail(), config: { ...detail().config, authJson: '{"mechanism":"external"}' } }, describeError: String, onDone: () => {} });
  assert.ok(none.querySelector('[data-field="password"]'), 'the password field is in the connection window');
  typeInto(none.querySelector('[data-field="host"]'), 'mqtt.b');
  assert.doesNotMatch(norm(none.querySelector('[data-role="impact"]').textContent), /zostaną usunięte/);
  // A password is set: the same host change says it goes.
  const held = W.openConnectionWindow({ api, detail: withSecrets(['password']), describeError: String, onDone: () => {} });
  typeInto(held.querySelector('[data-field="host"]'), 'mqtt.c');
  assert.match(norm(held.querySelector('[data-role="impact"]').textContent), /Podaj hasło|zostaną usunięte/);
});

test('mutual TLS can be chosen in the connection window, which then asks for the certificate and the key', () => {
  const { api } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: withSecrets(['password']), describeError: String, onDone: () => {} });
  assert.ok(win.querySelector('[data-role="cert"]') && win.querySelector('[data-role="key"]'), 'the certificate and key pickers exist');
  win.querySelector('[data-role="security"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'mutual' } }));
  assert.match(norm(win.querySelector('[data-role="impact"]').textContent), /certyfikat|klucz/i);
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), true);
});

test('a password typed with the connection unchanged goes alone, with no update', async () => {
  const { api, calls } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: loginPlain(withSecrets([])), describeError: String, onDone: () => {} });
  typeInto(win.querySelector('[data-field="password"]'), 'tajne');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls, [['secret', 'password', 'tajne']]);
});

test('after a refused save the password window unlocks as soon as anything is typed again', async () => {
  const { api } = fakeApi({ failSecret: true });
  const win = W.openPasswordWindow({ api, detail: detail(), describeError: () => 'za duże', onDone: () => {} });
  const save = win.querySelector('[data-act="save"]');
  typeInto(win.querySelector('[data-role="password"]'), 'a');
  save.click();
  await tick();
  assert.equal(win.querySelector('[data-role="error"]').hidden, false);
  assert.equal(save.hasAttribute('disabled'), true, 'the refused draft is not sent twice');
  typeInto(win.querySelector('[data-role="password"]'), 'b');
  assert.equal(save.hasAttribute('disabled'), false, 'another keystroke unlocks it');
});

test('a second route that fails after the first was stored closes the window and says what was saved', async () => {
  const { api } = fakeApi({ failRouteAt: 1 });
  let result = null;
  const win = W.openRouteWindow({ api, detail: detail(), topics: ['wyniki'], describeError: () => 'zmieniono w międzyczasie', onDone: (r) => { result = r; } });
  win.querySelector('[data-role="direction"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'both' } }));
  win.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'wyniki' } }));
  typeInto(win.querySelector('[data-field="place"]'), 'x/y');
  typeInto(win.querySelector('[data-field="filters"]'), 'z/#');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.ok(result?.partial, 'the page is told it was partial');
  assert.equal(M.partialText(result.partial), 'Zapisano: trasa na zewnątrz. Nie zapisano: trasa z zewnątrz. Powód: zmieniono w międzyczasie');
});

test('a key that fails after the certificates were stored is reported as a partial save', async () => {
  const { api, calls } = fakeApi({ failSecret: true });
  const mutual = withSecrets(['password']);
  mutual.config = { ...mutual.config, tlsJson: '{"mode":"mutual"}' };
  let result = null;
  const win = W.openCertificateWindow({ api, detail: mutual, describeError: () => 'za duże', onDone: (r) => { result = r; } });
  const pick = (role, text) => win.querySelector(`[data-role="${role}"]`).dispatchEvent(new window.CustomEvent('change', { detail: { files: [{ name: `${role}.pem`, text: async () => text }] } }));
  pick('cert', '-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----');
  pick('key', '-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----');
  await tick();
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls.map((c) => c[0]), ['update', 'secret']);
  assert.match(M.partialText(result.partial), /^Zapisano: certyfikaty\. Nie zapisano: klucz klienta\./);
});

test('a poll rewrites the counters in the routes tables and leaves their rows and buttons alone', () => {
  const mk = (msgs) => new Map([['r1', { routeId: 'r1', state: 'running', msgs, lag: 0, rejected: 0, lastError: null, detail: null }]]);
  const body = document.createElement('div');
  document.body.appendChild(body);
  let view = { detail: detail(), summary: summary(), nodes: [], figures: mk(1), history: null, journal: null, policies: new Map(), section: 'routes', canWrite: true, rate: 1, nodeName: (i) => i, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 };
  const ctx = { view: () => view, go: () => {} };
  drawBridgeDetail(body, ctx);
  const edit = body.querySelector('[data-act="route-edit"]');
  assert.match(norm(body.querySelector('tr[data-route="r1"]').textContent), /1/);
  view = { ...view, figures: mk(2500) };
  drawBridgeDetail(body, ctx);
  assert.equal(body.querySelector('[data-act="route-edit"]'), edit, 'the button is the same element after a poll');
  assert.match(norm(body.querySelector('tr[data-route="r1"] [data-cell="msgs"]').textContent), /2\s?500/);
  view = { ...view, section: 'state', figures: mk(3) };
  drawBridgeDetail(body, ctx);
  const row = body.querySelector('[data-role="routes"] tr[data-route="r1"]');
  view = { ...view, figures: mk(9) };
  drawBridgeDetail(body, ctx);
  assert.equal(body.querySelector('[data-role="routes"] tr[data-route="r1"]'), row, 'the State table keeps its rows too');
  assert.match(norm(row.textContent), /9/);
});

test('"Co widzi mostek" words the fields a rule shows, and falls back on the "Wszyscy" rule', () => {
  const own = page({ section: 'access', policies: new Map([['wyniki', [{ subjectType: 'api_key', direction: 'read', fields: ['a', 'b'] }]]]) });
  assert.match(norm(own.body.textContent), /widzi 2 pola/);
  const any = page({ section: 'access', policies: new Map([['wyniki', [{ subjectType: 'any', direction: 'read', fields: ['a'] }]]]) });
  assert.match(norm(any.body.textContent), /widzi 1 pole \(reguła „Wszyscy”\)/);
  assert.doesNotMatch(norm(any.body.textContent), /nieużywana/, 'a rule of everybody is not an unused rule of the bridge');
});

test('a state without a start time is not said "od ."; free-text details never reach the alert; a failed poll says the data is old', () => {
  const alerts = attentionAlerts({ detail: detail(), summary: summary({ state: 'reconnecting', stateSinceMs: 0, stateDetail: 'dial tcp 10.0.0.9: i/o timeout' }), figures: new Map(), statusComplete: true, nowMs: 2_000_000 });
  assert.equal(alerts[0].text, 'Nie może połączyć się z serwerem.');
  assert.doesNotMatch(alerts[0].text, /10\.0\.0\.9/);
  const stale = attentionAlerts({ detail: detail(), summary: summary(), figures: new Map(), statusComplete: true, nowMs: 2_000_000, staleSinceMs: 1_000_000 });
  assert.equal(stale[0].title, 'Nie udało się odświeżyć');
});

test('a vrow carries an action cell only when it has an action', () => {
  const { body } = page({ section: 'connection', canWrite: false });
  assert.equal(body.querySelector('.tb-vr-action:empty'), null);
});

test('the server\'s own words follow "Sprawdź zaznaczone pola" so the field can be found', () => {
  assert.match(M.bridgeErrorText('bus.bridge_invalid: limits.max_bytes: must be positive (max_bytes_zero)'), /Serwer pisze: limits\.max_bytes: must be positive/);
  assert.equal(M.bridgeErrorText('bus.bridge_invalid: x (in_qos2_unsupported)').includes('Serwer pisze'), false);
});

test('a lone chart bucket is a dot with a caption; the delete window counts (topic, right) pairs', () => {
  const body = document.createElement('div');
  document.body.appendChild(body);
  drawBridgeDetail(body, { view: () => ({ detail: detail(), summary: summary(), nodes: [], figures: new Map(), history: [{ tsMs: 1_999_000, outMsgs: 4, inMsgs: 1 }], journal: null, policies: new Map(), section: 'state', canWrite: true, rate: 1, nodeName: (i) => i, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 }), go: () => {} });
  assert.equal(body.querySelector('[data-role="chart-lone"]').hidden, false);
  assert.match(norm(body.querySelector('[data-role="chart-lone"]').textContent), /Jedna próbka: 5 wiadomości/);
  const both = detail();
  both.config.routes = [...both.config.routes, { routeId: 'r2', direction: 'in', topic: 'wyniki', enabled: true, externalJson: '{}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '' }];
  const win = W.openDeleteWindow({ api: { remove: async () => ({}) }, detail: both, describeError: String, onDone: () => {} });
  assert.match(norm(win.textContent || document.body.textContent), /Usuniemy 2 uprawnienia/);
});

test('journal counts print as numbers, never as yes/no, and key rows carry the name only', () => {
  assert.equal(M.journalFacts([{ key: 'count', value: '1' }, { key: 'from', value: 'running' }, { key: 'to', value: 'waiting_for_replication' }]), 'liczba 1, z Działa, na Czeka na kopie topiku');
  assert.equal(M.journalFacts([{ key: 'attempted', value: '1' }, { key: 'rights_removed', value: '0' }, { key: 'policies_removed', value: '1' }]), 'próba: 1, usunięte uprawnienia: 0, usunięte reguły: 1');
  assert.equal(M.journalFacts([{ key: 'ok', value: 'yes' }]), 'wynik tak');
  assert.equal(M.journalFacts([{ key: 'name', value: 'mqtt-szpital' }]), 'nazwa mqtt-szpital');
});

test('delivery_retry is a journal code of its own and the token sets of the journal are worded', () => {
  assert.equal(M.journalTitle({ code: 'delivery_retry' }), 'Ponawiano wysyłkę');
  assert.equal(M.journalTitle({ code: 'delivery_failed' }), 'Odłożono niedostarczone wiadomości');
  const row = M.journalFacts([{ key: 'topic', value: 'wyniki' }, { key: 'count', value: '3' }, { key: 'last', value: 'send' }]);
  assert.equal(row, 'topik wyniki, liczba 3, ostatnia: Nie udało się wysłać wiadomości');
  assert.equal(M.journalFacts([{ key: 'last', value: 'none' }]), 'ostatnia: brak');
  assert.equal(M.journalFacts([{ key: 'secret', value: 'sasl_password' }]), 'sekret hasło SASL');
  assert.equal(M.journalFacts([{ key: 'last', value: 'brand_new_code' }]), 'ostatnia: brand_new_code', 'an unknown token is shown as it is');
  for (const code of ['ok', 'config_invalid', 'address_not_allowed', 'address_unresolved', 'connect_failed', 'auth_refused', 'tls_certificate', 'tls_handshake', 'tls_invalid', 'driver_unavailable', 'io', 'skipped']) {
    assert.notEqual(M.journalFacts([{ key: 'code', value: code }]), `kod ${code}`, code);
  }
  for (const last of ['connect', 'network', 'io', 'closed', 'ack', 'auth_refused', 'client_id_refused', 'protocol_version', 'server_unavailable', 'tls_certificate', 'tls_handshake', 'tls_invalid', 'timeout', 'protocol', 'topic_not_authorized', 'subscribe_refused', 'subscribe_downgraded', 'message_too_large', 'config_invalid', 'route_invalid', 'address_not_allowed', 'driver_unavailable',
    'topic_missing', 'topic', 'offset_gap', 'access_denied', 'environment', 'open_consumer', 'fetch', 'send', 'delivery', 'delivery_failure', 'payload_too_large', 'mapping', 'publish', 'bridge_rejected', 'bridge_delivery_failed']) {
    assert.notEqual(M.journalFacts([{ key: 'last', value: last }]), `ostatnia: ${last}`, last);
  }
});

test('an unprocessed message shows where its route points outside, and the short route id when the header is missing', () => {
  const enc = (t) => new TextEncoder().encode(t);
  const headers = (o) => Object.entries(o).map(([key, v]) => ({ key, value: enc(String(v)) }));
  const base = { 'dlq.reason': 'bridge_rejected', 'dlq.bridge': 'mqtt-szpital', 'dlq.bridge_route': '0123456789abcdef', 'dlq.bridge_direction': 'in' };
  const withExternal = unprocessedRecord('wyniki', { partition: 0, offset: 1, timestampMs: 1000, headers: headers({ ...base, 'dlq.bridge_external': 'odczyty/#, alarmy/+', 'dlq.bridge_route_name': 'ignored' }) });
  assert.equal(bridgeOriginText(withExternal.bridge), 'z mostka mqtt-szpital (odczyty/#, alarmy/+, z zewnątrz)');
  const without = unprocessedRecord('wyniki', { partition: 0, offset: 2, timestampMs: 1000, headers: headers(base) });
  assert.equal(bridgeOriginText(without.bridge), 'z mostka mqtt-szpital (trasa 01234567, z zewnątrz)');
});

test('a state row counts changes within a minute; other rows keep the plain count', () => {
  assert.equal(M.journalFacts([{ key: 'count', value: '3' }, { key: 'to', value: 'running' }], 'state'), 'zmian w ciągu minuty: 3, na Działa');
  assert.equal(M.journalFacts([{ key: 'count', value: '3' }], 'delivery_retry'), 'liczba 3');
});

test('while a start is pending, a state that still says paused or key off reads "Uruchamia się…" for a short window only', () => {
  const t0 = 1_000_000;
  assert.equal(M.stateWhileStarting('bridge_disabled', t0, t0 + 5_000), 'starting');
  assert.equal(M.stateWhileStarting('key_disabled', t0, t0 + 5_000), 'starting');
  assert.equal(M.stateWhileStarting('running', t0, t0 + 5_000), 'running');
  assert.equal(M.stateWhileStarting('bridge_disabled', t0, t0 + M.STARTING_WINDOW_MS), 'bridge_disabled', 'the window closes');
  assert.equal(M.stateWhileStarting('bridge_disabled', undefined, t0), 'bridge_disabled');
  assert.equal(M.stateLabel('starting'), 'Uruchamia się…');
  const row = { bridgeId: 'b1', state: 'bridge_disabled' };
  assert.equal(M.rowWhileStarting(row, t0, t0 + 1000).state, 'starting');
  assert.equal(M.rowWhileStarting({ ...row, state: 'running' }, t0, t0 + 1000).state, 'running');
  const status = { status: [{ nodeId: 'n1', state: 'bridge_disabled', stale: false, routes: [{ routeId: 'r1', state: 'bridge_disabled' }] }, { nodeId: 'n2', state: 'bridge_disabled', stale: true, routes: [] }] };
  const shown = M.statusWhileStarting(status, t0, t0 + 1000);
  assert.equal(shown.status[0].state, 'starting');
  assert.equal(shown.status[0].routes[0].state, 'starting');
  assert.equal(shown.status[1].state, 'bridge_disabled', 'a node that did not report keeps its state');
  assert.equal(M.statusWhileStarting(status, t0, t0 + M.STARTING_WINDOW_MS), status);
});

test('the consumer of a bridge that is paused or has its key off says so instead of "działa"', () => {
  assert.equal(M.bridgeConsumerStop({ bridge: { state: 'bridge_disabled' } }), 'bridge_paused');
  assert.equal(M.bridgeConsumerStop({ bridge: { state: 'running', enabled: false } }), 'bridge_paused');
  assert.equal(M.bridgeConsumerStop({ bridge: { state: 'key_disabled' } }), 'key_disabled');
  assert.equal(M.bridgeConsumerStop({ bridge: { state: 'running', enabled: true } }), null);
  assert.equal(M.bridgeConsumerStop({ bridge: { state: 'starting', enabled: true } }), null);
  assert.equal(M.bridgeConsumerStop(null), null);
  assert.equal(M.TB('integ.consumers.stop_bridge_paused'), 'mostek wstrzymany');
  assert.equal(M.TB('integ.consumers.stop_key_disabled'), 'klucz mostka wyłączony');
});

test('data_gap is a journal code of its own and counts the messages lost to retention', () => {
  assert.equal(M.journalTitle({ code: 'data_gap' }), 'Utracono wiadomości (retencja topiku)');
  assert.equal(M.journalFacts([{ key: 'topic', value: 'wyniki' }, { key: 'count', value: '12' }], 'data_gap'), 'topik wyniki, utraconych: 12');
});

test('a topic page names a bridge consumer by bridge and route, not by its raw br- group name', async () => {
  const { topicConsumers } = await import('./topic-state.js');
  const { topicConsumers: receivers } = await import('./unprocessed.js');
  const ROUTE = '47edc8df-f9c5-4441-ad13-dc48af93a190';
  const bridges = [{ bridgeId: 'b1', name: 'mqtt-lab5', keyUid: 'K1', routesKnown: true, routes: [{ routeId: ROUTE, direction: 'out', topic: 'odczyty-urzadzen', externalJson: '{"topic":"lab/f5"}', external: { topic: 'lab/f5' } }] }];
  const raw = [
    { group: `k:K1.br-${ROUTE}`, topic: 'odczyty-urzadzen', keyName: 'Mostek: mqtt-lab5', lagTotal: 2 },
    { group: 'k:K1.br-0badc0de-0000-4000-8000-000000000000', topic: 'odczyty-urzadzen', keyName: 'Mostek: mqtt-lab5', lagTotal: 0 },
    { group: 'magazyn', topic: 'odczyty-urzadzen', lagTotal: 1 },
  ];
  const groups = M.groupsWithBridgeLabels(raw, bridges);
  const rows = topicConsumers(groups);
  assert.equal(rows.find((r) => r.group === raw[0].group).label, 'Mostek mqtt-lab5 · trasa odczyty-urzadzen → lab/f5');
  assert.match(rows.find((r) => r.group === raw[1].group).label, /^Odbiorca usuniętej trasy 0badc0de$/);
  assert.equal(rows.find((r) => r.group === 'magazyn').label, 'magazyn');
  assert.ok(rows.every((r) => !/br-/.test(r.label)), 'no raw group name');
  assert.equal(M.groupsWithBridgeLabels(raw, bridges, { dropOrphans: true }).length, 2);
  assert.deepEqual(receivers({ groups }, 'odczyty-urzadzen'), ['Mostek mqtt-lab5 · trasa odczyty-urzadzen → lab/f5', 'Odbiorca usuniętej trasy 0badc0de', 'magazyn'].sort());
});
