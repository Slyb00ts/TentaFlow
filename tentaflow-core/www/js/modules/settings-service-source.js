// ===== File: modules/settings-service-source.js - where a service is read from: its address or a file =====
//
// The first step of a new service. One field takes the address of the service
// or of its description; the server finds out whether it is SOAP or REST and
// fills the next page in. Everything else appears only once it turns out to be
// needed: the login when the description is behind one, the consent to the
// internal network and the certificate authority when the connection asks for it.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { serverText } from '/js/protocol/server-words.js';
import {
  bindAuthority, bindLogin, card, codeOf, input, readLogin, readSecret, renderAuthority, renderLogin, send, serviceErrorText, t, toggle, valuesOf,
} from './settings-service-fields.js';
import '/js/components/tf-alert.js';

// One message to the server holds two megabytes, and Base64 makes a file longer.
const MAX_FILE_BYTES = 1400 * 1024;
const MAX_DESCRIPTION = 1000;

// What a refused connection needs from the administrator.
const NEEDED = { login: 'login', address: 'internal', address_https: 'internal', certificate: 'ca' };

const fetchFault = (error) => /external_service\.load_fetch:([a-z_]+)/.exec(serverText(error))?.[1] ?? '';

/** Why nothing was loaded, in words. `signedIn`: the login was already sent. */
export function loadErrorText(error, signedIn = false) {
  const fault = fetchFault(error);
  if (fault === 'login') return t(signedIn ? 'check.login' : 'load.login');
  if (fault) return t(fault === 'too_large' ? 'load.too_large' : `check.${fault}`);
  const [, code, detail = ''] = /external_service\.load_([a-z0-9_]+)(?::(.*))?/s.exec(serverText(error)) ?? [];
  return code ? t(`load.${code}`, { detail: detail.trim() }) : serviceErrorText(error);
}

/** The settings with what the description says; what a person entered before stays. */
export function withDescription(form, description) {
  const { kind, name, doc, baseUrl, url, soapDescription, ports } = description;
  const next = { ...form, name: form.name || name.trim(), description: form.description || doc.trim().slice(0, MAX_DESCRIPTION) };
  if (kind !== 'soap') return { ...next, soap: null, baseUrl: baseUrl || form.baseUrl, openapiUrl: url };
  const port = ports.find((other) => other.port === form.soap?.port) ?? ports[0];
  const same = url && url === form.soap?.wsdlUrl && port.port === form.soap.port;
  const soap = withPort({ ...next, openapiUrl: '', soap: { wsdlUrl: url, description: soapDescription } }, port);
  // Read again from the same place, it keeps the address an administrator corrected.
  return same ? { ...soap, baseUrl: form.baseUrl } : soap;
}

/** The settings of a SOAP service that is called at `port`. */
export function withPort(form, port) {
  const login = form.login.method === 'none' && port.password
    ? { method: 'message_password', username: '', digest: port.password === 'digest' } : form.login;
  return { ...form, login, baseUrl: port.address, soap: { ...form.soap, port: port.port, addressing: port.addressing, timestamp: port.timestamp } };
}

/** The step for the service `service` = { id, form, kept }. A password for messages opens no description, so the step has a login of its own. */
export function sourceOf({ id, form, kept }, fresh) {
  const login = form.login.method === 'message_password' ? { method: 'none' } : form.login;
  return { serviceId: id, form: structuredClone(form), login, kept, secret: '', address: form.soap?.wsdlUrl || form.openapiUrl, shown: new Set(), fresh };
}

/** `shown` holds the parts that turned out to be needed. */
export function renderSource(source) {
  const { address, shown, form, login, secret, kept } = source;
  return `<div data-role="problem"></div>
    ${card(t('source.title'), `
      ${input('source', t('source.address'), address, { hint: t('source.address_hint'), attrs: 'placeholder="https://"' })}
      ${shown.has('internal') ? toggle('internal', t('internal'), t('internal_hint'), form.internalNetwork) : ''}
      ${shown.has('login') ? renderLogin({ login, kept, secret }) : ''}
      ${shown.has('ca') ? renderAuthority() : ''}
      <div class="svc-actions">
        <tf-button data-write variant="primary" icon="download" data-act="load">${escapeHtml(t(shown.size ? 'source.load_again' : 'source.load'))}</tf-button>
        <tf-button data-write variant="secondary" icon="upload" data-act="pick">${escapeHtml(t('source.file'))}</tf-button>
        ${source.fresh ? `<tf-button variant="ghost" data-act="without">${escapeHtml(t('source.without'))}</tf-button>` : ''}
      </div>
      <tf-file-input data-role="source-file" accept=".wsdl,.xml,.zip,.json,.yaml,.yml,.txt" hidden></tf-file-input>
      <p class="form-hint" data-role="loading" aria-live="polite"></p>`)}`;
}

