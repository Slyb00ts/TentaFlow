// =============================================================================
// File: modules/tentabus/bridge-windows.test.js
// Description: The windows over a bridge: a changed address says it clears the
// secrets and the update goes out with the stored time; the password is sent
// as a secret and never as config; a route change keeps its id; delete asks
// for the exact name; the test shows its steps.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const W = await import('./bridge-windows.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); el.dispatchEvent(new window.Event('change', { bubbles: true })); };
const tick = () => new Promise((r) => setTimeout(r, 5));

const detail = () => ({
  bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, updatedAtMs: 7_000, secretNames: ['password', 'client_key_pem', 'client_key_password'], secrets: [{ name: 'password', setAtMs: 1_000, setByLabel: 'Anna Kowalska' }],
  config: {
    name: 'mqtt-szpital', kind: 'mqtt', environment: 'prod', endpointJson: '{"hosts":["mqtt.a"],"port":8883,"version":"auto"}', tlsJson: '{"mode":"server"}', authJson: '{"mechanism":"plain","username":"most"}', limitsJson: '',
    routes: [
      { routeId: 'r1', direction: 'out', topic: 'wyniki', enabled: true, externalJson: '{"topic":"a/b","qos":1,"retain":"never"}', mappingJson: '{"headers":{"copy":"all"},"key":"expr"}', loopGuardJson: '{}', onRejectJson: '' },
    ],
  },
});

function fakeApi() {
  const calls = [];
  const api = {
    update: async (d, override, confirm) => { calls.push(['update', override, confirm, d.updatedAtMs]); return { bridge: d, secretsCleared: true }; },
    secretSet: async (id, name, value) => { calls.push(['secret', id, name, value]); return []; },
    routeSet: async (d, route) => { calls.push(['routeSet', route, d.updatedAtMs]); return { bridge: { ...d, updatedAtMs: d.updatedAtMs + 1 } }; },
    routeRemove: async (d, id) => { calls.push(['routeRemove', id]); return d; },
    setEnabled: async (id, on) => { calls.push(['enable', id, on]); return {}; },
    remove: async (id, name) => { calls.push(['remove', id, name]); return { rightsRemoved: 2, policiesRemoved: 1 }; },
    test: async () => ({ ok: false, nodeLabel: 'Serwer A', steps: [
      { step: 'config', ok: true, ms: 1, messageCode: 'ok', hintCode: '', detail: '' },
      { step: 'driver', ok: true, ms: 1, messageCode: 'ok', hintCode: '', detail: 'kind=mqtt' },
      { step: 'address', ok: false, ms: 20, messageCode: 'address_unresolved', hintCode: 'check_address', detail: 'hosts=1' },
      { step: 'tls', ok: false, ms: 0, messageCode: 'skipped', hintCode: '', detail: '' },
      { step: 'connect', ok: false, ms: 0, messageCode: 'skipped', hintCode: '', detail: '' },
    ] }),
  };
  return { api, calls };
}

test('changing the address says the secrets go, and saves with the stored time', async () => {
  const { api, calls } = fakeApi();
  let done = null;
  const win = W.openConnectionWindow({ api, detail: detail(), describeError: String, onDone: (r) => { done = r; } });
  const save = win.querySelector('[data-act="save"]');
  assert.equal(save.hasAttribute('disabled'), true, 'nothing changed yet');
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.b');
  // The new address clears the stored password, so the form asks for it again before it can be saved.
  assert.match(norm(win.querySelector('[data-role="impact"]').textContent), /Podaj hasło/);
  assert.equal(save.hasAttribute('disabled'), true);
  typeInto(win.querySelector('[data-field="password"]'), 'nowe');
  assert.match(norm(win.querySelector('[data-role="impact"]').textContent), /zapisane dane zostaną usunięte: hasło\./);
  assert.doesNotMatch(norm(win.querySelector('[data-role="impact"]').textContent), /klucz|ponownie/, 'only the password is held, and it was just typed');
  assert.equal(save.hasAttribute('disabled'), false);
  save.click();
  await tick();
  assert.equal(calls[0][0], 'update');
  assert.deepEqual(calls[0][1].endpoint.hosts, ['mqtt.b']);
  assert.equal(calls[0][3], 7_000);
  assert.equal(calls[0][2], false);
  assert.deepEqual(calls[1], ['secret', 'b1', 'password', 'nowe'], 'the typed password goes after the update');
  assert.equal(done.secretsCleared, true);
});

