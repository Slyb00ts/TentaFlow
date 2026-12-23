// ===== File: flows-builder/case-view.js - a running case for a reader: where it stands, its data, what has happened =====

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { button, icon } from '/js/lib/workspace.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { hint, note, properties } from '/js/modules/flows-builder/panel.js';
import { avatarHtml, personHtml, valueText } from '/js/modules/flows-builder/task-form.js';
import { dueText } from '/js/modules/flows-builder/case-work.js';

const t = (key, params) => I18n.t(`bpmn.${key}`, params);
const moment = (ms) => new Date(ms).toLocaleString(I18n.getLanguage(), { day: '2-digit', month: '2-digit', year: 'numeric', hour: '2-digit', minute: '2-digit' });

/** The events a reader is told; the rest are steps of the engine and stay among the technical details. */
export const TOLD_EVENTS = new Set(['instance_started', 'user_task_completed', 'manual_task_acknowledged', 'verification_approved', 'verification_rejected', 'service_result', 'job_failed',
  'script_completed', 'exclusive_selected', 'timer_fired', 'message_delivered', 'signal_received', 'send_task_admitted', 'signal_admitted', 'event_race_won', 'scope_entered',
  'call_entered', 'call_returned', 'business_error_caught', 'escalation_caught', 'end_reached', 'error_end_reached', 'terminate_end_reached', 'incident']);
export const BAD_EVENTS = new Set(['job_failed', 'incident', 'error_end_reached', 'verification_rejected']);

/** What people did with the tasks of a case, read once for every state of a task. */
export class TaskDetails {
  constructor(instanceId) { Object.assign(this, { instanceId, known: new Map() }); }

  get(id) { return this.known.get(id)?.work ?? null; }

  /** Reads what changed; true when there is something new to show. */
  async read(tasks) {
    const wanted = tasks.filter((task) => task.kind === 'Work' && this.known.get(task.userTaskId)?.state !== `${task.revision}:${task.status}`);
    await Promise.all(wanted.map(async (task) => {
      const { task: whole } = await ApiBinary.one('processUserTaskGetRequest', { instanceId: this.instanceId, userTaskId: task.userTaskId });
      this.known.set(task.userTaskId, { state: `${task.revision}:${task.status}`, work: whole.work ?? null });
    }));
    return wanted.length > 0;
  }
}

/** Where the case stands: every open task with the people it waits for. */
export function stepHtml(instance, details) {
  const open = instance.userTasks.filter((task) => task.status === 'Open');
  const steps = open.map((task) => {
    const work = details.get(task.userTaskId);
    const people = (work?.people ?? []).filter((person) => person.state !== 'Released');
    const label = task.kind === 'Verification' ? t('review_result') : task.kind === 'Manual' ? t('acknowledge_manual') : I18n.t('human_task.notice_open');
    return `<section class="fb-case-step"><div class="os-section">${icon('user')}${escapeHtml(task.name)}</div>
      ${work?.unassigned ? note(I18n.t('human_task.nobody_queue_hint')) : people.map((person) => personHtml(person.name, person.state === 'Working' ? I18n.t('human_task.state_working') : '')).join('')}
      ${task.dueAtMs ? `<div class="fb-trial-due${task.dueAtMs < Date.now() ? ' is-late' : ''}">${icon('clock')}<span>${escapeHtml(dueText(task.dueAtMs))}</span></div>` : ''}
      <div class="os-actions">${task.canComplete || work ? button('task', label, { id: task.userTaskId, icon: 'external-link', variant: task.canComplete ? 'primary' : 'secondary' }) : ''}
        ${work?.canAssign ? button('assign', I18n.t(work.unassigned ? 'human_task.assign' : 'human_task.assign_other'), { id: task.userTaskId, icon: 'user-plus' }) : ''}${button('on-diagram', t('on_diagram'), { icon: 'workflow' })}</div></section>`;
  });
  if (steps.length) return steps.join('');
  const over = ['Completed', 'Cancelled', 'Error'].includes(instance.status);
  return over ? note(t('case_over', { time: moment(instance.updatedAtMs) }), instance.status === 'Completed' ? 'info' : 'warn') : hint(t(instance.incidents.length ? 'case_stopped' : 'case_moves'));
}

/** The fields of the process with what the case holds in them. */
export function dataHtml(instance, model, people) {
  const fields = model?.fields ?? [];
  if (instance.variablesRedacted) return hint(t('case_data_hidden'));
  if (!fields.length) return hint(t('case_no_fields'));
  return properties(fields.map((field) => {
    const value = valueText(field, instance.variables[field.id], people);
    return [field.name, value ? escapeHtml(value) : `<span class="tf-table__muted">${escapeHtml(I18n.t('human_task.sees_empty'))}</span>`];
  }));
}

/** The course of the case, the latest first; `textOf(event)` words an event that is not a person's answer. */
export function courseHtml(events, details, textOf, more) {
  const rows = events.filter((event) => TOLD_EVENTS.has(event.kind)).map((event) => {
    const work = event.kind === 'user_task_completed' ? details.get(event.data?.user_task_id) : null;
    const answered = (work?.people ?? []).filter((person) => person.state === 'Done');
    const bad = BAD_EVENTS.has(event.kind);
    const outcome = work?.outcomes.length > 1 ? work.outcomes.find((entry) => entry.id === event.data?.outputs?.outcome)?.label : '';
    const said = event.data?.outputs?.note;
    return `<li class="${bad ? 'is-bad' : ''}">${answered.length ? avatarHtml(answered[0].name) : `<span class="fb-course-ico">${icon(bad ? 'alert' : 'check')}</span>`}<span class="fb-own-text">
      <b>${escapeHtml(answered.length ? [event.nodeName, outcome].filter(Boolean).join(': ') : textOf(event))}</b><small>${escapeHtml([...answered.map((person) => person.name), moment(event.atMs)].join(', '))}${said && work ? `. ${escapeHtml(said)}` : ''}</small></span></li>`;
  });
  return `<section class="fb-course"><ol>${rows.reverse().join('')}</ol></section>${more ? `<div class="os-actions">${button('more-history', t('more_history'))}</div>` : ''}`;
}
