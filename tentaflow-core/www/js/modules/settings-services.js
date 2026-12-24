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
import { confirmDialog } from '/js/lib/confirm-dialog.js';
import {
  bindAuthority, bindLogin, card, codeOf, input, readLogin, readSecret, renderAuthority, renderLogin, send, serviceErrorText, t, toggle, valuesOf,
} from './settings-service-fields.js';
import { bindSource, renderSource, sourceOf, withPort } from './settings-service-source.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-empty-state.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';

const DEFAULT_ANSWER_KIB = 1024;
const SEARCH_PAUSE_MS = 250;

// Which field of the page a refusal of the server is about.
const FIELD_OF = {
  name: 'name', name_taken: 'name', description: 'description', address: 'address', address_https: 'address',
  callback_address: 'callback', check_path: 'check-path', max_response: 'max-answer', key_header: 'header',
  username: 'username', token_address: 'tokenUrl', client_id: 'clientId', scope: 'scope',
  secret: 'secret', secret_needed: 'secret', openapi_address: 'openapi',
};

const BLANK = {
  name: '', description: '', baseUrl: '', internalNetwork: false, login: { method: 'none' }, caPem: '',
  checkPath: '', maxResponseKib: 0, callbackBaseUrl: '', openapiUrl: '', enabled: true, soap: null,
};

let services = [];
let failed = false;
// The service on its page: { id, updatedAtMs, form, secretSet, secretMissing, allowed, usedBy }; null shows the list.
// `source` is the step that reads the description, `loaded` the description just read and `secret` a password typed
// on the way: the page has them until it is saved.
let open = null;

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
    open.source = sourceOf({ ...open, kept: '' }, true);
    redraw(host);
    host.querySelector('[data-f="source"]')?.focus();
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
    savedName: service.form.name, savedLogin: service.form.login.method,
  };
}

// ----- one service -----

/** The method whose secret the server has. */
const keptLogin = () => (open.secretSet ? open.savedLogin : '');

/** What kind of service it is and where that is known from. */
function renderKind() {
  const { form, loaded } = open;
  if (!loaded && !form.soap) return '';
  const kind = t(form.soap ? 'kind_soap' : 'kind_rest', { address: form.baseUrl || '-' });
  const title = loaded ? t('source.loaded', { count: loaded.operations }) : t('source.saved');
  return `<tf-alert tone="${loaded ? 'success' : 'info'}" title="${escapeAttr(title)}" message="${escapeAttr(kind)}">
    <div slot="actions"><tf-button data-write variant="ghost" size="sm" data-act="source">${escapeHtml(t('source.other'))}</tf-button></div></tf-alert>`;
}

const currentPort = () => open.loaded?.ports.find((port) => port.port === open.form.soap?.port);

/** The ways into a SOAP service, when its description names more than one. */
function renderPorts() {
  const ports = open.loaded?.ports ?? [];
  const skipped = currentPort()?.skipped ?? [];
  return `${ports.length > 1 ? `<tf-select data-f="port" label="${escapeAttr(t('port'))}" hint="${escapeAttr(t('port_hint'))}" value="${escapeAttr(open.form.soap.port)}">
      ${ports.map(({ port, version, operations }) => `<option value="${escapeAttr(port)}" ${port === open.form.soap.port ? 'selected' : ''}>${escapeHtml(t('port_name', { port, version, count: operations }))}</option>`).join('')}
    </tf-select>` : ''}
    ${skipped.length ? `<tf-alert tone="info" message="${escapeAttr(t('skipped', { names: skipped.join(', ') }))}"></tf-alert>` : ''}`;
}

/** What the service asks of a message beyond its content. */
function renderSecurity({ addressing, timestamp }) {
  const { signature = false, encryption = false, other = [] } = currentPort() ?? {};
  const asked = [signature && t('needs_signature'), encryption && t('needs_encryption'), ...other].filter(Boolean);
  return `<tf-disclosure label="${escapeAttr(t('security'))}" note="${escapeAttr(addressing || timestamp ? '' : t('security_off'))}" ${asked.length ? 'open' : ''}>
      <div class="svc-body">
        ${asked.length ? `<tf-alert tone="warning" message="${escapeAttr(t('needs_unmet', { needs: asked.join(', ') }))}"></tf-alert>` : ''}
        ${toggle('timestamp', t('timestamp'), t('timestamp_hint'), timestamp)}
        ${toggle('addressing', t('addressing'), t('addressing_hint'), addressing)}
      </div>
    </tf-disclosure>`;
}

