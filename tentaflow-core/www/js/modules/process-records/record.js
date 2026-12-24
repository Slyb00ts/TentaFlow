// ===== File: process-records/record.js - one record of an application: its steps, the task of the reader, its data, talk, files and history =====
//
// What is shown and what may be changed is decided by the server from the process of the record; this page only draws it.
// It stands in the application and in "My work" alike: `target` names the record or one task of its case.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { button, icon } from '/js/lib/workspace.js';
import { processCommand } from '/js/modules/flows-builder/bpmn.js';
import { openAssign } from '/js/modules/flows-builder/case-work.js';
import { openMenu } from '/js/modules/flows-builder/menus.js';
import { formHtml, hint, onPanelTab, properties, row, textArea } from '/js/modules/flows-builder/panel.js';
import { TaskForm, avatarHtml, hasValue, peopleOptions, personHtml, taskErrorText, valueText } from '/js/modules/flows-builder/task-form.js';
import { openEdit } from '/js/modules/process-records/edit.js';
import { dayText, daysTo, duePill, fieldSupport, fileRow, moment, openFile, pill, shortName, stageOf, stagePill, t } from '/js/modules/process-records/support.js';
import '/js/components/tf-spinner.js';
import { serverText } from '/js/protocol/server-words.js';

const POLL_MS = 5000;
const STATUS_TONE = { Halted: 'bad', Completed: 'ok', Cancelled: '' };
const PANEL_BESIDE = '(min-width: 1361px)';
const outcomeOf = (task, person) => task.work.outcomes.find((outcome) => outcome.id === person.outcome)?.label;

export class RecordPage {
  /**
   * `root` is the shell of the screen; `onBack` leaves the page, `backLabel` says where to. `onChanged` hears of every
   * change made here, `onGone` of a record its reader may no longer see.
   */
  constructor(root, { target, backLabel, onBack, onChanged = () => {}, onGone = onBack }) {
    Object.assign(this, { root, target, backLabel, onBack, onChanged, onGone, view: null, people: null, tab: 'files', forms: new Map(), commands: new Map(), comment: '' });
    this.body = root.querySelector('[data-role="body"]');
    this.tools = root.querySelector('[data-role="tools"]');
    this.panel = root.querySelector('[data-role="panel"]');
    this.stop = new AbortController();
    const on = { signal: this.stop.signal };
    root.addEventListener('click', (event) => {
      const act = event.target.closest('[data-act]');
      if (act && root.contains(act) && !act.hasAttribute('disabled')) this._act(act.dataset.act, act.dataset.id ?? '', act);
    }, on);
    root.addEventListener('input', (event) => { if (event.target.closest('[data-role="comment"]')) this.comment = event.target.closest('tf-input').value; }, on);
    root.addEventListener('keydown', (event) => { if (event.key === 'Enter' && event.target.closest('[data-role="comment"]')) this._act('comment-add'); }, on);
    root.addEventListener('change', (event) => {
      const input = event.target.closest('tf-file-input[data-field]');
      if (input && event.detail?.files?.length) this._addFiles(input, event.detail.files);
    }, on);
    root.dataset.panel = 'closed';
    this.load();
    this.timer = setInterval(() => { if (!document.hidden && this.view && !this.busy) this.load(); }, POLL_MS);
  }

  destroy() {
    clearInterval(this.timer);
    this.stop.abort();
    this.gone = true;
  }

  async load() {
    if (this.loading) return;
    this.loading = true;
    try {
      this.people ??= await peopleOptions();
      const { record, notModified } = await ApiBinary.one('processRecordGetRequest', { locale: I18n.getLanguage(), target: this.target, ifRevision: this.view?.revision });
      if (!notModified) this.accept(record);
    } catch (error) {
      if (this.gone) return;
      if (!this.view || /record_missing/.test(serverText(error))) this._lost(error);
    } finally { this.loading = false; }
  }

