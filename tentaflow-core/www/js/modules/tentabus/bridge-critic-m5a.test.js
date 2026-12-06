// =============================================================================
// File: modules/tentabus/bridge-critic-m5a.test.js
// Description: The M5a GUI critic pass: a topic of another environment is said
// at the choice (wizard and route window) and on the page, a route can be
// switched off and on, the limits keep to the ranges the server clamps to,
// the content type is offered only where it is used, and the connection card
// shows the settings that are set.
// =============================================================================

import { window, WWW_ROOT } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolve as pathResolve } from 'node:path';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const M = await import('./bridge-model.js');
const W = await import('./bridge-windows.js');
const { attentionAlerts, advancedText } = await import('./bridge-detail.js');
const { openBridgeWizard } = await import('./bridge-wizard.js');
const { routeFieldsHtml, wireRouteFields } = await import('./bridge-forms.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const closeWindows = () => document.querySelectorAll('tf-window').forEach((w) => w.remove());
const tick = () => new Promise((r) => setTimeout(r, 5));
const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); el.dispatchEvent(new window.Event('change', { bubbles: true })); };
const pickTopic = (root, topic) => root.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: topic } }));
const ENVIRONMENTS = { 'dev-wyniki': 'dev', wyniki: 'prod' };
const topicEnvironment = (name) => ENVIRONMENTS[name] || '';
const route = (o) => ({ routeId: 'r1', direction: 'out', topic: 'dev-wyniki', enabled: true, externalJson: '{"topic":"a/b","qos":1,"retain":"never"}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '', ...o });
const detail = (o = {}) => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, updatedAtMs: 7_000, secretNames: ['password'], secrets: [{ name: 'password', setAtMs: 1 }],
  config: { name: 'mqtt-szpital', kind: 'mqtt', environment: 'dev', endpointJson: '{"hosts":["mqtt.a"],"port":8883,"version":"auto"}', tlsJson: '{"mode":"server"}', authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '', routes: [route()] },
  ...o,
});

function wizardOnRoutes() {
  const api = { create: async () => ({}), secretSet: async () => [], setEnabled: async () => ({}), test: async () => ({ ok: true, steps: [] }) };
  const win = openBridgeWizard({ instanceLabel: 'Produkcja', api, kinds: ['mqtt'], topics: ['dev-wyniki', 'wyniki'], topicEnvironment, nodeEnvironment: 'dev', existingNames: [], describeError: String });
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  win.querySelector('[data-act="next"]').click();
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.local');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  win.querySelector('[data-act="next"]').click();
  return win;
}

test('the wizard says at the choice that a topic of another environment will not run, and still offers it', () => {
  const win = wizardOnRoutes();
  const form = win.querySelector('[data-role="route-form"]');
  const warning = form.querySelector('[data-role="topic-env"]');
  assert.equal(warning.hidden, true, 'nothing picked, nothing said');
  pickTopic(form, 'wyniki');
  assert.equal(warning.hidden, false);
  const alert = warning.querySelector('tf-alert');
  assert.equal(alert.getAttribute('title'), 'Topik z innego środowiska');
  assert.equal(alert.getAttribute('message'), 'Topik „wyniki” należy do środowiska „Prod”, a mostek na tym nodzie działa w środowisku „Dev”. Ta trasa nie ruszy, a mostek będzie pokazywał stan „Inne środowisko”.');
  // The topic stays a choice: the route can still be added.
  typeInto(form.querySelector('[data-field="place"]'), 'szpital/wyniki');
  assert.equal(win.querySelector('[data-act="route-add"]').hasAttribute('disabled'), false);
  pickTopic(form, 'dev-wyniki');
  assert.equal(warning.hidden, true, 'a topic of the node\'s own environment is not warned about');
  closeWindows();
});

test('without a known environment nothing is claimed', () => {
  assert.equal(M.topicEnvironmentClash('wyniki', topicEnvironment, ''), null);
  assert.equal(M.topicEnvironmentClash('nieznany', topicEnvironment, 'dev'), null);
  assert.equal(M.topicEnvironmentClash('wyniki', null, 'dev'), null);
  assert.deepEqual(M.topicEnvironmentClash('wyniki', topicEnvironment, 'DEV'), { topic: 'prod', bridge: 'dev' });
});

