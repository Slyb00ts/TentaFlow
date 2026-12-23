// =============================================================================
// File: modules/users/signin.js
// Purpose: The tab "Signing in" of the users: after how long without anybody
//          the server ends a session. The setting is of the whole installation,
//          so it reaches every node.
// Example: mountSignIn(host)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { lockForReaders } from '/js/lib/read-only.js';
import '/js/components/tf-button.js';
import '/js/components/tf-select.js';

export const IDLE_KEY = 'auth.idle_logout_minutes';
const CHOICES = [0, 15, 30, 60, 240];

const t = (key, vars) => I18n.t(`users.signin.${key}`, vars);

function choiceName(minutes) {
  if (!minutes) return t('never');
  return minutes % 60 ? t('minutes', { count: minutes }) : t('hours', { count: minutes / 60 });
}

const cardHtml = (chosen) => `
  <div class="tf-section-card signin-card">
    <h3>${escapeHtml(t('idle_title'))}</h3>
    <p class="section-sub">${escapeHtml(t('idle_sub'))}</p>
    <tf-select label="${escapeAttr(t('idle_label'))}" value="${chosen}">
      ${[...new Set([...CHOICES, chosen])].sort((a, b) => a - b).map((minutes) => `<option value="${minutes}">${escapeHtml(choiceName(minutes))}</option>`).join('')}
    </tf-select>
    <p class="form-hint">${escapeHtml(t('idle_hint'))}</p>
    <div class="section-footer"><tf-button data-write variant="primary">${escapeHtml(t('save'))}</tf-button></div>
  </div>`;

export async function mountSignIn(host) {
  try {
    const { entries } = await ApiBinary.one('settingsListRequest');
    if (!host.isConnected) return;
    host.innerHTML = cardHtml(Number(entries.find(({ key }) => key === IDLE_KEY)?.value) || 0);
  } catch (err) {
    if (host.isConnected) host.innerHTML = `<div class="tf-section-card" role="alert">${escapeHtml(err.message)}</div>`;
    return;
  }
  lockForReaders(host);
  const save = host.querySelector('tf-button');
  save.addEventListener('click', async () => {
    save.setAttribute('disabled', '');
    try {
      await ApiBinary.action('settingsUpdateRequest', {
        entries: [{ key: IDLE_KEY, value: String(host.querySelector('tf-select').value), isSecret: false }],
      });
      toast(t('saved'), 'success');
    } catch (err) {
      toast(err.message, 'error');
    }
    save.removeAttribute('disabled');
  });
}
