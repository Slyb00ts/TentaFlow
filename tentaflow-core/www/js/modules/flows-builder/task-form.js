// ===== File: flows-builder/task-form.js - a task as its person gets it: what it shows, what it asks for, the buttons that end it =====
//
// One view for the preview of the editor, the trial of a process and the task itself. What it sends back is the result
// of the task: `{ <field id>: value, outcome, note }` (docs/BPMN_HUMAN_TASKS_PLAN.md).

import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { button, icon } from '/js/lib/workspace.js';
import { formHtml, onControls, properties, row, select, textArea, textInput } from '/js/modules/flows-builder/panel.js';
import { formOf, optionNamer } from '/js/modules/flows-builder/app-form.js';
import { initials, toneOf } from '/js/modules/org-structure/structure.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-avatar.js';
import '/js/components/tf-combobox.js';
import '/js/components/tf-date-field.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-file-input.js';
import { serverText } from '/js/protocol/server-words.js';

const t = (key, params) => I18n.t(`human_task.${key}`, params);
const NUMBERS = ['Number', 'Amount'];

/** Units, roles and people of the organization, as the task settings name them; read once for a screen. */
let options = null;
export function peopleOptions() {
  options ??= ApiBinary.one('processPeopleOptionsRequest', {}).catch((error) => { options = null; throw error; });
  return options;
}

export const hasValue = (value) => !(value === null || value === undefined || (typeof value === 'string' && !value.trim()) || (Array.isArray(value) && !value.length));
const unitOf = (field) => field.unit || (field.kind === 'Amount' ? 'PLN' : '');

/** `support` is what an application form adds: names of its options, of people and of units, its files, its suggestions. */
export function valueText(field, value, people, support = null) {
  if (!hasValue(value)) return '';
  const language = I18n.getLanguage();
  if (NUMBERS.includes(field.kind)) return [Number(value).toLocaleString(language), unitOf(field)].filter(Boolean).join(' ');
  if (field.kind === 'Date') return new Date(`${value}T12:00:00`).toLocaleDateString(language, { day: '2-digit', month: '2-digit', year: 'numeric' });
  if (field.kind === 'YesNo') return I18n.t(value ? 'common.yes' : 'common.no');
  if (field.kind === 'Choice') return support?.optionName(value) ?? String(value);
  if (field.kind === 'Files') return [value].flat().map((file) => file.name).join(', ');
  if (field.kind === 'Unit') return support?.names[value] ?? people?.units.find((unit) => unit.unitId === value)?.name ?? String(value);
  if (field.kind === 'People') return [value].flat().map((id) => support?.names[id] ?? people?.users.find((user) => user.userId === id)?.displayName ?? id).join(', ');
  return String(value);
}

// The tones of the circles in the organization structure, in their order.
const PERSON_COLORS = ['#818cf8', '#60a5fa', '#34d399', '#fbbf24', '#a78bfa', '#f472b6', '#38bdf8', '#fb7185'];
export const personColor = (name) => PERSON_COLORS[toneOf(name) - 1];
export const avatarHtml = (name) => `<tf-avatar initials="${escapeAttr(initials(name))}" size="sm" color="${personColor(name)}"></tf-avatar>`;
export const personHtml = (name, small = '') => `<span class="fb-person">${avatarHtml(name)}<span class="fb-own-text"><b>${escapeHtml(name)}</b>${small ? `<small>${escapeHtml(small)}</small>` : ''}</span></span>`;

const dropChip = (what, key, id, name) => button(what, t('person_remove', { name }), { id, icon: 'close', variant: 'ghost', only: 'icon' }).replace(`data-act="${what}"`, `data-${what}="${escapeAttr(key)}"`);

