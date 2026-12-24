// =============================================================================
// File: js/components/tf-upload-list.js
// Description: <tf-upload-list> - the files being sent, under a <tf-file-input>
//              or anywhere else: name, how much of it went, how long it still
//              takes, and what can be done with it. The speed and the time left
//              are measured here from `sent`, so a screen only says how many
//              bytes went.
// Attributes:  summary - one line for the whole list above it (many files).
// Property:    items - [{ id, name, size, sent, state, error?, note?, icon? }];
//              state is waiting | sending | checking | done | error | stopped;
//              `speed` in bytes a second only when the screen knows it better.
//              Set it again on every progress; rows are updated in place.
// Events:      upload-stop, upload-retry, upload-remove { id }; stop on the
//              summary row carries no id and means all of them.
// Example:     <tf-upload-list summary></tf-upload-list>
//              list.items = files.map((f) => ({ id: f.key, name: f.name, size: f.size, sent: 0, state: 'waiting' }));
// =============================================================================

import { I18n } from '/js/i18n.js';
import { formatBytes, fmtDuration } from '/js/utils.js';
import { setAttr, setText } from '../lib/dom-patch.js';
import { safeIconName } from './icon-name.js';
import './tf-button.js';
import './tf-progress-bar.js';

const t = (key, vars) => I18n.t('components.upload_' + key, vars);
// The speed is that of the last seconds: an average from the start would keep
// promising the time of a network that has slowed down since.
const WINDOW_MS = 8000;
const RUNNING = new Set(['sending', 'checking', 'waiting']);

const ICONS = [
  [/\.(png|jpe?g|gif|webp|bmp|tiff?|svg|dcm)$/i, 'image'],
  [/\.(zip|tar|gz|7z|rar|zst)$/i, 'package'],
  [/\.(csv|xlsx?|parquet|tsv)$/i, 'table'],
  [/\.(mp4|mov|webm|avi|mkv)$/i, 'video'],
  [/\.(mp3|wav|ogg|flac|m4a)$/i, 'mic'],
  [/\.(gguf|safetensors|onnx|bin|pt)$/i, 'model'],
  [/\.(json|xml|ya?ml|js|py|rs|sql|hl7)$/i, 'file-code'],
];

function use(name) {
  return `<svg fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><use href="#i-${safeIconName(name)}"/></svg>`;
}

class TfUploadList extends HTMLElement {
  constructor() {
    super();
    this._items = [];
    this._rows = new Map();
    this._speeds = new Map();
  }

  get items() { return this._items; }
  set items(list) {
    this._items = Array.isArray(list) ? list : [];
    if (this._list) this._draw();
  }

  connectedCallback() {
    if (Object.prototype.hasOwnProperty.call(this, 'items')) { const list = this.items; delete this.items; this._items = list; }
    if (!this._list) {
      this._all = this._row('tf-upload tf-upload--all', 'upload');
      this._list = document.createElement('ul');
      this._list.className = 'tf-uploads';
      this.replaceChildren(this._all.el, this._list);
    }
    this._draw();
  }

  _row(className, icon, id = null) {
    const el = document.createElement(id === null ? 'div' : 'li');
    el.className = className;
    el.innerHTML = `<span class="tf-upload__icon">${use(icon)}</span><div class="tf-upload__words"><b></b><span></span></div><div class="tf-upload__acts"></div><tf-progress-bar size="sm"></tf-progress-bar>`;
    const act = (name, sprite) => {
      const b = document.createElement('tf-button');
      b.setAttribute('variant', 'ghost');
      b.setAttribute('size', 'sm');
      b.setAttribute('icon', sprite);
      b.setAttribute('aria-label', t(name));
      b.setAttribute('title', t(name));
      b.addEventListener('click', () => this.dispatchEvent(new CustomEvent(`upload-${name}`, { bubbles: true, detail: { id } })));
      return b;
    };
    const [name, says] = el.querySelectorAll('.tf-upload__words > *');
    const row = { el, name, says, bar: el.querySelector('tf-progress-bar'), stop: act('stop', 'x'), retry: act('retry', 'refresh'), remove: act('remove', 'trash') };
    el.querySelector('.tf-upload__acts').append(row.retry, row.stop, row.remove);
    return row;
  }

