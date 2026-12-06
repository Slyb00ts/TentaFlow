// =============================================================================
// File: modules/addons.test.js
// Description: The addons screen's install path against a stubbed transport.
// Installing TentaNas must hand the admin straight to the TentaNas privilege
// channel setup step - the app finishes installing unable to run a single
// privileged command, and the install request deliberately carries no sudo
// password - while installing any other package must navigate nowhere.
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
// The install form addresses its param inputs through CSS.escape, as a browser would.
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

// The modal the install flow opens is built from these; addons.js imports no
// components of its own, so the test registers the ones it renders.
await import('../components/tf-window.js');
await import('../components/tf-button.js');
await import('../components/tf-input.js');
await import('../components/tf-select.js');
await import('../components/tf-chip.js');
await import('../components/tf-searchbox.js');
await import('../components/tf-toggle.js');
await import('../components/tf-checkbox.js');
await import('../components/tf-multiselect.js');
await import('../components/tf-alert.js');
await import('../components/tf-spinner.js');

const { ApiBinary } = await import('../protocol/api-binary-shim.js');
const { Router } = await import('../router.js');
const { default: AddonsScreen } = await import('./addons.js');

const flush = () => new Promise((r) => setTimeout(r, 0));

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

// Every navigation the screen asks for, instead of mounting a real screen.
const navigations = [];
Router.navigate = async (id, params = null) => { navigations.push({ id, params }); return true; };

const pkg = (packageId, name) => ({
  packageId, name, latestVersion: '1.0.0', versions: ['1.0.0'],
  installedInstances: 0, singleton: false, source: 'bundled', connectionParams: [],
});

const fixtures = (over = {}) => ({
  authMeRequest: { role: 'admin' },
  addonsListRequest: { addons: [] },
  addonCatalogListRequest: { packages: [pkg('tentanas', 'TentaNas'), pkg('tentaquant', 'TentaQuant')] },
  addonInstanceInstallRequest: { ok: true },
  ...over,
});

/// Installs `packageId` the way the catalog does: the route opens the install
/// modal, the admin names the instance and confirms.
async function install(packageId, over = {}) {
  calls.length = 0;
  navigations.length = 0;
  stubTransport(fixtures(over));
  document.body.innerHTML = '<div id="main"></div>';
  const host = document.getElementById('main');
  host.innerHTML = AddonsScreen.render();
  await AddonsScreen.mount({ install: packageId });
  await flush();

  const win = [...document.querySelectorAll('tf-window')].at(-1);
  assert.ok(win, `the install modal opened for ${packageId}`);
  const name = win.querySelector('#inst-name');
  name.value = `${packageId}-1`;
  name.dispatchEvent(new window.CustomEvent('input', { bubbles: true }));
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  for (let i = 0; i < 6; i += 1) await flush();
  return win;
}

test('the first instance is offered the package name, a further one starts empty', async () => {
  stubTransport(fixtures({}));
  document.body.innerHTML = '<div id="main"></div>';
  document.getElementById('main').innerHTML = AddonsScreen.render();
  await AddonsScreen.mount({ install: 'tentaquant' });
  await flush();
  const first = [...document.querySelectorAll('tf-window')].at(-1);
  assert.equal(first.querySelector('#inst-name').value, 'TentaQuant');
  first.remove();

  stubTransport(fixtures({
    addonsListRequest: { addons: [{ addonId: 'tentaquant-1a2b3c4d', name: 'TentaQuant', displayName: 'TentaQuant', packageId: 'tentaquant', isEnabled: true, runtime: 'native' }] },
    addonCatalogListRequest: { packages: [{ ...pkg('tentaquant', 'TentaQuant'), installedInstances: 1 }] },
  }));
  document.body.innerHTML = '<div id="main"></div>';
  document.getElementById('main').innerHTML = AddonsScreen.render();
  await AddonsScreen.mount({ install: 'tentaquant' });
  await flush();
  const second = [...document.querySelectorAll('tf-window')].at(-1);
  assert.equal(second.querySelector('#inst-name').value, '');
});

