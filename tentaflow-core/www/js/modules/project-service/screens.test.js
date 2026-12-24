// ===== File: modules/project-service/screens.test.js - the screens of service reports as each side meets them =====

import { DAY, NOW, at, clock, entry, info, list, overrun, report, settings } from './_test-data.js';
import { afterEach, test } from 'node:test';
import assert from 'node:assert/strict';

const { mountServiceReports } = await import('./index.js');
const { changeLines } = await import('./settings.js');
const { trackOf } = await import('./model.js');

const settle = async () => { for (let turn = 0; turn < 6; turn += 1) await new Promise((resolve) => { setTimeout(resolve, 0); }); };
const CUSTOMER = { customer: true, contractor: false };
const CONTRACTOR = { customer: false, contractor: true };
let mounted = null;

/** Opens the reports over `answers`; what was asked is in `sent`. */
async function open(side, answers, options = {}) {
  const panel = document.createElement('div');
  document.body.append(panel);
  const sent = [];
  const api = {
    async one(kind, payload) {
      sent.push({ kind, payload });
      const answer = answers[kind.replace(/^projectStudioService|Request$/g, '')];
      if (!answer) throw new Error(`unexpected ${kind}`);
      return typeof answer === 'function' ? answer(payload) : answer;
    },
  };
  const count = [];
  const screen = mountServiceReports(panel, {
    api, projectId: 'p1', userId: 'u1', side, canAddMembers: false, reportId: null,
    route() {}, count: (open_) => count.push(open_), goMembers() {}, openFile() {}, ...options,
  });
  mounted = { panel, screen };
  await settle();
  return { panel, sent, count };
}

afterEach(() => {
  mounted?.screen.dispose();
  mounted?.panel.remove();
  document.querySelectorAll('tf-window').forEach((win) => win.remove());
  mounted = null;
});

const rowsOf = (panel) => [...panel.querySelectorAll('.sr-row')].map((row) => [
  row.closest('section').querySelector('.sr-group').textContent, row.querySelector('.sr-name').textContent, row.querySelector('.sr-do tf-button')?.getAttribute('label') ?? '',
]);
const stepsOf = {
  customer: { new: ['category', 'withdraw', 'comment'], check: ['accept', 'reject', 'category', 'comment'], waiting: ['answer', 'category', 'withdraw', 'comment'] },
  contractor: { new: ['start', 'repair', 'wait', 'outside', 'workaround', 'receive', 'comment'], repairing: ['repair', 'wait', 'outside', 'workaround', 'comment'], check: ['comment'], waiting: ['repair', 'outside', 'answer', 'comment'] },
};
const rows = (side, mine) => [
  info({ reportId: 'a', title: 'do sprawdzenia', state: 'check', clock: null, finishedMs: at(23, 9), steps: stepsOf[side].check, myTurn: mine }),
  info({ reportId: 'b', title: 'bez kategorii', state: 'new', category: null, repairer: '', steps: stepsOf[side].new, myTurn: true }),
  info({ reportId: 'c', title: 'pytanie', state: 'waiting', steps: stepsOf[side].waiting, clock: clock({ dueMs: at(29, 9), leftMinutes: 2 * DAY }), myTurn: mine }),
  info({ reportId: 'd', title: 'w naprawie', state: 'repairing', steps: side === 'customer' ? stepsOf.customer.new : stepsOf.contractor.repairing, clock: clock({ dueMs: at(22, 9), leftMinutes: -DAY }) }),
];

test('the customer sees what waits for them, and no button of the contractor', async () => {
  const { panel } = await open(CUSTOMER, { ReportsList: list(rows('customer', true), { ...CUSTOMER, owner: false, myTurn: 3, late: 1 }) });
  assert.deepEqual(rowsOf(panel), [
    ['Teraz Twoja kolej', 'do sprawdzenia', 'Sprawdź naprawę'],
    ['Teraz Twoja kolej', 'bez kategorii', 'Nadaj kategorię'],
    ['Teraz Twoja kolej', 'pytanie', 'Zobacz kroki'],
    ['U wykonawcy', 'w naprawie', ''],
  ]);
  assert.equal(panel.querySelector('h2').textContent, 'Trzy zgłoszenia czekają na Ciebie');
});

test('the contractor sees what ends first, with the step that moves it on', async () => {
  const { panel, count } = await open(CONTRACTOR, { ReportsList: list(rows('contractor', false), { late: 1, endsToday: 1 }) });
  assert.deepEqual(rowsOf(panel), [
    ['Po terminie', 'w naprawie', 'Zgłoś naprawę'],
    ['Kończy się dzisiaj', 'bez kategorii', 'Przystępuję do naprawy'],
    ['Na później', 'pytanie', ''],
    ['Naprawione, Zamawiający sprawdza', 'do sprawdzenia', ''],
  ]);
  assert.equal(panel.querySelector('h2').textContent, 'Jedno zgłoszenie jest po terminie, jedno kończy się dzisiaj');
  assert.deepEqual(count, [4], 'the number on the tab');
});

