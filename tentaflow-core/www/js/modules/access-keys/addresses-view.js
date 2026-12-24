// ============ File: modules/access-keys/addresses-view.js - How the list of addresses the API may be used from looks. ============

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';

const t = (key, vars) => I18n.t(`access_keys.addresses.${key}`, vars);

const day = (ms) => new Date(Number(ms)).toLocaleDateString(I18n.getLanguage(), { dateStyle: 'short' });

const keyText = ({ keyId, keyName }) => (keyId == null ? t('every_key') : keyName || t('key_gone'));

const rowHtml = (entry, index) => `
  <tr>
    <td><div class="tf-account-name">${escapeHtml(entry.network)}</div>${entry.note ? `<div class="sites-said">${escapeHtml(entry.note)}</div>` : ''}</td>
    <td>${escapeHtml(keyText(entry))}</td>
    <td><tf-chip status="${entry.allowed ? 'ok' : 'err'}" variant="soft" label="${escapeAttr(t(entry.allowed ? 'allowed' : 'forbidden'))}"></tf-chip></td>
    <td class="sites-said">${escapeHtml([day(entry.addedAt), entry.addedBy].filter(Boolean).join(', '))}</td>
    <td class="actions-col">
      <tf-button data-write variant="ghost" size="sm" icon="trash" data-address-remove="${index}" title="${escapeAttr(t('remove'))}"></tf-button>
    </td>
  </tr>`;

const tableHtml = (entries) => `
  <table class="tf-accounts-table">
    <thead><tr><th>${escapeHtml(t('col_address'))}</th><th>${escapeHtml(t('col_key'))}</th><th>${escapeHtml(t('col_access'))}</th><th>${escapeHtml(t('col_added'))}</th><th></th></tr></thead>
    <tbody>${entries.map(rowHtml).join('')}</tbody>
  </table>`;

/** What the whole list means, in one or two sentences. */
export function meaning(entries) {
  if (!entries.length) return t('from_anywhere');
  const general = entries.some(({ keyId, allowed }) => keyId == null && allowed);
  const own = entries.some(({ keyId, allowed }) => keyId != null && allowed);
  const forbidden = entries.some(({ allowed }) => !allowed);
  return [
    general ? t('only_listed') : t(forbidden ? 'anywhere_but' : 'from_anywhere'),
    own ? t('own_only') : '',
  ].filter(Boolean).join(' ');
}

export const addressesHtml = ({ addresses, yours }) => `
  <div class="tf-section-card">
    <div class="sites-head">
      <p class="section-sub">${escapeHtml(meaning(addresses))}</p>
      <tf-button data-write data-address-add variant="primary" size="sm" icon="plus">${escapeHtml(t('add'))}</tf-button>
    </div>
    ${addresses.length ? tableHtml(addresses) : `<div class="users-empty">${escapeHtml(t('empty'))}</div>`}
    <p class="addresses-foot">${escapeHtml([yours && t('yours', { address: yours }), t('s3')].filter(Boolean).join(' '))}</p>
  </div>`;

export const failedHtml = (message) => `<div class="tf-section-card" role="alert">${escapeHtml(message)}</div>`;
