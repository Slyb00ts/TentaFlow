// =============================================================================
// File: modules/addons/uninstall-dialog.test.js
// Description: The uninstall dialog against a stubbed transport: it renders
// the teardown plan (removed vs kept paths with sizes, dependents), keeps the
// danger button locked until the instance name is retyped exactly, and only
// then sends AddonUninstallRequest and closes. Runs under happy-dom with the
// `/js/` resolver hook.
// =============================================================================

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { register } from 'node:module';
import { pathToFileURL, fileURLToPath } from 'node:url';
import { dirname, resolve as pathResolve } from 'node:path';
import { readFileSync } from 'node:fs';

const here = fileURLToPath(import.meta.url);
const WWW_ROOT = pathResolve(dirname(here), '..', '..', '..');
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
// Locale files come from disk so the dialog renders real strings (the
// dependents line interpolates names into the translation); every other
// fetch (component stylesheets) answers empty.
globalThis.fetch = (url) => {
  const m = /^\/i18n\/(\w+)\.json$/.exec(String(url));
  if (m) {
    const text = readFileSync(pathResolve(WWW_ROOT, 'i18n', `${m[1]}.json`), 'utf8');
    return Promise.resolve({ ok: true, status: 200, json: () => Promise.resolve(JSON.parse(text)), text: () => Promise.resolve(text) });
  }
  return Promise.resolve({ ok: true, text: () => Promise.resolve('') });
};
// i18n persists the chosen language; Node has no Web Storage.
if (typeof globalThis.localStorage === 'undefined') {
  const store = new Map();
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => store.set(k, String(v)),
    removeItem: (k) => store.delete(k),
  };
}
// codec.js starts a WASM fetch at import time that rejects under Node; the
// dialog under test never touches the codec because the transport is stubbed.
globalThis.addEventListener?.('unhandledrejection', (e) => e.preventDefault?.());
process.on('unhandledRejection', () => {});

const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { I18n } = await import('../../i18n.js');
const { openUninstallDialog } = await import('./uninstall-dialog.js');
await import('../../protocol/codec.js').then((m) => m.codecReady).catch(() => {});
ApiBinary.one = () => Promise.resolve({});
ApiBinary.action = () => Promise.resolve({});
// The default language is already 'en' (a no-op for setLanguage), so load
// Polish: the assertions only look at interpolated names and paths.
await I18n.setLanguage('pl');

const flush = () => new Promise((r) => setTimeout(r, 0));
const click = (el) => el.dispatchEvent(new window.MouseEvent('click', { bubbles: true, composed: true }));

const calls = [];
function stubTransport(fixtures) {
  const answer = (kind, payload) => {
    calls.push({ kind, payload });
    if (!(kind in fixtures)) return Promise.reject(new Error(`unexpected request ${kind}`));
    const f = fixtures[kind];
    return Promise.resolve(typeof f === 'function' ? f(payload) : f);
  };
  ApiBinary.one = answer;
  ApiBinary.action = answer;
}

const plan = {
  addonId: 'tentanas-0a1b2c3d',
  displayName: 'TentaNas',
  entries: [
    { path: '/var/lib/tentaflow/orgs/default/addons/tentanas-0a1b2c3d', kind: 'tentanas_data_dir', description: 'instance data directory', removed: true, sizeBytes: 3 * 1024 * 1024 },
    { path: '/usr/local/libexec/tentanas-helper', kind: 'tentanas_helper', description: 'privilege helper', removed: false, sizeBytes: 2048 },
  ],
  dependents: [{ addonId: 'backup-11111111', displayName: 'Backup', optional: false }],
};

function open(fixtures, onDone) {
  calls.length = 0;
  document.body.innerHTML = '';
  const win = openUninstallDialog({ addonId: plan.addonId, displayName: 'TentaNas', onDone });
  return win;
}

function confirmButton(win) {
  return win.querySelector('tf-button[data-action="confirm"]');
}

test('the confirm button stays locked until the exact instance name is typed', async () => {
  stubTransport({ addonTeardownPlanRequest: plan, addonUninstallRequest: { ok: true } });
  const win = open();
  await flush();
  const btn = confirmButton(win);
  assert.ok(btn.hasAttribute('disabled'), 'locked before typing');

  const input = win.querySelector('#uninstall-retype');
  input.value = 'Tenta';
  input.dispatchEvent(new window.CustomEvent('input'));
  assert.ok(btn.hasAttribute('disabled'), 'partial name keeps it locked');

  // A confirm action while locked must not reach the backend.
  win.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  await flush();
  assert.ok(!calls.some((c) => c.kind === 'addonUninstallRequest'), 'no uninstall while locked');

  input.value = 'TentaNas';
  input.dispatchEvent(new window.CustomEvent('input'));
  assert.ok(!btn.hasAttribute('disabled'), 'exact name unlocks');
  win.remove();
});

