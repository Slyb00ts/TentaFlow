// =============================================================================
// Plik: modules/flows.js
// Opis: Listy Flow Buildera w ramie edytora: przeplywy, procesy BPMN ze
//       sprawami i zadaniami, polityki SLA. Edytor to flows-builder.js.
// =============================================================================

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { setRowsIfChanged } from '/js/lib/dom-patch.js';
import { button, icon } from '/js/lib/workspace.js';
import { BuilderFrame, SECTIONS, frameHtml, sideRow } from '/js/modules/flows-builder/frame.js';
import { archiveProcess, assignPolicy, deleteFlow, downloadFlow, importFlow, importProcess, newFlow, newProcess, openFlow, openFlowRuns, openProcess, readProcesses, restoreFactoryFlow } from '/js/modules/flows-builder/builder-actions.js';
import { dueText, openAssign, openTask } from '/js/modules/flows-builder/case-work.js';
import { avatarHtml, peopleOptions } from '/js/modules/flows-builder/task-form.js';
import { exportProcess } from '/js/modules/flows-builder/process-file.js';
import { openProcessInstance, openProcessInstances } from '/js/modules/flows-builder/process-monitor.js';
import { processStatusLabel } from '/js/modules/flows-builder/bpmn.js';
import { openMenu } from '/js/modules/flows-builder/menus.js';
import { busConsumerChipStatus, busConsumerText } from '/js/modules/flows-builder/bus-consumer.js';
import { readFlowList } from '/js/modules/sla/flow-list.js';
import { paintSlaCells, slaCellHtml } from '/js/modules/sla/flow-cell.js';
import { busPolicyIdsOf, loadPolicies, policiesById, policyActions, policyRow } from '/js/modules/sla/policies-tab.js';
import { T as slaT, assignAction, deleteBlockedText, failureText, slaView } from '/js/modules/sla/model.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-select.js';
import '/js/components/tf-table.js';

// How often a list refreshes what moves by itself. The refresh writes into the cells that are
// already on screen; it never draws the table again.
const POLL_MS = 5000;
const VOLATILE_ROW_FIELDS = new Set(['slaBrief', 'busConsumer']);
const PAGE = 100;
const OPEN_STATES = ['Running', 'Waiting', 'Incident'];

const f = (key, params) => I18n.t(`flows.${key}`, params);
const p = (key, params) => I18n.t(`bpmn.${key}`, params);

/** `active`, `archived` or `draft`: the key of a flow's status label. */
const statusKey = (status) => (['active', 'archived'].includes(status) ? status : 'draft');
const chip = (text, status = 'neutral', attrs = '') => `<tf-chip variant="soft" status="${status}"${attrs}>${escapeHtml(text)}</tf-chip>`;
const state = (text, status) => chip(text, status, ' dot');
const lead = (sprite, name, sub, chips = '') => `<div class="tf-table__lead">${icon(sprite)}<div><div class="tf-table__lead-title"><b>${escapeHtml(name)}</b>${chips}</div>${sub ? `<div class="tf-table__cell-sub">${escapeHtml(sub)}</div>` : ''}</div></div>`;
const day = (ms) => escapeHtml(new Date(ms).toLocaleDateString(I18n.getLanguage(), { day: '2-digit', month: '2-digit', year: 'numeric' }));
const muted = (text) => `<span class="tf-table__muted">${escapeHtml(text)}</span>`;
const sideHead = (title, small) => `<div class="fb-side-head"><b>${escapeHtml(title)}</b><small>${escapeHtml(small)}</small></div>`;
const sideGroup = (title, rows) => (rows.length ? `${title ? `<div class="fb-side-title">${escapeHtml(title)}</div>` : ''}<div class="fb-side-list">${rows.join('')}</div>` : '');
const emptyHtml = (sprite, title, hint, action = '') => `<div class="os-empty">${icon(sprite)}<b>${escapeHtml(title)}</b><p>${escapeHtml(hint)}</p>${action}</div>`;

/**
 * The chip of a flow offered as a /v1 model: `/v1 · <model-name>`. The name keeps the case it was
 * published with.
 */
export function publishedChipHtml(flow) {
  const name = (flow.publishedModelName ?? '').trim();
  if (!name) return '';
  return `<tf-chip status="info" variant="soft" data-flow-published="${escapeAttr(flow.id)}" title="${escapeAttr(I18n.t('flow_publication.chip_title', { name }))}">/v1 · ${escapeHtml(name)}</tf-chip>`;
}

