// ===== File: flows-builder/builder-actions.js - what can be done with a whole flow or process, from its row and from its editor =====

import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { executionsTable } from '/js/lib/flow-executions.js';
import { readFlowList } from '/js/modules/sla/flow-list.js';
import { openAssignPolicyWindow } from '/js/modules/sla/assign-window.js';
import { startSlaState } from '/js/modules/sla/exec-state.js';
import { checkProcessDocument, emptyProcessModel, processCommand, processImportNeedsReview } from '/js/modules/flows-builder/bpmn.js';
import { openProcessImportReview } from '/js/modules/flows-builder/process-import.js';
import { openProcessImport, saveFile } from '/js/modules/flows-builder/process-file.js';
import { formHtml, row, select, textArea, textInput } from '/js/modules/flows-builder/panel.js';

// A flow needs a block that starts it, so a new one comes with it (R5, flow_engine/validation.rs).
const START = { id: 't1', type: 'trigger', position: { x: 0, y: 0 }, config: {} };
const BLANK_FLOW = JSON.stringify({ nodes: [START], edges: [] });
// The question goes to the model and its answer comes back. A model that is not named is the one the caller asks for.
const SIMPLE_FLOW = JSON.stringify({
  nodes: [START, { id: 'm1', type: 'llm', position: { x: 420, y: 0 }, config: {} }, { id: 'o1', type: 'output', position: { x: 840, y: 0 }, config: { mode: 'stream' } }],
  edges: [{ from_node: 't1', from_port: 'text', to_node: 'm1', to_port: 'in' }, { from_node: 'm1', from_port: 'stream', to_node: 'o1', to_port: 'text' }],
});
const EMPTY_CHOICE = '';
const BLANK_CHOICE = 'blank';
const PAGE = 100;
// The list answers one page without a total: a full page means "the latest N", not "N in all".
const EXEC_PAGE_SIZE = 100;
export const execMetaKey = (count) => (count >= EXEC_PAGE_SIZE ? 'flows.exec_meta_latest' : 'flows.exec_meta');

export const openFlow = (flowId) => Router.navigate('flow-builder', { flowId, mode: 'flow' });
export const openProcess = (definitionId) => Router.navigate('flow-builder', { flowId: definitionId, mode: 'bpmn' });
const sameName = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
const fileName = (name) => name.replace(/[^\p{L}\p{N}_-]/gu, '_');

/** Every process the caller may open, the list being served in pages. */
export async function readProcesses() {
  const found = [];
  for (;;) {
    const { definitions, total } = await ApiBinary.one('processDefinitionListRequest', { offset: found.length, limit: PAGE });
    found.push(...definitions);
    if (!definitions.length || found.length >= total) return found;
  }
}

// Asks for the name, the description and what to start from; `blank` offers a start with nothing drawn, `sources` are `[id, name]` of what may be copied.
function askNew({ title, icon, simple, blank, sources, from, name, description, taken, anchor, create }) {
  const section = document.createElement('div');
  const label = (key) => I18n.t(`flows.${key}`);
  section.innerHTML = formHtml([
    row(label('col_name'), textInput('name', name, label('col_name'), { placeholder: label(icon === 'graph' ? 'new_name_example' : 'new_process_example') })),
    row(label('col_desc'), textArea('description', description, label('col_desc'), { rows: 2, placeholder: label('new_desc_example') })),
    row(label('new_from'), select('from', [[EMPTY_CHOICE, simple], ...(blank ? [[BLANK_CHOICE, blank]] : []), ...sources.map(([id, text]) => [id, I18n.t('flows.new_copy_of', { name: text })])], from ?? EMPTY_CHOICE, label('new_from'))),
  ]);
  const read = (key) => section.querySelector(`[data-k="${key}"]`).value;
  openFormWindow({ title, icon, width: 460, cls: 'os-window', sections: [section], anchor, submitLabel: label('new_create'),
    canSubmit: () => !!read('name').trim(), collect: () => ({ name: read('name').trim(), description: read('description').trim(), from: read('from') }),
    onSubmit: async (values) => {
      if (taken.some((other) => sameName(other, values.name))) throw new Error(label('new_name_taken'));
      await create(values);
    } });
  section.querySelector('tf-input').focus();
}