  _lost(error) {
    if (this.view) { TfToast.show({ tone: 'info', message: taskErrorText(error) }); this.onGone(); return; }
    this.tools.innerHTML = this._backHtml();
    this.body.innerHTML = `<div class="os-empty">${icon('lock')}<b>${escapeHtml(t('missing'))}</b><p>${escapeHtml(taskErrorText(error))}</p></div>`;
  }

  /** The record as the server has it now; without one its reader has no more business here. */
  accept(record) {
    if (this.gone) return;
    if (!record) { this.onGone(); return; }
    const first = !this.view;
    this.view = record;
    // A record is asked for by its own name from now on, so it stays open when the task that led here ends.
    if (record.full) this.target = { record: record.record };
    this.support = fieldSupport(record.form, record.names);
    if (first && window.matchMedia(PANEL_BESIDE).matches && (this._files().length || record.log.length)) this.root.dataset.panel = 'open';
    this.draw();
    if (first) this.body.scrollTop = 0;
  }

  _backHtml() { return button('back', this.backLabel, { icon: 'chevron-left', variant: 'ghost', cls: 'pr-back', narrow: true }); }

  draw() {
    const { view } = this;
    const active = this.root.contains(document.activeElement) && document.activeElement.closest?.('[data-role="comment"]');
    const hasPanel = this._files().length || view.log.length;
    this.tools.innerHTML = `${this._backHtml()}${view.status === 'Cancelled' && !stageOf(view.form, view.stage)?.closed ? '' : stagePill(view.form, view.stage)}${view.status in STATUS_TONE ? pill(t(`status_${view.status}`), STATUS_TONE[view.status]) : ''}<span class="tf-toolbar-spacer"></span>
      ${hasPanel ? button('panel', t(this._files().length ? 'tab_files' : 'tab_log'), { icon: 'folder', variant: 'ghost', narrow: true, cls: 'pr-materials' }) : ''}${view.actions.length ? button('more', I18n.t('bpmn.more_actions'), { icon: 'more', variant: 'ghost', only: 'icon', menu: true }) : ''}`;
    const { scrollTop } = this.body;
    this.body.innerHTML = `<div class="pr-page">${this._headHtml()}${this._stepsHtml()}${this._stateHtml()}<div data-role="tasks" class="pr-stack"></div>${view.waiting.map((task) => this._waitingHtml(task)).join('')}${this._laterHtml()}${this._dataHtml()}</div>`;
    this._drawTasks();
    this._drawPanel();
    this.body.scrollTop = scrollTop;
    if (active) this.body.querySelector('[data-role="comment"] input')?.focus({ preventScroll: true });
    const path = this.body.querySelector('.pr-path');
    const now = path?.querySelector('.is-current') ?? path?.querySelector('li:last-child');
    if (now && path.scrollWidth > path.clientWidth) path.scrollLeft = now.offsetLeft - path.offsetLeft - (path.clientWidth - now.offsetWidth) / 2;
  }

  _headHtml() {
    const { view } = this;
    const date = view.form.columns.map((id) => this._value(id)).find((entry) => entry?.field.kind === 'Date' && hasValue(entry.value));
    const kinds = view.form.create.map((id) => this._value(id)).filter((entry) => entry?.field.kind === 'Choice' && hasValue(entry.value)).map(({ field, value }) => valueText(field, value, this.people, this.support));
    const left = date ? daysTo(date.value) : 0;
    const near = view.status === 'Running' && left <= 7;
    return `<header class="pr-head"><div><h1>${escapeHtml(view.title)}</h1><p>${escapeHtml([view.subtitle, ...kinds].filter(Boolean).join(', ') || t('author', { name: view.author.displayName }))}</p></div>
      ${date ? `<div class="pr-date${near ? ' is-near' : ''}"><small>${escapeHtml(date.field.name)}</small><b>${escapeHtml(dayText(date.value))}</b><span>${escapeHtml(left === 0 ? t('today') : t(left > 0 ? 'in_days' : 'days_ago', { count: Math.abs(left) }))}</span></div>` : ''}</header>`;
  }

