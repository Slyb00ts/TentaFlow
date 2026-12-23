// ===== File: modules/s3/format.js - texts, sizes, dates and names of "Magazyn danych" =====

import { I18n } from '/js/i18n.js';
import { dateTimeFormat } from '/js/lib/intl-cache.js';
import { uiLocale } from '/js/lib/date-format.js';

export const T = (key, vars) => I18n.t(`s3.${key}`, vars);

export const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
export const GIB = 1024 ** 3;
export const TIB = 1024 ** 4;
const DAY_MS = 86_400_000;

const decimal = (n, digits) => new Intl.NumberFormat(uiLocale(), { maximumFractionDigits: digits, useGrouping: false }).format(n);

/** What separates the fraction in the reader's language. */
export const decimalMark = () => decimal(1.5, 1)[1];

export const fmtNumber = (n) => new Intl.NumberFormat(uiLocale()).format(n);

const unitOf = (bytes) => {
  let i = 0;
  let v = Number(bytes);
  // 1023.95 would print as "1024": the next unit says it better.
  while (v >= 1023.95 && i < UNITS.length - 1) { v /= 1024; i += 1; }
  return { value: v, unit: UNITS[i], digits: i === 0 || v >= 100 ? 0 : 1 };
};

/** "318 KiB", "4,2 KiB", "26 B". */
export function fmtSize(bytes) {
  const { value, unit, digits } = unitOf(bytes);
  return `${decimal(value, digits)} ${unit}`;
}

/** "18,4 z 50 TiB": the unit once, when both have the same. */
export function fmtUsed(used, limit) {
  const a = unitOf(used);
  const b = unitOf(limit);
  return T('size.used_of', { used: a.unit === b.unit ? decimal(a.value, a.digits) : fmtSize(used), limit: fmtSize(limit) });
}

/** The unit a limit is written in: the largest that keeps it at least 1. */
export function limitUnit(bytes) {
  return Number(bytes) > 0 && Number(bytes) < TIB ? 'GiB' : 'TiB';
}

export const limitText = (bytes, unit) => decimal(Number(bytes) / (unit === 'GiB' ? GIB : TIB), 3);

/**
 * The bytes of a typed limit: "50", "0,5", "500 GiB". A number alone is in
 * `unit`. `null` = nothing typed, `NaN` = not a size.
 */
export function parseSize(text, unit = 'TiB') {
  const typed = String(text ?? '').trim();
  if (!typed) return null;
  const m = /^(\d[\d\s]*(?:[.,]\d+)?)\s*(?:([kmgtp])i?b?|(b))?$/i.exec(typed);
  if (!m) return NaN;
  const power = m[3] ? 0 : m[2] ? 'kmgtp'.indexOf(m[2].toLowerCase()) + 1 : UNITS.indexOf(unit);
  const bytes = Math.round(Number(m[1].replace(/\s/g, '').replace(',', '.')) * 1024 ** power);
  return bytes > 0 ? bytes : NaN;
}

const dayOf = (ms) => new Date(ms).toDateString();

/** "18.12.2026" in the reader's own time zone. */
export function fmtDay(ms) {
  return dateTimeFormat(uiLocale(), { day: 'numeric', month: '2-digit', year: 'numeric' }).format(new Date(ms));
}

export function fmtTime(ms) {
  return dateTimeFormat(uiLocale(), { hour: 'numeric', minute: '2-digit' }).format(new Date(ms));
}

/** "18.12.2026, 9:31", and "dziś, 9:58" for the same day. */
export function fmtWhen(ms, nowMs = Date.now()) {
  const vars = { day: fmtDay(ms), time: fmtTime(ms) };
  return dayOf(ms) === dayOf(nowMs) ? T('time.today', vars) : T('time.at', vars);
}

/** The same for one of several versions: with seconds when another one shares its minute. */
const sharesMinute = (ms, all) => all.filter((t) => Math.floor(t / 60_000) === Math.floor(ms / 60_000)).length > 1;
const withSeconds = (ms) => dateTimeFormat(uiLocale(), { hour: 'numeric', minute: '2-digit', second: '2-digit' }).format(new Date(ms));

export function fmtWhenAmong(ms, all) {
  if (!sharesMinute(ms, all)) return fmtWhen(ms);
  return T(dayOf(ms) === dayOf(Date.now()) ? 'time.today' : 'time.at', { day: fmtDay(ms), time: withSeconds(ms) });
}

/** The hour alone, with seconds when another of `all` falls in the same minute. */
export const fmtTimeAmong = (ms, all) => (sharesMinute(ms, all) ? withSeconds(ms) : fmtTime(ms));

const dayAfter = (ms) => { const d = new Date(ms); d.setDate(d.getDate() + 1); return d.getTime(); };
/** Today or tomorrow. */
export const isSoon = (ms, nowMs = Date.now()) => [nowMs, dayAfter(nowMs)].some((d) => dayOf(ms) === dayOf(d));
/** The same moment inside a sentence: "dziś o 9:40", "jutro o 17:00", "18.12.2026 o 9:31". */
export const fmtWhenIn = (ms, nowMs = Date.now()) => T(!isSoon(ms, nowMs) ? 'time.at_in' : dayOf(ms) === dayOf(nowMs) ? 'time.today_in' : 'time.tomorrow_in', { day: fmtDay(ms), time: fmtTime(ms) });