test('a button on the list opens a window and saves nothing by itself', async () => {
  const start = info({ state: 'new', repairer: '', steps: stepsOf.contractor.new });
  const { panel, sent } = await open(CONTRACTOR, {
    ReportsList: list([start]),
    ReportStep: { report: report({ info: { ...start, state: 'repairing' } }), nowMs: NOW },
  });
  const steps = () => sent.filter(({ kind }) => kind === 'projectStudioServiceReportStepRequest').map(({ payload }) => payload);
  panel.querySelector('.sr-do tf-button').click();
  await settle();
  const win = document.querySelector('tf-window');
  assert.equal(win.shadowRoot.querySelector('.tf-window-title-text').textContent, 'Przystępuję do naprawy');
  assert.deepEqual(steps(), []);
  win.querySelector('tf-textarea').value = 'Sprawdzam drukarkę.';
  win.querySelector('[data-act="submit"]').click();
  await settle();
  assert.deepEqual(steps(), [{ projectId: 'p1', reportId: 'r1', step: 'start', text: 'Sprawdzam drukarkę.', element: '', category: null, attachmentsJson: '[]' }]);
});

test('a refused step stays in its window in plain words, and the screen under it catches up', async () => {
  const refuse = () => { throw Object.assign(new Error('raw'), { reason: { code: 'service_step_passed' } }); };
  const { panel, sent } = await open(CONTRACTOR, { ReportsList: list([info({ state: 'new', steps: stepsOf.contractor.new })]), ReportStep: refuse });
  panel.querySelector('.sr-do tf-button').click();
  await settle();
  document.querySelector('tf-window [data-act="submit"]').click();
  await settle();
  assert.match(document.querySelector('tf-window .tf-act__error').getAttribute('message'), /Zamknij okno i sprawdź/);
  assert.equal(sent.filter(({ kind }) => kind === 'projectStudioServiceReportsListRequest').length, 2);
});

test('an empty list says what it is for and starts the first report', async () => {
  const { panel } = await open(CONTRACTOR, { ReportsList: list([]), StartPreview: { arrivedMs: NOW, countedFromMs: NOW } });
  assert.equal(panel.querySelector('tf-empty-state').getAttribute('title'), 'Tu zgłasza się usterki w programie');
  assert.equal(panel.querySelector('tf-segmented'), null, 'nothing to filter yet');
  panel.querySelector('[data-act="new"]').click();
  await settle();
  assert.equal(panel.querySelector('h2').textContent, 'Nowe zgłoszenie');
  assert.ok(panel.querySelector('[data-part="source"]'), 'the contractor says how they learned about it');
  assert.equal(panel.querySelector('[data-part="category"]'), null, 'and does not judge it');
});

test('a report from an e-mail asks where to send the confirmation', async () => {
  const refuse = ({ reporterEmail }) => { throw Object.assign(new Error('raw'), { reason: { code: reporterEmail ? 'service_text_long' : 'service_reporter_email_missing' } }); };
  const { panel, sent } = await open(CONTRACTOR, { ReportsList: list([]), StartPreview: { arrivedMs: NOW, countedFromMs: NOW }, ReportCreate: refuse });
  panel.querySelector('[data-act="new"]').click();
  await settle();
  const email = panel.querySelector('[data-f="email"]');
  const save = async () => { panel.querySelector('[data-act="save"]').click(); await settle(); };
  assert.ok(panel.querySelector('[data-part="told"]').hidden, 'nobody else told about it');
  const source = panel.querySelector('tf-choice-group');
  source.value = 'email';
  source.dispatchEvent(new Event('change', { bubbles: true }));
  panel.querySelector('tf-textarea').value = 'Nie drukują się etykiety.';
  await save();
  assert.match(email.getAttribute('error'), /Wpisz adres e-mail osoby, która napisała/);
  assert.ok(panel.querySelector('[data-part="error"]').hidden, 'the field says it, not the whole form');
  email.value = ' ewa@szpital.pl ';
  email.dispatchEvent(new Event('input', { bubbles: true }));
  assert.equal(email.getAttribute('error'), null);
  await save();
  assert.equal(sent.at(-1).payload.reporterEmail, 'ewa@szpital.pl');
});

test('a workaround stands on the way only while it may still come or when it was given', () => {
  const stops = (more) => trackOf(report(more), NOW).filter((stop) => stop.key === 'workaround');
  assert.deepEqual(stops({ workaroundDueMs: at(23, 16) }).map((stop) => stop.note), ['if_possible']);
  assert.deepEqual(stops({ workaroundDueMs: at(22, 16) }), [], 'its time is over and nobody owes it');
  assert.deepEqual(stops({ workaroundDueMs: at(22, 16), workaroundMs: at(22, 17) }).map((stop) => stop.inTime), [false]);
  assert.deepEqual(stops({ workaroundDueMs: at(23, 16), info: info({ state: 'check', finishedMs: at(23, 9), clock: null }) }), []);
});

