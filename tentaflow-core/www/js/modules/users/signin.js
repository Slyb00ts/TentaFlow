// =============================================================================
// File: modules/users/signin.js
// Purpose: The tab "Signing in" of the users: after how long without anybody
//          the server ends a session, and who must give a code from a phone
//          after the password. The settings are of the whole installation, so
//          they reach every node.
// Example: mountSignIn(host)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { lockForReaders } from '/js/lib/read-only.js';
import '/js/components/tf-button.js';
import '/js/components/tf-select.js';

export const IDLE_KEY = 'auth.idle_logout_minutes';
export const CODE_KEY = 'auth.second_factor';
const CHOICES = [0, 15, 30, 60, 240];

const t = (key, vars) => I18n.t(`users.signin.${key}`, vars);

function choiceName(minutes) {
  if (!minutes) return t('never');
  return minutes % 60 ? t('minutes', { count: minutes }) : t('hours', { count: minutes / 60 });
}

const cardHtml = (key, chosen, words, choices) => `
  <div class="tf-section-card signin-card" data-key="${escapeAttr(key)}">
    <h3>${escapeHtml(t(`${words}_title`))}</h3>
    <p class="section-sub">${escapeHtml(t(`${words}_sub`))}</p>
    <tf-select label="${escapeAttr(t(`${words}_label`))}" value="${escapeAttr(chosen)}">
      ${choices.map(([value, name]) => `<option value="${escapeAttr(value)}">${escapeHtml(name)}</option>`).join('')}
    </tf-select>
    <p class="form-hint">${escapeHtml(t(`${words}_hint`))}</p>
    <div class="section-footer"><tf-button data-write variant="primary">${escapeHtml(t('save'))}</tf-button></div>
  </div>`;

function cardsHtml(entries) {
  const kept = (key) => entries.find((entry) => entry.key === key)?.value;
  const minutes = Number(kept(IDLE_KEY)) || 0;
  const times = [...new Set([...CHOICES, minutes])].sort((a, b) => a - b).map((one) => [String(one), choiceName(one)]);
  return cardHtml(IDLE_KEY, String(minutes), 'idle', times)
    + cardHtml(CODE_KEY, kept(CODE_KEY) || 'optional', 'code', ['optional', 'admins', 'everyone'].map((who) => [who, t(`code_${who}`)]));
}

export async function mountSignIn(host) {
  try {
    const { entries } = await ApiBinary.one('settingsListRequest');
    if (!host.isConnected) return;
    host.innerHTML = cardsHtml(entries);
  } catch (err) {
    if (host.isConnected) host.innerHTML = `<div class="tf-section-card" role="alert">${escapeHtml(err.message)}</div>`;
    return;
  }
  lockForReaders(host);
  for (const card of host.querySelectorAll('.signin-card')) {
    const { key } = card.dataset;
    const save = card.querySelector('tf-button');
    save.addEventListener('click', async () => {
      save.setAttribute('disabled', '');
      try {
        await ApiBinary.action('settingsUpdateRequest', {
          entries: [{ key, value: String(card.querySelector('tf-select').value), isSecret: false }],
        });
        toast(t(key === IDLE_KEY ? 'saved' : 'code_saved'), 'success');
      } catch (err) {
        toast(err.message, 'error');
      }
      save.removeAttribute('disabled');
    });
  }
}