test('the route window compares the topic with the environment of the node, not the one written in the bridge config', () => {
  // The engine fences a topic against the node's own environment (`supervisor`), whatever the stored config says.
  const d = detail({ config: { ...detail().config, environment: 'prod' } });
  const win = W.openRouteWindow({ api: {}, detail: d, topics: ['dev-wyniki', 'wyniki'], topicEnvironment, nodeEnvironment: 'dev', describeError: String, onDone: () => {} });
  pickTopic(win, 'wyniki');
  assert.equal(win.querySelector('[data-role="topic-env"]').hidden, false, 'a prod topic on a dev node');
  pickTopic(win, 'dev-wyniki');
  assert.equal(win.querySelector('[data-role="topic-env"]').hidden, true, 'the config says prod, but the node is dev');
  closeWindows();
  const prodNode = W.openRouteWindow({ api: {}, detail: detail(), topics: ['dev-wyniki', 'wyniki'], topicEnvironment, nodeEnvironment: 'prod', describeError: String, onDone: () => {} });
  pickTopic(prodNode, 'wyniki');
  assert.equal(prodNode.querySelector('[data-role="topic-env"]').hidden, true, 'the config says dev, but the node is prod');
  closeWindows();
});

test('"Zmień trasę" switches a route off and on; a new route has no switch', async () => {
  const calls = [];
  const d = detail();
  const api = { routeSet: async (dd, r) => { calls.push(r); return { bridge: dd }; } };
  const add = W.openRouteWindow({ api, detail: d, topics: ['dev-wyniki'], describeError: String, onDone: () => {} });
  assert.equal(add.querySelector('[data-role="enabled"]'), null);
  closeWindows();
  const win = W.openRouteWindow({ api, detail: d, route: d.config.routes[0], topics: ['dev-wyniki'], describeError: String, onDone: () => {} });
  const box = win.querySelector('[data-role="enabled"]');
  assert.ok(box.hasAttribute('checked'));
  box.dispatchEvent(new window.CustomEvent('change', { detail: { checked: false } }));
  assert.match(norm(win.textContent), /Wyłączona trasa nie przesyła wiadomości/);
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal(calls[0].routeId, 'r1');
  assert.equal(calls[0].enabled, false);
  closeWindows();
});

