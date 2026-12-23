// ===== File: modules/s3/describe.test.js - what a file is, its description, and the fields of a bucket =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, openScreen, page, quiet, right, role, said, toasts, top, type } from './_fake-store.js';

const { fits, kindWhy, typedValue, valueText } = await import('./describe-model.js');
const { freeName, nameFrom } = await import('./fields-window.js');
const has = (act) => Boolean(button(act));
const off = (act) => button(act).hasAttribute('disabled');
const PLATFORM = { name: 'platform', label: null, holds: 'list', options: ['NovaSeq X', 'NextSeq'] };
const RUN = { name: 'run', label: 'Numer', holds: 'number', options: [] };
after(closeScreen);

test('a file says what it is, or why it was not recognised', async () => {
  const store = createStore();
  store.bucket('b');
  store.put('b', 'a.bam', 'x', { kind: { kind: 'bam', packing: null, doubt: null }, sha256: 'ab'.repeat(32) });
  store.put('b', 'c.bam', 'x', { kind: { kind: 'unrecognised', packing: null, doubt: { code: 'another_kind', params: { looks: 'png', named: 'bam' } } } });
  store.put('b', 'note.txt', 'x', { kind: { kind: 'unrecognised', packing: null, doubt: { code: 'unknown', params: {} } } });
  await openScreen({ bucket: 'b' });
  const cells = [...role('files').shadowRoot.querySelectorAll('tbody tr')].map((r) => r.querySelectorAll('td')[1].textContent.trim());
  assert.deepEqual(cells, ['BAM', 'nierozpoznany', ''], 'an ordinary document is not marked');
  await openScreen({ bucket: 'b', key: 'a.bam' });
  assert.match(page(), /Rodzaj BAM/);
  assert.match(page(), /Suma kontrolna \(SHA-256\) (ab){32}/);
  await openScreen({ bucket: 'b', key: 'c.bam' });
  assert.match(page(), /nierozpoznany Nazwa mówi, że to BAM, a w środku jest PNG\./);
  assert.equal(kindWhy(null), '');
});

test('a description is filled in, checked, and its changes are told', async () => {
  const store = createStore();
  store.bucket('b', { fields: [PLATFORM, RUN] });
  store.put('b', 'a.vcf', 'x', { meta: { platform: 'HiSeq', other: '1' } });
  await openScreen({ bucket: 'b', key: 'a.vcf' });
  assert.match(page(), /Platforma HiSeq Ta wartość nie pasuje do pola/, 'a program wrote what is not on the list');
  await click('describe');
  assert.equal(off('save'), true);
  await type('f:run', 'siedem');
  await click('save');
  assert.match(role('f:run').getAttribute('error'), /Wpisz liczbę/);
  assert.equal(store.asked('s3ObjectDescribeRequest').length, 0);
  await type('f:run', '3,5');
  await click('save');
  assert.equal(Boolean(top()), false);
  const [sent] = store.asked('s3ObjectDescribeRequest');
  assert.deepEqual(sent.set, [{ name: 'run', value: '3.5' }], 'only what was changed is sent, so the odd value of a program stays');
  assert.match(page(), /Numer 3,5/);
  await click('describe');
  await choose('f:platform', '');
  await click('save');
  assert.deepEqual(store.files('b', 'a.vcf')[0].meta, { other: '1', run: '3.5' });
  await click('history');
  assert.match(said(), /Anna Platforma: usunięto „HiSeq” .*Numer: wpisano „3,5”/);
});

test('of two people who describe a file at once only what both changed is asked about', async () => {
  const store = createStore();
  store.bucket('b', { fields: [PLATFORM, RUN, { name: 'note', label: 'Uwagi', holds: 'text', options: [] }] });
  const file = store.put('b', 'a.vcf', 'x', { meta: { run: '1' } });
  await openScreen({ bucket: 'b', key: 'a.vcf' });
  await click('describe');
  await type('f:run', '2');
  await choose('f:platform', 'NextSeq');
  store.describe(file, 'a.vcf', [{ name: 'run', value: '3' }, { name: 'note', value: 'pilne' }], 'Ewa');
  await click('save');
  assert.match(said(), /Ktoś zmienił opis/);
  assert.match(said(), /Zmieniła inna osoba: Numer: 3 Uwagi: pilne/);
  assert.equal(off('save'), true, 'the number waits for the choice');
  await choose('clash-0', 'mine');
  await click('save');
  assert.deepEqual(file.meta, { run: '2', note: 'pilne', platform: 'NextSeq' });
});

