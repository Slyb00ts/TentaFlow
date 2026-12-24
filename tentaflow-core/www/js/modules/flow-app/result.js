// ===== File: modules/flow-app/result.js - what a flow made, shown to a person =====
//
// A model may answer with anything: a text, a few named numbers, a table, a picture, a file. Each is
// shown as what it is, and a structure too deep for a table stays an opening tree.

import { I18n } from '/js/i18n.js';
import { renderMarkdown } from '/js/lib/md-lite.js';
import { uiLocale } from '/js/lib/date-format.js';
import { downloadUrl } from '/js/lib/download.js';
import { formatSize } from '/js/lib/generated-documents.js';
import '/js/components/tf-button.js';
import '/js/components/tf-key-value.js';
import '/js/components/tf-mime-output.js';
import '/js/components/tf-table.js';

const T = (key, params) => I18n.t(`flow_app.${key}`, params);

const isPlain = (value) => value === null || typeof value !== 'object';
const isRecord = (value) => !isPlain(value) && !Array.isArray(value);
// More of them stay in the tree, which draws only what is open.
const ROWS_MAX = 500;
const COLUMNS_MAX = 12;

/** One value in the words of the language: a number, yes or no, a text. */
export function valueText(value) {
  if (value === null || value === undefined || value === '') return '-';
  if (typeof value === 'number') return value.toLocaleString(uiLocale(), { maximumFractionDigits: 6 });
  if (typeof value === 'boolean') return I18n.t(value ? 'common.yes' : 'common.no');
  return String(value);
}

/** What a person reads instead of a key: the name of the field with this id, or the key as words. */
function label(key, names) {
  if (names[key]) return names[key];
  const words = key.replace(/_+/g, ' ').trim() || key;
  return words.charAt(0).toUpperCase() + words.slice(1);
}

const node = (tag, className, text = '') => Object.assign(document.createElement(tag), { className, textContent: text });

function table(rows, names) {
  const keys = [...new Set(rows.flatMap(Object.keys))];
  if (keys.length > COLUMNS_MAX) return null;
  const el = document.createElement('tf-table');
  keys.forEach((key, index) => {
    const column = document.createElement('tf-column');
    column.setAttribute('key', `c${index}`);
    column.setAttribute('label', label(key, names));
    el.append(column);
  });
  el.rows = rows.map((row) => Object.fromEntries(keys.map((key, index) => [`c${index}`, valueText(row[key])])));
  return el;
}

function tree(value) {
  const el = document.createElement('tf-mime-output');
  el.setAttribute('aria-label', T('result'));
  el.bundle = { 'application/json': value };
  return el;
}

/** The element that shows a JSON value; `names` are the names of the fields of the form by their ids. */
export function valueNode(value, names = {}) {
  if (isPlain(value)) {
    const long = typeof value === 'string' && value.length > 60;
    if (!long) return node('p', 'fa-one', valueText(value));
    const text = node('div', 'fa-text');
    text.innerHTML = renderMarkdown(value);
    return text;
  }
  if (Array.isArray(value)) {
    if (value.length && value.every(isPlain)) return node('p', 'fa-values', value.map(valueText).join(', '));
    const rows = value.length <= ROWS_MAX && value.every((row) => isRecord(row) && Object.values(row).every(isPlain));
    return (value.length && rows && table(value, names)) || tree(value);
  }
  const keys = Object.keys(value);
  if (keys.length === 1 && keys[0] === 'text' && typeof value.text === 'string') return valueNode(value.text, names);
  if (!keys.length) return tree(value);
  const el = document.createElement('tf-key-value');
  el.entries = keys.map((key) => (isPlain(value[key])
    ? { key: label(key, names), value: valueText(value[key]) }
    : { key: label(key, names), valueNode: isRecord(value[key]) ? tree(value[key]) : valueNode(value[key], names) }));
  return el;
}

function save(url, name, blob) {
  const button = document.createElement('tf-button');
  for (const [key, value] of Object.entries({ variant: 'secondary', size: 'sm', icon: 'download', label: T('download', { size: formatSize(blob.size, I18n.getLanguage()) }) })) button.setAttribute(key, value);
  button.addEventListener('click', () => downloadUrl(url, name));
  return button;
}

/**
 * Shows a result (`{ mime, name, blob, sent }`) in `place` and returns what ends it. `name` is set for a
 * file; a file is never opened as a page.
 */
export function showResult(place, { mime, name, blob, sent }, names) {
  let url = null;
  const end = () => { if (url) URL.revokeObjectURL(url); };
  if (!mime) {
    place.append(node('p', 'fa-hint', T('no_result')));
    return end;
  }
  if (name !== null && name !== undefined) {
    url = URL.createObjectURL(blob);
    const [family] = mime.split('/');
    if (family === 'image') place.append(Object.assign(node('img', 'fa-media'), { src: url, alt: name || T('result') }));
    else if (family === 'audio' || family === 'video') place.append(Object.assign(node(family, 'fa-media'), { src: url, controls: true }));
    place.append(node('p', 'fa-values', name), save(url, name || T('file_name'), blob));
    return end;
  }
  blob.text().then((text) => {
    if (!place.isConnected) return;
    place.append(valueNode(JSON.parse(text), names));
    url = URL.createObjectURL(blob);
    place.append(save(url, `${T('file_name')} ${sent}.json`.replace(/[/\\:]/g, '-'), blob));
  });
  return end;
}
