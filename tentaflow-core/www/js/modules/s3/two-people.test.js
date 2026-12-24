// ===== File: modules/s3/two-people.test.js - whole screens while somebody else changes the same bucket =====
//
// One test for each finding of the review (PRZEGLAD-S3-7-KONSOLA-A.md) that a
// person would meet on a screen; B15 and the rest of B1 are in `transfers.test.js`.

import { test, after, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, find, go, openRow, openScreen, opened, page, person, quiet, refresh, right, role, said, send, toasts, top, type } from './_fake-store.js';

const KEY = 'raporty/wynik.txt';
const ARN = (login, kind = 'user') => `arn:aws:iam::org-1:${kind}/${login}`;
// Told as yes or no: a failed assertion would print the whole document with a button.
const has = (act) => Boolean(button(act));
const rule = (o) => ({ id: 'r', enabled: true, prefix: '', tags: [], ...o });
let store;
beforeEach(() => { store = createStore(); });
after(closeScreen);
/**
 * Noon of one day, for this test alone, and a store made at that time. Its files are an hour old, so a page that says
 * "today" of them would say a date for the first hour after midnight.
 */
const atNoon = (context) => {
  context.mock.timers.enable({ apis: ['Date'], now: new Date(2026, 11, 18, 12) });
  store = createStore();
};
/** The queue of transfers outlives a screen: the one file a test sends is taken off it, also when the test fails. */
const sendsOne = (context) => context.after(async () => {
  if (has('send-cancel')) await click('send-cancel');
  assert.equal(has('send-cancel'), false, 'nothing is left in the queue for the next test');
});

test('B1: a name taken while a file was on its way is asked about, with whose file it is', async (context) => {
  atNoon(context);
  sendsOne(context);
  store.bucket('b');
  await openScreen({ bucket: 'b', prefix: 'raporty/' });
  assert.match(page(), /Nie ma tu jeszcze plików/);
  const release = store.holdBytes();
  await send({ 'wynik.txt': 'mine' });
  const meanwhile = page();
  store.put('b', KEY, 'theirs, longer');
  await release();
  assert.equal(store.files('b', KEY)[0].by, 'Ewa Lis');
  assert.match(page(), /Taki plik już tu jest \(Ewa Lis, dziś, 11:00, 14 B\)\. Pojawił się, gdy Twój był wysyłany\. Gdy go podmienisz, zniknie na stałe\./);
  assert.match(page(), /wynik\.txt\s*14 B/, 'the list shows the file that came');
  assert.doesNotMatch(page(), /pusty/, 'and the room counts it');
  store.put('b', KEY, 'theirs again');
  await click('send-go');
  assert.equal(store.files('b', KEY)[0].size, 12, 'agreed to one file, not to the next');
  await click('send-go');
  assert.equal(store.files('b', KEY)[0].by, 'Anna');
  assert.doesNotMatch(meanwhile, /Nie ma tu jeszcze plików/, 'no invitation while the first file is being sent');
  assert.match(meanwhile, /Przerwij/);
});

test('a file sent under the name of a deleted one goes in without a question', async (context) => {
  sendsOne(context);
  const b = store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', prefix: 'raporty/' });
  await send({ 'wynik.txt': 'new' });
  assert.doesNotMatch(page(), /Taki plik już tu jest/);
  assert.deepEqual(store.files('b', KEY).map((v) => v.by || 'deleted'), ['Anna', 'Ewa Lis', 'Ewa Lis']);
  assert.equal(b.files.get(KEY).length, 3, 'the older version stays');
});

test('B1: somebody who may only write does not replace a file they cannot see', async (context) => {
  sendsOne(context);
  store.bucket('b', { rights: { read: right(false), settings: right(false) } });
  store.put('b', 'plan.txt', 'theirs');
  await openScreen({ bucket: 'b' });
  await send({ 'plan.txt': 'mine' });
  assert.equal(store.files('b', 'plan.txt')[0].by, 'Ewa Lis');
  assert.match(page(), /Ta nazwa jest już zajęta/);
  assert.equal(has('send-go'), false);
});

test('B2: deleting a file somebody has replaced meanwhile deletes nothing and shows the new one', async () => {
  store.bucket('b');
  store.put('b', KEY, 'mine');
  await openScreen({ bucket: 'b', key: KEY });
  await click('remove');
  await type('retype', 'wynik.txt');
  store.put('b', KEY, 'theirs, longer');
  await click('delete');
  assert.equal(store.files('b', KEY)[0]?.size, 14, 'their file is there');
  assert.equal(Boolean(top()), false);
  assert.match(page(), /Ktoś podmienił albo usunął ten plik/);
  assert.match(page(), /14 B/);
  await click('remove');
  await type('retype', 'wynik.txt');
  await click('delete');
  assert.equal(store.files('b', KEY).length, 0, 'the file that is shown goes');
});

test('B3: a deletion for good takes only the versions that were shown', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'one');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  await click('purge');
  assert.match(said(), /Zniknie na stałe/);
  await type('retype', 'wynik.txt');
  store.put('b', KEY, 'sent meanwhile');
  await click('purge');
  assert.equal(store.files('b', KEY).length, 3, 'nothing went');
  assert.match(said(), /Wersje tego pliku zmieniły się/);
  assert.match(said(), /Zniknie razem z poprzednią wersją/);
  assert.ok(button('purge').hasAttribute('disabled'), 'the new state is agreed to anew');
  await type('retype', 'wynik.txt');
  await click('purge');
  assert.equal(store.files('b', KEY).length, 0);
});

