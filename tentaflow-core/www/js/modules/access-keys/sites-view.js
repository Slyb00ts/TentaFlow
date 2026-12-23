// ============ File: modules/access-keys/sites-view.js - How the list of websites that may use the API looks. ============

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-button.js';

const t = (key, vars) => I18n.t(`access_keys.sites.${key}`, vars);

const day = (ms) => new Date(Number(ms)).toLocaleDateString(I18n.getLanguage(), { dateStyle: 'short' });

const rowHtml = ({ address, addedAt, addedBy }) => `
  <tr>
    <td><div class="tf-account-name">${escapeHtml(address)}</div></td>
    <td class="sites-said">${escapeHtml(day(addedAt))}</td>
    <td class="sites-said">${escapeHtml(addedBy || '-')}</td>
    <td class="actions-col">
      <tf-button data-write variant="ghost" size="sm" icon="trash" data-site-remove="${escapeAttr(address)}" title="${escapeAttr(t('remove'))}"></tf-button>
    </td>
  </tr>`;

const tableHtml = (sites) => `
  <table class="tf-accounts-table">
    <thead><tr><th>${escapeHtml(t('col_site'))}</th><th>${escapeHtml(t('col_added'))}</th><th>${escapeHtml(t('col_by'))}</th><th></th></tr></thead>
    <tbody>${sites.map(rowHtml).join('')}</tbody>
  </table>`;

export const sitesHtml = (sites) => `
  <div class="tf-section-card">
    <div class="sites-head">
      <p class="section-sub">${escapeHtml(t('lead'))}</p>
      <tf-button data-write data-site-add variant="primary" size="sm" icon="plus">${escapeHtml(t('add'))}</tf-button>
    </div>
    ${sites.length ? tableHtml(sites) : `<div class="users-empty">${escapeHtml(t('empty'))}</div>`}
  </div>`;

export const failedHtml = (message) => `<div class="tf-section-card" role="alert">${escapeHtml(message)}</div>`;