/** The control one field is filled in with; `key` is where its change goes. */
export function fieldInput(key, field, value, people, support = null) {
  const label = field.name;
  if (field.kind === 'Files') {
    if (!support?.upload) return `<div class="os-hint">${escapeHtml(t('files_in_app'))}</div>`;
    return `<div class="fb-files">${[value ?? []].flat().map((file) => `<span class="fb-pick-chip">${icon('file-text')}<span>${escapeHtml(file.name)}</span>${dropChip('unfile', key, file.id, file.name)}</span>`).join('')}
      <tf-file-input data-file="${escapeAttr(key)}" multiple icon="upload" label="${escapeAttr(t('files_add'))}"></tf-file-input></div>`;
  }
  if (support?.lookups.has(field.id)) return `<tf-combobox data-k="${escapeAttr(key)}" data-lookup="${escapeAttr(field.id)}" free-input min-chars="2" value="${escapeAttr(value ?? '')}" aria-label="${escapeAttr(label)}"></tf-combobox>`;
  if (field.kind === 'LongText') return textArea(key, value, label, { rows: 2 });
  if (field.kind === 'Choice') return select(key, [['', t('choose')], ...field.options.map((option) => [option, support?.optionName(option) ?? option])], value, label);
  if (field.kind === 'YesNo') return select(key, [['', t('choose')], ['true', I18n.t('common.yes')], ['false', I18n.t('common.no')]], hasValue(value) ? String(value) : '', label);
  if (field.kind === 'Unit') return select(key, [['', t('choose_unit')], ...unitChoices(people)], value, label);
  if (field.kind === 'Date') return `<tf-date-field data-k="${escapeAttr(key)}" value="${escapeAttr(value ?? '')}" aria-label="${escapeAttr(label)}"></tf-date-field>`;
  if (field.kind === 'People') {
    const chosen = [value ?? []].flat();
    const free = (people?.users ?? []).filter((user) => !chosen.includes(user.userId));
    return `<div class="fb-picks">${chosen.map((id) => `<span class="fb-pick-chip">${escapeHtml(valueText(field, [id], people, support))}${dropChip('unpick', key, id, valueText(field, [id], people, support))}</span>`).join('')}
      ${select(key, [['', t('person_add')], ...free.map((user) => [user.userId, user.displayName])], '', label)}</div>`;
  }
  return textInput(key, value, label, { type: NUMBERS.includes(field.kind) ? 'number' : 'text', suffix: unitOf(field) });
}

/** Units as options, each under the unit it belongs to. */
export function unitChoices(people) {
  const units = people?.units ?? [];
  const known = new Set(units.map((unit) => unit.unitId));
  const list = [];
  const visit = (parent, depth) => {
    for (const unit of units) {
      if ((known.has(unit.parentUnitId) ? unit.parentUnitId : null) !== parent) continue;
      list.push([unit.unitId, `${'\u2003'.repeat(depth)}${unit.name}`]);
      visit(unit.unitId, depth + 1);
    }
  };
  visit(null, 0);
  return list;
}

/** What a control of `fieldInput` says, in the shape the field keeps; a choice of a person joins the others. */
export function readField(field, said, before) {
  if (field.kind === 'Files') return before ?? null;
  if (field.kind === 'People') return said ? [...new Set([...[before ?? []].flat(), said])] : before ?? [];
  if (said === '' || said === null || said === undefined) return null;
  if (NUMBERS.includes(field.kind)) return Number.isFinite(Number(said)) ? Number(said) : null;
  if (field.kind === 'YesNo') return said === 'true';
  return typeof said === 'string' ? said.trim() || null : said;
}

const asText = (value) => (Array.isArray(value) ? value.join(',') : String(value));
/** Whether a field is asked for, judged on what stands in the form now; an empty field meets no condition. */
const isAsked = ({ mode, when }, values) => mode !== 'RequiredWhen' || (hasValue(values[when?.fieldId]) && (asText(values[when.fieldId]) === when.equals) !== !!when.negate);

/** Whether a part of the application form is shown now; of a step nobody can say yet, so it is taken as passed. */
const isShown = (when, values) => !when || !!when.Step || (hasValue(values[when.Field.fieldId]) && (asText(values[when.Field.fieldId]) === when.Field.equals) !== !!when.Field.negate);

/** The task of a model as its person would see it, with the data of a case; `form` is that of its application. */
export function taskOf(model, work, values = {}, form = null) {
  const spec = (id) => (model.fields ?? []).find((field) => field.id === id);
  const asked = new Set(work.form.map((entry) => entry.fieldId));
  const sections = (work.sections ?? []).filter((entry) => isShown(entry.when, values));
  const parts = sections.flatMap(({ section }) => (model.fields ?? []).filter((field) => field.section === section && !asked.has(field.id))
    .map((field) => ({ field: { ...field, group: form?.sections.find((entry) => entry.id === section)?.name ?? section }, value: values[field.id] })));
  return { instructions: work.instructions, outcomes: work.outcomes, values,
    sees: [...parts, ...work.sees.map((id) => ({ field: spec(id), value: values[id] })).filter((entry) => entry.field)],
    form: work.form.map((entry) => ({ ...entry, field: spec(entry.fieldId), value: values[entry.fieldId] })).filter((entry) => entry.field) };
}

