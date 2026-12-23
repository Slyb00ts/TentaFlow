// ===== File: modules/project-service/words.test.js - time, days and refusals of service reports in words =====

import { DAY, I18n, NOW, WWW_ROOT, at, clock, overrun } from './_test-data.js';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';

const { REFUSALS, clockText, daysOffText, errorText, exactText, hoursText, startedUnits } = await import('./words.js');
const { SERVICE_NOTICE_KINDS } = await import('./notices.js');

const LOCALES = ['pl', 'en', 'de', 'es', 'fr'];
const texts = Object.fromEntries(LOCALES.map((locale) => [locale, JSON.parse(readFileSync(join(WWW_ROOT, 'i18n', `${locale}.json`), 'utf8')).service_reports]));
const REPO = join(WWW_ROOT, '..', '..');
const source = (...path) => readFileSync(join(REPO, ...path), 'utf8');

test('days that stand still on the way are not mistaken for days of the calendar', () => {
  const january = new Date(2027, 0, 4, 12, 15).getTime();
  assert.equal(clockText(clock({ dueMs: january, leftMinutes: 5 * DAY + 75, overDaysOff: true }), NOW), 'zostało 5 dni roboczych');
  assert.equal(clockText(clock({ dueMs: at(24, 16), leftMinutes: DAY + 300 }), NOW), 'został 1 dzień');
  assert.equal(clockText(clock({ dueMs: at(24, 9), leftMinutes: 360 }), NOW), 'zostało 6 godzin roboczych', 'the night does not count');
  assert.equal(clockText(clock({ dueMs: at(23, 13), leftMinutes: 120 }), NOW), 'zostały 2 godziny');
  assert.equal(clockText(clock({ dueMs: january, leftMinutes: 12 * 1440, dayMinutes: 1440, unit: 'calendar_days', overDaysOff: true }), NOW), 'zostało 12 dni');
});

test('a passed deadline says by how much, and that working days are meant when a weekend lay between', () => {
  assert.equal(clockText(clock({ dueMs: at(21, 16), leftMinutes: -(DAY + 180) }), NOW), 'po terminie o 1 dzień');
  assert.equal(clockText(clock({ dueMs: at(18, 9), leftMinutes: -(3 * DAY + 120) }), NOW), 'po terminie o 3 dni robocze');
  assert.equal(clockText(clock({ dueMs: NOW - 20_000, leftMinutes: 0 }), NOW), 'termin właśnie minął');
});

test('an overrun is told exactly and as the hours or days it has begun', () => {
  const both = (more) => {
    const late = overrun(more);
    return [exactText(late.lateMinutes, late.dayMinutes, late.unit), startedUnits(late)];
  };
  assert.deepEqual(both({ lateMinutes: 60 }), ['1 godz.', 1], 'a full hour does not begin the next one');
  assert.deepEqual(both({ lateMinutes: 61 }), ['1 godz. 1 min', 2]);
  assert.deepEqual(both({ lateMinutes: 600 }), ['10 godz.', 10], 'a category counted in hours stays in hours');
  assert.deepEqual(both({ lateMinutes: DAY + 1, unit: 'working_days' }), ['1 dzień 1 min', 2]);
  assert.deepEqual(both({ lateMinutes: 1440, dayMinutes: 1440, unit: 'calendar_days' }), ['1 dzień', 1]);
  assert.deepEqual(both({ lateMinutes: 0 }), ['poniżej minuty', 1], 'the first hour begins with the overrun');
});

test('working hours and days off are said once, not listed one by one', () => {
  const windows = (days, endMinute = 960) => ({ weeklyWindows: days.map((weekday) => ({ weekday, startMinute: 480, endMinute })) });
  assert.equal(hoursText(windows([1, 2, 3, 4, 5])), 'Czas liczymy w dni robocze od 8:00 do 16:00.');
  assert.equal(hoursText(windows([1, 6], 990)), 'Czas liczymy w te dni: poniedziałek i sobota, od 8:00 do 16:30.');
  assert.equal(daysOffText(['2026-12-24', '2026-12-25', '2027-01-01']), '24, 25 grudnia i 1 stycznia');
});

test('the five languages hold the same texts with the same values in them', () => {
  const flat = (group, prefix = '') => Object.entries(group).flatMap(([key, text]) => (typeof text === 'object' ? flat(text, `${prefix}${key}.`) : [[prefix + key, text]]));
  const values = (text) => [...new Set([...text.matchAll(/\{(\w+)/g)].map((match) => match[1]))].sort();
  const polish = new Map(flat(texts.pl));
  for (const locale of LOCALES) {
    const all = new Map(flat(texts[locale]));
    assert.deepEqual([...all.keys()].sort(), [...polish.keys()].sort(), `texts in ${locale}`);
    for (const [key, text] of all) {
      assert.ok(text.trim(), `${key} in ${locale} is empty`);
      assert.deepEqual(values(text), values(polish.get(key)), `${key} in ${locale}`);
      for (const [, forms] of text.matchAll(/\{\w+\|([^}]*)\}/g)) assert.equal(forms.split('|').length, locale === 'pl' ? 3 : 2, `forms of ${key} in ${locale}`);
    }
  }
});

test('every refusal the server can answer has its sentence in five languages', () => {
  const folder = ['tentaflow-core', 'src', 'project_studio', 'service'];
  const rust = readdirSync(join(REPO, ...folder)).filter((name) => name !== 'tests.rs').map((name) => source(...folder, name))
    .concat(source('tentaflow-core', 'src', 'dispatch', 'project_studio', 'service.rs')).join('\n');
  const notRefusals = [...SERVICE_NOTICE_KINDS, 'service_reports', 'service_report_entries', 'service_settings'];
  const codes = [...new Set([...rust.matchAll(/"(service_[a-z_]+)"/g)].map((match) => match[1]))].filter((code) => !notRefusals.includes(code));
  assert.deepEqual([...REFUSALS].sort(), codes.sort());
  for (const locale of LOCALES) assert.deepEqual(Object.keys(texts[locale].refused).sort(), codes, locale);
});

test('every step has its window, its line in the history and its notification', () => {
  const [, body] = /pub enum ServiceStep \{([\s\S]*?)\n\}/.exec(source('tentaflow-protocol', 'src', 'project_studio', 'service.rs'));
  const steps = [...body.matchAll(/^ {4}([A-Z]\w+),$/gm)].map((match) => match[1].replace(/(?!^)([A-Z])/g, '_$1').toLowerCase());
  assert.equal(steps.length, 14);
  const { step, history, notice } = texts.pl;
  assert.deepEqual(steps.filter((name) => name !== 'comment' && !step[name]), [], 'a comment has a field of its own');
  assert.deepEqual(steps.filter((name) => !['comment', 'category'].includes(name) && !history[name]), [], 'a comment is its own line, a category says which');
  assert.deepEqual(steps.filter((name) => name !== 'take_over' && !notice[name]), [], 'who repairs is not told to the other side');
});

test('a refusal fills in its numbers and an unknown failure keeps its own words', async () => {
  const refused = (code, params = {}) => Object.assign(new Error('raw'), { reason: { code, params } });
  assert.match(errorText(refused('service_text_long', { most: 10000 })), /10000 znaków/);
  assert.equal(errorText(refused('something_else')), 'raw');
  assert.equal(errorText(null), I18n.t('service_reports.failed'));
});
