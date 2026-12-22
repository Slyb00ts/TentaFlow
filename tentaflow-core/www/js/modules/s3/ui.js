// ===== File: modules/s3/ui.js - markup and windows shared by every screen of "Magazyn danych" =====
//
// The helpers return markup made of the application's own components and
// escape every value they are given: names of files, buckets and keys come
// from people and programs. `openWindow` is the one shape of window here: a
// refusal stays inside it, an unsaved change asks before it is dropped, and
// the keyboard goes back to where it was.

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { setAttr, setRowsIfChanged } from '/js/lib/dom-patch.js';
import { T } from '/js/modules/s3/format.js';
import { explain } from '/js/modules/s3/errors.js';
import '/js/components/tf-button.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-date-field.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-input.js';
import '/js/components/tf-progress-bar.js';
import '/js/components/tf-radio.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-segmented.js';
import '/js/components/tf-select.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-tag-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-window.js';

export const esc = escapeHtml;
export const common = (key) => I18n.t(`common.${key}`);

const atts = (o) => Object.entries(o).filter(([, v]) => v != null && v !== false && v !== '').map(([k, v]) => ` ${k}="${v === true ? '' : escapeAttr(v)}"`).join('');

export const ico = (id, cls = '') => `<svg class="icon${cls ? ` ${cls}` : ''}" aria-hidden="true"><use href="#i-${id}"></use></svg>`;

/** A button; `off` is the reason it cannot be pressed now, shown as its tooltip. */
export const btn = (label, o = {}) => `<tf-button${atts({
  'data-act': o.act, 'data-id': o.id, variant: o.variant || 'secondary', size: o.size, icon: o.icon, disabled: Boolean(o.off) || o.disabled, title: o.off || o.title, 'aria-label': o.aria, 'data-main': o.main,
})}>${esc(label)}</tf-button>`;

export const chip = (status, label, o = {}) => `<tf-chip size="sm" variant="outline"${atts({ status, dot: o.dot, label })}></tf-chip>`;
/** A picture of a number that stands next to it as text, so a reader of the screen skips it. */
export const bar = (value, tone, o = {}) => `<tf-progress-bar aria-hidden="true"${atts({ value: Math.round(value), tone, size: 'sm', 'data-bar': o.id })}></tf-progress-bar>`;
export const input = (role, label, value, o = {}) => `<tf-input${o.mono ? ' class="tb-mono-input"' : ''}${atts({
  'data-role': role, label, value, hint: o.hint, type: o.type, suffix: o.suffix, placeholder: o.placeholder, readonly: o.readonly, min: o.min, max: o.max, maxlength: o.maxlength, 'aria-label': o.aria, autocomplete: 'off', spellcheck: 'false',
})}></tf-input>`;
export const select = (role, label, options, value, o = {}) => `<tf-select${atts({ 'data-role': role, label, value, hint: o.hint, disabled: o.disabled, 'aria-label': o.aria })}>${options.map(([v, l]) => `<option value="${escapeAttr(v)}"${v === value ? ' selected' : ''}>${esc(l)}</option>`).join('')}</tf-select>`;
export const seg = (role, name, options, value) => `<tf-segmented size="md"${atts({ 'data-role': role, 'aria-label': name, value })}>${options.map(([v, l]) => `<option value="${escapeAttr(v)}">${esc(l)}</option>`).join('')}</tf-segmented>`;
export const toggle = (role, on, aria, o = {}) => `<tf-toggle${atts({ 'data-role': role, checked: Boolean(on), disabled: o.disabled, title: o.title, 'aria-label': aria })}></tf-toggle>`;
export const check = (role, label, o = {}) => `<tf-checkbox${atts({ 'data-role': role, label, checked: o.on })}></tf-checkbox>`;
export const radios = (role, label, value, list) => `<div class="field">${label ? `<label>${esc(label)}</label>` : ''}<tf-radio-group${atts({ 'data-role': role, value, 'aria-label': label })}>${list.map(([v, l, hint, o = {}]) => `<tf-radio${atts({ value: v, label: l, hint, disabled: o.disabled })}></tf-radio>`).join('')}</tf-radio-group></div>`;
export const dateField = (role, label, value, o = {}) => `<tf-date-field${atts({ 'data-role': role, label, value, hint: o.hint, min: o.min, max: o.max })}></tf-date-field>`;
export const disclosure = (label, body, o = {}) => `<tf-disclosure${atts({ label, open: o.open, 'data-role': o.role })}>${body}</tf-disclosure>`;
export const field = (label, body, hint = '') => `<div class="field"><label>${esc(label)}</label>${body}${hint ? `<div class="s3p-hint">${esc(hint)}</div>` : ''}</div>`;

