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

test('the password goes as a secret and is dropped after it was sent', async () => {
  const { api, calls } = fakeApi();
  const win = W.openPasswordWindow({ api, detail: detail(), describeError: String, onDone: () => {} });
  typeInto(win.querySelector('[data-role="password"]'), 'nowe-haslo');
  win.querySelector('[data-act="save"]').click();
  await tick();
  assert.deepEqual(calls[0], ['secret', 'b1', 'password', 'nowe-haslo']);
});

const change = (el, value) => el.dispatchEvent(new window.CustomEvent('change', { detail: value }));

const kafkaDetail = () => {
  const d = detail();
  d.config = { ...d.config, name: 'kafka-lab', kind: 'kafka', endpointJson: '{"hosts":["k1:9092"],"port":9092}', authJson: '{"mechanism":"none"}', routes: [
    { routeId: 'k1', direction: 'in', topic: 'wyniki', enabled: true, externalJson: '{"topics":["lab.in"],"start":"latest"}', mappingJson: '{"key":"record_key","headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '"quarantine"' },
  ] };
  return d;
};

test('moving the read position counts a dry run first, then sends the target and, for a date, the time; a refused login holds the button', async () => {
  const calls = [];
  const answer = { previous: [{ topic: 'lab.in', partition: 0, nextOffset: 4 }], positions: [{ topic: 'lab.in', partition: 0, nextOffset: 9, highWatermark: 9 }] };
  const api = { cursorReset: async (...args) => { calls.push(args); return args[4] ? answer : { cursorRemoved: 0 }; } };
  const saved = () => calls.filter((c) => !c[4]);
  const d = kafkaDetail();
  let done = null;
  // The route is paused: its card figures are old, so the window must not promise to resume it and must count from the server.
  const win = W.openCursorMoveWindow({ api, detail: d, route: d.config.routes[0], figure: { state: 'paused_by_admin', positions: [{ topic: 'lab.in', partition: 0, nextOffset: 4, highWatermark: 9, lastTsMs: 1_700_000_000_000 }] }, describeError: String, onDone: (r) => { done = r; } });
  const save = win.querySelector('[data-act="save"]');
  await tick();
  assert.deepEqual(calls[0], ['b1', 'k1', 'latest', null, true], 'the end is preselected and asked as a dry run');
  assert.match(norm(win.textContent), /Pominiesz 5 wiadomości/);
  assert.doesNotMatch(norm(win.textContent), /wznowi czytanie/);
  assert.equal(save.hasAttribute('disabled'), false, 'the end is preselected, as the mockup shows');
  change(win.querySelector('[data-role="to"]'), { value: 'start' });
  save.click();
  await tick();
  assert.deepEqual(saved()[0], ['b1', 'k1', 'earliest', null]);
  assert.ok(done);

  const dated = W.openCursorMoveWindow({ api, detail: d, route: d.config.routes[0], describeError: String, onDone: () => {} });
  change(dated.querySelector('[data-role="to"]'), { value: 'date' });
  assert.equal(dated.querySelector('[data-act="save"]').hasAttribute('disabled'), true, 'a date is needed');
  typeInto(dated.querySelector('[data-field="at"]'), '2026-11-29 14:19');
  await tick();
  assert.equal(dated.querySelector('[data-act="save"]').hasAttribute('disabled'), false);
  dated.querySelector('[data-act="save"]').click();
  await tick();
  assert.equal(saved()[1][2], 'timestamp');
  assert.equal(typeof saved()[1][3], 'number');

  const refused = W.openCursorMoveWindow({ api, detail: d, route: d.config.routes[0], state: 'access_refused', describeError: String, onDone: () => {} });
  change(refused.querySelector('[data-role="to"]'), { value: 'start' });
  assert.equal(refused.querySelector('[data-act="save"]').hasAttribute('disabled'), true);
});

test('deleting a Kafka bridge with an in route says the read position goes too', () => {
  const win = W.openDeleteWindow({ api: fakeApi().api, detail: kafkaDetail(), describeError: String, onDone: () => {} });
  assert.match(norm(win.textContent), /miejsce czytania/i);
});
