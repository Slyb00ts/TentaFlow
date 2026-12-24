// ===== File: modules/takeout/words.js - the takeout of all data in the reader's words =====
//
// The server names the parts, a refusal and a reason by a code
// (services/takeout, dispatch/takeout.rs). Nothing here touches the page.

import { I18n } from '/js/i18n.js';
import { uiLocale } from '/js/lib/date-format.js';

export const T = (key, params) => I18n.t(`takeout.${key}`, params);

const found = (key) => {
  const text = T(key);
  return text === `takeout.${key}` ? '' : text;
};

/** What the server takes, by the name of its folder. A new one stays visible under that name. */
const ICONS = {
  people: 'users', setup: 'settings', flows: 'flow', log: 'history', messages: 'message', projects: 'folder',
  documents: 'file-text', media: 'video', files: 'database', addons: 'puzzle', models: 'brain',
};

export const partIcon = (part) => ICONS[part] ?? 'folder';
export const partName = (part) => found(`part.${part}`) || part;
export const partHint = (part) => found(`part_hint.${part}`);

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'];

export function sizeText(bytes) {
  let size = Number(bytes);
  let unit = 0;
  while (size >= 1024 && unit < UNITS.length - 1) {
    size /= 1024;
    unit += 1;
  }
  const digits = unit > 0 && size < 10 ? 1 : 0;
  return `${size.toLocaleString(uiLocale(), { maximumFractionDigits: digits })} ${UNITS[unit]}`;
}

export const numberText = (number) => Number(number).toLocaleString(uiLocale());

export function leftText(seconds) {
  const minutes = Math.round(Number(seconds) / 60);
  if (minutes < 1) return T('left.moment');
  const hours = Math.floor(minutes / 60);
  if (!hours) return T('left.minutes', { minutes });
  return hours < 10 ? T('left.hours_minutes', { hours, minutes: minutes % 60 }) : T('left.hours', { hours });
}

/** The code of a refusal, '' for any other failure. */
export const refusal = (error) => /takeout_([a-z_]+)/.exec(String(error?.message))?.[1] ?? '';

export const refusalText = (code) => found(`refused.${code}`) || T('refused.internal');
export const problemText = (code) => found(`problem.${code}`) || T('problem.internal');
export const missedText = (code) => found(`missed.${code}`) || code;
