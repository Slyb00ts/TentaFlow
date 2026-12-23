// ===== File: flows-builder/task-move.js - tasks of the previous editor take on the settings of a person's task =====
//
// An old task names one person or whoever started the case, and maps what it hands back by hand. The same becomes a rule,
// fields of the form and one button; the case then gets the same data under the same names.

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { processBodies } from '/js/modules/flows-builder/bpmn.js';
import { note, onControls, properties, toggle } from '/js/modules/flows-builder/panel.js';
import { newWork, ruleText, workMapping } from '/js/modules/flows-builder/task-work.js';

const t = (key, params) => I18n.t(`human_task.${key}`, params);
const FIELD_ID = /^[A-Za-z][A-Za-z0-9_]{0,63}$/u;
const PLAIN = /^\s*outputs\.([A-Za-z_]\w*)\s*$/u;

/** The tasks of a person that still have no settings, in every body. */
export const oldTasks = (model) => processBodies(model).flatMap(({ body }) => body.nodes.filter((node) => node.kind?.UserTask && !node.kind.UserTask.work));

/** What the arrows compare a variable with: that is what its field has to offer. */
function comparedWith(model, variable) {
  const pattern = new RegExp(`\\bvars\\.${variable}\\s*[!=]=\\s*(?:"([^"\\\\]*)"|'([^'\\\\]*)'|(true|false))`, 'gu');
  const texts = new Set();
  let yesNo = false;
  for (const { body } of processBodies(model)) for (const { condition } of body.sequenceFlows) for (const [, double, single, truth] of (condition ?? '').matchAll(pattern)) {
    if (truth) yesNo = true; else texts.add(double ?? single);
  }
  return { texts: [...texts].filter(Boolean), yesNo };
}

function fieldFor(model, variable) {
  const known = model.fields?.find((field) => field.id === variable);
  if (known) return known;
  const start = model.variables?.[variable];
  const { texts, yesNo } = comparedWith(model, variable);
  if (start !== null && typeof start === 'object') return null;
  const field = { id: variable, name: variable, kind: 'Text', options: [] };
  if (yesNo || typeof start === 'boolean') field.kind = 'YesNo';
  else if (typeof start === 'number') field.kind = 'Number';
  // With one answer named, everything else went another way: that stays possible.
  else if (texts.length) Object.assign(field, { kind: 'Choice', options: texts.length > 1 ? texts : [texts[0], t('move_other_answer')] });
  return field;
}

/** The settings an old task becomes, or null when its data is worked out by formulas a form cannot keep. */
function settingsOf(model, { outputMapping = {}, assigneeUserId }) {
  const fields = [];
  for (const [variable, source] of Object.entries(outputMapping)) {
    const field = FIELD_ID.test(variable) && PLAIN.test(source) && !['outcome', 'note'].includes(variable) ? fieldFor(model, variable) : null;
    if (!field) return null;
    fields.push(field);
  }
  const work = newWork(model);
  work.who.rule = assigneeUserId ? { Person: { userId: assigneeUserId } } : 'Starter';
  work.form = fields.map((field) => ({ fieldId: field.id, mode: 'Required' }));
  work.due = null;
  return { work, fields };
}

export function openMoveToWork({ canvas, options, anchor }) {
  const model = canvas.getData();
  const tasks = oldTasks(model).map((node) => ({ id: node.id, name: node.name || I18n.t('bpmn.unnamed_step'), config: node.kind.UserTask, next: settingsOf(model, node.kind.UserTask), on: true }));
  const possible = tasks.filter((task) => task.next);
  const names = (list) => (list.length ? list.join(', ') : t('move_nothing'));
  const who = ({ assigneeUserId }) => (assigneeUserId ? options.assignees.find((user) => user.userId === assigneeUserId)?.displayName ?? I18n.t('bpmn.step_other_person') : t('rule_starter'));
  const content = document.createElement('div');
  content.className = 'fb-moves';
  content.innerHTML = `<p>${escapeHtml(t('move_lead'))}</p>${tasks.map(({ name, config, next }, index) => `<div class="fb-move">${toggle(String(index), !!next, name, { disabled: !next })}
    ${next ? properties([[t('move_now'), escapeHtml(t('move_now_text', { who: who(config), data: names(Object.keys(config.outputMapping ?? {})) }))],
    [t('move_then'), escapeHtml(t('move_then_text', { who: ruleText(next.work.who.rule, options.people), fields: names(next.fields.map((field) => field.name)) }))]]) : note(t('move_by_hand'), 'info')}</div>`).join('')}`;
  onControls(content, (index, on) => { tasks[Number(index)].on = on; });
  openFormWindow({ title: t('move_title'), icon: 'sliders', width: 560, cls: 'os-window', sections: [content], anchor, submitLabel: t('move_do'),
    canSubmit: () => possible.some((task) => task.on), collect: () => possible.filter((task) => task.on),
    onSubmit: async (chosen) => {
      canvas.editModel((draft) => {
        for (const node of oldTasks(draft).filter(({ id }) => chosen.some((task) => task.id === id))) {
          const { work, fields } = settingsOf(draft, node.kind.UserTask);
          draft.fields = [...(draft.fields ?? []), ...fields.filter((field) => !draft.fields?.some((known) => known.id === field.id))];
          node.kind.UserTask = { ...node.kind.UserTask, assigneeUserId: null, work, outputMapping: workMapping(work) };
          if (!draft.fields.length) delete draft.fields;
        }
      });
      return { message: t('move_done', { count: chosen.length }) };
    } });
}
