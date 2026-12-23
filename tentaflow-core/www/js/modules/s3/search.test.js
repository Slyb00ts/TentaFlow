// ===== File: modules/s3/search.test.js - finding files in every bucket, and what the screen says when it cannot be sure =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, go, openRow, openScreen, page, quiet, refresh, right, role, type } from './_fake-store.js';

const { queryOf, readFind, writeFind, wrongIn } = await import('./search-model.js');
const VCF = { kind: 'vcf', packing: 'bgzip', doubt: null };
const has = (act) => Boolean(button(act));
const asked = (store) => store.asked('s3ObjectSearchRequest').at(-1);
const names = () => [...role('files')?.shadowRoot.querySelectorAll('tbody a') || []].map((a) => a.textContent);
const look = async (text) => { role('name').dispatchEvent(new CustomEvent('search', { bubbles: true, detail: { value: role('name').value = text } })); await quiet(); };
after(closeScreen);

function twoBuckets() {
  const store = createStore();
  store.bucket('wyniki', { fields: [{ name: 'platform', label: null, holds: 'list', options: ['NovaSeq X', 'NextSeq'] }, { name: 'operator', label: null, holds: 'text', options: [] }] });
  store.bucket('obrazy', { fields: [] });
  store.put('wyniki', 'badania/2026/a.vcf.gz', 'x'.repeat(3000), { kind: VCF, meta: { platform: 'NovaSeq X', operator: 'Żaneta Łuć' } });
  store.put('wyniki', 'badania/b.bam', 'cut', { kind: { kind: 'unrecognised', packing: null, doubt: { code: 'truncated', params: { looks: 'bam', named: 'bam' } } }, meta: { platform: 'NextSeq' } });
  store.put('obrazy', 'skan.png', 'png', { kind: { kind: 'png', packing: null, doubt: null } });
  return store;
}

test('the files of every bucket are there at once, and each condition narrows them', async () => {
  const store = twoBuckets();
  await openScreen({ tab: 'search' });
  assert.deepEqual(names(), ['skan.png', 'b.bam', 'a.vcf.gz'], 'the newest first');
  assert.match(page(), /wyniki \/ badania \/ 2026/);
  assert.match(page(), /VCF \(bgzip\)/);
  assert.match(page(), /NovaSeq X, Żaneta Łuć/);
  assert.match(page(), /Znaleziono 3 pliki\./);
  assert.equal(role('more').hasAttribute('open'), false);

  await look('BADANIA');
  assert.deepEqual(names(), ['b.bam', 'a.vcf.gz']);
  await choose('kind', 'vcf');
  await quiet();
  assert.deepEqual(names(), ['a.vcf.gz']);
  await choose('kind', 'unrecognised');
  await quiet();
  assert.deepEqual(names(), ['b.bam']);
  await choose('kind', '');
  await look('');
  await choose('f:platform', 'NextSeq');
  await quiet();
  assert.deepEqual([names(), asked(store).query.fields], [['b.bam'], [{ name: 'platform', value: 'NextSeq' }]], 'a value of a list is meant whole');
  await choose('f:platform', '');
  await type('f:operator', 'żan');
  await quiet();
  assert.deepEqual([names(), asked(store).query.fields], [['a.vcf.gz'], [{ name: 'operator', value: 'żan*' }]], 'of a text its beginning is enough');
  await type('f:operator', '');
  await type('min', '2 KiB');
  await quiet();
  assert.deepEqual([names(), asked(store).query.minSize], [['a.vcf.gz'], 2048]);
  await click('clear');
  assert.equal(names().length, 3);
  assert.equal(role('min').value, '');
});

test('a condition that makes no sense is said at its field, and nothing is asked', async () => {
  const store = twoBuckets();
  await openScreen({ tab: 'search' });
  const before = store.asked('s3ObjectSearchRequest').length;
  await type('min', 'dużo');
  assert.match(role('min').getAttribute('error'), /Wpisz rozmiar/);
  await type('min', '2 GiB');
  await quiet();
  await type('max', '1');
  assert.match(role('max').getAttribute('error'), /mniej/);
  assert.equal(store.asked('s3ObjectSearchRequest').length, before + 1);
});

