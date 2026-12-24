// ===== File: flows-builder/service-call.js - The form of the "call a service" block, the same in a flow and in a process step. =====
//
// The author picks a service an administrator added and says what to ask it for;
// the address and the password are not here. The form follows the path (one
// value for every `{part}`), the method (a read sends nothing) and the way the
// result comes. A call picked from the description of the service
// (service-openapi.js) shows each value the description names instead. A SOAP
// service has operations in place of paths, and one is always picked
// (service-soap.js). A value is chosen from what the message holds
// (service-fields.js); only the lists of names and values take expressions.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml, fmtDuration } from '/js/utils.js';
import { loadedOptions, pickerRows, refreshOptions } from './references.js';
import { fieldWords, mountValue } from './service-fields.js';
import { DESCRIBED, chooseOperation, operationPatch } from './service-openapi.js';
import { NO_OPERATION, chooseSoapOperation, soapPatch } from './service-soap.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-input.js';
import '/js/components/tf-keyvalue-editor.js';
import '/js/components/tf-select.js';
import '/js/components/tf-toggle.js';

const t = (key, vars) => I18n.t(`service_call.${key}`, vars);

export const NODE_TYPE = 'external_service';
const SOURCE = 'external_services';
const METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD'];
// What the server assumes for a setting nobody touched (node_adapters/external_service.rs).
const DEFAULTS = {
  service_id: '', soap_operation: '', only_reads: false, method: 'GET', path: '', path_params: {}, query: {}, headers: {}, body_mode: 'none', body_format: 'json',
  body_fields: {}, timeout_secs: 30, retries: 2, wait: 'none', wait_limit_secs: 600, poll_path: '', poll_every_secs: 10,
  poll_field: 'status', poll_done: 'done', poll_failed: 'failed', error_as_result: false,
};
// A change of one of these draws other fields.
const SHAPING = new Set(['method', 'path', 'body_mode', 'wait']);

const reads = (method) => method === 'GET' || method === 'HEAD';

/** Names of the `{name}` parts of a path, each once. */
export function pathParts(path) {
  return [...new Set([...String(path ?? '').matchAll(/\{([^{}]+)\}/g)].map(([, name]) => name))];
}

const serviceOption = (id) => loadedOptions(SOURCE)?.options?.find((option) => option.value === id);

/** Whether the block calls a SOAP service. The list of services says it before an operation is chosen. */
const callsSoap = (call) => !!call.soap_operation || !!serviceOption(call.service_id)?.soap;

/**
 * The change of `config` that `patch` stands for: a read keeps no body, and a
 * path part that is gone keeps no value, because the server would work it out
 * on every run. Another service may have the paths of the last one, for example
 * a test copy of it, but an operation belongs to its own description.
 */
export function serviceCallPatch(config, patch) {
  const other = 'service_id' in patch && patch.service_id !== config.service_id;
  const changed = other && (callsSoap({ ...DEFAULTS, ...config }) || callsSoap(patch)) ? { ...NO_OPERATION, ...patch } : { ...patch };
  const next = { ...DEFAULTS, ...config, ...changed };
  if (!next.soap_operation && reads(next.method) && next.body_mode !== 'none') changed.body_mode = 'none';
  const parts = pathParts(next.path);
  if (Object.keys(next.path_params).some((name) => !parts.includes(name))) {
    changed.path_params = Object.fromEntries(parts.filter((name) => next.path_params[name]).map((name) => [name, next.path_params[name]]));
  }
  return changed;
}

const field = (key, label, value, { hint = '', type = 'text', attrs = '' } = {}) => `
  <div class="fb-field"><tf-input data-call="${escapeAttr(key)}" type="${type}" label="${escapeAttr(label)}" value="${escapeAttr(String(value ?? ''))}"
    ${hint ? `hint="${escapeAttr(hint)}"` : ''} ${attrs}></tf-input></div>`;

const select = (key, label, value, options) => `
  <div class="fb-field"><tf-select data-call="${key}" label="${escapeAttr(label)}" value="${escapeAttr(value)}" wrap-selected>
    ${options.map(([id, name]) => `<option value="${escapeAttr(id)}" ${id === value ? 'selected' : ''}>${escapeHtml(name)}</option>`).join('')}</tf-select></div>`;

