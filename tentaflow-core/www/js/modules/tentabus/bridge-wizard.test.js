// =============================================================================
// File: modules/tentabus/bridge-wizard.test.js
// Description: "Nowy mostek": the steps hold the next button until the step is
// complete, the loop and the plain-text confirmation stop the way on, and
// the create sends the config and then the secrets on their own.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const { openBridgeWizard } = await import('./bridge-wizard.js');
window.__bridgeForms = await import('./bridge-forms.js');
window.__bridgeModel = await import('./bridge-model.js');

const norm = (s) => String(s).replace(/[  ]/g, ' ').replace(/\s+/g, ' ').trim();
const typeInto = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); el.dispatchEvent(new window.Event('change', { bubbles: true })); };
const next = (win) => win.querySelector('[data-act="next"]');
const click = (win, act) => win.querySelector(`[data-act="${act}"]`).click();

function open(over = {}) {
  const calls = [];
  const api = {
    create: async (config, confirm) => { calls.push(['create', config, confirm]); return { bridgeId: 'b9', config: { name: config.name } }; },
    secretSet: async (id, name, value) => { calls.push(['secret', id, name, value]); return []; },
    setEnabled: async (id, on) => { calls.push(['enable', id, on]); return { bridgeId: id, config: { name: 'x' } }; },
    test: async () => ({ ok: true, steps: [] }),
  };
  const win = openBridgeWizard({ instanceLabel: 'Produkcja', api, kinds: ['mqtt'], topics: ['wyniki'], existingNames: ['zajety'], blockers: [], describeError: (e) => String(e.message), onCreated: () => calls.push(['created']), onOpen: () => calls.push(['open']), ...over });
  return { win, calls };
}

const tick = () => new Promise((r) => setTimeout(r, 0));

test('step 1 needs a valid, free name; Kafka and RabbitMQ are shown but cannot be picked', () => {
  const { win } = open();
  assert.equal(next(win).hasAttribute('disabled'), true);
  const cards = [...win.querySelectorAll('tf-choice-card')];
  assert.deepEqual(cards.map((c) => [c.getAttribute('value'), c.hasAttribute('disabled')]), [['mqtt', false], ['kafka', true], ['amqp', true]]);
  typeInto(win.querySelector('[data-role="name"]'), 'zajety');
  assert.equal(next(win).hasAttribute('disabled'), true, 'a name that is taken');
  typeInto(win.querySelector('[data-role="name"]'), 'Zly Znak');
  assert.equal(next(win).hasAttribute('disabled'), true);
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  assert.equal(next(win).hasAttribute('disabled'), false);
});

test('an older node holds the wizard on its first step', () => {
  const { win } = open({ blockers: [{ nodeId: 'n', nodeLabel: 'Serwer B', reason: 'lacks_bridge_support' }] });
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  assert.equal(next(win).hasAttribute('disabled'), true);
  assert.match(norm(win.textContent), /Serwer B ma starszą wersję/);
});

test('the whole way: connection, a route, the summary, then create sends the config and the password apart', async () => {
  const { win, calls } = open();
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  click(win, 'next');
  assert.match(norm(win.textContent), /Adres serwera/);
  assert.equal(next(win).hasAttribute('disabled'), true, 'no address yet');
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.szpital.local');
  typeInto(win.querySelector('[data-field="username"]'), 'most');
  typeInto(win.querySelector('[data-field="password"]'), 'tajne');
  assert.equal(next(win).hasAttribute('disabled'), false);
  click(win, 'next');
  assert.equal(next(win).hasAttribute('disabled'), true, 'no route yet');
  const form = win.querySelector('[data-role="route-form"]');
  form.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'wyniki' } }));
  typeInto(form.querySelector('[data-field="place"]'), 'szpital/wyniki');
  click(win, 'route-add');
  assert.equal(next(win).hasAttribute('disabled'), false);
  click(win, 'next');
  assert.match(norm(win.textContent), /Co zobaczy mostek/);
  click(win, 'next');
  assert.match(norm(win.textContent), /Sprawdź i utwórz/);
  click(win, 'next');
  await tick();
  await tick();
  const [, config, confirm] = calls[0];
  assert.equal(config.name, 'mqtt-nowy');
  assert.deepEqual(config.endpoint, { hosts: ['mqtt.szpital.local'], port: 8883, version: 'auto' });
  assert.equal(JSON.stringify(config).includes('tajne'), false, 'the password is not part of the config');
  assert.equal(confirm, false);
  assert.equal(config.routes[0].onReject, undefined, 'an outbound route has no reject rule');
  assert.deepEqual(calls[1], ['secret', 'b9', 'password', 'tajne']);
  assert.match(norm(win.textContent), /Mostek mqtt-nowy jest gotowy/);
  assert.match(norm(win.textContent), /wstrzymany/);
  click(win, 'enable');
  await tick();
  assert.deepEqual(calls.filter((c) => c[0] === 'enable'), [['enable', 'b9', true]]);
});

test('a connection without encryption needs the confirmation before it goes on', () => {
  const { win } = open();
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  click(win, 'next');
  typeInto(win.querySelector('[data-field="host"]'), '10.0.0.5');
  typeInto(win.querySelector('[data-field="username"]'), 'most');
  typeInto(win.querySelector('[data-field="password"]'), 'x');
  win.querySelector('[data-role="security"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'off' } }));
  assert.equal(win.querySelector('[data-role="plain-warning"]').hidden, false);
  assert.equal(next(win).hasAttribute('disabled'), true);
  win.querySelector('[data-role="plain-ok"]').dispatchEvent(new window.CustomEvent('change', { detail: { checked: true } }));
  assert.equal(next(win).hasAttribute('disabled'), false);
});

test('a route that would loop with another one stops the wizard on the routes step', () => {
  const { win } = open();
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  click(win, 'next');
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.local');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  const form = win.querySelector('[data-role="route-form"]');
  form.querySelector('[data-role="topic"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'wyniki' } }));
  form.querySelector('[data-role="direction"]').dispatchEvent(new window.CustomEvent('change', { detail: { value: 'both' } }));
  typeInto(form.querySelector('[data-field="place"]'), 'a/b');
  typeInto(form.querySelector('[data-field="filters"]'), 'a/#');
  assert.equal(form.querySelector('[data-role="loop-alert"]').hidden, false);
  assert.equal(win.querySelector('[data-act="route-add"]').hasAttribute('disabled'), true);
});

test('the advanced connection fields show the defaults the server uses when they stay empty', () => {
  const { connectionFieldsHtml } = window.__bridgeForms;
  const { newConnectionDraft } = window.__bridgeModel;
  const host = window.document.createElement('div');
  host.innerHTML = connectionFieldsHtml(newConnectionDraft('mqtt'));
  const placeholder = (field) => host.querySelector(`[data-field="${field}"]`).getAttribute('placeholder');
  assert.deepEqual(
    ['keepaliveS', 'sessionExpiryS', 'connectTimeoutMs', 'requestTimeoutMs', 'maxInflight', 'maxInflightBytes', 'maxInflightMsgs', 'maxMsgBytes'].map(placeholder),
    ['30', '3600', '10000', '30000', '1000', '8388608', '1000', '8388608'],
  );
  assert.equal(host.querySelector('[data-field="maxInflight"]').getAttribute('value'), '');
});
