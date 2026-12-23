// ===== File: flows-builder/app-form.js - the form of an application steered by a process: its sections, conditions, stages =====
//
// The application says what its form is made of; the process says who sees which part and when (`ProcessModel.application`,
// docs/APP_FORMS_PLAN.md). Everything here reads and writes the model in the shape of the wire.

import { I18n } from '/js/i18n.js';
import { select, toggle } from '/js/modules/flows-builder/panel.js';
import { escapeHtml } from '/js/utils.js';
import { icon } from '/js/lib/workspace.js';
import { processBodies, processElementNames, processToCanvas } from '/js/modules/flows-builder/bpmn.js';
import { isProcessCard } from '/js/modules/flows-builder/cards.js';

const t = (key, params) => I18n.t(`app_form.${key}`, params);

/** The two kinds of people who open a record without a task in it. */
export const BYSTANDERS = ['author', 'others'];
const newRules = () => ({ hidden: [], when: [], edit: [], actionsOff: [], actionsWhen: [] });
const newCondition = () => ({ Field: { fieldId: '', equals: '', negate: false } });

export const formKey = ({ addonId, formId }) => `${addonId}/${formId}`;
/** The form the process steers, as the server describes it now; null without one or when its application is gone. */
export const formOf = (model, forms) => (model.application && forms?.find((form) => formKey(form) === formKey(model.application))) || null;
export const ownFields = (model) => (model.fields ?? []).filter((field) => !field.section);
export const optionNamer = (model, forms) => { const names = formOf(model, forms)?.optionNames; return (option) => names?.[option] ?? option; };

const plain = ({ id, name, kind, options, unit, section }) => ({ id, name, kind, options: options ?? [], ...(unit ? { unit } : {}), section });
const comparable = (fields) => JSON.stringify([...fields].map(plain).sort((a, b) => (a.id < b.id ? -1 : 1)));
/** The application changed the fields of its form after the process took them over. */
export const isOutdated = (model, form) => !!form && comparable((model.fields ?? []).filter((field) => field.section)) !== comparable(form.fields);

const eachNode = (model, visit) => { for (const { body } of processBodies(model)) body.nodes.forEach(visit); };
const eachWork = (model, visit) => eachNode(model, (node) => { if (node.kind?.UserTask?.work) visit(node.kind.UserTask.work); });

/** Puts the process on a form, takes its fields anew, or takes it off one (`form` null). */
export function takeForm(model, form) {
  const same = form && model.application && formKey(form) === formKey(model.application);
  const own = ownFields(model);
  model.fields = [...(form?.fields ?? []).map(plain), ...own.filter((field) => !form?.fields.some((entry) => entry.id === field.id))];
  if (same) return;
  eachWork(model, (work) => { delete work.sections; });
  if (!form) { delete model.application; return; }
  // Notes about the work in progress are the author's to keep, so they start open to them.
  const live = new Set(form.sections.filter((section) => section.comments).map((section) => section.id));
  model.application = { addonId: form.addonId, formId: form.formId, others: newRules(), stages: [],
    author: { ...newRules(), edit: form.fields.filter((field) => live.has(field.section)).map((field) => ({ fieldId: field.id })) } };
}

/** The steps a condition may wait for, of every body: `[[id, name]]`. */
export function stepChoices(model) {
  const names = processElementNames(model);
  return processBodies(model).flatMap(({ processId, path }) => processToCanvas(model, path, processId).nodes)
    .filter((node) => isProcessCard(node.type) && node.type !== 'bpmn_sub_process').map((node) => [node.id, names.get(node.id)]);
}

const answersOf = (field, optionName) => (field.kind === 'YesNo' ? [['true', I18n.t('common.yes')], ['false', I18n.t('common.no')]] : (field.options ?? []).map((option) => [option, optionName(option)]));

/** What the controls of the conditions are drawn from, read once for one drawing. */
export function conditionContext(model, forms, disabled) {
  const optionName = optionNamer(model, forms);
  return { disabled, optionName, steps: stepChoices(model), fields: (model.fields ?? []).filter((field) => ['Choice', 'YesNo'].includes(field.kind)) };
}

