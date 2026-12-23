// ===== File: modules/s3/keep.test.js - how long files stay in a bucket, where they go then, and the same for one file =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, go, openScreen, page, refuse, role, said, toasts, top } from './_fake-store.js';

const { fileGoes, whatGoes } = await import('./keep-model.js');
after(closeScreen);

const DAY = 86_400_000;
const HOUR = 3_600_000;
const EXPIRE = (expireDays) => ({ id: 'console-expire-files', enabled: true, prefix: '', tags: [], largerThan: null, smallerThan: null, expireDays, expireDateMs: null, expireDeleteMarkers: false, noncurrentDays: null, noncurrentKeep: null, abortUploadsDays: null });
const yes = (name) => { role(name).toggleAttribute('checked', true); role(name).dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: true } })); };
const canSave = () => !button('save').hasAttribute('disabled');
/** A store with a bucket and one that can be its archive. */
function setUp(options) {
  const store = createStore(options);
  const b = store.bucket('tomografia');
  store.bucket('archiwum-obrazow', { versioning: 'enabled' });
  return { store, b };
}

test('a file goes by its own time, then by that of its kind, and what cannot go is counted apart', () => {
  const starts = 1000 * DAY;
  const some = (o) => ({ kind: null, days: null, locked: false, sealed: false, files: 1, bytes: 1, oldestMs: 0, ...o });
  const files = [some({ files: 5, oldestMs: 990 * DAY + 1 }), some({ kind: 'dicom', files: 7 }), some({ kind: 'dicom', days: 60, files: 2, oldestMs: 10 * DAY }),
    some({ locked: true, files: 3 }), some({ sealed: true, files: 4, oldestMs: 995 * DAY })];
  const form = { days: 30, kinds: [{ kind: 'dicom', days: 0 }], then: 'archive', archive: 'a' };
  assert.deepEqual(whatGoes(form, files, starts), { files: 7, first: starts, locked: 3, sealed: 4 });
  assert.deepEqual(whatGoes({ ...form, then: 'remove' }, files.filter((f) => !f.days), starts), { files: 9, first: 1020 * DAY + HOUR, locked: 3, sealed: 0 }, 'a deletion needs no copy, and comes at a full hour');
  assert.deepEqual(whatGoes({ ...form, days: 0 }, files.slice(0, 2), starts), { files: 0, first: null, locked: 0, sealed: 0 });
  assert.equal(fileGoes({ startsMs: 0 }, 0, 0), null);
  assert.deepEqual(fileGoes({ startsMs: 0 }, 5 * DAY, 30, 34 * DAY), { at: 35 * DAY, over: false });
  assert.equal(fileGoes({ startsMs: 0 }, 5 * DAY, 30, 36 * DAY).over, true);
});

