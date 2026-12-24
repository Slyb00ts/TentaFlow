// ============ File: process-simulation.js - trying a process out on its diagram: one step at a time, nothing leaves the screen ============
//
// The engine runs the saved draft in a private simulation; the details panel shows the step the case stands on as its
// person would get it. Time moves only when the author moves it. A step is taken back by running the case again
// without its last command, because the engine keeps no way back.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { BAD_EVENTS, TOLD_EVENTS } from '/js/modules/flows-builder/case-view.js';
import { button, icon } from '/js/lib/workspace.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { note, panelHtml, properties } from '/js/modules/flows-builder/panel.js';
import { TaskForm, avatarHtml, defaults, personHtml, sampleSection, taskErrorText, taskOf, trialSupport } from '/js/modules/flows-builder/task-form.js';
import { formOf } from '/js/modules/flows-builder/app-form.js';
import { traceHtml } from '/js/modules/flows-builder/task-panel.js';
import { kindOf } from '/js/modules/flows-builder/task-work.js';
import { processBodies, processDistinctLabels, processElementNames, processElementNode, processStartEntryLabels } from './bpmn.js';
import { answerFormHtml, errorMessage, fillAnswerForm, readAnswerDraft, showAnswerErrors, syncAnswerForm } from './simulation-answer-form.js';
import { SimulationDetails, clockText, simulationErrorText, simulationEventText, simulationIncidentText } from './simulation-details.js';
import {
  blankServiceDraft, readOutputs, readServiceAnswer, readServiceFixtures, simulationCallsOtherProcesses, simulationFinished, simulationHorizonReached,
  simulationInstanceLabel, simulationMessageWaits, simulationScopeInstances, simulationServiceSteps, simulationTasksByOccurrence, simulationUnsupportedSteps, simulationWaitSteps,
} from './simulation-service.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-avatar.js';
import '/js/components/tf-button.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-code-editor.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';

const text = (key, values) => I18n.t(`bpmn.${key}`, values);
const t = (key, values) => I18n.t(`bpmn.trial_${key}`, values);
// A wait of a year fits, so a person's deadline or a monthly timer never ends the trial.
const HORIZON_MS = 400 * 24 * 60 * 60 * 1000;

function jsonSection(label, value) {
  const section = document.createElement('section');
  section.className = 'fb-process-json';
  section.innerHTML = `<h3>${escapeHtml(label)}</h3><tf-code-editor language="json" aria-label="${escapeAttr(label)}"></tf-code-editor><tf-alert data-json-error tone="danger" hidden></tf-alert>`;
  const editor = section.querySelector('tf-code-editor');
  editor.value = JSON.stringify(value ?? {}, null, 2);
  section.readValue = () => {
    try {
      const parsed = JSON.parse(editor.value);
      if (!parsed || Array.isArray(parsed) || typeof parsed !== 'object') {
        throw new Error(text('object_required'));
      }
      section.querySelector('[data-json-error]').hidden = true;
      return parsed;
    } catch (error) {
      const message = error instanceof SyntaxError ? text('json_invalid') : error.message;
      const errorEl = section.querySelector('[data-json-error]');
      errorEl.setAttribute('message', message);
      errorEl.hidden = false;
      throw error;
    }
  };
  return section;
}

