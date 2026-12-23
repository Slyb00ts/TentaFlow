// ===== File: modules/scheduler/times.js - the times of a schedule: in words, and as the fields of its page =====
//
// The server stores a rule as a kind and an expression (scheduler/calendar.rs):
// `cron` = `minute hour day * weekdays` with 0 = Sunday, `interval` = `15m`,
// `once` = an instant. The page has a field for every part of it instead, so
// nobody types an expression.

import { I18n } from '/js/i18n.js';

const T = (key, params) => I18n.t(`scheduler.${key}`, params);

export const WHENS = ['daily', 'weekly', 'monthly', 'every', 'once'];
export const UNITS = ['m', 'h', 'd'];
/** From this day on some months do not have it. */
export const LAST_SAFE_DAY = 28;

/** The zone of this browser, the one a new schedule starts with. */
export const ownZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';

const two = (number) => String(number).padStart(2, '0');

/** An instant as the value of a `datetime-local` field, on the clock of this browser. */
const localMinute = (at) => `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}T${two(at.getHours())}:${two(at.getMinutes())}`;

export const NEW_TIMES = { when: 'daily', time: '07:00', weekdays: [1, 2, 3, 4, 5], day: 1, count: 15, unit: 'm', at: '' };

/** The fields a stored rule fills. */
export function timesOf({ schedule_kind: kind, schedule_expr: expression }) {
  if (kind === 'once') return { ...NEW_TIMES, when: 'once', at: localMinute(new Date(expression)) };
  if (kind === 'interval') {
    const [, count, unit] = /^(\d+)([smhd]?)$/.exec(expression) ?? [];
    return { ...NEW_TIMES, when: 'every', count: Number(count), unit: unit || 's' };
  }
  const [minute, hour, day, , weekdays] = expression.split(/\s+/);
  const time = `${two(hour)}:${two(minute)}`;
  if (weekdays !== '*') {
    return { ...NEW_TIMES, when: 'weekly', time, weekdays: weekdays.split(',').map((weekday) => Number(weekday) % 7) };
  }
  return day === '*' ? { ...NEW_TIMES, when: 'daily', time } : { ...NEW_TIMES, when: 'monthly', time, day: Number(day) };
}

/** The rule the fields say, or `{ problem }` with the field that is not filled in. */
export function ruleOf({ when, time, weekdays, day, count, unit, at }) {
  if (when === 'once') {
    const instant = new Date(at);
    if (Number.isNaN(instant.getTime())) return { problem: 'at' };
    return { schedule_kind: 'once', schedule_expr: instant.toISOString() };
  }
  if (when === 'every') {
    if (!Number.isInteger(count) || count < 1) return { problem: 'count' };
    return { schedule_kind: 'interval', schedule_expr: `${count}${unit}` };
  }
  const [hour, minute] = String(time).split(':').map(Number);
  if (!Number.isInteger(hour) || !Number.isInteger(minute)) return { problem: 'time' };
  if (when === 'weekly' && !weekdays.length) return { problem: 'weekdays' };
  const days = { daily: '* * *', weekly: `* * ${weekdays.join(',')}`, monthly: `${day} * *` }[when];
  return { schedule_kind: 'cron', schedule_expr: `${minute} ${hour} ${days}` };
}

/** Name of a day of the week, 0 = Sunday, in the language of the console. */
export function weekdayName(weekday, width = 'long') {
  // 4 January 1970 was a Sunday.
  const date = new Date(Date.UTC(1970, 0, 4 + weekday));
  return new Intl.DateTimeFormat(I18n.getLanguage(), { weekday: width, timeZone: 'UTC' }).format(date);
}

/** Monday first, as the week goes on every screen of the console. */
export const inWeekOrder = (weekdays) => [...weekdays].sort((a, b) => ((a + 6) % 7) - ((b + 6) % 7));

/** An instant in the zone of the schedule, or of this browser. */
export function moment(instant, timeZone, options = { dateStyle: 'medium', timeStyle: 'short' }) {
  const date = new Date(instant);
  if (!instant || Number.isNaN(date.getTime())) return '';
  return new Intl.DateTimeFormat(I18n.getLanguage(), { ...options, timeZone }).format(date);
}

/** "Every day at 07:00". The zone is named only where it is not the reader's own. */
export function timesInWords(job) {
  const times = timesOf(job);
  if (times.when === 'once') return T('words_once', { time: moment(job.schedule_expr) });
  if (times.when === 'every') return T(`words_every_${times.unit}`, { count: times.count });
  const time = times.time;
  const words = {
    daily: () => T('words_daily', { time }),
    weekly: () => T('words_weekly', { days: inWeekOrder(times.weekdays).map((weekday) => weekdayName(weekday, 'short')).join(', '), time }),
    monthly: () => T(times.day > LAST_SAFE_DAY ? 'words_monthly_last' : 'words_monthly', { day: times.day, time }),
  }[times.when]();
  return job.timezone && job.timezone !== ownZone() ? `${words} (${job.timezone})` : words;
}