test('B4: the end of a deletion for good says what really went and what stayed', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'held', { hold: true });
  store.put('b', KEY, 'free');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  await click('purge');
  assert.match(said(), /1 wersja zostanie, bo jest blokada prawna/);
  await type('retype', 'wynik.txt');
  await click('purge');
  assert.deepEqual(toasts, [], 'nobody says that the file is gone');
  assert.match(page(), /zniknęła na stałe 1 wersja\. 1 wersja została, bo jest blokada prawna/);

  await click('purge');
  assert.match(said(), /Teraz nic nie zniknie/);
  await type('retype', 'wynik.txt');
  assert.ok(button('purge').hasAttribute('disabled'), 'there is nothing to agree to');
});

test('a file of many versions is looked through under an open window, which can be closed', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  const slow = store.hold('s3ObjectPurgeRequest');
  await click('purge');
  assert.match(said(), /Wczytuję/);
  assert.ok(button('purge').hasAttribute('disabled'));
  await click('cancel');
  assert.equal(Boolean(top()), false);
  await slow.release();
  assert.equal(Boolean(top()), false, 'the late answer opens nothing');
  await click('purge');
  assert.match(said(), /Zniknie na stałe\. .*Aby potwierdzić/);
});

test('a node that does not answer leaves a change in doubt, and a question not', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  const silent = { code: 'node_unreachable', params: { name: 'vm-s3-2', outcome: 'unknown' } };
  store.refuseNext('s3ObjectPurgeRequest', silent);
  await click('purge');
  assert.match(said(), /vm-s3-2 nie odpowiada/);
  assert.doesNotMatch(said(), /Nie wiadomo, czy zmiana doszła/);
  assert.equal(has('purge'), false);
  await click('cancel');
  await click('purge');
  await type('retype', 'wynik.txt');
  store.refuseNext('s3ObjectPurgeRequest', silent);
  await click('purge');
  assert.match(said(), /Nie wiadomo, czy zmiana doszła/);
});

test('a change that takes long says so in its window', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old');
  await openScreen({ bucket: 'b', key: KEY });
  await click('remove');
  const slow = store.hold('s3ObjectDeleteRequest');
  await click('delete');
  await quiet(20);
  assert.match(said(), /To jeszcze trwa/);
  await slow.release();
  assert.equal(Boolean(top()), false);
});

test('B4: one version taken away is not the whole file', async () => {
  store.bucket('b', { versioning: 'enabled' });
  const old = store.put('b', KEY, 'one');
  store.put('b', KEY, 'two');
  await openScreen({ bucket: 'b', key: KEY, version: old.versionId });
  assert.match(page(), /Usuń tę wersję/);
  await click('remove');
  await type('retype', 'wynik.txt');
  await click('purge');
  assert.equal(store.files('b', KEY).length, 1);
  assert.deepEqual(toasts, ['Jedna wersja pliku wynik.txt usunięta na stałe.']);
});

test('B4: a long deletion for good is followed to its end, and one that was lost is not called done', async () => {
  for (const lost of [false, true]) {
    store = createStore();
    store.bucket('b', { versioning: 'enabled' });
    store.put('b', KEY, 'held', { hold: true });
    store.put('b', KEY, 'free');
    store.slowPurge = lost ? 'forgotten' : true;
    store.mark('b', KEY);
    await openScreen({ bucket: 'b', key: KEY });
    await click('purge');
    await type('retype', 'wynik.txt');
    const late = store.hold('s3ObjectPurgeStatusRequest');
    await click('purge');
    assert.match(said(), /Usuwanie pliku wynik\.txt trwa/);
    await late.release();
    if (lost) {
      assert.match(said(), /Nie wiadomo, jak skończyło się/);
      await click('cancel');
    }
    await quiet(20);
    assert.match(page(), lost ? /Nie wiadomo, jak skończyło się usuwanie pliku wynik\.txt/ : /zniknęła na stałe 1 wersja\. 1 wersja została, bo jest blokada prawna/);
    assert.deepEqual(toasts, []);
  }
});

test('B4: a version that stays for want of a right is not called protected', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'held', { hold: true });
  store.put('b', KEY, 'free');
  store.put('b', KEY, 'current', { foreign: true });
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  await click('purge');
  assert.match(said(), /1 wersja zostanie, bo jest blokada prawna\. 1 wersja zostanie\. Nie masz do tego prawa/);
});

test('B4: a long deletion that the server refused at its start took nothing away, and that is said', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'one');
  store.mark('b', KEY);
  store.slowPurge = 'refused';
  await openScreen({ bucket: 'b', key: KEY });
  await click('purge');
  await type('retype', 'wynik.txt');
  const late = store.hold('s3ObjectPurgeStatusRequest');
  await click('purge');
  await late.release();
  assert.match(said(), /więc nic nie usunięto/);
  assert.deepEqual(toasts, []);
});