// One row per Service step the simulation can run: the operator answers when
// the step is reached, or a prepared result applies by itself. Running the
// step for real is listed but cannot be chosen, because the engine refuses it.
function fixturesSection(model) {
  const steps = simulationServiceSteps(model);
  if (!steps.length && !simulationUnsupportedSteps(model).length) return null;
  const names = processElementNames(model);
  const unsupported = simulationUnsupportedSteps(model);
  const labels = processDistinctLabels([...steps.map((step) => step.nodeId), ...unsupported.map((step) => step.nodeId)].map((id) => [id, names.get(id)]));
  const section = document.createElement('section');
  section.className = 'fb-simulation-fixtures';
  section.innerHTML = `<h3>${escapeHtml(text(steps.length ? 'simulation_fixtures' : 'simulation_not_simulated_heading'))}</h3>${steps.length ? `<p>${escapeHtml(text('simulation_fixtures_hint'))}</p>` : ''}${simulationCallsOtherProcesses(model) ? `<p data-fixtures-calls>${escapeHtml(text('simulation_fixtures_calls_note'))}</p>` : ''}
    ${unsupported.map((step) => `<article class="fb-simulation-fixture" data-fixture-unsupported="${escapeAttr(step.nodeId)}">
      <div><strong>${escapeHtml(labels.get(step.nodeId))}</strong> <tf-chip status="warn">${escapeHtml(text('simulation_not_simulated'))}</tf-chip></div>
      <p>${escapeHtml(text(`simulation_unsupported_${step.reason}`))}</p></article>`).join('')}
    ${steps.map((step) => `<article class="fb-simulation-fixture" data-fixture-step="${escapeAttr(step.nodeId)}">
      <strong>${escapeHtml(labels.get(step.nodeId))}</strong>
      ${step.hasRetryPolicy ? `<tf-alert tone="info" data-fixture-retry-skipped message="${escapeAttr(text('simulation_retry_skipped'))}"></tf-alert>` : ''}
      <tf-select data-fixture-mode wrap-selected label="${escapeAttr(text('simulation_fixture_mode'))}" hint="${escapeAttr(text('simulation_mode_real_unavailable'))}" value="Result">
        <option value="Result">${escapeHtml(text('simulation_mode_result'))}</option>
        <option value="Fixture">${escapeHtml(text('simulation_mode_fixture'))}</option>
        <option value="RealExecution" disabled>${escapeHtml(text('simulation_mode_real'))}</option>
      </tf-select>
      <div data-fixture-form hidden>${answerFormHtml(step, blankServiceDraft())}</div>
    </article>`).join('')}`;
  // The step's note is already above the mode choice; the form must not repeat it.
  section.querySelectorAll('[data-fixture-retry-skipped]').forEach((note) => note.closest('[data-fixture-step]').querySelector('[data-answer-retry-skipped]')?.remove());
  section.querySelectorAll('[data-fixture-step]').forEach((article) => fillAnswerForm(article, blankServiceDraft()));
  section.addEventListener('change', (event) => {
    const mode = event.target.closest('[data-fixture-mode]');
    if (mode) mode.closest('[data-fixture-step]').querySelector('[data-fixture-form]').hidden = mode.value !== 'Fixture';
    const article = event.target.closest('[data-fixture-step]');
    if (article) syncAnswerForm(article);
  });
  // The fixtures to send, or the first problems marked inside the forms.
  section.readFixtures = () => {
    const articles = [...section.querySelectorAll('[data-fixture-step]')];
    const choices = new Map(articles.map((article) => [article.dataset.fixtureStep,
      { mode: article.querySelector('[data-fixture-mode]').value, draft: readAnswerDraft(article) }]));
    const read = readServiceFixtures(steps, choices);
    articles.forEach((article) => showAnswerErrors(article, read.errors.get(article.dataset.fixtureStep) ?? {}));
    return read;
  };
  return section;
}

/** Results a step would give, so the shortest answer already carries what the process reads from it. */
function exampleOutputs(node) {
  const settings = node ? kindOf(node.kind)[1] : null;
  const keys = Object.values(settings?.outputMapping ?? {}).flatMap((source) => /^outputs\.([A-Za-z_]\w*)$/u.exec(source)?.[1] ?? []);
  return Object.fromEntries(keys.map((key) => [key, t('example_output')]));
}

/** What the trial runs on: where the case starts, who starts it, its data and the results prepared for automatic steps. */
export function openTrialData({ definition: { name, model }, starts, people, params, anchor, begin }) {
  const labels = processStartEntryLabels(starts, model);
  const draft = structuredClone({ start: 0, starterUserId: params.starterUserId, awayUserIds: params.awayUserIds ?? [], variables: { ...defaults(model), ...(params.variables ?? {}) } });
  const fields = model.fields ?? [];
  const own = new Set(fields.map((field) => field.id));
  const where = document.createElement('div');
  where.className = 'os-form is-panel';
  where.innerHTML = `<span class="os-label">${escapeHtml(text('start_entry'))}</span><div class="os-control"><tf-select data-simulation-start aria-label="${escapeAttr(text('start_entry'))}">${starts.map((_entry, index) => `<option value="${index}"${index === (params.start ?? 0) ? ' selected' : ''}>${escapeHtml(labels.get(index))}</option>`).join('')}</tf-select></div>`;
  const variables = jsonSection(text('simulation_variables'), Object.fromEntries(Object.entries(draft.variables).filter(([key]) => !own.has(key))));
  const fixtures = fixturesSection(model);
  const technical = document.createElement('tf-disclosure');
  technical.className = 'fb-adv';
  technical.setAttribute('label', t('technical'));
  technical.append(variables, ...(fixtures ? [fixtures] : []));
  // The engine refuses these steps whatever else is chosen, so the start is held back and says which steps are why.
  const names = processElementNames(model);
  const blocking = [...new Set(simulationUnsupportedSteps(model).map((step) => names.get(step.nodeId)))];
  if (blocking.length) technical.setAttribute('open', '');
  return openFormWindow({
    title: t('data_title'), icon: 'play', subject: name, width: 520, cls: 'os-window', anchor,
    note: blocking.length ? { tone: 'warning', text: text('simulation_blocked_by_steps', { names: blocking.join(', ') }) } : { text: t('lead') },
    sections: [...(starts.length > 1 ? [where] : []), sampleSection({ fields, people, draft }), technical],
    submitLabel: t('start'), submitIcon: 'play', busyLabel: text('simulation_starting'),
    errorMessage: (error) => simulationErrorText(error, model, { atStart: true }),
    validate: () => {
      try { variables.readValue(); } catch (_) { return false; }
      return !fixtures || fixtures.readFixtures().errors.size === 0;
    },
    canSubmit: () => blocking.length === 0,
    collect: () => ({ start: Number(where.querySelector('tf-select').value || 0), starterUserId: draft.starterUserId, awayUserIds: draft.awayUserIds,
      variables: { ...variables.readValue(), ...Object.fromEntries(Object.entries(draft.variables).filter(([key, value]) => own.has(key) && value !== null && value !== undefined)) },
      fixtures: fixtures ? fixtures.readFixtures().fixtures : [] }),
    onSubmit: async (chosen) => { await begin(chosen); return {}; },
  });
}

