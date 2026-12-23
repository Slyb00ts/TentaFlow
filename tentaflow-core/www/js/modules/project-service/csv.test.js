// ===== File: modules/project-service/csv.test.js - the table of service reports a spreadsheet opens =====

import { DAY, at, info, overrun, report } from './_test-data.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';

const { reportLines, saveReports } = await import('./csv.js');

/** The cells of the only report under the headings; none of these holds a separator or a quote. */
const cellsOf = (one) => {
  const [headings, line] = reportLines([one]).map((text) => text.split(';').map((cell) => cell.replace(/^"|"$/g, '')));
  return Object.fromEntries(headings.map((heading, index) => [heading, line[index]]));
};

test('what people typed is never run by the spreadsheet as a formula', () => {
  for (const start of ['=', '+', '-', '@', '\t']) {
    const typed = `${start}HYPERLINK(0)`;
    const cells = cellsOf(report({ info: info({ title: typed, reporter: typed, repairer: typed }), description: typed, element: typed }));
    for (const heading of ['Tytuł', 'Opis', 'Od kogo', 'Naprawia', 'Przyczyna poza programem']) assert.equal(cells[heading], `'${typed}`);
  }
  const [, line] = reportLines([report({ description: '\r=1;2' })]);
  assert.ok(line.includes(`"'\r=1;2"`), 'a return is stopped as well, and the separator stays inside the cell');
});

test('an overrun is exact, next to the units it has begun, and never an amount of money', () => {
  const cells = cellsOf(report({ overruns: [
    overrun({ target: 'reaction', lateMinutes: 125 }),
    overrun({ lateMinutes: DAY + 30, unit: 'working_days' }),
    overrun({ lateMinutes: 45, untilMs: null }),
  ] }));
  assert.deepEqual(Object.entries(cells).filter(([heading]) => heading.includes(': ')), [
    ['Reakcja: o ile po terminie', '2 godz. 5 min'],
    ['Reakcja: ile rozpoczętych jednostek', '3'],
    ['Reakcja: jednostka', 'godziny robocze'],
    ['Obejście: o ile po terminie', ''],
    ['Obejście: ile rozpoczętych jednostek', ''],
    ['Obejście: jednostka', ''],
    ['Naprawa: o ile po terminie', '1 dzień 30 min + 45 min, nadal rośnie'],
    ['Naprawa: ile rozpoczętych jednostek', '2 + 1'],
    ['Naprawa: jednostka', 'dni robocze + godziny robocze'],
  ]);
  assert.equal(Object.keys(cells).some((heading) => /zł|kar[ay]|kwot/i.test(heading)), false);
});

test('moments are written so that a spreadsheet sorts them', () => {
  const cells = cellsOf(report({ workaroundMs: at(22, 9, 5) }));
  assert.equal(cells['Obejście'], '2026-12-22 09:05');
  assert.equal(cells['Naprawa'], '', 'nothing happened yet');
});

test('the file holds every report, also those past the first page of the answer', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const all = Array.from({ length: 5 }, (_, index) => report({ info: info({ reportNo: index + 1 }) }));
  const asked = [];
  const api = { one: async (kind, { offset }) => { asked.push(offset); return { reports: all.slice(offset, offset + 2), total: all.length }; } };
  let saved = null;
  const { createObjectURL, revokeObjectURL } = URL;
  Object.assign(URL, { createObjectURL: (blob) => { saved = blob; return 'blob:x'; }, revokeObjectURL() {} });
  try {
    await saveReports({ api, projectId: 'p1' }, document.createElement('button'));
  } finally {
    Object.assign(URL, { createObjectURL, revokeObjectURL });
  }
  assert.deepEqual(asked, [0, 2, 4]);
  const lines = (await saved.text()).trim().split('\r\n');
  assert.deepEqual(lines.slice(1).map((line) => line.split(';')[0]), ['1', '2', '3', '4', '5']);
});
