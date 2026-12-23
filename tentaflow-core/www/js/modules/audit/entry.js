// =============================================================================
// File: modules/audit/entry.js
// Purpose: One entry of the log as a line of a list and as a window with
//          everything it says. Used by the log and by the page of a person.
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';
import { Router } from '/js/router.js';
import { changeOf, detailsOf, reasonOf, whatAbout, whatHappened, whoDidIt } from '/js/modules/audit/words.js';
import '/js/components/tf-button.js';

/** A guess for an entry stored without a severity. */
function severityForAction(action) {
  const a = String(action || '').toLowerCase();
  if (a.includes('error') || a.includes('fail') || a.includes('deny') || a.includes('reject')) return 'err';
  if (a.includes('warn') || a.includes('rate') || a.includes('offline')) return 'warn';
  if (a.includes('success') || a.includes('ok') || a.includes('create') || a.includes('pair') || a.includes('rotation') || a.includes('accept')) return 'ok';
  return 'info';
}

const STORED_SEVERITY = { info: 'info', ok: 'ok', warning: 'warn', warn: 'warn', error: 'err', err: 'err', critical: 'err', fatal: 'err' };

/**
 * The chip of a row: the severity the row was stored with when it has one ("warning" is `warn`,
 * "error" and "critical" are `err`), otherwise the guess from the action's name.
 */
export function severityOf(entry) {
  const stored = STORED_SEVERITY[String(entry?.severity ?? '').trim().toLowerCase()];
  return stored ?? severityForAction(entry?.action);
}

function formatTimestamp(ts) {
  if (!ts) return '-';
  const d = new Date(ts.includes('T') ? ts : ts.replace(' ', 'T') + 'Z');
  if (Number.isNaN(d.getTime())) return ts;
  return d.toLocaleString(I18n.getLanguage(), {
    year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit', second: '2-digit',
  });
}

/** One line of a list of entries; `index` is what the click finds it by. */
export function entryRowHtml(entry, index) {
  const sev = severityOf(entry);
  const about = whatAbout(entry);
  return `
    <div class="audit-row" data-idx="${index}" style="cursor: pointer;">
      <span class="ts">${escapeHtml(formatTimestamp(entry.timestamp))}</span>
      <span class="audit-sev ${sev}">${escapeHtml(I18n.t('audit.sev_' + sev))}</span>
      <span><strong>${escapeHtml(whatHappened(entry))}</strong>${about ? `<br><span class="audit-about">${escapeHtml(about)}</span>` : ''}</span>
      <span>${escapeHtml(whoDidIt(entry))}</span>
      <span class="ts">${escapeHtml(entry.ipAddress ?? '-')}</span>
    </div>`;
}

export function showEntry(entry) {
  // Written by events/audit_outbox.rs for flow-run rows only; an entry from
  // another writer has none and the row says so rather than inventing a link.
  const correlationId = entry.correlationId ?? null;
  const details = detailsOf(entry);
  const change = changeOf(details);
  const rows = [
    [I18n.t('audit.timestamp'), formatTimestamp(entry.timestamp)],
    [I18n.t('audit.event'), whatHappened(entry)],
    [I18n.t('audit.reason_label'), reasonOf(details)],
    [I18n.t('audit.change_from'), change?.from],
    [I18n.t('audit.change_to'), change?.to],
    [I18n.t('audit.repeats'), details.first_at && I18n.t('audit.repeats_between', {
      count: details.count, from: formatTimestamp(details.first_at), to: formatTimestamp(details.last_at),
    })],
    [I18n.t('audit.actor'), whoDidIt(entry)],
    [I18n.t('audit.with_key'), details.by],
    [I18n.t('audit.ip'), entry.ipAddress],
    [I18n.t('audit.addon'), entry.addonId],
    [I18n.t('audit.action'), entry.action],
    [I18n.t('audit.resource'), entry.resource],
    [I18n.t('audit.user'), entry.userId],
    [I18n.t('audit.node'), entry.nodeId],
    [I18n.t('audit.correlation'), correlationId],
  ].filter(([, value]) => value != null && value !== '');
  const html = `
    <div class="audit-facts">
      ${rows.map(([k, v]) => `<div>${escapeHtml(String(k))}</div><div>${escapeHtml(String(v))}</div>`).join('')}
    </div>
    ${correlationId ? `<div style="margin-top: 12px;" id="audit-detail-actions">
      <tf-button variant="secondary" size="sm" icon="clock-glance" id="audit-open-events">
        ${escapeHtml(I18n.t('audit.open_events'))}
      </tf-button>
    </div>` : ''}
    ${entry.details ? `<div style="margin-top: 14px;">
      <div style="color: var(--text-3); font-size: 12px; margin-bottom: 6px;">${escapeHtml(I18n.t('audit.details'))}</div>
      <pre style="background: var(--bg-2); padding: 10px; border-radius: 6px; overflow: auto; max-height: 320px; font-size: 12px; white-space: pre-wrap; word-break: break-all;">${escapeHtml(tryPrettyJson(entry.details))}</pre>
    </div>` : ''}
  `;
  // TfWindow.open takes `body` and accepts a Node; building the node here is
  // what lets the deep link be a real tf-button. The value column escapes every
  // string, so an interactive control can never come out of a stored value.
  const bodyEl = document.createElement('div');
  bodyEl.innerHTML = html;
  bodyEl.querySelector('#audit-open-events')?.addEventListener('click', () => {
    Router.navigate('events', { correlation: correlationId });
  });

  TfWindow.open({
    title: I18n.t('audit.detail_title', { id: entry.id }),
    body: bodyEl,
    width: 640,
  });
}

function tryPrettyJson(s) {
  try {
    const parsed = JSON.parse(s);
    return JSON.stringify(parsed, null, 2);
  } catch {
    return String(s);
  }
}
