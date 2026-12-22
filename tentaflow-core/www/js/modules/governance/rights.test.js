// ============ File: rights.test.js - An open register must not keep on the screen what its reader may no longer see. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

globalThis.MutationObserver = window.MutationObserver;
globalThis.ResizeObserver = window.ResizeObserver;
// A message stays on the screen for seconds; the process does not wait for it.
const { setTimeout: start } = globalThis;
globalThis.setTimeout = (work, ms, ...rest) => {
  const timer = start(work, ms, ...rest);
  return ms > 1000 ? timer.unref() : timer;
};

const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const lifecycle = [];
let push;
ApiBinary.client = async () => ({ addUnsolicitedListener: (listener) => { push = listener; } });
ApiBinary.onLifecycle = (listener) => lifecycle.push(listener);

const { Router } = await import('/js/router.js');
const { ProtectionScreen } = await import('./index.js');
Router.register('data-protection', ProtectionScreen);
Router.register('apps-home', { render: () => '' });

const read = 'compliance.activities.read';
const write = 'compliance.activities.write';
const jobs = 'compliance.jobs.read';
const legal = 'legal.read';
let me;
ApiBinary.one = async (kind) => {
  assert.equal(kind, 'authMeRequest');
  return structuredClone(me);
};
const row = {
  entry: { kind: 'activity', entryId: 'entry', revision: 1, title: 'Payroll', description: 'Secret purpose', status: 'draft', ownerId: null, assetIds: [], details: {} },
  owner: null, writableHere: true, createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z',
};
let place = [];
let asked = 0;
ApiBinary.action = async (kind, { orgId, action }) => {
  if (!me.orgPermissions.includes(read) || orgId !== me.orgId) throw new Error('permission required');
  if (action === 'AssetLabels') {
    asked += 1;
    const asset = { assetId: 'asset', name: 'wages.csv', kind: 'project_file', place, updatedAt: '2026-01-01T00:00:00Z', removed: false };
    return { orgId, result: { Labels: { assets: [asset] } } };
  }
  const result = { GetRecord: { Record: { row, history: [], people: [], total: 0 } }, ListRecords: { Records: { rows: [row], total: 1 } } }[action];
  return { orgId, result };
};

const settle = async () => { for (let i = 0; i < 5; i += 1) await new Promise((done) => { setTimeout(done, 0); }); };
/// The server's word about the session, sent without being asked for.
async function tell(orgPermissions, orgId = 'org') {
  me = { orgId, orgPermissions, username: 'reader' };
  push({ body: { _variant: 'AuthMeResponseBody', ...me } });
  await settle();
}
async function open(orgPermissions, params) {
  document.body.innerHTML = '<main id="main"></main>';
  me = { orgId: 'org', orgPermissions, username: 'reader' };
  await Router.navigate('data-protection', { orgId: 'org', ...params });
  await settle();
}
const page = () => document.getElementById('main').innerHTML;
const tabs = () => [...document.querySelectorAll('tf-tab')].map((tab) => tab.id);
function type(text) {
  const field = document.querySelector('[data-field="title"]');
  field.value = text;
  field.dispatchEvent(new Event('input', { bubbles: true }));
  return field;
}

test('a withdrawn right clears the open record at once', async () => {
  await open([read, legal], { tab: 'activity', entryId: 'entry' });
  assert.match(page(), /Secret purpose/);
  await tell([legal]);
  assert.doesNotMatch(page(), /Payroll|Secret purpose/);
  assert.deepEqual(tabs(), ['dg-legal']);
  // Given back, the record returns without a reload.
  await tell([read, legal]);
  assert.match(page(), /Secret purpose/);
});

test('a form closes with the right it needs and outlives any other change', async () => {
  await open([read, write], { tab: 'activity', entryId: 'entry' });
  document.querySelector('[data-action="edit"]').click();
  await settle();
  const field = type('Unsaved');
  await tell([read, write, jobs]);
  await tell([read, write, 'compliance.links.read']);
  assert.equal(document.querySelector('[data-field="title"]'), field);
  assert.equal(field.value, 'Unsaved');
  assert.ok(document.querySelector('[data-action="follow-rights"]'));
  await tell([read, 'compliance.links.read']);
  assert.equal(document.querySelector('[data-editing]'), null);
  assert.match(page(), /Secret purpose/);
});

test('another organization leaves nothing of the previous one', async () => {
  await open([read], { tab: 'activity' });
  assert.match(document.querySelector('[data-results]').innerHTML, /tf-table/);
  await tell([read], 'other');
  assert.equal(document.querySelector('[data-results]'), null);
});

test('a place closed to the reader leaves the open record, though no right of the organization changed', async () => {
  place = ['Payroll office'];
  row.entry.assetIds = ['asset'];
  const rights = [read, 'compliance.links.read', 'compliance.catalog.read'];
  await open(rights, { tab: 'activity', entryId: 'entry' });
  assert.match(page(), /Payroll office/);
  const before = asked;
  const drawn = document.querySelector('[data-content]').firstElementChild;
  place = [];
  // Sent when the members of a project change, and the other for a right inside an application.
  await tell(rights);
  push({ body: { _variant: 'AddonPermissionChangedEventBody', addonId: 'projekty' } });
  await new Promise((done) => { setTimeout(done, 350); });
  assert.doesNotMatch(page(), /Payroll office/);
  assert.match(page(), /wages\.csv/);
  assert.equal(asked - before, 1, 'changes made together are followed by one reading');
  assert.equal(document.querySelector('[data-content]').firstElementChild, drawn);
  row.entry.assetIds = [];
});

test('a change missed while the connection was down is made up for', async () => {
  await open([read, legal], { tab: 'activity', entryId: 'entry' });
  me = { ...me, orgPermissions: [legal] };
  for (const type of ['disconnected', 'open']) for (const listener of lifecycle) listener({ type });
  await settle();
  assert.doesNotMatch(page(), /Secret purpose/);
});