  _value(id) {
    for (const section of this._sections()) for (const entry of section.fields) if (entry.field.id === id) return entry;
    return null;
  }

  /** The sections the reader sees: those of the record and those a task of the reader opens. */
  _sections() {
    const { view } = this;
    const known = new Set(view.sections.map((section) => section.id));
    const opened = view.tasks.flatMap((task) => task.work?.sections ?? []).filter((id) => !known.has(id));
    const seen = new Map(view.tasks.flatMap((task) => task.work?.sees ?? []).map((entry) => [entry.field.id, entry]));
    return [...view.sections, ...view.form.sections.filter((section) => opened.includes(section.id)).map((section) => ({
      ...section, fields: view.form.fields.filter((field) => field.section === section.id && seen.has(field.id)).map((field) => ({ field, value: seen.get(field.id).value, editable: false })),
    }))];
  }

  _files() { return this._sections().flatMap((section) => section.fields.filter(({ field, value, editable }) => field.kind === 'Files' && (editable || hasValue(value)))); }

  _stepsHtml() {
    const { steps, status } = this.view;
    // A case closed before its first answer has no way behind it to show.
    if (!steps.length || (status === 'Cancelled' && !steps.some((step) => step.state === 'Done'))) return '';
    const mark = { Done: 'check', Current: 'play', Ahead: '' };
    const who = ({ state, people }) => (people.length ? `${people.slice(0, 2).map((person) => avatarHtml(person.displayName).replace('size="sm"', 'size="xs"')).join('')}<span>${escapeHtml(people.length > 1 ? t('people', { count: people.length }) : shortName(people[0].displayName))}</span>` : state === 'Ahead' && this.view.status === 'Running' ? `<span>${escapeHtml(t('step_later'))}</span>` : '');
    return `<ol class="pr-path" aria-label="${escapeAttr(t('steps'))}">${steps.map((step) => `<li class="is-${step.state.toLowerCase()}" title="${escapeAttr([step.name, ...step.people.map((person) => person.displayName)].join(', '))}"${step.state === 'Current' ? ' aria-current="step"' : ''}><span class="pr-dot">${mark[step.state] ? icon(mark[step.state]) : ''}</span><b>${escapeHtml(step.name)}</b><small>${who(step)}</small></li>`).join('')}</ol>`;
  }

  _actionName(id) { return this.view.form.actions.find((action) => action.id === id)?.name ?? id; }

  /** What there is to say when nobody has a task: not started, stopped, ended. */
  _stateHtml() {
    const { view } = this;
    const stage = stageOf(view.form, view.stage);
    // How it ended is what the closing stage says; a record closed by a button tells which one it was, who used it and why.
    const lost = stage?.closed && ['bad', 'muted'].includes(stage.tone);
    const closing = view.status === 'Cancelled' ? view.log.findLast((entry) => entry.code === 'action') : null;
    const card = (sprite, title, text, action = '', note = '') => `<section class="pr-box pr-state is-${view.status.toLowerCase()}${lost ? ' is-lost' : ''}">${icon(sprite)}<div><h2>${escapeHtml(title)}</h2><p>${escapeHtml(text)}</p>${note ? `<q>${escapeHtml(note)}</q>` : ''}</div>${action}</section>`;
    if (view.status === 'Ready') return card('play', t('ready_title'), t('ready_text', { process: view.processName ?? view.form.bound?.name ?? '' }), view.canStart ? button('start', t('start'), { icon: 'play', variant: 'primary' }) : '');
    if (view.status === 'Halted') return card('alert', t('halted_title'), t('halted_text'));
    if (view.status === 'Completed') return card(lost ? 'close' : 'check-circle', stage?.closed ? stage.name : t('completed_title'), t('completed_text', { time: moment(view.updatedAtMs) }));
    if (view.status === 'Cancelled') return card(stage?.closed ? 'close' : 'lock', stage?.closed ? stage.name : t('cancelled_title'), closing ? `${this._actionName(closing.data.action)}: ${[closing.name, moment(closing.atMs)].filter(Boolean).join(', ')}` : t('completed_text', { time: moment(view.updatedAtMs) }), '', closing?.data.note);
    return '';
  }