test('a bucket says how long files stay, and its files go to an archive after a word about those that are here', async () => {
  const { store, b } = setUp({ nodes: [{ nodeId: 'n1', name: 'serwer-1' }, { nodeId: 'n2', name: 'serwer-2' }] });
  store.bucket('daleko', { versioning: 'enabled', node: 'n2' });
  store.bucket('bez-wersji');
  store.put('tomografia', 'a.dcm', 'x', { kind: { kind: 'dicom' } });
  store.put('tomografia', 'b.txt', 'x', { many: 1247 });
  store.put('tomografia', 'c.txt', 'x', { hold: true, many: 12 });
  await openScreen({ bucket: 'tomografia', section: 'settings' });
  assert.match(page(), /Czas przechowywania bez terminu/);
  await click('keep');
  assert.match(said(), /Pliki zostają, dopóki ktoś ich nie usunie/);
  assert.ok(role('then').closest('[hidden]'), 'nothing to ask while nothing goes');
  assert.equal(canSave(), false);
  await choose('days', '90');
  assert.equal(role('then').value, 'archive');
  assert.equal(canSave(), false, 'two buckets can be the archive: which one is for the person to say');
  assert.match(said(), /Dotyczy też 1248 plików, które już tu są\. Pierwsze przeniesienie: .*12 plików z zakazem usuwania zostanie tutaj/);
  await choose('archive', 'daleko');
  await click('add');
  assert.equal(role('kind-0').value, 'dicom', 'what is in the bucket is offered first');
  assert.equal(role('term-0').value, '0');
  assert.match(said(), /Dotyczy też 1247 plików/);
  await click('save');
  assert.equal(top(), null);
  assert.deepEqual({ ...b.config.keeping, startsMs: 0 }, { days: 90, kinds: [{ kind: 'dicom', days: 0 }], archive: 'daleko', startsMs: 0 });
  assert.match(page(), /90 dni, potem do archiwum: daleko Inny czas: DICOM bez terminu/);
  assert.match(page(), /Archiwum Pierwsze przeniesienie: jutro o/);

  // Somebody else changes it while the window is open: theirs is told, and the second press is for this one.
  await click('keep');
  await click('drop');
  b.config.keeping = { days: 30, kinds: [], archive: 'archiwum-obrazow', startsMs: 0 };
  await click('save');
  assert.match(said(), /Ktoś zmienił w tym czasie czas przechowywania.*30 dni, potem do archiwum: archiwum-obrazow/);
  await click('save');
  assert.deepEqual([b.config.keeping.days, b.config.keeping.archive, b.config.keeping.kinds], [90, 'daleko', []]);
});

test('nothing that is here is deleted without a yes to the number that is true now', async () => {
  const store = createStore();
  const b = store.bucket('tomografia');
  await openScreen({ bucket: 'tomografia', section: 'settings' });
  await click('keep');
  await choose('days', '30');
  assert.equal(role('then').value, '', 'without an archive a deletion is chosen, not proposed');
  assert.match(said(), /Archiwum to drugi bucket z włączonymi poprzednimi wersjami/);
  assert.equal(canSave(), false);
  await choose('then', 'remove');
  assert.equal(role('sure'), null, 'an empty bucket has nothing to ask about');
  assert.equal(canSave(), true);
  store.put('tomografia', 'a.txt', 'x', { many: 3 });
  await click('save');
  assert.match(said(), /To ustawienie usunie 3 pliki, które już tu są.*Usunie też 3 pliki, które już tu są|Usunie też 3 pliki, które już tu są.*To ustawienie usunie 3 pliki/);
  assert.equal(b.config.keeping, null);
  assert.equal(canSave(), false);
  yes('sure');
  assert.equal(canSave(), true);
  await choose('days', '60');
  assert.match(said(), /Pierwsze usuwanie: \d/);
  assert.equal(canSave(), false, 'the yes was said to other numbers');
  yes('sure');
  await click('save');
  assert.deepEqual([b.config.keeping.days, b.config.keeping.archive], [60, null]);
  assert.equal(store.asked('s3BucketKeepingSetRequest').at(-1).understood, true);
  assert.match(page(), /60 dni, potem usuwane/);
  assert.doesNotMatch(page(), /Zobacz które/);
});

test('a term of the cleanup is told as the storage time, and the time takes its place', async () => {
  const { b } = setUp();
  b.config.cleanup = [EXPIRE(45)];
  await openScreen({ bucket: 'tomografia', section: 'settings' });
  assert.match(page(), /Czas przechowywania 45 dni, potem usuwane/);
  await click('keep');
  assert.match(said(), /Teraz: 45 dni, potem usuwane\. Wybierz nowy czas/);
  assert.equal(canSave(), false);
  await choose('days', '0');
  assert.match(said(), /Automatyczne sprzątanie nie będzie już usuwać gotowych plików/);
  await click('save');
  assert.equal(b.config.keeping.days, 0);
  assert.match(page(), /Automatyczne sprzątanie wyłączone O gotowych plikach decyduje „Czas przechowywania”/);
  await click('cleanup');
  assert.equal(role('expireDays'), null);
  assert.ok(role('abortUploadsDays'));
});

