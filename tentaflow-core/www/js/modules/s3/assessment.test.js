// ===== File: modules/s3/assessment.test.js - the decision of the data catalogue beside the very version it is about =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { closeScreen, createStore, openScreen, page, quiet, refresh, right, role } from './_fake-store.js';

const { Router } = await import('../../router.js');
const { showAsset } = await import('../governance/catalog.js');
const KEY = 'biuro/wniosek.txt';
/** A decision links to the task that made it, as it does in the catalogue. */
const decided = (status) => ({ status, categories: [], taskId: 'task', reason: '', createdAt: '2026-12-22T10:00:00Z' });
const version = (assetId, number, sourceVersion, status) => ({ versionId: `${assetId}-${number}`, sourceVersion, assessments: status ? [decided(status)] : [] });
const asset = (assetId, nativeId, removedAt, versions) => ({
  assetId, namespaceId: 'id-b', nativeId: `${nativeId}/${KEY}`, removedAt, versions,
  versionId: versions[0].versionId, sourceVersion: versions[0].sourceVersion, status: versions[0].assessments[0]?.status ?? 'pending',
});
after(closeScreen);

/** Two writes of one file, its deletion, and two writes of another file under the same name. */
function written(assets) {
  const store = createStore({ assets });
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'one');
  store.put('b', KEY, 'two');
  store.mark('b', KEY);
  store.put('b', KEY, 'three');
  store.put('b', KEY, 'four');
  return store.files('b', KEY).filter((v) => !v.marker).reverse();
}

test('a previous version carries its own decision, never the one of the file that is there now', async (context) => {
  const opened = [];
  context.mock.method(Router, 'navigate', async (...to) => { opened.push(to); });
  const assets = [];
  const [one, two, three, four] = written(assets);
  assets.push(
    asset('old', two.object, '2026-12-22T10:00:00Z', [version('old', 2, two.write), version('old', 1, one.write, 'detected')]),
    // The third write was gone before the catalogue looked.
    asset('new', four.object, null, [version('new', 1, four.write, 'not_detected')]),
  );
  const shown = async (v) => {
    await openScreen({ bucket: 'b', key: KEY, version: v.versionId });
    const card = role('assessment');
    card.querySelector('tf-button')?.click();
    return [card.querySelector('tf-chip').textContent.trim(), /Tej wersji nie oceniono/.test(card.textContent), opened.splice(0).map(([, to]) => to.versionId)];
  };
  assert.deepEqual(await shown(one), ['Wykryto dane osobowe', false, ['old-1']]);
  assert.deepEqual(await shown(two), ['Brak oceny', true, ['old-2']]);
  assert.deepEqual(await shown(three), ['Brak oceny', true, []]);
  assert.deepEqual(await shown(four), ['Nie wykryto danych osobowych', false, ['new-1']]);

  written(null);
  await openScreen({ bucket: 'b', key: KEY, version: one.versionId });
  assert.equal(role('assessment'), null, 'nobody without the right learns that there is a decision');
});

/** Where the buttons of the catalogue's card lead, by the number of the version; `now` is the one in the heading. */
async function card(entry, opened, before = async () => {}) {
  const host = document.createElement('div');
  document.body.append(host);
  const rows = entry.versions.map((v, i) => ({ ...v, versionNumber: entry.versions.length - i, digest: '', createdAt: '2026-12-22T10:00:00Z' }));
  const view = {
    host, state: { id: entry.assetId }, can: () => false, entitle() {}, signal: { aborted: false },
    send: async (action, { offset }) => (action === 'GetAsset'
      ? { asset: { ...entry, kind: 's3_object', name: 'wniosek.txt', categories: [], versionNumber: rows.length }, versions: rows.slice(offset, offset + 20), people: [], total: rows.length } : { rows: [] }),
  };
  await showAsset(view);
  await quiet();
  await before(view);
  const to = async (button) => {
    if (!button) return null;
    button.click();
    await quiet();
    return opened.pop()[1];
  };
  const links = { text: host.textContent, buttons: host.querySelectorAll('[data-action="origin"], [data-action="open-version"]').length, now: await to(host.querySelector('[data-action="origin"]')) };
  for (const section of host.querySelectorAll('.dg-version')) links[section.dataset.number] = await to(section.querySelector('[data-action="open-version"]'));
  host.remove();
  return links;
}

