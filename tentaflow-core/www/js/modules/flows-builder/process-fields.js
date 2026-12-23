// ===== File: flows-builder/process-fields.js - the fields a process keeps about every case: their list and the window of one =====

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { button, icon } from '/js/lib/workspace.js';
import { formHtml, hint, row, select, textInput } from '/js/modules/flows-builder/panel.js';
import { formGoesBy, ownFields } from '/js/modules/flows-builder/app-form.js';

export const FIELD_KINDS = ['Text', 'LongText', 'Number', 'Amount', 'Date', 'Choice', 'YesNo', 'People', 'Unit'];
const KIND_ICON = { Text: 'type', LongText: 'file-text', Number: 'hash', Amount: 'wallet', Date: 'calendar', Choice: 'list', YesNo: 'check-square', People: 'users', Unit: 'building', Files: 'file-text' };
const RESERVED = ['outcome', 'note'];

export const fieldKindName = (kind) => I18n.t(`bpmn.field_kind_${kind}`);
export const fieldIcon = (kind) => KIND_ICON[kind] ?? 'type';

/** An id a formula can read (`vars.<id>`), made of the name; every id in use stays free of a twin. */
export function fieldIdFor(name, taken) {
  const plain = name.toLowerCase().normalize('NFD').replace(/\p{M}/gu, '').replaceAll('ł', 'l').replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 56);
  const base = /^[a-z]/.test(plain) && !RESERVED.includes(plain) ? plain : `pole_${plain}`.replace(/_+$/, '');
  let id = base;
  for (let i = 2; taken.has(id); i += 1) id = `${base}_${i}`;
  return id;
}

/** Where the tasks of a process keep their decisions; such a name is as taken as that of a field. */
export function outcomeVariables(model) {
  const found = [];
  const visit = (body) => {
    for (const { kind } of body?.nodes ?? []) {
      if (kind?.UserTask?.work) found.push(kind.UserTask.work.outcomeVariable);
      if (kind?.SubProcess) visit(kind.SubProcess.body);
    }
  };
  [model, ...(model?.additionalProcesses ?? [])].forEach(visit);
  return found;
}

/** The names of the steps that ask for the field, show it, go by it or read it in a formula, in every body of the process. */
export function fieldUsers(model, id) {
  const names = [];
  const formula = new RegExp(`\\bvars\\.${id}\\b`);
  const goesBy = (rule) => rule?.PeopleField?.fieldId === id || Object.values(rule ?? {}).some((value) => value?.unit?.Field?.fieldId === id);
  const partOfForm = formGoesBy(model, id);
  const asks = (work) => !!work && (partOfForm.work(work) || work.sees?.includes(id) || work.form?.some((entry) => entry.fieldId === id || entry.when?.fieldId === id)
    || work.who.amount?.fieldId === id || work.due?.basis?.BeforeField?.fieldId === id
    || [work.who.rule, ...(work.who.amount?.steps ?? []).map((step) => step.rule)].some(goesBy));
  const visit = (body) => {
    const nameOf = new Map((body?.nodes ?? []).map((node) => [node.id, node.name || I18n.t('bpmn.unnamed_step')]));
    for (const node of body?.nodes ?? []) {
      if (node.kind?.SubProcess) { visit(node.kind.SubProcess.body); continue; }
      if (asks(node.kind?.UserTask?.work) || formula.test(JSON.stringify(node.kind))) names.push(nameOf.get(node.id));
    }
    for (const flow of body?.sequenceFlows ?? []) if (formula.test(flow.condition ?? '')) names.push(nameOf.get(flow.sourceId));
  };
  [model, ...(model?.additionalProcesses ?? [])].forEach(visit);
  if (partOfForm.bystanders) names.push(I18n.t('app_form.tab'));
  return [...new Set(names)];
}