  _drawTasks() {
    const host = this.body.querySelector('[data-role="tasks"]');
    const kept = this.forms;
    this.forms = new Map();
    const shown = new Set(this._sections().flatMap((section) => section.fields.map(({ field }) => field.id)));
    for (const task of this.view.tasks) {
      const { work } = task;
      const card = document.createElement('section');
      card.className = `pr-box pr-task${task.canComplete ? ' is-mine' : ''}`;
      const others = work.people.filter((person) => person.state !== 'Released');
      const canTake = work.canTake && others.filter((person) => person.state !== 'Done').length > 1;
      card.innerHTML = `<header class="pr-card-head"><h2>${escapeHtml(task.name)}</h2>${duePill(work.dueAtMs)}</header>
        ${others.length > 1 ? `<div class="pr-people">${others.map((person) => personHtml(person.name, this._personState(task, person))).join('')}</div>` : ''}
        <div data-role="form"></div>
        ${canTake || work.canRelease || work.canAssign ? `<div class="os-actions pr-side">${canTake ? button('take', I18n.t('human_task.take'), { id: task.userTaskId, icon: 'check' }) : ''}${work.canRelease ? button('release', I18n.t('human_task.release'), { id: task.userTaskId, icon: 'undo' }) : ''}${work.canAssign ? button('assign', t('assign_other'), { id: task.userTaskId, icon: 'user-plus' }) : ''}</div>` : ''}`;
      host.append(card);
      const form = card.querySelector('[data-role="form"]');
      if (!task.canComplete) { form.innerHTML = hint(I18n.t(work.unassigned ? 'human_task.waits_for_person' : 'human_task.not_yours')); continue; }
      window.dispatchEvent(new CustomEvent('tf:process-task-opened', { detail: { userTaskId: task.userTaskId } }));
      const sees = work.sees.filter(({ field }) => !shown.has(field.id));
      this.forms.set(task.userTaskId, new TaskForm(form, { task: { ...work, sees }, people: this.people, support: this.support, kept: kept.get(task.userTaskId), send: (outputs) => this._complete(task, outputs) }));
    }
  }

  _personState(task, person) {
    return [this.view.positions[person.userId], person.state === 'Done' && outcomeOf(task, person), person.state === 'Working' && I18n.t('human_task.state_working'), person.escalated && I18n.t('human_task.state_escalated')].filter(Boolean).join(', ');
  }

  _waitingHtml(task) {
    const { work } = task;
    const people = work.people.filter((person) => person.state !== 'Released');
    const done = people.filter((person) => person.state === 'Done').length;
    const mine = this.view.sections.flatMap((section) => section.fields.filter((entry) => entry.editable).map((entry) => entry.field.name));
    return `<section class="pr-box pr-task"><header class="pr-card-head"><h2>${escapeHtml(task.name)}</h2>${duePill(work.dueAtMs)}</header>
      ${work.unassigned ? `<div class="pr-line is-warn">${icon('alert')}<span>${escapeHtml(I18n.t('human_task.nobody_queue_hint'))}</span></div>` : `<div class="pr-people">${people.map((person) => personHtml(person.name, this._personState(task, person))).join('')}</div>`}
      ${mine.length ? `<div class="pr-line">${icon('edit')}<span>${escapeHtml(t('still_yours', { names: mine.join(', ') }))}</span></div>` : ''}
      ${done && done < people.length ? `<div class="pr-line">${icon('check')}<span>${escapeHtml(t('part_done', { count: done, all: people.length }))}</span></div>` : ''}
      ${this.view.full ? `<div class="os-actions pr-side">${work.unassigned ? '' : button('remind', t('remind'), { id: task.userTaskId, icon: 'bell' })}${work.canAssign ? button('assign', t('assign_other'), { id: task.userTaskId, icon: 'user-plus' }) : ''}</div>` : ''}</section>`;
  }