/** Draws a list as the table every section shares; `open(row)` answers a click on a row. */
function drawTable(host, { columns, rows, rowKey, actions = null, open, volatile = new Set() }) {
  const shape = columns.map(({ key }) => key).join(' ');
  let table = host.querySelector(':scope > tf-table');
  if (table?.dataset.shape !== shape) {
    host.innerHTML = `<tf-table variant="list" data-shape="${shape}">${columns.map(({ key, label, width }) => `<tf-column key="${key}" renderer="html" label="${escapeAttr(label)}"${width ? ` width="${width}"` : ''}></tf-column>`).join('')}</tf-table>`;
    table = host.firstElementChild;
    table.rowKey = rowKey;
    if (actions) table.rowActions = (row, _index, current) => {
      const group = document.createElement('div');
      group.className = 'tf-table__row-actions';
      group.innerHTML = actions(row).map(({ id, label, sprite, menu, text, variant, disabled }) => button(id, label, { icon: sprite, variant: variant ?? 'ghost', only: text ? '' : 'icon', menu, disabled })).join('');
      group.addEventListener('click', (event) => {
        const target = event.target.closest('[data-act]');
        if (target && !target.hasAttribute('disabled')) actions(current()).find(({ id }) => id === target.dataset.act).run(current(), target);
      });
      return group;
    };
    table.addEventListener('row-click', (event) => open(event.detail.row));
  }
  setRowsIfChanged(table, rows, volatile);
  return table;
}

// ---- flows -------------------------------------------------------------------------------------------------

class FlowsSection {
  constructor(screen) { this.screen = screen; this.flows = []; this.policies = new Map(); this.policyList = []; this.statuses = new Map(); this.canManagePolicies = false; }

  tools() {
    return `<b class="fb-list-title">${escapeHtml(f('section_flows'))}</b><span class="tf-toolbar-spacer"></span>
      ${this.screen.canCreate ? `${button('import', f('import_btn'), { icon: 'upload', narrow: true })}${button('new', f('new_flow_btn'), { variant: 'primary', icon: 'plus' })}` : ''}`;
  }

  side() {
    const rows = (list) => list.map((flow) => sideRow('open', flow.id, 'graph', flow.name));
    return `${sideHead(f('section_flows'), f('count_flows', { count: this.flows.length }))}${sideGroup('', [sideRow('view', '', 'list', f('all_flows'), { active: true })])}
      ${sideGroup(f('group_system'), rows(this.flows.filter((flow) => flow.isSystem)))}${sideGroup(f('group_factory'), rows(this.flows.filter((flow) => flow.isFactory && !flow.isSystem)))}${sideGroup(f('group_own'), rows(this.flows.filter((flow) => !flow.isFactory && !flow.isSystem)))}`;
  }

  async read() {
    const [{ flows }, statuses, policies] = await Promise.all([readFlowList(), this._statuses(), loadPolicies().catch(() => null)]);
    return () => {
      this.flows = flows;
      this.statuses = statuses;
      if (policies) { this.policyList = policies.policies; this.policies = policiesById(policies.policies); this.canManagePolicies = policies.canManage; }
    };
  }

  /** The state of every governed flow of the caller's organization, by flow id; empty when it cannot be read. */
  async _statuses() {
    try { return new Map(((await ApiBinary.one('slaStatusRequest', {})).statuses ?? []).map((status) => [status.flowId, status])); } catch { return new Map(); }
  }

  _row(flow) {
    // A flow that reads the bus says so when it does not: the chip names the state, the title adds the reason and the node.
    const consumer = busConsumerText(flow.busConsumer);
    const stopped = consumer && consumer.state !== 'running';
    const sla = slaView(flow, this.policies, this.statuses.get(flow.id));
    const status = statusKey((flow.status || (flow.enabled ? 'active' : 'draft')).toLowerCase());
    return { ...flow, slaKind: sla.kind, sla,
      nameHtml: lead('graph', flow.name, stopped && consumer.reason ? consumer.reason : flow.description, [
        flow.isSystem && chip(f('system_chip'), 'info', ` data-flow-system="${escapeAttr(flow.id)}"`), flow.isFactory && chip(f('factory_chip'), 'neutral', ` data-flow-factory="${escapeAttr(flow.id)}"`),
        publishedChipHtml(flow), stopped && chip(consumer.text, busConsumerChipStatus(consumer.state), ` title="${escapeAttr(consumer.detail)}" data-flow-consumer="${escapeAttr(flow.id)}"`)].filter(Boolean).join('')),
      slaHtml: slaCellHtml(flow.id, sla), statusHtml: state(f(`status_${status}`), status === 'active' ? 'ok' : status === 'archived' ? 'neutral' : 'warn'), updatedHtml: day(flow.updatedAtEpoch * 1000) };
  }