/** The two controls of a condition: what it goes by and what it waits for. */
export function conditionHtml(key, when, { fields, steps, optionName, disabled }, skip = null) {
  const { Field: byField, Step: byStep } = when;
  const field = fields.find((entry) => entry.id === byField?.fieldId);
  const source = byStep ? `step:${byStep.nodeId}` : field ? `field:${field.id}` : '';
  const answers = byStep ? [['done', t('step_done')], ['open', t('step_open')]]
    : field ? [...answersOf(field, optionName).map(([id, label]) => [`=${id}`, I18n.t('human_task.condition_is', { value: label })]), ...answersOf(field, optionName).map(([id, label]) => [`!${id}`, I18n.t('human_task.condition_not', { value: label })])] : [];
  const answer = byStep ? (byStep.done ? 'done' : 'open') : byField?.equals ? `${byField.negate ? '!' : '='}${byField.equals}` : '';
  return `<div class="fb-cond">${select(`${key}.source`, [['', t('condition_source')], ...fields.map((entry) => [`field:${entry.id}`, t('condition_field', { name: entry.name })]), ...steps.filter(([id]) => id !== skip).map(([id, name]) => [`step:${id}`, t('condition_step', { name })])], source, t('condition_source'), { disabled })}
    ${select(`${key}.answer`, [['', I18n.t('human_task.condition_value')], ...answers], answer, I18n.t('human_task.condition_value'), { disabled })}</div>`;
}

/** The condition after a change of one of its controls (`kind`, `source`, `answer`); null = none. */
export function changedCondition(when, what, value) {
  if (what === 'kind') return value === 'when' ? when ?? newCondition() : null;
  if (what === 'source') {
    const [kind, id] = [value.slice(0, value.indexOf(':')), value.slice(value.indexOf(':') + 1)];
    return kind === 'step' ? { Step: { nodeId: id, done: true } } : { Field: { fieldId: kind ? id : '', equals: '', negate: false } };
  }
  return when.Step ? { Step: { ...when.Step, done: value === 'done' } } : { Field: { ...when.Field, equals: value.slice(1), negate: value.startsWith('!') } };
}

/** A condition in words. */
export function conditionText(when, { fields, steps, optionName }) {
  if (when.Step) return t(when.Step.done ? 'after_step' : 'before_step', { name: steps.find(([id]) => id === when.Step.nodeId)?.[1] ?? '?' });
  const field = fields.find((entry) => entry.id === when.Field.fieldId);
  if (!field || !when.Field.equals) return t('condition_open');
  const label = answersOf(field, optionName).find(([id]) => id === when.Field.equals)?.[1] ?? when.Field.equals;
  return `${field.name}: ${when.Field.negate ? I18n.t('human_task.condition_not', { value: label }) : label}`;
}

/** Why a condition cannot be checked, as a key of `app_form.problem_*`; null when it can. */
export function conditionGap(when, { fields, steps }) {
  if (when.Step) return steps.some(([id]) => id === when.Step.nodeId) ? null : 'condition_step_gone';
  return fields.some((field) => field.id === when.Field.fieldId) && when.Field.equals ? null : 'condition_open';
}

/** One part of the form (a section or a button): shown, hidden, or shown while a condition holds. */
export const partHtml = (key, { on, name, sprite, small = '', when = null, skip = null }, context) => `<div class="fb-see${on ? ' is-on' : ''}">${toggle(`${key}.on`, on, name, { disabled: context.disabled })}
  ${on ? select(`${key}.kind`, [['', t('always')], ['when', t('only_when')]], when ? 'when' : '', t('when_shown', { name }), { disabled: context.disabled }) : ''}
  ${on && when ? conditionHtml(key, when, context, skip) : ''}${small ? `<small>${icon(sprite)}<span>${escapeHtml(small)}</span></small>` : ''}</div>`;

/** The names of the fields of a section, as the small line under it. */
export const sectionFields = (form, sectionId) => form.fields.filter((field) => field.section === sectionId).map((field) => field.name).join(', ');

