// =============================================================================
// File: lib/second-factor.js
// Purpose: The code from a phone, as both the sign-in and the profile show it:
//          how to put the account into the phone, the recovery codes and why a
//          code was not taken.
// Example: host.innerHTML = phoneStepsHtml(setup); await paintQr(host, setup);
// =============================================================================

import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { copyText } from '/js/lib/clipboard.js';
import { downloadText } from '/js/lib/download.js';
import { renderQrSvg } from '/js/lib/qrcode.js';
import '/js/components/tf-button.js';
import '/js/components/tf-input.js';

const t = (key, vars) => I18n.t(`second_factor.${key}`, vars);

const REFUSED = { wrong_code: 'error_wrong', used_code: 'error_used', too_many_codes: 'error_many', setup_over: 'error_over' };

/** Why the code was not taken; empty when the refusal is about something else. */
export const codeRefusal = (err) => (REFUSED[err?.reason?.code] ? t(REFUSED[err.reason.code]) : '');

export const codeInputHtml = (hint = '') => `
  <tf-input name="code" label="${escapeAttr(t('code'))}" autocomplete="one-time-code" autocapitalize="off" autocorrect="off" spellcheck="false" ${hint ? `hint="${escapeAttr(hint)}"` : ''} required autofocus></tf-input>`;

/** What to do on the phone. The key can be typed by hand where the camera does not work. */
export const phoneStepsHtml = (setup) => `
  <ol class="phone-steps">
    <li>${escapeHtml(t('step_app'))}</li>
    <li>${escapeHtml(t('step_scan'))}
      <div class="phone-qr" role="img" aria-label="${escapeAttr(t('picture'))}"></div>
      <details><summary>${escapeHtml(t('by_hand'))}</summary><code class="phone-key">${escapeHtml(setup.secret.match(/.{1,4}/g).join(' '))}</code></details>
    </li>
    <li>${escapeHtml(t('step_code'))}</li>
  </ol>`;

export async function paintQr(host, setup) {
  const place = host.querySelector('.phone-qr');
  try {
    place.innerHTML = await renderQrSvg(setup.address, { size: 200 });
  } catch (err) {
    console.error('[second-factor] picture:', err);
    host.querySelector('.phone-steps details').open = true;
    place.remove();
  }
}

export const recoveryHtml = (codes) => `
  <p>${escapeHtml(t('recovery_about'))}</p>
  <ul class="recovery-codes">${codes.map((code) => `<li><code>${escapeHtml(code)}</code></li>`).join('')}</ul>
  <div class="recovery-keep">
    <tf-button variant="outline" icon="download" data-recovery="file">${escapeHtml(t('download'))}</tf-button>
    <tf-button variant="ghost" icon="copy" data-recovery="copy">${escapeHtml(I18n.t('common.copy'))}</tf-button>
  </div>`;

export function bindRecovery(host, codes) {
  host.querySelector('[data-recovery="file"]').addEventListener('click', () => {
    downloadText(t('file_name'), `${t('file_title')}\n\n${codes.join('\n')}\n`);
  });
  host.querySelector('[data-recovery="copy"]').addEventListener('click', async () => {
    const done = await copyText(codes.join('\n'));
    toast(I18n.t(done ? 'common.copied' : 'common.error'), done ? 'success' : 'error');
  });
}