  draw(host) {
    if (!this.flows.length) {
      host.innerHTML = emptyHtml('graph', f('empty_title'), f('empty_desc'), this.screen.canCreate ? button('new', f('new_flow_btn'), { variant: 'primary', icon: 'plus' }) : '');
      return;
    }
    const rows = this.flows.map((flow) => this._row(flow));
    const table = drawTable(host, { rowKey: 'id', rows, volatile: VOLATILE_ROW_FIELDS, open: (row) => openFlow(row.id), actions: (row) => this._actions(row),
      columns: [{ key: 'nameHtml', label: f('col_flow') }, { key: 'slaHtml', label: slaT('col_sla'), width: '16%' }, { key: 'statusHtml', label: f('col_status'), width: '110px' }, { key: 'updatedHtml', label: f('col_updated'), width: '120px' }] });
    paintSlaCells(table.shadowRoot, new Map(rows.map((row) => [row.id, row.sla])));
  }

  _actions(row) {
    const assign = assignAction({ flow: row, kind: row.slaKind, canManage: this.canManagePolicies, canEditFlows: this.screen.canCreate });
    return [assign.show && !assign.disabled && { id: 'sla', label: assign.title, sprite: 'gauge', run: (flow, el) => assignPolicy(flow, this.policyList, () => this.screen.reload(), el) },
      { id: 'runs', label: f('history_title_short'), sprite: 'history', run: (flow, el) => openFlowRuns(flow, el) },
      { id: 'more', label: p('more_actions'), sprite: 'more', menu: true, run: (flow, el) => openMenu(el, this._menu(flow, el)) }].filter(Boolean);
  }

  _menu(flow, anchor) {
    const after = async (done) => { if (await done) this.screen.reload(); };
    return [{ label: f(flow.isSystem ? 'preview' : 'edit_title'), icon: flow.isSystem ? 'eye' : 'edit', run: () => openFlow(flow.id) },
      { label: I18n.t('flows_builder.download_flow'), icon: 'download', run: async () => { try { downloadFlow(flow.name, (await ApiBinary.one('flowDetailRequest', { flowId: flow.id })).graphJson); } catch (error) { this.screen.fail(error); } } },
      this.screen.canCreate && { label: I18n.t('flows_builder.copy'), icon: 'copy', run: () => newFlow({ from: flow.id, anchor }) },
      flow.isFactory && !flow.isSystem && { label: `${f('factory_restore')}…`, icon: 'restore', run: () => after(restoreFactoryFlow(flow)) },
      !flow.isSystem && !flow.isFactory && this.screen.canCreate && { separator: true },
      !flow.isSystem && !flow.isFactory && this.screen.canCreate && { label: `${f('delete_title')}…`, icon: 'trash', danger: true, run: () => after(deleteFlow(flow)) }].filter(Boolean);
  }

  acts() {
    return { new: (el) => newFlow({ anchor: el }).catch((error) => this.screen.fail(error)), import: (el) => importFlow({ anchor: el }), open: (_el, id) => openFlow(id) };
  }
}

// ---- processes, their cases and tasks -----------------------------------------------------------------------

const VIEWS = { '': { icon: 'list', title: 'all_processes' }, cases: { icon: 'activity', title: 'cases_open' }, queue: { icon: 'alert', title: 'queue' } };

class ProcessesSection {
  constructor(screen, view) { this.screen = screen; this.view = view in VIEWS ? view : ''; this.processes = []; this.queue = []; this.cases = []; this.of = ''; this.people = new Map(); }

