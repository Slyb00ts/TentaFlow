// =============================================================================
// File: modules/settings-services.js
// Description: Settings -> External services: the systems flows and processes
//              may call. The list first; one service on a page of its own, with
//              its address, login, a check of the connection, who may use it and
//              which flows do. The server decides what is wrong with an entry
//              and answers with a code (`external_services.error.<code>`,
//              `external_services.check.<outcome>`); a stored password never
//              comes back, the screen only knows that one is there.
// =============================================================================

import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';
import '/js/components/tf-toggle.js';

const t = (key, vars) => I18n.t(`external_services.${key}`, vars);

// Far above any bundle of authorities; a wrong file of gigabytes is not read.
const MAX_PEM_BYTES = 256 * 1024;
const DEFAULT_ANSWER_KIB = 1024;
const SEARCH_PAUSE_MS = 250;

// What each way to sign in asks for; `secret` names the text of the secret field.
const LOGINS = {
  none: { fields: [] },
  header_key: { fields: ['header'], secret: 'secret_key' },
  password: { fields: ['username'], secret: 'secret_password' },
  bearer: { fields: [], secret: 'secret_token' },
  client_credentials: { fields: ['tokenUrl', 'clientId', 'scope', 'secretInForm'], secret: 'secret_client' },
};

// Which field of the page a refusal of the server is about.
const FIELD_OF = {
  name: 'name', name_taken: 'name', description: 'description', address: 'address', address_https: 'address',
  callback_address: 'callback', check_path: 'check-path', max_response: 'max-answer', key_header: 'header',
  username: 'username', token_address: 'tokenUrl', client_id: 'clientId', scope: 'scope',
  secret: 'secret', secret_needed: 'secret', openapi_address: 'openapi',
};

const BLANK = {
  name: '', description: '', baseUrl: '', internalNetwork: false, login: { method: 'none' }, caPem: '',
  checkPath: '', maxResponseKib: 0, callbackBaseUrl: '', openapiUrl: '', enabled: true,
};

let services = [];
let failed = false;
// The service on its page: { id, updatedAtMs, form, secretSet, secretMissing, allowed, usedBy }; null shows the list.
let open = null;

const send = async (action, fields) => ApiBinary.action('externalServiceRequest', { action, fields });
const codeOf = (error) => /external_service\.([a-z_]+)/.exec(error?.message ?? '')?.[1] ?? '';

/** Why the server refused, in words. */
export function serviceErrorText(error) {
  const code = codeOf(error);
  return code ? t(`error.${code}`) : t('error.unavailable');
}

export async function loadServicesTab() {
  open = null;
  await readList();
}

async function readList() {
  try {
    services = (await send('List')).services;
    failed = false;
  } catch (error) {
    console.error('[settings] external services:', error);
    failed = true;
  }
}

export function renderServicesTab() {
  return `<div class="settings-services">${open ? renderService() : renderList()}</div>`;
}

export function bindServicesTab(host) {
  if (open) bindService(host);
  else bindList(host);
}

function redraw(host) {
  host.innerHTML = renderServicesTab();
  bindServicesTab(host);
}

// ----- the list -----

function renderList() {
  if (failed) {
    return `<tf-alert tone="danger" title="${escapeAttr(t('load_failed'))}" message="${escapeAttr(t('load_failed_hint'))}">
      <div slot="actions"><tf-button size="sm" icon="refresh" data-act="reload">${escapeHtml(t('try_again'))}</tf-button></div></tf-alert>`;
  }
  const add = `<tf-button data-write variant="primary" icon="plus" data-act="add">${escapeHtml(t('add'))}</tf-button>`;
  if (!services.length) {
    return `<div class="card"><div class="card-body">
      <tf-empty-state icon="globe" title="${escapeAttr(t('empty'))}" message="${escapeAttr(t('empty_hint'))}">${add}</tf-empty-state></div></div>`;
  }
  return `<div class="card">
      <div class="card-header"><h3>${escapeHtml(t('title'))}</h3>${add}</div>
      <div class="card-body">
        <p class="form-hint">${escapeHtml(t('hint'))}</p>
        <tf-table variant="flush" data-role="services">
          <tf-column key="name" label="${escapeAttr(I18n.t('common.name'))}" renderer="html" fill></tf-column>
          <tf-column key="address" label="${escapeAttr(t('address'))}" hide-below="720"></tf-column>
          <tf-column key="state" label="${escapeAttr(I18n.t('common.status'))}" renderer="chip"></tf-column>
        </tf-table>
      </div></div>`;
}

