// =============================================================================
// File: modules/settings-zabbix.js
// Description: Settings -> External access: the card that lets a hospital's
//              Zabbix watch this server. One switch turns the metrics endpoint
//              of the node on (`services/metrics_export`); below it is what an
//              administrator of Zabbix needs, in the order of the work: the
//              ready template, the two values it asks for and the certificate.
//              The key is made in the browser and is on the screen only right
//              after that: the server keeps it encrypted and never gives it
//              back. Both settings belong to one node.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { copyText } from '/js/lib/clipboard.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { downloadUrl } from '/js/lib/download.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';
import '/js/components/tf-toggle.js';

export const ZABBIX_ENABLED = 'monitoring_zabbix_enabled';
export const ZABBIX_KEY = 'monitoring_zabbix_token';

const METRICS_PATH = '/v1/metrics/zabbix';
const KEY_BYTES = 32;

const t = (key, vars) => I18n.t(`settings.zabbix.${key}`, vars);

const isOn = (settings) => ['1', 'true'].includes(settings[ZABBIX_ENABLED]?.value);
const hasKey = (settings) => Boolean(settings[ZABBIX_KEY]?.value);

function newKey() {
  const bytes = globalThis.crypto.getRandomValues(new Uint8Array(KEY_BYTES));
  return [...bytes].map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

function copyRow(what, value) {
  const label = t(what);
  return `
    <div class="zabbix-copy">
      <tf-input readonly label="${escapeAttr(label)}" value="${escapeAttr(value)}"></tf-input>
      <tf-button variant="ghost" icon="copy" data-copy="${escapeAttr(value)}" aria-label="${escapeAttr(t('copy_what', { what: label }))}">${escapeHtml(I18n.t('common.copy'))}</tf-button>
    </div>`;
}

function keyHtml(shown) {
  if (shown) return `${copyRow('key', shown)}<tf-alert tone="warning" title="${escapeAttr(t('key_once_title'))}" message="${escapeAttr(t('key_once'))}"></tf-alert>`;
  return `
    <div class="zabbix-key-set">
      <span>${escapeHtml(t('key_set'))}</span>
      <tf-button data-write size="sm" variant="ghost" icon="refresh" id="zabbix-new-key">${escapeHtml(t('new_key'))}</tf-button>
    </div>`;
}

const stepsHtml = (shown) => `
  <ol class="zabbix-steps">
    <li>
      <p>${escapeHtml(t('step_template'))}</p>
      <tf-button icon="download" id="zabbix-template">${escapeHtml(t('template'))}</tf-button>
    </li>
    <li>
      <p>${escapeHtml(t('step_values'))}</p>
      ${copyRow('address', `${window.location.origin}${METRICS_PATH}`)}
      ${keyHtml(shown)}
    </li>
    <li><p>${escapeHtml(t('step_certificate'))}</p></li>
  </ol>`;

const bodyHtml = (settings, shown) => `
  <p class="form-hint">${escapeHtml(t('hint'))}</p>
  <tf-toggle data-write id="zabbix-on" label="${escapeAttr(t('switch'))}" ${isOn(settings) ? 'checked' : ''}></tf-toggle>
  ${isOn(settings) ? stepsHtml(shown) : ''}`;

/** The card for the settings tab; `settings` is the map of stored settings. */
export const renderZabbixCard = (settings) => `
  <div class="card" id="zabbix-card">
    <div class="card-header"><h3>${escapeHtml(t('title'))}</h3></div>
    <div class="card-body zabbix-body">${bodyHtml(settings, '')}</div>
  </div>`;

/** Wires the card; what is saved goes to `settings` as well. */
export function bindZabbixCard(host, settings) {
  const body = host.querySelector('#zabbix-card .zabbix-body');
  if (!body) return;

  const save = async (values) => {
    const entries = Object.entries(values).map(([key, value]) => ({ key, value, isSecret: key === ZABBIX_KEY }));
    try {
      await ApiBinary.action('settingsUpdateRequest', { entries });
    } catch (err) {
      console.error('[settings] zabbix:', err);
      toast(t('save_failed'), 'error');
      return false;
    }
    for (const { key, value, isSecret } of entries) settings[key] = { value, isSecret };
    return true;
  };

  body.addEventListener('change', async (event) => {
    const toggle = event.target.closest('#zabbix-on');
    if (!toggle) return;
    const on = toggle.checked;
    const key = on && !hasKey(settings) ? newKey() : '';
    toggle.setAttribute('disabled', '');
    const saved = await save({ ...(key && { [ZABBIX_KEY]: key }), [ZABBIX_ENABLED]: on ? '1' : '0' });
    body.innerHTML = bodyHtml(settings, saved ? key : '');
    if (saved) toast(t(on ? 'turned_on' : 'turned_off'), 'success');
  });

  body.addEventListener('click', async (event) => {
    const copy = event.target.closest('[data-copy]');
    if (copy) {
      const done = await copyText(copy.dataset.copy);
      toast(done ? I18n.t('common.copied') : t('copy_failed'), done ? 'success' : 'error');
      return;
    }
    if (event.target.closest('#zabbix-template')) {
      downloadUrl(`${METRICS_PATH}/template`, 'tentaflow-zabbix.xml');
      return;
    }
    if (!event.target.closest('#zabbix-new-key')) return;
    const sure = await confirmDialog({
      title: t('new_key_title'),
      lead: t('new_key_lead'),
      confirmLabel: t('new_key'),
      variant: 'primary',
    });
    if (!sure) return;
    const key = newKey();
    if (await save({ [ZABBIX_KEY]: key })) body.innerHTML = bodyHtml(settings, key);
  });
}