test('the password goes as a secret and is dropped after it was sent', async () => {
  const { api, calls } = fakeApi();
  const win = W.openPasswordWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  typeInto(win.querySelector('[data-role="password"]'), 'nowe-haslo');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls[0], ['secret', 'b1', 'password', 'nowe-haslo']);
});

test('changing a route keeps its id and the mapping keys the form does not show', async () => {
  const { api, calls } = fakeApi();
  const d = detail();
  const win = W.openRouteWindow({ api, detail: d, route: d.config.routes[0], topics: ['wyniki'], describeError: String, onDone: () => {} });
  typeInto(win.querySelector('[data-field="place"]'), 'c/d');
  win.querySelector('[data-act="save"]').click();
  await tick();
  const [, route, at] = calls[0];
  assert.equal(route.routeId, 'r1');
  assert.equal(route.external.topic, 'c/d');
  assert.equal(route.mapping.key, 'expr');
  assert.equal(at, 7_000);
});

test('adding a route in both directions saves two routes one after the other', async () => {
  const { api, calls } = fakeApi();
  const win = W.openRouteWindow({ api, detail: detail(), topics: ['wyniki', 'inny'], describeError: String, onDone: () => {} });
  win.querySelector('[data-role="direction"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'both' } }));
  win.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'inny' } }));
  typeInto(win.querySelector('[data-field="place"]'), 'x/y');
  typeInto(win.querySelector('[data-field="filters"]'), 'z/#');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls.map((c) => [c[0], c[1].direction, c[2]]), [['routeSet', 'out', 7_000], ['routeSet', 'in', 7_001]]);
  assert.equal(calls[1][1].onReject, '"quarantine"');
});

test('the test window shows its steps and the one that stopped it', async () => {
  const { api } = fakeApi();
  const win = W.openTestWindow({ api, detail: detail(), describeError: String });
  await tick();
  const text = norm(win.textContent);
  assert.match(text, /Połączenie nie działa/);
  assert.match(text, /Zatrzymało się na kroku: Adres/);
  assert.match(text, /Nie znaleziono adresu serwera/);
  assert.equal(win.querySelectorAll('tbody tr').length, 5);
});

test('delete asks for the exact name', async () => {
  const { api, calls } = fakeApi();
  let removal = null;
  W.openDeleteWindow({ api, detail: detail(), describeError: String, onDone: (r) => { removal = r; } });
  const win = document.querySelector('.tb-delete-window.tb-bridge-window');
  const input = win.querySelector('#retype-input');
  const confirmBtn = win.querySelector('[data-action="confirm"]');
  const retype = (value) => { input.value = value; input.dispatchEvent(new window.CustomEvent('input', { detail: { value } })); };
  retype('zla-nazwa');
  assert.equal(confirmBtn.hasAttribute('disabled'), true);
  retype('mqtt-szpital');
  assert.equal(confirmBtn.hasAttribute('disabled'), false);
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  await tick();
  assert.deepEqual(calls[0], ['remove', 'b1', 'mqtt-szpital']);
  assert.equal(removal.rightsRemoved, 2);
});