/** A sentence. `html` is markup the caller has already escaped. */
export const text = (s) => `<p class="s3p-text">${esc(s)}</p>`;
export const textHtml = (html) => `<p class="s3p-text">${html}</p>`;
export const hint = (s) => `<div class="s3p-hint">${esc(s)}</div>`;
export const mono = (s) => `<span class="mono">${esc(s)}</span>`;
export const note = (html) => `<div class="tb-will-happen">${ico('info')}<div>${html}</div></div>`;

export const card = (icon, title, body, actions = '') => `<div class="section-card"><div class="section-card-head"><div class="title">${ico(icon)} ${esc(title)}</div>${actions ? `<div class="actions">${actions}</div>` : ''}</div>${body}</div>`;
export const vrow = (label, valueHtml, o = {}) => `<div class="tb-vrow"><div class="tb-vr-label">${esc(label)}</div><div><div class="tb-vr-value">${valueHtml}</div>${o.hint ? `<div class="tb-vr-hint">${esc(o.hint)}</div>` : ''}</div>${o.action ? `<div class="tb-vr-action">${o.action}</div>` : ''}</div>`;
export const vrows = (...rows) => `<div class="tb-vrows">${rows.filter(Boolean).join('')}</div>`;
export const tag = (s) => `<span class="s3p-tag">${esc(s)}</span>`;
/** A setting that is on or off, with what belongs to it under its name. */
export const setting = (toggleHtml, name, body) => `<div class="s3p-set">${toggleHtml}<div><div class="s3p-name">${esc(name)}</div>${body}</div></div>`;
export const dzRow = (descHtml, button) => `<div class="tb-dz-row"><div class="tb-dz-desc">${descHtml}</div>${button}</div>`;
export const dangerZone = (title, ...rows) => `<div class="tb-danger-zone"><h4>${ico('alert')} ${esc(title)}</h4><div class="s3-dz">${rows.filter(Boolean).join('')}</div></div>`;

/** One row of a short list that opens a page. */
export const item = (o) => `<a class="s3p-item" href="${escapeAttr(o.href)}"><span class="s3p-main"><span class="s3p-name">${esc(o.name)}</span>${o.sub ? `<span class="s3p-sub">${esc(o.sub)}</span>` : ''}</span>${ico('chevron-right')}</a>`;
export const list = (...items) => `<div class="s3p-list">${items.join('')}</div>`;

// ---- cells of a table (drawn inside its shadow root: css/s3-cells.css) ----
/** The name is the link of the whole row: the keyboard and a new tab work as on any link. */
export const nameCell = (name, sub, href) => `<div class="s3p-cell"><a href="${escapeAttr(href)}">${esc(name)}</a>${sub ? `<span>${esc(sub)}</span>` : ''}</div>`;
export const goCell = `<span class="s3p-go">${ico('chevron-right')}</span>`;
/** `columns`: `[key, label, { width, text }]`. */
export const table = (role, columns, o = {}) => `<tf-table${atts({ 'data-role': role, 'empty-message': o.empty })}>${columns.map(([key, label, c = {}]) => `<tf-column${atts({ key, label, width: c.width, renderer: c.text ? 'text' : 'html' })}></tf-column>`).join('')}</tf-table>`;
export const GO = ['go', '', { width: '44px' }];

export const loading = () => `<div class="s3p-loading" role="status"><tf-spinner></tf-spinner><span>${esc(T('common.loading'))}</span></div>`;
export const emptyState = (icon, title, message, actions = '') => `<tf-empty-state badge${atts({ icon, title, message })}>${actions}</tf-empty-state>`;

// ---- refusals ----

/** A refusal as a sentence, with the technical text behind "Szczegóły techniczne" when there is any. */
export function errorHtml(err) {
  const { text: sentence, tech } = explain(err);
  return `<div>${esc(sentence)}</div>${tech ? disclosure(T('common.tech'), `<div class="s3-tech"><code>${esc(tech)}</code></div>`) : ''}`;
}