function stateChip({ enabled, secretMissing }) {
  if (!enabled) return { status: 'neutral', label: t('state_off') };
  return secretMissing ? { status: 'warn', label: t('state_no_secret') } : { status: 'ok', label: t('state_on') };
}

function bindList(host) {
  host.querySelector('[data-act="reload"]')?.addEventListener('click', async () => {
    await readList();
    redraw(host);
  });
  host.querySelector('[data-act="add"]')?.addEventListener('click', () => {
    open = { id: null, updatedAtMs: 0, form: structuredClone(BLANK), secretSet: false, secretMissing: false, allowed: [], usedBy: [] };
    redraw(host);
    host.querySelector('[data-f="name"]')?.focus();
  });
  const table = host.querySelector('[data-role="services"]');
  if (!table) return;
  table.rows = services.map((service) => ({
    id: service.serviceId,
    name: `<div class="tf-table__cell-title" title="${escapeAttr(service.name)}">${escapeHtml(service.name)}</div>`,
    address: service.baseUrl,
    state: stateChip(service),
  }));
  table.addEventListener('row-click', async (event) => {
    const id = event.detail?.row?.id;
    if (!id) return;
    try {
      open = shown((await send('Get', { serviceId: id })).service);
    } catch (error) {
      toast(serviceErrorText(error), 'error');
      await readList();
    }
    redraw(host);
  });
}

function shown(service) {
  return {
    id: service.serviceId, updatedAtMs: service.updatedAtMs, form: service.form, secretSet: service.secretSet,
    secretMissing: service.secretMissing, allowed: service.allowed, usedBy: service.usedBy,
  };
}

// ----- one service -----

const input = (field, label, value, { hint = '', type = 'text', attrs = '' } = {}) => `
  <tf-input data-f="${field}" type="${type}" label="${escapeAttr(label)}" value="${escapeAttr(String(value ?? ''))}"
    ${hint ? `hint="${escapeAttr(hint)}"` : ''} ${attrs}></tf-input>`;

const toggle = (field, label, hint, on) => `
  <div class="svc-toggle"><tf-toggle data-f="${field}" aria-label="${escapeAttr(label)}" ${on ? 'checked' : ''}></tf-toggle>
    <div><div class="tf-label">${escapeHtml(label)}</div><div class="form-hint">${escapeHtml(hint)}</div></div></div>`;

const card = (title, body, attrs = '') => `
  <div class="card" ${attrs}><div class="card-header"><h3>${escapeHtml(title)}</h3></div><div class="card-body svc-body">${body}</div></div>`;

