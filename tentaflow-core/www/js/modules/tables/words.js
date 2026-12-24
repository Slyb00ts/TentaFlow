// ===== File: modules/tables/words.js - texts, numbers, dates and refusals of "Tabele i zapytania" =====
//
// A refusal is worded from `reason.code`, never from the server's English message;
// that one stands only under "Szczegóły techniczne". The programs behind the app are
// not named on a page a person works on.

import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';

export const T = (key, vars) => I18n.t(`tables.${key}`, vars);

const GB = 1024 ** 3;
const UNITS = ['B', 'KB', 'MB', 'GB'];

export const fmtNumber = (n) => new Intl.NumberFormat(uiLocale()).format(Number(n));

/** "48 KB", "3,5 MB", "16 GB", "7,4 TB": the largest unit below the size, one digit under ten. */
export function fmtSize(bytes) {
  const digits = (value) => new Intl.NumberFormat(uiLocale(), { maximumFractionDigits: value < 10 ? 1 : 0 });
  const gb = Number(bytes) / GB;
  if (gb >= 1000) return `${digits(gb / 1024).format(gb / 1024)} TB`;
  let value = Number(bytes);
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${digits(value).format(value)} ${UNITS[unit]}`;
}

export const fmtWhen = (ms) => dateTimeFormat(uiLocale(), { dateStyle: 'short', timeStyle: 'short' }).format(new Date(Number(ms)));

/** "2,1 sekundy", "14 sekund", "3 minuty". */
export function fmtDuration(ms) {
  const seconds = Number(ms) / 1000;
  if (seconds < 10) {
    const n = Math.max(0.1, Math.round(seconds * 10) / 10);
    return T('duration.seconds_fraction', { n: new Intl.NumberFormat(uiLocale(), { maximumFractionDigits: 1 }).format(n) });
  }
  if (seconds < 120) return T('duration.seconds', { n: Math.round(seconds) });
  return T('duration.minutes', { n: Math.round(seconds / 60) });
}

/** Every code a refusal of this app can carry; `words.test.js` keeps it next to the texts. */
export const REASONS = [
  'role', 'other_organization', 'internal', 'invalid', 'offline',
  'tables_off', 'tables_elsewhere', 'tables_no_store', 'tables_which_store', 'tables_other_store', 'tables_limit',
  'tables_not_there', 'tables_level', 'tables_collection', 'tables_collection_full', 'tables_last_manager',
  'tables_people_only', 'tables_schema_taken', 'tables_query_text',
  'tables_starting', 'tables_stopped', 'tables_store_off', 'tables_store_restarted', 'tables_store', 'tables_no_docker',
  'tables_docker_too_old', 'tables_docker', 'tables_no_images', 'tables_no_memory', 'tables_ended', 'tables_silent',
  'tables_door', 'tables_files', 'tables_catalog', 'tables_queries', 'tables_copy', 'tables_no_copy',
  'tables_newer_changed', 'tables_start_failed', 'tables_journal', 'tables_too_many_queries', 'tables_too_many_saved',
  'tables_no_column', 'tables_no_filter', 'tables_no_sort', 'tables_too_long',
];

/** Sentences too general to act on: the server's own words stand under them for an administrator. */
const DETAILED = new Set(['internal', 'tables_docker', 'tables_ended', 'tables_files', 'tables_catalog', 'tables_queries', 'tables_copy', 'tables_start_failed']);

export function reasonCode(err) {
  if (err?.reason?.code) return err.reason.code;
  const fault = err instanceof TypeError || err instanceof ReferenceError;
  return err instanceof Error && err.reason === undefined && !fault ? 'offline' : '';
}

const LIMIT_FIELDS = ['minutes', 'file_rows', 'memory_gb', 'journal_days'];

function wordsOf(code, p) {
  switch (code) {
    case 'tables_limit':
      return LIMIT_FIELDS.includes(p.field)
        ? T('error.tables_limit', { field: T(`limits.${p.field}`), least: fmtNumber(p.least), most: fmtNumber(p.most) })
        : T('error.invalid');
    case 'tables_level': return T(`error.tables_level_${p.level === 'manage' ? 'manage' : 'edit'}`);
    case 'tables_query_text': return T(p.why === 'too_long' ? 'error.query_too_long' : 'error.query_empty');
    case 'invalid': return ['name', 'description', 'text', 'level'].includes(p.field) ? T(`error.invalid_${p.field}`) : T('error.invalid');
    default: return T(`error.${code}`, p);
  }
}

/** `{ text, tech }`: the sentence, and what the server said when the sentence does not say enough. */
export function explain(err) {
  const code = reasonCode(err);
  const known = REASONS.includes(code);
  // A refusal the shell already worded (a missing right) comes without a reason, in the reader's words.
  if (!known && !code && err?.message && err?.code) return { text: String(err.message), tech: '' };
  const text = known ? wordsOf(code, err?.reason?.params || {}) : T('error.unknown');
  return { text, tech: !known || DETAILED.has(code) ? String(err?.message || '') : '' };
}

export const errorText = (err) => explain(err).text;

/** Every way a query ends (`TablesEnded::code`). */
export const ENDINGS = ['whole', 'more_rows', 'stopped', 'left', 'signed_out', 'rights_lost', 'no_right', 'time', 'memory', 'not_written', 'wrong', 'broken', 'failed'];

/** What a person reads when a query is over; empty when it simply gave its whole answer. */
export function endingText(ended, { rows = 0, minutes = 0, file = false } = {}) {
  if (!ended || ended.code === 'whole') return '';
  if (ended.code === 'more_rows') return T(file ? 'ended.more_rows_file' : 'ended.more_rows', { rows: fmtNumber(rows) });
  if (ended.code === 'time') return T('ended.time', { minutes: fmtNumber(minutes) });
  if (ended.code === 'wrong') return ended.said ? T('ended.wrong_said', { said: ended.said }) : T('ended.wrong');
  return T(`ended.${ENDINGS.includes(ended.code) ? ended.code : 'failed'}`);
}

/** The kind of a column in plain words ("tekst", "liczba", "data"); the exact type is in the details. */
export function kindName(kind) {
  const k = String(kind || '').toLowerCase();
  if (k.startsWith('varchar') || k.startsWith('char') || k === 'uuid' || k === 'json') return T('kind.text');
  if (/^(tinyint|smallint|integer|bigint)/.test(k)) return T('kind.whole');
  if (/^(real|double|decimal)/.test(k)) return T('kind.number');
  if (k === 'boolean') return T('kind.yes_no');
  if (k === 'date') return T('kind.date');
  if (k.startsWith('timestamp')) return T('kind.moment');
  if (k.startsWith('time')) return T('kind.time');
  if (k.startsWith('array') || k.startsWith('map') || k.startsWith('row')) return T('kind.nested');
  if (k === 'varbinary') return T('kind.bytes');
  return k;
}

export const levelName = (level) => (['view', 'edit', 'manage'].includes(level) ? T(`level.${level}`) : T('level.none'));
