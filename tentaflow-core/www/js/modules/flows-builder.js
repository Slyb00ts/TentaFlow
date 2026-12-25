// =============================================================================
// Plik: modules/flows-builder.js
// Opis: Edytor przeplywu i procesu BPMN: panel klockow po lewej, diagram,
//       ustawienia po prawej. Tu jest stan ekranu, zapis, publikacja i to, co
//       robia przyciski; ramka, panele, menu i okna maja wlasne pliki w
//       flows-builder/.
// =============================================================================

import { escapeAttr, escapeHtml, toast } from '/js/utils.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { I18n } from '/js/i18n.js';
import { TfWindow } from '/js/components/tf-window.js';
import { topOverlay } from '/js/components/overlay-stack.js';
import { button, icon } from '/js/lib/workspace.js';
import { readFlowList } from '/js/modules/sla/flow-list.js';
import { FlowCanvas } from '/js/modules/flows-builder/canvas.js';
import { FlowPalette } from '/js/modules/flows-builder/palette.js';
import { FlowConfig } from '/js/modules/flows-builder/config.js';
import { BuilderFrame, frameHtml } from '/js/modules/flows-builder/frame.js';
import { BuilderOverview, calendarPinState } from '/js/modules/flows-builder/overview.js';
import { addItems, edgeItems, newLane, nodeItems, openCanvasMenu, openMenu, placeText } from '/js/modules/flows-builder/menus.js';
import { onControls } from '/js/modules/flows-builder/panel.js';
import { openFieldWindow, removeField } from '/js/modules/flows-builder/process-fields.js';
import { formKey, formOf, setCell, takeForm } from '/js/modules/flows-builder/app-form.js';
import { addGrant, setBystander } from '/js/modules/flows-builder/bystander-panel.js';
import { openWholeForm } from '/js/modules/flows-builder/whole-form.js';
import { processDiffers } from '/js/modules/flows-builder/process-diff.js';
import { openProblems, processProblems } from '/js/modules/flows-builder/problems.js';
import { openChanges, openPublish } from '/js/modules/flows-builder/publish-window.js';
import { exportProcess, openProcessImport } from '/js/modules/flows-builder/process-file.js';
import { archiveProcess, assignPolicy, deleteFlow, downloadFlow, downloadImage, newFlow, newProcess, openFlow, openFlowRuns, openProcess, readProcesses, restoreFactoryFlow, takeImport } from '/js/modules/flows-builder/builder-actions.js';
import { openMoveToWork, oldTasks } from '/js/modules/flows-builder/task-move.js';
import { WORK_TABS } from '/js/modules/flows-builder/task-panel.js';
import { defaults, openFormPreview, taskErrorText } from '/js/modules/flows-builder/task-form.js';
import { openVariablesEditor } from '/js/modules/flows-builder/variables.js';
import { currentPublication, openPublicationWindow } from '/js/modules/flows-builder/publication.js';
import { restServiceOf } from '/js/modules/flows-builder/rest-service.js';
import { formAppOf } from '/js/modules/flows-builder/form-app.js';
import { openFlowRun, runBlocker } from '/js/modules/flows-builder/run-text.js';
import { FlowTrial } from '/js/modules/flows-builder/flow-trial.js';
import { resetReferences } from '/js/modules/flows-builder/references.js';
import { explainServiceAccountError } from '/js/modules/flows-builder/bus-consumer.js';
import { checkProcessDocument, processAttentionContainers, processAttentionTargets, processBody, processCommand, processDiagnosticDetail, processDiagnosticSeverity, processDiagnosticText, processDistinctLabels, processElementNames, processElementNode, processExplainError, processHasTimerStart, processImportFlagged, processImportNeedsReview, processIsPristine, processNextAttention, processTimezoneCanonical, processTimezoneGaps, processTimezoneText } from '/js/modules/flows-builder/bpmn.js';
import { openProcessCalendar, openProcessDeclarations, openProcessInstances, openProcessMessageSend, openProcessMessages, openProcessModeling, openProcessRun, openProcessSchedule, openProcessVariables } from '/js/modules/flows-builder/process-monitor.js';
import { ProcessTrial, openTrialData } from '/js/modules/flows-builder/process-simulation.js';
import { simulationErrorText } from '/js/modules/flows-builder/simulation-details.js';
import { simulationUnsupportedSteps } from '/js/modules/flows-builder/simulation-service.js';
import { openProcessImportReview } from '/js/modules/flows-builder/process-import.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-tabs.js';

// The import warnings that a bound implementation settles; any other note on the same element stays open.
const UNBOUND_RELATED_CODES = new Set(['CAMUNDA_SERVICE_UNBOUND', 'CAMUNDA_SERVICE_NO_IMPLEMENTATION', 'CAMUNDA_SUBPROCESS_SCOPE']);
// What an import left for the author: elements with warnings not yet reviewed, the diagnostics behind them,
// and the unbound steps seen so far (a step leaving that set was bound, which settles it).
const emptyAttention = () => ({ flagged: new Set(), notes: new Map(), unbound: new Set() });
// A process is a draft until it is published, so it is kept as it is drawn; saving a flow makes a version.
const SAVE_AFTER = { bpmn: 1200, flow: 10000 };
const LONGEST_LIST = 12;
const STATUS = { draft: 'warn', active: 'ok', archived: '' };
const OLD_SEEN = (id) => `tf_fb_old_seen:${id}`;
const TEXT_ENTRY_TAGS = new Set(['INPUT', 'TEXTAREA', 'SELECT', 'TF-INPUT', 'TF-TEXTAREA', 'TF-SEARCHBOX',
  'TF-COMBOBOX', 'TF-SELECT', 'TF-DATEPICKER', 'TF-MENU', 'TF-MODAL', 'TF-WINDOW', 'DIALOG']);
// Delete and undo must keep working after a click on Save or a palette Enter
// leaves focus on a button, so only elements that consume these keys
// themselves (text fields, pickers, open dialogs and menus) swallow them.
const isTextEntryOrDialog = (element) => element.isContentEditable === true || TEXT_ENTRY_TAGS.has(element.tagName)
  || element.getAttribute?.('role') === 'dialog';

const t = (key, params) => I18n.t(`flows_builder.${key}`, params);
const p = (key, params) => I18n.t(`bpmn.${key}`, params);

function toolsHtml(process) {
  return `<tf-button variant="ghost" size="sm" class="fb-pick" data-act="pick" aria-haspopup="menu">${icon(process ? 'workflow' : 'graph')}<b data-role="title"></b>${icon('chevron-down')}</tf-button>
    <span class="fb-crumbs" data-role="crumbs"></span>
    ${button('undo', t('undo_title'), { variant: 'ghost', icon: 'undo', only: 'icon', cls: 'fb-wide' })}${button('redo', t('redo_title'), { variant: 'ghost', icon: 'redo', only: 'icon', cls: 'fb-wide' })}
    <span class="tf-toolbar-spacer"></span>
    <span class="fb-autosave" data-role="autosave" role="status">${icon('alert')}<span data-role="autosave-text"></span></span>
    <tf-button variant="ghost" size="sm" class="fb-warns" data-act="warnings" hidden>${icon('alert')}<b data-role="warn-count"></b></tf-button>
    ${process ? '' : `<tf-button variant="ghost" size="sm" class="fb-status" data-act="status" aria-haspopup="menu"><span class="fb-state" data-role="status-text"></span>${icon('chevron-down')}</tf-button>`}
    ${button('more', p('more_actions'), { variant: 'ghost', icon: 'more', only: 'icon', menu: true })}
    ${process ? `${button('restore-version', p('version_restore'), { icon: 'restore', narrow: true })}${button('close-preview', p('version_close'), { icon: 'x', narrow: true })}
    ${button('trial-back', p('trial_step_back'), { variant: 'ghost', icon: 'undo', only: 'icon' })}${button('trial-again', p('trial_again'), { variant: 'ghost', icon: 'refresh', narrow: true })}${button('trial-end', p('trial_end'), { icon: 'x', narrow: true })}
    ${button('simulate', p('simulate'), { icon: 'play', narrow: true })}${button('publish', p('publish_open'), { variant: 'primary' })}`
    : `${button('trial', I18n.t('flow_trial.stop'), { id: 'stop', icon: 'x', narrow: true })}${button('trial-end', p('trial_back_to_edit'), { icon: 'x', narrow: true })}${button('run', I18n.t('flow_run.button'), { icon: 'play', narrow: true, title: I18n.t('flow_run.button_title') })}${button('save', t('save'), { variant: 'primary' })}`}`;
}

const barsHtml = (process) => `
  <tf-alert data-role="error" tone="danger" live hidden><div slot="actions">${button('next-draft', p('drafts_next'))}</div></tf-alert>
  ${process ? `<tf-alert data-role="attention" tone="warning" inline-actions live hidden><div slot="actions">${button('next-attention', p('attention_next'), { icon: 'chevron-right' })}</div></tf-alert><span class="fb-sr-only" role="status" aria-live="polite" data-role="attention-status"></span>` : ''}
  <div class="os-bar" data-role="bar" hidden>${icon('lock')}<span class="os-bar-text" data-role="bar-text"></span></div>
  ${process ? `<div class="os-bar fb-trial-bar" data-role="trial" hidden>${icon('play')}<span class="os-bar-text" data-role="trial-text"></span><span class="tf-toolbar-spacer"></span>${button('trial-data', p('trial_change_data'), { variant: 'link' })}</div>
  <div class="os-bar" data-role="old" hidden>${icon('info')}<span class="os-bar-text">${escapeHtml(p('old_bar'))}</span><span class="tf-toolbar-spacer"></span>${button('old-seen', p('old_seen'), { variant: 'ghost' })}${button('old-move', p('old_move'), { icon: 'user' })}</div>` : `<div class="os-bar" data-role="trial" hidden>${icon('alert')}<span class="os-bar-text">${escapeHtml(I18n.t('flow_trial.bar'))}</span></div>`}`;

