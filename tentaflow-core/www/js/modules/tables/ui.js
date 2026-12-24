// ===== File: modules/tables/ui.js - markup and windows shared by the pages of "Tabele i zapytania" =====
//
// Every value is escaped here: names of collections, tables and columns, and the
// values of rows, come from people. A window keeps its refusal inside it and its
// buttons off while a change is on its way.

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { T, explain } from '/js/modules/tables/words.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-spinner.js';
import '/js/components/tf-window.js';

export const esc = escapeHtml;
export const attr = escapeAttr;

const atts = (o) => Object.entries(o).filter(([, v]) => v != null && v !== false && v !== '').map(([k, v]) => ` ${k}="${v === true ? '' : escapeAttr(v)}"`).join('');

export const ico = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"></use></svg>`;

export const btn = (label, o = {}) => `<tf-button${atts({
  'data-act': o.act, 'data-id': o.id, variant: o.variant || 'secondary', size: o.size, icon: o.icon, disabled: Boolean(o.disabled), title: o.title, 'data-main': o.main,
})}>${esc(label)}</tf-button>`;

export const chip = (status, label) => `<tf-chip size="sm" variant="outline" dot${atts({ status, label })}></tf-chip>`;

/** A refusal: the sentence, and the server's words under "Szczegóły techniczne" when they say more. */
export function errorHtml(err) {
  const { text, tech } = explain(err);
  return `<div>${esc(text)}</div>${tech ? `<details class="tq-tech"><summary>${esc(T('technical'))}</summary><pre>${esc(tech)}</pre></details>` : ''}`;
}

export const alertBox = (tone, html) => `<div class="tq-alert tq-alert--${tone}" role="${tone === 'danger' ? 'alert' : 'status'}">${ico(tone === 'danger' ? 'alert' : 'info')}<div>${html}</div></div>`;

export const loading = () => `<div class="tq-loading" role="status"><tf-spinner size="md"></tf-spinner></div>`;

/**
 * A window with a form. `on[act](w)` runs for a button with `data-act`; a change goes through `w.run(work)`, which
 * keeps the buttons off and shows a refusal inside the window.
 */
export function openWindow({ title, width = 520, body, footer, on = {} }) {
  const el = document.createElement('tf-window');
  el.className = 'tq-window';
  for (const [k, v] of Object.entries({ title, buttons: 'close', modal: '', width: String(width), 'min-width': '320', 'initial-x': 'center', 'initial-y': 'center' })) el.setAttribute(k, v);
  el.innerHTML = `<div slot="body" class="tq-window-body"><div data-role="content">${body}</div>
    <div class="tq-alert tq-alert--danger" role="alert" data-role="error" hidden>${ico('alert')}<div data-role="error-text"></div></div></div>
    <div slot="footer" class="tq-window-footer">${footer}</div>`;
  let busy = false;
  const w = {
    el,
    $: (sel) => el.querySelector(sel),
    error(err) {
      const box = el.querySelector('[data-role="error"]');
      box.hidden = !err;
      if (err) el.querySelector('[data-role="error-text"]').innerHTML = typeof err === 'string' ? esc(err) : errorHtml(err);
    },
    async run(work) {
      if (busy) return undefined;
      busy = true;
      const buttons = [...el.querySelectorAll('tf-button:not([disabled])')];
      for (const b of buttons) b.setAttribute('disabled', '');
      w.error(null);
      try {
        return await work(w);
      } catch (err) {
        if (el.isConnected) w.error(err);
        return undefined;
      } finally {
        busy = false;
        for (const b of buttons) if (b.isConnected) b.removeAttribute('disabled');
      }
    },
    close() { el.close(true); },
  };
  el.addEventListener('close-request', (e) => { if (busy) e.preventDefault(); });
  el.addEventListener('click', (e) => {
    const act = e.target.closest('[data-act]')?.dataset.act;
    if (act === 'cancel') w.close();
    else if (act && on[act]) on[act](w, e);
  });
  document.body.appendChild(el);
  return w;
}