test('installing TentaNas hands the admin straight to the privilege channel setup step', async () => {
  await install('tentanas');

  const sent = calls.find((c) => c.kind === 'addonInstanceInstallRequest');
  assert.ok(sent, 'the install actually ran');
  assert.equal(sent.payload.packageId, 'tentanas');
  // The install request carries no secret - the owner rejected putting a sudo
  // password into it, so the elevation step has to come after, not inside.
  assert.ok(!('sudoPassword' in sent.payload), 'no sudo password rides along with the install');
  assert.deepEqual(navigations, [{ id: 'tentanas', params: { setup: '1' } }],
    'the admin is taken to the setup step immediately, not left on the addons list');
  AddonsScreen.unmount();
});

test('installing any other package navigates nowhere', async () => {
  await install('tentaquant');

  assert.ok(calls.some((c) => c.kind === 'addonInstanceInstallRequest'), 'the install ran');
  assert.deepEqual(navigations, [], 'only TentaNas needs a privilege channel chosen after install');
  AddonsScreen.unmount();
});

const bellStep = {
  id: 'bell-test', titleKey: 'apps.tentaquant.install.bell_test.title',
  descriptionKey: 'apps.tentaquant.install.bell_test.desc', fields: [],
};

test('a package that declares install steps gets them after the instance exists, run against that instance', async () => {
  await install('tentaquant', {
    addonCatalogListRequest: { packages: [{ ...pkg('tentaquant', 'TentaQuant'), installSteps: [bellStep] }] },
    addonInstanceInstallRequest: { ok: true, addonId: 'tentaquant-1a2b3c4d' },
    addonInstanceInstallStepRequest: { status: 'ok', message: 'Bell test passed', details: [] },
  });

  const steps = document.querySelector('tf-window [data-step="bell-test"]');
  assert.ok(steps, 'the steps window opened after the install');
  steps.querySelector('[data-role="run"]').click();
  for (let i = 0; i < 4; i += 1) await flush();
  const sent = calls.find((c) => c.kind === 'addonInstanceInstallStepRequest');
  assert.deepEqual(sent.payload, { addonId: 'tentaquant-1a2b3c4d', stepId: 'bell-test', values: [] });
  assert.ok(
    calls.findIndex((c) => c.kind === 'addonInstanceInstallRequest')
      < calls.findIndex((c) => c.kind === 'addonInstanceInstallStepRequest'),
    'the step runs only after the instance was created',
  );
  document.querySelectorAll('tf-window').forEach((w) => w.remove());
  AddonsScreen.unmount();
});

test('a package without install steps opens no steps window', async () => {
  await install('tentaquant');
  assert.equal(document.querySelectorAll('[data-step]').length, 0);
  AddonsScreen.unmount();
});

test('a multi-instance package refuses a name another instance already carries', async () => {
  calls.length = 0;
  stubTransport(fixtures({
    addonsListRequest: { addons: [{ addonId: 'tentaquant-1a2b3c4d', name: 'tentaquant', displayName: 'Physics lab', packageId: 'tentaquant', isEnabled: true, runtime: 'native' }] },
    addonCatalogListRequest: { packages: [{ ...pkg('tentaquant', 'TentaQuant'), installedInstances: 1 }] },
  }));
  document.body.innerHTML = '<div id="main"></div>';
  document.getElementById('main').innerHTML = AddonsScreen.render();
  await AddonsScreen.mount({ install: 'tentaquant' });
  await flush();
  const win = [...document.querySelectorAll('tf-window')].at(-1);
  const name = win.querySelector('#inst-name');
  name.value = ' physics LAB ';
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  for (let i = 0; i < 4; i += 1) await flush();
  assert.ok(!calls.some((c) => c.kind === 'addonInstanceInstallRequest'), 'a taken name is never sent');
  name.value = 'Chemistry lab';
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  for (let i = 0; i < 6; i += 1) await flush();
  assert.equal(calls.find((c) => c.kind === 'addonInstanceInstallRequest').payload.displayName, 'Chemistry lab',
    'a second instance under its own name is allowed');
  AddonsScreen.unmount();
});