/** Asks for a field; `save` gets it whole. A field in use keeps its id, so nothing that reads it breaks. */
export function openFieldWindow(model, field, save, anchor = null) {
  const fields = model.fields ?? [];
  const draft = { name: '', kind: 'Text', options: [], ...structuredClone(field ?? {}) };
  const section = document.createElement('div');
  const draw = () => {
    section.innerHTML = formHtml([
      row(I18n.t('bpmn.field_name'), textInput('name', draft.name, I18n.t('bpmn.field_name'), { placeholder: I18n.t('bpmn.field_name_example') })),
      row(I18n.t('bpmn.field_kind'), select('kind', FIELD_KINDS.map((kind) => [kind, fieldKindName(kind)]), draft.kind, I18n.t('bpmn.field_kind'))),
      draft.kind === 'Choice' && row(I18n.t('bpmn.field_options'), textInput('options', draft.options.join(', '), I18n.t('bpmn.field_options'), { placeholder: I18n.t('bpmn.field_options_example') }), I18n.t('bpmn.field_options_hint')),
      ['Number', 'Amount'].includes(draft.kind) && row(I18n.t('bpmn.field_unit'), textInput('unit', draft.unit, I18n.t('bpmn.field_unit'), { placeholder: draft.kind === 'Amount' ? 'PLN' : I18n.t('bpmn.field_unit_example') })),
      row(I18n.t('bpmn.field_group'), textInput('group', draft.group, I18n.t('bpmn.field_group'), { placeholder: I18n.t('bpmn.field_group_example') })),
    ]);
  };
  const read = () => section.querySelectorAll('[data-k]').forEach((control) => {
    const { k } = control.dataset;
    draft[k] = k === 'options' ? [...new Set(control.value.split(',').map((text) => text.trim()).filter(Boolean))] : control.value.trim();
  });
  draw();
  section.addEventListener('change', (event) => { if (event.target.dataset?.k === 'kind') { read(); draw(); } });
  openFormWindow({
    title: I18n.t(field ? 'bpmn.field_edit' : 'bpmn.field_new'), icon: 'list', width: 460, cls: 'os-window', sections: [section], anchor,
    submitLabel: I18n.t(field ? 'common.save' : 'common.add'), collect: () => { read(); return draft; },
    onSubmit: async () => {
      if (!draft.name) throw new Error(I18n.t('bpmn.field_name_missing'));
      if (fields.some((other) => other.id !== field?.id && other.name.toLowerCase() === draft.name.toLowerCase())) throw new Error(I18n.t('bpmn.field_name_taken'));
      if (draft.kind === 'Choice' && draft.options.length < 2) throw new Error(I18n.t('bpmn.field_options_missing'));
      const saved = { id: field?.id ?? fieldIdFor(draft.name, new Set([...fields.map((other) => other.id), ...outcomeVariables(model)])), name: draft.name, kind: draft.kind, options: draft.kind === 'Choice' ? draft.options : [] };
      if (draft.unit && ['Number', 'Amount'].includes(draft.kind)) saved.unit = draft.unit;
      if (draft.group) saved.group = draft.group;
      save(saved);
    },
  });
  section.querySelector('tf-input').focus();
}

export async function removeField(model, field) {
  const users = fieldUsers(model, field.id);
  if (users.length) {
    await TfWindow.choose({ title: I18n.t('bpmn.field_in_use_title', { name: field.name }), message: I18n.t('bpmn.field_in_use', { names: users.join(', ') }),
      choices: [{ action: 'close', label: I18n.t('common.close'), variant: 'primary' }] });
    return false;
  }
  return TfWindow.confirm({ cls: 'os-window', title: I18n.t('bpmn.field_delete_title', { name: field.name }), message: I18n.t('bpmn.field_delete_hint'), confirmLabel: I18n.t('flows_config.delete'), cancelLabel: I18n.t('common.cancel'), danger: true });
}

/** The tab of the panel: what every case of the process carries. */
export const fieldsHtml = (model, readOnly) => `${hint(I18n.t(model.application ? 'app_form.fields_lead' : 'bpmn.fields_lead'))}
  <div class="fb-own-list">${ownFields(model).map((field) => `<div class="fb-own"><i class="fb-own-ico">${icon(fieldIcon(field.kind))}</i><span class="fb-own-text"><b>${escapeHtml(field.name)}</b><small>${escapeHtml([fieldKindName(field.kind), field.kind === 'Choice' ? field.options.join(', ') : field.unit].filter(Boolean).join(': '))}</small></span>
    ${readOnly ? '' : `${button('field-edit', I18n.t('bpmn.field_edit_named', { name: field.name }), { id: field.id, icon: 'edit', variant: 'ghost', only: 'icon' })}${button('field-delete', I18n.t('bpmn.field_delete_named', { name: field.name }), { id: field.id, icon: 'trash', variant: 'ghost', only: 'icon' })}`}</div>`).join('') || hint(I18n.t('bpmn.fields_none'))}</div>
  ${readOnly ? '' : `<div class="os-actions">${button('field-add', I18n.t('bpmn.field_new'), { icon: 'plus' })}</div>`}`;