test('the content type is offered for what leaves, not for an in route the server ignores it on', () => {
  const host = document.createElement('div');
  const draft = M.newRouteDraft('out', 'mqtt');
  host.innerHTML = routeFieldsHtml(draft);
  wireRouteFields(host, draft, { topics: ['dev-wyniki'] });
  assert.equal(host.querySelector('[data-role="contentType"]').hidden, false);
  host.querySelector('[data-role="direction"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'in' } }));
  assert.equal(host.querySelector('[data-role="contentType"]').hidden, true);
  assert.equal(host.querySelector('[data-role="content-fixed"]').hidden, true);
  host.querySelector('[data-role="direction"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'both' } }));
  assert.equal(host.querySelector('[data-role="contentType"]').hidden, false);
});

test('the limits keep to the ranges the server would clamp to', () => {
  const draft = { ...M.newConnectionDraft('mqtt'), host: 'h', username: 'u', secrets: { password: 'p' } };
  for (const [field, bad, good] of [['maxInflightBytes', '1000', '1048576'], ['maxInflightMsgs', '0', '10000'], ['maxMsgBytes', '67108865', '1']]) {
    assert.equal(M.connectionProblems({ ...draft, [field]: bad })[field], 'range', `${field}=${bad}`);
    assert.equal(M.connectionProblems({ ...draft, [field]: good })[field], undefined, `${field}=${good}`);
  }
  assert.deepEqual(M.buildLimits({ ...draft, maxInflightBytes: '2097152' }), { max_inflight_bytes: 2_097_152 });
});

test('a topic of another environment on the page names the route, not a bridge from elsewhere', () => {
  const alerts = attentionAlerts({ detail: detail(), summary: { state: 'environment_mismatch', stateDetailCode: 'topic_environment_mismatch', stateDetail: 'topic=prod node=dev' }, figures: new Map() });
  assert.equal(alerts[0].title, 'Trasa ma topik z innego środowiska');
  assert.match(alerts[0].text, /pozostałe trasy mostka działają dalej/);
  assert.match(alerts[0].text, /Topik jest ze środowiska „Prod”, a ten node działa w środowisku „Dev”/);
  assert.deepEqual(alerts[0].actions.map((a) => a[0]), ['goto-routes']);
  const whole = attentionAlerts({ detail: detail(), summary: { state: 'environment_mismatch', stateDetailCode: 'bridge_environment_mismatch', stateDetail: 'bridge=prod node=dev' }, figures: new Map() });
  assert.equal(whole[0].title, 'Mostek jest z innego środowiska');
});

test('the connection card names the advanced settings that are set, or that the defaults hold', () => {
  const c = M.connectionDraftFromConfig({ kind: 'mqtt', endpointJson: '{"hosts":["h"],"port":1,"keepalive_s":60}', limitsJson: '{"max_msg_bytes":1024}', tlsJson: '{"mode":"server"}', authJson: '{}' });
  assert.equal(advancedText(c), 'Sprawdzanie połączenia (s): 60 · Największa wiadomość (bajty): 1024');
  assert.equal(advancedText(M.newConnectionDraft('amqp')), 'domyślne');
});

test('the new and corrected texts exist in every language, without an em dash', () => {
  const keys = ['route.env_clash_title', 'route.env_clash_text', 'attention.environment_topic_title', 'attention.environment_topic_text', 'route.enabled', 'route.enabled_desc', 'connection.row_advanced', 'connection.advanced_default', 'route.mandatory_desc', 'form.adv.maxMsgBytes_hint', 'form.adv.maxInflightMsgs', 'form.adv.maxInflightMsgs_hint', 'form.adv.maxInflightBytes_hint', 'route.err.routing_key_empty', 'enable.impact_new_out', 'test.hint.check_vhost'];
  for (const lang of ['pl', 'en', 'de', 'es', 'fr']) {
    const all = JSON.parse(readFileSync(pathResolve(WWW_ROOT, 'i18n', `${lang}.json`), 'utf8')).tentabus_bridges;
    for (const key of keys) {
      const text = key.split('.').reduce((o, p) => o?.[p], all);
      assert.equal(typeof text, 'string', `${lang}: ${key}`);
      assert.ok(!text.includes('—'), `${lang}: ${key}`);
    }
    // The GUI cannot set a destination expression, so no text sends the reader to one.
    assert.ok(!/destination|docelowego|Ziel-Ausdruck|destino|destination/i.test(all.route.err.routing_key_empty), lang);
    // An unroutable message is retried before it is set aside.
    assert.ok(all.route.mandatory_desc.length > 0);
  }
  const pl = JSON.parse(readFileSync(pathResolve(WWW_ROOT, 'i18n', 'pl.json'), 'utf8')).tentabus_bridges;
  assert.match(pl.route.mandatory_desc, /^Po wyczerpaniu prób dostarczenia/);
});

test('a virtual host the login cannot open is said, with what to check, never in the server\'s words', () => {
  const [row] = M.testRows([{ step: 'connect', ok: false, ms: 9, messageCode: 'config_invalid', hintCode: 'fix_configuration', detail: 'code=vhost_not_allowed' }]);
  assert.equal(row.text, 'Ustawienia są błędne. Brak dostępu do hosta wirtualnego.');
  assert.equal(row.hint, 'Sprawdź, czy host wirtualny istnieje i czy login ma do niego prawa w RabbitMQ.');
  const [plain] = M.testRows([{ step: 'connect', ok: false, ms: 9, messageCode: 'config_invalid', hintCode: 'fix_configuration', detail: 'code=whatever' }]);
  assert.equal(plain.text, 'Ustawienia są błędne.');
  assert.equal(plain.hint, 'Popraw ustawienia mostka.');
});
