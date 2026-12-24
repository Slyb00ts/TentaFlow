// =============================================================================
// File: modules/settings-alerts.js
// Description: Settings -> Notifications: who is told when something goes wrong,
//              the mail server the letters go through, and what went wrong
//              lately. What the tab does is here; what it looks like is in
//              settings-alerts-view.js.
// Example: void showAlertsTab(host)
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeHtml, toast } from '/js/utils.js';
import { I18n, SUPPORTED_LANGS } from '/js/i18n.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import { buildField } from '/js/lib/actions/fields.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { ABOUT, alertsHtml, failedHtml, isWeb, problemText, t } from './settings-alerts-view.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-input.js';

const PORTS = { tls: 465, start_tls: 587, none: 25 };

/** A refusal of the server in words; codes are under `settings.alerts.wrong`. */
export function refusalText(err) {
  const code = String(err?.message ?? '').match(/\b(mail|alerts)_[a-z_]+/)?.[0];
  const words = code && t(`wrong.${code}`);
  return words && words !== `settings.alerts.wrong.${code}` ? words : I18n.t('settings.alerts.failed');
}

/** The boxes of the parts of the program, as one field of a form window. */
function aboutField(chosen) {
  const el = document.createElement('fieldset');
  el.className = 'alerts-about';
  el.innerHTML = `<legend>${escapeHtml(t('about_label'))}</legend>`;
  const boxes = ABOUT.map((part) => {
    const box = document.createElement('tf-checkbox');
    box.setAttribute('label', t(`about.${part}`));
    box.setAttribute('description', t(`about_hint.${part}`));
    box.toggleAttribute('checked', chosen.includes(part));
    el.append(box);
    return [part, box];
  });
  const wrong = document.createElement('div');
  wrong.className = 'tf-act__field-error';
  wrong.hidden = true;
  wrong.textContent = t('wrong.alerts_nothing_chosen');
  el.append(wrong);
  const read = () => boxes.filter(([, box]) => box.checked).map(([part]) => part);
  el.addEventListener('change', () => { wrong.hidden = true; });
  return {
    el,
    read,
    validate() {
      wrong.hidden = read().length > 0;
      return wrong.hidden;
    },
    focus: () => boxes[0][1].querySelector('[tabindex]')?.focus(),
  };
}

function passwordField(kept) {
  const el = document.createElement('div');
  el.className = 'tf-act__field';
  const input = document.createElement('tf-input');
  input.setAttribute('type', 'password');
  input.setAttribute('autocomplete', 'new-password');
  input.setAttribute('label', t('password'));
  if (kept) input.setAttribute('hint', t('password_kept'));
  el.append(input);
  return { el, read: () => input.value, validate: () => true, focus: () => input.focus() };
}

const isEmail = (typed) => /^[^\s@]+@[^\s@]+$/.test(typed);