function renderService() {
  const { form, id, source } = open;
  const { soap } = form;
  const address = input('address', t('address'), form.baseUrl, { attrs: 'placeholder="https://"' });
  // An address from the description is right as a rule; a server behind another one describes itself wrongly.
  const addressFolded = soap && form.baseUrl;
  const internal = toggle('internal', t('internal'), t('internal_hint'), form.internalNetwork);
  const head = `
    <div class="svc-head">
      <tf-button variant="ghost" size="sm" icon="chevron-left" data-act="back">${escapeHtml(t('title'))}</tf-button>
      <h2>${escapeHtml(id ? open.savedName : t('new'))}</h2>
    </div>`;
  if (source) return `${head}${renderSource(source)}`;
  return `${head}
    <div data-role="problem"></div>
    ${card(t('connection'), `
      ${renderKind()}
      ${input('name', t('name'), form.name, { hint: t('name_hint') })}
      ${soap ? renderPorts() : ''}
      ${addressFolded ? '' : `${address}${internal}`}
      ${renderLogin({ login: form.login, soap: !!soap, kept: keptLogin(), secret: open.secret ?? '' })}
      ${soap ? renderSecurity(soap) : ''}
      <tf-disclosure label="${escapeAttr(t('more'))}" data-role="more">
        <div class="svc-body">
          ${toggle('enabled', t('enabled'), t('enabled_hint'), form.enabled)}
          ${addressFolded ? `${address}${internal}` : ''}
          ${input('description', I18n.t('common.description'), form.description)}
          ${renderAuthority()}
          ${input('max-answer', t('max_answer'), form.maxResponseKib || DEFAULT_ANSWER_KIB, { type: 'number', hint: t('max_answer_hint'), attrs: 'min="1" max="16384"' })}
          ${soap ? '' : input('check-path', t('check_path'), form.checkPath, { hint: t('check_path_hint'), attrs: 'placeholder="/"' })}
          ${soap ? '' : input('openapi', t('openapi'), form.openapiUrl, { hint: t('openapi_hint'), attrs: 'placeholder="https://"' })}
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

function renderAllowed() {
  if (!open.allowed.length) return `<tf-alert tone="info" message="${escapeAttr(t('access_none'))}"></tf-alert>`;
  return `<ul class="svc-list">${open.allowed.map((subject, index) => `
    <li><span>${escapeHtml(subject.name)}</span><tf-chip status="neutral">${escapeHtml(t(`subject_${subject.kind}`))}</tf-chip>
      <tf-button data-write variant="ghost" size="sm" icon="trash" data-remove="${index}" aria-label="${escapeAttr(t('access_remove', { name: subject.name }))}"></tf-button></li>`).join('')}</ul>`;
}

function bindService(host) {
  const at = (selector) => host.querySelector(selector);
  const { field, text, on } = valuesOf(host);

  at('[data-act="back"]').addEventListener('click', async () => {
    // From the description back to the settings it was opened from.
    if (open.source && !open.source.fresh) open.source = null;
    else {
      open = null;
      await readList();
    }
    redraw(host);
  });
  if (open.source) {
    bindSource(host, open.source, {
      redraw: () => redraw(host),
      done: (form, description) => {
        open = { ...open, form, loaded: description, secret: open.source.secret, source: null };
        redraw(host);
        field('name')?.focus();
      },
    });
    return;
  }

  const readForm = () => {
    const limit = Number(text('max-answer'));
    return {
      name: text('name'), description: text('description'), baseUrl: text('address'), internalNetwork: on('internal'),
      login: readLogin(host), caPem: authority(), checkPath: text('check-path'), callbackBaseUrl: text('callback'), openapiUrl: text('openapi'),
      enabled: on('enabled'), maxResponseKib: limit === DEFAULT_ANSWER_KIB ? 0 : limit,
      soap: open.form.soap && { ...open.form.soap, addressing: on('addressing'), timestamp: on('timestamp') },
    };
  };

  const showProblem = (error) => {
    const code = codeOf(error);
    const wrong = field(FIELD_OF[code]);
    const words = serviceErrorText(error);
    if (wrong) {
      const fold = wrong.closest('tf-disclosure');
      if (fold) fold.open = true;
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

  bindLogin(host, { login: open.form.login, kept: keptLogin() });
  const authority = bindAuthority(host, open.form.caPem, showProblem);

  const keep = () => { open = { ...open, form: readForm(), secret: readSecret(host) ?? '' }; };
  at('[data-act="source"]')?.addEventListener('click', () => {
    keep();
    open.source = { ...sourceOf({ ...open, kept: keptLogin() }, false), secret: open.secret };
    redraw(host);
    field('source')?.focus();
  });
  field('port')?.addEventListener('change', () => {
    keep();
    open.form = withPort(open.form, open.loaded.ports.find((port) => port.port === field('port').value));
    redraw(host);
  });

  at('[data-act="save"]').addEventListener('click', (event) => busy(event.currentTarget, async () => {
    const fields = { serviceId: open.id, expectedUpdatedAtMs: open.updatedAtMs, form: readForm(), secret: readSecret(host) };
    open = shown((await send('Save', fields)).service);
    toast(I18n.t('common.saved'), 'success');
    redraw(host);
  }));

  at('[data-act="check"]').addEventListener('click', (event) => busy(event.currentTarget, async () => {
    at('[data-role="check"]').innerHTML = `<p class="form-hint">${escapeHtml(t('checking'))}</p>`;
    let html = '';
    try {
      const { check } = await send('Check', { serviceId: open.id, form: readForm(), secret: readSecret(host) });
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
