// ===== File: flows-builder/case-work.js - a person's task of a running case: reading it, taking it, answering, giving it to somebody =====
//
// The form is the one of the editor (`TaskForm`); what is decided here goes to the server, which checks it again.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { button, icon } from '/js/lib/workspace.js';
import { processCommand } from '/js/modules/flows-builder/bpmn.js';
import { formHtml, hint, note, row, select } from '/js/modules/flows-builder/panel.js';
import { TaskForm, avatarHtml, peopleOptions, personHtml, taskErrorText } from '/js/modules/flows-builder/task-form.js';
import '/js/components/tf-disclosure.js';

const t = (key, params) => I18n.t(`human_task.${key}`, params);
const moment = (ms) => new Date(ms).toLocaleString(I18n.getLanguage(), { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });

/** A deadline as one line; what is late says so. */
export const dueText = (ms) => (ms ? t(ms < Date.now() ? 'due_was' : 'due_by', { time: moment(ms) }) : '');

/** Gives a task to a chosen person. `task` names the instance and the task; `list` narrows who may get it. */
export async function openAssign({ instanceId, userTaskId, name, list = null, anchor = null, onDone = () => {} }) {
  let users;
  try { users = list?.length ? list : (await peopleOptions()).users; } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); return; }
  const section = document.createElement('div');
  section.innerHTML = formHtml([row(t('person'), select('person', [['', t('choose_person')], ...users.map((user) => [user.userId, user.displayName])], '', t('person')))]);
  const command = processCommand();
  const chosen = () => section.querySelector('[data-k="person"]').value;
  openFormWindow({ title: t('assign_title'), icon: 'user-plus', subject: name, width: 420, cls: 'os-window', sections: [section], anchor, submitLabel: t('assign'), submitIcon: 'user-plus',
    canSubmit: () => !!chosen(), collect: () => ({ instanceId, userTaskId, userId: chosen() }), errorMessage: taskErrorText,
    onSubmit: async (values) => {
      const { task } = await ApiBinary.one('processTaskAssignRequest', command(values));
      onDone(task);
      return { message: t('assigned', { name: users.find((user) => user.userId === values.userId).displayName }) };
    } });
}

class TaskWindow {
  constructor({ instanceId, userTaskId, onChanged }) {
    Object.assign(this, { instanceId, userTaskId, onChanged, task: null, people: null, revision: null });
    this.complete = processCommand();
    this.body = document.createElement('div');
    this.body.className = 'fb-task';
  }

  async open(anchor) {
    const [{ task }, people, { instance }] = await Promise.all([this._read(), peopleOptions(), this._instance()]);
    Object.assign(this, { task, people, revision: instance.revision, caseName: instance.definitionName });
    this.body.innerHTML = '<div data-role="top"></div><div data-role="form"></div><div data-role="rest"></div>';
    TfWindow.open({ title: task.name, icon: 'user', width: 520, body: this.body, buttons: 'close', modal: true });
    this.win = this.body.closest('tf-window');
    this.win.classList.add('os-window');
    this.win.addEventListener('closed', () => (anchor?.querySelector?.('button') ?? anchor)?.focus?.(), { once: true });
    this.body.addEventListener('click', (event) => {
      const act = event.target.closest('[data-act]');
      if (act && !act.hasAttribute('disabled')) this._act(act.dataset.act, act);
    });
    this.draw();
    window.dispatchEvent(new CustomEvent('tf:process-task-opened', { detail: { userTaskId: this.userTaskId } }));
  }

  _read() { return ApiBinary.one('processUserTaskGetRequest', { instanceId: this.instanceId, userTaskId: this.userTaskId }); }

  _instance() { return ApiBinary.one('processInstanceGetRequest', { instanceId: this.instanceId, pages: null }); }

