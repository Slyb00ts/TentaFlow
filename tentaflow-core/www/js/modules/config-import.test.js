// =============================================================================
// File: modules/config-import.test.js
// Description: The preview of an import against the real Polish texts and
// components: what is new and what changes reads in plain words, only the ticked
// things are sent, PROD has to be typed, and the result says first what was
// refused and then what is left to do.
// =============================================================================

import './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { Router } = await import('/js/router.js');
const { default: Screen } = await import('./config-import.js');
const { changeRow, needText, reasonText } = await import('./config-import/words.js');

const settle = () => new Promise((resolve) => setTimeout(resolve, 20));
const norm = (text) => String(text).replace(/\s+/g, ' ').trim();

const need = (kind, name = '', block = '', blockKind = '') => ({ kind, name, block, blockKind });
const change = (field, before, after, part = '', partKind = '') => ({ part, partKind, field, before, after });
const entry = (table, resourceId, label, patch = {}) => ({
  table, resourceId, label, changes: [], keepsHistory: false, needs: [], reason: '', ...patch,
});

const service = entry('external_service', 's-1', 'Rejestracja próbek', {
  changes: [change('base_url', 'https://stary.pl', 'https://nowy.pl')], needs: [need('secret', 'password')],
});
const flow = entry('flows', 'f-1', 'Wynik badania', {
  keepsHistory: true,
  changes: [
    change('value', 'nie', 'tak', 'Czy pilny?', 'condition'),
    change('', null, '', 'Powiadom lekarza', 'http_request'),
  ],
  needs: ['a', 'b', 'c', 'd', 'e'].map((name) => need('models', name, 'Opisz')),
});
const job = entry('schedule', 'j-1', 'Raport poranny', { needs: [need('enable')] });

const real = { one: ApiBinary.one, list: ApiBinary.list, action: ApiBinary.action, navigate: Router.navigate };
let sent = [];

async function show({ answer = {}, fail = null, result = null } = {}) {
  ApiBinary.one = async () => {
    if (fail) throw new Error(fail);
    return {
      pullId: 'p-1', fromEnvironment: 'test', toEnvironment: 'dev', added: [job], changed: [service, flow], skipped: [],
      unchangedCount: 12, needsConfirmation: false, fromFile: true, exportedAt: '2026-12-22T10:00:00Z', sourceName: 'Testowy', ...answer,
    };
  };
  ApiBinary.list = async () => [
    { nodeType: 'condition', paramsSchema: JSON.stringify({ properties: { value: { title_key: 'common.name' } } }) },
  ];
  ApiBinary.action = async (kind, payload) => { sent.push([kind, payload]); return result; };
  Router.navigate = async (...to) => { sent.push(to); return true; };
  document.body.innerHTML = `<main id="main">${Screen.render()}</main>`;
  await Screen.mount({ pull: 'p-1' });
  await settle();
}

const at = (selector) => document.querySelector(selector);
const text = (selector = 'main') => norm(at(selector).textContent);
const row = (key) => `[data-key="${key}"]`;
const click = (selector) => at(selector).dispatchEvent(new MouseEvent('click', { bubbles: true }));

function tick(selector, checked) {
  const box = at(selector);
  box.checked = checked;
  box.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { checked } }));
}

afterEach(() => {
  Screen.unmount();
  Object.assign(ApiBinary, { one: real.one, list: real.list, action: real.action });
  Router.navigate = real.navigate;
  document.body.innerHTML = '';
  sent = [];
});