/** An example for a field that is still empty. */
export function exampleValue(field, people) {
  const date = new Date(Date.now() + 14 * 86400000).toISOString().slice(0, 10);
  return { Text: t('example_text'), LongText: t('example_long'), Number: 10, Amount: 50000, Date: date, Choice: field.options?.[0] ?? null, YesNo: true,
    People: people?.users[0] ? [people.users[0].userId] : null, Unit: people?.units[0]?.unitId ?? null }[field.kind];
}

const LOOKUP_AFTER_MS = 250;
/**
 * Keeps `values` in step with the controls `fieldInput` drew under `root`, one listener for every redraw. Their keys are
 * `f:<field id>`; any other key goes to `other`. `redraw(key)` is asked for when a control itself has to look different.
 */
export function bindFields(root, { fields, values, support = null, redraw, changed = () => {}, other = () => {} }) {
  const idOf = (key) => key.slice(2);
  onControls(root, (key, said) => {
    const field = fields.get(idOf(key));
    if (!field || !key.startsWith('f:')) { other(key, said); return; }
    values[field.id] = readField(field, said, values[field.id]);
    if (field.kind === 'People') redraw(key);
    changed(field.id, key);
  });
  root.addEventListener('click', (event) => {
    const person = event.target.closest('[data-unpick]');
    const file = event.target.closest('[data-unfile]');
    if (!person && !file) return;
    const id = idOf(person?.dataset.unpick ?? file.dataset.unfile);
    values[id] = person ? values[id].filter((entry) => entry !== person.dataset.id) : values[id].filter((entry) => entry.id !== file.dataset.id);
    redraw();
    changed(id);
  });
  root.addEventListener('change', async (event) => {
    const input = event.target.closest?.('tf-file-input[data-file]');
    if (!input || !event.detail?.files?.length) return;
    const id = idOf(input.dataset.file);
    input.setAttribute('disabled', '');
    input.setAttribute('label', t('files_sending'));
    for (const file of event.detail.files) {
      try { values[id] = [...values[id] ?? [], await support.upload(file)]; } catch (error) { toast(taskErrorText(error), 'error'); }
    }
    redraw();
    changed(id);
  });
  let asking = 0;
  root.addEventListener('input', (event) => {
    const input = event.target.closest?.('[data-lookup]');
    if (!input || typeof event.detail?.query !== 'string') return;
    const query = event.detail.query.trim();
    const mine = (asking += 1);
    setTimeout(async () => {
      if (mine !== asking || query.length < 2) return;
      // A suggestion is only a help: without an answer the field is typed by hand.
      const items = await support.lookup(input.dataset.lookup, query).catch(() => []);
      if (mine === asking && input.isConnected) input.options = items.map(({ value, hint }) => ({ value, label: value, description: hint }));
    }, LOOKUP_AFTER_MS);
  });
}

export class TaskForm {
  /** `send(outputs, outcome)` ends the task; without it the buttons only show what they would check. */
  constructor(root, { task, people, support = null, send = null, extras = '', kept = null }) {
    Object.assign(this, { root, task, people, support, send, extras, note: kept?.note ?? '', asksNote: kept?.asksNote ?? false, error: '', busy: false });
    this.before = { ...(task.values ?? {}), ...Object.fromEntries(task.form.map(({ field, value }) => [field.id, value])) };
    // `kept` is the form of the same task drawn before: what was typed there goes on here.
    this.values = structuredClone(kept?.values ?? this.before);
    this.fields = new Map(task.form.map(({ field }) => [field.id, field]));
    bindFields(root, { fields: this.fields, values: this.values, support, redraw: (key) => this.draw(key),
      changed: (id, key) => { if (task.form.some((entry) => entry.when?.fieldId === id)) this.draw(key); },
      other: (key, said) => { if (key === 'note') this.note = said; } });
    root.addEventListener('click', (event) => {
      const outcome = event.target.closest('[data-outcome]');
      if (outcome) this.answer(outcome.dataset.outcome);
    });
    this.draw();
  }

