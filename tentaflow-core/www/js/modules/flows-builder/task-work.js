// ===== File: flows-builder/task-work.js - what a person's task is made of: who gets it, what it shows, what it asks for, by when =====
//
// The settings travel as `UserTask.work` (docs/BPMN_HUMAN_TASKS_PLAN.md). Who approves what, and up to which amount,
// is decided here, in the task of a process; the structure of the organization only says who that is today.

import { I18n } from '/js/i18n.js';
import { fieldIdFor, outcomeVariables } from '/js/modules/flows-builder/process-fields.js';

const t = (key, params) => I18n.t(`human_task.${key}`, params);

export const DEFAULT_DUE = { basis: { AfterStart: { amount: 2, unit: 'WorkingDays' } }, remindDaysBefore: 1, escalateAfterDays: 2, escalateTo: 'Manager' };
export const FIRST_LIMIT = 100000;

/** A rule or a unit of the wire as [kind, its settings]; a kind without settings is a bare name there. */
export const kindOf = (value) => (typeof value === 'string' ? [value, {}] : Object.entries(value)[0]);
export const unitOf = (rule) => { const [, settings] = kindOf(rule); return settings.unit ?? null; };

export const newRule = (kind, unit = { Fixed: { unitId: '' } }) => ({
  UnitHead: { UnitHead: { unit } }, RoleInUnit: { RoleInUnit: { roleId: '', unit } }, StarterManager: 'StarterManager', Starter: 'Starter',
  PeopleField: { PeopleField: { fieldId: '' } }, Person: { Person: { userId: '' } },
}[kind]);

/** A name no other task of the process keeps its decision under. */
export const freeOutcomeVariable = (model) => fieldIdFor(t('outcome_variable_name'), new Set([...outcomeVariables(model), ...(model.fields ?? []).map((field) => field.id)]));

/** The settings of a new task: the head of a unit, one button, two working days. */
export function newWork(model) {
    return { instructions: '', who: { rule: newRule('UnitHead'), amount: null, many: 'First', agree: 'StrictestWins', notStarter: false },
    sees: [], form: [], outcomes: [{ id: 'done', label: t('outcome_done'), tone: 'Ok', requiresNote: false }],
    outcomeVariable: freeOutcomeVariable(model), due: structuredClone(DEFAULT_DUE) };
}

/**
 * What the task writes back into the case: every field it asks for and the decision. The entries the settings make are
 * replaced, those an author added by hand stay.
 */
export function workMapping(work, before = {}) {
  const own = Object.fromEntries(Object.entries(before).filter(([variable, source]) => source !== `outputs.${variable}` && source !== 'outputs.outcome'));
  for (const { fieldId, mode } of work.form) if (mode !== 'ReadOnly') own[fieldId] = `outputs.${fieldId}`;
  own[work.outcomeVariable] = 'outputs.outcome';
  return own;
}

/** The rules a task really uses: one, or one for every threshold. */
export const rulesOf = (work) => (work.who.amount ? work.who.amount.steps.map((step) => step.rule) : [work.who.rule]);

const nameIn = (list, key, id) => list?.find((entry) => entry[key] === id)?.name ?? null;

/** Who a rule names, in words. `people` are the options of the server, `fields` the fields of the process. */
export function ruleText(rule, people, fields = []) {
  const [kind, settings] = kindOf(rule);
  const field = (id) => nameIn(fields, 'id', id) ?? '?';
  const unit = settings.unit && (() => {
    const [source, from] = kindOf(settings.unit);
    if (source === 'Fixed') return nameIn(people?.units, 'unitId', from.unitId) ?? t(people && from.unitId ? 'unit_gone' : 'unit_not_chosen');
    if (source === 'Field') return t('unit_from_field', { field: field(from.fieldId) });
    return from.typeId ? t('unit_of_starter_up', { type: nameIn(people?.unitTypes, 'typeId', from.typeId) ?? '?' }) : t('unit_of_starter');
  })();
  if (kind === 'UnitHead') return t('rule_text_head', { unit });
  if (kind === 'RoleInUnit') return t('rule_text_role', { role: nameIn(people?.roles, 'roleId', settings.roleId) ?? t('role_not_chosen'), unit });
  if (kind === 'PeopleField') return t('rule_text_field', { field: field(settings.fieldId) });
  if (kind === 'Person') return nameIn(people?.users, 'userId', settings.userId) ?? t('person_not_chosen');
  return t(kind === 'Starter' ? 'rule_starter' : 'rule_starter_manager');
}

