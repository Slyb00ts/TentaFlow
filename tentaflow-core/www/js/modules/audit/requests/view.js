// ============ File: modules/audit/requests/view.js - How the list of requests and one request look. ============

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { factsHtml } from '/js/modules/audit/entry.js';
import { lasted, moment, outcome, requestName, sender } from './words.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-select.js';

const t = (key, vars) => I18n.t(`audit.requests.${key}`, vars);

const emptyHtml = (text, alert = false) => `<div class="empty-state audit-empty"${alert ? ' role="alert"' : ''}>${escapeHtml(text)}</div>`;

export const pageHtml = () => `
  <div class="card audit-card">
    <div class="audit-filters">
      <tf-searchbox data-f="search" placeholder="${escapeAttr(t('search'))}" debounce="300"></tf-searchbox>
      <tf-select data-f="result" value="">
        <option value="">${escapeHtml(t('any_result'))}</option>
        <option value="ok">${escapeHtml(t('only_ok'))}</option>
        <option value="refused">${escapeHtml(t('only_refused'))}</option>
        <option value="failed">${escapeHtml(t('only_failed'))}</option>
      </tf-select>
      <tf-input data-f="from" type="datetime-local" placeholder="${escapeAttr(I18n.t('audit.filter_from'))}"></tf-input>
      <tf-input data-f="to" type="datetime-local" placeholder="${escapeAttr(I18n.t('audit.filter_to'))}"></tf-input>
    </div>
  </div>
  <div data-part="notes"></div>
  <div class="card audit-list">
    <div class="audit-row audit-head">
      ${[I18n.t('audit.timestamp'), t('result'), I18n.t('audit.event'), I18n.t('audit.actor'), t('lasted')].map((name) => `<span>${escapeHtml(name)}</span>`).join('')}
    </div>
    <div data-part="rows">${emptyHtml(I18n.t('common.loading'))}</div>
  </div>
  <div class="audit-next"><tf-button variant="ghost" size="sm" data-part="more" hidden>${escapeHtml(t('more'))}</tf-button></div>`;

const rowHtml = (request, index) => {
  const [tone, word] = outcome(request.status);
  return `
    <div class="audit-row audit-open" data-request="${index}">
      <span class="ts">${escapeHtml(moment(request.timeMs))}</span>
      <span class="audit-sev ${tone}">${escapeHtml(word)}</span>
      <span><strong>${escapeHtml(requestName(request))}</strong></span>
      <span>${escapeHtml(sender(request))}</span>
      <span class="ts">${escapeHtml(lasted(request.durationMs))}</span>
    </div>`;
};

export const rowsHtml = (requests, filtered) => (requests.length
  ? requests.map(rowHtml).join('')
  : emptyHtml(t(filtered ? 'none_found' : 'none_yet')));

export const failedHtml = (message) => emptyHtml(message, true);

export const notesHtml = (notes) => notes.map((note) => `<p class="form-hint">${escapeHtml(note)}</p>`).join('');

export const requestHtml = (request) => `
  ${factsHtml([
    [I18n.t('audit.timestamp'), moment(request.timeMs)],
    [I18n.t('audit.event'), requestName(request)],
    [t('result'), outcome(request.status)[1]],
    [I18n.t('audit.actor'), sender(request, true)],
    [I18n.t('audit.ip'), request.from],
    [t('lasted'), lasted(request.durationMs)],
  ])}
  <details class="audit-more">
    <summary>${escapeHtml(I18n.t('audit.more'))}</summary>
    ${factsHtml([
      [t('path'), `${request.method} ${request.path}`],
      [t('status'), request.status],
      [I18n.t('audit.node'), request.nodeName || request.nodeId],
    ])}
  </details>`;
