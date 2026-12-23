// ===== File: modules/s3/names.test.js - how the files of a bucket are named, and sending files where names are agreed =====

import { test, after } from 'node:test';
import assert from 'node:assert/strict';
import { button, choose, click, closeScreen, createStore, openScreen, page, person, right, role, said, send, toasts, top, type } from './_fake-store.js';

const { goodName, partsLeft, partProblems, suggestedParts } = await import('./names-model.js');
const { errorText, localError } = await import('./errors.js');
after(closeScreen);

const PROJECT = { label: 'Projekt', values: [] };
const STUDY = { label: 'Rodzaj badania', values: ['TK', 'MR'] };
const RULES = { enabled: true, parts: [PROJECT, STUDY] };
const switchOn = async (on) => {
  role('on').toggleAttribute('checked', on);
  role('on').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: on } }));
};
const part = (i, what) => top().querySelector(`[data-part="${i}"] [data-role="${what}"]`);

test('a file sent into a folder needs only the parts the folder does not give', () => {
  const left = (prefix) => { const { base, left: l } = partsLeft(RULES, prefix); return [base, l.map((p) => p.label)]; };
  assert.deepEqual(left(''), ['', ['Projekt', 'Rodzaj badania']]);
  assert.deepEqual(left('onko/'), ['onko/', ['Rodzaj badania']]);
  assert.deepEqual(left('onko/MR/'), ['onko/MR/', []]);
  assert.deepEqual(left('onko/MR/seria 1/'), ['onko/MR/seria 1/', []]);
  assert.deepEqual(left('onko/stare/dawne/'), ['onko/', ['Rodzaj badania']], 'below a wrong folder no name can be good');
  assert.deepEqual(partsLeft({ ...RULES, enabled: false }, 'x/'), { base: 'x/', left: [] });
  assert.deepEqual(partsLeft(null, ''), { base: '', left: [] });
  assert.equal(goodName([{ label: 'Projekt naukowy', values: [] }, STUDY]), 'projekt-naukowy/TK/badanie-0012.dcm');
  assert.deepEqual(Object.keys(partProblems([{ label: '--', values: [] }, STUDY, STUDY, { label: 'x', values: ['a/b'] }])), ['0', '2', '3']);
});

test('the rules of a bucket begin with a suggestion, and one press gives them to every bucket with images', async () => {
  const store = createStore();
  const b = store.bucket('3a-obrazy');
  const other = store.bucket('3b-obrazy');
  const plain = store.bucket('umowy');
  for (const x of [b, other]) x.template = 'dicom';
  await openScreen({ bucket: '3a-obrazy', section: 'settings' });
  assert.match(page(), /Nazwy plików dowolne/);
  await click('names');
  assert.equal(button('add'), null, 'nothing to fill in while any name will do');
  await switchOn(true);
  assert.match(said(), /projekt\/TK\/glowa\/badanie-0012\.dcm/);
  assert.match(said(), /zostają bez zmian/);
  await click('drop');
  await type(part(0, 'label'), 'Badanie');
  part(0, 'values').tags = ['PET'];
  part(0, 'values').dispatchEvent(new CustomEvent('change', { bubbles: true }));
  assert.match(said(), /PET\/glowa\/badanie/);
  role('everywhere').toggleAttribute('checked', true);
  await click('save');
  const saved = b.config.naming;
  assert.deepEqual([saved.enabled, saved.parts.map((p) => p.label), saved.parts[0].values], [true, ['Badanie', 'Okolica ciała'], ['PET']]);
  assert.deepEqual(other.config.naming, saved);
  assert.equal(plain.config.naming.enabled, false);
  assert.match(toasts.join(' '), /Wszystkie buckety na obrazy mają teraz takie same nazwy/);
  assert.match(page(), /Badanie \/ Okolica ciała \/ plik/);
});

test('rules nobody could follow are not saved, and those another person saved meanwhile are shown first', async () => {
  const store = createStore();
  const b = store.bucket('b');
  await openScreen({ bucket: 'b', section: 'settings' });
  await click('names');
  assert.equal(role('everywhere'), null, 'only buckets with images share their names');
  await switchOn(true);
  await click('add');
  await click('save');
  assert.match(part(1, 'label').getAttribute('error'), /Wpisz nazwę/);
  await type(part(1, 'label'), 'Rok');
  b.config.naming = RULES;
  await click('save');
  assert.match(said(), /Ktoś zmienił w tym czasie nazwy plików.*Projekt \/ Rodzaj badania \/ plik/);
  await click('save');
  assert.equal(top(), null);
  assert.deepEqual(b.config.naming.parts.map((p) => p.label), ['Projekt', 'Rok']);
});

test('files sent where names are agreed go to a folder that is picked, also by somebody without a say in the rules', async () => {
  const store = createStore({ admin: false, directory: false, users: [person('u1', 'Ewa', 'ewa')] });
  store.bucket('b', { rights: { settings: right(false) } }).config.naming = RULES;
  store.put('b', 'dawny.dcm', 'x');
  await openScreen({ bucket: 'b' });
  await send({ 'a.dcm': 'skan' });
  assert.match(said(), /Wybierz, do czego należą/);
  assert.equal(button('send').hasAttribute('disabled'), true);
  await type('choice-0', 'onko/2026');
  await choose('choice-1', 'MR');
  assert.equal(button('send').hasAttribute('disabled'), true, 'a folder has no slash in its name');
  await type('choice-0', 'onko-2026');
  assert.match(said(), /Trafią do folderu onko-2026\/MR\//);
  await click('send');
  assert.equal(store.files('b', 'onko-2026/MR/a.dcm').length, 1);
  assert.match(page(), /MR/);
  await send({ 'b.dcm': 'skan' });
  assert.equal(top(), null, 'the folder is a good one now');
  assert.equal(store.files('b', 'onko-2026/MR/b.dcm').length, 1);
});

test('a refused name says a good one', () => {
  assert.equal(errorText(localError('name_refused', { example: 'onko/TK/a.dcm', part: 'Rodzaj badania', values: 'TK, MR' })), 'Ten bucket przyjmuje tylko pliki nazwane według wzoru. Dobra nazwa: onko/TK/a.dcm. Rodzaj badania: TK, MR.');
  assert.deepEqual(suggestedParts('omics').map((p) => p.label), ['Projekt']);
});
