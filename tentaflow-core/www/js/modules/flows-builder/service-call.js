// ===== File: flows-builder/service-call.js - The form of the "call a service" block, the same in a flow and in a process step. =====
//
// The author picks a service an administrator added and says what to ask it for;
// the address and the password are not here. What is typed as a value is an
// expression over the message. The form follows the path (one field for every
// `{part}`), the method (a read sends nothing) and the way the result comes.

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml, fmtDuration } from '/js/utils.js';
import { loadedOptions, pickerRows, refreshOptions } from './references.js';
import '/js/components/tf-alert.js';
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
  service_id: '', method: 'GET', path: '', path_params: {}, query: {}, headers: {}, body_mode: 'none', body_format: 'json',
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

/**
 * The change of `config` that `patch` stands for: a read keeps no body, and a
 * path part that is gone keeps no value, because the server would work it out
 * on every run.
 */
export function serviceCallPatch(config, patch) {
  const next = { ...DEFAULTS, ...config, ...patch };
  const changed = { ...patch };
  if (reads(next.method) && next.body_mode !== 'none') changed.body_mode = 'none';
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

function servicePicker(id) {
  const known = loadedOptions(SOURCE);
  if (known?.options && !known.options.length && !id) {
    return `<div class="fb-field"><tf-alert tone="info" title="${escapeAttr(t('no_services'))}" message="${escapeAttr(t('no_services_hint'))}"></tf-alert></div>`;
  }
  const rows = known?.options ? pickerRows(SOURCE, known.options, id ? [id] : [])
    : [{ value: id, label: known?.failed ? I18n.t('references.list_not_loaded') : I18n.t('common.loading') }];
  if (!id && known?.options) rows.unshift({ value: '', label: I18n.t('flows_config.select_placeholder') });
  const address = known?.options?.find((option) => option.value === id)?.address;
  return select('service_id', `${t('service')} *`, id, rows.map(({ value, label }) => [value, label]))
    + (address ? note(t('service_address', { address })) : '');
}

function resultFields(call) {
  const limit = field('wait_limit_secs', t('wait_limit'), Math.max(1, Math.round(call.wait_limit_secs / 60)), {
    type: 'number', attrs: 'min="1" max="43200"',
    hint: call.wait_limit_secs >= 7200 ? fmtDuration(call.wait_limit_secs * 1000, I18n.getLanguage()) : '',
  });
  if (call.wait === 'poll') {
    return field('poll_path', `${t('poll_path')} *`, call.poll_path, { hint: t('poll_path_hint'), attrs: 'placeholder="/jobs/{id}"' })
      + field('poll_field', t('poll_field'), call.poll_field)
      + field('poll_done', t('poll_done'), call.poll_done, { hint: t('poll_done_hint') })
      + field('poll_failed', t('poll_failed'), call.poll_failed)
      + field('poll_every_secs', t('poll_every'), call.poll_every_secs, { type: 'number', attrs: 'min="1" max="3600"' }) + limit;
  }
  return call.wait === 'callback' ? note(t('callback_hint')) + limit : '';
}

function render(config, process) {
  const call = { ...DEFAULTS, ...config };
  const parts = pathParts(call.path);
  const writes = !reads(call.method);
  return `${servicePicker(call.service_id)}
    ${select('method', t('method'), call.method, METHODS.map((method) => [method, t(`method_${method.toLowerCase()}`)]))}
    ${field('path', t('path'), call.path, { hint: t('path_hint'), attrs: 'placeholder="/"' })}
    ${parts.map((name) => field(`path_params.${name}`, `{${name}} *`, call.path_params[name], { attrs: 'placeholder="payload.id"' })).join('')}
    ${writes ? select('body_mode', t('body_mode'), call.body_mode, ['none', 'payload', 'fields'].map((mode) => [mode, t(`body_${mode}`)])) : ''}
    ${writes && call.body_mode === 'fields' ? pairs('body_fields', t('body_fields')) : ''}
    ${note(t('value_hint'))}${process ? note(t('process_hint')) : ''}
    ${select('wait', t('wait'), call.wait, ['none', 'poll', 'callback'].map((way) => [way, t(`wait_${way}`)]))}
    ${resultFields(call)}
    ${process ? `<div class="fb-field fb-field-row"><div><label class="fb-label">${escapeHtml(t('error_as_result'))}</label>
      ${note(t('error_as_result_hint'))}</div><tf-toggle data-call="error_as_result" aria-label="${escapeAttr(t('error_as_result'))}" ${call.error_as_result ? 'checked' : ''}></tf-toggle></div>` : ''}
    <tf-disclosure data-role="service-more" label="${escapeAttr(t('more'))}">
      ${pairs('query', t('query'))}
      ${pairs('headers', t('headers'), t('headers_hint'))}
      ${writes && call.body_mode !== 'none' ? select('body_format', t('body_format'), call.body_format, ['json', 'form'].map((format) => [format, t(`format_${format}`)])) : ''}
      ${field('timeout_secs', t('timeout'), call.timeout_secs, { type: 'number', attrs: 'min="1" max="600"' })}
      ${field('retries', t('retries'), call.retries, { type: 'number', hint: t('retries_hint'), attrs: 'min="0" max="5"' })}
    </tf-disclosure>`;
}

/**
 * Puts the form into `host` and keeps it in step with the configuration.
 * `config()` gives it as it is now, `change(patch)` stores a change. In a
 * process a failed call may be a result, because a step has no second output.
 */
export function mountServiceCall(host, { config, change, process = false, readOnly = false }) {
  host.classList.add('fb-service-call');
  const draw = () => {
    const focused = host.contains(document.activeElement) ? document.activeElement.closest('[data-call]')?.dataset.call : null;
    const more = host.querySelector('[data-role="service-more"]')?.open;
    host.innerHTML = render(config(), process);
    if (more) host.querySelector('[data-role="service-more"]').open = true;
    host.querySelectorAll('[data-call]').forEach(bind);
    if (focused) host.querySelector(`[data-call="${CSS.escape(focused)}"]`)?.focus();
  };
  const bind = (el) => {
    const key = el.dataset.call;
    if (readOnly) el.setAttribute('disabled', '');
    if (el.tagName === 'TF-KEYVALUE-EDITOR') el.value = config()[key] ?? {};
    el.addEventListener('change', (event) => {
      if (event.target !== el) return;
      const part = key.startsWith('path_params.') ? key.slice('path_params.'.length) : '';
      let value = el.value;
      if (part) value = { ...config().path_params, [part]: value.trim() };
      else if (el.tagName === 'TF-TOGGLE') value = event.detail?.checked ?? el.checked;
      else if (el.getAttribute('type') === 'number') {
        // An emptied number goes back to what the server assumes.
        if (value === '' || !Number.isFinite(Number(value))) value = undefined;
        else value = key === 'wait_limit_secs' ? Number(value) * 60 : Math.round(Number(value));
      } else if (typeof value === 'string') value = value.trim();
      change(serviceCallPatch(config(), { [part ? 'path_params' : key]: value }));
      if (SHAPING.has(key) || key === 'service_id' || key === 'wait_limit_secs') draw();
    });
  };
  draw();
  const before = JSON.stringify(loadedOptions(SOURCE)?.options);
  refreshOptions(SOURCE).catch(() => {}).then(() => {
    if (host.isConnected && JSON.stringify(loadedOptions(SOURCE)?.options) !== before) draw();
  });
}