const FlowBuilderScreen = {
  get title() { return I18n.t('flows.screen_title'); },
  _state: null,

  render({ mode = 'flow' } = {}) {
    const process = mode === 'bpmn';
    return frameHtml({ section: process ? 'bpmn' : 'flow', editor: true, tools: toolsHtml(process), under: barsHtml(process), body: '<div data-role="canvas"></div>' });
  },

  async mount({ flowId, mode = 'flow', history = '' } = {}) {
    // No flow chosen (the route was opened by itself): the list is the real way in.
    if (!flowId) { Router.navigate('flows'); return; }
    const root = document.querySelector('[data-role="shell"]');
    // Whatever an earlier screen left to carry over belongs to its own process only.
    if (this._carry?.flowId !== flowId) { this._carry?.trial?.end?.(); this._carry = null; }
    if (this._review?.flowId !== flowId) this._review = null;
    const state = {
      flowId, mode, root,
      generation: this._mounts = (this._mounts ?? 0) + 1,
      flow: null, name: '', description: '', status: 'draft', startEntry: '', timezoneDraft: null,
      canvas: null, palette: null, config: null, frame: null, overview: null,
      dirty: false, saving: false, editRevision: 0, saveRefusal: '',
      // A system flow is refused by the server on update, so it is opened to be looked at.
      readOnly: false,
      previewVersion: null, published: null, processOptions: null, place: null, problems: [],
      saveCommand: processCommand(), publishCommand: processCommand(),
      templatesMap: new Map(),
      flowVariables: [], flowAgentTool: null, flowRestService: null, flowFormApp: null,
      attention: emptyAttention(), attentionLive: false,
      // The language the screen was drawn in: a different one at unmount means the shell is repainting, not the author leaving.
      language: I18n.getLanguage(),
    };
    this._state = state;
    resetReferences();

    let model;
    try { model = await this._load(state); } catch (error) {
      if (!this._current(state)) return;
      toast(t('load_error', { error: error.message }), 'error');
      Router.navigate('flows', { tab: mode });
      return;
    }
    if (!this._current(state)) return;
    // After a language switch the editor comes back as it was, not as the server last saw it. What is carried is
    // consumed only once this mount has a canvas: a mount torn down before that (a second switch) leaves it for the next.
    const carried = mode === 'bpmn' ? this._carry : null;
    const flowTrial = mode === 'flow' ? this._carry?.trial : null;
    if (carried) model = carried.model;

    const configRoot = root.querySelector('[data-role="config"]');
    state.overview = new BuilderOverview(state);
    state.palette = this._palette(state);
    await state.palette.init();
    if (!this._current(state)) return;
    state.canvas = this._canvas(state);
    state.config = this._config(state, configRoot);
    state.canvas.setTemplates(state.palette.getTemplates());
    if (mode === 'bpmn') state.canvas.setData(model);
    else {
      state.canvas.setData(model.nodes ?? [], model.edges ?? []);
      state.canvas.setBusConsumer(state.busConsumer);
    }
    state.ctx = { canvas: state.canvas, palette: state.palette, mode, waitFor: (place) => this._waitFor(state, place), openBody: (id) => this._enterBody(state, [...state.canvas.processPath, id]),
      openCalled: openProcess, showForm: (id) => this._showForm(state, id) };
    onControls(configRoot, (key, value, control) => {
      // The panel of a trial answers for its own controls.
      if (state.trial) return;
      if (key.startsWith('@')) this._setOwn(state, key, value); else state.config.setControl(key, value, control);
    });
    state.frame = new BuilderFrame(root, { sideRests: () => !state.readOnly, onLayout: () => this._onLayout(state), acts: this._acts(state) });

    const response = mode === 'bpmn' ? takeImport(flowId) : null;
    if (response) this._flagImport(state, response);
    if (carried) {
      state.attention = carried.attention;
      this._syncAttention(state);
      if (carried.dirty) this._markDirty();
    }
    this._carry = null;
    if (mode === 'bpmn' && this._review) this._openImportReview(state, this._review);
    state.onKey = (event) => this._onKey(event);
    document.addEventListener('keydown', state.onKey);
    state.config.renderEmpty();
    this._setAutosave('ok');
    // A trial a language switch closed goes on where it was.
    if (carried?.trial) await this._resumeTrial(state, carried.trial);
    if (flowTrial) this._showFlowTrial(state, flowTrial);
    if (!this._current(state)) return;
    this._sync(state);
    if (history && mode === 'flow') openFlowRuns(await this._flowRow(state));
  },

  // Reads what is edited and answers its drawing.
  async _load(state) {
    if (state.mode === 'bpmn') {
      const [response, options, people, { forms }] = await Promise.all([
        ApiBinary.one('processDefinitionGetRequest', { definitionId: state.flowId }),
        ApiBinary.one('processOptionsRequest', {}),
        ApiBinary.one('processPeopleOptionsRequest', {}),
        ApiBinary.one('processFormListRequest', { locale: I18n.getLanguage() }),
      ]);
      const { definition } = response;
      Object.assign(state, { definition, processOptions: { ...options, people, forms }, name: definition.name, description: definition.description ?? '', readOnly: definition.archived });
      this._takeStarts(state, response.startCatalog);
      if (definition.publishedVersion) state.published = (await ApiBinary.one('processVersionGetRequest', { definitionId: state.flowId, version: definition.publishedVersion })).version;
      return definition.model;
    }
    const detail = await ApiBinary.one('flowDetailRequest', { flowId: String(state.flowId) });
    const graphJson = detail.graphJson || '{"nodes":[],"edges":[]}';
    Object.assign(state, { name: detail.name, description: detail.description ?? '', status: detail.status ?? (detail.enabled ? 'active' : 'draft'),
      readOnly: !!detail.isSystem, busConsumer: detail.busConsumer ?? null, flow: { id: detail.id, graphJson, isSystem: !!detail.isSystem } });
    const graph = JSON.parse(graphJson);
    state.flowVariables = Array.isArray(graph.variables) ? graph.variables : [];
    state.flowAgentTool = graph.agent_tool && typeof graph.agent_tool === 'object' ? graph.agent_tool : null;
    state.flowRestService = restServiceOf(graphJson);
    state.flowFormApp = formAppOf(graphJson);
    return graph;
  },

  _palette(state) {
    return new FlowPalette(state.root.querySelector('[data-role="palette"]'), {
      readOnly: state.readOnly, mode: state.mode, processOptions: state.processOptions,
      canvasRoot: () => state.root.querySelector('[data-role="canvas"]'),
      isOver: () => !!state.frame?.narrow,
      onTemplatesLoaded: (list) => {
        for (const tpl of list) if (!(tpl.preset && state.templatesMap.has(tpl.nodeType))) state.templatesMap.set(tpl.nodeType, tpl);
      },
      onDrop: (tpl, { x, y, edge }) => this._add(state, tpl, { edge, at: state.canvas._clientToWorld(x, y) }),
      // Chosen without a place, a block goes after the selected one.
      onAdd: (tpl) => this._add(state, tpl, state.place ?? { from: state.canvas.selectedIds.size === 1 ? [...state.canvas.selectedIds][0] : null }),
      onAddLane: () => { this._closeDrawer(state); newLane(state.canvas, state.root.querySelector('[data-item="lane"]')); },
    });
  },

  _canvas(state) {
    return new FlowCanvas(state.root.querySelector('[data-role="canvas"]'), {
      readOnly: state.readOnly, mode: state.mode, processOptions: state.processOptions, controls: true,
      onModelReplace: (restored) => {
        state.config?.modelReplaced(restored);
        // A load or an import sets the flags itself afterwards; an undo keeps the ones still open.
        if (!restored) state.attention = emptyAttention();
        if (state.canvas) { this._syncAttention(state); this._syncDraftBanner(state); }
      },
      onChange: () => this._onModelChange(state),
      onSelect: (node, edge, { quiet = false } = {}) => {
        if (!state.canvas) return;
        if (state.trial) { if (node && !quiet && state.trial.pick(node.id)) state.frame.openPanel(true); return; }
        if (node || edge) this._waitFor(state, null);
        this._drawPanel(state);
        if ((node || edge) && !quiet && state.frame.narrow) { state.frame.openPanel(true); if (node) state.canvas.revealNode(node.id); }
      },
      onMenu: (what) => openCanvasMenu(state.ctx, what),
      onOpenBody: (id) => this._enterBody(state, [...state.canvas.processPath, id]),
    });
  },

  _config(state, configRoot) {
    return new FlowConfig(configRoot, {
      readOnly: state.readOnly, mode: state.mode, processOptions: state.processOptions,
      renderOverview: (root) => state.overview.draw(root),
      // Declared flow variables (flow_json.variables) feed the per-node
      // io-mapping editor (§3.12): output_mapping targets must be declared (R10).
      getFlowVariables: () => state.flowVariables,
      getCanvas: () => state.canvas,
      getBusConsumer: () => state.busConsumer,
      // A node's config in the last loaded or saved flow: what the running
      // flow reads under, as opposed to the edit in progress.
      getSavedNodeConfig: (id) => JSON.parse(state.flow.graphJson).nodes?.find((node) => node.id === id)?.config ?? null,
      onConfigChange: (id, patch, edit) => state.canvas.updateNodeConfig(id, patch, edit),
      getAttentionNotes: (id) => (state.attention.flagged.has(id) ? state.attention.notes.get(id) ?? [] : [])
        .map((diagnostic) => ({ text: processDiagnosticText(diagnostic), detail: processDiagnosticDetail(diagnostic) })),
      onAttentionDismiss: (id) => this._dismissAttention(state, id),
      onEdgeChange: (id, patch) => state.canvas.updateEdge(id, patch),
      onLabelChange: (id, label) => state.canvas.updateNodeLabel(id, label),
      onRawConfigChange: (id, config) => {
        const node = state.canvas.node(id);
        if (!node) return;
        node.config = config;
        state.canvas.render();
        this._markDirty();
      },
      onEnterProcess: (id) => this._enterBody(state, [...state.canvas.processPath, id]),
      onShowForm: (id) => this._showForm(state, id),
      onMenu: (anchor) => this._panelMenu(state, anchor),
      onShowFields: () => this._openOverviewTab(state, 'fields'),
      getProblems: (id) => state.problems.filter((problem) => problem.nodeId === id),
      sample: () => state.sample,
      setSample: (sample) => { state.sample = sample; },
      starterUserId: () => state.definition.ownerUserId,
    });
  },

  async unmount() {
    const s = this._state;
    if (!s) return;
    // A shell repaint remounts straight away and reads the server's draft, which must already hold a save in flight;
    // leaving for good does not wait, and no wait lasts longer than a few seconds.
    if (s.inflight && I18n.getLanguage() !== s.language) await Promise.race([s.inflight, new Promise((resolve) => setTimeout(resolve, 5000))]);
    // A mount that never got a canvas has nothing to carry and must not wipe what an earlier one left for the next.
    if (s.canvas) {
      this._carry = s.mode === 'bpmn' && I18n.getLanguage() !== s.language
        ? { flowId: s.flowId, model: s.canvas.getData(), dirty: s.dirty, attention: s.attention, trial: s.trial?.handOver() ?? null } : null;
      if (s.mode === 'flow' && s.trial && I18n.getLanguage() !== s.language) { this._carry = { flowId: s.flowId, trial: s.trial }; s.trial = null; }
      if (!this._carry) this._review = null;
    }
    // The window belongs to this screen's state: a fresh one is drawn after a remount, never a stale one kept.
    if (this._reviewWindow?.isConnected) this._reviewWindow.close(true);
    this._reviewWindow = null;
    clearTimeout(s.saveTimer);
    cancelAnimationFrame(s.syncFrame);
    if (s.onKey) document.removeEventListener('keydown', s.onKey);
    s.trial?.end();
    s.runWindow?.close(true);
    s.frame?.destroy();
    s.palette?.destroy();
    s.canvas?.destroy();
    s.config?.destroy();
    this._state = null;
  },

  async canUnmount() {
    const state = this._state;
    if (!state || !this._hasUnsavedWork(state)) return true;
    if (state.inflight) await state.inflight;
    if (state.operationBusy || state.leaving) return false;
    // A draft of a process is kept without asking; the question is only for what cannot be kept.
    if (state.mode === 'bpmn' && await this._save({ silent: true }) && !this._hasUnsavedWork(state)) return true;
    // An autosave while the question is open would keep what the author is about to discard.
    state.leaving = true;
    let answer;
    try {
      // Only a button is an answer: Escape, the window's close button and the backdrop leave the question open-ended, which means stay.
      answer = await TfWindow.choose({ title: t('unsaved_title'), message: state.saveRefusal || t('unsaved_message'),
        choices: [
          { action: 'stay', label: t('unsaved_stay') },
          { action: 'discard', label: t('unsaved_cancel'), variant: 'danger-solid', icon: 'trash' },
          { action: 'save', label: t('unsaved_confirm'), variant: 'primary' },
        ] });
    } finally { state.leaving = false; }
    if (answer === 'discard') return true;
    return answer === 'save' ? this._save() : false;
  },

  _current(state) { return this._state === state && state.root.isConnected; },

  // A value the inspector refused is not model state, so it never marks the
  // flow dirty; leaving the editor would still lose it, so it counts as unsaved.
  _hasUnsavedWork(state) {
    return state.dirty || !!state.timezoneDraft || (state.mode === 'bpmn' && (state.config?.processDraftProblems().length ?? 0) > 0);
  },

  // ---- what the buttons do ---------------------------------------------------------------------------------

  _acts(state) {
    const { canvas, overview } = state;
    const edits = () => !state.readOnly;
    const field = (id) => canvas.processModel.fields?.find((entry) => entry.id === id);
    const saveFields = (change) => { canvas.updateProcessFields(change(canvas.processModel.fields ?? [])); overview.refresh(); };
    return {
      ...state.config.acts,
      'edge-insert': (el, id) => openMenu(el, addItems(state.ctx, { edge: id })),
      pick: (el) => this._pickMenu(state, el),
      more: (el) => openMenu(el, state.mode === 'bpmn' ? this._processItems(state) : this._flowItems(state)),
      'panel-menu': (el) => this._panelMenu(state, el),
      status: (el) => openMenu(el, Object.keys(STATUS).map((status) => ({ label: t(`status_${status}`), hint: t(`status_${status}_hint`), checked: status === state.status, run: () => { state.status = status; this._markDirty(); } }))),
      undo: () => canvas.undo(),
      redo: () => canvas.redo(),
      warnings: () => this._showProblems(state),
      save: () => this._save(),
      run: (el) => this._runFlow(el),
      simulate: () => this._startTrial(state),
      trial: (_el, id) => state.trial.act(id),
      'trial-data': (el) => this._openTrialData(state, state.trial.params, el),
      'trial-back': () => state.trial.restart(state.trial.done.length - 1),
      'trial-again': () => state.trial.restart(),
      'trial-end': () => this._endTrial(state),
      publish: (el) => this._publish({ anchor: el }),
      crumb: (_el, id) => this._enterBody(state, canvas.processPath.slice(0, Number(id))),
      'lib-cancel': () => this._waitFor(state, null),
      'next-draft': () => this._revealDraft(state, (state.draftCursor ?? 0) + 1),
      'next-attention': () => this._revealAttention(state),
      'old-seen': () => { localStorage.setItem(OLD_SEEN(state.flowId), '1'); this._sync(state); },
      'old-move': (el) => openMoveToWork({ canvas, options: state.processOptions, anchor: el }),
      'close-preview': () => this._loadDraft(),
      'restore-version': () => this._restoreVersion(state.previewVersion),
      // The panel of the flow or the process.
      instances: () => openProcessInstances(state.flowId),
      messages: () => openProcessMessages(state.flowId),
      schedule: () => openProcessSchedule(state.flowId),
      variables: () => this._openVariables(),
      calendar: () => {
        const body = processBody(canvas.processModel, [], canvas.selectedProcessId);
        openProcessCalendar(body.workCalendar ?? null, body.calendarPin ?? null, calendarPinState(state), state.readOnly, (value) => canvas.updateProcessCalendar(value));
      },
      'refresh-calendar': (el) => this._publish({ refreshCalendar: true, anchor: el }),
      declarations: () => openProcessDeclarations(canvas.processModel, state.readOnly, (value) => { if (this._current(state) && edits()) canvas.updateProcessDeclarations(value); }),
      modeling: () => openProcessModeling(canvas.getData(), canvas.processPath, canvas.selectedProcessId, state.readOnly, (value) => { if (this._current(state) && edits()) canvas.updateProcessModeling(value); }),
      'add-body': () => { canvas.addProcessBody(); this._afterBody(state); },
      policy: (el) => assignPolicy(state.flowRow, state.policies.policies, () => { state.flowRow = null; overview.refresh(); }, el),
      'flow-runs': async (el) => openFlowRuns(state.flowRow ?? await this._flowRow(state), el),
      publication: (el) => this._openPublication(el),
      'version-menu': (el, id) => this._versionMenu(state, el, Number(id)),
      'flow-restore': (_el, id) => this._restoreFlowVersion(id),
      'versions-more': () => overview.loadVersions(),
      'field-add': (el) => openFieldWindow(canvas.processModel, null, (saved) => saveFields((list) => [...list, saved]), el),
      'field-edit': (el, id) => openFieldWindow(canvas.processModel, field(id), (saved) => saveFields((list) => list.map((entry) => (entry.id === id ? saved : entry))), el),
      'form-refresh': () => canvas.editModel((model) => takeForm(model, formOf(model, state.processOptions.forms))),
      'form-bind': (el) => this._bindForm(state, el),
      'rest-add': (el) => addGrant(el, { model: canvas.processModel, forms: state.processOptions.forms, who: overview.bystander, change: (edit) => canvas.editModel(edit) }),
      'rest-del': (_el, id) => canvas.editModel((model) => { const rules = model.application[overview.bystander]; rules.edit = rules.edit.filter((entry) => entry.fieldId !== id); }),
      'whole-form': () => this._openWholeForm(state),
      'field-delete': async (_el, id) => { if (await removeField(canvas.processModel, field(id))) saveFields((list) => list.filter((entry) => entry.id !== id)); },
    };
  },

  // The controls of the panel that belong to the flow or the process as a whole.
  _setOwn(state, key, value) {
    if (key === '@body') { state.canvas.navigateProcessBody([], value); this._afterBody(state); return; }
    if (key === '@rest-who') { state.overview.bystander = value; state.overview.refresh(); return; }
    if (key === '@start') { state.startEntry = value; state.overview.refresh(); return; }
    if (state.readOnly) return;
    if (key === '@name') { state.name = value.trim() || state.name; this._markDirty(); this._sync(state); state.overview.refresh(); }
    if (key === '@description') { state.description = value; this._markDirty(); }
    if (key === '@form') { this._chooseForm(state, value); return; }
    if (key.startsWith('@rest.')) { state.canvas.editModel((model) => setBystander(model, key, value)); return; }
    if (key === '@body-name') { state.canvas.updateSelectedProcessName(value); state.overview.refresh(); }
    if (key === '@timezone') { this._commitTimezone(state, value); state.overview.refresh(); }
  },

  /** Another form, or none, takes with it what the process says about the one before; that is asked first. */
  async _chooseForm(state, key) {
    const { canvas, processOptions: { forms } } = state;
    const before = canvas.processModel.application;
    const form = forms.find((entry) => formKey(entry) === key) ?? null;
    if (before) {
      const sure = await TfWindow.confirm({ cls: 'os-window', title: I18n.t('app_form.change_title'), message: I18n.t('app_form.change_hint'), confirmLabel: I18n.t('app_form.change'), cancelLabel: I18n.t('common.cancel'), danger: true });
      if (!this._current(state)) return;
      if (!sure) { state.overview.refresh(); return; }
    }
    canvas.editModel((model) => takeForm(model, form));
  },

  async _bindForm(state) {
    const form = formOf(state.canvas.processModel, state.processOptions.forms);
    try {
      const answer = await ApiBinary.one('processFormBindingSetRequest', { locale: I18n.getLanguage(), addonId: form.addonId, formId: form.formId, definitionId: state.flowId });
      if (!this._current(state)) return;
      Object.assign(form, answer.form);
      state.overview.refresh();
      toast(I18n.t('app_form.bound_now', { form: form.name }), 'success');
    } catch (error) { toast(taskErrorText(error), 'error'); }
  },

  _openWholeForm(state) {
    const { canvas, processOptions: { forms } } = state;
    openWholeForm({ model: () => canvas.getData(), forms, name: state.name, readOnly: state.readOnly,
      edit: (section, column, rule) => canvas.editModel((model) => setCell(model, formOf(model, forms), section, column, rule)),
      go: (column, tab) => {
        if (column.who) { state.overview.bystander = column.who; this._openOverviewTab(state, 'rest'); return; }
        state.config.openTab(tab);
        this._revealElement(state, column.id);
        state.frame.openPanel(true);
      } });
  },

  async _pickMenu(state, anchor) {
    const process = state.mode === 'bpmn';
    let list;
    try { list = process ? await readProcesses() : (await readFlowList()).flows; } catch (error) { toast(t('load_error', { error: error.message }), 'error'); return; }
    if (!this._current(state)) return;
    const idOf = (entry) => (process ? entry.definitionId : entry.id);
    const near = [...list.filter((entry) => idOf(entry) === state.flowId), ...list.filter((entry) => idOf(entry) !== state.flowId && !entry.archived)].slice(0, LONGEST_LIST);
    openMenu(anchor, [
      ...near.map((entry) => ({ label: entry.name, icon: process ? 'workflow' : 'graph', checked: idOf(entry) === state.flowId, run: () => idOf(entry) !== state.flowId && (process ? openProcess : openFlow)(idOf(entry)) })),
      { separator: true },
      { label: process ? p('all_processes') : I18n.t('flows.all_flows'), icon: 'list', run: () => Router.navigate('flows', { tab: state.mode }) },
      process && { label: p('instances'), icon: 'activity', run: () => openProcessInstances(state.flowId) },
      !state.readOnly && { label: t('rename'), icon: 'edit', run: () => this._rename(state) },
      { label: process ? p('new_process') : I18n.t('flows.new_flow_btn'), icon: 'plus', run: () => (process ? newProcess : newFlow)({ anchor }) },
    ]);
  },

  _rename(state) {
    state.overview.tab = 'main';
    state.canvas.clearSelection();
    state.config.renderEmpty();
    state.frame.openPanel(true);
    state.root.querySelector('[data-k="@name"]')?.focus();
  },

  _openOverviewTab(state, tab) {
    state.overview.tab = tab;
    state.canvas.clearSelection();
    state.config.renderEmpty();
    state.frame.openPanel(true);
  },

  _flowItems(state) {
    const open = (tab, key, sprite) => ({ label: key, icon: sprite, run: () => this._openOverviewTab(state, tab) });
    const edits = !state.readOnly;
    const more = state.root.querySelector('[data-act="more"]');
    const row = () => ({ ...state.flowRow, id: String(state.flowId), name: state.name });
    return [
      open('share', t('tab_share'), 'globe'), open('vars', I18n.t('flows_vars.button'), 'code'), open('versions', t('tab_versions'), 'history'),
      { label: `${I18n.t('flow_run.button')}…`, icon: 'play', run: () => this._runFlow(more) },
      { label: I18n.t('flows.history_title_short'), icon: 'activity', run: async () => openFlowRuns(state.flowRow ?? await this._flowRow(state), more) },
      { label: t('download'), icon: 'download', items: [
        { label: t('download_flow'), icon: 'file-code', run: () => downloadFlow(state.name, this._graphJson(state)) },
        { label: t('download_image'), icon: 'image', run: () => downloadImage(state.name, state.canvas.toSvg()) }] },
      edits && { separator: true },
      edits && { label: `${I18n.t('sla.assign.title')}…`, icon: 'gauge', run: async () => { await state.overview.loadFlowRow(); assignPolicy(state.flowRow, state.policies.policies, () => { state.flowRow = null; state.overview.refresh(); }, more); } },
      { label: t('copy'), icon: 'copy', run: () => newFlow({ from: String(state.flowId), anchor: more }) },
      edits && state.flowRow?.isFactory && { label: `${I18n.t('flows.factory_restore')}…`, icon: 'restore', run: async () => { if (await restoreFactoryFlow(row())) { state.dirty = false; openFlow(state.flowId); } } },
      edits && !state.flowRow?.isFactory && { label: `${I18n.t('flows.delete_title')}…`, icon: 'trash', danger: true, run: async () => { if (await deleteFlow(row())) { state.dirty = false; Router.navigate('flows', { tab: 'flow' }); } } },
    ].filter(Boolean);
  },

  _processItems(state) {
    const { canvas, definition } = state;
    const more = state.root.querySelector('[data-act="more"]');
    const edits = !state.readOnly;
    const act = (name) => () => state.frame.acts[name](more, '');
    const changed = state.published && processDiffers(state.published.model, canvas.getData());
    const version = definition.publishedVersion;
    const entry = this._selectedStartEntry(state);
    const runReason = this._runReason(state);
    const message = entry?.trigger?.MessageStart;
    return [
      { label: `${p('run')}…`, icon: 'play', disabled: !!runReason, reason: runReason ?? undefined, run: () => this._runProcess() },
      message && { label: p('send_message'), icon: 'send', disabled: !message.canSend || definition.archived, reason: p('run_reason_no_access'), run: () => openProcessMessageSend({ Start: { definitionId: state.flowId, processId: entry.processId, startNodeId: entry.startNodeId } }, [message.messageName]) },
      { label: p('instances'), icon: 'activity', run: act('instances') },
      { label: t('download'), icon: 'download', items: [
        { label: p('export_xml'), icon: 'file-code', run: () => this._exportProcess() },
        { label: t('download_image'), icon: 'image', run: () => downloadImage(state.name, canvas.toSvg()) }] },
      edits && { label: `${p('import_xml')}…`, icon: 'upload', run: () => this._importProcess() },
      { label: t('advanced'), icon: 'sliders', items: [
        edits && { label: I18n.t('flows_vars.button'), icon: 'code', run: act('variables') },
        { label: p('calendar_title'), icon: 'calendar', run: act('calendar') },
        { label: p('declarations'), icon: 'tag', run: act('declarations') },
        { label: p('modeling_title'), icon: 'layers', run: act('modeling') },
        { label: p('messages'), icon: 'inbox', run: act('messages') },
        state.startCatalog.some((item) => item.trigger?.TimerStart) && { label: p('timer_schedule'), icon: 'clock', run: act('schedule') }].filter(Boolean) },
      { label: t('tab_versions'), icon: 'history', run: () => this._openOverviewTab(state, 'versions') },
      edits && { separator: true },
      edits && { label: p('changes_since'), icon: 'diff', disabled: !changed, reason: p('changes_none'), run: () => openChanges(p('changes_since_version', { version }), state.published.model, canvas.getData()) },
      edits && { label: p('changes_drop'), icon: 'restore', disabled: !changed, reason: p('changes_none'), run: () => this._restoreVersion(version) },
      edits && { label: p('save_now'), icon: 'save', shortcut: 'Mod+S', run: () => this._save() },
      { separator: true },
      { label: t('copy'), icon: 'copy', run: () => newProcess({ from: state.flowId, anchor: more }) },
      { label: `${p(definition.archived ? 'unarchive' : 'archive')}…`, icon: definition.archived ? 'restore' : 'package', run: () => this._archiveProcess() },
    ].filter(Boolean);
  },

  _panelMenu(state, anchor) {
    const { canvas } = state;
    openMenu(anchor, canvas.selectedEdgeId ? edgeItems(state.ctx, canvas.selectedEdgeId) : nodeItems(state.ctx, [...canvas.selectedIds][0]));
  },

  // ---- the panels ----------------------------------------------------------------------------------------

  /** One place waits for a block: the panel with all of them opens and says which. */
  _waitFor(state, place) {
    state.place = place;
    state.palette.waitFor(place ? placeText(state.canvas, place) : '');
    if (place) state.frame.openSide(true);
  },

  _closeDrawer(state) { if (state.frame.narrow) state.frame.openSide(false); },

  _add(state, template, place) {
    this._waitFor(state, null);
    this._closeDrawer(state);
    // A visited task opens on the tab read last; a new one begins at its first question.
    state.config.workTab = WORK_TABS[0];
    state.canvas.addStep(template, place);
  },

  _onLayout(state) {
    if (!state.frame) return;
    // The diagram ends where the sheet of a phone begins, so a step it is about is never under it.
    state.root.querySelector('[data-role="canvas"]').style.bottom = `${state.frame.inset()}px`;
    this._drawDock(state);
  },

  _drawDock(state) {
    const process = state.mode === 'bpmn';
    const { canvas } = state;
    state.frame.drawDock({ side: I18n.t(process ? 'flows_palette.title_steps' : 'flows_palette.title_blocks'), panel: state.trial ? p('trial_kind') : t('tab_config'), panelIcon: state.trial ? 'play' : 'sliders', adds: !state.readOnly,
      tools: state.trial && !process ? [] : state.trial ? [{ act: 'trial-back', label: p('trial_step_back'), icon: 'undo', disabled: !state.trial.done.length }] : state.readOnly ? [] : [{ act: 'undo', label: t('undo_title'), icon: 'undo', disabled: canvas.historyIndex <= 0 }, { act: 'redo', label: t('redo_title'), icon: 'redo', disabled: canvas.historyIndex >= canvas.history.length - 1 }] });
  },

  _drawPanel(state) {
    if (state.trial) return;
    const { canvas, config } = state;
    if (canvas.selectedEdgeId) { config.showEdge(canvas.edges.find((edge) => edge.id === canvas.selectedEdgeId)); return; }
    const node = canvas.selectedIds.size === 1 ? canvas.node([...canvas.selectedIds][0]) : null;
    if (node) config.show(node, state.templatesMap.get(node.type));
    else config.renderEmpty();
  },

  _enterBody(state, path, processId = state.canvas.selectedProcessId) {
    state.canvas.navigateProcessBody(path, processId);
    this._afterBody(state);
  },

  _afterBody(state) {
    state.palette.setProcessDepth(state.canvas.processPath.length);
    this._waitFor(state, null);
    this._drawPanel(state);
    this._sync(state);
  },

  async _showForm(state, id) {
    const { canvas } = state;
    openFormPreview({ model: canvas.getData(), node: canvas.node(id), options: state.processOptions, sample: state.sample });
  },

  // ---- the tool row and the bars --------------------------------------------------------------------------

  _onModelChange(state) {
    this._markDirty();
    if (state.mode === 'bpmn') state.config.refreshRouting(); else state.config.refreshContext();
    state.overview.refresh();
    if (state.attentionLive) this._syncAttention(state);
    this._syncDraftBanner(state);
    this._syncSaveBanner(state);
    // A burst of changes (a drag, typing) is one look at the whole model.
    cancelAnimationFrame(state.syncFrame);
    state.syncFrame = requestAnimationFrame(() => { if (this._current(state)) this._sync(state); });
  },

  /** Brings everything around the diagram in line with the state. */
  _sync(state) {
    const { root, canvas, mode } = state;
    const process = mode === 'bpmn';
    const act = (name) => root.querySelector(`.os-tools [data-act="${name}"]`);
    const show = (name, on) => { act(name).hidden = !on; };
    if (process) {
      state.readOnly = state.definition.archived || state.previewVersion !== null || !!state.operationBusy || !!state.trial;
      if (canvas.readOnly !== state.readOnly) {
        canvas.readOnly = state.readOnly;
        state.config.readOnly = state.readOnly;
        state.palette.setReadOnly(state.readOnly);
        canvas.render();
        this._drawPanel(state);
      }
    }
    if (!process) this._syncFlowTrial(state, show);
    root.querySelector('[data-role="title"]').textContent = state.name;
    act('undo').toggleAttribute('disabled', canvas.historyIndex <= 0);
    act('redo').toggleAttribute('disabled', canvas.historyIndex >= canvas.history.length - 1);
    show('undo', !state.trial && (!state.readOnly || state.operationBusy));
    show('redo', !state.trial && (!state.readOnly || state.operationBusy));
    this._syncProblems(state);
    if (!state.trial) state.config.showProblems();
    if (process) this._syncProcess(state, act, show);
    else {
      const chip = root.querySelector('[data-role="status-text"]');
      chip.textContent = t(`status_${state.status}`);
      chip.className = `fb-state${STATUS[state.status] ? ` is-${STATUS[state.status]}` : ''}`;
      act('status').toggleAttribute('disabled', state.readOnly);
      show('save', !state.readOnly);
      act('save').toggleAttribute('disabled', !state.dirty);
      this._bar(state, state.flow.isSystem ? t('system_readonly') : '');
    }
    this._drawDock(state);
  },

  _syncProcess(state, act, show) {
    const { canvas, definition, previewVersion } = state;
    const preview = previewVersion !== null;
    const { trial } = state;
    for (const name of ['trial-back', 'trial-again', 'trial-end']) show(name, !!trial);
    act('trial-back').toggleAttribute('disabled', !trial?.done.length || trial.busy);
    show('more', !trial);
    state.root.querySelector('[data-role="trial"]').hidden = !trial;
    if (trial) state.root.querySelector('[data-role="trial-text"]').textContent = p('trial_bar', { name: state.processOptions.people.users.find((user) => user.userId === trial.params.starterUserId)?.displayName ?? '' });
    show('restore-version', preview && !definition.archived);
    show('close-preview', preview);
    show('simulate', !preview && !trial && !definition.archived);
    show('publish', !preview && !trial && !definition.archived);
    const unchanged = !!state.published && !state.operationBusy && calendarPinState(state) !== 'Stale' && !processDiffers(state.published.model, canvas.getData());
    act('publish').toggleAttribute('disabled', unchanged || !!state.operationBusy);
    act('publish').setAttribute('title', unchanged ? p('changes_none') : '');
    act('simulate').toggleAttribute('disabled', !!state.operationBusy);
    const shown = preview ? state.previewed : null;
    this._bar(state, shown ? p('preview_bar', { version: previewVersion, date: new Date(shown.publishedAtMs).toLocaleDateString(I18n.getLanguage(), { dateStyle: 'long' }) }) : definition.archived ? p('archived_hint') : '');
    this._syncCrumbs(state);
    state.root.querySelector('[data-role="old"]').hidden = state.readOnly || !oldTasks(canvas.processModel).length || !!localStorage.getItem(OLD_SEEN(state.flowId));
  },

  _bar(state, text) {
    state.root.querySelector('[data-role="bar"]').hidden = !text;
    state.root.querySelector('[data-role="bar-text"]').textContent = text;
  },

  // The sub-processes entered, from the outside in; each but the last leads back to it, the last one leads out.
  _syncCrumbs(state) {
    const { canvas } = state;
    let body = processBody(canvas.processModel, [], canvas.selectedProcessId);
    const elementNames = processElementNames(canvas.processModel);
    const names = canvas.processPath.map((id) => {
      const labels = processDistinctLabels(body.nodes.map((node) => [node.id, elementNames.get(node.id)]));
      body = processBody(body, [id]);
      return labels.get(id);
    });
    const last = names.length - 1;
    const html = names.map((name, index) => `<tf-button variant="ghost" size="sm" class="fb-crumb" data-act="crumb" data-id="${index === last ? index : index + 1}" title="${escapeAttr(p(index === last ? 'leave_subprocess' : 'back_to_subprocess'))}">${icon(index === last ? 'arrow-up' : 'layers')}<b>${escapeHtml(name)}</b></tf-button>`).join('');
    const place = state.root.querySelector('[data-role="crumbs"]');
    if (place.drawn !== html) { place.innerHTML = html; place.drawn = html; }
  },

  _syncProblems(state) {
    const { canvas } = state;
    const process = state.mode === 'bpmn';
    state.problems = state.readOnly ? [] : process ? processProblems(canvas.getData(), state.processOptions)
      : canvas.nodes.flatMap((node) => canvas.missingOf(node).map((name) => ({ tone: 'warn', nodeId: node.id, text: t('problem_missing', { block: canvas.nameOf(node), name }) })));
    if (state.saveRefusal && !state.problems.some((problem) => problem.tone === 'bad')) state.problems.unshift({ tone: 'bad', nodeId: null, text: state.saveRefusal });
    const button = state.root.querySelector('[data-act="warnings"]');
    const count = state.problems.length;
    button.hidden = !count;
    button.classList.toggle('is-bad', state.problems.some((problem) => problem.tone === 'bad'));
    button.setAttribute('aria-label', p('problems_count', { count }));
    button.setAttribute('title', p('problems_count', { count }));
    state.root.querySelector('[data-role="warn-count"]').textContent = String(count);
  },

  _showProblems(state, lead = '') {
    openProblems(state.problems, { lead, go: ({ nodeId, tab }) => {
      if (tab) state.config.openTab(tab);
      if (state.mode === 'bpmn') this._revealElement(state, nodeId);
      else { state.canvas.selectNode(nodeId); state.canvas.revealNode(nodeId); }
    } });
  },

  // ---- a process: versions, running, publishing -------------------------------------------------------------

  async _processOperation(action) {
    const state = this._state;
    if (!state || !this._current(state) || state.operationBusy) return;
    state.operationBusy = true;
    // The banner follows the refused fields, not the operations: it stays while one is still refused.
    if (state.saveProblem !== 'draftsSave' && state.saveProblem !== 'draftsPublish') this._clearSaveProblem(state);
    this._sync(state);
    try { await action(state); } catch (error) {
      if (this._current(state)) this._reportProblem(state, p('request_error', { error: this._explain(state, error) }), 'request');
    } finally {
      state.operationBusy = false;
      if (this._current(state)) this._sync(state);
    }
  },

  async _publish({ refreshCalendar = false, anchor = null } = {}) {
    const state = this._state;
    if (!state || state.readOnly) return;
    if (state.inflight) await state.inflight;
    this._clearSaveProblem(state);
    const drafts = this._draftSaveProblem(state, 'bpmn.publish_drafts_refused');
    if (drafts) {
      this._reportProblem(state, drafts, 'draftsPublish');
      this._revealDraft(state, 0);
      return;
    }
    // What the server would refuse is told here, by name, before it is asked.
    this._syncProblems(state);
    if (state.problems.some((problem) => problem.tone === 'bad')) { this._showProblems(state, p('publish_blocked')); return; }
    if (this._hasUnsavedWork(state) && !await this._save()) return;
    if (!this._current(state) || state.dirty) return;
    const draft = state.canvas.getData();
    const stale = calendarPinState(state) === 'Stale';
    const repin = stale || (refreshCalendar && !!processBody(draft, [], state.canvas.selectedProcessId).workCalendar);
    const zones = [draft, ...(draft.additionalProcesses ?? [])].filter((body) => body.nodes.some((node) => node.kind?.TimerStart)).map((body) => body.timerTimezone);
    const warnings = [...state.problems.map((problem) => problem.text), repin && p('calendar_refresh_hint'), processHasTimerStart(draft) && p('timer_publish_hint', { timezone: [...new Set(zones)].join(', ') })].filter(Boolean);
    const count = async (status) => (await ApiBinary.one('processInstanceListRequest', { definitionId: state.flowId, offset: 0, limit: 1, status, scope: 'Owned' })).total;
    const running = state.published ? (await Promise.all(['Running', 'Waiting', 'Incident'].map(count)).catch(() => [])).reduce((sum, total) => sum + total, 0) : 0;
    if (!this._current(state)) return;
    openPublish({ name: state.name, version: (state.definition.publishedVersion ?? 0) + 1, published: state.published?.model ?? null, draft, warnings, running, anchor,
      publish: async (note) => {
        const command = state.publishCommand({ definitionId: state.flowId, expectedRevision: state.definition.draftRevision, note, ...(repin ? { repinCalendar: true } : {}) });
        let response;
        try { response = await ApiBinary.one('processDefinitionPublishRequest', command); } catch (error) { throw new Error(this._explain(state, error)); }
        if (!this._current(state)) return;
        state.definition = { ...response.definition, model: response.version.model };
        state.published = response.version;
        state.canvas.adoptPublishedProcessModel(response.version.model);
        // A published process is one its form may be bound to, so the forms are read anew with the starts.
        const [{ startCatalog }, { forms }] = await Promise.all([
          ApiBinary.one('processDefinitionGetRequest', { definitionId: state.flowId }),
          ApiBinary.one('processFormListRequest', { locale: I18n.getLanguage() }),
        ]);
        if (!this._current(state)) return;
        state.processOptions.forms = forms;
        this._takeStarts(state, startCatalog);
        state.overview.forgetVersions();
        this._sync(state);
      } });
  },

  // Why the chosen entry cannot be started by hand now, or null.
  _runReason(state) {
    const { definition } = state;
    const entry = this._selectedStartEntry(state);
    const key = !definition.publishedVersion ? 'run_reason_unpublished' : definition.archived ? 'run_reason_archived' : !entry ? 'run_reason_choose_entry'
      : entry.trigger?.TimerStart ? 'timer_start_manual_hint' : entry.trigger?.MessageStart ? 'message_start_manual_hint' : !entry.trigger?.Start?.canStart ? 'run_reason_no_access' : null;
    return key && p(key);
  },

  async _runProcess() {
    this._warnIgnoredDrafts(this._state);
    await this._processOperation(async (state) => {
      const version = state.previewVersion ?? state.definition.publishedVersion;
      const response = await ApiBinary.one('processVersionGetRequest', { definitionId: state.flowId, version });
      if (!this._current(state)) return;
      const entry = this._selectedStartEntry(state);
      const selected = response.startCatalog.find((candidate) => candidate.processId === entry?.processId && candidate.startNodeId === entry?.startNodeId);
      if (!selected?.trigger?.Start?.canStart) throw new Error(p('start_entry_changed'));
      openProcessRun({ ...state.definition, model: response.version.model }, [response.version], response.startCatalog, selected);
    });
  },

  // ---- a trial of the draft: nothing is sent and no case is made ------------------------------------------

  async _startTrial(state) {
    if (state.inflight) await state.inflight;
    this._syncProblems(state);
    if (state.problems.some((problem) => problem.tone === 'bad')) { this._showProblems(state, p('trial_blocked')); return; }
    if (this._hasUnsavedWork(state) && !await this._save()) return;
    if (!this._current(state) || state.trial) return;
    const starts = this._trialStarts(state);
    if (!starts.length) { toast(p('simulation_reason_no_manual_start'), 'warning'); return; }
    const params = { start: 0, starterUserId: state.sample?.starterUserId ?? state.definition.ownerUserId, awayUserIds: state.sample?.awayUserIds ?? [], variables: { ...defaults(state.canvas.processModel), ...(state.sample?.variables ?? {}) } };
    // With one start and nothing the engine cannot run there is nothing to ask about first.
    if (starts.length > 1 || simulationUnsupportedSteps(state.canvas.getData()).length) this._openTrialData(state, params, state.root.querySelector('[data-act="simulate"]'));
    else await this._beginTrial(state, params).catch((error) => toast(simulationErrorText(error, state.canvas.getData(), { atStart: true }), 'error'));
  },

  _trialStarts(state) {
    const model = state.canvas.getData();
    return [model, ...(model.additionalProcesses ?? [])].flatMap((body) => body.nodes.filter((node) => node.kind === 'Start')
      .map((node) => ({ processId: body.processId, startNodeId: node.id, startNodeName: node.name, trigger: { Start: { canStart: true } } })));
  },

  _openTrialData(state, params, anchor) {
    openTrialData({ definition: { ...state.definition, name: state.name, model: state.canvas.getData() }, starts: this._trialStarts(state), people: state.processOptions.people, params, anchor,
      begin: (chosen) => this._beginTrial(state, chosen) });
  },

  _trialOptions(state) {
    return { people: state.processOptions.people, forms: state.processOptions.forms, onChange: () => this._syncTrial(state),
      onShow: (nodeId) => { if (processElementNode(state.canvas.processModel, nodeId)) this._revealElement(state, nodeId); } };
  },

  async _beginTrial(state, params) {
    const trial = new ProcessTrial(state.root.querySelector('[data-role="config"]'), { ...this._trialOptions(state), params, starts: this._trialStarts(state),
      definition: { ...state.definition, name: state.name, model: state.canvas.getData() } });
    await trial.begin();
    if (!this._current(state)) { trial.end(); return; }
    state.trial?.end();
    this._showTrial(state, trial);
  },

  async _resumeTrial(state, { carried, ...rest }) {
    const trial = new ProcessTrial(state.root.querySelector('[data-role="config"]'), { ...this._trialOptions(state), ...rest });
    // A run the server has dropped meanwhile is over; the editor is simply back.
    try { await trial.resume(carried); } catch (error) { console.warn('[simulation] could not resume the run:', error); return; }
    if (this._current(state)) this._showTrial(state, trial); else trial.end();
  },

  _showTrial(state, trial) {
    state.trial = trial;
    this._waitFor(state, null);
    state.config.stop();
    state.canvas.clearSelection();
    this._sync(state);
    state.frame.openSide(false);
    state.frame.openPanel(true);
    trial._settle();
    if (!state.frame.narrow) state.canvas.fitToContent();
  },

  // ---- a real run of the flow, one block at a time ---------------------------------------------------------

  _startFlowTrial(state, flow, text) {
    const trial = new FlowTrial({ flow, text });
    this._showFlowTrial(state, trial);
    trial.begin().catch(() => { if (this._current(state)) this._endTrial(state); toast(I18n.t('flow_run.state.not_sent'), 'error'); });
  },

  _showFlowTrial(state, trial) {
    trial.attach({ host: state.root.querySelector('[data-role="config"]'), canvas: state.canvas, onChange: () => this._syncTrial(state), onShow: (id) => state.canvas.revealNode(id),
      onAgain: () => { this._endTrial(state); this._runFlow(state.root.querySelector('[data-act="run"]'), trial.text); } });
    this._showTrial(state, trial);
  },

  _syncFlowTrial(state, show) {
    const { root, trial, canvas } = state;
    // What runs is the flow as saved, so it is not changed under the run.
    state.readOnly = !!trial || state.flow.isSystem;
    if (canvas.readOnly !== state.readOnly) {
      canvas.readOnly = state.readOnly;
      state.config.readOnly = state.readOnly;
      state.palette.setReadOnly(state.readOnly);
      canvas.render();
    }
    show('trial', !!trial && !trial.outcome);
    show('trial-end', !!trial?.outcome);
    for (const name of ['more', 'run', 'status']) show(name, !trial);
    root.querySelector('[data-role="autosave"]').hidden = !!trial;
    root.querySelector('[data-role="trial"]').hidden = !trial;
  },

  _syncTrial(state) {
    if (!state.trial) return;
    state.canvas.setRuntimeOverlay(state.trial.overlay());
    this._sync(state);
  },

  _endTrial(state) {
    const { trial } = state;
    if (!trial) return;
    state.trial = null;
    trial.end();
    state.canvas.setRuntimeOverlay(null);
    this._sync(state);
    this._drawPanel(state);
    state.frame.openSide(!state.frame.narrow);
    if (state.frame.narrow) state.frame.openPanel(false);
    state.canvas.openView();
  },

  async _archiveProcess() {
    const state = this._state;
    if (state.operationBusy || state.previewVersion !== null) return;
    if (this._hasUnsavedWork(state) && !await this._save()) return;
    await this._processOperation(async () => {
      const definition = await archiveProcess({ ...state.definition, name: state.name });
      if (!definition || !this._current(state)) return;
      state.definition = { ...definition, model: state.definition.model };
      this._takeStarts(state, (await ApiBinary.one('processDefinitionGetRequest', { definitionId: state.flowId })).startCatalog);
    });
  },

  // Leaves the preview of a version for the draft as the server keeps it.
  async _loadDraft() {
    await this._processOperation(async (state) => {
      const response = await ApiBinary.one('processDefinitionGetRequest', { definitionId: state.flowId });
      if (!this._current(state)) return;
      state.definition = response.definition;
      state.previewVersion = null;
      state.canvas.setData(response.definition.model);
      this._takeStarts(state, response.startCatalog);
      this._afterReplace(state);
    });
  },

  async _showVersion(version) {
    const state = this._state;
    if (state.inflight) await state.inflight;
    if (state.previewVersion === null && this._hasUnsavedWork(state) && !await this._save()) return;
    await this._processOperation(async () => {
      const response = await ApiBinary.one('processVersionGetRequest', { definitionId: state.flowId, version });
      if (!this._current(state)) return;
      state.previewVersion = version;
      state.previewed = response.version;
      state.canvas.setData(response.version.model);
      this._takeStarts(state, response.startCatalog);
      this._afterReplace(state);
    });
  },

  /** Makes the draft what a version was; what the draft held is lost, so it is asked for. */
  async _restoreVersion(version) {
    const state = this._state;
    if (state.definition.archived) return;
    const sure = await TfWindow.confirm({ cls: 'os-window', title: p('version_restore_title', { version }), message: p('version_restore_hint'), confirmLabel: p('version_restore'), cancelLabel: I18n.t('common.cancel') });
    if (!sure || !this._current(state)) return;
    if (state.previewVersion !== null) await this._loadDraft();
    let restored = null;
    await this._processOperation(async () => { restored = (await ApiBinary.one('processVersionGetRequest', { definitionId: state.flowId, version })).version; });
    if (!restored || !this._current(state)) return;
    state.canvas.setData(restored.model);
    this._afterReplace(state);
    this._markDirty();
    toast(p('version_restored', { version }), 'success');
  },

  _afterReplace(state) {
    state.timezoneDraft = null;
    state.palette.setProcessDepth(0);
    state.config.renderEmpty();
    this._sync(state);
  },

  _versionMenu(state, anchor, version) {
    const compare = async () => {
      const { version: old } = await ApiBinary.one('processVersionGetRequest', { definitionId: state.flowId, version });
      openChanges(p('changes_since_version', { version }), old.model, state.previewVersion === null ? state.canvas.getData() : state.definition.model);
    };
    openMenu(anchor, [
      { label: p('version_show'), icon: 'eye', run: () => this._showVersion(version) },
      { label: p('version_compare'), icon: 'diff', run: () => compare().catch((error) => toast(p('request_error', { error: error.message }), 'error')) },
      !state.definition.archived && { label: p('version_restore'), icon: 'restore', run: () => this._restoreVersion(version) },
    ]);
  },

  _takeStarts(state, catalog) {
    state.startCatalog = catalog;
    // The only entry there is needs no choosing.
    if (!catalog[Number(state.startEntry || -1)]) state.startEntry = catalog.length === 1 ? '0' : '';
  },

  _selectedStartEntry(state) { return state.startEntry === '' ? undefined : state.startCatalog[Number(state.startEntry)]; },

  // ---- files -----------------------------------------------------------------------------------------------

  async _exportProcess() {
    const state = this._state;
    const preview = state.previewVersion !== null;
    if (!preview && this._hasUnsavedWork(state) && !await this._save()) return;
    await this._processOperation(() => exportProcess(state.flowId, state.name, state.previewVersion));
  },

  _importProcess(initialXml = '') {
    const state = this._state;
    openProcessImport({ subject: state.name, note: p('import_hint'), initialXml, anchor: state.root.querySelector('[data-act="more"]'),
      canRead: () => this._current(state) && !state.readOnly,
      onRead: async (response, xml) => {
        // A clean import has nothing to read; anything else is shown before a single element is loaded.
        if (processImportNeedsReview(response)) { this._openImportReview(state, { response, xml, loaded: false }); return undefined; }
        if (!await this._loadImport(state, response)) throw new Error(p('import_not_loaded'));
        return { message: p('imported_draft') };
      } });
  },

  _openImportReview(state, { response, xml, loaded }) {
    this._review = { flowId: state.flowId, response, xml, loaded };
    this._reviewWindow = openProcessImportReview({ response, loaded, returnFocus: state.root.querySelector('[data-act="more"]'),
      onImport: async () => {
        const done = await this._loadImport(state, response);
        if (done && this._review?.response === response) this._review.loaded = true;
        return done;
      },
      onReveal: (row) => this._revealElement(state, row.nodeId),
      onBack: () => this._importProcess(xml),
      onDismiss: () => { if (state.generation === this._mounts && this._review?.response === response) this._review = null; } });
  },

  // Replaces the draft with an imported model; the replaced draft cannot be
  // undone, hence the question when the editor holds a drawing at all (the
  // autosave clears the dirty flag within seconds).
  async _loadImport(state, response) {
    const gone = () => {
      if (this._current(state) && !state.readOnly) return false;
      toast(p('editor_changed'), 'warning');
      return true;
    };
    if (gone()) return false;
    if ((state.dirty || !processIsPristine(state.canvas.getData())) && !await TfWindow.confirm({ cls: 'os-window', title: p('import_replace_title'), message: p('import_replace_hint'),
      confirmLabel: p('import_as_draft'), cancelLabel: I18n.t('common.cancel') })) return false;
    if (gone()) return false;
    state.canvas.setData(response.model);
    this._flagImport(state, response);
    this._afterReplace(state);
    this._markDirty();
    return true;
  },

  // The import is the author's consent to what it translated, so the elements it flagged are marked afterwards.
  _flagImport(state, response) {
    const notes = new Map();
    for (const diagnostic of response.diagnostics || []) {
      if (processDiagnosticSeverity(diagnostic) !== 'warning') continue;
      const where = processElementNode(response.model, diagnostic.elementId);
      if (where) notes.set(where.nodeId, [...(notes.get(where.nodeId) ?? []), diagnostic]);
    }
    state.attention = { flagged: processImportFlagged(response.model, response.diagnostics), notes, unbound: new Set() };
    this._syncAttention(state);
  },

  // ---- what is refused or waits for a look ----------------------------------------------------------------

  // What the author typed and the inspector refused cannot be saved, and saving
  // around it would drop it unseen: the save says so and names the node.
  _draftSaveProblem(state, headingKey = 'bpmn.save_drafts_refused') {
    const drafts = state.mode === 'bpmn' ? state.config.processDraftProblems() : [];
    return drafts.length ? [I18n.t(headingKey), ...drafts].join('\n') : null;
  },

  // Takes the author to the refused field `index` (wrapping): its body and
  // sub-processes are entered, the step is selected and the field takes focus.
  // Two steps of one name are told apart by being shown, one at a time.
  _revealDraft(state, index) {
    const targets = state.config.processDraftTargets();
    if (!targets.length) return;
    state.draftCursor = ((index % targets.length) + targets.length) % targets.length;
    const target = targets[state.draftCursor];
    this._goTo(state, target);
    state.canvas.selectNode(target.nodeId);
    state.config.focusDraftField(target.nodeId, target.field);
  },

  _goTo(state, { processId, path }) {
    const { canvas } = state;
    if (canvas.selectedProcessId !== processId || canvas.processPath.join('/') !== path.join('/')) this._enterBody(state, path, processId);
  },

  // The banner and the canvas marks follow the model: an element leaves the
  // list when its Service task gets an implementation or the author reviews it,
  // and the banner goes with the last one.
  _syncAttention(state) {
    if (state.mode !== 'bpmn') return;
    const model = state.canvas.getData();
    let targets = processAttentionTargets(model, state.attention.flagged);
    // The warning about an unbound step is the unboundness: once the step is bound it is settled, whatever else was said.
    const unboundNow = new Set(targets.filter((target) => target.reasons.includes('unbound')).map((target) => target.nodeId));
    let settled = false;
    for (const id of state.attention.unbound) {
      if (unboundNow.has(id)) continue;
      state.attention.unbound.delete(id);
      settled = true;
      // Binding answers what was said about the missing implementation, and only that.
      const rest = (state.attention.notes.get(id) ?? []).filter((diagnostic) => !UNBOUND_RELATED_CODES.has(diagnostic.code));
      if (rest.length) state.attention.notes.set(id, rest);
      else { state.attention.flagged.delete(id); state.attention.notes.delete(id); }
    }
    for (const id of unboundNow) state.attention.unbound.add(id);
    if (settled) targets = processAttentionTargets(model, state.attention.flagged);
    state.canvas.setAttentionIds(new Set(targets.filter((target) => target.reasons.includes('warning')).map((target) => target.nodeId)),
      processAttentionContainers(targets));
    state.attentionLive = targets.length > 0;
    const banner = state.root.querySelector('[data-role="attention"]');
    banner.hidden = !targets.length;
    // The warnings of an import are not part of the model: they are listed only until the editor is left.
    const session = state.attention.flagged.size ? ` ${p('attention_session_note')}` : '';
    banner.setAttribute('message', p('attention_banner', { count: targets.length }) + session);
  },

  _revealAttention(state) {
    const { canvas } = state;
    const targets = processAttentionTargets(canvas.getData(), state.attention.flagged);
    const target = processNextAttention(targets, [...canvas.selectedIds][0]);
    if (!target) return;
    this._revealElement(state, target.nodeId);
    // Focus stays on the button so the next press works from the keyboard; the status says where the jump went.
    const names = processElementNames(canvas.getData());
    state.root.querySelector('[data-role="attention-status"]').textContent = p('attention_selected',
      { name: names.get(target.nodeId) ?? target.nodeId, position: targets.indexOf(target) + 1, total: targets.length });
  },

  // Enters the body that holds the element and selects it, as the jump to a refused field does.
  _revealElement(state, nodeId) {
    if (!this._current(state)) return;
    const where = processElementNode(state.canvas.getData(), nodeId);
    if (!where) return;
    this._goTo(state, where);
    state.canvas.selectNode(nodeId);
    state.canvas.revealNode(nodeId);
  },

  _dismissAttention(state, nodeId) {
    if (!this._current(state) || state.readOnly) return;
    state.attention.flagged.delete(nodeId);
    state.attention.notes.delete(nodeId);
    this._syncAttention(state);
    if (state.canvas.selectedIds.has(nodeId)) this._drawPanel(state);
  },

  // ---- saving ----------------------------------------------------------------------------------------------

  _markDirty() {
    const s = this._state;
    if (!s || s.readOnly) return;
    s.dirty = true;
    s.editRevision += 1;
    this._setAutosave('pending');
    s.root.querySelector('.os-tools [data-act="save"]')?.removeAttribute('disabled');
    this._scheduleSave(s);
  },

  _scheduleSave(s) {
    // A process waits for a pause in the work; a flow is kept at a steady pace, so typing on does not put it off.
    if (s.mode === 'bpmn') clearTimeout(s.saveTimer);
    else if (s.saveTimer) return;
    s.saveTimer = setTimeout(() => {
      s.saveTimer = null;
      if (!this._current(s) || !s.dirty || s.readOnly || s.leaving) return;
      // Half a sentence is not worth a version of the flow: the save waits for the text to rest.
      if (s.config.typing) this._scheduleSave(s); else this._save({ silent: true });
    }, SAVE_AFTER[s.mode]);
  },

  // The state of the save in one place. "Saved" is said to a screen reader only: on the screen the button says it.
  _setAutosave(kind, reason = '') {
    const s = this._state;
    if (!s) return;
    const el = s.root.querySelector('[data-role="autosave"]');
    const text = kind === 'pending' ? t('autosave_pending') : kind === 'error' ? t('autosave_error') : kind === 'blocked' ? t('autosave_blocked') : t('autosave_saved');
    el.dataset.state = kind;
    el.setAttribute('title', reason || text);
    s.root.querySelector('[data-role="autosave-text"]').textContent = text;
  },

  // Takes a typed time zone into the model, as the engine spells it. What is
  // not a zone stays in the field with its reason: it is never replaced by the
  // saved value behind the author's back.
  _commitTimezone(state, typed) {
    const canonical = processTimezoneCanonical(typed.trim());
    if (canonical === null) {
      state.timezoneDraft = { processId: state.canvas.selectedProcessId, text: typed, error: p('timer_timezone_invalid', { zone: typed.trim() }) };
      return;
    }
    state.timezoneDraft = null;
    const body = processBody(state.canvas.processModel, [], state.canvas.selectedProcessId);
    if (canonical !== (body.timerTimezone || '')) state.canvas.updateProcessTimezone(canonical);
  },

  async _save({ silent = false } = {}) {
    const s = this._state;
    if (!s || s.readOnly) return false;
    if (s.saving) {
      await s.inflight;
      if (!this._current(s)) return false;
      if (!s.dirty) return !s.saveRefusal;
    }
    clearTimeout(s.saveTimer);
    s.saveTimer = null;
    const process = s.mode === 'bpmn';
    if (s.timezoneDraft) {
      this._refuseSave(s, s.timezoneDraft.error, silent);
      if (!silent) { this._goTo(s, { processId: s.timezoneDraft.processId, path: [] }); this._showOwn(s, '@timezone'); }
      return false;
    }
    const drafts = this._draftSaveProblem(s);
    if (drafts) {
      this._refuseSave(s, drafts, silent, 'draftsSave');
      if (!silent) this._revealDraft(s, 0);
      return false;
    }
    // The server checks the same; told here, it names the element and saves a round trip.
    // A protection block without its recipient or purpose is still being filled in, not broken: a save of its own
    // waits and says so by the tools, a save the author asked for names the block.
    const unfinished = s.canvas.protectionProblems();
    if (silent && unfinished.length) { this._setAutosave('blocked', unfinished[0]); return false; }
    const errors = [...unfinished, ...s.canvas.validate()];
    if (errors.length) {
      this._refuseSave(s, this._errorsText(errors), silent);
      if (!silent && process) this._revealMissingTimezone(s, errors);
      return false;
    }
    s.saving = true;
    let finish;
    s.inflight = new Promise((resolve) => { finish = resolve; });
    const { editRevision } = s;
    try {
      if (process) await this._sendProcess(s);
      else await this._sendFlow(s);
      if (!this._current(s)) return true;
      s.dirty = s.editRevision !== editRevision;
      this._clearSaveProblem(s);
      this._setAutosave(s.dirty ? 'pending' : 'ok');
      this._sync(s);
      if (!silent) toast(process ? p('saved') : t('save_success'), 'success');
      return true;
    } catch (error) {
      if (this._current(s)) this._refuseSave(s, this._explain(s, error), silent);
      return false;
    } finally {
      s.saving = false;
      s.inflight = null;
      finish();
    }
  },

  async _sendProcess(s) {
    const model = s.canvas.getData();
    checkProcessDocument(JSON.stringify(model));
    const response = await ApiBinary.one('processDefinitionSaveRequest', s.saveCommand({
      definitionId: s.flowId, expectedRevision: s.definition.draftRevision, name: s.name, description: s.description, model,
    }));
    s.definition = response.definition;
  },

  async _sendFlow(s) {
    const { name, status, description } = s;
    const graphJson = this._graphJson(s);
    await ApiBinary.action('flowUpdateRequest', { flowId: String(s.flowId), name, description: description || null, flowJson: graphJson, status });
    s.flow = { ...s.flow, graphJson: await this._keptGraph(s, graphJson) };
    s.overview.forgetVersions();
  },

  // The server writes down who chose the bucket of a "File" or FHIR block, so the graph
  // it keeps is read back: a run by hand names the graph by its hash.
  async _keptGraph(s, sent) {
    if (!/"type":"(?:file|fhir_resource)"/.test(sent)) return sent;
    try {
      const detail = await ApiBinary.one('flowDetailRequest', { flowId: String(s.flowId) });
      return detail.graphJson || sent;
    } catch {
      return sent;
    }
  },

  // An empty section stays out, so a flow without it round-trips byte for byte.
  _graphJson(s) {
    const { nodes, edges } = s.canvas.getData();
    return JSON.stringify({ nodes, edges, ...(s.flowVariables.length ? { variables: s.flowVariables } : {}), ...(s.flowAgentTool ? { agent_tool: s.flowAgentTool } : {}), ...(s.flowRestService ? { rest_service: s.flowRestService } : {}), ...(s.flowFormApp ? { app: s.flowFormApp } : {}) });
  },

  _errorsText: (errors) => (errors.length > 1 ? t('save_blocked_more', { first: errors[0], count: errors.length - 1 }) : errors[0]),

  // Shows a control of the panel of the process and gives it the focus.
  _showOwn(state, key) {
    this._openOverviewTab(state, 'main');
    state.root.querySelector(`[data-k="${key}"]`)?.focus();
  },

  // A refused save for want of a time zone takes the author to the field, in the body it is missing from.
  _revealMissingTimezone(state, errors) {
    const gap = processTimezoneGaps(state.canvas.getData())[0];
    if (!gap || !errors.includes(processTimezoneText(gap))) return;
    this._goTo(state, { processId: gap.processId, path: [] });
    this._showOwn(state, '@timezone');
  },

  // Messages from the server and the codec cite elements by internal id; the
  // author sees their names.
  _explain(state, error) {
    return state.mode === 'bpmn' ? processExplainError(error, state.canvas.getData(), state.processOptions) : explainServiceAccountError(error);
  },

  // A save of its own that cannot go through says so quietly, by the tools and
  // in the list of problems: the author is in the middle of something. A save
  // the author asked for names the reason under the tools and in a toast.
  _refuseSave(state, text, silent, kind = 'save') {
    state.saveRefusal = text;
    this._setAutosave('error', text);
    this._syncProblems(state);
    if (!silent) this._reportProblem(state, text, kind);
  },

  _reportProblem(state, text, kind) {
    const alert = state.root.querySelector('[data-role="error"]');
    alert.hidden = false;
    alert.setAttribute('message', text);
    state.saveProblem = kind;
    this._syncDraftNext(state);
    toast(text, 'error');
  },

  _clearSaveProblem(state) {
    state.saveRefusal = '';
    state.saveProblem = null;
    state.root.querySelector('[data-role="error"]').hidden = true;
  },

  // Only a banner about several refused fields has a next one to go to.
  _syncDraftNext(state) {
    const drafts = state.saveProblem === 'draftsSave' || state.saveProblem === 'draftsPublish';
    state.root.querySelector('[data-act="next-draft"]').hidden = !(drafts && state.config.processDraftTargets().length > 1);
  },

  // An operation on the saved or published model goes on without the refused
  // fields; the author is told which ones it leaves out.
  _warnIgnoredDrafts(state) {
    const text = this._draftSaveProblem(state, 'bpmn.operation_drafts_ignored');
    if (text) toast(text, 'warning');
  },

  // A refusal of the save follows the model: after an edit or an undo it names
  // what the editor still finds, and goes away when there is nothing, so it
  // never outlives its cause. One only the server can judge returns with the
  // next save if it still holds.
  _syncSaveBanner(state) {
    if (!state.saveRefusal || state.saveProblem?.startsWith('drafts')) return;
    const errors = [...state.canvas.protectionProblems(), ...state.canvas.validate()];
    if (!errors.length) { this._clearSaveProblem(state); return; }
    state.saveRefusal = this._errorsText(errors);
    state.root.querySelector('[data-role="error"]').setAttribute('message', state.saveRefusal);
    this._setAutosave('error', state.saveRefusal);
  },

  // The banner for refused fields lists what is still refused: it follows the
  // fixes, and goes away with the last one instead of outliving them.
  _syncDraftBanner(state) {
    const kind = state.saveProblem;
    if (kind !== 'draftsSave' && kind !== 'draftsPublish') return;
    const text = this._draftSaveProblem(state, kind === 'draftsSave' ? 'bpmn.save_drafts_refused' : 'bpmn.publish_drafts_refused');
    if (!text) { this._clearSaveProblem(state); return; }
    state.root.querySelector('[data-role="error"]').setAttribute('message', text);
    this._syncDraftNext(state);
  },

  // ---- a flow: sharing, variables, versions ------------------------------------------------------------------

  async _flowRow(state) {
    await state.overview.loadFlowRow();
    return state.flowRow;
  },

  /** One run of the saved flow on a text. Unsaved edits are saved first or nothing runs. */
  async _runFlow(anchor, text) {
    const s = this._state;
    if (s.openingRun) return;
    s.openingRun = true;
    try {
      // An autosave on its way decides whether anything is still unsaved.
      await s.inflight;
      if (this._current(s) && s.dirty) {
        const save = await TfWindow.confirm({ cls: 'os-window', title: t('unsaved_title'), message: I18n.t('flow_run.unsaved'), confirmLabel: I18n.t('flow_run.unsaved_confirm'), cancelLabel: I18n.t('common.cancel') });
        if (!save || !this._current(s) || !await this._save()) return;
      }
      if (!this._current(s) || s.dirty) return;
      const flow = { id: s.flowId, name: s.name, status: s.status, flow_json: s.flow.graphJson };
      const blocker = runBlocker(flow);
      if (blocker) toast(I18n.t(`flow_run.blocked.${blocker}`), 'warning', 8000);
      else s.runWindow = openFlowRun({ flow, anchor, text, onTrial: (typed) => this._startFlowTrial(s, flow, typed) });
    } finally { s.openingRun = false; }
  },

  /** Offers the flow as a /v1 model or an agent tool. The current name is read from the flow list, which carries it. */
  async _openPublication(anchor) {
    const s = this._state;
    let current;
    try { current = await currentPublication(String(s.flowId)); } catch { toast(I18n.t('flow_publication.load_error'), 'error'); return; }
    if (!this._current(s)) return;
    openPublicationWindow({ flow: { id: String(s.flowId), name: s.name, flowJson: s.flow.graphJson }, current, anchor,
      // The declarations are also kept for the next save of the canvas, which
      // writes the whole flow JSON again.
      onSaved: ({ agentTool, restService, formApp, flowJson }) => {
        s.flow = { ...s.flow, graphJson: flowJson };
        s.flowAgentTool = agentTool;
        s.flowRestService = restService;
        s.flowFormApp = formApp;
        s.flowRow = null;
        s.overview.refresh();
      } });
  },

  async _openVariables() {
    const s = this._state;
    if (s.readOnly) return;
    if (s.mode === 'bpmn') {
      openProcessVariables(processBody(s.canvas.processModel, s.canvas.processPath, s.canvas.selectedProcessId).variables, (values) => { if (this._current(s) && !s.readOnly) s.canvas.updateProcessVariables(values); });
      return;
    }
    const result = await openVariablesEditor(s.flowVariables);
    if (result === null || !this._current(s)) return;
    s.flowVariables = result;
    this._markDirty();
    s.overview.refresh();
  },

  async _restoreFlowVersion(versionId) {
    const s = this._state;
    const sure = await TfWindow.confirm({ cls: 'os-window', title: t('restore_confirm_title'), message: t('restore_confirm_message'), description: t('restore_confirm_description'),
      confirmLabel: t('restore_confirm_label'), cancelLabel: t('restore_cancel_label') });
    if (!sure || !this._current(s)) return;
    try {
      await ApiBinary.action('flowVersionRestoreRequest', { flowId: String(s.flowId), versionId });
      toast(t('restore_success'), 'success');
      openFlow(s.flowId);
    } catch (error) { toast(t('restore_error', { error: error.message }), 'error'); }
  },

  // ---- keys ------------------------------------------------------------------------------------------------

  _onKey(event) {
    const s = this._state;
    if (!s) return;
    const key = event.key.toLowerCase();
    const mod = event.ctrlKey || event.metaKey;
    // Saving is meant also from inside a field; what is written there is taken first.
    if (mod && key === 's' && !topOverlay()) {
      event.preventDefault();
      if (s.readOnly) return;
      const field = document.activeElement;
      if (s.root.contains(field)) field.blur();
      this._save();
      return;
    }
    if (event.composedPath().some(isTextEntryOrDialog)) return;
    if (key === 'escape') {
      if (topOverlay() || document.querySelector('tf-menu[open]')) return;
      if (s.place) this._waitFor(s, null);
      if (s.frame.narrow && (s.frame.sideOpen || s.frame.panelOpen)) { s.frame.openSide(false); s.frame.openPanel(false); }
      else if (s.canvas.selectedIds.size || s.canvas.selectedEdgeId) s.canvas.clearSelection();
      return;
    }
    if (s.readOnly) return;
    const [selected] = s.canvas.selectedIds;
    const act = key === 'delete' || key === 'backspace' ? () => s.canvas.deleteSelected()
      : key === 'f2' && s.canvas.selectedIds.size === 1 ? () => s.canvas.renameNode(selected)
        : mod && key === 'z' ? () => (event.shiftKey ? s.canvas.redo() : s.canvas.undo())
          : mod && key === 'y' ? () => s.canvas.redo()
            : mod && key === 'd' && selected ? () => s.canvas.duplicateNodes([...s.canvas.selectedIds])
              : mod && key === 'a' ? () => { s.canvas.selectedIds = new Set(s.canvas.nodes.map((node) => node.id)); s.canvas.render(); } : null;
    if (!act) return;
    event.preventDefault();
    act();
  },
};

export default FlowBuilderScreen;