  tools() {
    const names = new Map(this.cases.map((entry) => [entry.definitionId, entry.definitionName]));
    const only = this.view === 'cases' && names.size > 1
      ? `<tf-select class="fb-list-only" data-k="of" aria-label="${escapeAttr(p('processes'))}" value="${escapeAttr(this.of)}">${[['', p('all_processes')], ...names].map(([id, name]) => `<option value="${escapeAttr(id)}">${escapeHtml(name)}</option>`).join('')}</tf-select>` : '';
    return `<b class="fb-list-title">${escapeHtml(this.view ? p(VIEWS[this.view].title) : f('section_processes'))}</b>${only}<span class="tf-toolbar-spacer"></span>
      ${this.view === 'cases' ? button('runs', p('instances'), { icon: 'history', narrow: true }) : button('import', p('import_xml'), { icon: 'upload', narrow: true })}${this.view ? '' : button('my-work', p('my_work'), { variant: 'ghost', icon: 'inbox', narrow: true })}${button('new', p('new_process'), { variant: 'primary', icon: 'plus' })}`;
  }

  side() {
    const counts = { cases: this.cases.length, queue: this.queue.length };
    const views = Object.entries(VIEWS).filter(([id]) => id !== 'queue' || this.queue.length || this.view === 'queue');
    const rows = (archived) => this.processes.filter((entry) => entry.archived === archived).map((entry) => sideRow('open', entry.definitionId, 'workflow', entry.name));
    return `${sideHead(f('section_processes'), p('count_processes', { count: this.processes.length }))}
      ${sideGroup('', views.map(([id, { icon: sprite, title }]) => sideRow('view', id, sprite, p(title), { active: id === this.view, count: counts[id], warn: id === 'queue' })))}
      ${sideGroup(p('processes'), rows(false))}${sideGroup(p('archived_group'), rows(true))}`;
  }

  async read() {
    const open = (status) => ApiBinary.one('processInstanceListRequest', { definitionId: null, offset: 0, limit: PAGE, status, scope: 'Owned' }).then((response) => response.instances);
    const [processes, queue, people, ...cases] = await Promise.all([readProcesses(), ApiBinary.one('processTaskListRequest', { scope: 'Unassigned', offset: 0, limit: PAGE }).then((response) => response.tasks), peopleOptions(), ...OPEN_STATES.map(open)]);
    return () => Object.assign(this, { processes, queue, people: new Map(people.users.map((user) => [user.userId, user.displayName])), cases: cases.flat().sort((a, b) => b.updatedAtMs - a.updatedAtMs) });
  }

  draw(host) { ({ '': () => this._processes(host), cases: () => this._cases(host), queue: () => this._queue(host) })[this.view](); }

  _processes(host) {
    if (!this.processes.length) {
      host.innerHTML = emptyHtml('workflow', p('processes_empty'), p('private_hint'), button('new', p('new_process'), { variant: 'primary', icon: 'plus' }));
      return;
    }
    drawTable(host, { rowKey: 'definitionId', open: (row) => openProcess(row.definitionId), actions: () => this._actions(),
      rows: this.processes.map((entry) => ({ ...entry, nameHtml: lead('workflow', entry.name, entry.description),
        stateHtml: `<div class="tf-table__chips">${entry.archived ? state(p('archived'), 'neutral') : entry.publishedVersion === null ? state(p('draft'), 'neutral') : state(p('version_number', { version: entry.publishedVersion }), 'ok')}${entry.activity?.changedSincePublish && !entry.archived ? state(p('has_changes'), 'warn') : ''}</div>`,
        casesHtml: entry.activity?.openInstances ? escapeHtml(p('cases_running', { count: entry.activity.openInstances })) : muted(p('cases_none')),
        publishedHtml: entry.activity?.publishedAtMs ? day(entry.activity.publishedAtMs) : muted(p('not_published')) })),
      columns: [{ key: 'nameHtml', label: p('col_process') }, { key: 'stateHtml', label: f('col_status'), width: '22%' }, { key: 'casesHtml', label: p('col_cases'), width: '100px' }, { key: 'publishedHtml', label: p('col_published'), width: '140px' }] });
  }