export class ProcessTrial {
  /**
   * `host` is the details panel, `onChange()` is told after every step so the diagram and the bars follow,
   * `onShow(nodeId)` brings the step to view. `params` are those of `openTrialData`.
   */
  constructor(host, { definition, starts, people, forms = [], params, onChange = () => {}, onShow = () => {} }) {
    Object.assign(this, { host, definition, starts, people, forms, params, onChange, onShow, view: null, done: [], key: '', busy: false, error: '', ended: false });
    this.model = definition.model;
    this.names = processElementNames(this.model);
    this.bodies = processBodies(this.model).map(({ body }) => body);
    this.nodes = new Map(this.bodies.flatMap((body) => body.nodes.map((node) => [node.id, node])));
    this.fixtures = new Map((params.fixtures ?? []).map((fixture) => [fixture.nodeId, fixture]));
    this.away = new Set(params.awayUserIds ?? []);
    this.details = new SimulationDetails(this);
    // What was typed for a step stays while another one is looked at; what was answered is told in the course of the case.
    this.forms = new Map();
    this.drafts = new Map();
    this.answers = new Map();
    this.open = new Set();
  }

  elementName(nodeId, name) { return String(name || '').trim() || this.names.get(nodeId) || text('element_unavailable'); }

  // ---- the run ---------------------------------------------------------------------------------------------

  async begin() {
    const entry = this.starts[this.params.start ?? 0];
    this.startMs ??= Date.now();
    const { view } = await ApiBinary.one('processSimulationStartRequest', { definitionId: this.definition.definitionId, version: null, selectedProcessId: entry.processId, startNodeId: entry.startNodeId,
      variables: this.params.variables ?? defaults(this.model), startMs: this.startMs, horizonMs: this.startMs + HORIZON_MS, tickDurationMs: 1000, serviceFixtures: this.params.fixtures ?? [] });
    this.view = view;
  }

  /** Carries out one command of the author; `make(view)` sends it, so it can be sent again when a later one is taken back. */
  async run(make, onDone = () => {}) {
    if (this.busy || this.ended) return false;
    this._keep();
    this.busy = true;
    this.error = '';
    this.draw();
    let done = false;
    try {
      this.view = (await make(this.view)).view;
      this.done.push(make);
      onDone();
      done = true;
    } catch (error) {
      if (this.ended) return false;
      const refused = taskErrorText(error);
      this.error = simulationErrorText(refused === error.message ? error : refused, this.model, { horizonMs: this.view.clock.horizonMs });
      // A refusal that says the run moved on is answered with the run as it is now.
      try { this.view = (await ApiBinary.one('processSimulationViewRequest', { simulationId: this.view.simulationId })).view; } catch (_) { /* the run may be gone */ }
    }
    this.busy = false;
    if (this.ended) return false;
    this._settle();
    return done;
  }

  /** Begins the case anew, with `keep` of the commands given so far. */
  async restart(keep = 0) {
    if (this.busy) return;
    this.busy = true;
    this.draw();
    const old = this.view.simulationId;
    const again = this.done.slice(0, keep);
    this.done = [];
    try {
      await this.begin();
      for (const make of again) { this.view = (await make(this.view)).view; this.done.push(make); }
    } catch (error) { this.error = simulationErrorText(error, this.model, { atStart: !this.done.length }); }
    this._release(old);
    this.busy = false;
    if (this.ended) { this._release(this.view.simulationId); return; }
    this.forms.clear();
    this.drafts.clear();
    this._settle();
  }

  _release(simulationId) {
    void ApiBinary.one('processSimulationReleaseRequest', { simulationId }).catch((error) => console.warn('[simulation] release request failed:', error));
  }

  end() {
    if (this.ended) return;
    this.ended = true;
    if (this.view) this._release(this.view.simulationId);
  }