function renderService() {
  const { form, id } = open;
  return `
    <div class="svc-head">
      <tf-button variant="ghost" size="sm" icon="chevron-left" data-act="back">${escapeHtml(t('title'))}</tf-button>
      <h2>${escapeHtml(id ? form.name : t('new'))}</h2>
    </div>
    <div data-role="problem"></div>
    ${card(t('connection'), `
      ${input('name', t('name'), form.name, { hint: t('name_hint') })}
      ${input('address', t('address'), form.baseUrl, { attrs: 'placeholder="https://"' })}
      ${toggle('internal', t('internal'), t('internal_hint'), form.internalNetwork)}
      <tf-select data-f="login" label="${escapeAttr(t('login'))}" value="${escapeAttr(form.login.method)}">
        ${Object.keys(LOGINS).map((method) => `<option value="${method}" ${method === form.login.method ? 'selected' : ''}>${escapeHtml(t(`login_${method}`))}</option>`).join('')}
      </tf-select>
      <div class="svc-body" data-role="login">${renderLogin(form.login)}</div>
      <tf-disclosure label="${escapeAttr(t('more'))}" data-role="more">
        <div class="svc-body">
          ${toggle('enabled', t('enabled'), t('enabled_hint'), form.enabled)}
          ${input('description', I18n.t('common.description'), form.description)}
          <div>
            <div class="tf-label">${escapeHtml(t('ca'))}</div>
            <div data-role="ca">${renderAuthority(form.caPem)}</div>
            <div class="form-hint">${escapeHtml(t('ca_hint'))}</div>
          </div>
          ${input('max-answer', t('max_answer'), form.maxResponseKib || DEFAULT_ANSWER_KIB, { type: 'number', hint: t('max_answer_hint'), attrs: 'min="1" max="16384"' })}
          ${input('check-path', t('check_path'), form.checkPath, { hint: t('check_path_hint'), attrs: 'placeholder="/"' })}
          ${input('openapi', t('openapi'), form.openapiUrl, { hint: t('openapi_hint'), attrs: 'placeholder="https://"' })}
          ${input('callback', t('callback'), form.callbackBaseUrl, { hint: t('callback_hint'), attrs: 'placeholder="https://"' })}
        </div>
      </tf-disclosure>
      <div data-role="check" aria-live="polite"></div>
      <div class="svc-actions">
        <tf-button data-write variant="primary" icon="check" data-act="save">${escapeHtml(I18n.t('common.save'))}</tf-button>
        <tf-button data-write variant="secondary" icon="network" data-act="check">${escapeHtml(t('check_connection'))}</tf-button>
        ${id ? `<tf-button data-write variant="ghost" icon="trash" data-act="delete">${escapeHtml(I18n.t('common.delete'))}</tf-button>` : ''}
      </div>`)}
    ${id ? card(t('access'), `
      <p class="form-hint">${escapeHtml(t('access_hint'))}</p>
      <div data-role="allowed">${renderAllowed()}</div>
      <tf-combobox data-write data-role="subjects" clear-on-select label="${escapeAttr(t('access_add'))}" placeholder="${escapeAttr(t('access_find'))}"></tf-combobox>`) : ''}
    ${id ? card(t('used_by'), open.usedBy.length
    ? `<ul class="svc-list">${open.usedBy.map((name) => `<li>${escapeHtml(name)}</li>`).join('')}</ul>`
    : `<p class="form-hint">${escapeHtml(t('used_by_none'))}</p>`) : ''}`;
}

function renderLogin(login) {
  const { fields, secret } = LOGINS[login.method] ?? LOGINS.none;
  const parts = fields.map((field) => (field === 'secretInForm'
    ? toggle('secretInForm', t('secret_in_form'), t('secret_in_form_hint'), login.secretInForm)
    : input(field, t(`login_field.${field}`), login[field], field === 'header' ? { attrs: 'placeholder="X-Api-Key"' } : {})));
  if (secret) {
    const kept = open.secretSet && login.method === open.form.login.method;
    const field = input('secret', t(secret), '', {
      type: 'password', hint: kept ? t('secret_kept') : t('secret_hint'), attrs: 'autocomplete="new-password"',
    });
    // An optional switch goes last, after everything that has to be filled in.
    parts.splice(fields.includes('secretInForm') ? 2 : parts.length, 0, field);
  }
  return parts.join('');
}

