// ============ File: simulation-details.js - the technical side of a process trial: clock, structure, messages, timers, trace ============
//
// The trial itself (process-simulation.js) shows one step at a time; this is everything else the engine
// knows about the run, for the author of messages, repetitions and called processes.

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { processExplainError } from './bpmn.js';
import { processIncidentText } from './process-monitor.js';
import { errorMessage } from './simulation-answer-form.js';
import {
  OUTPUTS_MAX_KIB, SIMULATION_EVENT_INCIDENT_CODES, SIMULATION_EVENT_KINDS, SIMULATION_MESSAGE_STATUSES,
  SIMULATION_STATUSES, SIMULATION_SUBSCRIPTION_KINDS, blankMessageDraft, readMessageDraft, simulationFinished, simulationHorizonReached,
  simulationInstanceLabel, simulationMessageCandidates, simulationMessageWaits, simulationScopeInstances, simulationStructure,
} from './simulation-service.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-button.js';
import '/js/components/tf-checkbox.js';
import '/js/components/tf-chip.js';
import '/js/components/tf-code-editor.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-input.js';
import '/js/components/tf-select.js';
import { sentenceOf, serverText } from '/js/protocol/server-words.js';

const SIMULATION_EVENTS_SHOWN = 50;
const text = (key, values) => I18n.t(`bpmn.${key}`, values);

const MAPPING_CODES = ['TRANSITION_ERROR', 'RESULT_REJECTED', 'RESULT_ACCEPTANCE_FAILED'];

export const clockText = (ms) => new Date(ms).toLocaleString(I18n.getLanguage());
const timeText = (ms) => new Date(ms).toLocaleTimeString(I18n.getLanguage());

// A server reason in words when the platform's wording is known; anything else is told as a
// problem of that kind, and the raw text goes to a secondary line for support.
function simulationReasonText(reason) {
  const raw = String(reason ?? '');
  if (/mapping|mapped/i.test(raw)) return text('simulation_reason_mapping');
  if (/activation is closed|target instance is closed|is closed|not found/i.test(raw)) return text('simulation_reason_closed');
  if (/ambiguous/i.test(raw)) return text('simulation_reason_ambiguous');
  if (/expired/i.test(raw)) return text('simulation_reason_expired');
  return text('simulation_reason_other');
}

// Enum values come either as written in Rust or in snake_case; the key ignores both.
const looseKey = (value) => String(value ?? '').replace(/_/g, '').toLowerCase();
const knownLoose = (list, value, prefix) => (list.some((entry) => looseKey(entry) === looseKey(value)) ? text(`${prefix}_${looseKey(value)}`) : String(value ?? ''));
const GROUP_MODES = ['multi_instance_sequential', 'multi_instance_parallel', 'structured_loop'];
const GROUP_STATUSES = ['open', 'incident', 'completed', 'cancelled'];
const OCCURRENCE_STATUSES = ['pending', 'active', 'awaiting_verification', 'retryable_error', 'accepted_blocked', 'completed', 'cancelled'];
const CALL_STATUSES = ['Waiting', 'Returned', 'Error', 'Cancelled', 'ReturnIncident'];
const OCCURRENCE_DONE = ['completed', 'cancelled'];

export const known = (list, value, prefix) => (list.includes(value) ? text(`${prefix}_${value.toLowerCase()}`) : String(value ?? ''));

// An incident in words: the platform's sentence for the codes it knows, the cause of the
// common ones, and for a code the step reported itself, that code.
export function simulationIncidentText(incident) {
  const code = String(incident.code || '');
  if (code === 'RESULT_EXPRESSION_ERROR') return text('simulation_incident_result_expression');
  if (SIMULATION_EVENT_INCIDENT_CODES.includes(code)) return text(`simulation_incident_${code.toLowerCase()}`);
  const sentence = processIncidentText({ code, message: '' });
  if (sentence === text('incident_generic') && code !== '') return text('simulation_incident_service_code', { code });
  return MAPPING_CODES.includes(code) ? `${sentence} ${text('simulation_incident_mapping_hint')}` : sentence;
}

