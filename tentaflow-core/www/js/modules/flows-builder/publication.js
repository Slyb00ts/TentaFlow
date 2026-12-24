// ===== File: modules/flows-builder/publication.js - "Ustawienia przepływu": how a flow is offered outside the builder =====
//
// A flow with a publish name is a model of the /v1 API: callers name it in the `model` field. The server
// trims the name, refuses one that another flow or an active alias already holds, and unpublishes on "".
// The same window gives the published flow an address of its own (`rest-service.js`), makes it an application
// with a form (`form-app.js`) and declares it as an agent tool (`agent-tool.js`): all of them say who may use
// the flow. `schedules.js` leads to the times at which the server starts it by itself.
// The rules here are pure; `openPublicationWindow` is the window of the mockups (2c, 2d).

import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { buildField } from '/js/lib/actions/fields.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-input.js';
import { readFlowList } from '/js/modules/sla/flow-list.js';
import {
  buildAgentToolSection, declarationOf, isToolNameClash, sameDeclaration, withDeclaration,
} from '/js/modules/flows-builder/agent-tool.js';
import {
  buildRestServiceSection, restServiceOf, sameRestService, schemaRefusal, serviceAddress, withRestService,
} from '/js/modules/flows-builder/rest-service.js';
import { buildFormAppSection, formAppOf, sameFormApp, withFormApp } from '/js/modules/flows-builder/form-app.js';
import { buildSchedulesSection } from '/js/modules/flows-builder/schedules.js';
import { serverText } from '/js/protocol/server-words.js';

export const MODEL_NAME_MAX = 64;

const T = (key, vars) => I18n.t(`flow_publication.${key}`, vars);

/** `POST /v1/chat/completions · model: <name>`: what an application calls. */
export const callAddress = (name) => `POST /v1/chat/completions · model: ${name}`;

/**
 * What is wrong with `text` as a model name, or `null`. The server accepts any non-blank name, so
 * this only keeps out what cannot be a model id in a JSON field: nothing, too long, control characters.
 */
export function modelNameProblem(text) {
  const name = String(text ?? '').trim();
  if (!name) return 'required';
  if ([...name].length > MODEL_NAME_MAX) return 'too_long';
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(name)) return 'characters';
  return null;
}

/**
 * The body fields of the update, or `null` when nothing changes. `initial` is the name the flow has
 * now (`''`/`null` = not published). Off sends `""`, which the server reads as "unpublish".
 */
export function publicationChange(initial, { enabled, name }) {
  const current = (initial ?? '').trim();
  if (!enabled) return current ? { publishedModelName: '' } : null;
  const next = String(name ?? '').trim();
  return next === current ? null : { publishedModelName: next };
}

/**
 * Classifies a refusal of the publish name: `{ kind: 'flow' | 'alias' }`, or `null` for anything else.
 * The server's text is only read to tell the cases apart and is never shown.
 */
export function nameClash(err) {
  const code = typeof err?.code === 'string' ? err.code.toLowerCase() : err?.code;
  const text = serverText(err);
  if (!/flow publish name/i.test(text)) return null;
  if (code != null && code !== 10 && code !== 'bad_request' && code !== 'badrequest') return null;
  if (/active alias/i.test(text)) return { kind: 'alias' };
  // "… is already used by flow 'X'": the server may name the other flow; the current one does not.
  const named = /(?:by|another) flow\s+['"“„‘]([^'"”’]+)['"”’]/i.exec(text);
  return { kind: 'flow', flowName: named ? named[1] : null };
}

/** The localized field error for a clash. `flowName` is the flow holding the name when it is known. */
export function clashMessage(clash, flowName = null) {
  if (clash.kind === 'alias') return T('error.alias');
  const holder = flowName ?? clash.flowName;
  return holder ? T('error.taken_by', { flow: holder }) : T('error.taken');
}

/** The name of the other flow that publishes `name`, from the flow list; `null` when unknown. */
async function holderOf(name, flowId, readList) {
  try {
    const response = await readList();
    const flow = (response.flows ?? []).find((f) => f.id !== flowId && f.publishedModelName === name);
    return flow?.name ?? null;
  } catch {
    return null;
  }
}

/** The name a flow is published under now, from the flow list; `null` when none (or when it cannot be read). */
export async function currentPublication(flowId, readList = readFlowList) {
  const response = await readList();
  const flow = (response.flows ?? []).find((f) => f.id === flowId);
  return flow?.publishedModelName?.trim() || null;
}

/**
 * Opens the window for `flow` (`{ id, name, flowJson }`) published as `current` (`null` = not published).
 * `flowJson` is the flow as the server stores it: the declarations live in it, so a change of one is
 * saved into that JSON and never into unsaved edits of the canvas.
 * `onSaved({ publishedModelName, agentTool, restService, formApp, flowJson })` runs after the server accepted the change;
 * `deps` is for tests.
 */
