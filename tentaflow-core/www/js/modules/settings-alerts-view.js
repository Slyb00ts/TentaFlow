// ===== File: modules/settings-alerts-view.js - how the tab "Notifications" of the settings looks =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';

export const t = (key, vars) => I18n.t(`settings.alerts.${key}`, vars);

/** The parts of the program people are told about, in the order of the screen. */
export const ABOUT = ['services', 'nodes', 'storage', 'flows', 'security'];
const PROBLEMS = new Set(['no_server', 'unreachable', 'certificate', 'protection', 'sign_in', 'refused', 'web_refused']);

/** Why a letter did not go, in words. */
export const problemText = (code) => t(`problem.${PROBLEMS.has(code) ? code : 'refused'}`);

export const isWeb = (address) => String(address).includes('://');

const at = (ms) => new Date(Number(ms)).toLocaleString(I18n.getLanguage(), { dateStyle: 'short', timeStyle: 'short' });

const card = (title, button, body) => `
  <section class="card">
    <div class="card-header"><h3>${escapeHtml(title)}</h3>${button}</div>
    <div class="card-body alerts-body">${body}</div>
  </section>`;

const hint = (text) => `<p class="form-hint">${escapeHtml(text)}</p>`;

const action = (name, icon, label, index = '') =>
  `<tf-button data-write variant="ghost" size="sm" icon="${icon}" data-alerts="${name}" data-index="${index}">${escapeHtml(label)}</tf-button>`;

function toldAbout({ about }) {
  if (ABOUT.every((part) => about.includes(part))) return t('about_all');
  return ABOUT.filter((part) => about.includes(part)).map((part) => t(`about.${part}`)).join(', ');
}

const recipientHtml = (recipient, index) => `
  <li class="alerts-row">
    <div class="alerts-row__text">
      <strong>${escapeHtml(recipient.address)}</strong>
      <span>${escapeHtml(toldAbout(recipient))}</span>
    </div>
    <div class="alerts-row__actions">
      ${action('try', 'mail', t('try'), index)}
      ${action('edit', 'edit', I18n.t('common.edit'), index)}
      ${action('remove', 'trash', I18n.t('common.delete'), index)}
    </div>
  </li>`;

function recipientsHtml(recipients) {
  const add = `<tf-button data-write variant="primary" size="sm" icon="plus" data-alerts="add">${escapeHtml(t('add'))}</tf-button>`;
  const list = recipients.length
    ? `<ul class="alerts-list">${recipients.map(recipientHtml).join('')}</ul>`
    : `<p class="alerts-none">${escapeHtml(t('nobody'))}</p>`;
  return card(t('who_title'), add, hint(t('who_hint')) + list);
}

/** Where flows and processes may write: a person of the house reads here why their letter did not go. */
function flowsText(domains) {
  if (!domains.length) return t('server_flows_none');
  return domains.includes('*') ? t('server_flows_all') : t('server_flows', { domains: domains.join(', ') });
}

function serverHtml(server, recipients) {
  if (!server) {
    const waiting = recipients.some(({ address }) => !isWeb(address));
    const set = `<tf-button data-write variant="${waiting ? 'primary' : 'secondary'}" size="sm" icon="mail" data-alerts="server">${escapeHtml(t('server_set'))}</tf-button>`;
    const lacking = waiting
      ? `<tf-alert tone="warning" message="${escapeAttr(t('server_missing'))}"></tf-alert>`
      : `<p class="alerts-none">${escapeHtml(t('server_none'))}</p>`;
    return card(t('server_title'), set, lacking);
  }
  const text = `
    <div class="alerts-row">
      <div class="alerts-row__text">
        <strong>${escapeHtml(`${server.host}:${server.port}`)}</strong>
        <span>${escapeHtml(t('server_from', { address: server.from }))}</span>
        <span>${escapeHtml(t(`protection.${server.protection}`))}</span>
        <span>${escapeHtml(flowsText(server.flowsTo))}</span>
      </div>
      <div class="alerts-row__actions">
        ${action('server', 'edit', I18n.t('common.edit'))}
        ${action('server-remove', 'trash', I18n.t('common.delete'))}
      </div>
    </div>`;
  return card(t('server_title'), '', text);
}

function whenText(alert) {
  const began = at(alert.beganAtMs);
  if (alert.event) return began;
  return alert.endedAtMs == null ? t('since', { time: began }) : t('from_to', { from: began, to: at(alert.endedAtMs) });
}

function lettersHtml({ sentTo, notSentTo }) {
  const sent = sentTo.length ? [`<span>${escapeHtml(t('sent_to', { who: sentTo.join(', ') }))}</span>`] : [];
  const failed = notSentTo.map(({ address, problem }) =>
    `<span class="alerts-failed">${escapeHtml(t('not_sent_to', { who: address, why: problemText(problem) }))}</span>`);
  return [...sent, ...failed].join('');
}

function alertHtml(alert) {
  const lasts = !alert.event && alert.endedAtMs == null;
  const [status, label] = lasts ? ['err', t('lasts')] : alert.event ? ['info', t('event')] : ['ok', t('over')];
  return `
    <li class="alerts-row">
      <tf-chip status="${status}" variant="soft" label="${escapeAttr(label)}"></tf-chip>
      <div class="alerts-row__text">
        <strong>${escapeHtml(alert.text)}</strong>
        ${alert.detail ? `<span>${escapeHtml(alert.detail)}</span>` : ''}
        <span>${escapeHtml(whenText(alert))}</span>
        ${lettersHtml(alert)}
      </div>
    </li>`;
}

function historyHtml(alerts, node) {
  const refresh = `<tf-button variant="ghost" size="sm" icon="refresh" data-alerts="refresh">${escapeHtml(I18n.t('settings.refresh'))}</tf-button>`;
  const list = alerts.length
    ? `<ul class="alerts-list">${alerts.map(alertHtml).join('')}</ul>`
    : `<p class="alerts-none">${escapeHtml(t('quiet'))}</p>`;
  return card(t('history_title', { node }), refresh, list);
}

export const alertsHtml = ({ server, recipients, alerts, node }) =>
  recipientsHtml(recipients) + serverHtml(server, recipients) + historyHtml(alerts, node);

export const failedHtml = (message) => `<div class="card" role="alert"><div class="card-body">${escapeHtml(message)}</div></div>`;