test('B5: a link and a download lead to the version on the screen', async () => {
  store.bucket('b', { versioning: 'enabled' });
  const seen = store.put('b', KEY, 'one');
  await openScreen({ bucket: 'b', key: KEY });
  store.put('b', KEY, 'two');
  await click('download');
  assert.match(opened.at(-1), new RegExp(`versionId=${seen.versionId}$`));
  await click('link');
  assert.match(role('link').value, new RegExp(`versionId=${seen.versionId}$`));
  assert.match(said(), /Link prowadzi do tej wersji pliku/);
});

test('B5: where no versions are kept the link says what it leads to', async () => {
  store.bucket('b');
  store.put('b', KEY, 'one');
  await openScreen({ bucket: 'b', key: KEY });
  await click('link');
  assert.doesNotMatch(role('link').value, /versionId/);
  assert.match(said(), /Gdy ktoś podmieni ten plik, link poprowadzi do nowego/);
});

test('B6: labels made for one file are never put on the next one', async () => {
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'one', { tags: [{ name: 'stan', value: 'nowy' }] });
  await openScreen({ bucket: 'b', key: KEY });
  await click('tags');
  await type('tag-value', 'sprawdzony');
  store.put('b', KEY, 'two', { tags: [{ name: 'autor', value: 'ewa' }] });
  await refresh();
  await click('save');
  assert.deepEqual(store.files('b', KEY).map((v) => v.tags), [[{ name: 'autor', value: 'ewa' }], [{ name: 'stan', value: 'nowy' }]]);
  assert.match(said(), /Ktoś podmienił albo usunął ten plik/);
});

test('B6: a label both people changed waits for a choice, and nothing is saved over theirs before it', async () => {
  store.bucket('b');
  store.put('b', KEY, 'one', { tags: [{ name: 'stan', value: 'nowy' }] });
  await openScreen({ bucket: 'b', key: KEY });
  await click('tags');
  await type('tag-value', 'sprawdzony');
  store.files('b', KEY)[0].tags = [{ name: 'stan', value: 'odrzucony' }];
  await click('save');
  assert.deepEqual(store.files('b', KEY)[0].tags, [{ name: 'stan', value: 'odrzucony' }]);
  const words = said();
  assert.match(words, /Oboje zmieniliście „Etykieta stan”/);
  assert.match(words, /zmiana innej osoby: odrzucony/);
  assert.match(words, /Twoja zmiana: sprawdzony/);
  assert.doesNotMatch(words, /dołączy do tamtych/);
  assert.doesNotMatch(words, /Po zapisie będzie tak/, 'a label still to be chosen is not promised either way');
  assert.ok(button('save').hasAttribute('disabled'), 'no save before the choice');
  await choose('clash-0', 'mine');
  assert.match(said(), /Po zapisie będzie tak: stan: sprawdzony/);
  await click('save');
  assert.deepEqual(store.files('b', KEY)[0].tags, [{ name: 'stan', value: 'sprawdzony' }]);
});

test('B6: labels changed apart are put together, and the window says whose each one is', async () => {
  store.bucket('b');
  store.put('b', KEY, 'one', { tags: [{ name: 'stan', value: 'nowy' }, { name: 'autor', value: 'jan' }] });
  await openScreen({ bucket: 'b', key: KEY });
  await click('tags');
  await type('tag-value', 'sprawdzony');
  store.files('b', KEY)[0].tags = [{ name: 'stan', value: 'nowy' }];
  await click('save');
  assert.equal(store.files('b', KEY)[0].tags.length, 1, 'nothing was saved yet');
  assert.match(said(), /Usunięta etykieta: autor/);
  assert.match(said(), /Po zapisie będzie tak: stan: sprawdzony/);
  assert.doesNotMatch(said(), /Oboje/);
  await click('save');
  assert.deepEqual(store.files('b', KEY)[0].tags, [{ name: 'stan', value: 'sprawdzony' }], 'the label they took away does not come back');
});

const group = (level) => ['read', 'write', 'admin'].slice(0, level).map((action) => ({ subjectType: 'group', subjectId: 'g1', action, effect: 'allow' }));
const names = [{ subjectType: 'group', subjectId: 'g1', name: 'Radiologia', login: 'radiologia', members: 3, arn: ARN('radiologia', 'group'), inPolicy: [] }];

test('B7: access changed by somebody else is shown, also when the page under the window already knows it', async () => {
  const b = store.bucket('b', { grants: group(1), names });
  await openScreen({ bucket: 'b', section: 'access' });
  b.access.grants = group(3);
  const late = store.hold('s3BucketAccessGetRequest');
  await refresh();
  await openRow('rows', 'Radiologia');
  await late.release();
  await choose('level', 'deny');
  await click('save');
  assert.deepEqual(b.access.grants.map((g) => g.effect), ['allow', 'allow', 'allow'], 'their change was not replaced unseen');
  const words = said();
  assert.match(words, /Ktoś zmienił dostęp, gdy to okno było otwarte/);
  assert.match(words, /Radiologia: pełne prawa, cały bucket/);
  assert.match(words, /Oboje zmieniliście „Radiologia, cały bucket”/);
  assert.match(words, /zmiana innej osoby: pełne prawa/);
  assert.match(words, /Twoja zmiana: zabronione/);
  assert.doesNotMatch(words, /dołączy do tamtych/);
  assert.ok(button('save').hasAttribute('disabled'), 'no save before the choice');
  await choose('clash-0', 'mine');
  assert.match(said(), /Po zapisie będzie tak: Zmieniony dostęp: Radiologia: zabronione, cały bucket \(Twoja zmiana\)/);
  await click('save');
  assert.deepEqual(b.access.grants.map((g) => g.effect), ['deny', 'deny', 'deny']);
});