const conditionsOf = (rules) => [...rules.when.map((entry) => ({ when: entry.when, section: entry.section })), ...rules.actionsWhen.map((entry) => ({ when: entry.when, action: entry.action })), ...rules.edit.filter((entry) => entry.when).map((entry) => ({ when: entry.when, field: entry.fieldId }))];

/** Whether any part of the form goes by the field. */
export const formGoesBy = (model, fieldId) => {
  const by = (when) => when?.Field?.fieldId === fieldId;
  return { bystanders: !!model.application && BYSTANDERS.some((who) => conditionsOf(model.application[who]).some(({ when }) => by(when))), work: (work) => !!work.sections?.some((entry) => by(entry.when)) };
};

/** `[{ tone, text, nodeId, tab }]`: what the server would refuse about the form at publication. */
export function formProblems(model, forms) {
  const { application } = model;
  if (!application) return [];
  const found = [];
  const say = (key, params, nodeId = null, tab = null) => found.push({ tone: 'bad', text: t(`problem_${key}`, params), nodeId, tab });
  const form = formOf(model, forms);
  if (!form) { say('form_gone', {}); return found; }
  if (isOutdated(model, form)) say('outdated', { form: form.name });
  const context = conditionContext(model, forms, true);
  const names = processElementNames(model);
  const sectionName = (id) => form.sections.find((section) => section.id === id)?.name ?? id;
  for (const who of BYSTANDERS) {
    for (const { when, section, action, field } of conditionsOf(application[who])) {
      const gap = conditionGap(when, context);
      const part = section ? sectionName(section) : action ? form.actions.find((entry) => entry.id === action)?.name ?? action : model.fields.find((entry) => entry.id === field)?.name ?? field;
      if (gap) say(gap, { where: t(`${who}_without`), part });
    }
  }
  for (const { body } of processBodies(model)) {
    for (const node of body.nodes) {
      const task = node.kind?.UserTask;
      if (task && !task.work) say('old_task', { name: names.get(node.id) }, node.id);
      for (const { section, when } of task?.work?.sections ?? []) {
        const gap = when && conditionGap(when, context);
        if (gap) say(gap, { where: names.get(node.id), part: sectionName(section) }, node.id, 'sees');
      }
    }
  }
  return found;
}

/** The stage a record enters with a step, or ''. */
export const stageAt = (model, nodeId) => model.application?.stages.find((entry) => entry.nodeId === nodeId)?.stage ?? '';
export function setStage(model, nodeId, stage) {
  const { application } = model;
  application.stages = application.stages.filter((entry) => entry.nodeId !== nodeId);
  if (stage) application.stages.push({ nodeId, stage });
}

/** One cell of the whole form: a section always shown, shown while a condition still to be set holds, or hidden. */
export function setCell(model, form, section, column, rule) {
  const when = rule === 'when' ? { when: newCondition() } : {};
  if (column.who) {
    const rules = model.application[column.who];
    rules.hidden = [...rules.hidden.filter((id) => id !== section), ...(rule === 'hide' ? [section] : [])];
    rules.when = [...rules.when.filter((entry) => entry.section !== section), ...(rule === 'when' ? [{ section, ...when }] : [])];
    if (rule === 'hide') rules.edit = rules.edit.filter((entry) => model.fields.find((field) => field.id === entry.fieldId)?.section !== section);
    return;
  }
  eachNode(model, (node) => {
    if (node.id !== column.id) return;
    const { work } = node.kind.UserTask;
    const shown = new Map((work.sections ?? []).map((entry) => [entry.section, entry]));
    if (rule === 'hide') shown.delete(section); else shown.set(section, { section, ...when });
    work.sections = form.sections.map((entry) => shown.get(entry.id)).filter(Boolean);
  });
}

/** The stage of a step that is gone goes with it. */
export function keepStagesOf(model) {
  const ids = new Set();
  eachNode(model, (node) => ids.add(node.id));
  model.application.stages = model.application.stages.filter((entry) => ids.has(entry.nodeId));
}