  draw(focus = '') {
    const { task, people, support } = this;
    const groups = Map.groupBy(task.sees, ({ field }) => field.group || t('sees_group'));
    const inForm = task.form.filter((entry) => isAsked(entry, this.values));
    const facts = inForm.filter(({ mode }) => mode === 'ReadOnly');
    const asked = inForm.filter(({ mode }) => mode !== 'ReadOnly');
    const { before } = task;
    this.root.innerHTML = `${before ? `<div class="fb-before">${avatarHtml(before.names[0] ?? before.step)}<span class="fb-own-text"><b>${escapeHtml(before.names.join(', '))}<small>${escapeHtml(`${before.step}: ${before.outcome}`)}</small></b><span>${escapeHtml(before.note)}</span></span></div>` : ''}${task.instructions ? `<p class="fb-instr">${escapeHtml(task.instructions)}</p>` : ''}
      ${[...groups].map(([name, entries]) => { const known = entries.filter(({ value }) => hasValue(value)); return `<tf-disclosure class="fb-sees" label="${escapeAttr(name)}" note="${known.length || escapeAttr(t('sees_empty'))}"${known.length ? ' open' : ''}>${known.length ? properties(known.map(({ field, value }) => [field.name, escapeHtml(valueText(field, value, people, support))])) : `<div class="os-hint">${escapeHtml(t('sees_nothing'))}</div>`}</tf-disclosure>`; }).join('')}
      ${facts.length ? `<dl class="fb-facts">${facts.map(({ field }) => `<div><dt>${escapeHtml(field.name)}</dt><dd>${escapeHtml(valueText(field, this.values[field.id], people, support) || t('sees_empty'))}</dd></div>`).join('')}</dl>` : ''}
      ${asked.map((entry) => { const { field, mode } = entry; return `<div class="fb-in" data-field="${escapeAttr(field.id)}"><span class="fb-in-label">${escapeHtml(field.name)}${['Required', 'RequiredWhen'].includes(mode) ? `<em>${escapeHtml(t('required'))}</em>` : ''}</span>${fieldInput(`f:${field.id}`, field, this.values[field.id], people, support)}</div>`; }).join('')}
      ${this.asksNote ? `<div class="fb-in"><span class="fb-in-label">${escapeHtml(t('note'))}<em>${escapeHtml(t('required'))}</em></span>${textArea('note', this.note, t('note'), { rows: 2 })}</div>` : ''}
      <div class="fb-form-error" role="alert">${this.error ? `<tf-alert tone="danger" message="${escapeAttr(this.error)}"></tf-alert>` : ''}</div>
      <div class="os-actions fb-outcomes">${task.outcomes.map(({ id, label, tone }, index) => `<tf-button size="sm" variant="${index ? 'secondary' : 'primary'}" class="is-${tone.toLowerCase()}" data-outcome="${escapeAttr(id)}"${this.busy ? ' disabled' : ''}>${escapeHtml(label)}</tf-button>`).join('')}</div>${this.extras}`;
    if (focus) this.root.querySelector(`[data-k="${CSS.escape(focus)}"]`)?.focus?.({ preventScroll: true });
  }

  /** Fills what is still empty with examples. */
  fill() {
    // A second pass reaches the fields the first one brought up.
    for (let pass = 0; pass < 2; pass += 1) for (const entry of this.task.form) if (entry.mode !== 'ReadOnly' && isAsked(entry, this.values) && !hasValue(this.values[entry.field.id])) this.values[entry.field.id] = exampleValue(entry.field, this.people);
    this.error = '';
    this.draw();
  }

  _refuse(error, focus) { this.error = error; this.draw(focus); }

  async answer(outcomeId) {
    if (this.busy) return;
    const outcome = this.task.outcomes.find((entry) => entry.id === outcomeId);
    const asked = this.task.form.filter((entry) => entry.mode !== 'ReadOnly' && isAsked(entry, this.values));
    // A refusal does not need the rest of the form.
    // Without a record there is nowhere to keep a file, so a trial does not wait for one.
    const missing = outcome.tone !== 'Ok' ? [] : asked.filter(({ mode, field }) => mode !== 'Optional' && !hasValue(this.values[field.id]) && (field.kind !== 'Files' || this.support?.upload));
    if (missing.length) { this._refuse(t('fill_in', { names: missing.map(({ field }) => field.name).join(', ') }), `f:${missing[0].field.id}`); return; }
    if (outcome.requiresNote && !this.note.trim()) { this.asksNote = true; this._refuse(t('say_why', { outcome: outcome.label }), 'note'); return; }
    this.error = '';
    if (!this.send) { this.draw(); toast(t('preview_only'), 'info'); return; }
    const outputs = { outcome: outcome.id };
    for (const { field } of asked) if (hasValue(this.values[field.id]) || hasValue(this.before[field.id])) outputs[field.id] = hasValue(this.values[field.id]) ? this.values[field.id] : null;
    if (this.note.trim()) outputs.note = this.note.trim();
    this.busy = true;
    this.draw();
    try { await this.send(outputs, outcome); } catch (error) { this.busy = false; this._refuse(taskErrorText(error, asked.map(({ field }) => field))); }
  }
}