/** "dziś" or the day alone. */
export const fmtDayOrToday = (ms, nowMs = Date.now()) => (dayOf(ms) === dayOf(nowMs) ? T('time.today_day') : fmtDay(ms));

/** Whole days that are left, rounded up: the last day counts as one. */
export const daysLeft = (ms, nowMs = Date.now()) => Math.ceil((ms - nowMs) / DAY_MS);

const pad = (n) => String(n).padStart(2, '0');

/** The day of a moment as `YYYY-MM-DD` in the reader's time zone (what tf-date-field holds). */
export function isoDay(ms) {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** The last millisecond of a picked day: "valid until 31.12" includes the 31st. */
export function endOfDay(iso) {
  const [y, m, d] = iso.split('-').map(Number);
  return new Date(y, m - 1, d, 23, 59, 59, 999).getTime();
}

/** The same day `years` later (29 February becomes 28). */
export function yearsLater(ms, years) {
  const d = new Date(ms);
  const day = d.getDate();
  d.setFullYear(d.getFullYear() + years);
  if (d.getDate() !== day) d.setDate(0);
  return d.getTime();
}

/** The end of an identifier, to tell apart two keys of one name. */
export const tailOf = (id) => `…${String(id).slice(-4)}`;
/** The names that more than one of them has. */
export const twins = (names) => new Set(names.filter((n, i) => names.indexOf(n) !== i));

/** "a, b i c" in the reader's language. */
export const fmtList = (names) => new Intl.ListFormat(uiLocale(), { type: 'conjunction' }).format(names);

/** What stands after the last `/`: the name the server asks to retype. */
export const fileName = (key) => String(key).slice(String(key).lastIndexOf('/') + 1);

/** `a/b/` of `a/b/c`, empty in the root. */
export const folderOf = (key) => String(key).slice(0, String(key).lastIndexOf('/') + 1);

/** The last folder of a prefix; a nameless one (a key that starts with `/`) is shown as `/`. */
export const folderName = (prefix) => {
  const path = String(prefix).replace(/\/$/, '');
  return path.slice(path.lastIndexOf('/') + 1) || '/';
};

/**
 * A folder as it is kept: `badania/2026/`. Only the `/` it ends with is added;
 * a `/` in front, two of them in a row or a space at an end name another folder.
 */
export const folderPath = (typed) => { const s = String(typed ?? ''); return !s || s.endsWith('/') ? s : `${s}/`; };

/** Whether a folder has a part nobody would see in a plain text. */
export const isOddFolder = (folder) => folder.split('/').slice(0, -1).some((part) => part === '' || part !== part.trim());

/** "badania/2026", the whole way; a name with an unseen part stands in quotes exactly as it is kept. */
export const folderShown = (folder) => (isOddFolder(folder) ? T('where.exact', { name: folder }) : folder.replace(/\/$/, ''));

/** Every folder on the way to `prefix`: `[{ name, prefix }]`. */
export function pathOf(prefix) {
  const out = [];
  let at = 0;
  for (let i = prefix.indexOf('/'); i >= 0; i = prefix.indexOf('/', i + 1)) {
    out.push({ name: prefix.slice(at, i) || '/', prefix: prefix.slice(0, i + 1) });
    at = i + 1;
  }
  return out;
}

/**
 * A browser folds `.` and `..` out of every address, also when they are
 * escaped: a link to such a key would ask for another file. Programs open it.
 */
export const isUnreachable = (key) => String(key).split('/').some((part) => part === '.' || part === '..');

const ICONS = {
  image: /\.(png|jpe?g|gif|webp|avif|bmp|tiff?|svg)$/i,
  'file-text': /\.(txt|md|csv|tsv|json|xml|log|ya?ml|html?|pdf|docx?|hl7)$/i,
};
export const fileIcon = (name) => Object.keys(ICONS).find((icon) => ICONS[icon].test(name)) || 'file';

/** The picture types every browser draws; `svg` is left to a download. */
const PICTURES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp', 'image/avif', 'image/bmp']);
const PICTURE_MAX = 20 * 1024 ** 2;
const typeOf = (contentType) => String(contentType || '').split(';')[0].trim().toLowerCase();
export const isPicture = (contentType, size) => PICTURES.has(typeOf(contentType)) && size <= PICTURE_MAX;

const TEXT_TYPE = /^(text\/.+|application\/(json|xml|yaml|x-yaml))$/;
/** Programs often send a file without its type, so its name counts too. What the bytes are is seen when they are read. */
const TEXT_NAME = /\.(txt|log|md|csv|tsv|json|xml|ya?ml)$/i;
export const isText = (contentType, name) => TEXT_TYPE.test(typeOf(contentType)) || TEXT_NAME.test(name);
/** Longer texts make a phone lay out for seconds, and are read in a program of their own. */
export const TEXT_MAX = 256 * 1024;
