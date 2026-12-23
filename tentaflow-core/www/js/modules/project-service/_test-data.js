// ===== File: modules/project-service/_test-data.js - invented service reports for the tests of their screens =====

export { I18n, WWW_ROOT, window } from '../tentabus/_test-setup.js';

/** Wednesday, 23 December 2026, 11:00; the two days after it are days off, and then comes a weekend. */
export const NOW = new Date(2026, 11, 23, 11).getTime();
export const DAY = 480;
export const at = (day, hour = 0, minute = 0) => new Date(2026, 11, day, hour, minute).getTime();

export const clock = (more = {}) => ({
  target: 'repair', dueMs: at(23, 16), leftMinutes: 300, totalMinutes: 960, dayMinutes: DAY, unit: 'working_hours', overDaysOff: false, ...more,
});

export const info = (more = {}) => ({
  reportId: 'r1', reportNo: 1, title: 'Nie drukują się etykiety', category: 'critical', state: 'repairing', source: 'program',
  reporter: 'Ewa Zielińska', repairer: 'Marek Sikora', arrivedMs: at(21, 9), countedFromMs: at(21, 9), finishedMs: null,
  outside: false, closedMs: null, clock: clock(), overruns: 0, lastNote: '', lastNoteBy: '', lastNoteMs: 0, myTurn: false, steps: ['comment'], ...more,
});

export const entry = (more = {}) => ({
  entryId: 1, atMs: at(21, 9), author: 'Ewa Zielińska', kind: 'created', text: '', attachments: [], categoryBefore: null, categoryAfter: null,
  repairDueBeforeMs: null, repairDueAfterMs: null, target: null, ...more,
});

export const report = (more = {}) => ({
  info: info(), description: 'Nie drukują się etykiety.', receivedMs: null, reactedMs: at(21, 10), workaroundMs: null, reactionDueMs: at(22, 16),
  workaroundDueMs: at(22, 16), repairDueMs: at(28, 9), repairDueBeforeWorkaroundMs: null, element: '', contractorMinutes: 0, dayMinutes: DAY,
  entries: [entry()], overruns: [], ...more,
});

export const overrun = (more = {}) => ({
  target: 'repair', category: 'critical', dueMs: at(22, 16), untilMs: at(23, 9), lateMinutes: 60, dayMinutes: DAY, unit: 'working_hours', ...more,
});

const terms = (unit, reaction, repair) => ({ unit, reaction, repair, workaround: reaction, workaroundLasts: repair });
export const settings = () => ({
  critical: terms('working_hours', 16, 48), serious: terms('working_days', 3, 14), low: terms('working_days', 14, 30),
  calendar: { name: '', weeklyWindows: [1, 2, 3, 4, 5].map((weekday) => ({ weekday, startMinute: 480, endMinute: 960 })), manualDaysOff: [], holidayPolicy: 'PolandStatutory' },
});

export const list = (reports, more = {}) => ({
  reports, total: reports.length, open: reports.length, closed: 0, late: 0, endsToday: 0, myTurn: 0, calendar: settings().calendar, daysOff: [],
  customer: false, contractor: true, owner: true, canReport: true, hasCustomer: true, copy: false, nowMs: NOW, ...more,
});