test('B7: an access somebody took away while it was being changed comes back only if the person chooses so', async () => {
  const b = store.bucket('b', { grants: group(1), names });
  await openScreen({ bucket: 'b', section: 'access' });
  await openRow('rows', 'Radiologia');
  await choose('level', 'write');
  b.access.grants = [];
  await click('save');
  assert.deepEqual(b.access.grants, [], 'nothing came back unseen');
  assert.match(said(), /Odebrany dostęp: Radiologia: czytanie, cały bucket/);
  assert.match(said(), /zmiana innej osoby: bez dostępu/);
  await choose('clash-0', 'theirs');
  await click('save');
  assert.equal(Boolean(top()), false);
  assert.deepEqual(b.access.grants, []);
  assert.match(toasts.at(-1), /Zostaje zmiana innej osoby\. Nic nie zapisano\./);
});

test('B8: a second repair does not take away rules that read again', async () => {
  const b = store.bucket('b', { broken: true });
  await openScreen({ bucket: 'b' });
  await click('repair');
  const theirs = JSON.stringify({ Version: '2012-10-17', Statement: [{ Effect: 'Deny', Principal: { AWS: [ARN('jan')] }, Action: ['s3:*'], Resource: ['arn:aws:s3:::b/tajne/*'] }] });
  b.broken = false;
  b.access.policy = theirs;
  await click('repair-now');
  assert.equal(b.access.policy, theirs);
  assert.match(said(), /już działają, więc nic nie zostało usunięte/);
});

test('B8: the repair cannot be pressed on rules that read', async () => {
  const b = store.bucket('b', { broken: true });
  await openScreen({ bucket: 'b' });
  b.broken = false;
  await click('repair');
  assert.equal(has('repair-now'), false);
  assert.match(said(), /już działają/);
});

test('B9: taking a folder away from somebody leaves the ban that stands beside it', async () => {
  const b = store.bucket('b', { names: [{ subjectType: 'user', subjectId: 'u5', name: 'Jan Nowak', login: 'jan', members: null, arn: ARN('jan'), inPolicy: [ARN('jan')] }] });
  const who = { Principal: { AWS: [ARN('jan')] } };
  const ban = { Effect: 'Deny', ...who, Action: ['s3:DeleteObject'], Resource: ['arn:aws:s3:::b/badania/*'] };
  const read = ['s3:GetObject', 's3:GetObjectVersion', 's3:GetObjectAttributes', 's3:GetObjectTagging', 's3:GetObjectRetention', 's3:GetObjectLegalHold'];
  b.access.policy = JSON.stringify({ Version: '2012-10-17', Statement: [{ Effect: 'Allow', ...who, Action: read, Resource: ['arn:aws:s3:::b/badania/*'] }, ban] });
  await openScreen({ bucket: 'b', section: 'access' });
  await openRow('rows', 'czytanie');
  const words = said();
  await click('remove');
  assert.deepEqual(JSON.parse(b.access.policy || '{"Statement":[]}').Statement, [ban]);
  assert.match(words, /Odbierz ten dostęp/);
  assert.match(words, /nadal mieć dostęp przez grupę/);
});

test('B10: access is given to the very folder that was typed, and the window shows which it is', async () => {
  store = createStore({ users: [person('u5', 'Jan Nowak', 'jan')] });
  const b = store.bucket('b');
  await openScreen({ bucket: 'b', section: 'access' });
  await click('add');
  await find('subject', 'now', 'Jan Nowak');
  await choose('place', 'folder');
  await type('folder', '/foo/');
  const words = said();
  await click('save');
  assert.deepEqual(JSON.parse(b.access.policy).Statement.flatMap((s) => s.Condition?.StringLike['s3:prefix'] || s.Resource), ['arn:aws:s3:::b//foo/*', '/foo/*']);
  assert.match(words, /Zapisze się dokładnie tak: „\/foo\/”/);
});

test('B11: a key limited to folders of one bucket says beside the other that it opens it whole', async () => {
  store.bucket('lab');
  store.bucket('wyniki');
  await openScreen({ tab: 'keys' });
  await click('new-key');
  await type('name', 'orthanc');
  const list = role('buckets');
  list.value = ['lab', 'wyniki'];
  list.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value: ['lab', 'wyniki'] } }));
  await quiet(2);
  const limit = (name) => top().querySelector(`[data-bucket="${name}"]`);
  assert.ok(limit('lab'), 'the form says what the key gets of the bucket lab');
  assert.match(said(limit('lab')), /Cały bucket/);
  await choose(limit('wyniki').querySelector('[data-role="limit"]'), 'some');
  assert.ok(button('make').hasAttribute('disabled'), 'a limit without a folder is not a limit yet');
  await type(limit('wyniki').querySelector('[data-role="limit-folder"]'), ' his');
  assert.match(said(limit('wyniki')), /Zapisze się dokładnie tak: „ his\/”/);
  assert.match(said(limit('lab')), /Cały bucket/);
  await click('make');
  assert.deepEqual(store.asked('s3KeyCreateRequest')[0].spec.scope.prefixes, ['lab/', 'wyniki/ his/']);
});

