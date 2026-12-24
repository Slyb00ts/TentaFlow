// =============================================================================
// File: modules/login/second-step.js
// Purpose: What the sign-in asks for after the right password: the code from the
//          phone, and first the phone itself when the administrator requires one
//          and the account has none. After that the recovery codes are shown once.
// Example: const signedIn = await askForCode(card, { setup, signIn, back })
// =============================================================================

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { bindRecovery, codeInputHtml, codeRefusal, paintQr, phoneStepsHtml, recoveryHtml } from '/js/lib/second-factor.js';

const t = (key) => I18n.t(`second_factor.${key}`);

const formHtml = (setup) => `
  <form class="second-step">
    <h2>${escapeHtml(t(setup ? 'setup_title' : 'ask_title'))}</h2>
    <p>${escapeHtml(t(setup ? 'setup_required' : 'ask'))}</p>
    ${setup ? phoneStepsHtml(setup) : ''}
    ${codeInputHtml(setup ? '' : t('ask_recovery'))}
    <tf-button type="submit" variant="primary">${escapeHtml(I18n.t('login.submit'))}</tf-button>
    <tf-button variant="ghost" data-back>${escapeHtml(I18n.t('login.back_to_login'))}</tf-button>
    <div class="second-step-error" role="alert" hidden></div>
  </form>`;

/** Shows the recovery codes until the person says they have them. */
function keepRecovery(place, codes) {
  place.innerHTML = `
    <div class="second-step">
      <h2>${escapeHtml(t('recovery_title'))}</h2>
      ${recoveryHtml(codes)}
      <tf-button variant="primary" data-kept>${escapeHtml(t('kept'))}</tf-button>
    </div>`;
  bindRecovery(place, codes);
  return new Promise((resolve) => { place.querySelector('[data-kept]').addEventListener('click', () => resolve(), { once: true }); });
}

/**
 * Asks in `card` until `signIn(code)` lets the person in, and resolves with its
 * answer. `back()` is called instead when they want the first step again.
 */
export function askForCode(card, { setup, signIn, back }) {
  card.querySelectorAll(':scope > :not(.login-brand)').forEach((part) => part.remove());
  const place = document.createElement('div');
  card.append(place);
  return new Promise((resolve) => {
    const ask = (phone, why = '') => {
      place.innerHTML = formHtml(phone);
      if (phone) paintQr(place, phone);
      const form = place.querySelector('form');
      const input = form.querySelector('tf-input');
      const submit = form.querySelector('[type="submit"]');
      const error = form.querySelector('.second-step-error');
      const say = (text) => { error.textContent = text; error.hidden = !text; };
      say(why);
      form.querySelector('[data-back]').addEventListener('click', back);
      form.addEventListener('submit', async (event) => {
        event.preventDefault();
        const code = input.value.trim();
        if (!code || submit.hasAttribute('disabled')) return;
        submit.setAttribute('disabled', '');
        say('');
        try {
          const answer = await signIn(code);
          if (answer._variant === 'IamBody.ResSecondFactorNeeded') {
            // The picture was on the screen for too long, or the phone was taken off meanwhile.
            ask(answer.setup, answer.setup ? t('error_over') : '');
            return;
          }
          if (answer.recoveryCodes?.length) await keepRecovery(place, answer.recoveryCodes);
          resolve(answer);
        } catch (err) {
          say(codeRefusal(err) || err?.message || I18n.t('common.error'));
          submit.removeAttribute('disabled');
          input.value = '';
          input.focus();
        }
      });
    };
    ask(setup);
  });
}
