// ===== File: flows-builder/send-email.js - The form of the "Send an e-mail" block, the same in a flow and in a process step. =====
//
// A value of the message stands in a text as `{payload.wynik}`. Nobody has to
// write it by hand: it is picked from a list and put where the cursor was.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { celPath } from './message-fields.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';

const t = (key) => I18n.t(`send_email.${key}`);

export const NODE_TYPE = 'send_email';

const field = (html) => `<div class="fb-field">${html}</div>`;
const label = (key) => `label="${escapeAttr(`${t(key)} *`)}"`;

const render = (config, readOnly) => `
  ${field(`<tf-input data-email="to" ${label('to')} value="${escapeAttr(config.to ?? '')}" placeholder="${escapeAttr(t('to_example'))}" hint="${escapeAttr(t('to_hint'))}"></tf-input>`)}
  ${field(`<tf-input data-email="subject" ${label('subject')} value="${escapeAttr(config.subject ?? '')}" placeholder="${escapeAttr(t('subject_example'))}"></tf-input>`)}
  ${field(`<tf-textarea data-email="text" ${label('text')} value="${escapeAttr(config.text ?? '')}" rows="6" autogrow></tf-textarea>`)}
  ${readOnly ? '' : field(`<tf-combobox free-input keep-typed clear-on-select data-role="insert" label="${escapeAttr(t('insert'))}" placeholder="${escapeAttr(t('insert_example'))}"></tf-combobox>
    <div class="fb-field-hint">${escapeHtml(t('insert_hint'))}</div>`)}
  <div class="fb-field-hint">${escapeHtml(t('server_hint'))}</div>`;

/**
 * Puts the form into `host` and keeps it in step with the configuration.
 * `config()` gives it as it is now, `change(patch)` stores a change. Answers
 * `offer(fields)`, which sets the values there are to pick from:
 * `[{ path, note }]`, the note already in words.
 */
export function mountSendEmail(host, { config, change, readOnly = false }) {
  host.innerHTML = render(config(), readOnly);
  // Where a picked value goes: the field that was written in last, at its cursor.
  let last = { key: 'text' };
  for (const el of host.querySelectorAll('[data-email]')) {
    const { email: key } = el.dataset;
    if (readOnly) el.setAttribute('disabled', '');
    el.addEventListener('focusout', (event) => {
      last = { key, at: [event.target.selectionStart, event.target.selectionEnd] };
    });
    el.addEventListener('change', (event) => {
      if (event.target === el) change({ [key]: key === 'text' ? el.value : el.value.trim() });
    });
  }
  const insert = host.querySelector('[data-role="insert"]');
  insert?.addEventListener('change', (event) => {
    const picked = String(event.detail?.value ?? '').trim();
    if (event.target !== insert || !picked) return;
    const el = host.querySelector(`[data-email="${last.key}"]`);
    const [from, to] = last.at ?? [el.value.length, el.value.length];
    const piece = `{${picked.replace(/^\{|\}$/g, '')}}`;
    el.value = el.value.slice(0, from) + piece + el.value.slice(to);
    last = { key: last.key, at: [from + piece.length, from + piece.length] };
    change({ [last.key]: el.value });
  });
  return {
    offer(fields) {
      if (insert) insert.options = fields.map(({ path, note }) => ({ value: celPath(path), label: celPath(path), description: note }));
    },
  };
}