const pairs = (key, label, hint = '') => `
  <div class="fb-field"><tf-keyvalue-editor data-call="${key}" label="${escapeAttr(label)}" key-placeholder="${escapeAttr(t('pair_name'))}"
    value-placeholder="${escapeAttr(t('pair_value'))}" add-label="${escapeAttr(I18n.t('flows_config.map_add'))}"
    remove-label="${escapeAttr(I18n.t('flows_config.map_remove'))}"></tf-keyvalue-editor>${hint ? `<div class="fb-field-hint">${escapeHtml(hint)}</div>` : ''}</div>`;

const note = (text) => `<div class="fb-field-hint">${escapeHtml(text)}</div>`;

function servicePicker(call, soap, readOnly) {
  const id = call.service_id;
  const known = loadedOptions(SOURCE);
  if (known?.options && !known.options.length && !id) {
    return `<div class="fb-field"><tf-alert tone="info" title="${escapeAttr(t('no_services'))}" message="${escapeAttr(t('no_services_hint'))}"></tf-alert></div>`;
  }
  const rows = known?.options ? pickerRows(SOURCE, known.options, id ? [id] : [])
    : [{ value: id, label: known?.failed ? I18n.t('references.list_not_loaded') : I18n.t('common.loading') }];
  if (!id && known?.options) rows.unshift({ value: '', label: I18n.t('flows_config.select_placeholder') });
  const { address } = serviceOption(id) ?? {};
  const pick = soap ? t(call.soap_operation ? 'soap.change' : 'soap.choose') : t('openapi.open');
  return select('service_id', `${t('service')} *`, id, rows.map(({ value, label }) => [value, label]))
    + (address ? note(t('service_address', { address })) : '')
    + (id && !readOnly ? `<div class="fb-field"><tf-button variant="secondary" size="sm" icon="search" data-act="pick">${escapeHtml(pick)}</tf-button></div>` : '');
}

/** The place of one value; `mountValue` fills it. */
const valueSlot = (setting, name) => `<div class="fb-field" data-value="${escapeAttr(`${setting}.${name}`)}"></div>`;

/** The call as the description gives it, its values and what comes back. */
function operationFields(call, parts) {
  const { operation } = call;
  const rows = Object.keys(DESCRIBED).flatMap((setting) => (operation[setting] ?? [])
    .filter(({ name }) => setting !== 'path_params' || parts.includes(name))
    .map((described) => ({ setting, described, value: call[setting][described.name] })));
  const shown = ({ described, value }) => described.required || value !== undefined;
  const draw = (list) => list.map(({ setting, described }) => valueSlot(setting, described.name)).join('');
  const optional = rows.filter((row) => !shown(row));
  return `<div class="fb-field"><div class="fb-service-path">${escapeHtml(call.soap_operation || `${call.method} ${call.path}`)}</div>
      ${operation.summary ? note(operation.summary) : ''}
      ${call.soap_operation ? '' : `<tf-button variant="ghost" size="sm" icon="edit" data-act="by-hand">${escapeHtml(t('openapi.by_hand'))}</tf-button>`}</div>
    ${draw(rows.filter(shown))}
    ${call.body_mode === 'payload' ? note(t('openapi.whole')) : ''}
    ${operation.cut ? note(t('fields_cut')) : ''}
    ${optional.length ? `<tf-disclosure data-role="service-optional" label="${escapeAttr(t('openapi.optional', { count: optional.length }))}">${draw(optional)}</tf-disclosure>` : ''}
    ${operation.answer?.length ? `<tf-disclosure data-role="service-answer" label="${escapeAttr(t('openapi.answer'))}">
      <ul class="fb-service-answer">${operation.answer.map(fieldWords).map(({ label, hint }) => `<li><strong>${escapeHtml(label)}</strong>${hint ? ` · ${escapeHtml(hint)}` : ''}</li>`).join('')}</ul></tf-disclosure>` : ''}`;
}

/** The values of a setting the description does not name. */
function others(call, setting) {
  const named = new Set((call.operation?.[setting] ?? []).map(({ name }) => name));
  return Object.fromEntries(Object.entries(call[setting]).filter(([name]) => !named.has(name)));
}

