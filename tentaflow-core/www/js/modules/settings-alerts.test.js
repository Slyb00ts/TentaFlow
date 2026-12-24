// =============================================================================
// File: modules/settings-alerts.test.js
// Description: The tab "Notifications" against the real Polish texts and
// components: what is set and what went wrong is said in words, what is typed
// goes to the server as it is stored there, and a refusal stays in the window.
// =============================================================================

import { window } from './tentabus/_test-setup.js';
import { test, afterEach } from 'node:test';
import assert from 'node:assert/strict';

globalThis.Document ??= window.Document;
const { ApiBinary } = await import('/js/protocol/api-binary-shim.js');
const { refusalText, showAlertsTab } = await import('./settings-alerts.js');

const settle = () => new Promise((r) => setTimeout(r, 15));
const real = ApiBinary.action;
let sent = [];

const EMPTY = { server: null, recipients: [], alerts: [], node: 'serwerownia-1' };
const SERVER = { host: 'poczta.szpital.pl', port: 587, protection: 'start_tls', login: 'tentaflow', from: 'tentaflow@szpital.pl', authority: '', flowsTo: ['szpital.pl'], hasPassword: true };
const ANNA = { address: 'anna@szpital.pl', about: ['services', 'nodes', 'storage', 'flows', 'security'], language: 'pl' };
const PROGRAM = { address: 'https://dyzur.szpital.pl/…', about: ['security'], language: 'en' };

async function open(state, answer = () => ({})) {
  ApiBinary.action = async (kind, payload) => {
    if (kind === 'alertsStateRequest') return state;
    sent.push([kind, payload]);
    return answer(kind);
  };
  document.body.innerHTML = '<main id="main"></main>';
  const host = document.getElementById('main');
  await showAlertsTab(host);
  await settle();
  return host;
}

const press = async (host, what, index = '') => {
  host.querySelector(`[data-alerts="${what}"]${index === '' ? '' : `[data-index="${index}"]`}`).click();
  await settle();
};
const dialog = () => document.querySelector('tf-window');
const submit = async () => {
  dialog().querySelector('[data-act="submit"]').click();
  await settle();
};
const type = (key, value) => { dialog().querySelector(`[data-field="${key}"] tf-input`).value = value; };
const cards = (host) => [...host.querySelectorAll('section.card')].map((card) => card.textContent.replace(/\s+/g, ' ').trim());

afterEach(() => {
  ApiBinary.action = real;
  document.body.innerHTML = '';
  sent = [];
});

test('a new server says that nobody is told and what is missing', async () => {
  const [who, server, history] = cards(await open(EMPTY));
  assert.match(who, /Nikt jeszcze nie dostaje powiadomień/);
  assert.match(server, /Serwer poczty nie jest ustawiony/);
  assert.match(history, /serwerownia-1.*Nic się nie zepsuło/);

  const waiting = await open({ ...EMPTY, recipients: [ANNA] });
  assert.match(waiting.querySelector('tf-alert').getAttribute('message'), /E-maile nie wychodzą/);
  const program = await open({ ...EMPTY, recipients: [PROGRAM] });
  assert.equal(program.querySelector('tf-alert'), null, 'a program needs no mail server');
});

test('what went wrong is told with the time, the reason and who knows of it', async () => {
  const host = await open({
    server: SERVER,
    recipients: [ANNA, PROGRAM],
    node: 'serwerownia-1',
    alerts: [
      { id: 2, about: 'services', text: 'Usługa „opisy” nie działa.', detail: 'brak pamięci <karty>', beganAtMs: 1766500000000, endedAtMs: null, event: false,
        sentTo: ['anna@szpital.pl'], notSentTo: [{ address: 'https://dyzur.szpital.pl/…', problem: 'web_refused' }] },
      { id: 1, about: 'security', text: 'Konto „ada” dostało uprawnienia administratora.', detail: '', beganAtMs: 1766400000000, endedAtMs: 1766400000000, event: true, sentTo: [], notSentTo: [] },
    ],
  });
  const [who, server, history] = cards(host);
  assert.match(who, /anna@szpital\.pl o wszystkim/);
  assert.match(who, /https:\/\/dyzur\.szpital\.pl\/… Bezpieczeństwo/);
  assert.match(server, /poczta\.szpital\.pl:587.*tentaflow@szpital\.pl.*STARTTLS.*mogą pisać do: szpital\.pl/);
  assert.match(history, /trwa.*Usługa „opisy” nie działa\. brak pamięci <karty> od .* Wysłano: anna@szpital\.pl.*Nie wysłano na https:\/\/dyzur\.szpital\.pl\/…: program pod tym adresem nie przyjął/);
  assert.match(history, /zdarzenie.*Konto „ada”/);
});