// The refusals of a run that moved on while the window was open, then the model-aware ones.
export function simulationErrorText(message, model, context = {}) {
  const raw = serverText(message);
  if (/SIMULATION_HORIZON_REACHED/.test(raw)) {
    return text('simulation_error_horizon', { horizon: context.horizonMs == null ? '' : clockText(context.horizonMs) });
  }
  if (/message too big/.test(raw)) return text('simulation_error_too_big', { max: OUTPUTS_MAX_KIB });
  if (/target instance is closed/.test(raw)) return text('simulation_error_target_closed');
  if (/revision conflict or closed instance/.test(raw)) return text('simulation_error_closed');
  if (/simulation task is assigned to another actor|simulation user task was not found/.test(raw)) return text('simulation_error_task_unavailable');
  if (/process resource not found/.test(raw)) return text('simulation_error_gone');
  const explained = model ? processExplainError(message, model) : sentenceOf(raw, message?.code);
  // A limit refusal rolls the step back, so the run is as it was; at Start there is no run yet,
  // and mid-run the same step would hit the same limit again.
  if (model && /SIMULATION_(?:SCOPE|REPETITION|CALL)_LIMIT/.test(raw)) {
    return `${explained} ${context.atStart ? text('simulation_error_limit_start') : text('simulation_error_limit_stuck', { end: text('simulation_end') })}`;
  }
  return explained;
}

/** What an event of the run says, in words. */
export function simulationEventText(event, fixtures, elementName) {
  if (event.kind === 'service_result' && fixtures.has(event.nodeId)) return text('simulation_event_service_result_fixture');
  if (event.kind === 'event_race_won' && event.data?.winner_node_id) return text('simulation_event_event_race_won_by', { node: elementName(event.data.winner_node_id) });
  return known(SIMULATION_EVENT_KINDS, event.kind, 'simulation_event');
}

/** What the engine knows about the run beyond the step in front of its author. `trial` is the ProcessTrial it belongs to. */
export class SimulationDetails {
  constructor(trial) {
    this.trial = trial;
    // One form for the whole run, so it has one draft; it survives every redraw.
    this.message = blankMessageDraft();
    // Said beside Send once a message went out, until the author touches the form again.
    this.sent = false;
  }

