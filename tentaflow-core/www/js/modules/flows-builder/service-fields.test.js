// ===== File: modules/flows-builder/service-fields.test.js - one value of a call: what is offered, what is stored and how a stored one is read back =====

import { I18n, window } from '../tentabus/_test-setup.js';
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
await import('/js/components/index.js');
const { fieldWords, fixedValue, mountValue, readValue } = await import('/js/modules/flows-builder/service-fields.js');

afterEach(() => document.body.replaceChildren());

const PESEL = { path: ['payload', 'pesel'], note: '' };
const choose = (el, value) => {
  el.value = value;
  el.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } }));
};

function mount(options) {
  const el = document.createElement('div');
  document.body.append(el);
  const stored = [];
  const refresh = mountValue(el, { field: { label: 'Numer PESEL *' }, value: '', messageFields: () => [PESEL], change: (value) => stored.push(value), ...options });
  return {
    el, stored, refresh,
    list: el.querySelector('tf-select'),
    second: () => el.querySelector('[data-role="value-text"] > *'),
    offered: () => [...el.querySelector('tf-select').querySelectorAll('option')].map((option) => option.textContent),
  };
}

test('a fixed text goes there and back whatever it holds', () => {
  for (const text of ['Izba przyjęć', "O'Neil", 'a\\b', 'a\nb', "\\'", 'payload.pesel', '12', 'true', '{x}']) {
    const expression = fixedValue(text, 'string');
    assert.match(expression, /^'.*'$/, text);
    assert.deepEqual(readValue(expression), { way: 'text', text });
  }
  assert.deepEqual(['12', '-1.5', '007', '1e5', 'dwa'].map((text) => fixedValue(text, 'number')), ['12', '-1.5', "'007'", "'1e5'", "'dwa'"]);
  assert.deepEqual(readValue('12', { kind: 'integer' }), { way: 'text', text: '12' });
  assert.deepEqual(readValue('true', { kind: 'boolean' }), { way: 'text', text: 'true' });
});

test('an expression is read as what a person would have chosen, and any other stays as it is', () => {
  const read = (expression) => Object.values(readValue(expression, { fields: [PESEL], later: true }));
  assert.deepEqual(read('payload.pesel'), ['path', 'payload.pesel']);
  assert.deepEqual(read(' payload.pacjent.wiek '), ['field', 'pacjent.wiek']);
  assert.deepEqual(read("payload['kod-badania'][0].opis"), ['field', 'kod-badania.0.opis']);
  assert.deepEqual(read('callback_url'), ['address', 'callback_url']);
  for (const formula of ['payload.wiek + 1', "'a' + 'b'", 'payload', "payload['a.b']", 'vars.x', '12', "'a\\x41'"]) assert.deepEqual(read(formula), ['formula', formula]);
  assert.deepEqual(read(undefined), ['', '']);
});

test('the list names what the message has, and the choice is stored without a word of code typed', () => {
  const fields = [{ path: ['payload'], note: 'whole' }, PESEL, { path: ['meta', 'bus_key'], note: 'key' }, { path: ['meta', 'bus_headers', 'X-Id'], note: 'header' }, { path: ['vars', 'oddzial'], note: 'variable' }];
  const { list, stored, second, offered } = mount({ messageFields: () => fields, later: true });
  assert.deepEqual(offered(), ['- wybierz -', 'cała wiadomość', 'pesel', 'klucz wiadomości', 'X-Id, nagłówek wiadomości', 'oddzial, zmienna przepływu',
    'Adres, na który usługa odeśle wynik', 'Stały tekst', 'Inne pole wiadomości']);
  assert.equal(second(), null);
  choose(list, 'path:payload.pesel');
  choose(list, 'address');
  choose(list, 'text');
  choose(second(), 'Izba przyjęć');
  choose(list, 'field');
  assert.equal(second().getAttribute('value'), '', 'the text does not become the name of a field');
  choose(second(), 'pacjent.data-ur');
  assert.deepEqual(stored, ['payload.pesel', 'callback_url', '', "'Izba przyjęć'", '', "payload.pacjent['data-ur']"]);
});

