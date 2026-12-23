// ===== File: flows-builder/panel.js - what every state of the details panel is made of: its head, its rows, its controls =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { button, icon } from '/js/lib/workspace.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-disclosure.js';

/** The panel of one thing: what it is, its name, its tabs, the open one. */
export function panelHtml({ icon: sprite, type, title, sub = '', menu = true, tabs = [], tab = '', body = '' }) {
  return `<div class="os-grip-bar" data-role="grip"></div>
    <header>
      <div class="os-panel-bar"><span class="os-panel-type">${icon(sprite)}<span>${escapeHtml(type)}</span></span><span class="tf-toolbar-spacer"></span>
        ${menu ? button('panel-menu', I18n.t('bpmn.more_actions'), { variant: 'ghost', icon: 'more', only: 'icon', menu: true }) : ''}${button('panel-toggle', I18n.t('flows.panel_close'), { variant: 'ghost', icon: 'panel-right', only: 'icon' })}</div>
      <h2 data-role="panel-title">${escapeHtml(title)}</h2>
      <div class="os-panel-sub">${sub}</div>
      ${tabs.length > 1 ? `<tf-tabs class="os-panel-tabs" variant="underline" value="${escapeAttr(tab)}" aria-label="${escapeAttr(title)}">${tabs.map(({ id, label, count, warn }) => `<tf-tab id="${id}" label="${escapeAttr(label)}"${count ? ` count="${count}"` : ''}${warn ? ' count-tone="hot"' : ''}></tf-tab>`).join('')}</tf-tabs>` : ''}
    </header>
    <div class="os-panel-body fb-panel-body" data-role="body">${body}</div>`;
}

/** Tells `open` which tab was chosen; the head stays as it is. */
export const onPanelTab = (root, open) => root.querySelector('.os-panel-tabs')?.addEventListener('change', (event) => {
  if (event.target.matches('.os-panel-tabs')) open(event.detail.value);
});

const attrs = (list) => Object.entries(list).map(([name, value]) => (value === true ? ` ${name}` : value === false || value === null || value === undefined ? '' : ` ${name}="${escapeAttr(String(value))}"`)).join('');

/** Rows of a form: the caption on the left, the control beside it. */
export const formHtml = (rows) => `<div class="os-form is-panel">${rows.filter(Boolean).join('')}</div>`;
export const row = (label, control, hint = '') => `<span class="os-label">${escapeHtml(label)}</span><div class="os-control">${control}</div>${hint ? `<div class="os-hint">${escapeHtml(hint)}</div>` : ''}`;

/** Controls carry `data-k`, the path of what they set; `onControls` hands it to one place. */
export const textInput = (key, value, label, { placeholder = '', type = 'text', suffix = '', min, max, disabled = false, error = '' } = {}) => `<tf-input${attrs({ 'data-k': key, value: value ?? '', 'aria-label': label, placeholder: placeholder || null, type, suffix: suffix || null, min, max, disabled, error: error || null })}></tf-input>`;
export const textArea = (key, value, label, { placeholder = '', rows = 3, disabled = false } = {}) => `<tf-textarea${attrs({ 'data-k': key, value: value ?? '', 'aria-label': label, placeholder: placeholder || null, rows, autogrow: true, disabled })}></tf-textarea>`;
export const select = (key, options, value, label, { disabled = false } = {}) => `<tf-select${attrs({ 'data-k': key, value: value ?? '', 'aria-label': label, disabled })}>${options.map(([id, name, off]) => `<option value="${escapeAttr(id)}"${off ? ' disabled' : ''}${String(id) === String(value ?? '') ? ' selected' : ''}>${escapeHtml(name)}</option>`).join('')}</tf-select>`;
export const toggle = (key, checked, label, { disabled = false } = {}) => `<tf-toggle${attrs({ 'data-k': key, label, checked: !!checked, disabled })}></tf-toggle>`;
export const hint = (text) => `<div class="os-hint">${escapeHtml(text)}</div>`;
export const section = (label, sprite = '') => `<div class="os-section">${sprite ? icon(sprite) : ''}${escapeHtml(label)}</div>`;
export const note = (text, tone = 'warn') => `<div class="os-note${tone ? ` is-${tone}` : ''}">${icon(tone === 'info' ? 'info' : 'alert')}<span>${escapeHtml(text)}</span></div>`;
export const properties = (rows) => `<dl class="os-props">${rows.filter(Boolean).map(([name, html]) => `<dt>${escapeHtml(name)}</dt><dd>${html}</dd>`).join('')}</dl>`;
export const link = (act, label, id = '') => button(act, label, { variant: 'link', id });

/** A folded part of a panel; what is open stays open when the panel is drawn again. */
export const fold = (label, note, body, open) => `<tf-disclosure class="fb-adv" data-fold label="${escapeAttr(label)}"${note ? ` note="${escapeAttr(note)}"` : ''}${open ? ' open' : ''}>${body}</tf-disclosure>`;

const CONTROLS = 'TF-INPUT,TF-TEXTAREA,TF-SELECT,TF-TOGGLE,TF-DATE-FIELD,TF-COMBOBOX,TF-SEGMENTED';
/** Calls `set(key, value, control)` for every finished change of a control under `root`; one listener for every redraw. */
export function onControls(root, set) {
  root.addEventListener('change', (event) => {
    const control = event.target;
    if (!control.matches?.(CONTROLS) || !control.dataset.k) return;
    set(control.dataset.k, control.tagName === 'TF-TOGGLE' ? event.detail.checked : control.value, control);
  });
}

/** Draws the panel again without moving the reader: the scroll and the control in use stay. */
export function keepPlace(root, draw) {
  const body = root.querySelector('[data-role="body"]');
  const top = body?.scrollTop ?? 0;
  const key = root.contains(document.activeElement) ? document.activeElement.closest('[data-k]')?.dataset.k : null;
  draw();
  const next = root.querySelector('[data-role="body"]');
  if (next) next.scrollTop = top;
  if (key) root.querySelector(`[data-k="${CSS.escape(key)}"]`)?.focus?.({ preventScroll: true });
}