test('the catalogue opens the version it shows, and never another one in its place', async (context) => {
  const opened = [];
  context.mock.method(Router, 'navigate', async (...to) => { opened.push(to); });
  const [one, two, three, four] = written([]);
  const old = asset('old', one.object, '2026-12-22T10:00:00Z', [version('old', 2, two.write), version('old', 1, one.write)]);
  const now = asset('new', four.object, null, [version('new', 2, four.write), version('new', 1, three.write)]);
  const open = async (params) => { await openScreen(params); return page(); };

  const removed = await card(old, opened);
  assert.equal(removed.now, null);
  assert.match(removed.text, /Brak oceny/);
  assert.doesNotMatch(removed.text, /Oczekuje/);
  const there = await card(now, opened);
  assert.match(there.text, /Oczekuje/, 'a file that is there still waits for its decision');
  // The contents are as long as their names: 3, 3, 5 and 4 bytes.
  assert.match(await open(removed[1]), /poprzednia wersja.* 3 B/);
  assert.match(await open(there[1]), /poprzednia wersja.* 5 B/);
  const current = await open(there.now);
  assert.match(current, / 4 B/);
  assert.doesNotMatch(current, /poprzednia wersja/);
  assert.equal(there[2], null, 'the heading opens the current one');
});

test('the catalogue offers only the versions the storage lets this reader open', async (context) => {
  const opened = [];
  const logged = [];
  context.mock.method(Router, 'navigate', async (...to) => { opened.push(to); });
  context.mock.method(console, 'warn', (...line) => { if (/governance/.test(line[0])) logged.push(line.slice(1)); });
  const store = createStore();
  const bucket = store.bucket('b', { versioning: 'enabled' });
  const [one, two] = [store.put('b', KEY, 'one'), store.put('b', KEY, 'two')];
  const file = asset('a', one.object, null, [version('a', 2, two.write, 'detected'), version('a', 1, one.write, 'not_detected')]);
  const offered = async (before) => { const { now, 1: former } = await card(file, opened, before); return [now?.write, former?.write]; };

  assert.deepEqual(await offered(), [two.write, one.write]);
  assert.deepEqual(store.asked('s3ObjectOpenableRequest').map((q) => q.sourceVersions), [[two.write, one.write]], 'one question for the whole page');
  bucket.currentOnly = true;
  assert.deepEqual(await offered(), [two.write, undefined]);
  bucket.currentOnly = false;
  const withdrawn = async (view) => { bucket.rights.read = right(false); view.reread(); await quiet(); };
  assert.deepEqual(await offered(withdrawn), [undefined, undefined]);
  assert.deepEqual(logged, [], 'a reader without the right is no fault');

  bucket.rights.read = right(true);
  store.refuseNext('s3ObjectOpenableRequest', { code: 'internal', params: { key: KEY } });
  assert.deepEqual(await offered(), [undefined, undefined], 'no answer is no permission');
  await card({ ...file, sourceVersion: null }, opened);
  assert.equal(logged.length, 2);
  assert.match(logged[0].join(' '), /internal/);
  assert.match(logged[1].join(' '), /source_versions\.0: expected a string/);
  assert.doesNotMatch(JSON.stringify(logged), new RegExp([KEY, one.write, two.write, 'id-b'].join('|')));
});

test('a version loaded later opens too, and a page read again offers each one once', async (context) => {
  const opened = [];
  context.mock.method(Router, 'navigate', async (...to) => { opened.push(to); });
  const store = createStore();
  store.bucket('b', { versioning: 'enabled' });
  const written = Array.from({ length: 22 }, (_, i) => store.put('b', KEY, String(i)));
  const file = asset('a', written[0].object, null, written.map((v, i) => version('a', i + 1, v.write, 'detected')).reverse());
  const links = await card(file, opened, async (view) => {
    view.host.querySelector('.dg-card > [data-action="more"]').click();
    await quiet();
    view.reread();
    await quiet();
  });
  assert.equal(links.buttons, 22);
  assert.equal(links.now.write, written[21].write);
  assert.equal(links[22], null);
  for (let number = 1; number < 22; number += 1) assert.equal(links[number].write, written[number - 1].write);
});

test('a version that is gone leads to no other file, also when the page is open already', async (context) => {
  context.mock.method(Router, 'navigate', async () => {});
  const store = createStore({ assets: [] });
  store.bucket('b');
  const first = store.put('b', KEY, 'one');
  const link = { bucket: 'b', key: KEY, write: first.write };
  await openScreen(link);
  assert.match(page(), / 3 B/);
  store.put('b', KEY, 'other content');
  await refresh();
  assert.match(page(), /Tej wersji pliku już nie ma/);
  assert.doesNotMatch(page(), /13 B/);
  await openScreen(link);
  assert.match(page(), /Tej wersji pliku już nie ma/);
  assert.doesNotMatch(page(), /13 B/);
});