test('named values and yes or no are chosen, not typed', () => {
  const urgent = mount({ field: { label: 'Pilne', kind: 'boolean' } });
  choose(urgent.list, 'text');
  assert.deepEqual([...urgent.second().querySelectorAll('option')].map((option) => option.textContent), ['- wybierz -', 'Tak', 'Nie']);
  choose(urgent.second(), 'false');
  assert.deepEqual(urgent.stored, ['', 'false']);
  const kind = mount({ field: { label: 'Rodzaj', kind: 'string', choices: ['PILNA', 'ZWYKŁA'] }, value: "'DAWNA'" });
  assert.deepEqual([kind.second().value, [...kind.second().querySelectorAll('option')].length], ['DAWNA', 4], 'a value the service dropped is still shown');
});

test('a value written by hand is shown, and the fields follow the message', () => {
  const own = mount({ value: 'payload.wiek > 18' });
  assert.deepEqual([own.list.value, own.second().getAttribute('value')], ['formula', 'payload.wiek > 18']);
  let fields = [];
  const late = mount({ value: 'payload.pesel', messageFields: () => fields });
  assert.deepEqual([late.list.value, late.second().getAttribute('value')], ['field', 'pesel']);
  fields = [PESEL];
  late.refresh();
  assert.deepEqual([late.list.value, late.second()], ['path:payload.pesel', null]);
  fields = [{ path: ['payload', 'nr'], note: '' }];
  late.refresh();
  assert.deepEqual([late.list.value, late.second().getAttribute('value')], ['field', 'pesel']);
  const locked = mount({ value: "'a'", readOnly: true });
  assert.ok(locked.list.hasAttribute('disabled') && locked.second().hasAttribute('disabled'));
});

test('an optional value may be left out of a message without the field', () => {
  const stored = [];
  const change = (...value) => stored.push(value);
  const { el, list, second } = mount({ field: { label: 'Oddział', optional: true }, value: 'payload.pesel', change });
  const row = el.querySelector('[data-role="value-skip"]');
  assert.deepEqual([row.hidden, row.textContent.trim(), row.querySelector('tf-toggle').hasAttribute('checked')], [false, 'Pomiń, gdy wiadomość go nie ma', false]);
  row.querySelector('tf-toggle').dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked: true } }));
  choose(list, 'field');
  choose(second(), 'pacjent.data-ur');
  choose(list, 'text');
  assert.equal(row.hidden, true, 'a fixed text is never missing');
  assert.deepEqual(stored, [
    ['has(payload.pesel) ? payload.pesel : null', true], ['', false],
    ["has(payload.pacjent) && 'data-ur' in payload.pacjent ? payload.pacjent['data-ur'] : null", true], ['', false],
  ]);
  for (const [expression] of [stored[0], stored[2]]) {
    const again = mount({ field: { label: 'Oddział', optional: true }, value: expression });
    assert.ok(again.el.querySelector('tf-toggle').hasAttribute('checked'), expression);
    assert.notEqual(again.list.value, 'formula');
    assert.equal(mount({ value: expression }).list.value, 'formula', 'a value the call needs has no such switch');
  }
  for (const value of ['', 'payload', 'payload.badania[0]', "'a'", 'payload.wiek > 18']) {
    assert.equal(mount({ field: { label: 'Oddział', optional: true }, value }).el.querySelector('[data-role="value-skip"]').hidden, true, value);
  }
  assert.equal(mount({ value: 'payload.pesel' }).el.querySelector('[data-role="value-skip"]').hidden, true, 'a required value');
});

test('a field is called by its short description, with the name and the kind below', () => {
  assert.deepEqual(fieldWords({ name: 'pesel', kind: 'string', description: 'Numer PESEL' }), { label: 'Numer PESEL', hint: 'pesel · tekst' });
  const long = 'Numer nadany przy pierwszej wizycie, z cyfrą kontrolną, bez spacji i myślników.';
  assert.deepEqual(fieldWords({ name: 'nr', kind: 'uuid', description: long }), { label: 'nr', hint: `uuid · ${long}` });
  assert.equal(I18n.t('service_call.kind.date-time'), 'data i godzina');
});
