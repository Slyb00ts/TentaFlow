// =============================================================================
// File: modules/tentabus/mllp-bridge.test.js
// Description: A bridge to a hospital system: the configuration each role makes
// and reads back, what is missing, the wizard from the first step to the create,
// the page and the windows of such a bridge, and its words in every language.
// =============================================================================

import { window } from './_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;

const M = await import('./bridge-model.js');
const W = await import('./bridge-windows.js');
const { openBridgeWizard } = await import('./bridge-wizard.js');
const { drawBridgeDetail } = await import('./bridge-detail.js');

const norm = (s) => String(s).replace(/\s+/g, ' ').trim();
const tick = () => new Promise((r) => setTimeout(r, 5));
const change = (el, detail) => el.dispatchEvent(new window.CustomEvent('change', { detail, bubbles: true }));
const type = (el, value) => { el.value = value; el.dispatchEvent(new window.Event('input', { bubbles: true })); };
const role = (win, name) => win.querySelector(`[data-role="${name}"]`);
const press = (win, act) => win.querySelector(`[data-act="${act}"]`).click();
const draft = (fields) => ({ ...M.newConnectionDraft('mllp'), ...fields });

const stored = (connection, routes) => {
  const s = M.connectionSections(connection);
  return {
    bridgeId: 'b1', enabled: true, keyUid: 'K1', keyActive: true, createdAtMs: 1_000, updatedAtMs: 7_000, generation: 1, createdByLabel: 'Anna', secretNames: [], secrets: [],
    config: { name: 'laboratorium', kind: 'mllp', environment: 'prod', endpointJson: JSON.stringify(s.endpoint), tlsJson: JSON.stringify(s.tls), authJson: JSON.stringify(s.auth), limitsJson: '', routes },
  };
};
const incoming = (external = { check: 'standard', letters: '8859/2' }) => ({ routeId: 'r1', direction: 'in', topic: 'wyniki', enabled: true, externalJson: JSON.stringify(external), mappingJson: '{"headers":{"copy":"all"}}', loopGuardJson: '{}', onRejectJson: '"quarantine"' });
const outgoing = () => ({ routeId: 'r1', direction: 'out', topic: 'zlecenia', enabled: true, externalJson: '{}', mappingJson: '{}', loopGuardJson: '{}', onRejectJson: '' });
const listening = () => draft({ host: '10.1.2.3', allow: '10.1.5.10\n10.2.0.0/16', certPem: 'CERT' });
const connecting = () => draft({ role: 'connect', host: 'laboratorium.szpital.local' });

test('a port of ours: only its own settings, who may connect, our certificate; and it reads back the same', () => {
  const d = listening();
  d.maxConnections = '4';
  d.secrets.clientKeyPem = 'KEY';
  const s = M.connectionSections({ ...d, serverName: 'x', pin: 'y', caPem: 'CA' });
  assert.deepEqual(s.endpoint, { role: 'listen', port: 2575, hosts: ['10.1.2.3'], allow: ['10.1.5.10', '10.2.0.0/16'], max_connections: 4 });
  assert.deepEqual(s.tls, { mode: 'server', client_cert_pem: 'CERT' }, 'nobody shows a certificate, so there is nothing to check one with');
  assert.deepEqual(s.auth, {});
  assert.deepEqual(M.draftSecrets(d), [{ name: 'client_key_pem', value: 'KEY' }]);
  const back = M.connectionDraftFromConfig(stored(d, []).config);
  assert.deepEqual([back.role, back.host, back.port, back.allow, back.maxConnections, back.login], ['listen', '10.1.2.3', '2575', '10.1.5.10\n10.2.0.0/16', '4', 'none']);
  assert.equal(M.hostsChanged(s.endpoint, { ...s.endpoint, hosts: ['10.9.9.9'] }), false, 'another port of ours sends no secret anywhere');
});

test('a connection of ours keeps every server it was given and has no setting of a port', () => {
  const s = M.connectionSections({ ...connecting(), extraHosts: ['zapas.szpital.local:2576'], answerTimeoutMs: '5000' });
  assert.deepEqual(s.endpoint, { role: 'connect', port: 2575, hosts: ['laboratorium.szpital.local', 'zapas.szpital.local:2576'], answer_timeout_ms: 5000 });
  assert.deepEqual(s.tls, { mode: 'server' });
});

