// =============================================================================
// File: modules/audit/recording.js
// Purpose: The bar over the audit log that says whether what is done with data
//          is written down, who turned it off, when and why, and the window an
//          administrator turns it off in. Logins, refusals and changes of rights
//          are always written down, and the texts say so.
// Example: const bar = mountRecording(host); bar.refresh();
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-textarea.js';

const t = (key, vars) => I18n.t(`audit.recording.${key}`, vars);

/** Who turned it off, when and why. */
export function offSentence({ by, atMs, reason }) {
  const when = new Date(Number(atMs)).toLocaleString(I18n.getLanguage(), { day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' });
  return t('off_by', { by, when, reason });
}

export function openTurningOff({ onSaved }) {
  const reason = document.createElement('tf-textarea');
  reason.setAttribute('label', t('reason'));
  reason.setAttribute('placeholder', t('reason_example'));
  reason.setAttribute('rows', '2');
  reason.setAttribute('maxlength', '500');
  reason.addEventListener('input', () => reason.removeAttribute('error'));
  return openFormWindow({
    title: t('window_title'),
    icon: 'audit',
    width: 520,
    note: { tone: 'warning', text: t('window_note') },
    sections: [reason],
    validate: () => {
      const said = Boolean(reason.value.trim());
      if (!said) reason.setAttribute('error', t('reason_missing'));
      return said;
    },
    collect: () => ({ on: false, reason: reason.value.trim() }),
    submitLabel: t('turn_off'),
    submitVariant: 'danger',
    onSubmit: async (values) => {
      onSaved(await ApiBinary.action('requestLogDataActionsSetRequest', values));
      return { message: t('is_off') };
    },
  });
}

export function mountRecording(host) {
  let shown = '';
  const show = (state) => {
    const now = JSON.stringify([state.on, state.by, Number(state.atMs), state.reason]);
    if (now === shown) return;
    shown = now;
    host.innerHTML = state.on
      ? `<div class="audit-recording"><svg class="icon"><use href="#i-check"/></svg><span>${escapeHtml(t('on'))}</span>
          <tf-button data-write variant="ghost" size="sm" data-act="off">${escapeHtml(t('turn_off'))}</tf-button></div>`
      : `<tf-alert tone="warning" inline-actions title="${escapeAttr(t('off_title'))}" message="${escapeAttr(`${offSentence(state)} ${t('off_still')}`)}">
          <div slot="actions"><tf-button data-write variant="primary" size="sm" data-act="on">${escapeHtml(t('turn_on'))}</tf-button></div></tf-alert>`;
  };
  const refresh = async () => {
    try {
      show(await ApiBinary.one('requestLogDataActionsRequest', {}));
    } catch (err) {
      host.innerHTML = '';
      shown = '';
      console.warn('audit: whether data actions are recorded was not read', err);
    }
  };
  host.addEventListener('click', async (event) => {
    const button = event.target.closest('[data-act]');
    if (!button) return;
    if (button.dataset.act === 'off') {
      openTurningOff({ onSaved: show });
      return;
    }
    button.setAttribute('disabled', '');
    try {
      show(await ApiBinary.action('requestLogDataActionsSetRequest', { on: true, reason: '' }));
      toast(t('is_on'), 'success');
    } catch (err) {
      button.removeAttribute('disabled');
      toast(err.message, 'error');
    }
  });
  refresh();
  return { refresh };
}