const REFUSED = /\b((?:task|work|app|record|comment|file|lookup)_[a-z_]+)\b(.*)$/u;
/** A refusal of the server in words: it travels as a code with its parameters. `fields` name a field in the reader's language, the server only in the form's own. */
export function taskErrorText(error, fields = []) {
  const [, code, rest] = REFUSED.exec(serverText(error)) ?? [];
  const key = `human_task.refused.${code}`;
  if (!code || I18n.t(key) === key) return error.message;
  const params = Object.fromEntries([...rest.matchAll(/ (\w+)=(.*?)(?= \w+=|$)/gu)].map(([, name, value]) => [name, value]));
  return I18n.t(key, { ...params, field: fields.find((field) => field.id === params.field_id)?.name ?? params.field });
}

/** What a form drawn without a record knows of its application: the names of the options, no files and no suggestions. */
export const trialSupport = (model, forms) => ({ names: {}, lookups: new Set(), optionName: optionNamer(model, forms) });

/** The form as its person will get it; its buttons send nothing. */
export function openFormPreview({ model, node, options: { people, forms }, sample }) {
  const body = document.createElement('div');
  body.innerHTML = `<div class="os-hint">${escapeHtml(t('preview_only'))}</div><div data-form></div>`;
  TfWindow.open({ title: node.label || t('kind'), icon: 'eye', width: 460, body, buttons: 'close', modal: true });
  body.closest('tf-window').classList.add('os-window');
  const { work } = node.config;
  return new TaskForm(body.querySelector('[data-form]'), { people, support: trialSupport(model, forms), task: taskOf(model, work, { ...defaults(model), ...(sample?.variables ?? {}) }, formOf(model, forms)) });
}

/** What the variables of a process start with. */
export const defaults = (model) => ({ ...(model.variables ?? {}) });

/** Who starts the case, its data and who is away, as controls that write straight into `draft`. */
export function sampleSection({ fields, people, draft }) {
  const away = { id: 'away', name: t('sample_away'), kind: 'People' };
  const section = document.createElement('div');
  const draw = () => {
    section.innerHTML = formHtml([
      row(t('sample_starter'), select('starter', people.users.map((user) => [user.userId, user.displayName]), draft.starterUserId, t('sample_starter'))),
      ...fields.map((field) => row(field.name, fieldInput(`f:${field.id}`, field, draft.variables[field.id], people))),
      row(t('sample_away'), fieldInput('away', away, draft.awayUserIds, people)),
    ]);
  };
  draw();
  onControls(section, (key, said) => {
    if (key === 'starter') draft.starterUserId = said;
    else if (key === 'away') { draft.awayUserIds = readField(away, said, draft.awayUserIds); draw(); } else {
      const field = fields.find((entry) => `f:${entry.id}` === key);
      draft.variables[field.id] = readField(field, said, draft.variables[field.id]);
      if (field.kind === 'People') draw();
    }
  });
  section.addEventListener('click', (event) => {
    const unpick = event.target.closest('[data-unpick]');
    if (!unpick) return;
    const drop = (list) => list.filter((id) => id !== unpick.dataset.id);
    const key = unpick.dataset.unpick;
    if (key === 'away') draft.awayUserIds = drop(draft.awayUserIds); else draft.variables[key.slice(2)] = drop(draft.variables[key.slice(2)]);
    draw();
  });
  return section;
}

/** What the answers of the editor are checked on: who starts the case, its data, who is away. */
export function openSample({ fields, people, sample, save, anchor }) {
  const draft = structuredClone(sample);
  openFormWindow({ title: t('sample_title'), icon: 'eye', width: 460, cls: 'os-window', sections: [sampleSection({ fields, people, draft })], anchor, submitLabel: t('sample_check'), collect: () => draft, onSubmit: async () => { save(draft); } });
}