async function base64Of(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let text = '';
  for (let at = 0; at < bytes.length; at += 0x8000) text += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
  return btoa(text);
}

/**
 * Wires the step. `redraw()` draws it again with what `source` holds and
 * `done(form, description)` goes on, without a description when there is none.
 */
export function bindSource(host, source, { redraw, done }) {
  const at = (selector) => host.querySelector(selector);
  const { field, text, on } = valuesOf(host);
  const showProblem = (message, tone = 'danger') => {
    at('[data-role="problem"]').innerHTML = `<tf-alert tone="${tone}" live message="${escapeAttr(message)}"></tf-alert>`;
  };
  const authority = bindAuthority(host, source.form.caPem, (error) => showProblem(serviceErrorText(error)));
  bindLogin(host, source);

  /** What was filled in here, for the request and for the next page. */
  const keep = () => {
    source.address = text('source');
    if (field('internal')) source.form.internalNetwork = on('internal');
    if (field('login')) {
      source.login = readLogin(host);
      source.secret = readSecret(host) ?? '';
    }
    source.form.caPem = authority();
  };

  /** The next page starts with the login that opened the description. */
  const onwards = () => (source.form.login.method === 'message_password' ? source.form : { ...source.form, login: source.login });

  const load = async (file) => {
    keep();
    const { form, login, address, serviceId, secret } = source;
    const buttons = host.querySelectorAll('tf-button');
    buttons.forEach((button) => button.setAttribute('disabled', ''));
    at('[data-role="problem"]').innerHTML = '';
    at('[data-role="loading"]').textContent = t('source.loading');
    try {
      const { description } = await send('Load', {
        serviceId, address: file ? '' : address, file, internalNetwork: form.internalNetwork, login, secret: secret || null, caPem: form.caPem,
      });
      if (host.contains(field('source'))) done(withDescription(onwards(), description), description);
    } catch (error) {
      if (!codeOf(error)) console.error('[settings] external service, description:', error);
      if (!field('source')) return;
      const signedIn = source.shown.has('login') && login.method !== 'none';
      const needed = NEEDED[fetchFault(error) || codeOf(error)];
      const asks = needed && !source.shown.has(needed);
      if (asks) {
        source.shown.add(needed);
        // The way most services want, instead of "no sign-in", which was just refused.
        if (needed === 'login' && login.method === 'none') source.login = { method: 'password', username: '' };
        redraw();
      } else {
        buttons.forEach((button) => button.removeAttribute('disabled'));
        at('[data-role="loading"]').textContent = '';
      }
      showProblem(loadErrorText(error, signedIn), asks ? 'warning' : 'danger');
    }
  };

  at('[data-act="load"]').addEventListener('click', () => {
    if (text('source')) load(null);
    else field('source').setAttribute('error', t('source.needed'));
  });
  field('source').addEventListener('input', () => field('source').removeAttribute('error'));
  field('source').addEventListener('keydown', (event) => {
    if (event.key === 'Enter') at('[data-act="load"]').click();
  });
  const picker = at('[data-role="source-file"]');
  at('[data-act="pick"]').addEventListener('click', () => picker.open());
  picker.addEventListener('change', async (event) => {
    const file = event.detail?.files?.[0];
    if (!file) return;
    if (file.size > MAX_FILE_BYTES) showProblem(t('source.file_large'));
    else load({ name: file.name, contentBase64: await base64Of(file) });
    if (picker.isConnected) picker.clear();
  });
  at('[data-act="without"]')?.addEventListener('click', () => {
    keep();
    done({ ...onwards(), baseUrl: source.form.baseUrl || source.address });
  });
}