  _laterHtml() {
    return this.view.later.length ? `<div class="pr-later">${this.view.later.map(({ section, icon: sprite, step }) => `<div>${icon(sprite || 'layers')}<span><b>${escapeHtml(section)}</b> ${escapeHtml(t('later', { step }))}</span></div>`).join('')}</div>` : '';
  }

  _dataHtml() {
    const sections = this._sections();
    const talk = sections.find((section) => section.comments);
    const rest = sections.filter((section) => section !== talk && section.fields.some(({ value, editable, field }) => editable || (hasValue(value) && field.kind !== 'Files')));
    return `<div class="pr-data">${talk || this.view.canComment ? this._talkHtml(talk) : ''}${rest.map((section) => this._sectionHtml(section)).join('')}</div>`;
  }

  _title(section, sprite, name) {
    return `<div class="os-section pr-sect">${icon(sprite)}<span>${escapeHtml(name)}</span>${section?.fields.some((entry) => entry.editable) ? button('edit', t('change'), { id: section.id, variant: 'link' }) : ''}</div>`;
  }

  _sectionHtml(section) {
    const filled = section.fields.filter(({ value, field }) => hasValue(value) && field.kind !== 'Files');
    return `<section class="pr-box">${this._title(section, section.icon || 'layers', section.name)}${filled.length ? properties(filled.map(({ field, value }) => [field.name, escapeHtml(valueText(field, value, this.people, this.support))])) : hint(t('section_empty'))}</section>`;
  }

  /** What is going on now: the next step on top, then what people write. */
  _talkHtml(section) {
    const { view } = this;
    const [next, ...rest] = section?.fields ?? [];
    const small = rest.filter(({ value, field }) => hasValue(value) && field.kind !== 'Files').map(({ field, value }) => valueText(field, value, this.people, this.support)).join(', ');
    return `<section class="pr-box pr-wide">${this._title(section, section?.icon || 'activity', section?.name ?? t('talk'))}
      ${next ? `<div class="pr-next">${icon('arrow-right')}<span class="fb-own-text"><b>${escapeHtml(hasValue(next.value) ? valueText(next.field, next.value, this.people, this.support) : t('no_next', { field: next.field.name }))}</b>${small ? `<small>${escapeHtml(small)}</small>` : ''}</span></div>` : ''}
      ${view.comments.map((comment) => `<div class="pr-comment">${avatarHtml(comment.name)}<span class="fb-own-text"><b>${escapeHtml(comment.name)}<small>${escapeHtml(moment(comment.atMs))}</small></b><span>${escapeHtml(comment.text)}</span></span>${comment.own && view.canComment ? button('comment-remove', t('comment_remove'), { id: comment.commentId, icon: 'trash', variant: 'ghost', only: 'icon' }) : ''}</div>`).join('')}
      ${view.canComment ? `<div class="pr-say" data-role="comment"><tf-input value="${escapeAttr(this.comment)}" placeholder="${escapeAttr(t('comment_add'))}" aria-label="${escapeAttr(t('comment_add'))}"></tf-input>${button('comment-add', t('comment_send'), { icon: 'send', variant: 'ghost', only: 'icon' })}</div>` : ''}</section>`;
  }