/** Makes a flow and opens it; `from` is the flow it starts as a copy of. */
export async function newFlow({ from = null, anchor = null } = {}) {
  const { flows } = await readFlowList();
  const source = flows.find((flow) => flow.id === from);
  askNew({ title: I18n.t(source ? 'flows.copy_title' : 'flows.new_flow_btn'), icon: 'graph', simple: I18n.t('flows.new_from_simple'), blank: I18n.t('flows.new_from_blank'), sources: flows.map((flow) => [flow.id, flow.name]), from: source?.id,
    name: source ? I18n.t('flows.copy_name', { name: source.name }) : '', description: source?.description ?? '', taken: flows.map((flow) => flow.name), anchor,
    create: async ({ name, description, from: copied }) => {
      const graphJson = copied === BLANK_CHOICE ? BLANK_FLOW : copied ? (await ApiBinary.one('flowDetailRequest', { flowId: copied })).graphJson : SIMPLE_FLOW;
      const { flowId } = await ApiBinary.action('flowCreateRequest', { name, description: description || null, graphJson: withoutTool(graphJson) });
      if (!flowId) throw new Error(I18n.t('flows.create_error_missing_id'));
      openFlow(flowId);
    } });
}
// The name of an agent tool belongs to one flow: a copy starts without it.
function withoutTool(graphJson) {
  const { agent_tool: _tool, ...graph } = JSON.parse(graphJson);
  return JSON.stringify(graph);
}

async function saveProcess(command, name, description, model) {
  const response = await ApiBinary.one('processDefinitionSaveRequest', command({ definitionId: null, expectedRevision: 0, name, description, model }));
  return response.definition.definitionId;
}

/** Makes a process and opens it; `from` is the process it starts as a copy of. */
export async function newProcess({ from = null, anchor = null } = {}) {
  const processes = await readProcesses();
  const command = processCommand();
  const source = processes.find((entry) => entry.definitionId === from);
  askNew({ title: I18n.t(source ? 'bpmn.copy_title' : 'bpmn.new_process'), icon: 'workflow', simple: I18n.t('bpmn.new_from_empty'), sources: processes.map((entry) => [entry.definitionId, entry.name]), from: source?.definitionId,
    name: source ? I18n.t('flows.copy_name', { name: source.name }) : '', description: source?.description ?? '', taken: processes.map((entry) => entry.name), anchor,
    create: async ({ name, description, from: copied }) => {
      const model = copied ? (await ApiBinary.one('processDefinitionGetRequest', { definitionId: copied })).definition.model : emptyProcessModel();
      openProcess(await saveProcess(command, name, description, model));
    } });
}

// What the translation of a document said, kept until the editor of the process it became has read it.
const imported = new Map();
export function takeImport(definitionId) {
  const response = imported.get(definitionId) ?? null;
  imported.delete(definitionId);
  return response;
}

/** Makes a process of a BPMN document. What the translation could not keep is read before anything is made. */
export function importProcess({ anchor = null, initialXml = '' } = {}) {
  const command = processCommand();
  const make = async (response) => {
    const id = await saveProcess(command, response.model.processName || I18n.t('bpmn.imported_name'), '', response.model);
    imported.set(id, response);
    openProcess(id);
    return true;
  };
  openProcessImport({ note: I18n.t('bpmn.import_new_hint'), initialXml, anchor, onRead: async (response, xml) => {
    if (processImportNeedsReview(response)) {
      openProcessImportReview({ response, returnFocus: anchor, onReveal: () => {}, onImport: () => make(response), onBack: () => importProcess({ anchor, initialXml: xml }), onDismiss: () => {} });
      return undefined;
    }
    await make(response);
    return { message: I18n.t('bpmn.imported_draft') };
  } });
}

/** Makes a flow of a file handed out by `downloadFlow`. */
export function importFlow({ anchor = null } = {}) {
  const section = document.createElement('div');
  section.innerHTML = `<tf-file-input class="os-drop" accept=".json" label="${escapeAttr(I18n.t('flows.import_file'))}"></tf-file-input>`;
  const input = section.querySelector('tf-file-input');
  let file = null;
  input.addEventListener('change', (event) => {
    if (event.target !== input) return;
    [file = null] = event.detail.files;
    section.dispatchEvent(new CustomEvent('change', { bubbles: true }));
  });
  openFormWindow({ title: I18n.t('flows.import_title'), icon: 'upload', width: 460, cls: 'os-window', sections: [section], anchor, submitLabel: I18n.t('flows.import_btn'),
    canSubmit: () => !!file, collect: () => file,
    onSubmit: async (chosen) => {
      const text = await chosen.text();
      checkProcessDocument(text);
      let graph;
      try { graph = JSON.parse(text); } catch { throw new Error(I18n.t('flows.import_not_a_flow')); }
      if (!Array.isArray(graph?.nodes) || !Array.isArray(graph.edges)) throw new Error(I18n.t('flows.import_not_a_flow'));
      const { flowId } = await ApiBinary.action('flowCreateRequest', { name: chosen.name.replace(/\.json$/i, ''), description: null, graphJson: withoutTool(text) });
      openFlow(flowId);
    } });
}

export const downloadFlow = (name, graphJson) => saveFile(`${fileName(name)}.json`, 'application/json', JSON.stringify(JSON.parse(graphJson), null, 2));
export const downloadImage = (name, svg) => saveFile(`${fileName(name)}.svg`, 'image/svg+xml', svg);