test('a person is added with an address, what to tell and the language', async () => {
  const host = await open({ ...EMPTY, server: SERVER });
  await press(host, 'add');
  await submit();
  assert.equal(sent.length, 0, 'an empty address is not sent');
  type('address', 'nie adres');
  await submit();
  assert.equal(sent.length, 0);
  type('address', 'anna@szpital.pl');
  const boxes = [...dialog().querySelectorAll('tf-checkbox')];
  assert.equal(boxes.length, 5);
  for (const box of boxes) box.checked = false;
  await submit();
  assert.equal(sent.length, 0, 'nothing is chosen');
  assert.match(dialog().querySelector('.alerts-about').textContent, /Zaznacz przynajmniej jedną rzecz/);
  boxes[4].checked = true;
  await submit();
  assert.deepEqual(sent, [['alertsRecipientSetRequest', { recipient: { address: 'anna@szpital.pl', about: ['security'], language: 'pl' }, insteadOf: null }]]);
});

test('a changed recipient says instead of whom, and removing asks first', async () => {
  const host = await open({ ...EMPTY, recipients: [ANNA, PROGRAM] });
  await press(host, 'edit', 1);
  await submit();
  assert.deepEqual(sent.pop(), ['alertsRecipientSetRequest', { recipient: PROGRAM, insteadOf: PROGRAM.address }]);

  await press(host, 'remove', 0);
  assert.equal(sent.length, 0);
  assert.match(document.querySelector('tf-window:last-of-type').textContent, /anna@szpital\.pl nie dostanie/);
});

test('the mail server keeps its password unless a new one is typed', async () => {
  const host = await open({ ...EMPTY, server: SERVER }, () => { throw new Error('mail_password_missing'); });
  await press(host, 'server');
  assert.match(dialog().querySelector('tf-input[type="password"]').getAttribute('hint'), /Hasło jest zapisane/);
  type('host', 'inna.szpital.pl');
  await submit();
  const { hasPassword, ...server } = SERVER;
  assert.deepEqual(sent, [['alertsServerSetRequest', { server: { ...server, host: 'inna.szpital.pl' }, password: null }]]);
  assert.match(dialog().querySelector('.tf-act__error').getAttribute('message'), /Wpisz hasło do tego serwera/);
});

test('flows of a new server write to the domain of its sender, until somebody says otherwise', async () => {
  const host = await open(EMPTY);
  await press(host, 'server');
  type('host', 'poczta.szpital.pl');
  type('from', 'tentaflow@szpital.pl');
  dialog().querySelector('[data-field="from"] tf-input').dispatchEvent(new CustomEvent('change', { bubbles: true }));
  await submit();
  assert.deepEqual(sent.pop()[1].server.flowsTo, ['szpital.pl']);

  const all = await open({ ...EMPTY, server: { ...SERVER, flowsTo: ['*'] } });
  assert.match(cards(all)[1], /mogą pisać na każdy adres/);
  const none = await open({ ...EMPTY, server: { ...SERVER, flowsTo: [] } });
  assert.match(cards(none)[1], /nie wysyłają poczty/);
  await press(none, 'server');
  type('flows_to', '@szpital.pl; przychodnia.pl');
  await submit();
  assert.deepEqual(sent.pop()[1].server.flowsTo, ['@szpital.pl', 'przychodnia.pl']);
});

test('a test message says how it ended', async () => {
  let answer = { problem: 'sign_in', said: '535 no' };
  const host = await open({ ...EMPTY, server: SERVER, recipients: [ANNA] }, () => answer);
  await press(host, 'try', 0);
  assert.deepEqual(sent, [['alertsTrialRequest', { address: 'anna@szpital.pl', language: 'pl' }]]);
  assert.match(document.body.textContent, /nie wyszła: zły login albo hasło\. 535 no/);
  answer = { problem: null, said: '' };
  await press(host, 'try', 0);
  assert.match(document.body.textContent, /próbna wysłana na anna@szpital\.pl/);
});

test('a refusal without words of its own is still a sentence', () => {
  assert.match(refusalText(new Error('alerts_too_many')), /100 adresów/);
  assert.equal(refusalText(new Error('mail_of_the_future')), 'Nie udało się. Spróbuj jeszcze raz.');
  assert.equal(refusalText(new Error('internal')), 'Nie udało się. Spróbuj jeszcze raz.');
});
