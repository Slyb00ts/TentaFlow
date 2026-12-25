// ===== File: modules/flows-builder/described-fields.js - the fields of a data description (JSON Schema) as a table =====
//
// What a service takes and what it gives back, for whoever does not write JSON
// Schema. The description stays the truth: a change of one field leaves the
// others, their order and everything this table has no column for as they were.

import { I18n } from '/js/i18n.js';
import { buildField } from '/js/lib/actions/fields.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import '/js/components/tf-button.js';
import '/js/components/tf-table.js';
import '/js/components/tf-toggle.js';

const T = (key, params) => I18n.t(`flow_described_fields.${key}`, params);

/** The kinds a field can be given here, and what each is in the description. */
const KINDS = {
  text: { type: 'string' },
  integer: { type: 'integer' },
  number: { type: 'number' },
  yes_no: { type: 'boolean' },
  date: { type: 'string', format: 'date' },
  moment: { type: 'string', format: 'date-time' },
};
/** What is made of other fields is shown and stays as it was described. */
const MADE = { array: 'list', object: 'group' };

const typeOf = (schema) => (Array.isArray(schema?.type) ? schema.type.find((type) => type !== 'null') : schema?.type);
const kindOf = (schema) => {
  const type = typeOf(schema), format = type === 'string' && ['date', 'date-time'].includes(schema.format) ? schema.format : undefined;
  return Object.keys(KINDS).find((kind) => KINDS[kind].type === type && KINDS[kind].format === format) ?? MADE[type] ?? 'other';
};

/** The fields of a description, or `null` when it describes something else than fields. */
export function fieldsOf(schema) {
  if (!schema) return [];
  if (typeOf(schema) !== 'object' || ['$ref', 'oneOf', 'anyOf', 'allOf'].some((key) => key in schema)) return null;
  return Object.entries(schema.properties ?? {}).map(([name, of]) => ({ name, kind: kindOf(of), required: schema.required?.includes(name) ?? false }));
}

/** The description with `field` in the place of the one called `name`: at the end without a name, gone without a field. */
export function withField(schema, name, field) {
  const { required = [], properties = {}, ...rest } = schema ?? { type: 'object' };
  const described = (was) => {
    if (was && kindOf(was) === field.kind) return was;
    const { type: _, format: __, ...kept } = was ?? {};
    return { ...KINDS[field.kind], ...(kept.description ? { description: kept.description } : {}) };
  };
  const next = Object.entries(properties).flatMap(([key, of]) => (key !== name ? [[key, of]] : field ? [[field.name, described(of)]] : []));
  if (field && !name) next.push([field.name, described()]);
  const wanted = new Set(required.filter((key) => key !== name));
  if (field?.required) wanted.add(field.name);
  const names = next.map(([key]) => key).filter((key) => wanted.has(key));
  return { ...rest, ...(names.length ? { required: names } : {}), properties: Object.fromEntries(next) };
}

/** Asks for one field; `save` gets it, or `null` when it is to go. */
function openWindow(field, taken, save, anchor) {
  const name = buildField({ key: 'name', kind: 'text', label: T('name'), hint: T('name_hint'), required: true, value: field?.name ?? '', maxLength: 120 });
  // A field made of others keeps its description, so its kind has nothing to choose from.
  const kinds = !field || field.kind in KINDS ? Object.keys(KINDS) : [field.kind];
  const kind = buildField({ key: 'kind', kind: 'select', label: T('kind'), required: true, value: field?.kind ?? 'text', options: kinds.map((value) => ({ value, label: T(`kind_${value}`) })) });
  const required = document.createElement('tf-toggle');
  required.setAttribute('label', T('required'));
  required.toggleAttribute('checked', field?.required ?? true);
  const must = document.createElement('div');
  must.className = 'tf-act__field tf-act__field--wide';
  must.append(required);
  const win = openFormWindow({
    title: T(field ? 'edit' : 'add'), icon: 'list', width: 420, cls: 'os-window', sections: [name.el, kind.el, must], fields: [name, kind], anchor,
    submitLabel: I18n.t(field ? 'common.save' : 'common.add'),
    extras: field ? [{ id: 'remove', label: T('remove'), icon: 'trash', run: () => { win.close(true); save(null); } }] : [],
    validate() {
      const said = name.read();
      // The rule of XML names, which a SOAP service needs, is good for JSON as well.
      const wrong = !/^[\p{L}_][\p{L}\p{N}_.-]*$/u.test(said) ? 'err_name' : taken.includes(said) ? 'err_taken' : '';
      if (wrong) name.markError(T(wrong));
      return !wrong;
    },
    collect: () => ({ name: name.read(), kind: kind.read(), required: required.hasAttribute('checked') }),
    onSubmit: async (values) => save(values),
  });
  name.focus();
}

/** The table with its heading. `show(schema)` draws it, `changed(schema)` runs after a person changed a field. */
export function buildDescribedFields({ title, hint, changed }) {
  const el = document.createElement('div');
  el.className = 'tf-act__field tf-act__field--wide fb-described-fields';
  el.innerHTML = '<div class="tf-act__label"></div><div class="fb-field-hint"></div><tf-table variant="flush" narrow><tf-column key="name" renderer="node" fill></tf-column><tf-column key="kind" width="28%"></tf-column><tf-column key="required" width="22%"></tf-column></tf-table><div class="fb-field-hint" data-none></div><tf-button variant="ghost" size="sm" icon="plus" data-add></tf-button>';
  const [heading, note, table, none, add] = el.children;
  heading.textContent = title;
  note.textContent = hint;
  table.querySelectorAll('tf-column').forEach((column) => column.setAttribute('label', T(`column_${column.getAttribute('key')}`)));
  add.setAttribute('label', T('add'));
  let schema = null;
  const ask = (field, anchor) => {
    const taken = fieldsOf(schema).map((one) => one.name).filter((name) => name !== field?.name);
    openWindow(field, taken, (next) => { show(withField(schema, field?.name, next)); changed(schema); }, anchor);
  };
  const show = (next) => {
    schema = next;
    const fields = fieldsOf(schema);
    table.hidden = !fields?.length;
    none.hidden = !!fields?.length;
    none.textContent = T(fields ? 'none' : 'not_fields');
    add.hidden = !fields;
    table.rows = (fields ?? []).map((field) => {
      const name = document.createElement('tf-button');
      for (const [key, value] of Object.entries({ variant: 'link', size: 'sm', label: field.name, 'aria-label': T('edit_named', { name: field.name }) })) name.setAttribute(key, value);
      return { name, kind: T(`kind_${field.kind}`), required: I18n.t(field.required ? 'common.yes' : 'common.no').toLowerCase(), field };
    });
  };
  table.addEventListener('row-click', ({ detail }) => ask(detail.row.field, add));
  add.addEventListener('click', () => ask(null, add));
  show(null);
  return { el, show, read: () => schema ?? { type: 'object', properties: {} } };
}