function renderAuthority(pem) {
  if (!pem) return `<tf-file-input data-write data-role="ca-file" accept=".pem,.crt,.cer" label="${escapeAttr(t('ca_pick'))}"></tf-file-input>`;
  return `<div class="svc-actions"><tf-chip status="ok" icon="check">${escapeHtml(t('ca_set'))}</tf-chip>
    <tf-button data-write variant="ghost" size="sm" icon="trash" data-act="ca-remove">${escapeHtml(t('ca_remove'))}</tf-button></div>`;
}

function renderAllowed() {
  if (!open.allowed.length) return `<tf-alert tone="info" message="${escapeAttr(t('access_none'))}"></tf-alert>`;
  return `<ul class="svc-list">${open.allowed.map((subject, index) => `
    <li><span>${escapeHtml(subject.name)}</span><tf-chip status="neutral">${escapeHtml(t(`subject_${subject.kind}`))}</tf-chip>
      <tf-button data-write variant="ghost" size="sm" icon="trash" data-remove="${index}" aria-label="${escapeAttr(t('access_remove', { name: subject.name }))}"></tf-button></li>`).join('')}</ul>`;
}

function bindService(host) {
  const at = (selector) => host.querySelector(selector);
  const field = (name) => at(`[data-f="${name}"]`);
  const text = (name) => field(name)?.value?.trim() ?? '';
  const on = (name) => !!field(name)?.checked;
  let caPem = open.form.caPem;

  const readForm = () => {
    const login = { method: field('login').value };
    for (const name of LOGINS[login.method].fields) login[name] = name === 'secretInForm' ? on(name) : text(name);
    const limit = Number(text('max-answer'));
    return {
      name: text('name'), description: text('description'), baseUrl: text('address'), internalNetwork: on('internal'),
      login, caPem, checkPath: text('check-path'), callbackBaseUrl: text('callback'), openapiUrl: text('openapi'), enabled: on('enabled'),
      maxResponseKib: limit === DEFAULT_ANSWER_KIB ? 0 : limit,
    };
  };
  // A password is sent as it was typed: a space may be a part of it.
  const readSecret = () => field('secret')?.value || null;

  const showProblem = (error) => {
    const code = codeOf(error);
    const wrong = field(FIELD_OF[code]);
    const words = serviceErrorText(error);
    if (wrong) {
      if (wrong.closest('tf-disclosure')) at('[data-role="more"]').open = true;
      wrong.setAttribute('error', words);
      wrong.focus();
      return;
    }
    if (code === 'ca_pem') at('[data-role="more"]').open = true;
    at('[data-role="problem"]').innerHTML = `<tf-alert tone="danger" live message="${escapeAttr(words)}"></tf-alert>`;
  };
  const clearProblems = () => {
    at('[data-role="problem"]').innerHTML = '';
    at('[data-role="check"]').innerHTML = '';
    host.querySelectorAll('[data-f][error]').forEach((el) => el.removeAttribute('error'));
  };
  const busy = async (button, work) => {
    clearProblems();
    button.setAttribute('disabled', '');
    try {
      await work();
    } catch (error) {
      if (!codeOf(error)) console.error('[settings] external service:', error);
      if (button.isConnected) showProblem(error);
    } finally {
      button.removeAttribute('disabled');
    }
  };

  at('[data-act="back"]').addEventListener('click', async () => {
    open = null;
    await readList();
    redraw(host);
  });

  field('login').addEventListener('change', () => {
    at('[data-role="login"]').innerHTML = renderLogin({ ...open.form.login, method: field('login').value });
  });

  const bindAuthority = () => {
    at('[data-role="ca-file"]')?.addEventListener('change', async (event) => {
      const file = event.detail?.files?.[0];
      if (!file) return;
      if (file.size > MAX_PEM_BYTES) {
        showProblem(new Error('external_service.ca_pem'));
        return;
      }
      drawAuthority(await file.text());
    });
    at('[data-act="ca-remove"]')?.addEventListener('click', () => drawAuthority(''));
  };
  const drawAuthority = (pem) => {
    caPem = pem;
    at('[data-role="ca"]').innerHTML = renderAuthority(pem);
    bindAuthority();
  };
  bindAuthority();

  at('[data-act="save"]').addEventListener('click', (event) => busy(event.currentTarget, async () => {
    const fields = { serviceId: open.id, expectedUpdatedAtMs: open.updatedAtMs, form: readForm(), secret: readSecret() };
    open = shown((await send('Save', fields)).service);
    toast(I18n.t('common.saved'), 'success');
    redraw(host);
  }));

  at('[data-act="check"]').addEventListener('click', (event) => busy(event.currentTarget, async () => {
    at('[data-role="check"]').innerHTML = `<p class="form-hint">${escapeHtml(t('checking'))}</p>`;
    let html = '';
    try {
      const { check } = await send('Check', { serviceId: open.id, form: readForm(), secret: readSecret() });
      // An answer that is an error still proves the address, the network and the certificate.
      const [tone, title] = { ok: ['success', 'check_good'], status: ['warning', 'check_answered'] }[check.outcome] ?? ['danger', 'check_bad'];
      html = `<tf-alert tone="${tone}" title="${escapeAttr(t(title))}"
        message="${escapeAttr(t(`check.${check.outcome}`, { status: check.status, ms: check.durationMs }))}"></tf-alert>`;
    } finally {
      if (at('[data-role="check"]')) at('[data-role="check"]').innerHTML = html;
    }
  }));

  at('[data-act="delete"]')?.addEventListener('click', async (event) => {
    const button = event.currentTarget;
    const sure = await confirmDialog({
      title: t('delete_title', { name: open.form.name }),
      lead: open.usedBy.length ? t('delete_used', { flows: open.usedBy.join(', ') }) : t('delete_lead'),
      confirmLabel: I18n.t('common.delete'),
      confirmIcon: 'trash',
      variant: 'danger',
    });
    if (!sure) return;
    await busy(button, async () => {
      await send('Delete', { serviceId: open.id });
      open = null;
      await readList();
      redraw(host);
    });
  });

  bindAccess(host);
}