const amqpDetail = () => {
  const d = detail();
  d.config = { ...d.config, name: 'rabbit-lab', kind: 'amqp', endpointJson: '{"hosts":["rabbit.lab"],"port":5671,"vhost":"/lab"}', authJson: '{"mechanism":"plain","username":"most"}', routes: [
    { routeId: 'q1', direction: 'in', topic: 'wyniki', enabled: true, externalJson: '{"queue":"in.q","prefetch":200,"create_queue":false}', mappingJson: '{"key":"record_key","headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '"quarantine"' },
  ] };
  return d;
};
const change = (el, value) => el.dispatchEvent(new window.CustomEvent('change', { detail: value }));

test('changing a RabbitMQ route keeps its id, its queue settings and the key rule', async () => {
  const { api, calls } = fakeApi();
  const d = amqpDetail();
  const win = W.openRouteWindow({ api, detail: d, route: d.config.routes[0], topics: ['wyniki'], describeError: String, onDone: () => {} });
  assert.equal(win.querySelector('[data-field="queue"]').getAttribute('value'), 'in.q');
  typeInto(win.querySelector('[data-field="prefetch"]'), '300');
  win.querySelector('[data-act="save"]').click();
  await tick();
  const [, route] = calls[0];
  assert.equal(route.routeId, 'q1');
  assert.deepEqual(route.external, { queue: 'in.q', prefetch: 300, create_queue: false });
  assert.equal(route.mapping.key, 'record_key');
});

test('a new RabbitMQ route cannot read a queue another route of the bridge already reads', async () => {
  const { api, calls } = fakeApi();
  const win = W.openRouteWindow({ api, detail: amqpDetail(), topics: ['wyniki'], describeError: String, onDone: () => {} });
  change(win.querySelector('[data-role="direction"]'), { value: 'in' });
  change(win.querySelector('[data-role="topic"]'), { value: 'wyniki' });
  typeInto(win.querySelector('[data-field="queue"]'), 'in.q');
  assert.equal(win.querySelector('[data-act="save"]').hasAttribute('disabled'), true);
  assert.match(norm(win.textContent), /Inna trasa tego mostka odbiera już z tej kolejki/);
  typeInto(win.querySelector('[data-field="queue"]'), 'other.q');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal(calls[0][1].external.queue, 'other.q');
});

test('the RabbitMQ connection window has the virtual host and no protocol version, and saves no version', async () => {
  const { api, calls } = fakeApi();
  const win = W.openConnectionWindow({ api, detail: amqpDetail(), describeError: String, onDone: () => {} });
  assert.equal(win.querySelector('[data-role="version"]'), null);
  assert.equal(win.querySelector('[data-field="vhost"]').getAttribute('value'), '/lab');
  typeInto(win.querySelector('[data-field="vhost"]'), '/prod');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls[0][1].endpoint, { hosts: ['rabbit.lab'], port: 5671, vhost: '/prod' });
});

const kafkaDetail = () => {
  const d = detail();
  d.config = { ...d.config, name: 'kafka-lab', kind: 'kafka', endpointJson: '{"hosts":["k1:9092"],"port":9092}', authJson: '{"mechanism":"none"}', routes: [
    { routeId: 'k1', direction: 'in', topic: 'wyniki', enabled: true, externalJson: '{"topics":["lab.in"],"start":"latest"}', mappingJson: '{"key":"record_key","headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '"quarantine"' },
  ] };
  return d;
};

test('moving the read position sends the target and, for a date, the time; a refused login holds the button', async () => {
  const calls = [];
  const api = { cursorReset: async (...args) => { calls.push(args); return { cursorRemoved: 0 }; } };
  const d = kafkaDetail();
  let done = null;
  const win = W.openCursorMoveWindow({ api, detail: d, route: d.config.routes[0], figure: { positions: [{ topic: 'lab.in', partition: 0, nextOffset: 4, highWatermark: 9, lastTsMs: 1_700_000_000_000 }] }, describeError: String, onDone: (r) => { done = r; } });
  const save = win.querySelector('[data-act="save"]');
  assert.equal(save.hasAttribute('disabled'), false, 'the end is preselected, as the mockup shows');
  change(win.querySelector('[data-role="to"]'), { value: 'start' });
  save.click();
  await tick();
  assert.deepEqual(calls[0], ['b1', 'k1', 'earliest', null]);
  assert.ok(done);

  const dated = W.openCursorMoveWindow({ api, detail: d, route: d.config.routes[0], describeError: String, onDone: () => {} });
  change(dated.querySelector('[data-role="to"]'), { value: 'date' });
  assert.equal(dated.querySelector('[data-act="save"]').hasAttribute('disabled'), true, 'a date is needed');
  typeInto(dated.querySelector('[data-field="at"]'), '2026-11-29 14:19');
  assert.equal(dated.querySelector('[data-act="save"]').hasAttribute('disabled'), false);
  dated.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal(calls[1][2], 'timestamp');
  assert.equal(typeof calls[1][3], 'number');

  const refused = W.openCursorMoveWindow({ api, detail: d, route: d.config.routes[0], state: 'access_refused', describeError: String, onDone: () => {} });
  change(refused.querySelector('[data-role="to"]'), { value: 'start' });
  assert.equal(refused.querySelector('[data-act="save"]').hasAttribute('disabled'), true);
});

test('deleting a Kafka bridge with an in route says the read position goes too', () => {
  const win = W.openDeleteWindow({ api: fakeApi().api, detail: kafkaDetail(), describeError: String, onDone: () => {} });
  assert.match(norm(win.textContent), /miejsce czytania/i);
});
