// ===== File: modules/flows-builder/form-app.js - the "application with a form" part of the flow settings window =====
//
// The author lists the fields people fill in (`FlowDefinition.app`, dispatch/flow_apps.rs). Whoever has
// the right to the flow finds it among their applications (modules/flow-app.js). A block reads a field as
// `payload.<id>`: the id is made from the name and stays when a saved field gets another name.

import { I18n } from '/js/i18n.js';
import { buildField } from '/js/lib/actions/fields.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-button.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-tag-input.js';

const T = (key, params) => I18n.t(`flow_form_app.${key}`, params);

const KINDS = ['Text', 'LongText', 'Number', 'Choice', 'YesNo', 'Date', 'File'];
// The limits of the server.
const FIELDS_MAX = 40;
const NAME_MAX = 120;
// Words of the expressions the blocks use; a field called like one could not be read there.
const RESERVED = new Set(['as', 'break', 'const', 'continue', 'else', 'false', 'for', 'function', 'if', 'import', 'in', 'let', 'loop', 'null', 'package', 'namespace', 'return', 'true', 'var', 'void', 'while']);

/** The application a stored flow JSON carries, or `null`. */
export function formAppOf(flowJson) {
  try {
    const { app } = JSON.parse(flowJson || '{}');
    return Array.isArray(app?.fields) ? app : null;
  } catch {
    return null;
  }
}

/** The stored flow JSON with `app` in place of the one it carries. */
export function withFormApp(flowJson, app) {
  const graph = JSON.parse(flowJson || '{"nodes":[],"edges":[]}');
  if (app) graph.app = app;
  else delete graph.app;
  return JSON.stringify(graph);
}

export const sameFormApp = (a, b) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

/** What a block reads a field called `name` by; `taken` are the ids of the other fields. */
export function fieldId(name, taken = []) {
  const plain = name.toLowerCase().replaceAll('ł', 'l').replaceAll('ß', 'ss').normalize('NFD').replace(/[^\x20-\x7e]/g, '')
    .replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 50) || 'field';
  const base = /^\d/.test(plain) ? `_${plain}` : RESERVED.has(plain) ? `${plain}_` : plain;
  let id = base;
  for (let next = 2; taken.includes(id); next += 1) id = `${base}_${next}`;
  return id;
}

const wide = (...children) => {
  const el = document.createElement('div');
  el.className = 'tf-act__field tf-act__field--wide';
  el.append(...children);
  return el;
};

const iconButton = (icon, label, run) => {
  const button = document.createElement('tf-button');
  for (const [name, value] of Object.entries({ variant: 'ghost', size: 'sm', icon, 'aria-label': label, title: label })) button.setAttribute(name, value);
  button.addEventListener('click', run);
  return button;
};

/** One field of the form, as its author describes it. */
function buildRow(field, { changed, up, removed }) {
  const name = buildField({ key: 'name', kind: 'text', label: T('field_name'), value: field?.name ?? '', maxLength: NAME_MAX });
  const kind = buildField({
    key: 'kind', kind: 'select', label: T('field_kind'), required: true, value: field?.kind ?? 'Text',
    options: KINDS.map((value) => ({ value, label: T(`kind_${value}`) })),
  });
  const required = document.createElement('tf-checkbox');
  required.setAttribute('label', T('field_required'));
  required.checked = field?.required ?? false;
  const options = document.createElement('tf-tag-input');
  options.setAttribute('placeholder', T('options_placeholder'));
  options.setAttribute('dedupe', '');
  options.separators = [];
  options.tags = field?.options ?? [];
  const error = document.createElement('div');
  error.className = 'tf-act__field-error';
  const caption = document.createElement('div');
  caption.className = 'fb-field-hint';
  caption.textContent = T('options');
  const choices = wide(caption, options, error);

  const row = {
    saved: field?.id ?? null,
    name: () => name.read(),
    read: (id) => ({
      id,
      name: name.read(),
      kind: kind.read(),
      ...(required.checked ? { required: true } : {}),
      ...(kind.read() === 'Choice' ? { options: options.tags } : {}),
    }),
    validate() {
      if (!name.read()) { name.markError(T('err_name')); return name; }
      if (kind.read() === 'Choice' && !options.tags.length) {
        error.textContent = T('err_options');
        return { focus: () => options.querySelector('input')?.focus() };
      }
      return null;
    },
    focus: () => name.focus(),
    showId(id) {
      const input = name.el.querySelector('tf-input');
      if (name.read()) input.setAttribute('hint', T('field_id', { id }));
      else input.removeAttribute('hint');
    },
  };
  const refresh = () => { choices.hidden = kind.read() !== 'Choice'; };
  name.el.addEventListener('input', changed);
  kind.el.addEventListener('change', refresh);
  options.addEventListener('change', () => { error.textContent = ''; });
  refresh();

  row.up = iconButton('arrow-up', T('field_up'), () => up(row));
  const tools = document.createElement('div');
  tools.className = 'fb-form-field__tools';
  tools.append(required, row.up, iconButton('trash', T('field_remove'), () => removed(row)));
  row.el = document.createElement('div');
  row.el.className = 'fb-form-field';
  row.el.append(name.el, kind.el, tools, choices);
  return row;
}