  /// Bytes a second over the last seconds, or 0 until there is something to measure.
  _speed(id, sent) {
    const now = performance.now();
    const seen = this._speeds.get(id) ?? [];
    if (!seen.length || seen.at(-1).sent !== sent) seen.push({ at: now, sent });
    while (seen.length > 2 && now - seen[0].at > WINDOW_MS) seen.shift();
    this._speeds.set(id, seen);
    const span = seen.at(-1).at - seen[0].at;
    return span > 400 ? Math.max(0, (seen.at(-1).sent - seen[0].sent) / span * 1000) : 0;
  }

  _progress(id, sent, size, given) {
    const parts = [t('of', { sent: formatBytes(sent), size: formatBytes(size) })];
    const speed = given ?? this._speed(id, sent);
    if (speed > 0) {
      parts.push(`${formatBytes(speed)}/s`);
      if (size > sent) parts.push(t('left', { time: fmtDuration((size - sent) / speed * 1000) }));
    }
    // A number never leaves its unit at the end of a line.
    return parts.map((part) => part.replaceAll(' ', '\u00a0')).join(' · ');
  }

  _says(item) {
    if (item.state === 'error') return item.error || t('failed');
    if (item.state === 'sending') return this._progress(item.id, item.sent || 0, item.size || 0, item.speed);
    if (item.state === 'done') return [formatBytes(item.size), item.note].filter(Boolean).join(' · ');
    return `${formatBytes(item.size)} · ${item.note || t(item.state)}`;
  }

  _draw() {
    const kept = new Set();
    this._items.forEach((item, i) => {
      kept.add(item.id);
      let row = this._rows.get(item.id);
      if (!row) {
        const icon = item.icon || ICONS.find(([ends]) => ends.test(item.name))?.[1] || 'file';
        row = this._row('tf-upload', icon, item.id);
        this._rows.set(item.id, row);
      }
      if (this._list.children[i] !== row.el) this._list.insertBefore(row.el, this._list.children[i] ?? null);
      this._drawRow(row, item.state, item.name, this._says(item), item.size ? (item.sent || 0) / item.size : 0);
    });
    for (const [id, row] of this._rows) if (!kept.has(id)) { row.el.remove(); this._rows.delete(id); this._speeds.delete(id); }
    this._drawAll();
  }

  _drawRow(row, state, name, says, part) {
    if (row.el.dataset.state !== state) row.el.dataset.state = state;
    setText(row.name, name);
    setAttr(row.name, 'title', name);
    setText(row.says, says);
    row.bar.hidden = state !== 'sending' && state !== 'checking';
    setAttr(row.bar, 'value', String(Math.round((state === 'checking' ? 1 : part) * 1000) / 10));
    setAttr(row.bar, 'aria-label', name);
    row.stop.hidden = !RUNNING.has(state);
    row.retry.hidden = state !== 'error' && state !== 'stopped';
    row.remove.hidden = RUNNING.has(state);
  }

  _drawAll() {
    const items = this._items;
    this._all.el.hidden = !this.hasAttribute('summary') || items.length < 2;
    if (this._all.el.hidden) return;
    const size = items.reduce((sum, item) => sum + (item.size || 0), 0);
    const sent = items.reduce((sum, item) => sum + (item.state === 'done' || item.state === 'checking' ? item.size : item.sent || 0), 0);
    const done = items.filter((item) => item.state === 'done').length;
    const failed = items.filter((item) => item.state === 'error').length;
    const running = items.some((item) => RUNNING.has(item.state));
    const speeds = items.filter((item) => item.state === 'sending' && item.speed > 0);
    const name = running ? t('sending_files', { count: items.length }) : t('sent_files', { count: done });
    const says = [t('files_done', { done, all: items.length }), running ? this._progress('', sent, size, speeds.length ? speeds.reduce((sum, item) => sum + item.speed, 0) : undefined) : formatBytes(size), failed ? t('files_failed', { count: failed }) : ''].filter(Boolean).join(' · ');
    this._drawRow(this._all, running ? 'sending' : failed ? 'error' : 'done', name, says, size ? sent / size : 0);
    this._all.retry.hidden = true;
    this._all.remove.hidden = true;
  }
}

customElements.define('tf-upload-list', TfUploadList);
export { TfUploadList };