test('a report without a workaround says so and records no overrun', async () => {
  const one = report({ info: info({ steps: stepsOf.contractor.repairing }) });
  const { panel } = await open(CONTRACTOR, { ReportGet: { report: one, nowMs: NOW } }, { reportId: 'r1' });
  const facts = Object.fromEntries([...panel.querySelectorAll('.sr-facts > div')].map((row) => [row.querySelector('dt').textContent, row.querySelector('dd').textContent]));
  assert.equal(facts['Obejście'], 'obejścia nie przekazano');
  assert.equal('Przekroczony termin' in facts, false);
  assert.deepEqual([...panel.querySelectorAll('.sr-track strong')].map((stop) => stop.textContent), ['Wpłynęło', 'Reakcja', 'Naprawa']);
});

test('an overrun shows its deadline and its end, also when no working time has passed between them', async () => {
  const overruns = [overrun({ dueMs: at(21, 16), untilMs: at(21, 18), lateMinutes: 0 }), overrun({ target: 'reaction', dueMs: at(22, 16), untilMs: null, lateMinutes: 180 })];
  const { panel } = await open(CONTRACTOR, { ReportGet: { report: report({ overruns }), nowMs: NOW } }, { reportId: 'r1' });
  assert.deepEqual([...panel.querySelectorAll('.sr-facts .is-late dd')].map((fact) => fact.textContent), [
    'Naprawa: termin pon. 21 grudnia, 16:00, koniec pon. 21 grudnia, 18:00, po terminie o poniżej minuty (1 rozpoczęta godzina)',
    'Reakcja: termin wczoraj, 16:00, nadal trwa, po terminie o 3 godz. (3 rozpoczęte godziny)',
  ]);
});

test('the customer reads the settings, with who changed what, and cannot change them', async () => {
  const [before, after] = [settings(), settings()];
  before.critical.reaction = 24;
  after.calendar.manualDaysOff = [{ date: '2026-12-28', reason: 'Przerwa' }];
  const change = { atMs: at(22, 10), author: 'Marek Sikora', before, after };
  const { panel } = await open(CUSTOMER, { ReportsList: list([info()], { ...CUSTOMER, owner: false }), SettingsGet: { settings: after, changes: [change], open: 1, canChange: false } });
  panel.querySelector('[data-act="settings"]').click();
  await settle();
  assert.equal(panel.querySelectorAll('tf-input, tf-select, tf-checkbox, [data-act="save"], [data-act="add"], [data-act="remove"]').length, 0);
  assert.equal(panel.querySelector('.sr-changes strong').textContent, 'Marek Sikora');
  assert.deepEqual([...panel.querySelectorAll('.sr-changes p')].map((line) => line.textContent), [
    'Błąd krytyczny, reakcja: było „24 godziny robocze”, jest „16 godzin roboczych”',
    'Nowy dzień wolny: pon. 28 grudnia (Przerwa)',
  ]);
});

test('a changed unit is a change even when the number stays', () => {
  const [before, after] = [settings(), settings()];
  after.low.unit = 'calendar_days';
  const lines = changeLines({ before, after }, NOW);
  assert.equal(lines.length, 4, 'all four amounts mean something else now');
  assert.equal(lines[0], 'Błąd niskiej kategorii, reakcja: było „14 dni roboczych”, jest „14 dni kalendarzowych”');
});

test('the history tells apart what was said from what was done', async () => {
  const entries = [
    entry({ attachments: [{ sha256: 'x', name: 'zrzut.png', mime: 'image/png', sizeBytes: 5 }] }),
    entry({ entryId: 2, kind: 'category', categoryBefore: 'serious', categoryAfter: 'critical', text: 'Stoi cała pracownia.', repairDueBeforeMs: at(30, 9), repairDueAfterMs: at(28, 9) }),
    entry({ entryId: 3, author: '', kind: 'warning', target: 'reaction' }),
    entry({ entryId: 4, author: 'Marek Sikora', kind: 'comment', text: '<b>Już patrzę</b>' }),
    entry({ entryId: 5, author: '', kind: 'confirmation', text: 'ewa@szpital.pl' }),
  ];
  const shown = [];
  const { panel } = await open(CONTRACTOR, { ReportGet: { report: report({ entries }), nowMs: NOW } }, { reportId: 'r1', openFile: (file, id) => shown.push([file.name, id]) });
  assert.deepEqual([...panel.querySelectorAll('.sr-entry')].map((item) => [...item.querySelectorAll('strong, p')].map((part) => part.textContent)), [
    ['Program', 'Potwierdzenie przyjęcia wysyłamy e-mailem na adres:', 'ewa@szpital.pl'],
    ['Marek Sikora', '<b>Już patrzę</b>'],
    ['Program', 'Została ćwierć czasu na reakcję.'],
    ['Ewa Zielińska', 'Zmiana kategorii z „poważny” na „krytyczny”. Terminy policzone od nowa. Naprawa do pon. 28 grudnia, 9:00.', 'Stoi cała pracownia.'],
    ['Ewa Zielińska', 'Nowe zgłoszenie.'],
  ]);
  panel.querySelector('[data-file]').click();
  assert.deepEqual(shown, [['zrzut.png', 'r1']]);
});