/**
 * The part of the settings window. `read()` is the application or `null`; `validate()` marks the first
 * faulty field and brings it into sight.
 */
export function buildFormAppSection(current, flowName) {
  const toggle = document.createElement('tf-toggle');
  toggle.setAttribute('label', T('enabled'));
  if (current) toggle.setAttribute('checked', '');
  const note = document.createElement('div');
  note.className = 'fb-field-hint';
  note.textContent = T('about', { name: flowName });

  const list = document.createElement('div');
  list.className = 'fb-form-fields';
  const error = document.createElement('div');
  error.className = 'tf-act__field-error';
  const add = document.createElement('tf-button');
  for (const [name, value] of Object.entries({ variant: 'secondary', size: 'sm', icon: 'plus', label: T('field_add') })) add.setAttribute(name, value);
  const inside = wide(list, error, add);

  let rows = [];
  /** The id of every row. A saved field keeps its own, so a new one with the same name gets another. */
  const ids = () => {
    const taken = (current?.fields ?? []).map((field) => field.id);
    return rows.map((row) => {
      if (row.saved) return row.saved;
      const id = fieldId(row.name(), taken);
      taken.push(id);
      return id;
    });
  };
  const refresh = () => {
    const now = ids();
    rows.forEach((row, index) => {
      row.showId(now[index]);
      row.up.toggleAttribute('disabled', index === 0);
    });
    add.toggleAttribute('disabled', rows.length >= FIELDS_MAX);
  };
  const handlers = {
    changed: refresh,
    up(row) {
      const at = rows.indexOf(row);
      if (at < 1) return;
      rows.splice(at - 1, 0, ...rows.splice(at, 1));
      list.insertBefore(row.el, rows[at].el);
      row.up.querySelector('button')?.focus();
      refresh();
    },
    removed(row) {
      rows = rows.filter((other) => other !== row);
      row.el.remove();
      refresh();
      (rows.at(-1) ?? { focus: () => add.querySelector('button')?.focus() }).focus();
    },
  };
  const append = (field) => {
    const row = buildRow(field, handlers);
    rows.push(row);
    list.append(row.el);
    error.textContent = '';
    refresh();
    return row;
  };
  (current?.fields ?? [null]).forEach(append);
  add.addEventListener('click', () => append(null).focus());

  const enabled = () => toggle.hasAttribute('checked');
  const show = () => { inside.hidden = !enabled(); };
  toggle.addEventListener('change', show);
  show();

  const el = document.createElement('div');
  el.className = 'tf-act__content';
  el.dataset.section = 'form-app';
  el.append(wide(toggle, note), inside);
  return {
    el,
    read() {
      if (!enabled()) return null;
      const now = ids();
      return { fields: rows.map((row, index) => row.read(now[index])) };
    },
    validate() {
      if (!enabled()) return true;
      if (!rows.length) {
        error.textContent = T('err_none');
        add.querySelector('button')?.focus();
        return false;
      }
      const faulty = rows.map((row) => row.validate()).find(Boolean);
      faulty?.focus();
      return !faulty;
    },
  };
}
