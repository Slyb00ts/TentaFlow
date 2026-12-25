// ===== File: modules/flows-builder/rest-service.js - the "REST service" part of the flow settings window =====
//
// A published flow may have an address of its own under /v1/flows (flow_json
// `rest_service`, api/flow_service.rs). The name it is published under is the
// last part of the address, so the service exists only while the name does.
// With `soap` it is called by SOAP as well, under the same rights.

import { I18n } from '/js/i18n.js';
import { buildField } from '/js/lib/actions/fields.js';
import { copyText } from '/js/lib/clipboard.js';
import { serverText } from '/js/protocol/server-words.js';
import { buildDescribedFields } from '/js/modules/flows-builder/described-fields.js';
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
      input.setAttribute('value', next ? `${method} ${next}`.trim() : '');
    },
  };
}

/** A switch with a line about it. */
function buildSwitch(label, on) {
  const toggle = document.createElement('tf-toggle');
  toggle.setAttribute('label', label);
  toggle.toggleAttribute('checked', !!on);
  const note = document.createElement('div');
  note.className = 'fb-field-hint';
  const el = document.createElement('div');
  el.className = 'tf-act__field tf-act__field--wide';
  el.append(toggle, note);
  return { el, toggle, note, on: () => toggle.hasAttribute('checked') };
}

/**
 * The fields for the settings window. `setName(name)` follows the name the flow
 * is published under (`''` = not published, no service); `validate()` marks the
 * faulty field, `read()` is the declaration or `null`, `markSchema(reason)`
 * shows the refusal of the server.
 */
export function buildRestServiceSection(current) {
  const rest = buildSwitch(T('enabled'), current);
  const soap = buildSwitch(T('soap'), current?.soap);
  soap.note.textContent = T('soap_hint');

  const call = readonlyAddress(T('address'), 'POST');
  const job = readonlyAddress(T('job'), 'POST', T('job_hint'));
  const description = readonlyAddress(T('description'), 'GET', T('description_hint'));
  const schema = buildField({
    key: 'rest_schema', kind: 'area', label: T('schema'), hint: T('schema_hint'),
    placeholder: '{ "type": "object", "required": ["pesel"], "properties": { "pesel": { "type": "string" } } }',
    value: current?.input_schema ? JSON.stringify(current.input_schema, null, 2) : '',
  });

  const wsdl = readonlyAddress(T('wsdl'), '', T('wsdl_hint'));
  const text = schema.el.querySelector('tf-textarea');
  // The same description as the text for developers: whichever of the two changes, the other follows.
  const takes = buildDescribedFields({ title: T('takes'), hint: T('takes_hint'), changed: (next) => { text.value = JSON.stringify(next, null, 2); schema.markError(''); } });
  const gives = buildDescribedFields({ title: T('gives'), hint: T('gives_hint'), changed: () => {} });
  takes.show(current?.input_schema ?? null);
  gives.show(current?.output_schema ?? null);
  text.addEventListener('input', () => {
    const { value, problem } = readSchema(schema.read());
    if (!problem) takes.show(value);
  });
  const refused = document.createElement('div');
  refused.className = 'tf-act__field-error tf-act__field--wide';
  refused.setAttribute('role', 'alert');
  const bySoap = [wsdl.el, takes.el, gives.el, refused];

  // Only a developer needs these.
  const more = document.createElement('tf-disclosure');
  more.setAttribute('label', T('more'));
  more.className = 'tf-act__field--wide';
  const inside = document.createElement('div');
  inside.className = 'tf-act__content';
  inside.append(job.el, description.el, schema.el);
  more.append(inside);

  let name = '';
  const enabled = () => !!name && rest.on();
  const refresh = () => {
    rest.toggle.toggleAttribute('disabled', !name);
    rest.note.textContent = T(name ? 'access' : 'needs_name');
    for (const el of [call.el, soap.el, more]) el.hidden = !enabled();
    for (const el of bySoap) el.hidden = !enabled() || !soap.on();
    refused.textContent = '';
    call.show(name && serviceAddress(name));
    job.show(name && `${serviceAddress(name)}/jobs`);
    description.show(name && `${serviceAddress(name)}/openapi.json`);
    wsdl.show(name && `${serviceAddress(name)}/soap?wsdl`);
  };
  for (const { toggle } of [rest, soap]) toggle.addEventListener('change', refresh);
  refresh();

  const el = document.createElement('div');
  el.className = 'tf-act__content';
  el.dataset.section = 'rest-service';
  el.append(rest.el, call.el, soap.el, ...bySoap, more);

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
      const next = { ...current, input_schema: value ?? undefined, soap: undefined };
      // SOAP has to know the fields of both sides; the description of the result stays without it as well.
      if (soap.on()) Object.assign(next, { input_schema: value ?? takes.read(), output_schema: gives.read(), soap: true });
      return Object.fromEntries(Object.entries(next).filter(([, said]) => said !== undefined));
    },
    validate() {
      if (!enabled() || !readSchema(schema.read()).problem) return true;
      markSchema(T('err_json'));
      return false;
    },
    markSchema(reason) {
      if (!soap.on()) { markSchema(T('err_schema', { reason })); return; }
      refused.textContent = T('err_schema', { reason });
      refused.scrollIntoView?.({ block: 'nearest' });
    },
  };
}
