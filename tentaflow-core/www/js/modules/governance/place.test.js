// ============ File: place.test.js - Data sets of one name are told apart by places the server names now, in one question a page. ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

globalThis.MutationObserver ??= window.MutationObserver;
globalThis.ResizeObserver ??= window.ResizeObserver;
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
globalThis.fetch = async (url) => new Response(readFileSync(new URL(`../../..${url}`, import.meta.url)), { headers: { 'Content-Type': 'application/json' } });
localStorage.setItem('tentaflow_lang', 'en');
const { I18n } = await import('/js/i18n.js');
await I18n.init();
await import('/js/components/tf-table.js');
const { told } = await import('./place.js');
const { showList } = await import('./list.js');
const { sourceName } = await import('./widgets.js');

const second = '2026-12-22T12:07:31';
const file = (n, place, updatedAt) => ({ assetId: `asset-${n}`, name: 'request.txt', kind: 'project_file', place, updatedAt, removed: false });
const office = ['Requests office', 'Templates'];
const archive = ['Requests office', 'Archive', '2026/new'];

test('a place comes before a time, and times of one second go to its fraction', async () => {
  const assets = [
    file(1, office, `${second}.100Z`), file(2, archive, `${second}.200Z`),
    file(3, [], `${second}.300Z`), file(4, [], `${second}.400Z`), file(5, [], '2026-12-22T12:07:45Z'),
  ];
  const view = { signal: new AbortController().signal, can: () => true, send: async () => ({ assets }) };
  const notes = (await told(view, assets.map(({ assetId, name }) => ({ value: assetId, label: name })), () => {})).map(({ note }) => note);
  const at = (iso, exact) => `Last change: ${new Date(iso).toLocaleString('en', exact && {
    year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: 'numeric', second: 'numeric', fractionalSecondDigits: 3,
  })}`;
  assert.deepEqual(notes, [
    'Requests office › Templates', 'Requests office › Archive › 2026/new',
    at(assets[2].updatedAt, true), at(assets[3].updatedAt, true), at(assets[4].updatedAt),
  ]);
});

test('messages of a topic are numbered in the words of the reader', () => {
  const read = (count, range) => sourceName({ name: 'receipts', kind: 'bus_records', messages: { count, range } });
  assert.equal(read(1, { partition: 0, first: 3, last: 3 }), 'receipts · partition 0 · no. 3');
  assert.equal(read(4, { partition: 0, first: 0, last: 3 }), 'receipts · partition 0 · 4 messages · no. 0-3');
  assert.equal(read(3, null), 'receipts · 3 messages');
  assert.equal(sourceName({ name: 'receipts', kind: 'bus_records', messages: null }), 'receipts');
});

test('a list of tasks asks once for all its places and forgets one that is refused later', async () => {
  const task = (n) => ({
    taskId: `task-${n}`, actorKind: 'user', actorId: 'u', actorName: 'Anna Nowak', origin: 'chat', operation: 'chat', status: 'completed',
    startedAt: `${second}Z`, finishedAt: `${second}Z`, models: [], calls: 1, checks: 0, retries: 0, attempts: 1, matching: 1, privacy: { personal: 'no' },
  });
  const subject = (n, asset, assets = 1) => ({ taskId: `task-${n}`, assetId: `asset-${asset}`, name: 'request.txt', kind: 'project_file', assets, messages: null });
  let open = true;
  let fails = false;
  const asked = [];
  const answers = {
    ListTasks: () => ({ rows: [task(1), task(2), task(3)], versions: [], total: 3, incomplete: false, subjects: [subject(1, 1, 3), subject(2, 2), subject(3, 1)] }),
    AssetLabels: () => {
      if (fails) throw new Error('no answer');
      return { assets: [file(1, open ? office : [], `${second}Z`), file(2, open ? archive : [], '2026-12-22T12:08:45Z')] };
    },
  };
  document.body.innerHTML = '<main id="main"><div id="actions"></div><div id="host"></div></main>';
  const host = document.getElementById('host');
  const state = { tab: 'jobs', filter: { assetId: 'asset-1' }, names: { assetId: 'request.txt' }, offset: 0 };
  const view = {
    host, state, signal: new AbortController().signal, can: () => true, actions: document.getElementById('actions'),
    send: async (action, fields) => {
      asked.push([action, fields]);
      return structuredClone(answers[action](fields));
    },
  };
  const settle = () => new Promise((done) => { setTimeout(done, 20); });
  const lines = () => [...host.querySelector('tf-table').shadowRoot.querySelectorAll('.dg-subject')].map((line) => line.textContent);
  const chip = () => host.querySelector('[data-active]').textContent;
  await showList(view);
  await settle();
  assert.deepEqual(asked.map(([action]) => action), ['ListTasks', 'AssetLabels']);
  assert.deepEqual(asked[1][1], { assetIds: ['asset-1', 'asset-2'] });
  const [near, far] = [office.join(' › '), archive.join(' › ')];
  assert.deepEqual(lines(), [`request.txt and 2 more · ${near}`, `request.txt · ${far}`, `request.txt · ${near}`]);
  assert.match(chip(), new RegExp(`request\\.txt \\(${near}\\)`));

  open = false;
  view.reread();
  await settle();
  assert.equal(asked.length, 3);
  assert.doesNotMatch(host.innerHTML + lines().join(), /office|Archive/);
  assert.ok(lines().every((line) => line.includes('Last change: ')));
  // The page a reader comes back to is drawn from this state.
  assert.doesNotMatch(JSON.stringify(state), /office|Archive/);

  open = true;
  view.reread();
  await settle();
  assert.match(lines()[0], /office/);
  fails = true;
  view.reread();
  await settle();
  assert.deepEqual(lines(), ['request.txt and 2 more', 'request.txt', 'request.txt']);
});