test('a robot package fills its connection params from the vendor account', async () => {
  calls.length = 0;
  const robotPkg = {
    ...pkg('go2', 'Unitree Go2'),
    cloudAccountProvider: 'unitree',
    connectionParams: [
      { key: 'ip', label: 'IP', paramType: 'host', required: true, placeholder: '' },
      { key: 'serial', label: 'Serial', paramType: 'string', required: false, placeholder: '' },
      { key: 'aes_key', label: 'AES', paramType: 'string', required: false, placeholder: '' },
    ],
  };
  stubTransport(fixtures({
    addonCatalogListRequest: { packages: [robotPkg] },
    robotCloudDevicesRequest: {
      devices: [{
        serial: 'B42D2000TEST0001', alias: 'Pies', model: 'Go2', series: 'Air', online: true,
        aesKey: '00112233445566778899aabbccddeeff', lanIp: '192.168.50.250',
      }],
    },
  }));
  document.body.innerHTML = '<div id="main"></div>';
  document.getElementById('main').innerHTML = AddonsScreen.render();
  await AddonsScreen.mount({ install: 'go2' });
  await flush();

  const installWin = [...document.querySelectorAll('tf-window')].at(-1);
  installWin.querySelector('#inst-robot-cloud').click();
  await flush();
  const cloudWin = [...document.querySelectorAll('tf-window')].at(-1);
  assert.notEqual(cloudWin, installWin, 'the vendor sign-in window opened on top');
  cloudWin.querySelector('#rc-email').value = 'owner@example.com';
  cloudWin.querySelector('#rc-password').value = 'hunter2';
  const confirm = () => cloudWin.dispatchEvent(
    new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }),
  );
  confirm();
  for (let i = 0; i < 4; i += 1) await flush();
  const fetch = calls.find((c) => c.kind === 'robotCloudDevicesRequest');
  assert.deepEqual(fetch.payload, {
    provider: 'unitree', region: 'global', email: 'owner@example.com', password: 'hunter2',
  });
  confirm();
  for (let i = 0; i < 4; i += 1) await flush();

  const field = (key) => installWin.querySelector(`tf-input[data-param-key="${key}"]`).value;
  assert.equal(field('ip'), '192.168.50.250');
  assert.equal(field('serial'), 'B42D2000TEST0001');
  assert.equal(field('aes_key'), '00112233445566778899aabbccddeeff');
  assert.equal(installWin.querySelector('#inst-name').value, 'Pies', 'a name the admin did not type takes the robot alias');

  installWin.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  for (let i = 0; i < 6; i += 1) await flush();
  const sent = calls.find((c) => c.kind === 'addonInstanceInstallRequest');
  assert.deepEqual(Object.fromEntries(sent.payload.config), {
    ip: '192.168.50.250', serial: 'B42D2000TEST0001', aes_key: '00112233445566778899aabbccddeeff',
  });
  assert.ok(!JSON.stringify(sent.payload).includes('hunter2'), 'the vendor password never reaches the install');
  AddonsScreen.unmount();
});

// ----- n18d: switching an app off first says what that does -----------------

const tentanasInstance = {
  addonId: 'tentanas-1a2b3c4d', name: 'tentanas', displayName: 'TentaNas', isEnabled: true, isSystem: false,
  runtime: 'native', packageId: 'tentanas', packageVersion: '1.0.0', backgroundOnDisable: true,
};
const preview = {
  addonId: 'tentanas-1a2b3c4d', displayName: 'TentaNas', nodeName: 'helios', backgroundOnDisable: true,
  consequences: [
    { kind: 'tentanas_api_closed', effect: 'stops', countVars: {}, names: [] },
    { kind: 'tentanas_smb_shares_continue', effect: 'continues', countVars: { n: 2 }, names: [] },
    { kind: 'tentanas_nfs_shares_continue', effect: 'continues', countVars: { n: 1 }, names: [] },
    { kind: 'tentanas_schedules_stop', effect: 'stops', countVars: { n: 3 }, names: [] },
    { kind: 'tentanas_arrays_mounted', effect: 'kept', countVars: { n: 1 }, names: ['media'] },
  ],
};

async function mountList(over = {}) {
  calls.length = 0;
  stubTransport(fixtures({ addonsListRequest: { addons: [tentanasInstance] }, addonDisablePreviewRequest: preview, addonToggleRequest: { ok: true, enabled: false }, ...over }));
  document.body.innerHTML = '<div id="main"></div>';
  document.getElementById('main').innerHTML = AddonsScreen.render();
  await AddonsScreen.mount({});
  await flush();
  const toggle = document.querySelector('tf-toggle[data-role="enabled"]');
  assert.ok(toggle, 'the enable switch is on the card');
  return toggle;
}