  html() {
    const { view, fixtures, busy, model } = this.trial;
    const { message: messageDraft, sent: messageSentNote } = this;
    const elementName = (id, name) => this.trial.elementName(id, name);
    const { clock } = view;
    const status = view.instance?.status || 'Running';
    const timers = view.timers || [];
    const events = view.events || [];
    const incidents = view.incidents || [];
    const shownEvents = events.slice(-SIMULATION_EVENTS_SHOWN);
    // The server omits what does not fit one frame and this view shows only the
    // newest rows of the rest, so the label counts both kinds of hidden events.
    const hiddenEvents = (view.eventsOmitted || 0) + events.length - shownEvents.length;
    const finished = simulationFinished(status);
    const lock = busy || finished ? 'disabled' : '';
    const instances = view.instances || [];
    const multi = instances.length > 1;
    const instanceById = new Map(instances.map((instance) => [instance.instanceId, instance]));
    const scopeOwner = simulationScopeInstances(view);
    const instanceText = (instanceId) => (multi ? simulationInstanceLabel(instanceById.get(instanceId)) : '');
    const scopeInstanceText = (scopeId) => instanceText(scopeOwner.get(scopeId) ?? instances[0]?.instanceId);
    // A run with one instance needs no names; with several, each item says which process it belongs to.
    const chipFor = (label) => (label ? `<tf-chip status="info" data-instance-label>${escapeHtml(label)}</tf-chip>` : '');
    const structure = simulationStructure(view);
    const hasStructure = multi || structure.some((row) => row.scopes.length || row.groups.length);
    const subscriptions = view.subscriptions || [];
    const messages = view.messages || [];
    const messageWaits = simulationMessageWaits(subscriptions);
    const eventLabel = (event) => simulationEventText(event, fixtures, elementName);
    const waitLabel = (subscription) => `${elementName(subscription.nodeId, subscription.nodeName)} · ${subscription.messageName} · ${subscription.correlationKey}`;
    // What the arming event says about a wait: the step it hangs on, which the wait itself does not carry.
    const armEvent = (subscriptionId) => events.find((candidate) => candidate.data?.subscription_id === subscriptionId
      && ['message_armed', 'receive_task_opened', 'signal_catch_opened'].includes(candidate.kind));
    const signalName = (subscription) => {
      const declared = (model?.signals || []).find((signal) => signal.signalId === subscription.signalDeclarationId);
      return declared?.name || subscription.signalDeclarationId || subscription.signalNamespaceUri || '';
    };
    const subscriptionRow = (subscription) => `<li data-simulation-subscription="${escapeAttr(subscription.subscriptionId)}" data-subscription-kind="${escapeAttr(subscription.kind)}">
        <strong>${escapeHtml(elementName(subscription.nodeId, subscription.nodeName))}</strong> ${chipFor(scopeInstanceText(subscription.scopeId))} · ${escapeHtml(known(SIMULATION_SUBSCRIPTION_KINDS, subscription.kind, 'simulation_subscription_kind'))}
        ${subscription.messageName != null ? `<div>${escapeHtml(text('simulation_sub_message'))}: ${escapeHtml(subscription.messageName)} · ${escapeHtml(text('simulation_sub_key'))}: ${escapeHtml(subscription.correlationKey ?? '')}</div>` : ''}
        ${subscription.kind === 'SignalCatch' ? `<div>${escapeHtml(text('simulation_sub_signal'))}: ${escapeHtml(signalName(subscription))}</div>` : ''}
        ${subscription.kind === 'BoundaryMessage' && armEvent(subscription.subscriptionId)?.data?.attached_to_id ? `<div>${escapeHtml(text('simulation_timer_attached', { node: elementName(armEvent(subscription.subscriptionId).data.attached_to_id) }))}</div>` : ''}
        ${subscription.dueAtMs != null ? `<div>${escapeHtml(text('simulation_sub_timer_due', { time: clockText(subscription.dueAtMs) }))}</div>` : ''}
      </li>`;
    const pendingTimers = timers.filter((timer) => String(timer.status).toLowerCase() === 'pending');
    const raceTimers = (group) => pendingTimers.filter((timer) => group.some((subscription) => subscription.scopeId === timer.scopeId
      && subscription.dueAtMs != null && subscription.dueAtMs === timer.dueAtMs));
    const races = new Map();
    for (const subscription of subscriptions) {
      if (subscription.raceId) races.set(subscription.raceId, [...(races.get(subscription.raceId) ?? []), subscription]);
    }
    const incidentCodes = incidents.map((incident) => incident.code);
    const messageRow = (message) => {
      const state = message.status;
      const when = state === 'Delivered' && message.deliveredAtMs != null ? text('simulation_message_delivered_at', { time: clockText(message.deliveredAtMs) })
        : state === 'Expired' ? text('simulation_message_expired_at', { time: clockText(message.expiresAtMs) })
          : ['Pending', 'Ambiguous', 'Blocked'].includes(state) ? text('simulation_message_expires_at', { time: clockText(message.expiresAtMs) }) : '';
      const candidates = simulationMessageCandidates(subscriptions, message);
      const reached = state === 'Delivered' && message.matchedSubscriptionId ? armEvent(message.matchedSubscriptionId) : null;
      // A pending message tells what will happen to it: it waits for a wait that matches, or it never will be delivered.
      const over = finished || horizonReached;
      const pendingHint = over ? 'simulation_message_never_delivered' : candidates.length ? 'simulation_message_pending_hint' : 'simulation_message_no_wait';
      // A failure is told as a mapping problem only when the run holds that incident; the platform's own words go to a secondary line.
      const failureText = ['Error', 'Blocked', 'Cancelled'].includes(state) && message.lastReason
        ? (/mapping|mapped/i.test(message.lastReason) && !incidentCodes.includes('MESSAGE_MAPPING_ERROR') ? text('simulation_reason_other') : simulationReasonText(message.lastReason)) : '';
      return `<li data-simulation-message="${escapeAttr(message.messageId)}" data-message-status="${escapeAttr(state)}">
        <strong>${escapeHtml(message.messageName)}</strong> · ${escapeHtml(text('simulation_sub_key'))}: ${escapeHtml(message.correlationKey)}
        <tf-chip status="${state === 'Delivered' ? 'ok' : state === 'Error' ? 'err' : state === 'Pending' ? 'info' : 'warn'}">${escapeHtml(known(SIMULATION_MESSAGE_STATUSES, state, 'simulation_message_status'))}</tf-chip>
        ${when ? `<div>${escapeHtml(when)}</div>` : ''}
        ${reached ? `<div data-message-reached>${escapeHtml(text('simulation_message_reached', { node: elementName(reached.nodeId) }))}</div>` : ''}
        ${state === 'Pending' ? `<div class="fb-field-hint" data-message-pending-hint="${over ? 'finished' : candidates.length ? 'match' : 'none'}">${escapeHtml(text(pendingHint))}</div>` : ''}
        ${state === 'Ambiguous' ? `<div class="fb-field-hint" data-message-ambiguous-hint>${escapeHtml(text('simulation_message_ambiguous_hint'))}</div>
          ${candidates.length > 1 ? `<tf-select data-message-candidate="${escapeAttr(message.messageId)}" wrap-selected label="${escapeAttr(text('simulation_message_candidate'))}" value="${escapeAttr(candidates[0].subscriptionId)}" ${busy || finished ? 'disabled' : ''}>
            ${candidates.map((subscription) => `<option value="${escapeAttr(subscription.subscriptionId)}">${escapeHtml(elementName(subscription.nodeId, subscription.nodeName))}</option>`).join('')}</tf-select>` : ''}
          <tf-button variant="secondary" size="sm" data-message-address="${escapeAttr(message.messageId)}" ${busy || finished ? 'disabled' : ''}>${escapeHtml(text('simulation_message_address'))}</tf-button>` : ''}
        ${failureText ? `<div class="fb-field-hint" data-message-failure>${escapeHtml(failureText)}</div>` : ''}
        ${['Error', 'Blocked', 'Cancelled'].includes(state) && message.lastReason ? `<tf-disclosure label="${escapeAttr(text('simulation_support_details'))}"><code>${escapeHtml(message.lastReason)}</code></tf-disclosure>` : ''}
      </li>`;
    };
    const horizonReached = simulationHorizonReached(clock);
    return `<div class="fb-simulation-clock"><span>${escapeHtml(text('simulation_clock_value', { now: clockText(clock.nowMs), end: clockText(clock.horizonMs), step: clock.stepIndex }))}</span>
        <tf-button variant="secondary" size="sm" icon="forward" data-act="trial" data-id="advance" ${lock || (horizonReached ? 'disabled' : '')}>${escapeHtml(text('simulation_advance'))}</tf-button></div>
      <p class="os-hint">${escapeHtml(text('simulation_advance_hint', { tick: Math.max(1, Math.round((clock.tickDurationMs ?? 1000) / 1000)), now: clockText(clock.nowMs), end: clockText(clock.horizonMs) }))}</p>
      ${hasStructure ? `<section class="fb-simulation-section" data-simulation-structure><h3>${escapeHtml(text('simulation_structure'))}</h3>
        <ul class="fb-simulation-awaited">${structure.map((row) => `<li data-simulation-instance="${escapeAttr(row.instance.instanceId)}" data-depth="${row.depth}" style="margin-inline-start: ${row.depth * 20}px">
          <strong>${escapeHtml(row.instance.definitionName)}</strong> v${row.instance.version}
          <tf-chip status="${row.instance.status === 'Completed' ? 'ok' : ['Incident', 'Error'].includes(row.instance.status) ? 'err' : 'info'}">${escapeHtml(known(SIMULATION_STATUSES, row.instance.status, 'simulation_status'))}</tf-chip>
          ${row.call ? `<div data-simulation-call>${escapeHtml(text('simulation_called_by', { node: elementName(row.call.callNodeId, row.call.callNodeName) }))}${row.occurrence ? ` · <span data-call-occurrence>${escapeHtml(text('simulation_occurrence', { ordinal: row.occurrence.ordinal + 1 }))}</span>` : ''}${row.call.local ? ` · ${escapeHtml(text('simulation_call_local'))}` : ''}
            <tf-chip status="${row.call.status === 'Returned' ? 'ok' : row.call.status === 'Waiting' ? 'info' : 'warn'}">${escapeHtml(known(CALL_STATUSES, row.call.status, 'simulation_call_status'))}</tf-chip></div>` : ''}
          ${row.scopes.length ? `<ul>${row.scopes.map((scope) => `<li data-simulation-scope="${escapeAttr(scope.scopeId)}"><strong>${escapeHtml(elementName(scope.subprocessNodeId, scope.subprocessNodeName))}</strong> · ${escapeHtml(text('simulation_scope'))}
            <tf-chip status="${scope.status === 'Completed' ? 'ok' : ['Incident', 'Error'].includes(scope.status) ? 'err' : 'info'}">${escapeHtml(known(SIMULATION_STATUSES, scope.status, 'simulation_status'))}</tf-chip></li>`).join('')}</ul>` : ''}
          ${row.groups.length ? `<ul>${row.groups.map(({ group, occurrences: items }) => {
            const finishedGroup = ['completed', 'cancelled'].includes(looseKey(group.status));
            const sequential = looseKey(group.mode) !== 'multiinstanceparallel';
            const running = items.filter((occurrence) => !OCCURRENCE_DONE.includes(looseKey(occurrence.status)));
            const current = running.length
              ? ` · ${escapeHtml(sequential ? text('simulation_group_current', { ordinal: running[0].ordinal + 1 })
                : text('simulation_group_running', { count: running.length, list: running.map((occurrence) => occurrence.ordinal + 1).join(', ') }))}` : '';
            const progressKey = group.total != null ? 'simulation_group_progress'
              : looseKey(group.mode) !== 'structuredloop' ? 'simulation_group_progress_unknown'
                : group.maxIterations != null ? 'simulation_group_progress_open' : 'simulation_group_progress_loop';
            const list = `<ul>${items.map((occurrence) => `<li data-simulation-occurrence="${escapeAttr(occurrence.occurrenceId)}">${escapeHtml(text('simulation_occurrence', { ordinal: occurrence.ordinal + 1 }))}
                <tf-chip status="${looseKey(occurrence.status) === 'completed' ? 'ok' : 'info'}">${escapeHtml(knownLoose(OCCURRENCE_STATUSES, occurrence.status, 'simulation_occurrence_status'))}</tf-chip></li>`).join('')}</ul>`;
            return `<li data-simulation-group="${escapeAttr(group.groupId)}" data-group-finished="${finishedGroup}"><strong>${escapeHtml(elementName(group.nodeId, group.nodeName))}</strong> · ${escapeHtml(knownLoose(GROUP_MODES, group.mode, 'simulation_group_mode'))}
              <tf-chip status="${looseKey(group.status) === 'completed' ? 'ok' : looseKey(group.status) === 'incident' ? 'err' : 'info'}">${escapeHtml(knownLoose(GROUP_STATUSES, group.status, 'simulation_group_status'))}</tf-chip>
              <div data-group-progress>${escapeHtml(text(progressKey, { done: group.completed, total: group.total ?? 0, max: group.maxIterations ?? 0 }))}${finishedGroup ? '' : current}</div>
              ${finishedGroup ? `<tf-disclosure data-group-occurrences label="${escapeAttr(text('simulation_group_occurrences', { count: items.length }))}">${list}</tf-disclosure>` : list}</li>`;
          }).join('')}</ul>` : ''}
        </li>`).join('')}</ul>
      </section>` : ''}
      ${subscriptions.length ? `<section class="fb-simulation-section" data-simulation-awaited><h3>${escapeHtml(text('simulation_awaited'))}</h3>
        <ul class="fb-simulation-awaited">
          ${subscriptions.filter((subscription) => !subscription.raceId).map(subscriptionRow).join('')}
          ${[...races.entries()].map(([raceId, group]) => `<li data-simulation-race="${escapeAttr(raceId)}"><em>${escapeHtml(text('simulation_race', { count: group.length }))}</em>
            <ul>${group.map(subscriptionRow).join('')}
              ${raceTimers(group).map((timer) => `<li data-simulation-race-timer="${escapeAttr(timer.timerId)}"><strong>${escapeHtml(elementName(timer.nodeId, timer.nodeName))}</strong> · ${escapeHtml(text('simulation_timer_kind_catch'))}
                <div>${escapeHtml(text('simulation_sub_timer_due', { time: clockText(timer.dueAtMs) }))}</div></li>`).join('')}</ul></li>`).join('')}
        </ul>
        ${subscriptions.some((subscription) => subscription.kind === 'SignalCatch') ? `<p class="fb-field-hint" data-simulation-signal-note>${escapeHtml(text('simulation_signal_note'))}</p>` : ''}
      </section>` : ''}
      <section class="fb-simulation-section" data-simulation-message-form><h3>${escapeHtml(text('simulation_send_message'))}</h3>
        ${finished ? `<p data-message-finished>${escapeHtml(text(status === 'Incident' ? 'simulation_message_stopped' : 'simulation_message_finished'))}</p>` : ''}
        <div class="fb-simulation-answer">
          <tf-select data-message-field="pick" wrap-selected label="${escapeAttr(text('simulation_message_pick'))}" hint="${escapeAttr(text('simulation_message_pick_hint'))}" value="${escapeAttr(messageDraft.pick)}" ${lock}>
            <option value="">${escapeHtml(text('simulation_message_free'))}</option>
            ${messageWaits.map((subscription) => `<option value="${escapeAttr(subscription.subscriptionId)}">${escapeHtml(waitLabel(subscription))}</option>`).join('')}
          </tf-select>
          <tf-checkbox data-message-field="exact" label="${escapeAttr(text('simulation_message_exact'))}" ${messageDraft.exact ? 'checked' : ''} ${lock}></tf-checkbox>
          <tf-input data-message-field="name" label="${escapeAttr(text('simulation_message_name'))}" value="${escapeAttr(messageDraft.name)}" ${lock}></tf-input>
          <tf-alert data-message-error="name" tone="danger" hidden></tf-alert>
          <tf-input data-message-field="key" label="${escapeAttr(text('simulation_message_key'))}" value="${escapeAttr(messageDraft.key)}" ${lock}></tf-input>
          <tf-alert data-message-error="key" tone="danger" hidden></tf-alert>
          <section class="fb-process-json"><h4>${escapeHtml(text('simulation_message_payload'))}</h4>
            <tf-code-editor data-message-field="payload" language="json" ${finished ? 'readonly' : ''} aria-label="${escapeAttr(text('simulation_message_payload'))}"></tf-code-editor>
            <p class="fb-field-hint">${escapeHtml(text('simulation_editor_escape_hint'))}</p>
            <tf-alert data-message-error="payload" tone="danger" hidden></tf-alert></section>
          <tf-input data-message-field="ttl" type="number" min="1" max="604800" label="${escapeAttr(text('simulation_message_ttl'))}" hint="${escapeAttr(text('simulation_message_ttl_hint'))}" value="${escapeAttr(messageDraft.ttl)}" ${lock}></tf-input>
          <tf-alert data-message-error="ttl" tone="danger" hidden></tf-alert>
          <tf-alert data-message-error="pick" tone="danger" hidden></tf-alert>
          <tf-button variant="primary" size="sm" data-simulation-message-send ${lock}>${escapeHtml(text('simulation_message_send'))}</tf-button>
          ${messageSentNote ? `<p class="fb-field-hint" data-message-confirmation role="status">${escapeHtml(text('simulation_message_queued_note'))}</p>` : ''}
        </div>
      </section>
      ${messages.length ? `<section class="fb-simulation-section" data-simulation-messages><h3>${escapeHtml(text('simulation_messages', { count: messages.length }))}</h3>
        <ul class="fb-simulation-awaited">${messages.map(messageRow).join('')}</ul></section>` : ''}
      <section class="fb-simulation-section"><h3>${escapeHtml(text('simulation_timers'))}</h3>
        ${timers.length ? timers.map((timer) => {
          const timerStatus = String(timer.status || '').toLowerCase();
          const statusKey = ['pending', 'fired', 'blocked', 'cancelled', 'missed', 'error'].includes(timerStatus)
            ? `simulation_timer_${timerStatus}` : null;
          const due = timer.dueAtMs == null ? '-' : clockText(timer.dueAtMs);
          return `<article class="fb-simulation-timer"><div><strong>${escapeHtml(elementName(timer.nodeId, timer.nodeName))}</strong> ${chipFor(scopeInstanceText(timer.scopeId))} · ${escapeHtml(known(['Start', 'Catch', 'Boundary'], String(timer.kind || ''), 'simulation_timer_kind'))}${timer.attachedToId ? ` · ${escapeHtml(text('simulation_timer_attached', { node: elementName(timer.attachedToId) }))}` : ''}
            <tf-chip status="info">${escapeHtml(statusKey ? text(statusKey) : String(timer.status || ''))}</tf-chip></div>
            <div>${escapeHtml(text('simulation_timer_due'))}: ${escapeHtml(due)} · ${escapeHtml(text('simulation_timer_occurrence'))}: ${escapeHtml(String(timer.occurrence ?? 0))}</div>
          </article>`;
        }).join('') : `<p>${escapeHtml(text('simulation_empty_timers'))}</p>`}
      </section>
      <section class="fb-simulation-section"><h3>${escapeHtml(text('simulation_events'))}</h3>
        ${events.length ? `<ol class="fb-simulation-events">${shownEvents.map((event) => `<li><span>${escapeHtml(timeText(event.atMs))}</span> ${escapeHtml(eventLabel(event))}${event.nodeId ? ` · ${escapeHtml(elementName(event.nodeId, event.nodeName))}` : ''}${multi && instanceText(event.instanceId) ? ` · <em data-event-instance>${escapeHtml(instanceText(event.instanceId))}</em>` : ''}</li>`).join('')}</ol>` : `<p>${escapeHtml(text('simulation_empty_events'))}</p>`}
        ${hiddenEvents > 0 ? `<p data-simulation-events-omitted>${escapeHtml(text('simulation_events_omitted', { count: hiddenEvents }))}</p>` : ''}
        ${view.traceStepsOmitted > 0 ? `<p data-simulation-trace-omitted>${escapeHtml(text('simulation_trace_steps_omitted', { count: view.traceStepsOmitted }))}</p>` : ''}
      </section>`;
  }

