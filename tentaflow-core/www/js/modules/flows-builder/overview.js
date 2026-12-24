// ===== File: flows-builder/overview.js - the panel while no step is chosen: the flow or the process itself =====
//
// Drawn from the state of the screen; every control carries `data-k="@…"` and every button `data-act`, and the
// screen (flows-builder.js) carries them out. Versions and the row of the flow list are read when first shown.

import { escapeHtml, formatRelative, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { loadUserNames } from '/js/lib/user-names.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { button, icon } from '/js/lib/workspace.js';
import { readFlowList } from '/js/modules/sla/flow-list.js';
import { loadPolicies } from '/js/modules/sla/policies-tab.js';
import { callAddress } from '/js/modules/flows-builder/publication.js';
import { serviceAddress } from '/js/modules/flows-builder/rest-service.js';
import { busConsumerText } from '/js/modules/flows-builder/bus-consumer.js';
import { fieldsHtml } from '/js/modules/flows-builder/process-fields.js';
import { formKey, formOf, isOutdated, ownFields } from '/js/modules/flows-builder/app-form.js';
import { bystanderHtml } from '/js/modules/flows-builder/bystander-panel.js';
import { processBody, processBodyLabels, processHasTimer, processStartEntryLabels } from '/js/modules/flows-builder/bpmn.js';
import { processLifecycleReasonText, processTimerText } from '/js/modules/flows-builder/process-monitor.js';
import { fold, formHtml, hint, keepPlace, link, note, onPanelTab, panelHtml, properties, row, select, textArea, textInput } from '/js/modules/flows-builder/panel.js';

const VERSIONS_PAGE = 25;

/** The state of the pin of a work calendar, or null without a calendar. */
export function calendarPinState(state) {
  const body = processBody(state.canvas.processModel, [], state.canvas.selectedProcessId);
  const { workCalendar: calendar, calendarPin: pin } = body;
  if (!calendar) return null;
  if (!pin) return 'Unpinned';
  if (state.previewVersion !== null) return 'Current';
  const stale = JSON.stringify(pin.calendar) !== JSON.stringify(calendar) || pin.timezoneData?.ianaName !== body.timerTimezone;
  return stale ? 'Stale' : state.definition.calendarPinState ?? 'Current';
}

export class BuilderOverview {
  constructor(state) {
    this.state = state;
    this.tab = 'main';
    this.versions = null;
    this.advanced = false;
    this.bystander = 'author';
  }

  get shown() { return !!this.root?.querySelector('[data-role="overview"]'); }

  /** Draws the panel; the scroll and the control in use stay when it was on screen already. */
  draw(root) {
    this.root = root;
    keepPlace(root, () => {
      const { state } = this;
      const process = state.mode === 'bpmn';
      if (this.tab === 'rest' && !state.canvas.processModel.application) this.tab = 'main';
      const tabs = process
        ? [{ id: 'main', label: I18n.t('bpmn.tab_process') }, ...(state.canvas.processModel.application ? [{ id: 'rest', label: I18n.t('app_form.tab') }] : []), { id: 'fields', label: I18n.t(state.canvas.processModel.application ? 'app_form.own_fields_tab' : 'bpmn.tab_fields'), count: ownFields(state.canvas.processModel).length }, { id: 'versions', label: I18n.t('flows_builder.tab_versions') }]
        : [{ id: 'main', label: I18n.t('flows_builder.tab_flow') }, { id: 'share', label: I18n.t('flows_builder.tab_share') }, { id: 'vars', label: I18n.t('flows_vars.button'), count: state.flowVariables.length }, { id: 'versions', label: I18n.t('flows_builder.tab_versions') }];
      root.innerHTML = panelHtml({ icon: process ? 'workflow' : 'graph', type: I18n.t(process ? 'bpmn.crumb_root' : 'flows_builder.crumb_root'), title: state.name || I18n.t('flows_builder.crumb_empty'), menu: false,
        tabs, tab: this.tab, body: `<div data-role="overview" class="fb-overview">${this._tabHtml()}</div>` });
      onPanelTab(root, (tab) => { this.tab = tab; root.querySelector('[data-role="overview"]').innerHTML = this._tabHtml(); this._loadWhatIsShown(); });
      root.querySelector('[data-role="overview"]').addEventListener('toggle', (event) => { if (event.target.matches('[data-fold]')) this.advanced = event.detail.open; });
    });
    this._loadWhatIsShown();
  }

  refresh() { if (this.shown) this.draw(this.root); }

  _tabHtml() {
    const process = this.state.mode === 'bpmn';
    if (this.tab === 'versions') return this._versionsHtml();
    if (this.tab === 'fields') return fieldsHtml(this.state.canvas.processModel, this.state.readOnly);
    if (this.tab === 'rest') return bystanderHtml(this.state.canvas.getData(), this.state.processOptions.forms, this.bystander, this.state.readOnly);
    if (this.tab === 'share') return this._shareHtml();
    if (this.tab === 'vars') return this._variablesHtml();
    return process ? this._processHtml() : this._flowHtml();
  }

  // ---- a process -----------------------------------------------------------------------------------------

  _processHtml() {
    const { state } = this;
    const { canvas, definition, readOnly } = state;
    const body = processBody(canvas.processModel, [], canvas.selectedProcessId);
    const bodies = [canvas.processModel, ...(canvas.processModel.additionalProcesses ?? [])];
    const labels = processBodyLabels(canvas.processModel);
    const starts = processStartEntryLabels(state.startCatalog, canvas.processModel);
    const zoned = !!body.workCalendar || processHasTimer({ ...body, additionalProcesses: [] });
    const zone = state.timezoneDraft?.processId === canvas.selectedProcessId ? state.timezoneDraft : null;
    const label = (key) => I18n.t(`bpmn.${key}`);
    const form = formHtml([
      row(I18n.t('flows.col_name'), textInput('@name', state.name, I18n.t('flows_builder.name_label'), { disabled: readOnly, placeholder: I18n.t('flows_builder.name_placeholder') })),
      row(I18n.t('flows.col_desc'), textArea('@description', state.description, I18n.t('flows.col_desc'), { disabled: readOnly })),
      this._formRow(),
      bodies.length > 1 && row(label('process_body'), select('@body', bodies.map((entry) => [entry.processId, labels.get(entry.processId)]), canvas.selectedProcessId, label('process_body'))),
      bodies.length > 1 && row(label('process_body_name'), textInput('@body-name', body.processName, label('process_body_name'), { disabled: readOnly })),
      zoned && row(label('timer_timezone'), textInput('@timezone', zone?.text ?? body.timerTimezone, label('timer_timezone'), { disabled: readOnly, placeholder: label('timer_timezone_placeholder'), error: zone?.error })),
      state.startCatalog.length > 1 && row(label('start_entry'), select('@start', [['', label('start_entry_choose')], ...state.startCatalog.map((_, index) => [String(index), starts.get(index)])], state.startEntry, label('start_entry'))),
    ]);
    const pin = calendarPinState(state);
    const timers = state.startCatalog.map((entry) => entry.trigger?.TimerStart?.persistedTimer).filter(Boolean);
    const timer = state.startCatalog[Number(state.startEntry)]?.trigger?.TimerStart?.persistedTimer ?? (timers.length === 1 ? timers[0] : null);
    const publication = definition.archived ? label('archived') : definition.publishedVersion ? I18n.t('bpmn.version_number', { version: definition.publishedVersion }) : label('not_published');
    return `${form}${this._formNote()}${properties([
      [label('published_version'), escapeHtml(publication)],
      this._bindingRow(),
      [label('instances'), link('instances', label('runs_show'))],
      pin && [label('calendar_title'), escapeHtml(I18n.t(`bpmn.calendar_state_${pin.toLowerCase()}`))],
      timer && [label('timer_schedule'), escapeHtml(processTimerText(timer) + (timer.lastReason ? `. ${label('timer_reason')}: ${processLifecycleReasonText(timer.lastReason)}` : ''))],
    ])}${readOnly ? '' : hint(label('overview_hint'))}${fold(I18n.t('flows_builder.advanced'), '', this._advancedHtml(body), this.advanced)}`;
  }

  /** The form of an application the process steers; a process of its own has none. */
  _formRow() {
    const { canvas: { processModel: model }, processOptions: { forms }, readOnly } = this.state;
    if (!forms.length && !model.application) return '';
    const now = model.application ? formKey(model.application) : '';
    const gone = now && !formOf(model, forms) ? [[now, I18n.t('app_form.gone')]] : [];
    return row(I18n.t('app_form.form'), select('@form', [['', I18n.t('app_form.none')], ...gone, ...forms.map((form) => [formKey(form), I18n.t('app_form.choice', { app: form.addonName, form: form.name })])], now, I18n.t('app_form.form'), { disabled: readOnly }));
  }

  _formNote() {
    const { canvas: { processModel: model }, processOptions: { forms }, readOnly } = this.state;
    const form = formOf(model, forms);
    if (readOnly || !isOutdated(model, form)) return '';
    return `${note(I18n.t('app_form.problem_outdated', { form: form.name }))}<div class="os-actions">${button('form-refresh', I18n.t('app_form.refresh'), { icon: 'refresh' })}</div>`;
  }

  /** Whether the records of the form go by this process; an administrator may switch them to it here. */
  _bindingRow() {
    const { canvas: { processModel: model }, processOptions: { forms }, flowId } = this.state;
    const form = formOf(model, forms);
    if (!form) return null;
    const bound = form.bound?.definitionId === flowId;
    const mayBind = !bound && form.candidates.some((candidate) => candidate.definitionId === flowId);
    const text = bound ? I18n.t('app_form.bound_here') : form.bound ? I18n.t('app_form.bound_other', { name: form.bound.name }) : I18n.t('app_form.bound_none');
    return [I18n.t('app_form.bound'), `${escapeHtml(text)}${mayBind ? ` ${link('form-bind', I18n.t('app_form.bind'))}` : ''}`];
  }

  _advancedHtml(body) {
    const { state } = this;
    const { processModel: model } = state.canvas;
    const count = (list) => (list?.length ? String(list.length) : '');
    const variables = Object.keys(processBody(model, state.canvas.processPath, state.canvas.selectedProcessId).variables ?? {}).length;
    const names = ['messages', 'signals', 'errors', 'escalations'].reduce((sum, key) => sum + (model[key]?.length ?? 0), 0);
    const timed = state.startCatalog.some((entry) => entry.trigger?.TimerStart);
    const rows = [
      !state.readOnly && ['variables', 'code', I18n.t('flows_vars.button'), variables ? I18n.t('flows_builder.variables_count', { count: variables }) : I18n.t('flows_builder.none')],
      ['calendar', 'calendar', I18n.t('bpmn.calendar_title'), body.workCalendar?.name ?? I18n.t('bpmn.calendar_none')],
      body.workCalendar && !state.readOnly && ['refresh-calendar', 'refresh', I18n.t('bpmn.calendar_refresh'), ''],
      ['declarations', 'tag', I18n.t('bpmn.declarations'), names ? String(names) : I18n.t('flows_builder.none')],
      ['modeling', 'layers', I18n.t('bpmn.modeling_title'), count(model.collaboration?.participants)],
      !state.readOnly && ['add-body', 'file-code', I18n.t('bpmn.add_process_body'), ''],
      timed && ['schedule', 'clock', I18n.t('bpmn.timer_schedule'), ''],
      ['messages', 'inbox', I18n.t('bpmn.messages'), ''],
    ];
    return `<div class="fb-adv-rows">${rows.filter(Boolean).map(([act, sprite, name, text]) => `<tf-button variant="ghost" data-act="${act}">${icon(sprite)}<span class="fb-adv-text"><b>${escapeHtml(name)}</b>${text ? `<small>${escapeHtml(text)}</small>` : ''}</span>${icon('chevron-right')}</tf-button>`).join('')}</div>`;
  }

  // ---- a flow --------------------------------------------------------------------------------------------

  _flowHtml() {
    const { state } = this;
    const { flowRow, policies } = state;
    const policy = policies?.policies.find((entry) => entry.id === flowRow?.slaPolicyId);
    const consumer = busConsumerText(state.busConsumer);
    const kind = state.flow.isSystem ? 'flows.system_chip' : flowRow?.isFactory ? 'flows.factory_chip' : 'flows_builder.kind_own';
    const mayAssign = policies?.canManage && !state.flow.isSystem;
    return `${formHtml([
      row(I18n.t('flows.col_name'), textInput('@name', state.name, I18n.t('flows_builder.name_label'), { disabled: state.readOnly, placeholder: I18n.t('flows_builder.name_placeholder') })),
      row(I18n.t('flows.col_desc'), textArea('@description', state.description, I18n.t('flows.col_desc'), { disabled: state.readOnly })),
    ])}${properties([
      [I18n.t('sla.col_sla'), flowRow && policies ? `${escapeHtml(policy?.spec.name ?? I18n.t('flows_builder.none'))}${mayAssign ? ` ${link('policy', I18n.t('flows_builder.change'))}` : ''}` : '…'],
      [I18n.t('flows_builder.kind'), escapeHtml(I18n.t(kind))],
      [I18n.t('flows_builder.runs'), link('flow-runs', I18n.t('flows_builder.runs_show'))],
      consumer && [I18n.t('flows_builder.bus'), escapeHtml([consumer.text, consumer.reason].filter(Boolean).join('. '))],
    ])}${state.readOnly ? '' : hint(I18n.t('flows_builder.overview_hint'))}`;
  }

  _shareHtml() {
    const { state } = this;
    const { flowRow, flowAgentTool: tool, flowRestService: service, flowFormApp: app } = state;
    const model = flowRow?.publishedModelName?.trim();
    const card = (sprite, on, title, text, address) => `<div class="fb-share"><i class="fb-own-ico">${icon(sprite)}</i><div><b>${escapeHtml(title)}</b><span class="fb-state ${on ? 'is-ok' : ''}">${escapeHtml(I18n.t(on ? 'flows_builder.share_on' : 'flows_builder.share_off'))}</span><p>${escapeHtml(text)}</p>${address ? `<code>${escapeHtml(address)}</code>` : ''}</div></div>`;
    return `${card('globe', !!model, I18n.t('flow_publication.toggle'), I18n.t('flows_builder.share_model_hint'), model ? callAddress(model) : '')}
      ${card('link', !!(model && service), I18n.t('flow_rest_service.enabled'), I18n.t('flows_builder.share_rest_hint'), model && service ? `POST ${serviceAddress(model)}` : '')}
      ${card('apps', !!app, I18n.t('flow_form_app.enabled'), I18n.t('flows_builder.share_app_hint'))}
      ${card('bot', !!tool, I18n.t('flows_builder.share_tool'), I18n.t('flows_builder.share_tool_hint'), tool ? `flow.${tool.name}` : '')}
      ${state.readOnly ? '' : `<div class="os-actions">${button('publication', I18n.t('flows_builder.share_change'), { icon: 'settings' })}</div>`}`;
  }

  _variablesHtml() {
    const { flowVariables: list, readOnly } = this.state;
    return `${hint(I18n.t('flows_vars.hint'))}<div class="fb-own-list">${list.map((entry) => `<div class="fb-own"><i class="fb-own-ico">${icon('code')}</i><span class="fb-own-text"><b>${escapeHtml(entry.name)}</b><small>${escapeHtml([entry.type ?? 'any', entry.description].filter(Boolean).join('. '))}</small></span></div>`).join('') || hint(I18n.t('flows_vars.empty'))}</div>
      ${readOnly ? '' : `<div class="os-actions">${button('variables', I18n.t('flows_builder.variables_change'), { icon: 'edit' })}</div>`}`;
  }

  // ---- versions -----------------------------------------------------------------------------------------

  _versionsHtml() {
    const { state } = this;
    const process = state.mode === 'bpmn';
    if (!this.versions) return hint(I18n.t('common.loading'));
    const { rows, total } = this.versions;
    const live = process ? state.definition.publishedVersion : null;
    const list = rows.map((entry) => {
      const id = process ? entry.version : entry.id;
      const name = process ? I18n.t('bpmn.version_number', { version: entry.version }) : entry.name || state.name;
      const sub = process ? [new Date(entry.publishedAtMs).toLocaleString(I18n.getLanguage(), { dateStyle: 'medium', timeStyle: 'short' }), entry.note]
        : [formatRelative(entry.createdAtEpoch), this.versions.authors.get(entry.createdBy)];
      const shown = process && entry.version === state.previewVersion;
      return `<div class="fb-own${shown ? ' is-on' : ''}"><i class="fb-own-ico">${icon('history')}</i><span class="fb-own-text"><b>${escapeHtml(name)}${process && entry.version === live ? `<span class="fb-state is-ok">${escapeHtml(I18n.t('bpmn.version_in_force'))}</span>` : ''}</b><small>${escapeHtml(sub.filter(Boolean).join('. '))}</small></span>
        ${process ? button('version-menu', I18n.t('bpmn.version_actions', { version: entry.version }), { id: String(id), icon: 'more', variant: 'ghost', only: 'icon', menu: true }) : state.readOnly ? '' : button('flow-restore', I18n.t('flows_builder.restore'), { id: String(id), icon: 'restore' })}</div>`;
    }).join('');
    const pending = state.dirty && !process ? note(I18n.t('flows_builder.versions_unsaved')) : '';
    return `${pending}${rows.length ? `<div class="fb-own-list">${list}</div>` : hint(I18n.t(process ? 'bpmn.versions_empty' : 'flows_builder.history_empty'))}
      ${rows.length < total ? `<div class="os-actions">${button('versions-more', I18n.t('flows_builder.versions_more'), { icon: 'chevron-down' })}</div>` : ''}`;
  }

  /** A new version appeared or one was restored: the list is read again when it is looked at. */
  forgetVersions() {
    this.versions = null;
    this.refresh();
  }

  async loadVersions() {
    const { state } = this;
    const process = state.mode === 'bpmn';
    const have = this.versions?.rows ?? [];
    try {
      const [response, authors] = process
        ? [await ApiBinary.one('processVersionListRequest', { definitionId: state.flowId, offset: have.length, limit: VERSIONS_PAGE })]
        : await Promise.all([ApiBinary.one('flowVersionListRequest', { flowId: String(state.flowId) }), loadUserNames()]);
      const rows = response.versions ?? [];
      this.versions = process ? { rows: [...have, ...rows], total: response.total } : { rows, total: rows.length, authors };
      this.refresh();
    } catch (error) {
      toast(I18n.t('flows_builder.history_load_error', { error: error.message }), 'error');
    }
  }

  _loadWhatIsShown() {
    if (this.loading) return;
    const { state } = this;
    const load = this.tab === 'versions' && !this.versions ? () => this.loadVersions()
      : state.mode !== 'bpmn' && ['main', 'share'].includes(this.tab) && !state.flowRow ? () => this.loadFlowRow() : null;
    if (!load) return;
    this.loading = true;
    load().finally(() => { this.loading = false; });
  }

  /** What only the flow list knows: the policy, the name it is published under, whether it is a factory flow. */
  async loadFlowRow() {
    const { state } = this;
    const [list, policies] = await Promise.all([readFlowList().catch(() => null), loadPolicies().catch(() => null)]);
    state.flowRow = (list?.flows ?? []).find((flow) => flow.id === String(state.flowId)) ?? { id: String(state.flowId), name: state.name };
    state.policies = policies ?? { policies: [], canManage: false };
    this.refresh();
  }
}
