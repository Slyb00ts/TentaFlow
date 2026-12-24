// ===== File: modules/flows-builder/rest-service.js - the "REST service" part of the flow settings window =====
//
// A published flow may have an address of its own under /v1/flows (flow_json
// `rest_service`, api/flow_service.rs). The name it is published under is the
// last part of the address, so the service exists only while the name does.

import { I18n } from '/js/i18n.js';
import { buildField } from '/js/lib/actions/fields.js';
import { copyText } from '/js/lib/clipboard.js';
import { serverText } from '/js/protocol/server-words.js';
import { toast } from '/js/utils.js';
import '/js/components/tf-button.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-input.js';
import '/js/components/tf-toggle.js';

const T = (key, params) => I18n.t(`flow_rest_service.${key}`, params);

/** The address of the service of the flow published as `name`. */
export const serviceAddress = (name) => `${location.origin}/v1/flows/${encodeURIComponent(name)}`;

/** The declaration a stored flow JSON carries, or `null`. */
export function restServiceOf(flowJson) {
  try {
    const service = JSON.parse(flowJson || '{}').rest_service;
    return service && typeof service === 'object' ? service : null;
  } catch {
    return null;
  }
}

/** Whether two declarations (or their absence) say the same. */
export const sameRestService = (a, b) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/** The flow JSON with `service` in place of the declaration it carries. */
export function withRestService(flowJson, service) {
  const graph = JSON.parse(flowJson || '{"nodes":[],"edges":[]}');
  if (service) graph.rest_service = service;
  else delete graph.rest_service;
  return JSON.stringify(graph);
}

/** What the server found wrong with the data description, or `null` for another refusal. */
export const schemaRefusal = (err) => /flow rest service: (?:invalid schema: )?(.+)/is.exec(serverText(err))?.[1] ?? null;

/** A JSON text: `{ value }` (`null` when empty) or `{ problem }`. */
function readSchema(text) {
  if (!text.trim()) return { value: null };
  try {
    const value = JSON.parse(text);
    if (value && typeof value === 'object' && !Array.isArray(value)) return { value };
  } catch { /* the same message as for a value that is no object */ }
  return { problem: true };
}

/** An address to give to somebody: how it is called stands before it, and only the address is copied. */
function readonlyAddress(label, method, hint = '') {
  const input = document.createElement('tf-input');
  input.setAttribute('label', label);
  input.setAttribute('readonly', '');
  const copy = document.createElement('tf-button');
  copy.setAttribute('variant', 'secondary');
  copy.setAttribute('icon', 'copy');
  copy.textContent = I18n.t('common.copy');
  const row = document.createElement('div');
  row.className = 'fb-address';
  row.append(input, copy);
  const el = document.createElement('div');
  el.className = 'tf-act__field tf-act__field--wide';
  el.append(row);
  if (hint) {
    const note = document.createElement('div');
    note.className = 'fb-field-hint';
    note.textContent = hint;
    el.append(note);
  }
  let address = '';
  copy.addEventListener('click', async () => {
    const copied = await copyText(address);
    toast(copied ? I18n.t('common.copied') : T('copy_failed'), copied ? 'success' : 'error');
  });
  return {
    el,
    show(next) {
      address = next;
      input.setAttribute('value', next ? `${method} ${next}` : '');
    },
  };
}

/**
 * The fields for the settings window. `setName(name)` follows the name the flow
 * is published under (`''` = not published, no service); `validate()` marks the
 * faulty field, `read()` is the declaration or `null`, `markSchema(reason)`
 * shows the refusal of the server.
 */
export function buildRestServiceSection(current) {
  const toggle = document.createElement('tf-toggle');
  toggle.setAttribute('label', T('enabled'));
  if (current) toggle.setAttribute('checked', '');
  const note = document.createElement('div');
  note.className = 'fb-field-hint';
  const toggleField = document.createElement('div');
  toggleField.className = 'tf-act__field tf-act__field--wide';
  toggleField.append(toggle, note);

  const call = readonlyAddress(T('address'), 'POST');
  const job = readonlyAddress(T('job'), 'POST', T('job_hint'));
  const description = readonlyAddress(T('description'), 'GET', T('description_hint'));
  const schema = buildField({
    key: 'rest_schema', kind: 'area', label: T('schema'), hint: T('schema_hint'),
    placeholder: '{ "type": "object", "required": ["pesel"], "properties": { "pesel": { "type": "string" } } }',
    value: current?.input_schema ? JSON.stringify(current.input_schema, null, 2) : '',
  });

  // Only a developer needs these.
  const more = document.createElement('tf-disclosure');
  more.setAttribute('label', T('more'));
  more.className = 'tf-act__field--wide';
  const inside = document.createElement('div');
  inside.className = 'tf-act__content';
  inside.append(job.el, description.el, schema.el);
  more.append(inside);

  let name = '';
  const enabled = () => !!name && toggle.hasAttribute('checked');
  const refresh = () => {
    toggle.toggleAttribute('disabled', !name);
    note.textContent = T(name ? 'access' : 'needs_name');
    for (const el of [call.el, more]) el.hidden = !enabled();
    call.show(name && serviceAddress(name));
    job.show(name && `${serviceAddress(name)}/jobs`);
    description.show(name && `${serviceAddress(name)}/openapi.json`);
  };
  toggle.addEventListener('change', refresh);
  refresh();

  const el = document.createElement('div');
  el.className = 'tf-act__content';
  el.dataset.section = 'rest-service';
  el.append(toggleField, call.el, more);

  const markSchema = (message) => {
    more.setAttribute('open', '');
    schema.markError(message);
    schema.focus();
  };

  return {
    el,
    setName(next) {
      name = next;
      refresh();
    },
    read() {
      if (!enabled()) return null;
      const { value } = readSchema(schema.read());
      // What this window has no field for (the SOAP side, the description of the result) stays as it was.
      const { input_schema: _, ...kept } = current ?? {};
      return { ...(value ? { input_schema: value } : {}), ...kept };
    },
    validate() {
      if (!enabled() || !readSchema(schema.read()).problem) return true;
      markSchema(T('err_json'));
      return false;
    },
    markSchema: (reason) => markSchema(T('err_schema', { reason })),
  };
}