export async function showAlertsTab(host) {
  let state = null;
  const draw = () => {
    host.innerHTML = '<div class="alerts-tab"></div>';
    host.firstElementChild.innerHTML = alertsHtml(state);
    host.firstElementChild.addEventListener('click', onClick);
  };
  const isHere = () => host.isConnected && (state === null || host.firstElementChild?.classList.contains('alerts-tab'));

  async function load() {
    const loaded = await ApiBinary.action('alertsStateRequest', { language: I18n.getLanguage() });
    if (!isHere()) return;
    state = loaded;
    draw();
  }

  async function change(kind, payload) {
    await ApiBinary.action(kind, payload);
    await load();
  }

  async function sendTrial(button, address, language) {
    button.setAttribute('disabled', '');
    try {
      const { problem, said } = await ApiBinary.action('alertsTrialRequest', { address, language });
      if (!problem) toast(t(isWeb(address) ? 'tried_web' : 'tried', { address }), 'success');
      else toast([t('try_failed', { why: problemText(problem) }), said].filter(Boolean).join(' '), 'error');
    } catch (err) {
      toast(refusalText(err), 'error');
    } finally {
      button.removeAttribute('disabled');
    }
  }

  function editRecipient(known) {
    const address = buildField({ key: 'address', kind: 'text', required: true, label: t('address'), value: known?.address ?? '',
      placeholder: t('address_example'), hint: t('address_hint') });
    const about = aboutField(known?.about ?? ABOUT);
    const language = buildField({ key: 'language', kind: 'select', required: true, label: t('language'), value: known?.language ?? I18n.getLanguage(),
      options: SUPPORTED_LANGS.map(({ code, label }) => ({ value: code, label })) });
    openFormWindow({
      title: t(known ? 'edit_title' : 'add'),
      icon: 'bell',
      width: 520,
      sections: [address.el, about.el, language.el],
      fields: [address, about, language],
      validate: () => {
        const typed = address.read();
        const fine = isWeb(typed) || isEmail(typed);
        address.markError(fine ? '' : t('wrong.alerts_address'));
        return fine;
      },
      collect: () => ({ recipient: { address: address.read(), about: about.read(), language: language.read() }, insteadOf: known?.address ?? null }),
      submitLabel: I18n.t('common.save'),
      errorMessage: refusalText,
      onSubmit: async (values) => {
        await change('alertsRecipientSetRequest', values);
        return { message: t('saved') };
      },
    });
    if (!known) address.focus();
  }

  function editServer() {
    const known = state.server;
    const text = (key, value, more = {}) => buildField({ key, kind: 'text', label: t(key), value: value ?? '', ...more });
    const server = text('host', known?.host, { required: true, placeholder: 'poczta.szpital.pl' });
    const protection = buildField({ key: 'protection', kind: 'select', required: true, label: t('protection_label'), value: known?.protection ?? 'start_tls',
      options: ['start_tls', 'tls', 'none'].map((value) => ({ value, label: t(`protection.${value}`) })) });
    const port = buildField({ key: 'port', kind: 'number', required: true, label: t('port'), value: known?.port ?? PORTS.start_tls, min: 1, max: 65535, step: 1 });
    const from = text('from', known?.from, { required: true, placeholder: 'tentaflow@szpital.pl', hint: t('from_hint') });
    const login = text('login', known?.login, { hint: t('login_hint') });
    const password = passwordField(known?.hasPassword);
    const authority = buildField({ key: 'authority', kind: 'area', label: t('authority'), value: known?.authority ?? '',
      placeholder: '-----BEGIN CERTIFICATE-----', hint: t('authority_hint') });
    const flowsTo = text('flows_to', known?.flowsTo.join(', '), { placeholder: 'szpital.pl', hint: t('flows_to_hint') });
    const more = document.createElement('tf-disclosure');
    more.setAttribute('label', t('more'));
    if (known?.authority) more.setAttribute('open', '');
    more.append(authority.el);
    // People of the house may be written to, unless somebody decides otherwise.
    if (!known) {
      from.el.addEventListener('change', () => {
        const input = flowsTo.el.querySelector('tf-input');
        if (!input.value && isEmail(from.read())) input.value = from.read().split('@')[1];
      });
    }
    // The usual port follows the protection until somebody types another one.
    protection.el.addEventListener('change', () => {
      const input = port.el.querySelector('tf-input');
      if (Object.values(PORTS).includes(Number(input.value))) input.value = String(PORTS[protection.read()]);
    });
    openFormWindow({
      title: t('server_title'),
      icon: 'mail',
      width: 560,
      sections: [server.el, protection.el, port.el, from.el, login.el, password.el, flowsTo.el, more],
      fields: [server, protection, port, from, login, password, flowsTo, authority],
      validate: () => {
        const fine = isEmail(from.read());
        from.markError(fine ? '' : t('wrong.mail_from'));
        return fine;
      },
      collect: () => ({
        server: { host: server.read(), port: port.read(), protection: protection.read(), login: login.read(), from: from.read(), authority: authority.read(),
          flowsTo: flowsTo.read().split(/[\s,;]+/).filter(Boolean) },
        password: password.read() || null,
      }),
      submitLabel: I18n.t('common.save'),
      errorMessage: refusalText,
      onSubmit: async (values) => {
        await change('alertsServerSetRequest', values);
        return { message: t('server_saved') };
      },
    });
  }

  async function removeAfterAsking({ title, lead }, kind, payload) {
    const sure = await confirmDialog({
      title,
      lead,
      confirmLabel: I18n.t('common.delete'),
      cancelLabel: I18n.t('common.cancel'),
      confirmIcon: 'trash',
    });
    if (!sure) return;
    try {
      await change(kind, payload);
    } catch (err) {
      toast(refusalText(err), 'error');
    }
  }

  function onClick(event) {
    const button = event.target.closest('[data-alerts]');
    if (!button || button.hasAttribute('disabled')) return;
    const recipient = state.recipients[Number(button.dataset.index)];
    switch (button.dataset.alerts) {
      case 'add': editRecipient(null); break;
      case 'edit': editRecipient(recipient); break;
      case 'try': void sendTrial(button, recipient.address, recipient.language); break;
      case 'remove':
        void removeAfterAsking({ title: t('remove_title'), lead: t('remove_lead', { address: recipient.address }) }, 'alertsRecipientRemoveRequest', { address: recipient.address });
        break;
      case 'server': editServer(); break;
      case 'server-remove':
        void removeAfterAsking({ title: t('server_remove_title'), lead: t('server_remove_lead') }, 'alertsServerSetRequest', { server: null, password: null });
        break;
      case 'refresh': void load().catch((err) => toast(refusalText(err), 'error')); break;
    }
  }

  try {
    await load();
  } catch (err) {
    if (host.isConnected) host.innerHTML = failedHtml(refusalText(err));
  }
}