test('a port is not opened for everybody: addresses or known certificates are asked for', () => {
  const lacks = (fields) => Object.entries(M.connectionProblems(draft(fields), { secretsSet: ['client_key_pem'] })).map(([k, v]) => `${k}:${v}`).sort();
  assert.deepEqual(lacks({ security: 'off' }), ['allow:empty', 'host:empty']);
  assert.deepEqual(lacks({ security: 'off', host: 'szpital.local', allow: '10.1.2.300' }), ['allow:invalid', 'host:not_ip']);
  assert.deepEqual(lacks({ security: 'off', host: '0.0.0.0', allow: '10.1.2.3, fd00::/8' }), []);
  assert.deepEqual(lacks({ security: 'server', host: '::', allow: '10.0.0.0/33' }), ['allow:invalid', 'cert:empty']);
  assert.deepEqual(lacks({ security: 'mutual', host: '10.1.2.3', certPem: 'CERT' }), ['ca:empty']);
  assert.deepEqual(lacks({ security: 'mutual', host: '10.1.2.3', certPem: 'CERT', caPem: 'CA' }), []);
  assert.deepEqual(lacks({ role: 'connect', security: 'server', host: 'laboratorium.local' }), []);
});

test('a stored route goes back as it was, and says what it does', () => {
  const [wire] = M.routesFromDraft(M.routeToDraft(incoming(), 'mllp'), { in: incoming() });
  assert.deepEqual([wire.routeId, wire.direction, wire.external, wire.onReject], ['r1', 'in', { check: 'standard', letters: '8859/2' }, '"quarantine"']);
  assert.equal(M.routeLine(incoming(), 'mllp'), '↓ wyniki ← system szpitala');
  assert.equal(M.routeLine(outgoing(), 'mllp'), '↑ zlecenia → system szpitala', 'an empty route is not one of a journal here');
  assert.deepEqual(M.routeExtras(incoming(), 'mllp'), ['Odrzucamy wiadomości niezgodne ze standardem HL7', 'Zapis liter: Środkowoeuropejskie (ISO 8859-2)']);
});

function wizard(over = {}) {
  const calls = [];
  const api = {
    create: async (config, confirm) => { calls.push(['create', config, confirm]); return { bridgeId: 'b1', config }; },
    secretSet: async (id, name, value) => { calls.push(['secret', name, value]); },
    test: async (what) => { calls.push(['test', what]); return { ok: true, nodeLabel: 'A', steps: [{ step: 'address', ok: true, ms: 0, messageCode: 'ok', detail: 'listen=1' }, { step: 'connect', ok: true, ms: 1, messageCode: 'ok', detail: 'login=none' }] }; },
  };
  const win = openBridgeWizard({ instanceLabel: 'TentaBus', api, kinds: ['mqtt', 'mllp'], topics: ['czujniki', 'wyniki'], hl7Topics: ['wyniki'], existingNames: [], describeError: String, initialKind: 'mllp', ...over });
  return { win, calls };
}