test('who may only read sees the description and cannot change it', async () => {
  const store = createStore({ admin: false, directory: false });
  store.bucket('b', { rights: { write: right(false), settings: right(false) } });
  store.put('b', 'a.vcf', 'x', { meta: { operator: 'Jan' } });
  await openScreen({ bucket: 'b', key: 'a.vcf' });
  assert.match(page(), /Operator Jan/);
  assert.equal(has('describe'), false);
  assert.equal(has('history'), true);
});

test('a bucket gets a field of its own, and the other buckets the same ones when asked', async () => {
  const store = createStore();
  const [a, b] = [store.bucket('a'), store.bucket('b')];
  await openScreen({ bucket: 'a', section: 'settings' });
  assert.match(page(), /Typ analizy Źródło materiału Platforma Operator/);
  await click('fields');
  await click('add');
  const last = () => [...top().querySelectorAll('[data-field]')].at(-1);
  const part = (name) => last().querySelector(`[data-role="${name}"]`);
  const header = () => top().querySelector('[data-header="4"] [data-role="name"]');
  assert.doesNotMatch(role('rows').textContent, /x-amz-meta/);
  assert.match(role('headers').textContent, /Typ analizy\s*x-amz-meta-analysis-type/);
  await type(part('label'), 'Platforma');
  assert.equal(header().value, 'platforma');
  await click('save');
  assert.match(part('label').getAttribute('error'), /Jest już takie pole/);
  assert.equal(role('programs').open, false, 'nothing is wrong in there');
  await type(part('label'), 'Numer próbki');
  assert.equal(header().value, 'numer-probki', 'the header is made of the name');
  await type(header(), 'Próbka 1');
  await click('save');
  assert.match(header().getAttribute('error'), /Tylko małe litery/);
  assert.equal(role('programs').open, true, 'what is wrong can be seen');
  await type(header(), 'platform');
  await click('save');
  assert.match(header().getAttribute('error'), /Jest już takie pole/);
  await type(header(), 'sample');
  await choose(part('holds'), 'list');
  await click('save');
  assert.match(said(), /Dodaj wartości do wyboru w polu „Numer próbki”/);
  part('options').tags = ['S1', 'S2'];
  part('options').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { tags: ['S1', 'S2'] } }));
  await click('drop', top().querySelector('[data-field="0"]'));
  await click('save');
  assert.equal(Boolean(top()), false);
  assert.deepEqual(a.config.fields.map((f) => f.name), ['material-source', 'platform', 'operator', 'sample']);
  assert.deepEqual(a.config.fields.at(-1), { name: 'sample', label: 'Numer próbki', holds: 'list', options: ['S1', 'S2'] });
  assert.equal(a.config.fields[0].label, null, 'a usual field keeps its words in the language of the reader');
  assert.equal(b.config.fields.length, 4);

  await click('fields');
  role('everywhere').setAttribute('checked', '');
  role('everywhere').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: true } }));
  await click('save');
  await quiet();
  assert.deepEqual(b.config.fields, a.config.fields);
  assert.match(toasts.at(-1), /Wszystkie buckety mają teraz takie same pola/);
});

test('fields two people change at once are laid together', async () => {
  const store = createStore();
  const b = store.bucket('b', { fields: [PLATFORM, RUN] });
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('fields');
  await type(top().querySelector('[data-field="1"] [data-role="label"]'), 'Nr przebiegu');
  b.config.fields = [PLATFORM, { ...RUN, label: 'Seria' }, { name: 'note', label: 'Uwagi', holds: 'text', options: [] }];
  await click('save');
  assert.match(said(), /Ktoś zmienił pola opisu/);
  assert.equal(off('save'), true);
  await choose('clash-0', 'mine');
  await click('save');
  assert.deepEqual(b.config.fields.map((f) => f.label), [null, 'Nr przebiegu', 'Uwagi']);
});

test('a value fits what its field holds', () => {
  const field = (holds, options = []) => ({ name: 'x', label: null, holds, options });
  assert.deepEqual(['1', '-2.5', '1e3', '0x10', 'inf', ''].map((v) => fits(field('number'), v)), [true, true, true, false, false, false]);
  assert.deepEqual(['2026-12-01', '1.12.2026'].map((v) => fits(field('date'), v)), [true, false]);
  assert.equal(fits(field('list', ['A']), 'a'), false);
  assert.deepEqual([typedValue(field('number'), ' 2,5 '), typedValue(field('text'), ' 2,5 ')], ['2.5', '2,5']);
  assert.deepEqual([valueText(field('number'), '2.5'), valueText(field('number'), 'v2.5'), valueText(field('text'), '2.5')], ['2,5', 'v2.5', '2.5']);
  assert.equal(nameFrom('Źródło: łożysko (2)'), 'zrodlo-lozysko-2');
  assert.deepEqual([freeName('Operator', ['operator']), freeName('樣本', []), freeName('樣本', ['field'])], ['operator-2', 'field', 'field-2']);
});