  /** What a repainted screen needs to go on with the same run. */
  handOver() {
    this._keep();
    this.ended = true;
    const { definition, starts, params, view, done, startMs, away, answers, drafts, key, details } = this;
    return { definition, starts, params, carried: { view, done, startMs, away, answers, drafts, key, message: details.message } };
  }

  async resume({ message, ...carried }) {
    Object.assign(this, carried);
    this.details.message = message;
    this.view = (await ApiBinary.one('processSimulationViewRequest', { simulationId: this.view.simulationId })).view;
  }

  // ---- where the case stands -------------------------------------------------------------------------------

  /** Everything that waits, each as `{ key, nodeId, kind, ... }`: what a person does first, then what comes by itself. */
  items() {
    const { view } = this;
    if (simulationFinished(view.instance?.status)) return [];
    const open = (view.userTasks ?? []).filter((task) => task.status === 'Open');
    const tasks = simulationTasksByOccurrence(open, view.repetitionOccurrences).map(({ task, occurrence }) => ({ key: task.userTaskId, nodeId: task.nodeId, name: task.name, kind: 'task', task, occurrence }));
    const services = simulationWaitSteps(view.serviceWaits, this.model).map(({ wait, step }) => ({ key: wait.jobId, nodeId: wait.nodeId, name: wait.nodeName, kind: 'service', wait, step }));
    const waits = (view.subscriptions ?? []).filter((wait) => ['MessageCatch', 'ReceiveTask', 'SignalCatch'].includes(wait.kind)).map((wait) => ({ key: wait.subscriptionId, nodeId: wait.nodeId, name: wait.nodeName, kind: 'wait', wait }));
    const timers = this._timers().filter((timer) => timer.kind === 'Catch').map((timer) => ({ key: timer.timerId, nodeId: timer.nodeId, name: timer.nodeName, kind: 'timer', timer }));
    return [...tasks, ...services, ...waits, ...timers];
  }

  _timers() { return (this.view.timers ?? []).filter((timer) => String(timer.status).toLowerCase() === 'pending'); }

  get item() { const items = this.items(); return items.find((item) => item.key === this.key) ?? items[0] ?? null; }

  _settle() {
    const items = this.items();
    const before = this.key;
    this.key = (items.find((item) => item.key === this.key) ?? items[0])?.key ?? '';
    this.draw();
    this.onChange();
    if (this.item && this.key !== before) this.onShow(this.item.nodeId);
  }

  /** Shows what waits at a step of the diagram; false when nothing does. */
  pick(nodeId) {
    const item = this.items().find((entry) => entry.nodeId === nodeId);
    if (!item) return false;
    this._choose(item.key);
    return true;
  }

  _choose(key) {
    if (key === this.key || this.busy) return;
    this._keep();
    this.key = key;
    this.error = '';
    this.draw();
    this.onShow(this.item.nodeId);
  }

  /** What the diagram shows of the run: where it stands, where it has been, which arrows it took. */
  overlay() {
    const nodes = new Map();
    const mark = (nodeId, tone, sprite, label) => {
      const place = processElementNode(this.model, nodeId);
      // A step inside a sub-process also marks the sub-process it is in.
      for (const id of place ? [...place.path, place.nodeId] : []) if (!nodes.has(id)) nodes.set(id, { count: 0, tone, icon: sprite, label });
    };
    for (const incident of this.view.incidents ?? []) mark(incident.nodeId, 'incident', 'alert', t('stopped'));
    for (const item of this.items()) mark(item.nodeId, item.key === this.key ? 'active' : 'waiting', item.kind === 'task' ? 'play' : item.kind === 'service' ? 'zap' : 'clock', t('stands_here'));
    const visited = new Set();
    const taken = new Set();
    for (const { nodeId, kind, data } of this.view.events ?? []) {
      if (nodeId) visited.add(nodeId);
      if (kind === 'exclusive_selected') taken.add(data.sequence_flow_id);
    }
    const flows = this.bodies.flatMap((body) => body.sequenceFlows ?? []);
    const been = (id) => visited.has(id) || nodes.has(id);
    // Only a decision has a choice; any other step leaves by every arrow it has.
    for (const flow of flows) if (visited.has(flow.sourceId) && !nodes.has(flow.sourceId) && been(flow.targetId) && !this.nodes.get(flow.sourceId)?.kind?.ExclusiveGateway) taken.add(flow.id);
    return { nodes, visitedNodeIds: visited, takenEdgeIds: taken, edgeTakenLabel: text('diagram_edge_taken'), edgeNotTakenLabel: text('diagram_edge_not_taken') };
  }

  // ---- the panel -------------------------------------------------------------------------------------------