test('the preview says what is new, what changes and what is left to do', async () => {
  await show();
  assert.match(text(), /Plik z serwera „Testowy”, zapisany 22 gru 2026.*Nic się jeszcze nie zmieniło\./);
  assert.deepEqual([...document.querySelectorAll('.config-import-list > li')].map((li) => li.dataset.key),
    ['flows:f-1', 'external_service:s-1', 'schedule:j-1']);
  assert.match(text(row('schedule:j-1')), /Raport poranny Harmonogram Nowe Włącz, gdy wszystko będzie gotowe/);
  assert.match(text(row('external_service:s-1')), /Usługa zewnętrzna\. Obecnych ustawień nie da się potem przywrócić Zmienione Wpisz hasło/);
  assert.match(text(row('flows:f-1')), /Dodaj model „c” albo wybierz inny \(blok „Opisz”\)i jeszcze 2$/);
  assert.match(text(), /12 rzeczy jest już tutaj bez zmian\./);

  click(`${row('flows:f-1')} .config-import-name`);
  const lines = [...document.querySelectorAll('.config-import-changes tbody tr')];
  assert.deepEqual(lines.map((line) => [...line.children].map((cell) => cell.textContent)), [
    ['Blok „Czy pilny?”, Nazwa', 'nie', 'tak'],
    ['Blok „Powiadom lekarza”', 'nie ma', 'zostanie dodane'],
  ]);
  assert.equal(text('.config-import-changes p'), 'Obecna wersja zostanie w historii.');
  assert.equal(at(`${row('flows:f-1')} .config-import-open`).getAttribute('aria-expanded'), 'true');
});

test('only the ticked things are imported, and the result starts with what was refused', async () => {
  await show({
    result: {
      importedCount: 1, demotedFlows: [], imported: [{ ...service, changes: [] }],
      failed: [{ ...flow, reason: 'import.changed_here' }],
    },
  });
  tick(`${row('schedule:j-1')} tf-checkbox`, false);
  assert.equal(text('[data-act="import"]'), 'Importuj zaznaczone (2)');
  assert.equal(at('[data-act="all"]').indeterminate, true);
  click('[data-act="import"]');
  await settle();
  assert.deepEqual(sent, [['environmentImportApplyRequest', {
    pullId: 'p-1', selectedResourceKeys: ['flows:f-1', 'external_service:s-1'], confirmEnvironmentName: null,
  }]]);
  assert.match(text(), /Nie wszystko udało się zaimportować Zaimportowano 1 rzecz\..*Ktoś zmienił to na tym serwerze po otwarciu podglądu.*Do uzupełnienia Rejestracja próbek/);
  click('[data-act="reload"]');
  await settle();
  assert.ok(at('.config-import-list'), 'back on the preview');
  click('[data-act="back"]');
  assert.deepEqual(sent[1], ['settings', { tab: 'environment' }]);
});

test('an import to PROD waits for the name of the environment', async () => {
  await show({ answer: { toEnvironment: 'prod', needsConfirmation: true }, result: { imported: [], failed: [] } });
  const type = async (word) => {
    click('[data-act="import"]');
    await settle();
    const win = [...document.querySelectorAll('tf-window')].at(-1);
    win.querySelector('tf-input').value = word;
    win.dispatchEvent(new CustomEvent('action', { detail: { action: 'confirm' } }));
    await settle();
  };
  await type('test');
  assert.deepEqual(sent, []);
  await type('prod');
  assert.equal(sent[0][1].confirmEnvironmentName, 'PROD');
});

test('an expired preview says to load the file again', async () => {
  await show({ fail: 'unknown pull_id' });
  assert.match(text('tf-alert'), /Podgląd wygasł/);
  assert.equal(at('[data-act="reload"]'), null);
});

