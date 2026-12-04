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
if (typeof globalThis.FileReader === 'undefined' && window.FileReader) globalThis.FileReader = window.FileReader;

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

// ---------------------------------------------------------------------------
// RabbitMQ (AMQP 0-9-1)
// ---------------------------------------------------------------------------

const change = (el, detail) => el.dispatchEvent(new window.CustomEvent('change', { detail }));
const PEM_CERT = '-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n';
const PEM_KEY = '-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----\n';
const pickFile = async (win, role, text, name) => {
  change(win.querySelector(`[data-role="${role}"]`), { files: [new window.File([text], name)] });
  await new Promise((r) => setTimeout(r, 20));
};

function openAmqp(over = {}) {
  const made = open({ kinds: ['mqtt', 'amqp'], ...over });
  typeInto(made.win.querySelector('[data-role="name"]'), 'rabbit-lab');
  change(made.win.querySelector('[data-role="kind"]'), { value: 'amqp' });
  click(made.win, 'next');
  return made;
}

/** Walks the wizard to the end with one out route and one in route; `external` = the EXTERNAL login with a client certificate. */
async function createAmqp({ external = false } = {}) {
  const { win, calls } = openAmqp();
  typeInto(win.querySelector('[data-field="host"]'), 'rabbit.lab.local');
  if (external) {
    change(win.querySelector('[data-role="security"]'), { value: 'mutual' });
    await pickFile(win, 'cert', PEM_CERT, 'client.pem');
    await pickFile(win, 'key', PEM_KEY, 'client.key');
    change(win.querySelector('[data-role="login"]'), { value: 'external' });
  } else {
    typeInto(win.querySelector('[data-field="username"]'), 'tentaflow');
    typeInto(win.querySelector('[data-field="password"]'), 'tajne');
  }
  assert.equal(next(win).hasAttribute('disabled'), false);
  click(win, 'next');
  const form = () => win.querySelector('[data-role="route-form"]');
  change(form().querySelector('[data-role="topic"]'), { value: 'wyniki' });
  typeInto(form().querySelector('[data-field="exchange"]'), 'orders');
  typeInto(form().querySelector('[data-field="routingKey"]'), 'created');
  click(win, 'route-add');
  change(form().querySelector('[data-role="topic"]'), { value: 'wyniki' });
  change(form().querySelector('[data-role="direction"]'), { value: 'in' });
  typeInto(form().querySelector('[data-field="queue"]'), 'in.q');
  change(form().querySelector('[data-role="createQueue"]'), { checked: true });
  typeInto(form().querySelector('[data-field="prefetch"]'), '200');
  click(win, 'route-add');
  click(win, 'next');
  click(win, 'next');
  click(win, 'next');
  await tick();
  await tick();
  return { win, calls, config: calls[0][1] };
}

test('RabbitMQ with TLS and a name and password: the config the server accepts, and no protocol version', async () => {
  const { calls, config } = await createAmqp();
  assert.deepEqual(config.endpoint, { hosts: ['rabbit.lab.local'], port: 5671, vhost: '/' });
  assert.equal('version' in config.endpoint, false);
  assert.deepEqual(config.tls, { mode: 'server' });
  assert.deepEqual(config.auth, { mechanism: 'plain', username: 'tentaflow' });
  assert.equal(config.kind, 'amqp');
  assert.equal(config.limits, null);
  const [out, inn] = config.routes;
  assert.deepEqual([out.direction, out.external, out.onReject], ['out', { exchange: 'orders', routing_key: 'created', mandatory: true }, undefined]);
  assert.deepEqual([inn.direction, inn.external, inn.onReject], ['in', { queue: 'in.q', prefetch: 200, create_queue: true, queue_type: 'quorum' }, '"quarantine"']);
  assert.deepEqual(calls[1], ['secret', 'b9', 'password', 'tajne']);
  assert.equal(JSON.stringify(config).includes('tajne'), false);
});