  _keep() {
    this.details.keep();
    const answer = this.host.querySelector('[data-trial-service]');
    if (answer?.querySelector('[data-answer-field]')) this.drafts.set(answer.dataset.trialService, readAnswerDraft(answer));
    const outputs = this.host.querySelector('[data-trial-outputs]');
    if (outputs) this.drafts.set(outputs.dataset.trialOutputs, outputs.value);
    const payload = this.host.querySelector('[data-trial-payload]');
    if (payload) this.drafts.set(payload.dataset.trialPayload, payload.value);
  }

  draw() {
    const { item, host, view } = this;
    const top = host.querySelector('[data-role="body"]')?.scrollTop ?? 0;
    const same = this.drawn === this.key;
    this.drawn = this.key;
    const items = this.items();
    const status = view.instance?.status;
    const incidents = view.incidents ?? [];
    const stopped = incidents.length > 0 || status === 'Incident';
    const over = !item && simulationFinished(status);
    host.innerHTML = panelHtml({ icon: 'play', type: t('kind'), menu: false, title: item ? this.elementName(item.nodeId, item.name) : stopped ? t('stopped') : over ? t('over') : t('moves'),
      body: `${items.length > 1 ? `<div class="fb-trial-items">${items.map((entry) => `<tf-button size="sm" variant="secondary" data-act="trial" data-id="pick:${escapeAttr(entry.key)}" aria-pressed="${entry.key === item.key}">${escapeHtml(this._itemName(entry))}</tf-button>`).join('')}</div>` : ''}
        <div data-role="trial-error" role="alert">${this.error ? `<tf-alert tone="danger" message="${escapeAttr(this.error)}"></tf-alert>` : ''}</div>
        ${incidents.map((incident) => `<div data-simulation-incident>${note(`${this.elementName(incident.nodeId, incident.nodeName)}: ${simulationIncidentText(incident)}`, 'bad')}</div>`).join('')}
        <div data-role="trial-step">${item ? this._itemHtml(item) : stopped ? `<p class="os-hint">${escapeHtml(t('stopped_hint'))}</p>${this._againHtml()}` : over ? this._overHtml(status) : this._movesHtml()}</div>
        ${item ? this._nextTimeHtml(item) : ''}
        ${this._courseHtml()}
        <tf-disclosure class="fb-adv" data-trial-technical label="${escapeAttr(t('technical'))}"${this.open.has('technical') ? ' open' : ''}><div class="fb-simulation" data-role="trial-details">${this.details.html()}</div></tf-disclosure>` });
    const body = host.querySelector('[data-role="body"]');
    if (same) body.scrollTop = top;
    host.querySelector('[data-trial-technical]').addEventListener('toggle', (event) => { if (event.target.matches('[data-trial-technical]')) this.open[event.detail.open ? 'add' : 'delete']('technical'); });
    this.details.bind(host.querySelector('[data-role="trial-details"]'));
    // The editor keeps Escape for itself (Escape, then Tab, leaves it).
    body.addEventListener('keydown', (event) => { if (event.key === 'Escape' && event.target.closest?.('tf-code-editor')) event.stopPropagation(); });
    if (item) this._bindItem(item);
  }

  _itemName(item) {
    const instances = this.view.instances ?? [];
    const instance = instances.length > 1 && instances.find((entry) => entry.instanceId === (item.wait?.instanceId ?? simulationScopeInstances(this.view).get((item.task ?? item.wait ?? item.timer).scopeId)));
    return [this.elementName(item.nodeId, item.name), item.occurrence && text('simulation_occurrence', { ordinal: item.occurrence.ordinal + 1 }), instance && simulationInstanceLabel(instance)].filter(Boolean).join(', ');
  }

  _againHtml() { return `<div class="os-actions">${button('trial-again', t('again'), { icon: 'refresh' })}${button('trial-end', t('back_to_edit'), { variant: 'primary' })}</div>`; }

  _overHtml(status) {
    const ends = (this.view.events ?? []).filter((event) => ['end_reached', 'error_end_reached', 'terminate_end_reached'].includes(event.kind));
    const good = status === 'Completed';
    return `<div class="fb-trial-end${good ? '' : ' is-bad'}">${icon(good ? 'check-circle' : 'alert')}<b data-simulation-status="${escapeAttr(status)}">${escapeHtml([...new Set(ends.map((event) => this.elementName(event.nodeId, event.nodeName)))].join(', ') || t('over'))}</b>${this._againHtml()}</div>`;
  }

  _movesHtml() { return `<p class="os-hint">${escapeHtml(t('moves_hint'))}</p><div class="os-actions">${this._advance(t('next'), 'forward', 'primary')}</div>`; }

  _advance(label, sprite, variant = 'secondary') {
    const stuck = simulationHorizonReached(this.view.clock);
    return button('trial', label, { id: 'advance', icon: sprite, variant, disabled: this.busy || stuck });
  }

