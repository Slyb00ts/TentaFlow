// =============================================================================
// File: modules/users/latest.js
// Purpose: "Refusals and changes" on the page of a person or a group: what was
//          refused to them and which of their rights changed lately, with a
//          filter. A click opens the entry; the rest is in the audit log.
// Example: mountLatest(host, { subjectType: 'user', subjectId: u.id, name: u.username })
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { entryRowHtml, showEntry } from '/js/modules/audit/entry.js';
import '/js/components/tf-select.js';

const LATEST = 20;

const t = (key) => I18n.t(`users.rights.${key}`);

export async function mountLatest(host, { subjectType, subjectId, name }) {
  let entries = [];
  host.innerHTML = `
    <div class="perm-section-head" data-finds>
      <span>${escapeHtml(t('latest'))}</span>
      <tf-select value="rights">
        <option value="rights">${escapeHtml(t('latest_all'))}</option>
        <option value="refusals">${escapeHtml(I18n.t('audit.kind_refusals'))}</option>
        <option value="changes">${escapeHtml(t('latest_changes'))}</option>
      </tf-select>
    </div>
    <div data-part="rows"></div>
    ${subjectType === 'user' ? `<p><a href="#/audit?${new URLSearchParams({ person: name })}">${escapeHtml(t('latest_more'))}</a></p>` : ''}`;
  const rows = host.querySelector('[data-part="rows"]');
  const load = async (kind) => {
    try {
      const said = await ApiBinary.one('auditLogListRequest', { subject: `${subjectType}:${subjectId}`, kind, offset: 0, limit: LATEST });
      entries = said.entries ?? [];
      rows.innerHTML = entries.length
        ? entries.map(entryRowHtml).join('')
        : `<div class="users-empty">${escapeHtml(t('latest_none'))}</div>`;
    } catch (err) {
      rows.innerHTML = `<div class="users-empty" role="alert">${escapeHtml(err.message)}</div>`;
    }
  };
  rows.addEventListener('click', (e) => {
    const row = e.target.closest('.audit-row');
    if (row) showEntry(entries[Number(row.dataset.idx)]);
  });
  host.querySelector('tf-select').addEventListener('change', (e) => load(e.detail.value));
  await load('rights');
}
