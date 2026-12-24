// ===== File: modules/project-service/words.js - service reports in words: time left, days, numbers and refusals =====

import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';

export const T = (key, vars) => I18n.t(`service_reports.${key}`, vars);

const DAY_MS = 86_400_000;
/** A day this far away is shown with its year. */
const YEAR_AFTER_MS = 180 * DAY_MS;

const format = (ms, options) => dateTimeFormat(uiLocale(), options).format(ms);

export const isSameDay = (a, b) => new Date(a).toDateString() === new Date(b).toDateString();

export const capital = (text) => text.charAt(0).toLocaleUpperCase(uiLocale()) + text.slice(1);

export const hourText = (ms) => format(ms, { hour: 'numeric', minute: '2-digit' });

/** `pon. 21 grudnia`, with the year when the day is far away. */
export function dayText(ms, nowMs) {
  const year = Math.abs(ms - nowMs) > YEAR_AFTER_MS ? { year: 'numeric' } : {};
  // Polish would put a comma after the shortened weekday: `pon., 21 grudnia`.
  return format(ms, { weekday: 'short', day: 'numeric', month: 'long', ...year }).replace(/^([^\s,]+\.),/, '$1');
}

/** The day of a `YYYY-MM-DD`, wherever the reader is. */
export const isoDayMs = (iso) => new Date(`${iso}T12:00:00`).getTime();

function dayWord(ms, nowMs) {
  if (isSameDay(ms, nowMs)) return T('today');
  if (isSameDay(ms, nowMs - DAY_MS)) return T('yesterday');
  return dayText(ms, nowMs);
}

/** When something happened: `dzisiaj, 10:45`. */
export const whenText = (ms, nowMs) => `${dayWord(ms, nowMs)}, ${hourText(ms)}`;

/** Until when: only the hour when it is today. */
export function untilText(ms, nowMs, { hour = true } = {}) {
  if (isSameDay(ms, nowMs)) return T('until', { when: hourText(ms) });
  return T('until', { when: hour ? `${dayText(ms, nowMs)}, ${hourText(ms)}` : dayText(ms, nowMs) });
}

/** Whole days, or hours under a day, or minutes under an hour. */
function amountOf(minutes, dayMinutes) {
  const whole = Math.abs(minutes);
  if (whole >= dayMinutes) return { unit: 'days', n: Math.floor(whole / dayMinutes) };
  if (whole >= 60) return { unit: 'hours', n: Math.floor(whole / 60) };
  return { unit: 'minutes', n: whole };
}

/** Whether the amount is easy to misread, because time stands still on the way. */
function countsWorkingTime(clock, { unit, n }, nowMs) {
  if (clock.unit === 'calendar_days') return false;
  if (unit !== 'days') return !isSameDay(clock.dueMs, nowMs);
  return clock.overDaysOff || Math.floor((nowMs - clock.dueMs) / DAY_MS) > n;
}

export const isLate = (clock, nowMs) => clock.dueMs < nowMs;

/** `zostało 5 dni roboczych` or `po terminie o 2 dni`. */
export function clockText(clock, nowMs) {
  const tone = isLate(clock, nowMs) ? 'late' : 'left';
  const amount = amountOf(clock.leftMinutes, clock.dayMinutes);
  if (!amount.n) return T(`${tone}_now`);
  const working = countsWorkingTime(clock, amount, nowMs) ? '_working' : '';
  return T(`${tone}_${amount.unit}${working}`, { n: amount.n });
}

/** An amount of time in full: `2 dni 3 godz. 15 min`. */
export function exactText(minutes, dayMinutes, unit) {
  const whole = Math.max(0, minutes);
  const days = unit === 'working_hours' ? 0 : Math.floor(whole / dayMinutes);
  const rest = whole - days * dayMinutes;
  const parts = [['days', days], ['hours', Math.floor(rest / 60)], ['minutes', rest % 60]]
    .filter(([, n]) => n > 0).map(([name, n]) => T(`exact_${name}`, { n }));
  return parts.join(' ') || T('exact_moment');
}

/** How many hours or days of the unit an overrun has begun; the contract counts each of them. */
export function startedUnits({ lateMinutes, dayMinutes, unit }) {
  return Math.max(1, Math.ceil(lateMinutes / (unit === 'working_hours' ? 60 : dayMinutes)));
}

const minuteText = (minute) => `${Math.floor(minute / 60)}:${String(minute % 60).padStart(2, '0')}`;

/** `Czas liczymy w dni robocze od 8:00 do 16:00.` */
export function hoursText({ weeklyWindows }) {
  const [first] = weeklyWindows;
  const days = [...new Set(weeklyWindows.map((window) => window.weekday))].sort();
  const same = weeklyWindows.length === days.length
    && weeklyWindows.every((window) => window.startMinute === first.startMinute && window.endMinute === first.endMinute);
  if (!same) return T('hours.various');
  const vars = { from: minuteText(first.startMinute), to: minuteText(first.endMinute) };
  if (days.join() === '1,2,3,4,5') return T('hours.weekdays', vars);
  const names = days.map((day) => dateTimeFormat(uiLocale(), { weekday: 'long' }).format(isoDayMs(`2031-11-${23 + day}`)));
  return T('hours.days', { ...vars, days: new Intl.ListFormat(uiLocale()).format(names) });
}

/** `24, 25 i 26 grudnia`: the month is said once. */
export function daysOffText(days) {
  const format = dateTimeFormat(uiLocale(), { day: 'numeric', month: 'long' });
  const names = days.map((iso, at) => {
    const next = days[at + 1];
    if (!next || next.slice(0, 7) !== iso.slice(0, 7)) return format.format(isoDayMs(iso));
    const parts = format.formatToParts(isoDayMs(iso));
    const day = parts.findIndex((part) => part.type === 'day');
    return parts[day].value + (parts[day + 1]?.value.startsWith('.') ? '.' : '');
  });
  return new Intl.ListFormat(uiLocale()).format(names);
}

/** `trzy zgłoszenia`: small numbers as words. */
export function numberWord(n) {
  return T('numbers').split('|')[n - 1] ?? String(n);
}

/** Codes of the refusals of the server; each has its sentence under `refused`. */
export const REFUSALS = [
  'service_arrival_range', 'service_category_first', 'service_category_reason', 'service_category_same',
  'service_comment_text', 'service_contractor_only', 'service_copy', 'service_customer_decides',
  'service_customer_only', 'service_day_off_reason', 'service_description_missing', 'service_element_missing',
  'service_hours', 'service_off', 'service_owner_only', 'service_reject_text', 'service_repair_text',
  'service_report_missing', 'service_reporter_email', 'service_reporter_email_missing', 'service_side_missing', 'service_step_passed', 'service_text_long',
  'service_time_range', 'service_wait_text', 'service_withdraw_text', 'service_workaround_text',
];

const UPLOAD_ERRORS = ['attachment_stream_reload', 'attachment_stream_unavailable', 'attachment_resume_file_mismatch'];

/** What happened and what to do, in the language of the page. */
export function errorText(error) {
  const code = error?.reason?.code;
  if (REFUSALS.includes(code)) return T(`refused.${code}`, error.reason.params ?? {});
  if (UPLOAD_ERRORS.includes(error?.message)) return I18n.t(`project_studio.${error.message}`);
  return String(error?.message || '').trim() || T('failed');
}