function resultFields(call, process) {
  const limit = field('wait_limit_secs', t('wait_limit'), Math.max(1, Math.round(call.wait_limit_secs / 60)), {
    type: 'number', attrs: 'min="1" max="43200"',
    hint: call.wait_limit_secs >= 7200 ? fmtDuration(call.wait_limit_secs * 1000, I18n.getLanguage()) : '',
  }) + (process ? '' : note(t('wait_limit_flow')));
  if (call.wait === 'poll') {
    return field('poll_path', `${t('poll_path')} *`, call.poll_path, { hint: t('poll_path_hint'), attrs: 'placeholder="/jobs/{id}"' })
      + field('poll_field', t('poll_field'), call.poll_field)
      + field('poll_done', t('poll_done'), call.poll_done, { hint: t('poll_done_hint') })
      + field('poll_failed', t('poll_failed'), call.poll_failed)
      + field('poll_every_secs', t('poll_every'), call.poll_every_secs, { type: 'number', attrs: 'min="1" max="3600"' }) + limit;
  }
  return call.wait === 'callback' ? note(t(call.soap_operation ? 'soap.callback_hint' : 'callback_hint')) + limit : '';
}

const switchField = (key, label, hint, on) => `<div class="fb-field fb-field-row"><div><label class="fb-label">${escapeHtml(label)}</label>
  ${note(hint)}</div><tf-toggle data-call="${key}" aria-label="${escapeAttr(label)}" ${on ? 'checked' : ''}></tf-toggle></div>`;

function render(config, process, readOnly) {
  const call = { ...DEFAULTS, ...config };
  const soap = callsSoap(call);
  const service = servicePicker(call, soap, readOnly);
  if (soap && !call.soap_operation) return service;
  const parts = pathParts(call.path);
  const writes = soap || !reads(call.method);
  const byHand = () => `${select('method', t('method'), call.method, METHODS.map((method) => [method, t(`method_${method.toLowerCase()}`)]))}
    ${field('path', t('path'), call.path, { hint: t('path_hint'), attrs: 'placeholder="/"' })}
    ${parts.map((name) => valueSlot('path_params', name)).join('')}
    ${writes ? select('body_mode', t('body_mode'), call.body_mode, ['none', 'payload', 'fields'].map((mode) => [mode, t(`body_${mode}`)])) : ''}
    ${writes && call.body_mode === 'fields' ? pairs('body_fields', t('body_fields'), t('value_hint')) : ''}`;
  // An operation that came with an imported flow has no description beside it.
  const described = call.operation ?? (soap ? { summary: '', answer: [] } : null);
  return `${service}
    ${described ? operationFields({ ...call, operation: described }, parts) : byHand()}
    ${process ? note(t('process_hint')) : ''}
    ${select('wait', t('wait'), call.wait, ['none', ...(soap ? [] : ['poll']), 'callback'].map((way) => [way, t(`wait_${way}`)]))}
    ${resultFields(call, process)}
    ${process ? switchField('error_as_result', t('error_as_result'), t('error_as_result_hint'), call.error_as_result) : ''}
    <tf-disclosure data-role="service-more" label="${escapeAttr(t('more'))}">
      ${soap ? switchField('only_reads', t('only_reads'), t('only_reads_hint'), call.only_reads) : pairs('query', t('query'), t('value_hint'))}
      ${soap ? '' : pairs('headers', t('headers'), t('headers_hint'))}
      ${described && call.body_mode === 'fields' ? pairs('body_fields', t(soap ? 'soap.other_fields' : 'body_fields'), t('value_hint')) : ''}
      ${!soap && writes && call.body_mode !== 'none' ? select('body_format', t('body_format'), call.body_format, ['json', 'form'].map((format) => [format, t(`format_${format}`)])) : ''}
      ${field('timeout_secs', t('timeout'), call.timeout_secs, { type: 'number', attrs: 'min="1" max="600"' })}
      ${field('retries', t('retries'), call.retries, { type: 'number', hint: t(soap ? 'soap.retries_hint' : 'retries_hint'), attrs: 'min="0" max="5"' })}
    </tf-disclosure>`;
}

/** The values of a setting that have an input of their own. */
function describedValues(config, setting) {
  const call = { ...DEFAULTS, ...config };
  const left = others(call, setting);
  return Object.fromEntries(Object.entries(call[setting]).filter(([name]) => !(name in left)));
}

/** `query.limit`: one value of a setting that holds many; the name may hold dots of its own. */
const valueAt = (key) => /^(\w+)\.(.+)$/s.exec(key).slice(1);

/** A setting with one value changed. An emptied one goes, unless the call cannot do without it: then the save asks for it. */
function withValue(config, setting, name, value) {
  const next = { ...config[setting], [name]: value };
  const needed = setting === 'path_params' || config.operation?.[setting]?.some((described) => described.name === name && described.required);
  if (!value && !needed) delete next[name];
  return next;
}