  // A deadline drawn on the edge of the step, which the author may let pass.
  _nextTimeHtml(item) {
    if (item.kind === 'timer') return '';
    const timer = this._timers().filter((entry) => entry.kind === 'Boundary').sort((a, b) => a.dueAtMs - b.dueAtMs)[0];
    return timer ? `<div class="fb-trial-side">${button('trial', t('jump_to', { name: this.elementName(timer.nodeId, timer.nodeName) }), { id: 'advance', variant: 'link', disabled: this.busy })}</div>` : '';
  }

  _courseHtml() {
    const told = (this.view.events ?? []).filter((event) => TOLD_EVENTS.has(event.kind));
    const rows = told.map((event) => {
      const answer = this.answers.get(event.data?.user_task_id);
      const what = answer ? answer.label : simulationEventText(event, this.fixtures, (id, name) => this.elementName(id, name));
      return `<li class="${BAD_EVENTS.has(event.kind) ? 'is-bad' : ''}">${answer?.person ? avatarHtml(answer.person) : `<span class="fb-course-ico">${icon(BAD_EVENTS.has(event.kind) ? 'alert' : 'check')}</span>`}<span class="fb-own-text"><b>${escapeHtml(event.nodeId ? this.elementName(event.nodeId, event.nodeName) : this.definition.name)}</b><small>${escapeHtml([answer?.person, what, clockText(event.atMs)].filter(Boolean).join(', '))}${answer?.note ? `. ${escapeHtml(answer.note)}` : ''}</small></span></li>`;
    });
    return `<section class="fb-course"><div class="os-section">${icon('history')}${escapeHtml(t('course'))}<span class="fb-count">${rows.length}</span></div><ol>${rows.reverse().join('')}</ol></section>`;
  }

  _itemHtml(item) {
    if (item.kind === 'task') return this._taskHtml(item);
    if (item.kind === 'service') return this._serviceHtml(item);
    if (item.kind === 'timer') return `<p class="os-hint">${escapeHtml(t('waits_until', { time: clockText(item.timer.dueAtMs) }))}</p><div class="os-actions">${this._advance(t('skip_time'), 'forward', 'primary')}</div>`;
    const { wait } = item;
    if (!simulationMessageWaits([wait]).length) return `<p class="os-hint">${escapeHtml(text('simulation_signal_note'))}</p><div class="os-actions">${this._advance(t('next'), 'forward')}</div>`;
    return `<p class="os-hint">${escapeHtml(t('waits_message', { name: wait.messageName }))}</p>
      <tf-disclosure class="fb-adv" label="${escapeAttr(text('simulation_message_payload'))}"><tf-code-editor data-trial-payload="${escapeAttr(item.key)}" language="json" aria-label="${escapeAttr(text('simulation_message_payload'))}"></tf-code-editor></tf-disclosure>
      <div class="os-actions">${button('trial', t('message_came'), { id: 'message', icon: 'mail', variant: 'primary', disabled: this.busy })}</div>`;
  }

  _taskHtml(item) {
    const { task } = item;
    const busy = { disabled: this.busy };
    if (!task.canComplete) return `<p class="os-hint" data-task-foreign>${escapeHtml(text('simulation_task_foreign'))}</p>`;
    const lead = task.instructions ? `<p class="fb-instr">${escapeHtml(task.instructions)}</p>` : '';
    if (this._work(item)) return '<div data-role="trial-person"></div><div data-role="trial-form"></div>';
    if (task.kind === 'Manual') return `${lead}<div class="os-actions">${button('trial', t('done'), { id: 'manual', icon: 'check', variant: 'primary', ...busy })}</div>`;
    if (task.kind === 'Verification') return `${lead}<p class="os-hint">${escapeHtml(text('simulation_verification_hint'))}</p><div class="os-actions fb-outcomes">${button('trial', text('simulation_approve_task'), { id: 'approve', variant: 'primary', ...busy })}${button('trial', text('simulation_reject_task'), { id: 'reject', cls: 'is-bad', ...busy })}</div>`;
    return `${lead}<tf-code-editor data-trial-outputs="${escapeAttr(item.key)}" language="json" aria-label="${escapeAttr(text('simulation_outputs'))}"></tf-code-editor>
      <p class="os-hint">${escapeHtml(text('simulation_editor_escape_hint'))}</p>
      <div class="os-actions">${button('trial', text('simulation_complete_task'), { id: 'complete', variant: 'primary', ...busy })}</div>`;
  }