export const errorBox = (err, actions = '') => `<div class="tb-window-error" role="alert">${ico('alert')}<div>${errorHtml(err)}${actions ? `<div class="s3p-act">${actions}</div>` : ''}</div></div>`;

/** A line above the content that says what to reckon with. */
export const warning = (message) => `<div class="s3p-warning" role="status">${ico('warning')}<span>${esc(message)}</span></div>`;

/** Why a button cannot be pressed now, as text beside it: a phone has no tooltip, and not every reader of the screen says one. */
export const whyOff = (reasons) => {
  const said = [...new Set(reasons.filter(Boolean))];
  return said.length ? `<div class="s3p-why">${said.map((s) => `<span>${esc(s)}</span>`).join('')}</div>` : '';
};

const lines = (all) => (all.length ? `<ul class="s3p-met-list">${all.map((s) => `<li>${esc(s)}</li>`).join('')}</ul>` : '');

/**
 * "Somebody was first", honestly: what they changed (`theirs`), where both
 * changed the same thing a choice between the two values (`clashes`:
 * `[{ id, what, theirs, mine, chosen }]`, radio groups `clash-<id>`), what a
 * save will leave (`result`, in `data-role="met-result"`), and what to do
 * (`then`). Nothing failed, so it is not drawn as an error.
 */
export const meetingBox = ({ title, theirs = [], clashes = [], result = [], lost = '', then }) => `<div class="s3p-met" role="status">${ico('info')}<div class="stack">
  <div><b>${esc(title)}</b></div>
  ${theirs.length ? `<div>${esc(T('met.theirs'))}${lines(theirs)}</div>` : ''}
  ${clashes.map((c) => `<div>${esc(T('met.both', { what: c.what }))}${radios(`clash-${c.id}`, '', c.chosen || '', [['theirs', T('met.keep_theirs', { value: c.theirs })], ['mine', T('met.keep_mine', { value: c.mine })]])}</div>`).join('')}
  ${lost}
  <div data-role="met-result">${resultHtml(result)}</div>
  <div>${esc(then)}</div></div></div>`;

/** "Po zapisie będzie tak:" and the lines. */
export const resultHtml = (result) => (result.length ? `<div>${esc(T('met.result'))}${lines(result)}</div>` : '');

/** The choices made in a meeting box: `{ [id]: 'mine' | 'theirs' | '' }`. */
export const choicesIn = (box, clashes) => Object.fromEntries(clashes.map((c) => [c.id, box.querySelector(`[data-role="clash-${c.id}"]`)?.value || '']));

// ---- copying ----

/** A value with its own copy button. */
export const copyRow = (label, value, o = {}) => `<div class="s3p-copy${o.copy ? ' is-wide' : ''}">${input(o.role || '', label, value, { readonly: true, mono: true, hint: o.hint })}${btn(o.copy || common('copy'), { icon: 'copy', act: 'copy', aria: o.copy ? '' : T('common.copy_what', { what: label }) })}</div>`;

export async function copyText(value) {
  try {
    await navigator.clipboard.writeText(value);
    toast(common('copied'), 'success');
    return true;
  } catch {
    toast(T('common.copy_failed'), 'error');
    return false;
  }
}

// ---- confirming with a name ----

// A field cannot hold a line break, and nobody sees a space at the end of a name.
const flat = (s) => String(s).replace(/[\r\n]+/g, '').trim();
export const retype = (name) => `<div class="confirm-type"><div class="field"><label>${T('common.retype', { name: `<span class="tb-retype-name">${esc(name)}</span>` })}</label>${input('retype', '', '', { mono: true, aria: T('common.retype', { name }) })}</div></div>`;
export const retyped = (w, name) => {
  const typed = w.$('[data-role="retype"]')?.value ?? '';
  return typed !== '' && flat(typed) === flat(name);
};

// ---- windows ----

let openerAct;
let touch = null;
/** The close button keeps its 13 px dot, but a finger may hit 44 px round it. */
function touchSheet() {
  if (!touch) {
    touch = new CSSStyleSheet();
    touch.replaceSync('@media (max-width: 767px), (pointer: coarse) { .tf-window-controls { margin-right: 4px; } .tf-window-control::after { content: ""; position: absolute; inset: -15.5px; border-radius: 50%; } }');
  }
  return touch;
}
/** After this long a window says that its change is still on the way. */
const SLOW_MS = 2000;
const focusable = (el) => el?.querySelector?.('button:not([disabled]), input:not([disabled]), a[href]') || el;