test('an archive that takes no files says why, and the files that stay are named', async () => {
  const { b } = setUp();
  b.config.keeping = { days: 30, kinds: [], archive: 'archiwum-obrazow', startsMs: 1 };
  b.progress = { ranMs: Date.now(), problem: { code: 'archive_silent', params: {} }, copied: 40, waiting: 5, staying: 120, stay: [{ key: '2026/a.dcm', why: { code: 'file_sealed', params: {} } }, { key: 'b.dcm', why: { code: 'copy_differs', params: {} } }] };
  await openScreen({ bucket: 'tomografia', section: 'settings' });
  assert.match(page(), /40 plików ma tam kopię, 5 plików czeka, 120 plików zostaje tutaj Serwer z archiwum teraz nie odpowiada.*Ostatnio sprawdzone dziś o/);
  await click('staying');
  assert.match(said(), /2026\/a\.dcm Program zaszyfrował go swoim kluczem.*b\.dcm Kopia w archiwum nie jest taka sama.*I jeszcze 118 plików/);
  assert.match(top().querySelector('a').getAttribute('href'), /key=2026%2Fa\.dcm/);
});

test('the page of a file says how long it stays, and gives it a time of its own', async () => {
  const { store, b } = setUp();
  b.config.versioning = 'enabled';
  store.put('tomografia', 'a.txt', 'x');
  const v = store.put('tomografia', 'a.txt', 'xy', { at: Date.now() - 40 * DAY });
  await openScreen({ bucket: 'tomografia', key: 'a.txt' });
  assert.match(page(), /Przechowywanie Zostaje tu bez terminu\. Ustaw czas dla całego bucketu/);
  assert.equal(button('keep'), null, 'a bucket without a time has none to change');
  b.config.keeping = { days: 90, kinds: [], archive: null, startsMs: 1 };
  await go('bucket=tomografia&key=b');
  await go('bucket=tomografia&key=a.txt');
  assert.match(page(), /Zostaje tu do \d+\.\d+\.\d+, potem zostanie usunięty/);
  await click('keep');
  assert.match(said(), /tak jak inne w tym buckecie: 90 dni/);
  await choose('term', '30');
  assert.match(said(), /Ten czas już minął\. Plik zostanie usunięty w ciągu godziny/);
  assert.equal(canSave(), false);
  await choose('term', '0');
  await click('save');
  assert.deepEqual(v.meta, { 'keep-days': 'forever' });
  assert.match(page(), /Zostaje tu bez terminu/);
  await click('history');
  assert.match(said(), /Czas przechowywania: wpisano „bez terminu”/);
  await click('cancel');
  await click('keep');
  await choose('term', 'usual');
  await click('save');
  assert.deepEqual(v.meta, {});
});

test('a file whose time is over says what it waits for', async () => {
  const { store, b } = setUp();
  b.config.keeping = { days: 30, kinds: [], archive: 'archiwum-obrazow', startsMs: 1 };
  const old = { at: Date.now() - 40 * DAY };
  store.put('tomografia', 'copied', 'x', { ...old, kept: { copied: true } });
  store.put('tomografia', 'waits', 'x', { ...old, kept: { problem: { code: 'copy_refused', params: { code: 'NameRefused' } } } });
  store.put('tomografia', 'locked', 'x', { ...old, hold: true });
  for (const [key, says] of [['copied', /Sprawdzona kopia jest już w archiwum/], ['waits', /Czeka tu na przeniesienie do archiwum\. Archiwum nie przyjęło tego pliku/], ['locked', /zostaje tu, dopóki ma zakaz usuwania/]]) {
    await openScreen({ bucket: 'tomografia', key });
    assert.match(page(), says);
  }
  await click('keep');
  await choose('term', '60');
  assert.match(said(), /Zostaje tu do .*, potem trafi do archiwum/);
  store.refuseNext('s3ObjectDescribeRequest', { code: 'object_changed', params: {} });
  await click('save');
  assert.ok(top(), 'a refusal stays in the window');
});
