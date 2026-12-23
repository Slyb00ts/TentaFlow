// ===== File: modules/s3/occupancy.test.js - how full the store is, when its room ends, and what would free the most =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { choose, click, closeScreen, createStore, openScreen, page, right, role } from './_fake-store.js';

const { chartOf, saidOf } = await import('./occupancy-model.js');
after(closeScreen);

const DAY = 86_400_000;
const TIB = 1024 ** 4;
const noon = (y, m, d) => Date.UTC(y, m - 1, d, 12);
const grows = (n, { to = noon(2026, 12, 23), from = 4 * TIB, by = 0.04 * TIB } = {}) => Array.from({ length: n }, (_, i) => ({ atMs: to - (n - 1 - i) * DAY, bytes: Math.round(from + i * by) }));
const ends = { state: 'ends', firstMs: noon(2027, 3, 2), likelyMs: noon(2027, 3, 18), lastMs: noon(2027, 4, 9), weekly: 300 };
const TWO = [{ nodeId: 'n1', name: 'serwer-1', totalBytes: 10 * TIB, freeBytes: 9 * TIB }, { nodeId: 'n2', name: 'serwer-2', totalBytes: 10 * TIB, freeBytes: TIB }];

test('what is to come is said in one sentence, and never as a day nobody can know', async () => {
  const said = (outlook, kind = 'node') => { const { title, sub } = saidOf({ outlook }, kind); return `${title} | ${sub}`; };
  assert.equal(said(ends), 'Miejsca starczy do około 18 marca 2027 | Najwcześniej do 2 marca, najpóźniej do 9 kwietnia, jeżeli plików będzie przybywać tak jak dotąd.');
  assert.match(said({ ...ends, firstMs: noon(2026, 12, 30) }), /Najwcześniej do 30 grudnia 2026, najpóźniej do 9 kwietnia,/);
  assert.match(said({ ...ends, firstMs: ends.likelyMs, lastMs: ends.likelyMs }), /2027 \| Jeżeli plików/);
  assert.equal(said({ state: 'early', fromMs: noon(2027, 1, 6) }), 'Za wcześnie na prognozę | Będzie od 6 stycznia 2027. Potrzeba do niej dwóch tygodni.');
  assert.match(said({ state: 'unsteady' }), /^Nie da się przewidzieć.*spadała albo rosła skokami/);
  assert.match(said({ state: 'far' }), /ponad dwa lata/);
  assert.match(said({ state: 'full' }), /powiększ dysk/);
  assert.match(said({ state: 'full' }, 'bucket'), /zwiększ limit/);
  assert.match(said({ state: 'open', weekly: 40 * 1024 ** 3 }, 'bucket'), /^Przybywa około 40 GiB na tydzień \| Ten bucket nie ma limitu/);
  assert.match(said({ state: 'open', weekly: null }, 'all'), /^Plików nie przybywa \| Organizacja/);
});

test('the chart ends where the room does, with marks people read', () => {
  const drawn = chartOf({ days: grows(80), room: 10 * TIB, outlook: ends }, 'node');
  assert.deepEqual(drawn.series.map((s) => [s.id, s.style, s.showInLegend]), [['held', 'solid', true], ['likely', 'dotted', true], ['first', 'dotted', false], ['last', 'dotted', false], ['room', 'dashed', true]]);
  assert.deepEqual([drawn.series[0].points[0].y, drawn.series[1].points[1]], [4, { x: ends.likelyMs, y: 10 }]);
  assert.equal(drawn.series[4].name, 'Cały dysk, 10 TiB');
  assert.equal(drawn.yAxis.format(2), '2 TiB');
  assert.deepEqual(drawn.xAxis.tickValues.map(drawn.xAxis.format), ['lis', 'gru', 'sty', 'lut', 'mar', 'kwi']);
  assert.equal(drawn.xAxis.max, ends.lastMs);
  assert.equal(chartOf({ days: grows(1), room: null, outlook: { state: 'early' } }, 'bucket'), null, 'one day makes no line');
  const short = chartOf({ days: grows(10), room: null, outlook: { state: 'early' } }, 'bucket');
  assert.deepEqual([short.series.length, short.xAxis.tickValues.length], [1, 5]);
});

test('the fullest server is shown first, and what would free the most leads to where that is done', async () => {
  const store = createStore({ nodes: TWO });
  store.bucket('tomografia', { node: 'n2' });
  store.held.set('n2', { days: grows(80), room: 10 * TIB, outlook: ends });
  store.held.set('all', { days: grows(20), outlook: { state: 'open', weekly: TIB }, away: [{ nodeId: 'n1', name: 'serwer-1' }] });
  store.spare.set('n2', [{ bucket: 'tomografia', what: 'versions', bytes: 1.4 * TIB }, { bucket: 'tomografia', what: 'old', bytes: 820 * 1024 ** 3 }]);
  await openScreen({ tab: 'occupancy' });
  assert.equal(role('of').value, 'node:n2');
  assert.match(page(), /Miejsca starczy do około 18 marca 2027/);
  assert.ok(role('chart').querySelector('tf-line-chart'));
  assert.match(page(), /Poprzednie wersje plików ?tomografia.*1,4 TiB.*Pliki starsze niż rok ?tomografia.*820 GiB/);
  const link = (what) => [...role('spare-list').shadowRoot.querySelectorAll('a')].find((a) => a.textContent === what).getAttribute('href');
  assert.match(link('Poprzednie wersje plików'), /section=protection/);
  assert.match(link('Pliki starsze niż rok'), /section=settings/);
  await choose('of', 'all');
  assert.match(page(), /Przybywa około 1 TiB na tydzień.*Serwer serwer-1 nie odpowiada|Serwer serwer-1 nie odpowiada.*Przybywa około 1 TiB na tydzień/);
  assert.match(page(), /Nie ma tu poprzednich wersji/);
  assert.match(location.hash, /tab=occupancy&of=all/);
});

test('whoever manages one bucket sees its room by a link from its settings, and no other', async () => {
  const store = createStore({ admin: false, directory: false });
  store.bucket('moj');
  store.bucket('cudzy', { rights: { settings: right(false) } });
  store.held.set('moj', { days: grows(3, { from: 5, by: 1 }), room: 1000, outlook: { state: 'early', fromMs: noon(2027, 1, 6) } });
  await openScreen({ bucket: 'moj', section: 'settings' });
  await click('occupancy');
  assert.equal(role('of').value, 'bucket:moj');
  assert.deepEqual([...role('of').querySelectorAll('option')].map((o) => o.textContent), ['Bucket: moj']);
  assert.match(page(), /Za wcześnie na prognozę Będzie od 6 stycznia 2027/);
});