  _serviceHtml({ key, nodeId, wait, step }) {
    if (wait.mode === 'Fixture') {
      const { result } = this.fixtures.get(nodeId) ?? { result: null };
      return `<p class="os-hint">${escapeHtml(text('simulation_wait_fixture'))}</p>${result ? properties([[text('simulation_outcome'), escapeHtml(text(`simulation_outcome_${{ Completed: 'completed', Error: 'error', NeedsHuman: 'needs_human', Cancelled: 'cancelled' }[result.outcome]}`))], [text('simulation_result_summary'), escapeHtml(result.summary || '-')]]) : ''}<div class="os-actions">${this._advance(t('next'), 'forward', 'primary')}</div>`;
    }
    return `<p class="os-hint">${escapeHtml(t('automatic'))}</p>
      <div class="os-actions">${button('trial', t('service_done'), { id: 'service', icon: 'zap', variant: 'primary', disabled: this.busy })}${button('trial', t('service_failed'), { id: 'service-error', icon: 'alert', disabled: this.busy })}</div>
      <tf-disclosure class="fb-adv" data-trial-answer label="${escapeAttr(t('service_answer'))}"${this.open.has('answer') || step.machineVerdict ? ' open' : ''}><div data-trial-service="${escapeAttr(key)}">${answerFormHtml(step, this._serviceDraft(key, nodeId))}</div>
        <section class="fb-process-json"><h4>${escapeHtml(text('simulation_wait_input'))}</h4><tf-code-editor readonly data-trial-input language="json" aria-label="${escapeAttr(text('simulation_wait_input'))}"></tf-code-editor></section></tf-disclosure>`;
  }

  _serviceDraft(key, nodeId) {
    if (!this.drafts.has(key)) this.drafts.set(key, { ...blankServiceDraft(), outputs: JSON.stringify(exampleOutputs(this.nodes.get(nodeId)), null, 2) });
    return this.drafts.get(key);
  }

  _work({ task }) { return task.kind === 'Work' ? this.nodes.get(task.nodeId)?.kind?.UserTask?.work ?? null : null; }

  _bindItem(item) {
    const { host } = this;
    const outputs = host.querySelector('[data-trial-outputs], [data-trial-payload]');
    if (outputs) outputs.value = this.drafts.get(item.key) ?? '{}';
    const answer = host.querySelector('[data-trial-service]');
    if (answer) {
      fillAnswerForm(answer, this._serviceDraft(item.key, item.nodeId));
      answer.addEventListener('change', () => syncAnswerForm(answer));
      host.querySelector('[data-trial-input]').value = JSON.stringify(item.wait.input ?? null, null, 2);
      host.querySelector('[data-trial-answer]').addEventListener('toggle', (event) => { if (event.target.matches('[data-trial-answer]')) this.open[event.detail.open ? 'add' : 'delete']('answer'); });
    }
    const place = host.querySelector('[data-role="trial-form"]');
    if (!place) return;
    const work = this._work(item);
    const kept = this.forms.get(item.key);
    const form = new TaskForm(place, { people: this.people, support: trialSupport(this.model, this.forms), task: taskOf(this.model, work, this.view.instance?.variables ?? {}, formOf(this.model, this.forms)), kept,
      extras: `<div class="fb-trial-side">${button('trial', t('fill'), { id: 'fill', variant: 'link' })}${button('trial', t('person_away'), { id: 'away', variant: 'link' })}</div>`,
      send: (values, outcome) => this._answer(item, values, outcome) });
    this.forms.set(item.key, form);
    void this._showPerson(item, work);
  }

  // Who would get the task in a real case, worked out by the same rules on the data of this one.
  async _showPerson(item, work) {
    const place = this.host.querySelector('[data-role="trial-person"]');
    const { workCalendar = null, timerTimezone = null, fields = [] } = this.model;
    let answer;
    try {
      answer = await ApiBinary.one('processTaskPeoplePreviewRequest', { work, fields, variables: this.view.instance?.variables ?? {}, starterUserId: this.params.starterUserId, awayUserIds: [...this.away], calendar: workCalendar, timezone: timerTimezone || null });
    } catch (error) { answer = { problem: taskErrorText(error) }; }
    if (!place.isConnected) return;
    if (answer.problem) { place.innerHTML = note(answer.problem); return; }
    const { people, chooser, trace, dueAtMs, escalateAtMs, escalateTo } = answer;
    this.person = people[0] ?? null;
    const all = work.who.many === 'Everyone' && people.length > 1;
    const h = (key, values) => I18n.t(`human_task.${key}`, values);
    place.innerHTML = `${people.length ? personHtml(people[0].name, [chooser ? h('chooser', { name: chooser.name }) : t('person_sees'), people[0].coveringName && h('covers', { name: people[0].coveringName })].filter(Boolean).join(' '))
      : `${note(h('nobody_fits'))}${traceHtml(trace, fields, this.people)}`}
      ${all ? `<p class="os-hint">${escapeHtml(t('everyone', { names: people.slice(1).map((person) => person.name).join(', ') }))}</p>` : ''}
      ${dueAtMs ? `<div class="fb-trial-due">${icon('clock')}<span>${escapeHtml(t('due'))} <b>${escapeHtml(clockText(dueAtMs))}</b></span></div>` : ''}
      ${escalateAtMs && escalateTo ? `<p class="os-hint">${escapeHtml(t('late_to', { name: escalateTo.name, time: clockText(escalateAtMs) }))}</p>` : ''}`;
  }