const cleanup = [rule({ noncurrentDays: 30, expireDays: 10 })];

test('B12: days kept for old versions are saved on the rules that are there, not on remembered ones', async () => {
  const b = store.bucket('b', { versioning: 'enabled', cleanup });
  await openScreen({ bucket: 'b', section: 'protection' });
  await type('days', '40');
  await click('save-protection');
  b.config.cleanup = [rule({ noncurrentDays: 40 })];
  await go('bucket=b&section=settings');
  await go('bucket=b&section=protection');
  await type('days', '50');
  await click('save-protection');
  assert.deepEqual(b.config.cleanup.map((r) => [r.noncurrentDays, r.expireDays ?? null]), [[50, null]], 'the deletion of files they switched off stays off');
});

test('B12: rules changed while the form was open are shown first and joined after', async () => {
  const b = store.bucket('b', { versioning: 'enabled', cleanup });
  await openScreen({ bucket: 'b', section: 'protection' });
  await type('days', '50');
  b.config.cleanup = [rule({ noncurrentDays: 30 })];
  await click('save-protection');
  assert.equal(b.config.cleanup[0].noncurrentDays, 30);
  assert.match(page(), /Termin usuwania gotowych plików: nigdy, przedtem: 10 dni/);
  assert.match(page(), /Po zapisie będzie tak: .*Jak długo zostają stare wersje: 50 dni \(Twoja zmiana\)/);
  assert.equal(role('days').value, '50', 'what was typed stays');
  await click('save-protection');
  assert.deepEqual(b.config.cleanup.map((r) => [r.noncurrentDays, r.expireDays ?? null]), [[50, null]]);
});

test('B12: the cleanup window shows what was changed under it and adds to it', async () => {
  const b = store.bucket('b', { cleanup: [rule({ abortUploadsDays: 7, expireDays: 10 })] });
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('cleanup');
  await type('abortUploadsDays', '3');
  b.config.cleanup = [rule({ abortUploadsDays: 7 })];
  await refresh();
  await click('save');
  assert.equal(b.config.cleanup[0].abortUploadsDays, 7);
  assert.match(said(), /Termin usuwania gotowych plików: nigdy, przedtem: 10 dni/);
  assert.match(said(), /Niedokończone wysyłki: usuwane po 3 dniach \(Twoja zmiana\)/);
  assert.match(said(), /Gotowe pliki: nie są usuwane \(zmiana innej osoby\)/);
  await click('save');
  assert.deepEqual(b.config.cleanup.map((r) => [r.abortUploadsDays, r.expireDays ?? null]), [[3, null]]);
});

test('B12: a cleanup field both people changed shows both values, and choosing theirs saves nothing', async () => {
  const b = store.bucket('b', { cleanup: [rule({ expireDays: 10 })] });
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('cleanup');
  await type('expireDays', '20');
  b.config.cleanup = [rule({ expireDays: 30 })];
  await click('save');
  assert.equal(b.config.cleanup[0].expireDays, 30);
  assert.match(said(), /Oboje zmieniliście „Usuwanie gotowych plików”/);
  assert.match(said(), /zmiana innej osoby: usuwane po 30 dniach/);
  assert.match(said(), /Twoja zmiana: usuwane po 20 dniach/);
  assert.ok(button('save').hasAttribute('disabled'), 'no save before the choice');
  await choose('clash-expireDays', 'theirs');
  assert.equal(role('expireDays').value, '30');
  await click('save');
  assert.equal(Boolean(top()), false);
  assert.equal(b.config.cleanup[0].expireDays, 30);
  assert.match(toasts.at(-1), /Zostaje zmiana innej osoby/);
  assert.match(page(), /pliki po 30 dniach/, 'the page shows the rules that stay');
});

test('B12: the protection form asks about days both people changed before it saves them', async () => {
  const b = store.bucket('b', { versioning: 'enabled', cleanup: [rule({ noncurrentDays: 30 })] });
  await openScreen({ bucket: 'b', section: 'protection' });
  await type('days', '50');
  b.config.cleanup = [rule({ noncurrentDays: 60 })];
  await click('save-protection');
  assert.equal(b.config.cleanup[0].noncurrentDays, 60);
  assert.match(page(), /Oboje zmieniliście „Jak długo zostają stare wersje”/);
  assert.ok(button('save-protection').hasAttribute('disabled'), 'no save before the choice');
  await choose('clash-days', 'mine');
  assert.equal(role('days').value, '50');
  await click('save-protection');
  assert.equal(b.config.cleanup[0].noncurrentDays, 50);
});

test('a label both people changed, left to the other person, closes with their value on the page', async () => {
  const b = store.bucket('b');
  b.config.tags = [{ name: 'dział', value: 'rtg' }];
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('tags');
  await type('tag-value', 'lab');
  b.config.tags = [{ name: 'dział', value: 'usg' }];
  await click('save');
  assert.match(said(), /Oboje zmieniliście/);
  await choose('clash-0', 'theirs');
  await click('save');
  assert.equal(Boolean(top()), false);
  assert.deepEqual(b.config.tags, [{ name: 'dział', value: 'usg' }]);
  assert.match(toasts.at(-1), /Zostaje zmiana innej osoby/);
  assert.match(page(), /usg/, 'the page shows the label that stays');
});