  draw() {
    const { task } = this;
    const { work } = task;
    const open = task.status === 'Open';
    const people = work.people.filter((person) => person.state !== 'Released');
    const mine = open && task.canComplete;
    // Taking a task keeps the others off it, so it means nothing when it waits for one person.
    const canTake = work.canTake && people.filter((person) => person.state !== 'Done').length > 1;
    const state = (person) => [person.state === 'Done' && work.outcomes.find((outcome) => outcome.id === person.outcome)?.label, person.state === 'Working' && t('state_working'), person.escalated && t('state_escalated')].filter(Boolean).join(', ');
    const act = (name, label, options) => button(name, label, options);
    this.body.querySelector('[data-role="top"]').innerHTML = `<p class="os-hint">${escapeHtml(this.caseName)}</p>
      ${work.unassigned ? note(t('nobody_queue_hint')) : `<div class="fb-task-people">${people.map((person) => personHtml(person.name, state(person))).join('')}</div>`}
      ${open && work.dueAtMs ? `<div class="fb-trial-due${work.dueAtMs < Date.now() ? ' is-late' : ''}">${icon('clock')}<span>${escapeHtml(dueText(work.dueAtMs))}</span></div>` : ''}
      ${open && (canTake || work.canRelease || work.canAssign) ? `<div class="os-actions">${canTake ? act('take', t('take'), { icon: 'check' }) : ''}${work.canRelease ? act('release', t('release'), { icon: 'undo' }) : ''}${work.canAssign ? act('assign', t('assign'), { icon: 'user-plus' }) : ''}</div>` : ''}`;
    const form = this.body.querySelector('[data-role="form"]');
    if (mine) this.form = new TaskForm(form.appendChild(this._fresh(form)), { task: work, people: this.people, kept: this.form, send: (outputs) => this._send(outputs) });
    else form.innerHTML = open ? hint(t(work.unassigned ? 'waits_for_person' : 'not_yours')) : note(t('ended'), 'info');
    this.body.querySelector('[data-role="rest"]').innerHTML = work.log.length ? `<tf-disclosure class="fb-adv" label="${escapeAttr(t('history'))}" note="${work.log.length}"><section class="fb-course"><ol>${[...work.log].reverse().map((entry) => this._logHtml(entry)).join('')}</ol></section></tf-disclosure>` : '';
  }

  // A form listens on its root, so a redrawn one gets a root of its own.
  _fresh(host) { host.replaceChildren(); return document.createElement('div'); }

  _logHtml({ atMs, code, userId, data }) {
    const outcome = this.task.work.outcomes.find((entry) => entry.id === data?.outcome)?.label ?? '';
    const name = data?.name ?? '';
    return `<li>${userId ? avatarHtml(name) : `<span class="fb-course-ico">${icon(code === 'unassigned' || code.startsWith('escalat') ? 'alert' : 'check')}</span>`}<span class="fb-own-text"><b>${escapeHtml(t(`log.${code}`, { ...data, outcome }))}</b><small>${escapeHtml([name, moment(atMs)].filter(Boolean).join(', '))}</small></span></li>`;
  }

  async _act(name, anchor) {
    const { instanceId, userTaskId } = this;
    if (name === 'assign') {
      openAssign({ instanceId, userTaskId, name: this.task.name, list: this.task.work.assignable, anchor, onDone: (task) => this._accept(task) });
      return;
    }
    const kind = { take: 'processTaskTakeRequest', release: 'processTaskReleaseRequest' }[name];
    if (!kind) return;
    try { this._accept((await ApiBinary.one(kind, processCommand()({ instanceId, userTaskId }))).task); } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); await this._refresh(); }
  }

  _accept(task) {
    this.task = task;
    if (this.win.isConnected) this.draw();
    this.onChanged();
  }

  async _refresh() {
    try {
      const [{ task }, { instance }] = await Promise.all([this._read(), this._instance()]);
      this.revision = instance.revision;
      this._accept(task);
    } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); }
  }

  async _send(outputs) {
    // Somebody else may have moved the case on in another task meanwhile, which does not touch this one.
    this.revision = (await this._instance()).instance.revision;
    await ApiBinary.one('processUserTaskCompleteRequest', this.complete({ instanceId: this.instanceId, userTaskId: this.userTaskId, expectedRevision: this.revision, outputs, approved: null }));
    this.win.close(true);
    TfToast.show({ tone: 'success', message: t('sent') });
    this.onChanged();
  }
}

/** Opens the task of a case for the person who looks at it. */
export async function openTask({ instanceId, userTaskId, anchor = null, onChanged = () => {} }) {
  try { await new TaskWindow({ instanceId, userTaskId, onChanged }).open(anchor); } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); }
}