test('the wizard makes a port that waits for the hospital, without encryption only after a consent', async () => {
  const { win, calls } = wizard();
  assert.match(norm(win.textContent), /Kto się z kim łączy\?/);
  type(role(win, 'name'), 'laboratorium');
  press(win, 'next');
  assert.match(norm(win.textContent), /Gdzie czekamy na wiadomości\?/);
  assert.ok(!role(win, 'login') && !role(win, 'extra-hosts'), 'no login and no other servers to ask about');
  type(win.querySelector('[data-field="host"]'), '10.1.2.3');
  type(win.querySelector('[data-field="allow"]'), '10.1.5.10');
  change(role(win, 'security'), { value: 'off' });
  assert.equal(win.querySelector('[data-act="next"]').hasAttribute('disabled'), true, 'patient data in the open needs a consent');
  change(role(win, 'plain-ok'), { checked: true });
  press(win, 'test');
  await tick();
  assert.match(norm(role(win, 'test-result').textContent), /Port da się otworzyć\./);
  press(win, 'next');
  assert.match(norm(win.textContent), /Gdzie zapisać wiadomości\?/);
  assert.equal(win.querySelector('[data-act="next"]').hasAttribute('disabled'), true, 'a topic is needed');
  change(role(win, 'topic'), { value: 'wyniki' });
  change(role(win, 'check'), { checked: true });
  press(win, 'next');
  const summary = norm(win.textContent);
  for (const part of ['Szpital łączy się z nami', '10.1.2.3:2575', '10.1.5.10', 'Bez szyfrowania', 'Odrzucamy wiadomości niezgodne']) assert.ok(summary.includes(part), part);
  press(win, 'next');
  await tick();
  const [, config, confirm] = calls.find(([what]) => what === 'create');
  assert.equal(confirm, true);
  assert.deepEqual([config.kind, config.endpoint.allow, config.routes.map((r) => [r.direction, r.topic, r.external])], ['mllp', ['10.1.5.10'], [['in', 'wyniki', { check: 'standard' }]]]);
  assert.match(norm(win.textContent), /system szpitala połączy się z adresem 10\.1\.2\.3:2575/);
  win.close(true);
});

test('the wizard makes a connection of ours that sends the messages of a topic, and says they leave', async () => {
  const { win, calls } = wizard();
  type(role(win, 'name'), 'laboratorium');
  change(role(win, 'mllp-role'), { value: 'connect' });
  press(win, 'next');
  type(win.querySelector('[data-field="host"]'), 'laboratorium.szpital.local');
  press(win, 'next');
  assert.ok(!role(win, 'check'), 'what we send was checked when it came to the topic');
  change(role(win, 'topic'), { value: 'wyniki' });
  press(win, 'next');
  assert.match(win.innerHTML, /Dane opuszczą system/);
  press(win, 'next');
  await tick();
  const [, config, confirm] = calls.find(([what]) => what === 'create');
  assert.deepEqual([confirm, config.endpoint.role, config.routes.map((r) => [r.direction, r.topic, r.external])], [false, 'connect', [['out', 'wyniki', {}]]]);
  win.close(true);
});

test('without a topic for HL7 the wizard says what to make first', () => {
  const { win } = wizard({ hl7Topics: [] });
  type(role(win, 'name'), 'laboratorium');
  change(role(win, 'mllp-role'), { value: 'connect' });
  press(win, 'next');
  type(win.querySelector('[data-field="host"]'), 'laboratorium.szpital.local');
  press(win, 'next');
  assert.match(win.innerHTML, /Nie ma jeszcze topiku na wiadomości HL7 v2/);
  assert.equal(win.querySelector('[data-act="next"]').hasAttribute('disabled'), true);
  win.close(true);
});

const page = (d, section, state = 'running') => {
  const body = document.createElement('div');
  document.body.appendChild(body);
  drawBridgeDetail(body, { view: () => ({ detail: d, summary: { bridgeId: 'b1', name: 'laboratorium', kind: 'mllp', enabled: true, state, stateSinceMs: 1_000 }, nodes: [], figures: new Map(), history: null, journal: null, policies: new Map(), section, canWrite: true, rate: 0, nodeName: (id) => id, nowMs: 2_000_000, dlqDepth: () => 0, unprocessedTotal: 0 }), go() {} });
  return body;
};

test('the page of a port says who may connect and offers one topic; a port that does not open is not called a lost server', () => {
  const d = stored(listening(), [incoming()]);
  const connection = norm(page(d, 'connection').textContent);
  for (const part of ['Szpital łączy się z nami', '10.1.5.10, 10.2.0.0/16', 'Nasz certyfikat', 'Nasz klucz prywatny']) assert.ok(connection.includes(part), part);
  assert.doesNotMatch(connection, /Logowanie/);
  const routes = page(d, 'routes');
  assert.ok(routes.querySelector('[data-act="route-edit"]'));
  assert.ok(!routes.querySelector('[data-act="route-add"]') && !routes.querySelector('[data-act="route-remove"]'));
  assert.doesNotMatch(norm(routes.textContent), /Nagłówki/);
  assert.ok(page(stored(connecting(), [outgoing()]), 'routes').querySelector('[data-act="route-add"]'), 'a connection of ours can carry more topics');
  assert.match(page(d, 'state', 'reconnecting').innerHTML, /Port nie jest otwarty/);
  assert.doesNotMatch(norm(page(d, 'advanced').textContent), /Miejsce czytania/);
});