  _drawPanel() {
    const { view } = this;
    const files = this._files();
    const count = files.reduce((sum, { value }) => sum + (value?.length ?? 0), 0);
    if (!files.length && this.tab === 'files') this.tab = 'log';
    const tabs = [files.length && ['files', t('tab_files'), count], view.log.length && ['log', t('tab_log'), 0]].filter(Boolean);
    this.panel.innerHTML = `<header><div class="os-panel-bar"><span class="os-panel-type">${icon(view.form.icon || 'folder')}<span>${escapeHtml(view.form.name)}</span></span><span class="tf-toolbar-spacer"></span>${button('panel', t('panel_close'), { variant: 'ghost', icon: 'panel-right', only: 'icon' })}</div><h2>${escapeHtml(t('materials'))}</h2>
      ${tabs.length > 1 ? `<tf-tabs class="os-panel-tabs" variant="underline" value="${this.tab}" aria-label="${escapeAttr(t('materials'))}">${tabs.map(([id, label, n]) => `<tf-tab id="${id}" label="${escapeAttr(label)}"${n ? ` count="${n}"` : ''}></tf-tab>`).join('')}</tf-tabs>` : ''}</header><div class="os-panel-body" data-role="panel-body"></div>`;
    const body = this.panel.querySelector('[data-role="panel-body"]');
    const open = (tab) => { this.tab = tab; body.innerHTML = tab === 'files' ? files.map((entry) => this._filesHtml(entry)).join('') : this._logHtml(); };
    onPanelTab(this.panel, open);
    open(this.tab);
  }

  _filesHtml({ field, value, editable }) {
    const origin = (file) => this.view.files.find((entry) => entry.id === file.id);
    return `<section class="pr-files"><div class="os-section pr-sect">${icon('folder')}<span>${escapeHtml(field.name)}</span>${value?.length ? `<em>${value.length}</em>` : ''}${editable ? `<tf-file-input data-field="${escapeAttr(field.id)}" multiple label="${escapeAttr(I18n.t('common.add'))}"></tf-file-input>` : ''}</div>${(value ?? []).map((file) => fileRow(file, origin(file))).join('')}${value?.length ? '' : hint(t('files_none'))}</section>`;
  }

  _logHtml() {
    const { view } = this;
    const text = ({ code, data }) => {
      const spec = (id) => view.form.fields.find((field) => field.id === id)?.name ?? id;
      if (code === 'edited') return t('log_edited', { names: data.fields.map(spec).join(', ') });
      if (code === 'stage') return t('log_stage', { stage: view.form.stages.find((stage) => stage.id === data.stage)?.name ?? data.stage });
      if (code === 'action') return this._actionName(data.action);
      return t(`log_${code}`, data);
    };
    return `<section class="fb-course pr-log"><ol>${[...view.log].reverse().map((entry) => `<li>${entry.name ? avatarHtml(entry.name) : `<span class="fb-course-ico">${icon(entry.code === 'halted' ? 'alert' : 'zap')}</span>`}<span class="fb-own-text"><b>${escapeHtml(text(entry))}</b><small>${escapeHtml([entry.name ?? t('log_auto'), moment(entry.atMs)].join(', '))}</small>${entry.data?.note ? `<q>${escapeHtml(entry.data.note)}</q>` : ''}</span></li>`).join('')}</ol></section>`;
  }

  /** The same command goes under the same id when it is sent again. */
  _command(name, values) {
    if (!this.commands.has(name)) this.commands.set(name, processCommand());
    return this.commands.get(name)(values);
  }