/**
 * One modal window. `on` maps a `data-act` to its handler, which may be async
 * and may throw: the window stays, shows why, and its buttons work again.
 * `ready(w)` says whether the main button (`main: true`) may be pressed;
 * `dirty(w)` whether something would be lost by closing. `close` answers a
 * wish to close before anything else and may return `true` to keep the window.
 * `onClosed` runs once, after the window is gone. `works` answers whether a
 * change goes on after the press that began it has ended.
 */
export function openWindow({ title, subtitle = '', icon, width = 560, body, footer, on = {}, wire = null, ready = null, dirty = null, close = null, works = null, onClosed = null }) {
  // The page may be drawn anew while the window is open, so the button that opened it is found again by what it
  // does. A window opened by another one goes back to where the first came from.
  const opener = document.activeElement?.closest?.('#s3-root [data-act]');
  if (opener || !document.querySelector('.s3-window')) openerAct = opener?.dataset.act;
  const el = document.createElement('tf-window');
  el.className = 'tb-window s3-window';
  for (const [k, v] of Object.entries({ title, subtitle, icon, buttons: 'close', modal: '', draggable: '', width: String(width), 'min-width': '320', 'initial-x': 'center', 'initial-y': 'center' })) if (v !== '' || k === 'modal' || k === 'draggable') el.setAttribute(k, v);
  el.innerHTML = `<div slot="body" class="stack"><div data-role="met"></div><div class="stack" data-role="content">${body}</div>
    <div class="s3p-loading" role="status" data-role="busy" hidden><tf-spinner></tf-spinner><span>${esc(T('common.working'))}</span></div>
    <div class="tb-window-error" role="alert" data-role="error" hidden>${ico('alert')}<div data-role="error-text"></div></div>
    <div class="s3p-met" role="alert" data-role="discard" hidden>${ico('alert')}<div class="stack"><div>${esc(T('common.discard'))}</div><div class="s3p-act">${btn(T('leave.drop'), { variant: 'danger', act: 'discard-yes' })}${btn(T('common.discard_back'), { act: 'discard-no' })}</div></div></div></div>
    <div slot="footer" data-role="footer">${footer}</div>`;
  let busy = false;
  let gone = false;
  el.__works = () => busy || Boolean(works?.());
  const w = {
    el,
    $: (sel) => el.querySelector(sel),
    role: (name) => el.querySelector(`[data-role="${name}"]`),
    get open() { return !gone; },
    get busy() { return busy; },
    /** Re-reads what the fields hold: the main button, and an old refusal that no longer applies. */
    sync() {
      const main = el.querySelector('[data-main]');
      if (main) main.toggleAttribute('disabled', busy || (ready ? !ready(w) : false));
    },
    content(html) { w.role('content').innerHTML = html; w.sync(); },
    footer(html) { w.role('footer').innerHTML = html; w.sync(); },
    error(err) {
      const box = w.role('error');
      box.hidden = !err;
      if (!err) return;
      w.role('error-text').innerHTML = typeof err === 'string' ? esc(err) : errorHtml(err);
      box.scrollIntoView?.({ block: 'nearest' });
    },
    /** Runs a change with the window's buttons off; `undefined` when it was refused. */
    async run(work) {
      if (busy) return undefined;
      busy = true;
      const buttons = [...el.querySelectorAll('tf-button:not([disabled])')];
      for (const b of buttons) b.setAttribute('disabled', '');
      w.error(null);
      w.role('discard').hidden = true;
      const slow = setTimeout(() => { if (!gone) w.role('busy').hidden = false; }, SLOW_MS);
      try {
        return await work(w);
      } catch (err) {
        if (!gone) w.error(err);
        return undefined;
      } finally {
        busy = false;
        clearTimeout(slow);
        if (!gone) {
          w.role('busy').hidden = true;
          for (const b of buttons) if (b.isConnected) b.removeAttribute('disabled');
          w.sync();
        }
      }
    },
    /** What somebody else has changed in the meantime, above the fields. */
    met(html) {
      w.role('met').innerHTML = html;
      w.role('met').scrollIntoView?.({ block: 'nearest' });
    },
    close() { el.close(true); },
  };
  el.addEventListener('close-request', (e) => {
    if (busy) { e.preventDefault(); return; }
    if (close?.(w) === true) { e.preventDefault(); return; }
    const ask = w.role('discard');
    if (!dirty || !ask.hidden || !dirty(w)) return;
    e.preventDefault();
    ask.hidden = false;
    ask.scrollIntoView?.({ block: 'nearest' });
  });
  el.addEventListener('closed', () => {
    gone = true;
    // What the fields held (a secret, a link) goes with them.
    el.replaceChildren();
    onClosed?.();
    requestAnimationFrame(() => {
      if (document.querySelector('.s3-window') || (document.activeElement && document.activeElement !== document.body)) return;
      const root = document.getElementById('s3-root');
      const again = openerAct ? root?.querySelector(`[data-act="${CSS.escape(openerAct)}"]`) : null;
      (again ? focusable(again) : root?.querySelector('h1'))?.focus?.();
    });
  });
  const edited = () => { w.role('discard').hidden = true; w.sync(); };
  el.addEventListener('input', edited);
  el.addEventListener('change', edited);
  el.addEventListener('click', (e) => {
    const b = e.target.closest?.('[data-act]');
    if (!b || b.hasAttribute('disabled') || busy) return;
    const { act } = b.dataset;
    if (act === 'copy') { copyText(b.closest('.s3p-copy').querySelector('tf-input').value); return; }
    if (act === 'cancel') { el.close(); return; }
    if (act === 'discard-yes') { el.close(true); return; }
    if (act === 'discard-no') { w.role('discard').hidden = true; focusable(w.role('content'))?.focus?.(); return; }
    if (on[act]) w.run(() => on[act](w, b));
  });
  el.addEventListener('keydown', (e) => {
    // Enter in a one-line field presses the main button, as in any form.
    if (e.key !== 'Enter' || e.defaultPrevented || e.target.tagName !== 'INPUT' || e.target.closest('tf-tag-input, tf-date-field, tf-multiselect, tf-checkbox, tf-radio-group, tf-toggle')) return;
    const main = el.querySelector('[data-main]:not([disabled])');
    if (main) { e.preventDefault(); main.click(); }
  });
  document.body.append(el);
  // The window draws its close button in its own shadow, where this page's styles do not reach: 44 px for a finger there too.
  if (el.shadowRoot && typeof CSSStyleSheet === 'function') el.shadowRoot.adoptedStyleSheets = [...el.shadowRoot.adoptedStyleSheets, touchSheet()];
  wire?.(w);
  w.sync();
  return w;
}