test('labels of a bucket and its access from web pages are not saved over somebody else\'s unseen', async () => {
  const b = store.bucket('b');
  b.config.cors = [{ id: null, origins: ['https://a.pl'], methods: ['GET', 'HEAD'], allowedHeaders: ['*'], exposeHeaders: [], maxAgeSecs: 3600 }];
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('tags');
  await type('tag-name', 'dział');
  await type('tag-value', 'lab');
  b.config.tags = [{ name: 'autor', value: 'ewa' }];
  await refresh();
  await click('save');
  assert.deepEqual(b.config.tags, [{ name: 'autor', value: 'ewa' }]);
  assert.match(said(), /Nowa etykieta: autor: ewa/);
  await click('save');
  assert.deepEqual(b.config.tags, [{ name: 'autor', value: 'ewa' }, { name: 'dział', value: 'lab' }], 'both labels stay');

  await click('cors');
  await choose('level', 'write');
  b.config.cors[0].origins = ['https://b.pl'];
  await refresh();
  await click('save');
  assert.deepEqual(b.config.cors[0].methods, ['GET', 'HEAD']);
  assert.match(said(), /Nowa strona: https:\/\/b\.pl/);
  assert.match(said(), /Usunięta strona: https:\/\/a\.pl/);
  await click('save');
  assert.deepEqual([b.config.cors[0].origins, b.config.cors[0].methods.includes('PUT')], [['https://b.pl'], true], 'their page and my level');
});

const reader = () => ({ accessKeyId: 'TFREADER0001', name: 'pacs', kind: 'service', status: 'active', subject: 'key:TFREADER0001', scope: { buckets: [], prefixes: [], actions: [], createBuckets: false, sourceIps: [] }, expiresAtMs: null, lastUsedAtMs: null, createdAtMs: Date.now() - 1000, createdBy: 'u0', can: [{ bucket: 'b', read: right(true), write: right(true) }] });

test('B13: a file of somebody else is not said to come from the program', async () => {
  store = createStore({ keys: [reader()] });
  store.bucket('b');
  await openScreen({ access: 'TFREADER0001' });
  await click('connect');
  store.keys[0].lastUsedAtMs = Date.now() + 1000;
  store.put('b', 'obcy.txt', 'x', { at: Date.now() + 1000 });
  await quiet(20);
  assert.match(said(), /Klucz został użyty o/);
  assert.doesNotMatch(said(), /obcy\.txt/);
  assert.match(said(), /Wyślij z programu dowolny plik/);
});

test('a file that a program puts into a folder is seen to have come', async () => {
  store = createStore({ keys: [reader()] });
  store.bucket('b');
  store.put('b', 'badania/2026/stary.dcm', 'x', { by: 'pacs', at: 5 });
  await openScreen({ access: 'TFREADER0001' });
  await click('connect');
  await quiet(20);
  assert.match(said(), /Sprawdzam połączenie/, 'a file of an older key of the same name is not this one\'s');
  store.put('b', 'badania/2026/nowy.dcm', 'x', { by: 'pacs', at: Date.now() + 1000 });
  await quiet(20);
  assert.match(said(), /Plik badania\/2026\/nowy\.dcm doszedł do bucketu b o/);
  assert.doesNotMatch(said(), /Wyślij z programu|Nie wiadomo/);
});

test('in a bucket too large to look through, a used key is not followed by a promise to show the file', async () => {
  store = createStore({ keys: [reader()] });
  store.bucket('b');
  for (let i = 0; i < 30; i += 1) store.put('b', `f${i}/x`, 'x');
  await openScreen({ access: 'TFREADER0001' });
  await click('connect');
  store.keys[0].lastUsedAtMs = Date.now() + 1000;
  await quiet(20);
  assert.match(said(), /Klucz został użyty o/);
  assert.doesNotMatch(said(), /a tu zobaczysz, czy doszedł/);
});

test('B13: a key that only reads is asked to read', async () => {
  store = createStore({ keys: [{ ...reader(), can: [{ bucket: 'b', read: right(true), write: right(false) }] }] });
  store.bucket('b');
  await openScreen({ access: 'TFREADER0001' });
  await click('connect');
  assert.match(said(), /Pobierz w programie dowolny plik/);
});

test('B14: a late page of versions does not draw the file over the folder opened since', async () => {
  store.bucket('b', { versioning: 'enabled' });
  for (let i = 0; i < 130; i += 1) store.put('b', KEY, `version ${i}`);
  store.put('b', 'inne/plan.txt', 'x');
  await openScreen({ bucket: 'b', key: KEY });
  const late = store.hold('s3ObjectVersionListRequest');
  await click('more-versions');
  await go('bucket=b&prefix=inne%2F');
  assert.match(page(), /plan\.txt/);
  await late.release();
  assert.match(page(), /plan\.txt/);
  assert.doesNotMatch(page(), /Poprzednie wersje/);
});

