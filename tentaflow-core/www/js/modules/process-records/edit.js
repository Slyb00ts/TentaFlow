// ===== File: process-records/edit.js - the windows a record is created and its sections are changed in =====


import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { processCommand } from '/js/modules/flows-builder/bpmn.js';
import { formHtml, row } from '/js/modules/flows-builder/panel.js';
import { bindFields, fieldInput, hasValue, taskErrorText } from '/js/modules/flows-builder/task-form.js';
import { fieldSupport, t } from '/js/modules/process-records/support.js';

/** The rows of `fields` with what stands in them; `values()` answers what differs from the start. */
function editor({ fields, before, people, support }) {
  const section = document.createElement('div');
  const values = structuredClone(before);
  const draw = (focus) => {
    section.innerHTML = formHtml(fields.map((field) => row(field.name, fieldInput(`f:${field.id}`, field, values[field.id], people, support))));
    if (focus) section.querySelector(`[data-k="${CSS.escape(focus)}"]`)?.focus?.({ preventScroll: true });
  };
  bindFields(section, { fields: new Map(fields.map((field) => [field.id, field])), values, support, redraw: draw });
  draw();
  const plain = (value) => (hasValue(value) ? value : null);
  return { section, values, changes: () => Object.fromEntries(fields.map(({ id }) => [id, plain(values[id])]).filter(([id, value]) => JSON.stringify(value) !== JSON.stringify(plain(before[id])))) };
}

/** Changes the fields of one section the reader may change now. */
export function openEdit({ view, section, people, support, anchor, onDone }) {
  const entries = section.fields.filter((entry) => entry.editable);
  const before = Object.fromEntries(entries.map(({ field, value }) => [field.id, value]));
  const form = editor({ fields: entries.map(({ field }) => field), before, people, support });
  openFormWindow({ title: section.name, icon: 'edit', subject: view.title, width: 760, sheet: true, cls: 'os-window pr-window', cancelVariant: 'secondary', sections: [form.section], anchor, submitLabel: I18n.t('common.save'), submitIcon: null,
    collect: form.changes, errorMessage: (error) => taskErrorText(error, view.form.fields),
    onSubmit: async (values) => {
      if (!Object.keys(values).length) return null;
      const { record } = await ApiBinary.one('processRecordEditRequest', { locale: I18n.getLanguage(), record: view.record, values });
      onDone(record);
      return { message: t('saved') };
    } });
}

/** A new record of the form; the window asks for what the application says a record begins with. */
export function openCreate({ form, people, anchor, onDone }) {
  const fields = form.create.map((id) => form.fields.find((field) => field.id === id));
  const edit = editor({ fields, before: {}, people, support: fieldSupport(form) });
  const command = processCommand();
  openFormWindow({ title: form.createLabel, icon: form.icon || 'plus', width: 760, sheet: true, cls: 'os-window pr-window', cancelVariant: 'secondary', sections: [edit.section], anchor, submitLabel: t('create'), submitIcon: null,
    collect: edit.changes, errorMessage: (error) => taskErrorText(error, form.fields),
    onSubmit: async (values) => {
      const { record } = await ApiBinary.one('processRecordCreateRequest', command({ locale: I18n.getLanguage(), addonId: form.addonId, formId: form.formId, values }));
      onDone(record);
      return { message: t('created', { name: record?.title ?? form.name }) };
    } });
}