  _field(name) { return this.root.querySelector(`[data-message-field="${name}"]`); }

  /** Keeps what stands in the message form before the panel is drawn again. */
  keep() {
    if (!this.root?.querySelector('[data-message-field]')) return;
    const value = (name) => this._field(name)?.value ?? '';
    this.message = { pick: value('pick'), name: value('name'), key: value('key'), payload: value('payload'), ttl: value('ttl'), exact: this._field('exact').checked === true };
  }

  bind(root) {
    this.root = root;
    this._field('payload').value = this.message.payload;
    root.addEventListener('change', (event) => {
      if (event.target.closest?.('[data-message-field]') && this.sent) {
        this.sent = false;
        root.querySelector('[data-message-confirmation]')?.remove();
      }
      if (!event.target.closest?.('[data-message-field="pick"]')) return;
      // Choosing a wait fills the name and key it waits for and addresses exactly that wait.
      const chosen = simulationMessageWaits(this.trial.view.subscriptions).find((wait) => wait.subscriptionId === this._field('pick').value);
      if (chosen) this._address(chosen.subscriptionId, chosen);
      else this._field('exact').checked = false;
    });
    root.addEventListener('click', (event) => {
      const address = event.target.closest('[data-message-address]');
      if (event.target.closest('[data-simulation-message-send]')) this._send();
      if (!address) return;
      const message = this.trial.view.messages.find((entry) => entry.messageId === address.dataset.messageAddress);
      // The new message addresses one of the waits the ambiguous one matched.
      const chosen = root.querySelector(`[data-message-candidate="${CSS.escape(message.messageId)}"]`)?.value || simulationMessageCandidates(this.trial.view.subscriptions, message)[0]?.subscriptionId || '';
      this._address(chosen, message);
      this._field('pick').scrollIntoView?.({ block: 'center' });
    });
  }

