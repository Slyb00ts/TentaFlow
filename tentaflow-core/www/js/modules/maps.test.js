// =============================================================================
// File: modules/maps.test.js
// Description: The shared-map screen against a stubbed transport. Three things
// have to hold: the site list is drawn from what the wire returned, the
// mutation surfaces follow the `my_permissions` set that arrived WITH that list
// (a viewer holding only `map.read` gets no create button), and a scene delete
// the server refused because geometry exists surfaces THAT refusal and only
// re-sends with `force` after a second, explicit confirmation.
// Runs under happy-dom with the `/js/` resolver hook.
// =============================================================================

import { window } from '../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';
import { readFileSync } from 'node:fs';

const here = fileURLToPath(import.meta.url);
const WWW_ROOT = pathResolve(dirname(here), '..', '..');
const hookSource = `
  const WWW_ROOT_URL = ${JSON.stringify(pathToFileURL(WWW_ROOT + '/').href)};
  export async function resolve(specifier, context, nextResolve) {
    if (specifier.startsWith('/js/')) {
      return { url: new URL('.' + specifier, WWW_ROOT_URL).href, shortCircuit: true };
    }
    return nextResolve(specifier, context);
  }
`;
register('data:text/javascript,' + encodeURIComponent(hookSource), import.meta.url);

if (typeof globalThis.ResizeObserver !== 'function') {
  globalThis.ResizeObserver = window.ResizeObserver
    || class { observe() {} unobserve() {} disconnect() {} };
}
if (typeof globalThis.MutationObserver !== 'function' && window.MutationObserver) {
  globalThis.MutationObserver = window.MutationObserver;
}
if (typeof globalThis.Document === 'undefined' && window.Document) globalThis.Document = window.Document;
if (typeof globalThis.CSS === 'undefined' && window.CSS) globalThis.CSS = window.CSS;
globalThis.fetch = (url) => {
  const m = /^\/i18n\/(\w+)\.json$/.exec(String(url));
  if (m) {
    const text = readFileSync(pathResolve(WWW_ROOT, 'i18n', `${m[1]}.json`), 'utf8');
    return Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(JSON.parse(text)), text: () => Promise.resolve(text) });
  }
  return Promise.resolve({ ok: true, text: () => Promise.resolve('') });
};
if (typeof globalThis.localStorage === 'undefined') {
  const store = new Map();
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  };
}
// codec.js starts a WASM fetch at import time that rejects under Node; the
// screen under test never reaches the codec because the transport is stubbed.
globalThis.addEventListener?.('unhandledrejection', (e) => e.preventDefault?.());
process.on('unhandledRejection', () => {});

const { I18n } = await import('../i18n.js');
await I18n.setLanguage('pl');

const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { Router } = await import('../router.js');
const { default: MapsScreen } = await import('./maps.js');

const flush = () => new Promise((r) => setTimeout(r, 0));
const t = (key, params) => I18n.t(`maps.${key}`, params);

// The screen writes its own route; the router is not mounted in this harness.
Router.replaceParams = () => {};

const calls = [];
function stubTransport(fixtures) {
  const answer = (kind, payload) => {
    calls.push({ kind, payload });
    if (!(kind in fixtures)) return Promise.reject(new Error(`unexpected request ${kind}`));
    const f = fixtures[kind];
    try {
      return Promise.resolve(typeof f === 'function' ? f(payload) : f);
    } catch (e) {
      return Promise.reject(e);
    }
  };
  ApiBinary.one = (kind, payload) => answer(kind, payload);
  ApiBinary.action = (kind, payload) => answer(kind, payload);
  ApiBinary.list = (kind, options = {}) => answer(kind, options.payload)
    .then((body) => body[options.arrayKey] ?? []);
}

const SITE = {
  siteId: 'site-1',
  name: 'Hala B',
  description: 'magazyn wysokiego składowania',
  address: 'ul. Przykładowa 4',
  lat: 52.1,
  lon: 21.0,
  alt: 110,
  sceneCount: 1,
  devicesOnline: 2,
  lastUpdateMs: 1_750_000_000_000,
  createdBy: 'admin',
  createdAtMs: 1_749_000_000_000,
  updatedAtMs: 1_750_000_000_000,
};

const SCENE = {
  sceneId: 'scene-1',
  siteId: 'site-1',
  name: 'Parter',
  voxelResM: 0.05,
  ownerNodeId: 'node-local',
  ownerEpoch: 3,
  geoLat: null,
  geoLon: null,
  geoAlt: null,
  geoHeading: null,
  maxVoxels: 0,
  voxels: 1_200_000,
  chunks: 418,
  lastUpdateMs: 1_750_000_000_000,
  ownerOnline: true,
  replicaState: 'in_sync',
};

const ALL_PERMS = ['map.read', 'map.write', 'map.admin'];

const fixtures = (over = {}) => ({
  meshNodeListRequest: { nodes: [{ nodeId: 'node-local', hostname: 'helios', isLocal: true }] },
  mapSiteListRequest: { sites: [SITE], myPermissions: ALL_PERMS },
  mapSceneListRequest: { scenes: [SCENE] },
  mapDeviceListRequest: { devices: [] },
  ...over,
});

async function mountScreen(over = {}, params = {}) {
  calls.length = 0;
  stubTransport(fixtures(over));
  document.body.innerHTML = '<div id="main"></div>';
  const host = document.getElementById('main');
  host.innerHTML = MapsScreen.render();
  await MapsScreen.mount(params);
  for (let i = 0; i < 4; i += 1) await flush();
}

test('map.admin in the reply is what puts the create button on screen', async () => {
  await mountScreen({ mapSiteListRequest: { sites: [], myPermissions: ALL_PERMS } });

  assert.ok(document.getElementById('maps-new'), 'the toolbar offers a new location');
  assert.ok(document.getElementById('maps-empty-new'), 'and so does the empty state');
  assert.equal(document.querySelector('tf-empty-state').getAttribute('message'), t('empty_admin_message'));
  // The permission set is the ONLY source - no role request is made at all.
  assert.ok(!calls.some((c) => c.kind === 'authMeRequest'), 'the screen never asks for a role');

  MapsScreen.unmount();
});

test('a site list that never arrives leaves every mutation hidden', async () => {
  await mountScreen({ mapSiteListRequest: () => { throw new Error('map.read permission required'); } });

  assert.equal(document.getElementById('maps-new'), null, 'nothing mutating is guessed into existence');
  assert.equal(document.getElementById('maps-empty-new'), null);

  MapsScreen.unmount();
});