function switchOff(toggle) {
  toggle.removeAttribute('checked');
  toggle.dispatchEvent(new window.CustomEvent('change', { detail: { checked: false }, bubbles: true }));
}

test('switching TentaNas off shows its real consequences on this node, worded, and nothing is sent until confirmed', async () => {
  const toggle = await mountList();
  switchOff(toggle);
  for (let i = 0; i < 4; i += 1) await flush();
  const win = [...document.querySelectorAll('tf-window')].at(-1);
  assert.ok(win, 'the confirmation opened');
  assert.equal(win._titleEl.textContent, 'Wyłącz TentaNas');
  const text = win.textContent;
  assert.match(text, /Skutki na węźle helios:/);
  assert.match(text, /2 udziały SMB nadal serwują dane/);
  assert.match(text, /1 udział NFS nadal serwuje dane/);
  assert.doesNotMatch(text, /\b0 /, 'no zero clause');
  assert.match(text, /3 harmonogramy .* się zatrzyma/);
  assert.match(text, /Macierz Elastic pozostaje zamontowana: media/);
  assert.doesNotMatch(text, /tentanas_|addon_disable\./, 'no raw code and no raw key');
  assert.ok(!calls.some((c) => c.kind === 'addonToggleRequest'), 'nothing is disabled while the dialog is open');

  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'cancel' }, cancelable: true }));
  for (let i = 0; i < 3; i += 1) await flush();
  assert.ok(toggle.hasAttribute('checked'), 'dismissed: the switch is back on');
  assert.ok(!calls.some((c) => c.kind === 'addonToggleRequest'), 'dismissed: nothing sent');
  AddonsScreen.unmount();
});

test('confirming the dialog disables the app', async () => {
  const toggle = await mountList();
  switchOff(toggle);
  for (let i = 0; i < 4; i += 1) await flush();
  const win = [...document.querySelectorAll('tf-window')].at(-1);
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  for (let i = 0; i < 4; i += 1) await flush();
  const sent = calls.find((c) => c.kind === 'addonToggleRequest');
  assert.deepEqual(sent?.payload, { addonId: 'tentanas-1a2b3c4d', enabled: false });
  AddonsScreen.unmount();
});

test('an app with nothing to say is switched off without a dialog, as before', async () => {
  const toggle = await mountList({
    addonDisablePreviewRequest: { addonId: 'tentanas-1a2b3c4d', displayName: 'TentaNas', nodeName: 'helios', backgroundOnDisable: false, consequences: [] },
  });
  document.querySelectorAll('tf-window').forEach((w) => w.remove());
  switchOff(toggle);
  for (let i = 0; i < 4; i += 1) await flush();
  assert.equal(document.querySelectorAll('tf-window').length, 0, 'no dialog');
  assert.ok(calls.some((c) => c.kind === 'addonToggleRequest'), 'disabled at once');
  AddonsScreen.unmount();
});

test('the card status and footer follow the switch at once, without waiting for a list refresh', async () => {
  const toggle = await mountList({
    addonsListRequest: { addons: [{ ...tentanasInstance, isEnabled: false, backgroundOnDisable: false }] },
    addonToggleRequest: { ok: true, enabled: true },
  });
  const card = document.querySelector('[data-addon-card]');
  assert.match(card.querySelector('.a-status').textContent, /wyłączony/);
  assert.ok(card.classList.contains('disabled'));
  const notLoaded = card.querySelector('.a-foot-note').textContent;
  toggle.setAttribute('checked', '');
  toggle.dispatchEvent(new window.CustomEvent('change', { detail: { checked: true }, bubbles: true }));
  for (let i = 0; i < 4; i += 1) await flush();
  assert.ok(calls.some((c) => c.kind === 'addonToggleRequest' && c.payload.enabled === true));
  assert.match(card.querySelector('.a-status').textContent, /włączony/);
  assert.ok(card.querySelector('.a-status').classList.contains('on'));
  assert.ok(!card.classList.contains('disabled'));
  assert.notEqual(card.querySelector('.a-foot-note').textContent, notLoaded, 'the "not loaded" note is gone');
  AddonsScreen.unmount();
});