export const workingTime = (amount, unit) => t(unit === 'WorkingHours' ? 'working_hours' : 'working_days', { count: amount });

export function dueText(due, fields = []) {
  if (!due) return t('due_none');
  const [kind, basis] = kindOf(due.basis);
  return kind === 'AfterStart' ? workingTime(basis.amount, basis.unit)
    : t('due_text_before', { time: workingTime(basis.workingDays, 'WorkingDays'), field: nameIn(fields, 'id', basis.fieldId) ?? '?' });
}

const RULE_GAPS = {
  PeopleField: ({ fieldId }) => !fieldId && 'problem_field_not_chosen',
  Person: ({ userId }) => !userId && 'problem_person_not_chosen',
  RoleInUnit: ({ roleId }) => !roleId && 'problem_role_not_chosen',
};
const unitGap = (unit) => {
  const [source, from] = kindOf(unit);
  return (source === 'Fixed' && !from.unitId && 'problem_unit_not_chosen') || (source === 'Field' && !from.fieldId && 'problem_unit_field_not_chosen') || null;
};

/** `[{ tone, text, tab }]`: what keeps a task from being published, and what is only worth a second thought. */
export function workProblems(model, node, graph) {
  const { work } = node.config;
  const fields = model.fields ?? [];
  const problems = [];
  const say = (tone, tab, key, params) => problems.push({ tone, tab, text: t(key, params) });
  const known = new Set(fields.map((field) => field.id));
  const rules = rulesOf(work);
  for (const rule of rules) {
    const [kind, settings] = kindOf(rule);
    const gap = RULE_GAPS[kind]?.(settings) || (settings.unit && unitGap(settings.unit));
    if (gap) say('bad', 'who', gap);
    else if (kind === 'Person') say('warn', 'who', 'problem_named_person');
    if (kind === 'Starter' && work.who.notStarter) say('bad', 'who', 'problem_starter_excluded');
  }
  const { amount } = work.who;
  if (amount) {
    if (!known.has(amount.fieldId)) say('bad', 'who', 'problem_amount_not_chosen');
    const limits = amount.steps.map((step) => step.upTo ?? null);
    if (limits.pop() !== null || limits.some((limit, index) => !(limit > (index ? limits[index - 1] : 0)))) say('bad', 'who', 'problem_steps_order');
  }
  // What decides who gets the task has to be known by then: the case starts with it or an earlier task asks for it.
  const decides = [...rules.flatMap((rule) => { const [, settings] = kindOf(rule); return [settings.fieldId, settings.unit?.Field?.fieldId]; }), amount?.fieldId].filter((id) => known.has(id));
  const asked = new Set(graph.nodes.flatMap((other) => (other.id === node.id ? [] : (other.config.work?.form ?? []).filter((entry) => entry.mode !== 'ReadOnly').map((entry) => entry.fieldId))));
  for (const id of new Set(decides)) if (!asked.has(id) && !(id in (model.variables ?? {}))) say('warn', 'who', 'problem_field_nobody_fills', { field: nameIn(fields, 'id', id) });
  if (!work.outcomes.length) say('bad', 'form', 'problem_no_outcome');
  if (work.outcomes.some((outcome) => !outcome.label.trim())) say('bad', 'form', 'problem_outcome_unnamed');
  for (const id of [...work.sees, ...work.form.map((entry) => entry.fieldId)]) if (!known.has(id)) say('bad', 'form', 'problem_field_gone', { field: id });
  for (const entry of work.form) if (entry.mode === 'RequiredWhen' && (!known.has(entry.when?.fieldId) || !entry.when.equals)) say('bad', 'form', 'problem_condition', { field: nameIn(fields, 'id', entry.fieldId) ?? entry.fieldId });
  if (work.due && kindOf(work.due.basis)[0] === 'BeforeField' && !known.has(work.due.basis.BeforeField.fieldId)) say('bad', 'due', 'problem_due_field');
  if (work.outcomes.length > 1 && !graph.edges.some((edge) => edge.condition?.includes(`vars.${work.outcomeVariable}`))) say('warn', 'form', 'problem_decision_unused');
  return problems;
}
