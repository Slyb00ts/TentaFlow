// ===== File: modules/s3/lost-access.test.js - rights taken away and given back while a view of the store is open =====

import { test, after, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import { button, click, closeScreen, createStore, openScreen, page, quiet, refresh, right, said, toasts, top, type } from './_fake-store.js';

const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
let push;
ApiBinary.client = async () => ({ addUnsolicitedListener: (listener) => { push = listener; } });

const KEY = 'raporty/wynik.txt';
const RIGHTS = ['read', 'write', 'delete', 'purge', 'protect', 'settings', 'bypass_governance', 'remove_legal_hold'];
const DENIED = /Nie masz do tego prawa/;
const readsOnly = (read) => ({ ...Object.fromEntries(RIGHTS.map((r) => [r, right(false)])), read });
const root = () => document.getElementById('s3-root');
const acts = () => [...root().querySelectorAll('[data-act]')].map((b) => b.dataset.act);
// Told as yes or no: a failed assertion would print the whole document with a window.
const windowOpen = () => Boolean(top());
const offers = () => ['download', 'link', 'show-text'].filter((act) => acts().includes(act));
let store;
let bucket;
let former;
let current;

/** Two versions of a file with what the data catalogue says of them, for a person who may read the bucket and no more. */
beforeEach(() => {
  const assets = [];
  store = createStore({ admin: false, directory: false, assets });
  bucket = store.bucket('b', { versioning: 'enabled', rights: readsOnly(right(true)) });
  former = store.put('b', KEY, 'secret one');
  current = store.put('b', KEY, 'secret two');
  const versions = [current, former].map((v) => ({ versionId: v.write, sourceVersion: v.write, assessments: [{ status: 'detected', categories: [], taskId: 't', reason: '', createdAt: '2026-12-22T10:00:00Z' }] }));
  assets.push({ assetId: 'a', namespaceId: 'id-b', nativeId: `${current.object}/${KEY}`, removedAt: null, versionId: current.write, sourceVersion: current.write, status: 'detected', versions });
});
after(closeScreen);

/** The storage behind the links gives every file as it was written. */
function served(context) {
  const answer = globalThis.fetch;
  context.mock.method(globalThis, 'fetch', async (url, init) => {
    if (!String(url).startsWith('https://s3.example')) return answer(url, init);
    const { pathname, searchParams } = new URL(url);
    const all = store.files('b', pathname.slice(3));
    const v = all.find((x) => x.versionId === searchParams.get('versionId')) || all[0];
    return new Response(`secret ${v.versionId}`, { headers: { ETag: `"${v.etag}"` } });
  });
}
/** A file by its name, an older version of it, and the content the data catalogue leads to. */
const ways = () => [[{ bucket: 'b', key: KEY }, ['download', 'link', 'show-text']], [{ bucket: 'b', key: KEY, version: former.versionId }, ['download', 'show-text']],
  [{ bucket: 'b', key: KEY, write: current.write }, ['download', 'link', 'show-text']]];

test('a right given while the refusal is on the screen comes with one press of "Spróbuj ponownie"', async () => {
  for (const [way, all] of ways()) {
    bucket.rights.read = right(false);
    await openScreen(way);
    assert.match(page(), DENIED);
    const before = store.log.length;
    await refresh();
    assert.equal(store.log.length, before, 'a refused view asks nothing by itself');
    bucket.rights.read = right(true);
    const asks = () => ['s3BucketRightsRequest', 'authMeRequest'].map((kind) => store.asked(kind).length);
    const asked = asks();
    await click('retry');
    assert.deepEqual(offers(), all);
    assert.match(page(), /Ewa Lis/);
    assert.deepEqual(asks(), asked.map((n) => n + 1));
  }
});

test('a right taken away leaves of a file what its link alone would show', async (context) => {
  served(context);
  for (let i = 0; i < 101; i += 1) former = store.put('b', KEY, `older ${i}`);
  current = store.put('b', KEY, 'secret two');
  for (const [way] of ways()) {
    bucket.rights.read = right(true);
    await openScreen(way);
    if (button('more-versions')) await click('more-versions');
    await click('show-text');
    assert.match(page(), /secret/);
    if (button('link')) await click('link');
    bucket.rights.read = right(false);
    await refresh();
    await quiet();
    assert.equal(windowOpen(), false, 'a window with a link does not outlive the right to it');
    const left = page();
    assert.match(left, DENIED);
    assert.deepEqual(acts(), ['retry']);
    await openScreen(way);
    assert.equal(left, page());
  }
});

test('one right of several takes only its own buttons, and a press that is refused does not wait for the next look', async () => {
  bucket.rights.write = right(true);
  await openScreen({ bucket: 'b', key: KEY, version: former.versionId });
  const writes = () => ['restore', 'tags'].filter((act) => acts().includes(act));
  assert.deepEqual(writes(), ['restore', 'tags']);
  bucket.rights.write = right(false);
  await refresh();
  assert.deepEqual([writes(), offers()], [[], ['download', 'show-text']]);
  bucket.rights.read = right(false);
  store.refuseNext('s3ObjectPresignRequest', { code: 'access_denied', params: {} });
  await click('download');
  assert.match(page(), DENIED);
  assert.deepEqual(acts(), ['retry']);
});

test('who may read one folder keeps the view of it for as long as that right lasts', async () => {
  bucket.rights.read = { ...right(false), folders: ['raporty/'] };
  store.put('b', 'inne/plan.txt', 'x');
  for (const [view, mine] of [[{ bucket: 'b', key: KEY }, /Pobierz/], [{ bucket: 'b', prefix: 'raporty/' }, /wynik\.txt/]]) {
    bucket.rights.read.folders = ['raporty/'];
    await openScreen(view);
    await refresh();
    assert.match(page(), mine);
    assert.doesNotMatch(page(), DENIED);
    bucket.rights.read.folders = ['inne/'];
    await refresh();
    assert.doesNotMatch(page(), view.key ? /Pobierz/ : /wynik\.txt/);
  }
});

test('the files and the settings of a bucket leave the screen with the right to them, and come back with it', async () => {
  await openScreen({ bucket: 'b', prefix: 'raporty/' });
  assert.match(page(), /wynik\.txt/);
  bucket.rights.read = right(false);
  await refresh();
  assert.doesNotMatch(page(), /wynik\.txt/);
  bucket.rights.read = right(true);
  await refresh();
  assert.match(page(), /wynik\.txt/);

  bucket.rights.settings = right(true);
  bucket.config.tags = [{ name: 'pacjent', value: 'tak' }];
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('tags');
  assert.match(said(), /pacjent/);
  bucket.rights.settings = right(false);
  await refresh();
  await quiet();
  assert.equal(windowOpen(), false);
  assert.doesNotMatch(page(), /pacjent|Ochrona/);
});

test('an answer that is only late, or a store that is busy, takes nothing away', async () => {
  await openScreen({ bucket: 'b', key: KEY });
  await click('link');
  for (const code of ['busy', 'node_unreachable', 'not_running']) {
    store.refuseNext('s3ObjectHeadRequest', { code, params: {} });
    await refresh();
    assert.deepEqual(offers(), ['download', 'link', 'show-text'], code);
    assert.equal(windowOpen(), true, code);
  }
});

test('a file that goes by my own deletion does not take the window away before its end', async () => {
  Object.assign(bucket.rights, { delete: right(true), purge: right(true) });
  store.slowPurge = true;
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  await click('purge');
  await type('retype', 'wynik.txt');
  const late = store.hold('s3ObjectPurgeStatusRequest');
  await click('purge');
  await refresh();
  assert.match(said(), /Usuwanie pliku wynik\.txt trwa/);
  await late.release();
  assert.deepEqual(toasts, ['Plik wynik.txt usunięty na stałe.']);
  assert.match(page(), /Nie ma tu jeszcze plików/, 'the folder is open');
});

test('a change of rights that the server tells of is looked at once, however many come together', async () => {
  await openScreen({ bucket: 'b', key: KEY });
  const asked = store.asked('s3ObjectHeadRequest').length;
  const tell = () => push({ body: { _variant: 'AddonPermissionChangedEventBody', addonId: 'i1' } });
  for (let i = 0; i < 5; i += 1) tell();
  await quiet();
  assert.equal(store.asked('s3ObjectHeadRequest').length, asked + 1);
  bucket.rights.read = right(false);
  tell();
  await quiet();
  assert.match(page(), DENIED);
});

test('nothing of the store stays when the session ends or another person signs in', async (context) => {
  served(context);
  // The made-up token is refused a moment later, which ends the session once more: it goes last.
  for (const end of [() => ApiBinary.clearSession(), () => ApiBinary.setJwt('another')]) {
    await openScreen({ bucket: 'b', key: KEY });
    await click('show-text');
    await click('link');
    const before = store.log.length;
    end();
    await quiet();
    assert.equal(root().childElementCount, 0);
    assert.equal(windowOpen(), false);
    await refresh();
    assert.equal(store.log.length, before);
  }
});