  async _send(kind, values, said = '') {
    this.busy = true;
    try {
      const { record } = await ApiBinary.one(kind, { locale: I18n.getLanguage(), ...values });
      this.accept(record);
      if (said) TfToast.show({ tone: 'success', message: said });
      this.onChanged();
      return true;
    } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error, this.view?.form.fields) }); return false; } finally { this.busy = false; }
  }

  async _complete(task, outputs) {
    const { userTaskId } = task;
    this.busy = true;
    try {
      const { record } = await ApiBinary.one('processRecordTaskCompleteRequest', this._command(`complete:${userTaskId}`, { locale: I18n.getLanguage(), instanceId: this.view.instanceId, userTaskId, outputs }));
      TfToast.show({ tone: 'success', message: I18n.t('human_task.sent') });
      this.forms.delete(userTaskId);
      this.accept(record);
      this.onChanged();
    } finally { this.busy = false; }
  }

  async _addFiles(input, files) {
    const id = input.dataset.field;
    const label = input.getAttribute('label');
    input.setAttribute('disabled', '');
    input.setAttribute('label', I18n.t('human_task.files_sending'));
    try {
      const added = [];
      for (const file of files) added.push(await this.support.upload(file));
      await this._send('processRecordEditRequest', { record: this.view.record, values: { [id]: [...this._value(id).value ?? [], ...added] } }, t('files_added', { count: added.length }));
    } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); } finally { input.setAttribute('label', label); input.removeAttribute('disabled'); }
  }

  async _act(name, id, anchor) {
    const { view } = this;
    if (name === 'back') { this.onBack(); return; }
    if (name === 'panel') { this.root.dataset.panel = this.root.dataset.panel === 'open' ? 'closed' : 'open'; return; }
    if (!view) return;
    const task = () => [...view.tasks, ...view.waiting].find((entry) => entry.userTaskId === id);
    if (name === 'file') openFile(this.target, id, anchor);
    if (name === 'edit') openEdit({ view, section: view.sections.find((section) => section.id === id), people: this.people, support: this.support, anchor, onDone: (record) => { this.accept(record); this.onChanged(); } });
    if (name === 'more') openMenu(anchor, view.form.actions.filter((action) => view.actions.includes(action.id)).map((action) => ({ icon: action.icon || 'close', label: action.name, run: () => this._askAction(action, anchor) })));
    if (name === 'start') await this._send('processRecordStartRequest', this._command('start', { record: view.record }), t('started'));
    if (name === 'remind') await this._send('processRecordRemindRequest', { record: view.record, userTaskId: id }, t('reminded'));
    if (name === 'comment-add' && this.comment.trim()) { const text = this.comment.trim(); this.comment = ''; if (!await this._send('processRecordCommentAddRequest', { target: this.target, text })) this.comment = text; }
    if (name === 'comment-remove') await this._send('processRecordCommentRemoveRequest', { target: this.target, commentId: id });
    if (name === 'assign') openAssign({ instanceId: view.instanceId, userTaskId: id, name: task().name, list: task().work.assignable, anchor, onDone: () => { this.load(); this.onChanged(); } });
    if (name === 'take' || name === 'release') {
      try {
        await ApiBinary.one(name === 'take' ? 'processTaskTakeRequest' : 'processTaskReleaseRequest', this._command(`${name}:${id}`, { instanceId: view.instanceId, userTaskId: id }));
        // Taking the same task again later is a new decision, not this one sent twice.
        this.commands.delete(`${name}:${id}`);
        await this.load();
        this.onChanged();
      } catch (error) { TfToast.show({ tone: 'danger', message: taskErrorText(error) }); }
    }
  }

  /** A button of the form that ends the case; why is asked for, not demanded. */
  _askAction(action, anchor) {
    const { view } = this;
    const section = document.createElement('div');
    section.innerHTML = formHtml([row(I18n.t('human_task.note'), textArea('note', '', I18n.t('human_task.note'), { rows: 3 }))]);
    openFormWindow({ title: action.name, icon: action.icon || 'close', subject: view.title, note: { tone: 'warning', text: t('action_note') }, width: 460, cls: 'os-window pr-window', sections: [section], anchor, submitLabel: action.name, submitIcon: null, cancelVariant: 'secondary', submitVariant: 'danger',
      collect: () => section.querySelector('[data-k="note"]').value.trim(), errorMessage: taskErrorText,
      onSubmit: async (note) => {
        const { record } = await ApiBinary.one('processRecordActionRequest', this._command(`action:${action.id}`, { locale: I18n.getLanguage(), record: view.record, actionId: action.id, note }));
        this.accept(record);
        this.onChanged();
        return { message: t('action_done') };
      } });
  }
}
