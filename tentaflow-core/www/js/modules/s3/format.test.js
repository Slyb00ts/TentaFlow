// ===== File: modules/s3/format.test.js - sizes, dates, names and addresses as the screens print and read them =====

import '../tentabus/_test-setup.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const F = await import('./format.js');
const { parseRoute, routeParams, href } = await import('./routes.js');
const { isBucketName } = await import('./bucket-model.js');
const { TIB, GIB } = F;
// ICU parts a size from its unit, or a date from its time, with a space that does not break.
const plain = (s) => s.replace(/[\u00a0\u202f]/g, ' ');

test('a size is short, in the reader\'s own decimal mark, and the unit stands once', () => {
  assert.equal(F.fmtSize(0), '0 B');
  assert.equal(F.fmtSize(26), '26 B');
  assert.equal(F.fmtSize(4.2 * 1024), '4,2 KiB');
  assert.equal(F.fmtSize(512 * 1024 ** 2), '512 MiB');
  assert.equal(F.fmtSize(1024 ** 2 - 1), '1 MiB');
  assert.equal(F.fmtUsed(18.4 * TIB, 50 * TIB), '18,4 z 50 TiB');
  assert.equal(F.fmtUsed(26, 50 * TIB), '26 B z 50 TiB');
});

test('a typed limit is read with a comma, a dot or its own unit, and nonsense is not a number', () => {
  assert.equal(F.parseSize('50', 'TiB'), 50 * TIB);
  assert.equal(F.parseSize('0,5', 'TiB'), TIB / 2);
  assert.equal(F.parseSize('1 500', 'GiB'), 1500 * GIB);
  assert.equal(F.parseSize('500 GiB', 'TiB'), 500 * GIB);
  assert.equal(F.parseSize(' ', 'TiB'), null);
  for (const bad of ['0', '-5', 'dużo', '5 5x', '1e3']) assert.ok(Number.isNaN(F.parseSize(bad, 'TiB')), bad);
  for (const bytes of [50 * TIB, 500 * GIB, 1.5 * TIB]) {
    const unit = F.limitUnit(bytes);
    assert.equal(F.parseSize(F.limitText(bytes, unit), unit), bytes);
  }
});

test('a moment is today or a full date, and a picked day lasts to its end', () => {
  const now = new Date(2026, 11, 18, 10, 0).getTime();
  assert.equal(plain(F.fmtWhen(new Date(2026, 11, 18, 9, 58).getTime(), now)), 'dziś, 9:58');
  assert.equal(plain(F.fmtWhen(new Date(2026, 11, 16, 10, 5).getTime(), now)), '16.12.2026, 10:05');
  assert.equal(plain(F.fmtWhenIn(new Date(2026, 11, 18, 9, 40).getTime(), now)), 'dziś o 9:40');
  const end = F.endOfDay('2027-12-31');
  assert.equal(F.isoDay(end), '2027-12-31');
  assert.equal(F.isoDay(end + 1), '2028-01-01');
  assert.equal(F.daysLeft(now + 1, now), 1);
  assert.equal(F.daysLeft(now + 5 * 86_400_000, now), 5);
  assert.equal(F.isoDay(F.yearsLater(new Date(2028, 1, 29, 12).getTime(), 1)), '2029-02-28');
});

test('any file name has a name to show, its folders, and a way to be found again', () => {
  for (const [key, name, folder] of [['a/b/c.txt', 'c.txt', 'a/b/'], ['c.txt', 'c.txt', ''], ['/c.txt', 'c.txt', '/'], ['a//b', 'b', 'a//'], ['a/', '', 'a/']]) {
    assert.equal(F.fileName(key), name, key);
    assert.equal(F.folderOf(key), folder, key);
  }
  assert.deepEqual(F.pathOf('a//b/'), [{ name: 'a', prefix: 'a/' }, { name: '/', prefix: 'a//' }, { name: 'b', prefix: 'a//b/' }]);
  // Only whole segments are folded by a browser.
  assert.deepEqual(['..', 'a/../b', './a', 'a..b', '...', 'a/.b'].map(F.isUnreachable), [true, true, true, false, false, false]);
  for (const key of ['a/../b', '/x', 'żółć &?#=%2F + .txt', '<img src=x onerror=alert(1)>', 'ą'.repeat(500)]) {
    const view = { instance: 'i1', bucket: 'cmc-dicom', key, version: null };
    const back = parseRoute(Object.fromEntries(new URLSearchParams(href(view).split('?')[1])));
    assert.equal(back.key, key);
    assert.deepEqual(routeParams(back), routeParams(view));
    assert.equal(parseRoute(routeParams({ ...view, write: 'w1' })).write, 'w1', 'a reload stays with the version the catalogue led to');
  }
});

test('a bucket name is refused where the server would refuse it', () => {
  for (const ok of ['cmc-dicom', 'a1b', 'x.y.z', 'a'.repeat(63)]) assert.ok(isBucketName(ok), ok);
  for (const bad of ['ab', 'a'.repeat(64), 'Cmc', 'cmc_x', '-ab', 'ab-', 'a..b', '10.0.0.1', 'żab', '']) assert.ok(!isBucketName(bad), bad);
});

test('B10: a folder is kept as it was typed, and what nobody would see in it is shown', () => {
  for (const [typed, kept, odd] of [['eksport', 'eksport/', false], ['a/b/', 'a/b/', false], ['/foo/', '/foo/', true], ['a//b', 'a//b/', true], [' foo ', ' foo /', true], ['', '', false]]) {
    assert.equal(F.folderPath(typed), kept);
    assert.equal(F.isOddFolder(kept), odd, kept);
  }
  assert.equal(F.folderShown('badania/2026/'), 'badania/2026', 'the whole way, not its last part');
  assert.equal(F.folderShown('/foo/'), '„/foo/”');
});

test('two versions of one minute are told apart by their seconds, two keys of one name by their ends', () => {
  const at = (s) => new Date(2025, 4, 3, 9, 31, s).getTime();
  const all = [at(5), at(40), new Date(2025, 4, 3, 9, 32).getTime()];
  assert.equal(F.fmtWhenAmong(all[0], all), '3.05.2025, 9:31:05');
  assert.equal(F.fmtWhenAmong(all[2], all), '3.05.2025, 9:32');
  assert.equal(F.tailOf('TFAKABCDEFGH'), '…EFGH');
  assert.deepEqual([...F.twins(['a', 'b', 'a', 'a'])], ['a']);
});
