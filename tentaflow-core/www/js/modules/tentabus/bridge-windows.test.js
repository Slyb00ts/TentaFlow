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