test('codes of the server read as sentences', () => {
  assert.equal(needText(need('agents', '', '', 'agent_router')).includes('agent_router'), false);
  assert.equal(needText(need('secret', 'sasl')), 'Wpisz zapisany tam sekret (sasl)');
  const typed = (name) => needText(need('typed', name, 'Wyślij wynik', 'external_service'));
  assert.equal(typed('X-Oddzial'), 'Wpisz wartość pola „X-Oddzial”, nie ma jej w paczce (blok „Wyślij wynik”)');
  assert.equal(typed('argv'), 'Wpisz argumenty polecenia, nie ma ich w paczce (blok „Wyślij wynik”)');
  assert.equal(typed(''), 'Wpisz hasło lub klucz, którego nie ma w paczce (blok „Wyślij wynik”)');
  assert.equal(reasonText('bus.bridge_unencrypted_unconfirmed'), 'Połączenie bez szyfrowania wymaga potwierdzenia.');
  assert.match(reasonText('scheduler.flow_gone'), /Zaznacz do importu także ten przepływ\.$/);
  assert.equal(reasonText('scheduler.flow_off'), 'Przepływ jest wyłączony. Włącz go na liście przepływów.');
  assert.equal(reasonText('bus_missing').startsWith('Na tym serwerze nie ma pasującej szyny'), true);
  assert.equal(reasonText('disk full'), 'Serwer odmówił: disk full');
  const setting = (table, field, before, after) => changeRow(table, change(field, before, after), new Map());
  assert.deepEqual(setting('bus_topic', 'retention_ms', '3600000', '7200000'),
    { what: 'jak długo trzymać wiadomości', now: '1 h', after: '2 h' });
  assert.deepEqual(setting('schedule', 'schedule_expr', '0 7 * * *', '15m'), { what: 'kiedy', now: 'Codziennie o 07:00', after: 'Co 15 minut' });
  assert.deepEqual(setting('flows', 'headers.Authorization', 'vars.token', '[redacted]').after, '***');
  assert.deepEqual(setting('bus_bridge', 'endpoint.hosts', '["a"]', null), { what: 'adres', now: '["a"]', after: 'puste' });
});

test('a process reads by its steps and what is set in them', () => {
  assert.equal(needText(need('users', 'Anna Nowak', 'Sprawdź fakturę', 'bpmn_user_task')), 'Wybierz osobę zamiast „Anna Nowak” (krok „Sprawdź fakturę”)');
  assert.equal(needText(need('agents', '', '', 'bpmn_service_task')), 'Dodaj brakującego agenta (bez nazwy) (krok „Zadanie automatyczne”)');
  const step = (...values) => changeRow('process', change(...values, 'Sprawdź fakturę', 'bpmn_user_task'), new Map());
  assert.deepEqual(step('people', 'Anna', 'Jan'), { what: 'Krok „Sprawdź fakturę”, kto to robi', now: 'Anna', after: 'Jan' });
  // What two values next to each other would not show is only said.
  assert.deepEqual(step('form', '', ''), { what: 'Krok „Sprawdź fakturę”, co osoba widzi i wypełnia', now: '', after: 'zostanie zmienione' });
  assert.equal(reasonText('process_closed').startsWith('Ten proces jest na tym serwerze w archiwum'), true);
});

test('a prompt reads by its text and by the versions blocks hold on to', () => {
  const changed = (...values) => changeRow('prompt', change(...values), new Map());
  assert.deepEqual(changed('content', 'Odpowiadaj krótko.', 'Odpowiadaj jednym zdaniem.'),
    { what: 'instrukcja dla modelu', now: 'Odpowiadaj krótko.', after: 'Odpowiadaj jednym zdaniem.' });
  assert.deepEqual(changed('', null, '', '3'), { what: 'Wersja 3', now: 'nie ma', after: 'zostanie dodane' });
  assert.equal(needText(need('prompt_versions', 'Styl odpowiedzi (3)', 'Opisz')), 'Wybierz wersję promptu zamiast „Styl odpowiedzi (3)” (blok „Opisz”)');
  const pinned = change('library_prompt_version', 'Styl odpowiedzi (3)', 'latest', 'Opisz', 'llm');
  assert.deepEqual(changeRow('flows', pinned, new Map()),
    { what: 'Blok „Opisz”, Wersja promptu', now: 'Styl odpowiedzi (3)', after: 'najnowsza wersja' });
});