test('a right to write taken away takes the button away when the bucket is opened again', async () => {
  const b = store.bucket('b', { rights: { settings: right(false), purge: right(false) } });
  store.put('b', 'a.txt', 'x');
  await openScreen({ bucket: 'b' });
  assert.equal(has('send'), true);
  b.rights.write = right(false);
  await go('tab=buckets');
  await go('bucket=b');
  assert.equal(has('send'), false);
});

test('who loses the right to manage a bucket is left with its files', async () => {
  const b = store.bucket('b', { grants: group(1), names });
  store.put('b', 'a.txt', 'x');
  await openScreen({ bucket: 'b', section: 'access' });
  await openRow('rows', 'Radiologia');
  b.rights.settings = right(false);
  await click('remove');
  assert.deepEqual(b.access.grants, []);
  assert.match(page(), /a\.txt/);
  assert.doesNotMatch(page(), /Ochrona/);
});

test('how long a deleted file can be brought back is not promised where a rule for its folder takes it sooner', async () => {
  store.bucket('b', { versioning: 'enabled', cleanup: [rule({ noncurrentDays: 30 }), rule({ id: 'x', prefix: 'raporty/', noncurrentDays: 7 })] });
  store.put('b', KEY, 'x');
  store.put('b', 'plan.txt', 'x');
  await openScreen({ bucket: 'b', key: KEY });
  await click('remove');
  assert.match(said(), /Możesz go potem przywrócić/);
  assert.doesNotMatch(said(), /30 dni/);
  await openScreen({ bucket: 'b', key: 'plan.txt' });
  await click('remove');
  assert.match(said(), /Przez 30 dni możesz go jeszcze przywrócić/);
});

test('an owner who may not read the directory finds a person by name and gives them access', async () => {
  store = createStore({ admin: false, directory: false, users: [person('u5', 'Jan Nowak', 'jan'), person('u6', 'Ewa Lis', 'ewa')] });
  const b = store.bucket('b');
  await openScreen({ bucket: 'b', section: 'access' });
  await click('add');
  assert.match(said(), /Wpisz co najmniej 2 znaki/);
  assert.deepEqual(await find('subject', 'no', 'Jan Nowak'), [['Jan Nowak', 'jan']]);
  await click('save');
  assert.deepEqual(b.access.grants, [{ subjectType: 'user', subjectId: 'u5', action: 'read', effect: 'allow' }]);
});

test('the same access again is said to be there already, and a different one to replace it', async () => {
  store = createStore({ groups: [{ id: 'g1', name: 'radiologia', memberCount: 3 }] });
  store.bucket('b', { grants: group(1), names });
  await openScreen({ bucket: 'b', section: 'access' });
  await click('add');
  await choose('type', 'group');
  await find('subject', 'radio', 'radiologia');
  assert.equal(role('level').value, 'read', 'the level it has is chosen');
  assert.match(said(), /ma już taki dostęp/);
  assert.doesNotMatch(said(), /Zastąpi/);
  assert.ok(button('save').hasAttribute('disabled'));
  await choose('level', 'write');
  assert.match(said(), /Zastąpi dostęp: Radiologia: czytanie, cały bucket/);
  assert.match(button('save').textContent, /Zmień dostęp/);
});

test('a new bucket is for the group that was found by name, and a name nobody chose stops it', async () => {
  store = createStore({ groups: [{ id: 'g1', name: 'Zakład Radiologii', memberCount: 34 }] });
  await openScreen({});
  await click('new-bucket');
  await type('name', 'cmc-dicom');
  await type('group', 'radio');
  await quiet();
  assert.ok(button('create').hasAttribute('disabled'), 'typed, and not chosen');
  assert.match(said(), /Wybierz grupę/);
  assert.deepEqual(await find('group', 'radio', 'Zakład Radiologii'), [['Zakład Radiologii', 'grupa, 34 osoby']]);
  await click('create');
  assert.equal(store.asked('s3SpaceCreateRequest')[0].spec.groupId, 'g1');
});

test('two programs of one name are told apart where one of them is chosen to own a new bucket', async () => {
  const program = (id, name) => ({ ...reader(), accessKeyId: id, name, subject: `key:${id}` });
  store = createStore({ keys: [program('TFPACS00AAAA', 'pacs-archiwum'), program('TFPACS00BBBB', 'pacs-archiwum'), program('TFORTHANC001', 'orthanc')] });
  await openScreen({});
  await click('new-bucket');
  const owners = [...role('owner').querySelectorAll('option')].map((o) => o.textContent);
  assert.deepEqual(owners.slice(1), ['pacs-archiwum, …AAAA (program)', 'pacs-archiwum, …BBBB (program)', 'orthanc (program)']);
});

const TIB = 1024 ** 4;
const dicom = [{ id: 'dicom', quotaBytes: 50 * TIB }, { id: 'other', quotaBytes: null }];