/** Takes every window away without a question: what they show and offer is not for this person any more. */
export function closeWindows() {
  for (const el of document.querySelectorAll('.s3-window')) el.close(true);
}
/** Whether a window is making a change now. */
export const windowWorks = () => [...document.querySelectorAll('.s3-window')].some((el) => el.__works());

export const cancelBtn = (label = common('cancel')) => btn(label, { variant: 'ghost', act: 'cancel' });
export const closeBtn = () => btn(common('close'), { variant: 'ghost', act: 'cancel' });
export const spacer = '<span class="s3-spacer"></span>';
/** Marks a field with what is wrong with it; an empty text takes the mark off. */
export const mark = (el, message) => { if (message) el.setAttribute('error', message); else el.removeAttribute('error'); };

// ---- lists the browser holds whole ----

export const PER_PAGE = 50;
/** Shows one page of `rows` in a table and answers which page it is (the last one, when the asked one is gone). */
export function fillTable(el, rows, page) {
  const pages = Math.max(1, Math.ceil(rows.length / PER_PAGE));
  const at = Math.min(page, pages);
  const many = rows.length > PER_PAGE;
  setAttr(el, 'page-size', many ? PER_PAGE : null);
  setAttr(el, 'total', many ? rows.length : null);
  setAttr(el, 'page', many ? at : null);
  setRowsIfChanged(el, rows.slice((at - 1) * PER_PAGE, at * PER_PAGE));
  return at;
}

/** Case and accents aside: "lukasz" finds "Łukasz". */
const plain = (s) => String(s).toLowerCase().replace(/ł/g, 'l').normalize('NFD').replace(/\p{M}/gu, '');
export const finds = (query, ...texts) => { const q = plain(query.trim()); return !q || texts.some((t) => plain(t || '').includes(q)); };