test('RabbitMQ with the client certificate login: EXTERNAL has no name, the key goes apart', async () => {
  const { calls, config } = await createAmqp({ external: true });
  assert.deepEqual(config.auth, { mechanism: 'external' });
  assert.deepEqual(config.tls, { mode: 'mutual', client_cert_pem: PEM_CERT });
  assert.deepEqual(config.endpoint, { hosts: ['rabbit.lab.local'], port: 5671, vhost: '/' });
  assert.deepEqual(calls.filter((c) => c[0] === 'secret').map((c) => c[2]), ['client_key_pem']);
  assert.equal(JSON.stringify(config).includes('PRIVATE KEY'), false);
});

test('RabbitMQ connection step: a virtual host, no protocol version, no login without a name, the port follows the security', () => {
  const { win } = openAmqp();
  assert.equal(win.querySelector('[data-role="version"]'), null);
  assert.equal(win.querySelector('[data-field="vhost"]').getAttribute('value'), '/');
  assert.match(norm(win.textContent), /Sama nazwa lub adres IP, bez amqp:\/\//);
  assert.deepEqual([...win.querySelector('[data-role="login"]').querySelectorAll('option')].map((o) => o.value), ['plain', 'external']);
  const port = win.querySelector('[data-field="port"]');
  assert.equal(port.getAttribute('value'), '5671');
  change(win.querySelector('[data-role="security"]'), { value: 'off' });
  assert.equal(port.value, '5672');
  change(win.querySelector('[data-role="security"]'), { value: 'server' });
  assert.equal(port.value, '5671');
  typeInto(port, '5700');
  change(win.querySelector('[data-role="security"]'), { value: 'off' });
  assert.equal(port.value, '5700', 'a port somebody typed stays');
});

test('RabbitMQ: a wrong host is told with the AMQP words, an empty virtual host is refused', () => {
  const { win } = openAmqp();
  typeInto(win.querySelector('[data-field="host"]'), 'amqp://h');
  assert.match(win.querySelector('[data-field="host"]').getAttribute('error'), /bez amqp:\/\/, loginu i ścieżki/);
  typeInto(win.querySelector('[data-field="vhost"]'), '');
  assert.match(win.querySelector('[data-field="vhost"]').getAttribute('error'), /Od 1 do 255 bajtów/);
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  assert.equal(next(win).hasAttribute('disabled'), true, 'no virtual host');
  typeInto(win.querySelector('[data-field="vhost"]'), '/lab');
  assert.equal(next(win).hasAttribute('disabled'), false);
});

test('RabbitMQ route form: exchange, key and the unroutable switch for out; queue, creation, type and prefetch for in', () => {
  const { win } = openAmqp();
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  const form = win.querySelector('[data-role="route-form"]');
  for (const gone of ['place', 'filters']) assert.equal(form.querySelector(`[data-field="${gone}"]`), null, gone);
  for (const gone of ['retain', 'retained', 'confirmOut', 'confirmIn']) assert.equal(form.querySelector(`[data-role="${gone}"]`), null, gone);
  assert.equal(form.querySelector('[data-role="mandatory"]').hasAttribute('checked'), true);
  assert.equal(form.querySelector('[data-field="prefetch"]').getAttribute('value'), '500');
  const queueType = form.querySelector('[data-role="queueType"]');
  assert.equal(queueType.hidden, true, 'the type needs a queue the bridge creates');
  change(form.querySelector('[data-role="createQueue"]'), { checked: true });
  assert.equal(queueType.hidden, false);
  change(form.querySelector('[data-role="createQueue"]'), { checked: false });
  assert.equal(queueType.hidden, true);
});

test('RabbitMQ routes: each problem stops "Dodaj trasę" and says why', () => {
  const { win } = openAmqp();
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  const form = () => win.querySelector('[data-role="route-form"]');
  const add = () => win.querySelector('[data-act="route-add"]');
  const lack = () => norm(win.querySelector('[data-role="route-lack"]').textContent);
  change(form().querySelector('[data-role="topic"]'), { value: 'wyniki' });
  assert.equal(add().hasAttribute('disabled'), true, 'the default exchange needs a key');
  assert.match(lack(), /Podaj klucz trasowania/);
  typeInto(form().querySelector('[data-field="routingKey"]'), 'k'.repeat(256));
  assert.match(lack(), /Najwyżej 255 bajtów/);
  typeInto(form().querySelector('[data-field="routingKey"]'), 'created');
  assert.equal(add().hasAttribute('disabled'), false);
  change(form().querySelector('[data-role="direction"]'), { value: 'in' });
  assert.equal(add().hasAttribute('disabled'), true);
  assert.match(lack(), /Podaj kolejkę/);
  typeInto(form().querySelector('[data-field="queue"]'), 'amq.gen');
  change(form().querySelector('[data-role="createQueue"]'), { checked: true });
  assert.match(lack(), /Nazw zaczynających się od amq\./);
  change(form().querySelector('[data-role="createQueue"]'), { checked: false });
  assert.equal(add().hasAttribute('disabled'), false, 'a broker queue may be read, only not created');
  typeInto(form().querySelector('[data-field="prefetch"]'), '2001');
  assert.equal(add().hasAttribute('disabled'), true);
  assert.match(lack(), /liczbę od 1 do 2000/);
  typeInto(form().querySelector('[data-field="prefetch"]'), '2000');
  click(win, 'route-add');
  change(form().querySelector('[data-role="topic"]'), { value: 'wyniki' });
  change(form().querySelector('[data-role="direction"]'), { value: 'in' });
  typeInto(form().querySelector('[data-field="queue"]'), 'amq.gen');
  assert.equal(add().hasAttribute('disabled'), true, 'a queue is read by one route only');
  assert.match(lack(), /Inna trasa tego mostka odbiera już z tej kolejki/);
});

test('RabbitMQ: the default exchange sending to the queue another route reads is a loop', () => {
  const { win } = openAmqp();
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  const form = win.querySelector('[data-role="route-form"]');
  change(form.querySelector('[data-role="topic"]'), { value: 'wyniki' });
  change(form.querySelector('[data-role="direction"]'), { value: 'both' });
  typeInto(form.querySelector('[data-field="routingKey"]'), 'q1');
  typeInto(form.querySelector('[data-field="queue"]'), 'q1');
  assert.equal(form.querySelector('[data-role="loop-alert"]').hidden, false);
  assert.equal(win.querySelector('[data-act="route-add"]').hasAttribute('disabled'), true);
  typeInto(form.querySelector('[data-field="exchange"]'), 'orders');
  assert.equal(form.querySelector('[data-role="loop-alert"]').hidden, true, 'a named exchange is judged by the headers at run time');
  assert.equal(win.querySelector('[data-act="route-add"]').hasAttribute('disabled'), false);
});

test('changing the kind starts the connection and the routes over', () => {
  const { win } = open({ kinds: ['mqtt', 'amqp'] });
  typeInto(win.querySelector('[data-role="name"]'), 'rabbit-lab');
  click(win, 'next');
  typeInto(win.querySelector('[data-field="host"]'), 'mqtt.local');
  typeInto(win.querySelector('[data-field="port"]'), '9999');
  click(win, 'back');
  change(win.querySelector('[data-role="kind"]'), { value: 'amqp' });
  click(win, 'next');
  assert.equal(win.querySelector('[data-field="host"]').getAttribute('value'), '');
  assert.equal(win.querySelector('[data-field="port"]').getAttribute('value'), '5671');
  click(win, 'back');
  change(win.querySelector('[data-role="kind"]'), { value: 'amqp' });
  click(win, 'next');
  typeInto(win.querySelector('[data-field="host"]'), 'rabbit.local');
  click(win, 'back');
  change(win.querySelector('[data-role="kind"]'), { value: 'amqp' });
  click(win, 'next');
  assert.equal(win.querySelector('[data-field="host"]').getAttribute('value'), 'rabbit.local', 'the same kind keeps what was typed');
  click(win, 'back');
  change(win.querySelector('[data-role="kind"]'), { value: 'mqtt' });
  click(win, 'next');
  assert.equal(win.querySelector('[data-field="host"]').getAttribute('value'), '');
  assert.ok(win.querySelector('[data-role="version"]'));
  assert.equal(win.querySelector('[data-field="port"]').getAttribute('value'), '8883');
});

test('the advanced RabbitMQ fields show the defaults the server uses when they stay empty', () => {
  const { connectionFieldsHtml } = window.__bridgeForms;
  const { newConnectionDraft } = window.__bridgeModel;
  const host = window.document.createElement('div');
  host.innerHTML = connectionFieldsHtml(newConnectionDraft('amqp'));
  const placeholder = (field) => host.querySelector(`[data-field="${field}"]`).getAttribute('placeholder');
  assert.deepEqual(['keepaliveS', 'connectTimeoutMs', 'requestTimeoutMs', 'maxInflightBytes', 'maxInflightMsgs', 'maxMsgBytes'].map(placeholder), ['30', '10000', '30000', '8388608', '1000', '8388608']);
  for (const gone of ['sessionExpiryS', 'maxInflight']) assert.equal(host.querySelector(`[data-field="${gone}"]`), null, gone);
});

test('the in route form has the message key: a default, an expression that appears on demand, per kind', () => {
  const { win } = openAmqp();
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  const form = win.querySelector('[data-role="route-form"]');
  const mode = form.querySelector('[data-role="keyMode"]');
  assert.deepEqual([...mode.querySelectorAll('option')].map((o) => o.textContent), ['Identyfikator wiadomości', 'Bez klucza', 'Wyliczony z wiadomości (wyrażenie)']);
  assert.equal(mode.value, 'record');
  assert.equal(form.querySelector('[data-field="keyExpr"]').hidden, true);
  change(form.querySelector('[data-role="topic"]'), { value: 'wyniki' });
  change(form.querySelector('[data-role="direction"]'), { value: 'in' });
  typeInto(form.querySelector('[data-field="queue"]'), 'in.q');
  change(mode, { value: 'cel' });
  assert.equal(form.querySelector('[data-field="keyExpr"]').hidden, false);
  assert.equal(win.querySelector('[data-act="route-add"]').hasAttribute('disabled'), true);
  typeInto(form.querySelector('[data-field="keyExpr"]'), 'payload.id');
  assert.equal(win.querySelector('[data-act="route-add"]').hasAttribute('disabled'), false);
});

test('an MQTT in route offers the key without "message id": MQTT has none', () => {
  const { win } = open();
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  click(win, 'next');
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  const mode = win.querySelector('[data-role="route-form"] [data-role="keyMode"]');
  assert.deepEqual([...mode.querySelectorAll('option')].map((o) => o.textContent), ['Bez klucza', 'Wyliczony z wiadomości (wyrażenie)']);
});

test('"Sprawdź miejsca docelowe" asks the server about the routes added so far, with the password beside the config', async () => {
  const asked = [];
  const { win } = openAmqp({ api: { test: async (req) => { asked.push(req); return { ok: true, steps: [{ step: 'places', ok: true, ms: 4, messageCode: 'ok', detail: 'create' }] }; } } });
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'tajne');
  click(win, 'next');
  const probe = () => win.querySelector('[data-act="probe"]');
  assert.equal(probe().hasAttribute('disabled'), true, 'no route yet');
  const form = win.querySelector('[data-role="route-form"]');
  change(form.querySelector('[data-role="topic"]'), { value: 'wyniki' });
  typeInto(form.querySelector('[data-field="exchange"]'), 'orders');
  click(win, 'route-add');
  assert.equal(probe().hasAttribute('disabled'), false);
  probe().click();
  await tick();
  await tick();
  assert.equal(asked.length, 1);
  assert.equal(asked[0].draft.routes[0].external.exchange, 'orders');
  assert.deepEqual(asked[0].secrets, [{ name: 'password', value: 'tajne' }]);
  assert.match(norm(win.querySelector('[data-role="probe-result"]').textContent), /Brakującą kolejkę mostek utworzy/);
});

test('an MQTT bridge has no destinations button', () => {
  const { win } = open();
  typeInto(win.querySelector('[data-role="name"]'), 'mqtt-nowy');
  click(win, 'next');
  typeInto(win.querySelector('[data-field="host"]'), 'h');
  typeInto(win.querySelector('[data-field="username"]'), 'u');
  typeInto(win.querySelector('[data-field="password"]'), 'p');
  click(win, 'next');
  assert.equal(win.querySelector('[data-act="probe"]'), null);
});