// Who may use the service is kept at once: it is a list of its own, not a part of the form above.
function bindAccess(host) {
  const box = host.querySelector('[data-role="allowed"]');
  const finder = host.querySelector('[data-role="subjects"]');
  if (!box) return;
  const store = async (allowed) => {
    try {
      open.allowed = (await send('AccessSet', { serviceId: open.id, allowed })).allowed;
    } catch (error) {
      toast(serviceErrorText(error), 'error');
    }
    if (box.isConnected) box.innerHTML = renderAllowed();
  };
  box.addEventListener('click', (event) => {
    const button = event.target.closest('[data-remove]');
    if (button) store(open.allowed.filter((_, index) => index !== Number(button.dataset.remove)));
  });

  let found = [];
  let timer = 0;
  let asked = 0;
  const search = async (query) => {
    const mine = ++asked;
    try {
      const { subjects } = await send('SubjectSearch', { query });
      if (mine !== asked || !finder.isConnected) return;
      found = subjects.filter(({ kind, id }) => !open.allowed.some((other) => other.kind === kind && other.id === id));
      finder.options = found.map((subject, index) => ({
        value: String(index), label: subject.name, description: t(`subject_${subject.kind}`),
      }));
    } catch (error) {
      console.error('[settings] external service, people:', error);
    }
  };
  finder.addEventListener('focusin', () => { if (!asked) search(''); });
  finder.addEventListener('input', (event) => {
    if (typeof event.detail?.query !== 'string') return;
    clearTimeout(timer);
    timer = setTimeout(() => search(event.detail.query), SEARCH_PAUSE_MS);
  });
  finder.addEventListener('change', async (event) => {
    const subject = event.detail?.value == null ? null : found[Number(event.detail.value)];
    if (!subject) return;
    await store([...open.allowed, subject]);
    if (finder.isConnected) search('');
  });
}