  _actions() {
    return [{ id: 'cases', label: p('instances'), sprite: 'activity', run: (row) => openProcessInstances(row.definitionId) },
      { id: 'more', label: p('more_actions'), sprite: 'more', menu: true, run: (row, el) => openMenu(el, [
        { label: f(row.archived ? 'preview' : 'edit_title'), icon: row.archived ? 'eye' : 'edit', run: () => openProcess(row.definitionId) },
        { label: p('export_xml'), icon: 'download', run: () => exportProcess(row.definitionId, row.name, null).catch((error) => this.screen.fail(error)) },
        { label: I18n.t('flows_builder.copy'), icon: 'copy', run: () => newProcess({ from: row.definitionId, anchor: el }) },
        { separator: true },
        { label: `${p(row.archived ? 'unarchive' : 'archive')}…`, icon: row.archived ? 'restore' : 'package', run: async () => { try { if (await archiveProcess(row)) this.screen.reload(); } catch (error) { this.screen.fail(error); } } }]) }];
  }

  _task(entry) {
    return { ...entry, nameHtml: lead(entry.kind === 'Verification' ? 'badge-check' : entry.kind === 'Manual' ? 'check-square' : 'user', entry.name, [entry.definitionName, entry.starterName].filter(Boolean).join(', ')),
      sinceHtml: day(entry.createdAtMs), dueHtml: entry.dueAtMs ? state(dueText(entry.dueAtMs), entry.overdue ? 'err' : 'ok') : muted(p('task_no_due')) };
  }

  _open(row) {
    // A task without settings of its own is answered in the window of its case.
    if (row.kind === 'Work' && row.hasForm !== false) openTask({ instanceId: row.instanceId, userTaskId: row.userTaskId, onChanged: () => this.screen.reload() });
    else openProcessInstance(row.instanceId);
  }

  _queue(host) {
    if (!this.queue.length) { host.innerHTML = emptyHtml('check-circle', p('queue_empty'), p('queue_hint')); return; }
    drawTable(host, { rowKey: 'userTaskId', open: (row) => this._open(row), rows: this.queue.map((entry) => this._task(entry)),
      actions: () => [{ id: 'assign', label: I18n.t('human_task.assign'), sprite: 'user-plus', text: true, variant: 'primary', run: (row, el) => this._assign(row, el) },
        { id: 'rule', label: p('fix_rule'), sprite: 'edit', run: (row) => this._rule(row) }],
      columns: [{ key: 'nameHtml', label: p('col_task') }, { key: 'sinceHtml', label: p('col_since'), width: '130px' }, { key: 'dueHtml', label: p('col_due'), width: '24%' }] });
  }

  _assign(row, anchor) { openAssign({ ...row, anchor, onDone: () => this.screen.reload() }); }

  _rule(row) { Router.navigate('flow-builder', { flowId: row.definitionId, mode: 'bpmn', nodeId: row.nodeId }); }

  _cases(host) {
    if (!this.cases.length) { host.innerHTML = emptyHtml('inbox', p('cases_empty'), p('cases_empty_hint')); return; }
    if (!host.querySelector('[data-role="table"]')) host.innerHTML = '<div data-role="queue"></div><div data-role="table"></div>';
    const queue = this.queue.map((entry) => `<div class="fb-queue-row"><div><b>${escapeHtml(entry.name)}</b><small>${escapeHtml([entry.definitionName, entry.starterName].filter(Boolean).join(', '))}</small></div>
      <div class="os-actions">${button('assign', I18n.t('human_task.assign'), { id: entry.userTaskId, icon: 'user-plus', variant: 'primary' })}${button('rule', p('fix_rule'), { id: entry.userTaskId, icon: 'edit' })}</div></div>`).join('');
    const card = host.querySelector('[data-role="queue"]');
    const markup = queue && `<section class="fb-queue"><div class="os-section">${icon('alert')}${escapeHtml(p('queue'))}<span class="fb-count">${this.queue.length}</span></div>${queue}</section>`;
    if (this.queueMarkup !== markup || !card.firstChild) card.innerHTML = this.queueMarkup = markup;
    const waiting = new Set(this.queue.map((entry) => `${entry.instanceId} ${entry.nodeId}`));
    const lines = (entry, of, none) => (entry.steps?.length ? entry.steps.map((step) => `<div class="tf-table__line">${of(step) || muted(none)}</div>`).join('') : muted(none));
    drawTable(host.querySelector('[data-role="table"]'), { rowKey: 'instanceId', open: (row) => openProcessInstance(row.instanceId),
      rows: this.cases.filter((entry) => !this.of || entry.definitionId === this.of).map((entry) => ({ ...entry,
        nameHtml: lead('briefcase', entry.definitionName, [this.people.get(entry.initiatorUserId), new Date(entry.createdAtMs).toLocaleDateString(I18n.getLanguage(), { day: '2-digit', month: '2-digit' })].filter(Boolean).join(', '), entry.status === 'Incident' ? state(processStatusLabel(entry.status), 'err') : ''),
        stepHtml: lines(entry, (step) => escapeHtml(step.name), p('step_none')),
        whoHtml: lines(entry, (step) => (waiting.has(`${entry.instanceId} ${step.nodeId}`) ? state(p('queue'), 'warn') : '') || step.people.map((name) => `<span class="tf-table__person">${avatarHtml(name)}${escapeHtml(name)}</span>`).join(''), p('step_automatic')),
        dueHtml: lines(entry, (step) => (step.dueAtMs ? state(dueText(step.dueAtMs), step.dueAtMs < Date.now() ? 'err' : 'ok') : ''), p('task_no_due')) })),
      columns: [{ key: 'nameHtml', label: p('col_case') }, { key: 'stepHtml', label: p('col_step'), width: '20%' }, { key: 'whoHtml', label: p('col_who'), width: '24%' }, { key: 'dueHtml', label: p('col_due'), width: '22%' }] });
  }