  async _answer(item, outputs, outcome) {
    const { task } = item;
    const order = this._order(item);
    const person = this.person?.name ?? '';
    const sent = await this.run((view) => ApiBinary.one('processSimulationUserTaskCompleteRequest', { simulationId: view.simulationId, userTaskId: this._same(view, order), outputs }));
    if (sent) { this.answers.set(task.userTaskId, { person, label: outcome.label, note: outputs.note ?? '' }); this.forms.delete(item.key); this.draw(); }
    // The panel tells what was refused.
    return sent;
  }

  // The same task in a run played again has another id: it is the one at the same step, in the same place among them.
  _order({ task }) { return { nodeId: task.nodeId, id: task.userTaskId, index: this.view.userTasks.filter((entry) => entry.nodeId === task.nodeId).findIndex((entry) => entry.userTaskId === task.userTaskId) }; }

  _same(view, { nodeId, id, index }) { const list = view.userTasks.filter((entry) => entry.nodeId === nodeId); return (list.find((entry) => entry.userTaskId === id) ?? list[index]).userTaskId; }

  act(what) {
    const { item } = this;
    if (what.startsWith('pick:')) { this._choose(what.slice(5)); return; }
    if (this.busy) return;
    this._keep();
    if (what === 'fill') { this.forms.get(item.key).fill(); return; }
    if (what === 'away') { if (this.person) { this.away.add(this.person.userId); void this._showPerson(item, this._work(item)); } return; }
    const advance = (view) => ApiBinary.one('processSimulationAdvanceRequest', { simulationId: view.simulationId });
    if (what === 'advance') { this.run(advance); return; }
    if (what === 'message') { this._message(item, advance); return; }
    if (what.startsWith('service')) { this._service(item, what === 'service-error'); return; }
    const order = this._order(item);
    const complete = (extra) => this.run((view) => ApiBinary.one('processSimulationUserTaskCompleteRequest', { simulationId: view.simulationId, userTaskId: this._same(view, order), ...extra }));
    if (what === 'manual') this.run((view) => ApiBinary.one('processSimulationManualTaskAcknowledgeRequest', { simulationId: view.simulationId, userTaskId: this._same(view, order) }));
    if (what === 'approve' || what === 'reject') complete({ outputs: {}, approved: what === 'approve' });
    if (what === 'complete') {
      const read = readOutputs(this.drafts.get(item.key));
      if (read.error) this._refuse(errorMessage(read.error)); else complete({ outputs: read.value });
    }
  }

  _refuse(message) { this.error = message; this.draw(); }

  async _message({ key, wait }, advance) {
    const payload = readOutputs(this.drafts.get(key) ?? '{}', 'payload');
    if (payload.error) { this._refuse(errorMessage(payload.error)); return; }
    const { messageName, correlationKey, subscriptionId, nodeId } = wait;
    // A message is delivered by the next move of the clock; for the author both are one thing: it came.
    await this.run(async (view) => {
      const same = view.subscriptions.find((entry) => entry.subscriptionId === subscriptionId) ?? view.subscriptions.find((entry) => entry.nodeId === nodeId);
      await ApiBinary.one('processSimulationMessageSendRequest', { simulationId: view.simulationId, messageName, correlationKey, payload: payload.value, ttlSeconds: null, subscriptionId: same.subscriptionId });
      return advance(view);
    });
  }

  _service({ key, nodeId, wait, step }, failed) {
    const draft = this._serviceDraft(key, nodeId);
    const read = readServiceAnswer(step, failed ? { ...blankServiceDraft(), outcome: 'Error', code: 'TRIAL_ERROR', summary: t('service_failed') } : draft);
    if (read.errors) {
      const disclosure = this.host.querySelector('[data-trial-answer]');
      disclosure.setAttribute('open', '');
      showAnswerErrors(disclosure, read.errors);
      return;
    }
    const index = this.view.serviceWaits.filter((entry) => entry.nodeId === nodeId).findIndex((entry) => entry.jobId === wait.jobId);
    this.run((view) => {
      const list = view.serviceWaits.filter((entry) => entry.nodeId === nodeId);
      return ApiBinary.one('processSimulationServiceResolveRequest', { simulationId: view.simulationId, nodeId, jobId: (list.find((entry) => entry.jobId === wait.jobId) ?? list[index]).jobId, result: read.result, verdict: read.verdict });
    });
  }
}