test('the messages of a stored bridge change in a window of their own', async () => {
  const sent = [];
  const api = { routeSet: async (_d, route) => { sent.push(route); return { bridge: {} }; } };
  const d = stored(listening(), [incoming()]);
  const win = W.openRouteWindow({ api, detail: d, route: d.config.routes[0], topics: ['wyniki', 'przyjecia'], describeError: String, onDone: () => {} });
  change(role(win, 'topic'), { value: 'przyjecia' });
  change(role(win, 'check'), { checked: false });
  assert.match(norm(win.textContent), /Nowe wiadomości ze szpitala trafią do topiku przyjecia/);
  press(win, 'save');
  await tick();
  assert.deepEqual([sent[0].routeId, sent[0].topic, sent[0].external], ['r1', 'przyjecia', { check: 'readable', letters: '8859/2' }]);
});

test('a port with our certificate can have it changed, and asks for no certificate of the others', () => {
  const win = W.openCertificateWindow({ api: {}, detail: stored(listening(), []), describeError: String, onDone: () => {} });
  assert.ok(role(win, 'cert') && role(win, 'key'));
  assert.ok(!role(win, 'ca'));
});

test('everything a hospital connection can answer has words in every language', () => {
  const need = [
    ...['message_refused', 'peer_not_allowed', 'too_many_connections', 'peer_tls', 'port_in_use', 'address_not_here', 'port_not_allowed', 'port_not_opened', 'port_closed', 'hung_up'].map((code) => { assert.ok(M.KNOWN_ERRORS.has(code), code); return `last_error.${code}`; }),
    ...M.HL7_LETTERS.filter(Boolean).map((name) => `mllp.letters_opt.${name.toLowerCase().replace(/[^a-z0-9]+/g, '_')}`),
    ...['own_host_empty', 'own_host_not_ip', 'allow_empty', 'allow_invalid', 'allow_too_many', 'host_invalid_mllp', 'extra_host_invalid_mllp'].map((code) => `form.err.${code}`),
    ...['listen', 'connect'].flatMap((r) => [`mllp.${r}_title`, `mllp.${r}_sub`, `mllp.${r}_server_desc`, `mllp.${r}_mutual_desc`, `mllp.messages_${r}_title`, `mllp.messages_${r}_sub`, `mllp.will_${r}`, `mllp.created_${r}`]),
    ...['host', 'allow', 'ca', 'cert', 'clientKey'].map((field) => `mllp.lacks.${field}`),
    'kind.mllp_blurb', 'blocker.lacks_mllp_support', 'errors.bridge_topic_not_hl7', 'test.msg.port_not_opened', 'test.hint.check_port', 'test.hint.check_peer',
  ];
  for (const lang of ['pl', 'en', 'de', 'fr', 'es']) {
    const texts = JSON.parse(readFileSync(fileURLToPath(new URL(`../../../i18n/${lang}.json`, import.meta.url)), 'utf8')).tentabus_bridges;
    assert.deepEqual(need.filter((path) => typeof path.split('.').reduce((node, key) => node?.[key], texts) !== 'string'), [], lang);
  }
  assert.equal(M.bridgeErrorText("bus.bridge_topic_not_hl7: 'czujniki'"), 'Topik „czujniki” nie jest na wiadomości HL7 v2. Wybierz inny.');
  const refused = M.testRows([{ step: 'connect', ok: false, ms: 1, messageCode: 'port_not_opened', hintCode: 'check_port', detail: 'code=port_in_use' }], String, [], 'mllp')[0];
  assert.deepEqual([refused.text, refused.hint], ['Nie udało się otworzyć portu. Ten port zajmuje inny program.', 'Wybierz inny port albo adres, który należy do tego komputera.']);
});