  acts() {
    return { new: (el) => newProcess({ anchor: el }).catch((error) => this.screen.fail(error)), import: (el) => importProcess({ anchor: el }), open: (_el, id) => openProcess(id),
      view: (_el, id) => { this.view = id; this.screen.redraw(); }, runs: () => openProcessInstances(), 'my-work': () => Router.navigate('my-work'),
      assign: (el, id) => this._assign(this.queue.find((entry) => entry.userTaskId === id), el), rule: (_el, id) => this._rule(this.queue.find((entry) => entry.userTaskId === id)) };
  }
}

// ---- SLA policies ------------------------------------------------------------------------------------------

class PoliciesSection {
  constructor(screen) {
    this.screen = screen;
    this.response = { policies: [], canManage: false };
    this.busPolicyIds = new Set();
    this.actions = policyActions({ policies: () => this.response.policies, onChanged: () => screen.reload() });
  }

  tools() {
    return `<b class="fb-list-title">${escapeHtml(f('section_sla'))}</b><span class="tf-toolbar-spacer"></span>${this.response.canManage ? button('new', slaT('new_policy'), { variant: 'primary', icon: 'plus' }) : ''}`;
  }

  side() {
    const { policies } = this.response;
    return `${sideHead(f('section_sla'), slaT('count_policies', { count: policies.length }))}${sideGroup('', policies.map((policy) => sideRow('open', policy.id, 'gauge', policy.spec.name, { count: policy.assignedFlows })))}`;
  }

  async read() {
    const [response, flows] = await Promise.all([loadPolicies(), readFlowList().catch(() => ({ flows: [] }))]);
    return () => Object.assign(this, { response, busPolicyIds: busPolicyIdsOf(flows.flows) });
  }

  draw(host) {
    const { policies, canManage } = this.response;
    if (!policies.length) {
      host.innerHTML = emptyHtml('gauge', slaT('empty_title'), slaT(canManage ? 'empty_desc' : 'empty_readonly'), canManage ? button('new', slaT('new_policy'), { variant: 'primary', icon: 'plus' }) : '');
      return;
    }
    if (!host.querySelector('[data-role="table"]')) host.innerHTML = `<p class="os-hint fb-list-lead">${escapeHtml(slaT('info_note'))}</p><div data-role="table"></div>`;
    drawTable(host.lastElementChild, { rowKey: 'id', open: (row) => { if (canManage) this.actions.onEdit(row.id); }, actions: canManage ? (row) => this._actions(row) : null,
      rows: policies.map((policy) => ({ ...policyRow(policy, { bus: this.busPolicyIds.has(policy.id) }), nameHtml: lead('gauge', policy.spec.name, policy.spec.description) })),
      columns: [{ key: 'nameHtml', label: slaT('col_name') }, { key: 'threads', label: slaT('col_threads'), width: '17%' }, { key: 'calls', label: slaT('col_calls'), width: '19%' }, { key: 'thresholds', label: slaT('col_thresholds'), width: '15%' }, { key: 'services', label: slaT('col_services'), width: '12%' }] });
  }

