// ===== File: modules/settings-service-fields.js - the parts the pages of an external service share: its fields, login and refusals =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { serverText } from '/js/protocol/server-words.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';

export const t = (key, vars) => I18n.t(`external_services.${key}`, vars);

export const send = async (action, fields) => ApiBinary.action('externalServiceRequest', { action, fields });

/** The code of a refusal; '' when the server did not answer with one. */
export const codeOf = (error) => /external_service\.([a-z_]+)/.exec(serverText(error))?.[1] ?? '';

/** Why the server refused, in words. */
export function serviceErrorText(error) {
  const code = codeOf(error);
  return code ? t(`error.${code}`) : t('error.unavailable');
}

// Far above any bundle of authorities; a wrong file of gigabytes is not read.
const MAX_PEM_BYTES = 256 * 1024;

// What each way to sign in asks for; `secret` names the text of the secret
// field. `soap`: only a SOAP message has a place for it.
const LOGINS = {
  none: { fields: [] },
  message_password: { fields: ['username', 'digest'], secret: 'secret_password', soap: true },
  header_key: { fields: ['header'], secret: 'secret_key' },
  password: { fields: ['username'], secret: 'secret_password' },
  bearer: { fields: [], secret: 'secret_token' },
  client_credentials: { fields: ['tokenUrl', 'clientId', 'scope', 'secretInForm'], secret: 'secret_client' },
};
const SWITCHES = new Set(['secretInForm', 'digest']);

export const input = (field, label, value, { hint = '', type = 'text', attrs = '' } = {}) => `
  <tf-input data-f="${field}" type="${type}" label="${escapeAttr(label)}" value="${escapeAttr(String(value ?? ''))}"
    ${hint ? `hint="${escapeAttr(hint)}"` : ''} ${attrs}></tf-input>`;

export const toggle = (field, label, hint, on) => `
  <div class="svc-toggle"><tf-toggle data-f="${field}" aria-label="${escapeAttr(label)}" ${on ? 'checked' : ''}></tf-toggle>
    <div><div class="tf-label">${escapeHtml(label)}</div><div class="form-hint">${escapeHtml(hint)}</div></div></div>`;

export const card = (title, body) => `
  <div class="card"><div class="card-header"><h3>${escapeHtml(title)}</h3></div><div class="card-body svc-body">${body}</div></div>`;

/** The values on the page `host`: a text without the spaces around it, or a switch. */
export function valuesOf(host) {
  const field = (name) => host.querySelector(`[data-f="${name}"]`);
  return { field, text: (name) => field(name)?.value?.trim() ?? '', on: (name) => !!field(name)?.checked };
}

/**
 * The way to sign in: `login` as it is now, `secret` as it was typed on this
 * page and `kept`, the method whose secret the server already has.
 */
export function renderLogin({ login, soap = false, kept = '', secret = '' }) {
  const methods = Object.keys(LOGINS).filter((method) => soap || !LOGINS[method].soap);
  return `<tf-select data-f="login" label="${escapeAttr(t('login'))}" value="${escapeAttr(login.method)}">
      ${methods.map((method) => `<option value="${method}" ${method === login.method ? 'selected' : ''}>${escapeHtml(t(`login_${method}`))}</option>`).join('')}
    </tf-select>
    <div class="svc-body" data-role="login">${loginFields(login, kept, secret)}</div>`;
}

function loginFields(login, kept, typed) {
  const { fields, secret } = LOGINS[login.method] ?? LOGINS.none;
  const parts = fields.filter((field) => !SWITCHES.has(field))
    .map((field) => input(field, t(`login_field.${field}`), login[field], field === 'header' ? { attrs: 'placeholder="X-Api-Key"' } : {}));
  if (secret) {
    const field = input('secret', t(secret), typed, {
      type: 'password', hint: t(kept === login.method ? 'secret_kept' : 'secret_hint'), attrs: 'autocomplete="new-password"',
    });
    parts.splice(login.method === 'client_credentials' ? 2 : parts.length, 0, field);
  }
  // An optional switch goes last, after everything that has to be filled in.
  if (fields.includes('secretInForm')) parts.push(toggle('secretInForm', t('secret_in_form'), t('secret_in_form_hint'), login.secretInForm));
  if (fields.includes('digest')) parts.push(toggle('digest', t('digest'), t('digest_hint'), login.digest));
  return parts.join('');
}

/** Another way to sign in asks for other fields. */
export function bindLogin(host, { login, kept = '' }) {
  const { field } = valuesOf(host);
  field('login')?.addEventListener('change', () => {
    host.querySelector('[data-role="login"]').innerHTML = loginFields({ ...login, method: field('login').value }, kept, '');
  });
}

export function readLogin(host) {
  const { field, text, on } = valuesOf(host);
  const login = { method: field('login').value };
  for (const name of LOGINS[login.method].fields) login[name] = SWITCHES.has(name) ? on(name) : text(name);
  return login;
}

/** A password is sent as it was typed: a space may be a part of it. */
export const readSecret = (host) => valuesOf(host).field('secret')?.value || null;

export const renderAuthority = () => `<div><div class="tf-label">${escapeHtml(t('ca'))}</div><div data-role="ca"></div>
  <div class="form-hint">${escapeHtml(t('ca_hint'))}</div></div>`;

/** Fills the place of the certificate authority; the returned function gives the PEM text as it is now. */
export function bindAuthority(host, pem, showProblem) {
  const box = host.querySelector('[data-role="ca"]');
  if (!box) return () => pem;
  let now = pem;
  const draw = (next) => {
    now = next;
    box.innerHTML = next
      ? `<div class="svc-actions"><tf-chip status="ok" icon="check">${escapeHtml(t('ca_set'))}</tf-chip>
          <tf-button data-write variant="ghost" size="sm" icon="trash" data-act="ca-remove">${escapeHtml(t('ca_remove'))}</tf-button></div>`
      : `<tf-file-input data-write data-role="ca-file" accept=".pem,.crt,.cer" label="${escapeAttr(t('ca_pick'))}"></tf-file-input>`;
    box.querySelector('[data-act="ca-remove"]')?.addEventListener('click', () => draw(''));
    box.querySelector('[data-role="ca-file"]')?.addEventListener('change', async (event) => {
      const file = event.detail?.files?.[0];
      if (!file) return;
      if (file.size > MAX_PEM_BYTES) showProblem(new Error('external_service.ca_pem'));
      else draw(await file.text());
    });
  };
  draw(pem);
  return () => now;
}