  _address(subscriptionId, { messageName, correlationKey }) {
    this._field('pick').value = subscriptionId;
    this._field('name').value = messageName;
    this._field('key').value = correlationKey;
    this._field('exact').checked = !!subscriptionId;
  }

  _send() {
    if (this.trial.busy || simulationFinished(this.trial.view.instance?.status)) return;
    this.keep();
    const read = readMessageDraft(this.message, this.trial.view.subscriptions);
    let first = null;
    this.root.querySelectorAll('[data-message-error]').forEach((alert) => {
      const error = read.errors?.[alert.dataset.messageError];
      if (error) { alert.setAttribute('message', errorMessage(error)); first ??= alert; }
      alert.hidden = !error;
    });
    first?.scrollIntoView?.({ block: 'center' });
    if (read.errors) return;
    const { pick, ...sent } = this.message;
    const { subscriptionId, ...request } = read.request;
    this.trial.run((view) => {
      // A step taken back replays the run, whose waits then have other ids.
      const waits = simulationMessageCandidates(view.subscriptions, request);
      const wait = subscriptionId && (waits.find((entry) => entry.subscriptionId === subscriptionId) ?? waits[0]);
      return ApiBinary.one('processSimulationMessageSendRequest', { simulationId: view.simulationId, ...request, subscriptionId: wait?.subscriptionId ?? null });
    }, () => {
      // What went out is not sent twice by a second press: the wait chosen is released, the name and key stay.
      this.message = { ...sent, pick: '', exact: false };
      this.sent = true;
    });
  }
}
