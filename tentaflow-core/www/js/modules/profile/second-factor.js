// =============================================================================
// File: modules/profile/second-factor.js
// Purpose: The card of the profile about the code from a phone after the
//          password: turning it on, moving it to another phone, new recovery
//          codes and turning it off. Each change asks for the password first.
// Example: mountSecondFactor(host)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { bindRecovery, codeInputHtml, codeRefusal, paintQr, phoneStepsHtml, recoveryHtml } from '/js/lib/second-factor.js';
import { uiLocale } from '/js/lib/date-format.js';
import '/js/components/tf-chip.js';

const t = (key, vars) => I18n.t(`second_factor.${key}`, vars);

const button = (what, label, variant = 'outline') => `<tf-button variant="${variant}" data-do="${what}">${escapeHtml(label)}</tf-button>`;

function stateHtml(state) {
  if (state.provider) return `<p>${escapeHtml(t('provider', { provider: state.provider }))}</p>`;
  if (state.sinceMs == null) return `<div class="section-footer">${button('start', t('turn_on'), 'primary')}</div>`;
  const since = new Date(Number(state.sinceMs)).toLocaleDateString(uiLocale(), { dateStyle: 'long' });
  return `
    <p class="second-factor-on"><tf-chip status="ok" label="${escapeAttr(t('on'))}"></tf-chip> ${escapeHtml(t('on_since', { date: since }))} ${escapeHtml(t('recovery_left', { count: state.recoveryLeft }))}</p>
    ${state.required ? `<p class="form-hint">${escapeHtml(t('required_here'))}</p>` : ''}
    <div class="section-footer">
      ${state.required ? '' : button('off', t('turn_off'), 'ghost')}
      ${button('codes', t('new_codes'))}
      ${button('start', t('other_phone'))}
    </div>`;
}

const formHtml = (inside, submit) => `
  <form class="second-step">
    ${inside}
    <div class="second-step-error" role="alert" hidden></div>
    <div class="section-footer">
      <tf-button variant="ghost" data-do="home">${escapeHtml(I18n.t('common.cancel'))}</tf-button>
      <tf-button type="submit" variant="primary">${escapeHtml(submit)}</tf-button>
    </div>
  </form>`;

/** Why a password was not taken. */
function passwordRefusal(err) {
  if (err?.code === 'RateLimited') return I18n.t('login.error_too_many');
  if (err?.code === 'AuthRequired') return I18n.t('login.error_current_password');
  return err?.message || I18n.t('common.error');
}

export async function mountSecondFactor(host) {
  host.innerHTML = `
    <div class="tf-section-card second-factor-card">
      <h3>${escapeHtml(t('title'))}</h3>
      <p class="section-sub">${escapeHtml(t('about'))}</p>
      <div class="second-factor-body"></div>
    </div>`;
  const body = host.querySelector('.second-factor-body');

  const home = async () => {
    const { state } = await ApiBinary.action('iamSecondFactorRequest', {});
    body.innerHTML = stateHtml(state);
  };

  // Runs `send` with what was typed until the server takes it.
  const form = (inside, submit, send, refusal) => {
    body.innerHTML = formHtml(inside, submit);
    const [input, error, next] = ['tf-input', '.second-step-error', '[type="submit"]'].map((one) => body.querySelector(one));
    body.querySelector('form').addEventListener('submit', async (event) => {
      event.preventDefault();
      if (!input.value || next.hasAttribute('disabled')) return;
      next.setAttribute('disabled', '');
      error.hidden = true;
      try {
        await send(input.value);
      } catch (err) {
        error.textContent = refusal(err);
        error.hidden = false;
        next.removeAttribute('disabled');
        input.value = '';
        input.focus();
      }
    });
  };

  const recovery = (codes) => {
    body.innerHTML = `<h4>${escapeHtml(t('recovery_title'))}</h4>${recoveryHtml(codes)}<div class="section-footer">${button('home', t('kept'), 'primary')}</div>`;
    bindRecovery(body, codes);
  };

  const addPhone = (setup) => {
    form(phoneStepsHtml(setup) + codeInputHtml(), I18n.t('second_factor.turn_on'), async (code) => {
      const { codes } = await ApiBinary.action('iamSecondFactorConfirmRequest', { code });
      toast(t('turned_on'), 'success');
      recovery(codes);
    }, (err) => codeRefusal(err) || err?.message || I18n.t('common.error'));
    paintQr(body, setup);
  };

  const afterPassword = {
    start: async (password) => addPhone((await ApiBinary.action('iamSecondFactorStartRequest', { password })).setup),
    codes: async (password) => recovery((await ApiBinary.action('iamSecondFactorCodesRequest', { password })).codes),
    off: async (password) => {
      await ApiBinary.action('iamSecondFactorOffRequest', { password });
      toast(t('turned_off'), 'success');
      await home();
    },
  };

  const failed = (err) => { body.innerHTML = `<p role="alert">${escapeHtml(err?.message || I18n.t('common.error'))}</p>`; };
  body.addEventListener('click', (event) => {
    const what = event.target.closest('[data-do]')?.dataset.do;
    if (what === 'home') home().catch(failed);
    if (!afterPassword[what]) return;
    const field = `<tf-input type="password" label="${escapeAttr(t('password'))}" hint="${escapeAttr(t(`password_${what}`))}" autocomplete="current-password" required autofocus></tf-input>`;
    form(field, t(what === 'off' ? 'turn_off' : 'next'), afterPassword[what], passwordRefusal);
  });
  await home().catch(failed);
}