export function openPublicationWindow({ flow, current, onSaved = () => {}, anchor = null, deps = {} }) {
  const call = deps.call ?? ((payload) => ApiBinary.action('flowUpdateRequest', payload));
  const readList = deps.readList ?? readFlowList;

  const toggle = document.createElement('tf-toggle');
  toggle.setAttribute('label', T('toggle'));
  if (current) toggle.setAttribute('checked', '');
  const toggleField = document.createElement('div');
  toggleField.className = 'tf-act__field';
  toggleField.append(toggle);

  const nameField = buildField({
    key: 'model',
    label: T('name'),
    kind: 'text',
    value: current ?? '',
    placeholder: T('name_placeholder'),
    hint: T('name_hint'),
    maxLength: MODEL_NAME_MAX,
  });
  const nameControl = nameField.el.querySelector('tf-input');

  const address = document.createElement('tf-input');
  address.setAttribute('label', T('address'));
  address.setAttribute('readonly', '');
  const addressField = document.createElement('div');
  addressField.className = 'tf-act__field';
  addressField.append(address);

  const storedService = restServiceOf(flow.flowJson);
  const restService = buildRestServiceSection(storedService);

  const enabled = () => toggle.hasAttribute('checked');
  const refresh = () => {
    for (const el of [nameField.el, addressField]) el.hidden = !enabled();
    const name = enabled() ? nameField.read() : '';
    address.setAttribute('value', name ? callAddress(name) : '');
    restService.setName(name);
  };
  refresh();
  toggle.addEventListener('change', () => { nameField.markError(''); refresh(); });
  nameControl.addEventListener('input', refresh);

  const section = document.createElement('div');
  section.className = 'tf-act__content';
  section.append(toggleField, nameField.el, addressField);

  const storedTool = declarationOf(flow.flowJson);
  const agentTool = buildAgentToolSection(storedTool);
  const storedApp = formAppOf(flow.flowJson);
  const formApp = buildFormAppSection(storedApp, flow.name);

  return openFormWindow({
    cls: 'os-window',
    title: T('title'),
    icon: 'settings',
    subject: T('subject', { name: flow.name }),
    sections: [section, restService.el, formApp.el, buildSchedulesSection(flow.id), agentTool.el],
    fields: [],
    validate: () => {
      if (!agentTool.validate() || !formApp.validate() || !restService.validate()) return false;
      if (!enabled()) return true;
      const problem = modelNameProblem(nameField.read());
      if (problem) {
        nameField.markError(T(`error.${problem}`, { max: MODEL_NAME_MAX }));
        nameField.focus();
        return false;
      }
      return true;
    },
    collect: () => ({ enabled: enabled(), name: nameField.read(), agentTool: agentTool.read(), restService: restService.read(), formApp: formApp.read() }),
    submitLabel: T('submit'),
    errorMessage: (err) => (err?.onField ? '' : T('error.generic')),
    onSubmit: async (values) => {
      const change = publicationChange(current, values) ?? {};
      const toolChanged = !sameDeclaration(storedTool, values.agentTool);
      if (toolChanged) change.flowJson = withDeclaration(flow.flowJson, values.agentTool);
      const serviceChanged = !sameRestService(storedService, values.restService);
      if (serviceChanged) change.flowJson = withRestService(change.flowJson ?? flow.flowJson, values.restService);
      const appChanged = !sameFormApp(storedApp, values.formApp);
      if (appChanged) change.flowJson = withFormApp(change.flowJson ?? flow.flowJson, values.formApp);
      if (!Object.keys(change).length) return { message: T('saved_unchanged') };
      try {
        await call({ flowId: flow.id, ...change });
      } catch (err) {
        if (isToolNameClash(err)) {
          agentTool.markNameTaken();
          throw Object.assign(new Error(''), { onField: true });
        }
        const refusedSchema = schemaRefusal(err);
        if (refusedSchema) {
          restService.markSchema(refusedSchema);
          throw Object.assign(new Error(''), { onField: true });
        }
        const clash = nameClash(err);
        if (!clash) throw err;
        const holder = clash.kind === 'flow' ? await holderOf(values.name.trim(), flow.id, readList) : null;
        nameField.markError(clashMessage(clash, holder));
        nameField.focus();
        // The window keeps its error line empty: the refusal is shown on the field.
        throw Object.assign(new Error(''), { onField: true });
      }
      const publishedModelName = 'publishedModelName' in change ? (change.publishedModelName || null) : current;
      onSaved({
        publishedModelName,
        agentTool: values.agentTool,
        restService: values.restService,
        formApp: values.formApp,
        flowJson: change.flowJson ?? flow.flowJson,
      });
      if (serviceChanged && publishedModelName) {
        return { message: I18n.t(`flow_rest_service.${values.restService ? 'saved' : 'saved_off'}`, { address: serviceAddress(publishedModelName) }) };
      }
      if ('publishedModelName' in change) {
        return { message: publishedModelName ? T('saved_published', { name: publishedModelName }) : T('saved_unpublished') };
      }
      if (appChanged) {
        document.dispatchEvent(new CustomEvent('tf:apps-changed'));
        return { message: I18n.t(`flow_form_app.${values.formApp ? 'saved' : 'saved_off'}`, { name: flow.name }) };
      }
      return { message: values.agentTool ? T('saved_tool', { name: values.agentTool.name }) : T('saved_tool_off') };
    },
    anchor,
  });
}