// ----- MAJOR 22 (n18a): the uninstall reaches every node, each on its own row -----

const HELIOS = 'a'.repeat(64);
const ATLAS = 'b'.repeat(64);
const ORION = 'c'.repeat(64);
const TABBIE = 'd'.repeat(64);

const fleetPlan = {
  ...plan,
  privilege: 'helper',
  backupFile: 'app-backups/tentanas-helios-….json',
  nodes: [
    { nodeId: HELIOS, name: 'helios', local: true, online: true, status: 'ready', lastKnown: true, lastBlocks: [] },
    { nodeId: ATLAS, name: 'atlas', local: false, online: true, status: 'ready', lastKnown: true, lastBlocks: [] },
    { nodeId: ORION, name: '', local: false, online: false, status: 'ready', lastKnown: true, lastBlocks: [] },
    { nodeId: TABBIE, name: 'tabbie', local: false, online: true, status: 'unsupported' },
  ],
};
const atlasPlan = {
  ...plan,
  privilege: 'password',
  backupFile: 'app-backups/tentanas-atlas-….json',
  entries: [
    { path: '/etc/samba/tentanas.conf', kind: 'tentanas_smb_config', description: 'smb', removed: true, sizeBytes: 0, countVars: { n: 2 } },
  ],
  nodes: [],
};

const fleetCalls = [];
function stubFleet(answers) {
  fleetCalls.length = 0;
  const answer = (kind, payload, options) => {
    fleetCalls.push({ kind, payload, target: options?.targetNodeId || null });
    const f = answers[kind];
    if (!f) return Promise.reject(new Error(`unexpected request ${kind}`));
    return Promise.resolve().then(() => (typeof f === 'function' ? f(payload, options?.targetNodeId || null) : f));
  };
  ApiBinary.one = answer;
  ApiBinary.action = answer;
}

const rowOf = (win, id) => [...win.querySelectorAll('tr[data-node]')].find((tr) => tr.dataset.node === id);

// ----- wave 9b round 2 --------------------------------------------------------

async function openFleet(answers) {
  stubFleet(answers);
  document.body.innerHTML = '';
  const win = openUninstallDialog({ addonId: plan.addonId, displayName: 'TentaNas' });
  await flush(); await flush();
  const input = win.querySelector('#uninstall-retype');
  input.value = 'TentaNas';
  input.dispatchEvent(new window.CustomEvent('input'));
  return win;
}

const locked = (win) => win.querySelector('tf-button[data-action="confirm"]').hasAttribute('disabled');

// ----- wave 9b round 3 --------------------------------------------------------

async function armedThenStopped(extra, stop) {
  const win = await openFleet({
    addonTeardownPlanRequest: (_p, target) => (target === ATLAS ? atlasPlan : { ...fleetPlan, privilege: 'password' }),
    addonTeardownArmRequest: { addonId: plan.addonId, armedUntil: '' },
    addonTeardownDisarmRequest: { addonId: plan.addonId, armedUntil: '' },
    ...extra,
  });
  await flush();
  rowOf(win, ATLAS).querySelector('[data-role="password"]').value = 'test-secret-not-real';
  await stop(win);
  for (let i = 0; i < 8; i += 1) await flush();
  return win;
}

const disarmed = () => fleetCalls.filter((c) => c.kind === 'addonTeardownDisarmRequest').map((c) => c.target);

test('MAJOR B: the passwords already handed out are taken back when another node refuses its own', async () => {
  let n = 0;
  const win = await armedThenStopped({
    addonTeardownArmRequest: () => { n += 1; if (n === 2) throw Object.assign(new Error('refusal:teardown_password_rejected'), { code: 'PolicyDenied' }); return {}; },
  }, async (w) => {
    rowOf(w, HELIOS).querySelector('[data-role="password"]').value = 'wrong';
    w.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
  });
  assert.ok(!fleetCalls.some((c) => c.kind === 'addonUninstallRequest'));
  assert.equal(disarmed().length, 1, 'the node that accepted its password is disarmed');
  win.remove();
});

test('MAJOR B: closing the dialog while a password is being handed out uninstalls nothing and takes it back', async () => {
  let release;
  const gate = new Promise((r) => { release = r; });
  const win = await armedThenStopped({
    addonTeardownArmRequest: () => gate.then(() => ({})),
    addonUninstallRequest: { ok: true },
  }, async (w) => {
    w.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'confirm' }, cancelable: true }));
    await flush();
    w.dispatchEvent(new window.CustomEvent('action', { detail: { action: 'cancel' }, cancelable: true }));
    release();
  });
  assert.ok(!fleetCalls.some((c) => c.kind === 'addonUninstallRequest'), 'nothing uninstalled');
  assert.deepEqual(disarmed(), [ATLAS], 'the password handed out is taken back');
  win.remove();
});

// ----- wave 11: backlog minors ------------------------------------------------