test('back from a file the same search is there, and its address opens it for somebody else', async () => {
  twoBuckets();
  await openScreen({ tab: 'search', find: 'kind=vcf&meta.operator=%C5%BBan*' });
  assert.deepEqual(names(), ['a.vcf.gz']);
  assert.equal(role('f:operator').value, 'Żan', 'the sign that a beginning is enough is not the person\'s own');
  assert.equal(role('more').hasAttribute('open'), true, 'a condition in force is not left behind a closed section');
  await look('2026');
  assert.match(decodeURIComponent(location.hash), /find=name=2026&kind=vcf&meta\.operator=/);
  await openRow('files', 'a.vcf.gz');
  assert.match(location.hash, /bucket=wyniki&key=/);
});

test('a long list comes in parts, and goes on after the node was started again', async () => {
  const store = createStore();
  store.bucket('b');
  for (let i = 0; i < 120; i += 1) store.put('b', `p${String(i).padStart(3, '0')}`, 'x');
  await openScreen({ tab: 'search' });
  assert.equal(names().length, 50);
  assert.match(page(), /Pokazano 50 plików\. Może być ich więcej/);
  await click('more');
  assert.deepEqual([names().length, new Set(names()).size], [100, 100]);
  store.refuseNext('s3ObjectSearchRequest', { code: 'search_stale', params: {} });
  await click('more');
  assert.equal(new Set(names()).size, 120);
  assert.match(page(), /Znaleziono 120 plików/);
  assert.equal(has('more'), false);
  await refresh();
  assert.equal(names().length, 120, 'reading anew keeps everything that was shown');
});

test('what a search may miss is said: a silent node to an administrator by its name, to others without it', async () => {
  const store = twoBuckets();
  store.searchSays = { away: [{ nodeId: 'n2', name: 'serwer-2' }], indexing: true };
  await openScreen({ tab: 'search' });
  assert.match(page(), /Nie odpowiada: serwer-2/);
  assert.match(page(), /przegląda jeszcze pliki/);
  store.searchSays = {};
  await refresh();
  assert.doesNotMatch(page(), /serwer-2|przegląda/);
  closeScreen();

  const theirs = createStore({ admin: false, directory: false });
  theirs.bucket('moje', { rights: { settings: right(false) } });
  theirs.searchSays = { incomplete: true };
  await openScreen({ tab: 'search' });
  assert.match(page(), /Część magazynu chwilowo nie odpowiada, więc może tu brakować plików/);
  assert.match(page(), /Nie ma jeszcze plików, które możesz otworzyć/);
});

test('a refused search keeps the form, and a new one works', async () => {
  const store = twoBuckets();
  await openScreen({ tab: 'search' });
  store.refuseNext('s3ObjectSearchRequest', { code: 'index_unavailable', params: {} });
  await look('skan');
  assert.match(page(), /Wyszukiwanie plików teraz nie działa/);
  await look('skan');
  assert.deepEqual(names(), ['skan.png']);
  assert.doesNotMatch(page(), /teraz nie działa/);
  await go('tab=keys');
  assert.equal(Boolean(role('found')), false);
});

test('the days are asked for whole in the time of the reader, and an address written by hand cannot ask nonsense', () => {
  const find = readFind('from=2026-12-01&to=2026-12-02&max=1,5 GiB&versions=1&meta.run=17');
  const query = queryOf(find);
  assert.equal(query.fromMs, new Date(2026, 11, 1).getTime());
  assert.equal(query.toMs, new Date(2026, 11, 3).getTime());
  assert.deepEqual([query.minSize, query.maxSize, query.versions, query.fields], [null, 1.5 * 1024 ** 3, true, [{ name: 'run', value: '17' }]]);
  assert.deepEqual(readFind(writeFind(find)), find);
  assert.deepEqual(readFind('from=wczoraj&min=x'), readFind(''));
  assert.deepEqual(wrongIn(readFind('from=2026-12-02&to=2026-12-01&min=2&max=1')), { max: 'less', to: 'earlier' });
});
