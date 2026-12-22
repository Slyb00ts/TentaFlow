// =============================================================================
// File: modules/settings-network.test.js
// Description: The relay in Settings -> Mesh, against the real Polish texts and
// components: which one is used now, switching it off, and that no way through
// this screen sends the server to a relay nobody chose.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const Net = await import('./settings-network.js');

const settle = () => new Promise((r) => setTimeout(r, 15));
const OWN = 'https://relay.szpital.example';

const config = (over = {}) => ({
  bindMode: 'auto', bindIpv4: '', hideDocker: true, hideLinkLocal: true, hideLoopback: true, hideCgnat: false,
  preferSameSubnet: true, irohRelayUrl: OWN, excludedInterfaces: [], ...over,
});
const relay = (over = {}) => ({ url: OWN, status: 'connected', lastCheckUnixSecs: 1_800_000_000, ...over });

const real = { one: ApiBinary.one, action: ApiBinary.action };
let saved = [];
let server;

async function open(state) {
  server = { config: config(), relay: relay(), ...state };
  ApiBinary.one = async (kind) => {
    if (kind === 'networkInterfacesListRequest') return { interfaces: [] };
    if (kind === 'networkRelayStatusRequest') return server.relay;
    if (server.config instanceof Error) throw server.config;
    return server.config;
  };
  ApiBinary.action = async (kind, payload) => {
    saved.push(payload);
    server.config = { ...payload, irohRelayUrl: payload.irohRelayUrl.replace(/\/$/, '') };
    return { restartRequired: true };
  };
  document.body.innerHTML = '<main id="main"></main>';
  const host = document.getElementById('main');
  host.innerHTML = await Net.renderMeshTab();
  Net.bindMeshTab(host);
  return host;
}

afterEach(() => {
  Object.assign(ApiBinary, real);
  document.body.innerHTML = '';
  saved = [];
});

const stateOf = (host) => host.querySelector('#relay-state').textContent.trim();
const flip = (host, checked) => host.querySelector('#relay-on')
  .dispatchEvent(new window.CustomEvent('change', { detail: { checked } }));
async function save(host) {
  host.querySelector('#mesh-save').click();
  await settle();
}

test('the relay in use has a name and a state', async () => {
  let host = await open();
  assert.equal(stateOf(host), `Działa: ${OWN}`);
  assert.equal(host.querySelector('#relay-waits'), null);
  host = await open({ relay: relay({ status: 'unreachable' }) });
  assert.equal(stateOf(host), `Nie odpowiada: ${OWN}`);
  host = await open({ relay: relay({ status: 'unreachable', lastCheckUnixSecs: 0 }) });
  assert.equal(stateOf(host), `Sprawdzam: ${OWN}`, 'nobody asked it yet');
  host = await open({ config: config({ irohRelayUrl: '' }), relay: { url: '', status: 'disabled' } });
  assert.equal(stateOf(host), 'Nieużywany');
  assert.equal(host.querySelector('#relay-url'), null);
});

test('switched off, it is saved as none and the screen says from when', async () => {
  const host = await open();
  flip(host, false);
  await save(host);
  assert.equal(saved[0].irohRelayUrl, '');
  assert.match(host.querySelector('#relay-waits').getAttribute('message'), /przestanie używać przekaźnika po ponownym uruchomieniu/);
  flip(host, true);
  assert.equal(host.querySelector('#relay-url').getAttribute('value'), OWN, 'the address was not lost');
});

test('an address that is none is not sent', async () => {
  const host = await open({ config: config({ irohRelayUrl: '' }), relay: { url: '', status: 'disabled' } });
  flip(host, true);
  await save(host);
  assert.equal(saved.length, 0);
  assert.match(host.querySelector('#relay-url').getAttribute('error'), /Podaj pełny adres przekaźnika/);
  assert.ok(Net.isRelayAddress('http://10.0.0.1:3340'));
  for (const wrong of ['', 'relay.szpital.example', 'ftp://relay.example', 'https://']) {
    assert.equal(Net.isRelayAddress(wrong), false, wrong);
  }
});

test('an address the server spells its own way does not look like a change to come', async () => {
  const host = await open();
  const field = host.querySelector('#relay-url');
  field.value = `${OWN}/`;
  field.dispatchEvent(new window.Event('input', { bubbles: true }));
  await save(host);
  assert.equal(saved[0].irohRelayUrl, `${OWN}/`);
  assert.equal(host.querySelector('#relay-waits'), null);
});

test('the defaults of the screen leave the relay as it is', async () => {
  const host = await open({ config: config({ irohRelayUrl: '' }), relay: { url: '', status: 'disabled' } });
  host.querySelector('#mesh-defaults').click();
  await save(host);
  assert.equal(saved[0].irohRelayUrl, '');
});

// Regression: a failed read showed the defaults, and saving them overwrote the
// real settings - with the public relay among them.
test('settings that could not be read cannot be saved over', async () => {
  const quiet = console.error;
  console.error = () => {};
  const host = await open({ config: new Error('offline') });
  console.error = quiet;
  assert.equal(host.querySelector('#mesh-save'), null);
  server.config = config();
  host.querySelector('#mesh-retry').click();
  await settle();
  assert.equal(stateOf(host), `Działa: ${OWN}`);
});
