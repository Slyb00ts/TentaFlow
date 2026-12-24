// =============================================================================
// Plik: modules/login.js
// Opis: Ekran logowania uzywajacy `authLoginRequest` z protokolu binarnego.
//       Po sukcesie zapisuje JWT i wywoluje callback `onSuccess`. Formularz
//       zbudowany z komponentow tf-* (tf-input, tf-select, tf-button);
//       etykiety pochodza z modulu I18n. Przelacznik jezyka nad formularzem.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { byId, escapeHtml } from '/js/utils.js';
import { I18n, SUPPORTED_LANGS } from '/js/i18n.js';
import FaceBackground from '/js/modules/faceBackground.js';
import { Sfx } from '/js/lib/sfx.js';
import { forgetIdleEnd, idleEndMinutes } from '/js/lib/idle/presence.js';
import { askForCode } from '/js/modules/login/second-step.js';
import { serverText } from '/js/protocol/server-words.js';

/** What the person reads when the server lets nobody in. */
function refusalText(err, passwordRotation) {
  if (err?.code === 'RateLimited') return I18n.t('login.error_too_many');
  if (err?.code !== 'AuthRequired') return err?.message || I18n.t('common.error');
  if (serverText(err).includes('disabled')) return I18n.t('login.error_account_off');
  return I18n.t(passwordRotation ? 'login.error_current_password' : 'login.error_credentials');
}

/** Why somebody who did not sign out is here again. */
function whyHereHtml() {
  const minutes = idleEndMinutes();
  return minutes ? `<p class="perm-header-hint" id="login-why" role="status">${escapeHtml(I18n.t('login.idle_end', { count: minutes }))}</p>` : '';
}

/** The person is in: the page of the program takes the place of the sign-in. */
async function letIn(result, onSuccess) {
  if (result._variant !== 'AuthLoginResponseBody' || !result.jwt) throw new Error(I18n.t('common.error'));
  forgetIdleEnd();
  await ApiBinary.setJwt(result.jwt);
  if (result.mustChangePassword) {
    onSuccess();
    return;
  }
  // Kinematograficzne przejście: zoom do oka → reveal UI.
  // Karta logowania fade-outuje przez klasę CSS, UI montujemy
  // w onMidpoint (ok. 1.1 s), face-bg chowa się w onComplete.
  const loginCard = document.querySelector('.login-card');
  if (loginCard) loginCard.classList.add('is-transitioning');
  Sfx.play('login-success');
  FaceBackground.transitionOut({
    onMidpoint: () => onSuccess(),
    onComplete: () => {},
  });
}

const LoginScreen = {
  render({ passwordRotation = false } = {}) {
    return `
      <div class="login-shell">
        <div class="login-card">
          <div class="login-brand">
            <img src="/tentaflow.png" alt="">
            <div class="name">TentaFlow</div>
            <div style="font-size: 12px; color: var(--text-3);">${escapeHtml(I18n.t('login.tagline'))}</div>
          </div>

          <div style="display: flex; justify-content: flex-end; margin-bottom: 8px;">
            <tf-select id="login-lang" title="${escapeHtml(I18n.t('lang.label'))}">
              ${SUPPORTED_LANGS.map((l) => `
                <option value="${l.code}" ${l.code === I18n.getLanguage() ? 'selected' : ''}>${l.flag} ${escapeHtml(l.label)}</option>
              `).join('')}
            </tf-select>
          </div>

          ${passwordRotation ? `<p>${escapeHtml(I18n.t('login.password_rotation'))}</p>` : ''}
          <form id="login-form">

            ${passwordRotation ? '' : `<tf-input id="login-username" type="text" label="${escapeHtml(I18n.t('login.username'))}" autocomplete="username" autocapitalize="off" autocorrect="off" spellcheck="false" required autofocus></tf-input>`}
            <tf-input id="login-password" type="password" label="${escapeHtml(I18n.t(passwordRotation ? 'login.current_password' : 'login.password'))}" autocomplete="current-password" required></tf-input>
            ${passwordRotation ? `
              <tf-input id="login-new-password" type="password" label="${escapeHtml(I18n.t('login.new_password'))}" autocomplete="new-password" required></tf-input>
              <tf-input id="login-confirm-password" type="password" label="${escapeHtml(I18n.t('login.confirm_password'))}" autocomplete="new-password" required></tf-input>` : ''}
            <tf-button id="login-submit" variant="primary" size="md" type="submit" label="${escapeHtml(I18n.t(passwordRotation ? 'login.change_password' : 'login.submit'))}"></tf-button>
            ${passwordRotation ? `<tf-button id="login-back" variant="ghost" label="${escapeHtml(I18n.t('login.back_to_login'))}"></tf-button>` : ''}
            <div id="login-error" class="tf-error-text" style="display: none;"></div>
            ${whyHereHtml()}
          </form>
        </div>
      </div>
    `;
  },

  mount({ onSuccess, passwordRotation = false, username: accountUsername = '' }) {
    FaceBackground.show();

    const form = byId('login-form');
    const submitBtn = byId('login-submit');
    const errorEl = byId('login-error');
    const startOver = () => {
      ApiBinary.clearSession();
      byId('app-root').innerHTML = LoginScreen.render();
      LoginScreen.mount({ onSuccess });
    };
    byId('login-back')?.addEventListener('click', startOver);

    byId('login-lang')?.addEventListener('change', async (e) => {
      await I18n.setLanguage(e.detail.value);
      const root = byId('app-root');
      root.innerHTML = LoginScreen.render({ passwordRotation });
      LoginScreen.mount({ onSuccess, passwordRotation, username: accountUsername });
    });

    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      const username = passwordRotation ? accountUsername : byId('login-username').value.trim();
      const password = byId('login-password').value;
      if (!username || !password) return;

      const newPassword = byId('login-new-password')?.value ?? '';
      if (passwordRotation && (newPassword !== byId('login-confirm-password').value || [...newPassword].length < 8 || newPassword === password)) {
        errorEl.textContent = I18n.t('login.password_requirements');
        errorEl.style.display = 'block';
        return;
      }
      submitBtn.setAttribute('disabled', '');
      submitBtn.setAttribute('label', `${I18n.t(passwordRotation ? 'login.change_password' : 'login.submit')}…`);
      errorEl.style.display = 'none';

      try {
        if (passwordRotation) {
          await ApiBinary.action('authPasswordChangeRequest', { currentPassword: password, newPassword });
          ApiBinary.clearSession();
        }
        const signIn = (code) => ApiBinary.action('authLoginRequest', { username, password: passwordRotation ? newPassword : password, code });
        let result = await signIn();
        if (result._variant === 'IamBody.ResSecondFactorNeeded') {
          result = await askForCode(form.closest('.login-card'), { setup: result.setup, signIn, back: startOver });
        }
        await letIn(result, onSuccess);
      } catch (err) {
        errorEl.textContent = refusalText(err, passwordRotation);
        errorEl.style.display = 'block';
        byId('login-why')?.remove();
        submitBtn.removeAttribute('disabled');
        submitBtn.setAttribute('label', I18n.t(passwordRotation ? 'login.change_password' : 'login.submit'));
        FaceBackground.shakeHead();
        Sfx.play('login-fail');
      }
    });
  },
};

export default LoginScreen;
