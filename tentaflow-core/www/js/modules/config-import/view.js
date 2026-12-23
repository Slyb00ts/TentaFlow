// ===== File: modules/config-import/view.js - how the preview of an import and its result look =====
//
// Only markup from data; what a click does is in modules/config-import.js.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { changeRows, keyOf, kindName, needText, reasonText, T } from '/js/modules/config-import/words.js';

const NEEDS_SHOWN = 3;

const button = (act, label, { variant = 'secondary', ...rest } = {}) => `
  <tf-button variant="${variant}" data-act="${act}" ${Object.entries(rest).map(([name, value]) => `${name}="${escapeAttr(value)}"`).join(' ')}>${escapeHtml(label)}</tf-button>`;

const head = (title, lead = '') => `
  <header class="config-import-head">
    ${button('back', T('back'), { variant: 'ghost', size: 'sm', icon: 'chevron-left' })}
    <h1>${escapeHtml(title)}</h1>
    ${lead ? `<p>${escapeHtml(lead)}</p>` : ''}
  </header>`;

const nameOf = (entry, note = '') => `
  <div class="config-import-name">${escapeHtml(entry.label)}
    <small>${escapeHtml(kindName(entry.table))}${note ? `. ${escapeHtml(note)}` : ''}</small>
  </div>`;

function needsHtml(needs, most = needs.length) {
  const texts = [...new Set(needs.map(needText))];
  const rest = texts.length - most;
  // One more line would say as much as "and 1 more".
  const shown = rest > 1 ? texts.slice(0, most) : texts;
  const more = rest > 1 ? `<li class="is-more">${escapeHtml(T('more', { count: rest }))}</li>` : '';
  return `<ul class="config-import-needs">${shown.map((text) => `<li>${escapeHtml(text)}</li>`).join('')}${more}</ul>`;
}

export const loadingHtml = () => `${head(T('title'))}<p class="config-import-note">${escapeHtml(T('loading'))}</p>`;

export const problemHtml = ({ title, message, again = false }) => `
  ${head(T('title'))}
  <tf-alert tone="danger" title="${escapeAttr(title)}" message="${escapeAttr(message)}">
    ${again ? `<div slot="actions">${button('reload', T('try_again'), { size: 'sm', icon: 'refresh' })}</div>` : ''}
  </tf-alert>`;

// ----- the preview -----

function rowHtml(entry, isNew) {
  const note = !isNew && !entry.keepsHistory ? T('no_history') : '';
  return `
    <li class="config-import-row${isNew ? '' : ' can-open'}" data-key="${escapeAttr(keyOf(entry))}">
      <tf-checkbox checked aria-label="${escapeAttr(T('select', { name: entry.label }))}"></tf-checkbox>
      ${nameOf(entry, note)}
      <tf-chip status="${isNew ? 'ok' : 'warn'}">${escapeHtml(T(isNew ? 'new' : 'changed'))}</tf-chip>
      ${needsHtml(entry.needs, NEEDS_SHOWN)}
      ${isNew ? '' : `<button type="button" class="config-import-open" aria-expanded="false" aria-label="${escapeAttr(T('show_changes', { name: entry.label }))}">
        <svg class="icon" aria-hidden="true"><use href="#i-chevron-right"/></svg></button>`}
    </li>`;
}

/** What the import changes in one thing; `templates` has the settings of every kind of block. */
export const changesHtml = (entry, templates) => `
  <div class="config-import-changes">
    <table>
      <thead><tr><td></td><th scope="col">${escapeHtml(T('now'))}</th><th scope="col">${escapeHtml(T('after'))}</th></tr></thead>
      <tbody>${changeRows(entry, templates).map(({ what, now, after }) => `
        <tr><th scope="row">${escapeHtml(what)}</th><td data-label="${escapeAttr(T('now'))}">${escapeHtml(now)}</td><td data-label="${escapeAttr(T('after'))}">${escapeHtml(after)}</td></tr>`).join('')}
      </tbody>
    </table>
    ${entry.keepsHistory ? `<p>${escapeHtml(T('history'))}</p>` : ''}
  </div>`;

const reasonsCard = (title, entries) => `
  <section class="card config-import-reasons">
    <div class="card-header"><h3>${escapeHtml(title)}</h3></div>
    <ul>${entries.map((entry) => `<li>${nameOf(entry)}<p>${escapeHtml(reasonText(entry.reason))}</p></li>`).join('')}</ul>
  </section>`;

function leadOf({ sourceName, exportedAt, fromFile }) {
  const time = new Intl.DateTimeFormat(I18n.getLanguage(), { dateStyle: 'medium', timeStyle: 'short' }).format(new Date(exportedAt));
  const from = T(`${fromFile ? 'lead_file' : 'lead_server'}${sourceName ? '' : '_unnamed'}`, { server: sourceName, time });
  return `${from} ${T('nothing_yet')}`;
}

export function previewHtml(preview, fresh, changed) {
  const rows = [...fresh.map((entry) => [entry, true]), ...changed.map((entry) => [entry, false])];
  const count = preview.unchangedCount;
  return `
    ${head(T('title'), leadOf(preview))}
    ${rows.length ? `
      <div class="card config-import-card">
        <div class="config-import-row is-head">
          <tf-checkbox checked data-act="all" aria-label="${escapeAttr(T('select_all'))}"></tf-checkbox>
          <span>${escapeHtml(I18n.t('common.name'))}</span><span>${escapeHtml(T('state'))}</span><span>${escapeHtml(T('todo_after'))}</span>
        </div>
        <ul class="config-import-list">${preview.order.map((entry) => rowHtml(entry, fresh.includes(entry))).join('')}</ul>
      </div>
      ${count ? `<p class="config-import-note">${escapeHtml(T('unchanged', { count }))}</p>` : ''}`
    : `<tf-empty-state icon="check-circle" title="${escapeAttr(T('nothing'))}" message="${escapeAttr(T('nothing_hint'))}"></tf-empty-state>`}
    ${preview.skipped.length ? reasonsCard(T('cannot'), preview.skipped) : ''}
    <div class="config-import-actions">
      ${rows.length ? button('import', T('import', { count: rows.length }), { variant: 'primary' }) : ''}
      ${button('back', rows.length ? I18n.t('common.cancel') : T('finish'))}
    </div>`;
}

// ----- the result -----

export function resultHtml({ imported, failed }) {
  const waiting = imported.filter((entry) => entry.needs.length);
  return `
    ${head(T(failed.length ? 'title_partly' : 'title_done'), T('imported', { count: imported.length }))}
    ${failed.length ? reasonsCard(T('failed'), failed) : ''}
    ${waiting.length ? `
      <section class="card config-import-reasons">
        <div class="card-header"><h3>${escapeHtml(T('todo'))}</h3></div>
        <ul>${waiting.map((entry) => `<li>${nameOf(entry)}${needsHtml(entry.needs)}</li>`).join('')}</ul>
      </section>` : imported.length ? `<p class="config-import-note">${escapeHtml(T('nothing_left'))}</p>` : ''}
    <div class="config-import-actions">
      ${failed.length ? button('reload', T('to_preview'), { variant: 'primary' }) : ''}
      ${button('back', T('finish'), { variant: failed.length ? 'secondary' : 'primary' })}
    </div>`;
}
