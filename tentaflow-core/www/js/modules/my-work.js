// ===== File: my-work.js - everything in processes that waits for the person who is logged in =====
//
// A task about an application's record opens the same page of the record the application shows, so nobody needs the
// application itself to do their part. A task with a form of its own opens in a window.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { TfToast } from '/js/components/tf-toast.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { icon } from '/js/lib/workspace.js';
import { openTask } from '/js/modules/flows-builder/case-work.js';
import { openProcessInstance } from '/js/modules/flows-builder/process-monitor.js';
import { avatarHtml, taskErrorText } from '/js/modules/flows-builder/task-form.js';
import { shellHtml } from '/js/modules/process-records/index.js';
import { RecordPage } from '/js/modules/process-records/record.js';
import { duePill, moment, t } from '/js/modules/process-records/support.js';
import '/js/components/tf-searchbox.js';
import '/js/components/tf-spinner.js';

const PAGE = 100;
const POLL_MS = 10000;

const title = (task) => task.recordTitle || task.name;
const about = (task) => [task.recordTitle && task.name, task.definitionName, task.starterName].filter(Boolean).join(', ');

class MyWork {
  constructor(root) {
    Object.assign(this, { root, tasks: null, search: '' });
    this.tools = root.querySelector('[data-role="tools"]');
    this.body = root.querySelector('[data-role="body"]');
    this.stop = new AbortController();
    const on = { signal: this.stop.signal };
    root.addEventListener('click', (event) => {
      const row = event.target.closest('[data-act="task"]');
      if (row && !this.record) this.open(this.tasks.find((task) => task.userTaskId === row.dataset.id), row);
    }, on);
    root.addEventListener('search', (event) => { if (!this.record) { this.search = event.detail.value.trim().toLocaleLowerCase(); this.draw(); } }, on);
    window.addEventListener('tf:process-task', () => this.load(), on);
    this.timer = setInterval(() => { if (!document.hidden && !this.record) this.load(); }, POLL_MS);
    this.drawTools();
    this.body.innerHTML = '<div class="os-empty"><tf-spinner></tf-spinner></div>';
  }

  destroy() {
    clearInterval(this.timer);
    this.stop.abort();
    this.record?.destroy();
    this.gone = true;
  }

  async load() {
    const asked = (this.asked = (this.asked ?? 0) + 1);
    try {
      const tasks = [];
      for (let total = 1; tasks.length < total;) {
        const page = await ApiBinary.one('processTaskListRequest', { scope: 'Mine', offset: tasks.length, limit: PAGE });
        if (!page.tasks.length) break;
        tasks.push(...page.tasks);
        ({ total } = page);
      }
      if (this.gone || asked !== this.asked) return;
      const changed = JSON.stringify(tasks) !== JSON.stringify(this.tasks);
      if (changed && this.tasks) window.dispatchEvent(new CustomEvent('tf:nav-counts-stale'));
      this.tasks = tasks;
      if (changed && !this.record) this.draw();
    } catch (error) {
      if (this.gone || asked !== this.asked || this.record) return;
      if (this.tasks) TfToast.show({ tone: 'danger', message: taskErrorText(error) });
      else this.body.innerHTML = `<div class="os-empty">${icon('alert')}<b>${escapeHtml(t('not_loaded'))}</b><p>${escapeHtml(taskErrorText(error))}</p></div>`;
    }
  }

  drawTools() {
    this.tools.innerHTML = `<b class="fb-list-title">${escapeHtml(I18n.t('bpmn.my_work'))}</b><span class="tf-toolbar-spacer"></span><tf-searchbox class="os-search" placeholder="${escapeAttr(t('search'))}" value="${escapeAttr(this.search)}"></tf-searchbox>`;
  }

  draw() {
    if (!this.tasks) return;
    const { scrollTop } = this.body;
    const found = this.tasks.filter((task) => !this.search || `${title(task)} ${about(task)}`.toLocaleLowerCase().includes(this.search));
    if (!found.length) {
      this.body.innerHTML = `<div class="os-empty">${icon('check-circle')}<b>${escapeHtml(this.tasks.length ? t('empty_filter') : I18n.t('bpmn.my_work_empty'))}</b>${this.tasks.length ? '' : `<p>${escapeHtml(I18n.t('bpmn.my_work_hint'))}</p>`}</div>`;
      return;
    }
    const card = (sprite, label, tasks) => (tasks.length ? `<section class="pr-box"><div class="os-section pr-sect">${icon(sprite)}<span>${escapeHtml(label)}</span><em>${tasks.length}</em></div>${tasks.map((task) => this.rowHtml(task)).join('')}</section>` : '');
    this.body.innerHTML = `<div class="pr-list">${card('alert', I18n.t('human_task.late'), found.filter((task) => task.overdue))}${card('inbox', t('waits_for_you'), found.filter((task) => !task.overdue))}</div>`;
    this.body.scrollTop = scrollTop;
  }

  rowHtml(task) {
    const who = task.takenBy ? `${avatarHtml(task.takenBy)}<span>${escapeHtml(task.takenBy)}</span>` : task.upForGrabs ? `<i>${escapeHtml(I18n.t('bpmn.task_free'))}</i>` : `<span>${escapeHtml(t('you'))}</span>`;
    return `<tf-button variant="ghost" class="pr-row pr-list-row pr-work-row" data-act="task" data-id="${escapeAttr(task.userTaskId)}"><span class="fb-own-text"><b>${escapeHtml(title(task))}</b><small>${escapeHtml(about(task))}</small></span>
      <span class="pr-who">${who}</span><span class="pr-due">${task.dueAtMs ? duePill(task.dueAtMs) : `<small>${escapeHtml(moment(task.createdAtMs))}</small>`}</span></tf-button>`;
  }

  open(task, anchor) {
    const changed = () => this.load();
    if (task.record) this.openRecord(task);
    // A task without settings of its own is answered in the window of its case.
    else if (task.kind === 'Work' && task.hasForm) openTask({ instanceId: task.instanceId, userTaskId: task.userTaskId, anchor, onChanged: changed });
    else openProcessInstance(task.instanceId);
  }

  openRecord({ instanceId, userTaskId }) {
    this.tools.replaceChildren();
    this.body.replaceChildren();
    Router.replaceParams({ case: instanceId, task: userTaskId });
    this.record = new RecordPage(this.root, { target: { instanceId, userTaskId }, backLabel: I18n.t('bpmn.my_work'), onBack: () => this.back(), onChanged: () => this.load() });
  }

  back() {
    this.record.destroy();
    this.record = null;
    this.root.dataset.panel = 'closed';
    this.root.querySelector('[data-role="panel"]').replaceChildren();
    Router.replaceParams(null);
    this.drawTools();
    this.draw();
    this.load();
  }
}

let screen = null;

export default {
  get title() { return I18n.t('bpmn.my_work'); },

  render: shellHtml,

  async mount(params) {
    screen = new MyWork(document.querySelector('#main .pr-shell'));
    if (params?.task) screen.openRecord({ instanceId: params.case, userTaskId: params.task });
    await screen.load();
  },

  unmount() { screen?.destroy(); screen = null; },
};