  _actions(row) {
    return [{ id: 'edit', label: slaT('edit_policy'), sprite: 'edit', run: ({ id }) => this.actions.onEdit(id) },
      { id: 'delete', label: row.assignedFlows ? deleteBlockedText(row.assignedFlows) : slaT('delete_policy'), sprite: 'trash', disabled: row.assignedFlows > 0, run: ({ id }) => this.actions.onDelete(id) }];
  }

  acts() { return { new: () => this.actions.onNew(), open: (_el, id) => { if (this.response.canManage) this.actions.onEdit(id); } }; }
}

// ---- the screen --------------------------------------------------------------------------------------------

const KINDS = { flow: FlowsSection, bpmn: ProcessesSection, sla: PoliciesSection };

const FlowsScreen = {
  get title() { return f('screen_title'); },

  render({ tab = 'flow' } = {}) { return frameHtml({ section: tab in SECTIONS ? tab : 'flow', body: '<div class="fb-list" data-role="list"></div>' }); },

  async mount({ tab = 'flow', view = '', history = '' } = {}) {
    const section = tab in SECTIONS ? tab : 'flow';
    const root = document.querySelector('[data-role="shell"]');
    const screen = { root, canCreate: false, reload: () => this._load(), redraw: () => this._draw(), fail: (error) => toast(section === 'sla' ? failureText(error) : `${f('error_prefix')}: ${error.message}`, 'error') };
    this._screen = screen;
    try { screen.canCreate = ['admin', 'power_user'].includes((await ApiBinary.one('authMeRequest')).role); } catch (error) { screen.fail(error); }
    if (this._screen !== screen) return;
    // Flows are made by administrators; everybody else comes here for the processes they take part in.
    if (!screen.canCreate && section === 'flow' && !history) { Router.navigate('flows', { tab: 'bpmn' }); return; }
    screen.section = new KINDS[section](screen, view);
    const act = (name) => (el, id) => screen.section.acts()[name]?.(el, id);
    screen.frame = new BuilderFrame(root, { acts: Object.fromEntries(['new', 'import', 'open', 'view', 'my-work', 'runs', 'assign', 'rule'].map((name) => [name, act(name)])) });
    root.addEventListener('change', (event) => { if (event.target.matches('[data-k="of"]')) { screen.section.of = event.target.value; screen.redraw(); } });
    // A notice about a task means the lists of tasks are no longer those on the screen.
    screen.onTask = () => { if (section === 'bpmn') this._load({ quiet: true }); };
    window.addEventListener('tf:process-task', screen.onTask);
    screen.timer = setInterval(() => { if (!document.hidden && !document.querySelector('tf-window')) this._load({ quiet: true }); }, POLL_MS);
    await this._load();
    if (!history || section !== 'flow' || this._screen !== screen) return;
    const flow = screen.section.flows.find(({ id }) => id === history);
    if (flow) { openFlowRuns(flow); return; }
    Router.replaceParams({ tab });
    toast(I18n.t('references.unavailable.flows'), 'warning');
  },

  unmount() {
    clearInterval(this._screen?.timer);
    window.removeEventListener('tf:process-task', this._screen?.onTask);
    this._screen?.frame?.destroy();
    this._screen = null;
  },

  /** Reads what the section shows; a quiet read that fails leaves what is on the screen, the next one tries again. */
  async _load({ quiet = false } = {}) {
    const screen = this._screen;
    if (!screen?.section || (quiet && screen.reading)) return;
    const turn = screen.turn = (screen.turn ?? 0) + 1;
    screen.reading = true;
    try {
      const take = await screen.section.read();
      if (this._screen !== screen || turn !== screen.turn) return;
      take();
      this._draw();
    } catch (error) {
      if (this._screen === screen && turn === screen.turn && !quiet) screen.fail(error);
    } finally { if (turn === screen.turn) screen.reading = false; }
  },

  _draw() {
    const { root, section } = this._screen;
    // A part that did not change is not drawn again: a refresh must not blink or take the focus away.
    const put = (role, html) => { const place = root.querySelector(`[data-role="${role}"]`); if (place.drawn !== html) { place.innerHTML = html; place.drawn = html; } };
    put('side', section.side());
    put('tools', section.tools());
    section.draw(root.querySelector('[data-role="list"]'));
  },
};

export default FlowsScreen;