const failed = (error) => toast(`${I18n.t('flows.error_prefix')}: ${error.message}`, 'error');

/** Answers whether the flow is gone. */
export async function deleteFlow({ id, name }) {
  const sure = await TfWindow.confirm({ cls: 'os-window', title: I18n.t('flows.delete_confirm_title'), message: I18n.t('flows.delete_confirm_msg', { name }), description: I18n.t('flows.delete_confirm_desc'),
    confirmLabel: I18n.t('flows.delete_confirm_btn'), cancelLabel: I18n.t('flows.delete_cancel_btn'), danger: true });
  if (!sure) return false;
  try {
    const { deleted } = await ApiBinary.action('flowDeleteRequest', { flowId: id });
    toast(I18n.t(deleted ? 'flows.deleted_ok' : 'flows.delete_not_found'), deleted ? 'success' : 'warning');
    return true;
  } catch (error) {
    if (String(error.message).includes('[flow:has_history]')) toast(I18n.t('flows.delete_has_history'), 'error');
    else failed(error);
    return false;
  }
}

/** Answers whether the flow is back as it came with the program. */
export async function restoreFactoryFlow({ id, name }) {
  const sure = await TfWindow.confirm({ cls: 'os-window', title: I18n.t('flows.factory_restore'), message: I18n.t('flows.factory_restore_confirm', { name }), description: I18n.t('flows.factory_restore_desc'),
    confirmLabel: I18n.t('flows.factory_restore_btn'), cancelLabel: I18n.t('flows.delete_cancel_btn') });
  if (!sure) return false;
  try {
    await ApiBinary.action('flowFactoryRestoreRequest', { flowId: id });
    toast(I18n.t('flows.factory_restored_ok', { name }), 'success');
    return true;
  } catch (error) { failed(error); return false; }
}

export const assignPolicy = (flow, policies, onChanged, anchor = null) => openAssignPolicyWindow({ flow, policies, onChanged, anchor });

/**
 * The runs of a flow and, when a policy governs it, how it keeps to it now. `flow` is a row of the flow list. The address
 * names the open window, so Back from the events of a run, a reload and another language come back to it.
 */
export async function openFlowRuns(flow, anchor = null) {
  let runs, me;
  try { [{ executions: runs = [] }, me] = await Promise.all([ApiBinary.one('flowExecutionsListRequest', { flowId: flow.id }), ApiBinary.one('authMeRequest')]); } catch (error) { failed(error); return; }
  const governed = !!flow.slaPolicyId && !flow.isSystem;
  const body = document.createElement('div');
  body.className = 'fb-runs';
  body.innerHTML = `${governed ? '<div data-sla></div>' : ''}<p class="os-hint">${escapeHtml(I18n.t(execMetaKey(runs.length), { count: runs.length, n: runs.length }))}</p>
    ${runs.length ? '<div class="fb-runs-list"></div>' : ''}`;
  if (runs.length) body.querySelector('.fb-runs-list').append(executionsTable(runs, { timeline: ['events.read', 'events.read_all'].some((right) => me.orgPermissions?.includes(right)) }));
  TfWindow.open({ title: I18n.t('flows.exec_title', { name: flow.name }), icon: 'history', body, buttons: 'close', width: 920, modal: true });
  const win = body.closest('tf-window');
  win.classList.add('os-window');
  const { history: _open, ...rest } = Router.currentParams() ?? {};
  Router.replaceParams({ ...rest, history: flow.id });
  // Only a person closing it takes it out of the address: a screen that is left keeps it for the way back.
  win.addEventListener('close-request', () => Router.replaceParams(rest));
  if (governed) {
    const state = startSlaState({ host: body.querySelector('[data-sla]'), flow, onOpenPolicies: () => { win.close(true); Router.navigate('flows', { tab: 'sla' }); } });
    win.addEventListener('closed', () => state.dispose(), { once: true });
  }
  if (anchor) win.addEventListener('closed', () => anchor.isConnected && (anchor.querySelector('button') ?? anchor).focus(), { once: true });
}

/** Archives a process or brings it back; answers the definition after the change, or null when it was not made. */
export async function archiveProcess({ definitionId, name, archived, draftRevision }) {
  const key = archived ? 'unarchive' : 'archive';
  const sure = await TfWindow.confirm({ cls: 'os-window', title: `${I18n.t(`bpmn.${key}`)}: ${name}`, message: I18n.t(`bpmn.${key}_hint`), confirmLabel: I18n.t(`bpmn.${key}`), cancelLabel: I18n.t('common.cancel') });
  if (!sure) return null;
  const { definition } = await ApiBinary.one('processDefinitionArchiveRequest', processCommand()({ definitionId, expectedRevision: draftRevision, archived: !archived }));
  return definition;
}