test('patients\' data goes to an encrypted disk when the node is left to the console, and a plain one is named', async () => {
  store = createStore({ templates: dicom, nodes: [
    { nodeId: 'n1', name: 'vm-s3-1', freeBytes: 2 * TIB, volumeEncryption: 'not_encrypted' },
    { nodeId: 'n2', name: 'vm-s3-2', freeBytes: TIB, volumeEncryption: 'encrypted' },
  ] });
  await openScreen({});
  await click('new-bucket');
  const options = () => [...role('node').querySelectorAll('option')].map((o) => o.textContent);
  assert.deepEqual(options(), ['wybierz za mnie (tylko zaszyfrowane dyski)', 'vm-s3-1, wolne 2 TiB, dysk bez szyfrowania', 'vm-s3-2, wolne 1 TiB, dysk zaszyfrowany']);
  assert.match(said(), /Dane pacjentów trafią na węzeł vm-s3-2, który ma zaszyfrowany dysk\./);
  assert.match(said(), /Limit jest większy niż wolne miejsce na węźle \(1 TiB\)/);
  await choose('node', 'n1');
  assert.match(said(), /Węzeł vm-s3-1 ma dysk bez szyfrowania\./);
  await choose('node', '');
  await type('name', 'cmc-dicom');
  await click('create');
  assert.equal(store.asked('s3SpaceCreateRequest')[0].spec.nodeId, 'n2', 'the encrypted one, chosen and sent');
});

test('where no disk is encrypted the window says so for patients\' data, and other data is placed as before', async () => {
  store = createStore({ templates: dicom, nodes: [
    { nodeId: 'n1', name: 'vm-s3-1', freeBytes: 2 * TIB, volumeEncryption: 'not_encrypted' },
    { nodeId: 'n2', name: 'vm-s3-2', freeBytes: TIB, volumeEncryption: 'unknown' },
  ] });
  await openScreen({});
  await click('new-bucket');
  assert.match(said(), /Żaden węzeł nie ma zaszyfrowanego dysku/);
  assert.equal(role('node').querySelector('option').textContent, 'wybierz za mnie', 'no promise of an encrypted disk there is not');
  await choose('kind', 'other');
  assert.doesNotMatch(said(), /Żaden węzeł|zaszyfrowane dyski\)/);
  await type('name', 'inne-pliki');
  await click('create');
  assert.equal(store.asked('s3SpaceCreateRequest')[0].spec.nodeId, null, 'the server places it');
});

test('who wrote a file stands beside it, and a file of before that was kept says nothing', async (context) => {
  atNoon(context);
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old', { by: null });
  store.put('b', KEY, 'middle', { by: 'Jan Nowak' });
  store.put('b', KEY, 'now');
  await openScreen({ bucket: 'b', key: KEY });
  assert.match(page(), /3 B, dziś, 11:00:03, Ewa Lis/);
  assert.match(page(), /dziś, 11:00:02 6 B, Jan Nowak/);
  assert.match(page(), /3 B(?!,)/, 'and no name is made up');
});

test('a deleted file says so to whoever may see its versions and to whoever may not', async (context) => {
  atNoon(context);
  const b = store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', key: KEY });
  assert.match(page(), /Usunięto dziś, 11:00/);
  assert.ok(has('restore'));
  b.versionsHidden = true;
  await openScreen({ bucket: 'b', key: KEY });
  assert.match(page(), /Ten plik jest usunięty/);
});

test('who administers a bucket and sees no files is told where to give themselves the access', async () => {
  store.bucket('b', { rights: { read: right(false), write: right(false) } });
  await openScreen({ bucket: 'b' });
  assert.match(page(), /Możesz go sobie dodać w zakładce Dostęp/);
});

test('old versions count toward the room, and a bucket that holds only them is not called empty', async () => {
  store = createStore();
  store.bucket('b', { versioning: 'enabled' });
  store.put('b', KEY, 'old');
  store.mark('b', KEY);
  await openScreen({ bucket: 'b', section: 'settings' });
  assert.match(page(), /20 z 1000 B/);
  assert.match(page(), /nie widać plików, ale zostały po nich stare wersje/);
});

test('an owner who does not administer the store sees the limit and the room of the bucket', async () => {
  store = createStore({ admin: false, directory: false });
  store.bucket('b');
  store.put('b', KEY, 'one');
  await openScreen({ bucket: 'b', section: 'settings' });
  assert.match(page(), /10 z 1000 B/);
});

test('the bucket of the journal is not a place for files, and two keys of one name differ on the list', async () => {
  store = createStore({ keys: [reader(), { ...reader(), accessKeyId: 'TFREADER0002' }] });
  store.bucket('tentaflow-audit-2026');
  store.bucket('lab');
  await openScreen({});
  assert.match(page(), /lab/);
  assert.doesNotMatch(page(), /tentaflow-audit/);
  await go('tab=keys');
  assert.match(page(), /pacs \(…0001\)/);
  assert.match(page(), /pacs \(…0002\)/);
  await go('access=TFREADER0002');
  await click('delete');
  assert.match(said(), /kończy się na …0002/);
});

test('a silent node sends who runs the platform to Mesh, and a store administrator without Mesh to them', async () => {
  for (const [directory, advice, not] of [[true, /Sprawdź węzeł na ekranie „Serwery”\./, /Zgłoś to administratorowi platformy/], [false, /Zgłoś to administratorowi platformy\./, /Mesh/]]) {
    store = createStore({ directory, nodes: [{ nodeId: 'n1', name: 'vm-s3-1', online: false }] });
    store.bucket('b');
    await openScreen({});
    assert.match(page(), /Węzeł vm-s3-1 nie odpowiada\. Pliki w 1 buckecie są teraz niedostępne\./);
    assert.match(page(), advice);
    assert.doesNotMatch(page(), not);
  }
});