/** A value under its setting. An empty body field would go as `null`, so one that may be left out is named to the server. */
function valuePatch(config, setting, name, value, skip) {
  const patch = { [setting]: withValue(config, setting, name, value) };
  if (setting !== 'body_fields') return patch;
  const names = (config.skip_empty ?? []).filter((other) => other !== name);
  if (skip) names.push(name);
  return { ...patch, skip_empty: names.length ? names : undefined };
}

/**
 * Puts the form into `host` and keeps it in step with the configuration.
 * `config()` gives it as it is now, `change(patch)` stores a change and
 * `messageFields()` lists what the message has here (message-fields.js). In a
 * process a failed call may be a result, because a step has no second output.
 * The returned function offers the message fields anew.
 */
export function mountServiceCall(host, { config, change, messageFields = () => [], process = false, readOnly = false }) {
  host.classList.add('fb-service-call');
  let offers = [];
  const draw = () => {
    const focused = host.contains(document.activeElement) ? document.activeElement.closest('[data-call]')?.dataset.call : null;
    const unfolded = [...host.querySelectorAll('tf-disclosure')].filter((el) => el.open).map((el) => el.dataset.role);
    host.innerHTML = render(config(), process, readOnly);
    host.querySelectorAll('tf-disclosure').forEach((el) => { if (unfolded.includes(el.dataset.role)) el.open = true; });
    host.querySelectorAll('[data-call]').forEach(bind);
    offers = [...host.querySelectorAll('[data-value]')].map(mount);
    host.querySelector('[data-act="pick"]')?.addEventListener('click', pick);
    host.querySelector('[data-act="by-hand"]')?.addEventListener('click', () => {
      change({ operation: undefined });
      draw();
    });
    if (focused) host.querySelector(`[data-call="${CSS.escape(focused)}"]`)?.focus();
  };
  const pick = async () => {
    const serviceId = config().service_id;
    const { hasOpenapi = false, label = '' } = serviceOption(serviceId) ?? {};
    const soap = callsSoap({ ...DEFAULTS, ...config() });
    const operation = await (soap ? chooseSoapOperation({ serviceId, serviceName: label }) : chooseOperation({ serviceId, hasOpenapi }));
    if (!operation || !host.isConnected || config().service_id !== serviceId) return;
    const patch = soap ? soapPatch : operationPatch;
    change(serviceCallPatch(config(), patch(operation, messageFields().map(({ path }) => path))));
    draw();
  };
  const mount = (el) => {
    const [setting, name] = valueAt(el.dataset.value);
    const call = { ...DEFAULTS, ...config() };
    const described = call.operation?.[setting]?.find((other) => other.name === name);
    const words = described ? fieldWords(described) : { label: `{${name}}`, hint: '' };
    const required = described ? described.required : setting === 'path_params';
    return mountValue(el, {
      field: { ...words, label: required ? `${words.label} *` : words.label, kind: described?.kind, choices: described?.choices, optional: !required },
      value: call[setting][name],
      messageFields,
      later: call.wait === 'callback' && !call.soap_operation,
      readOnly,
      change: (value, skip) => change(valuePatch(config(), setting, name, value, skip)),
    });
  };
  const bind = (el) => {
    const key = el.dataset.call;
    if (readOnly) el.setAttribute('disabled', '');
    if (el.tagName === 'TF-KEYVALUE-EDITOR') el.value = others({ ...DEFAULTS, ...config() }, key);
    el.addEventListener('change', (event) => {
      if (event.target !== el) return;
      let value = el.value;
      if (el.tagName === 'TF-KEYVALUE-EDITOR') value = { ...describedValues(config(), key), ...value };
      else if (el.tagName === 'TF-TOGGLE') value = event.detail?.checked ?? el.checked;
      else if (el.getAttribute('type') === 'number') {
        // An emptied number goes back to what the server assumes.
        if (value === '' || !Number.isFinite(Number(value))) value = undefined;
        else value = key === 'wait_limit_secs' ? Number(value) * 60 : Math.round(Number(value));
      } else if (typeof value === 'string') value = value.trim();
      change(serviceCallPatch(config(), { [key]: value }));
      if (SHAPING.has(key) || key === 'service_id' || key === 'wait_limit_secs') draw();
    });
  };
  draw();
  const before = JSON.stringify(loadedOptions(SOURCE)?.options);
  refreshOptions(SOURCE).catch(() => {}).then(() => {
    if (host.isConnected && JSON.stringify(loadedOptions(SOURCE)?.options) !== before) draw();
  });
  return () => offers.forEach((offer) => offer());
}
