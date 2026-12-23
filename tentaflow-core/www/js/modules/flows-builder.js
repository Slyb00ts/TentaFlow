// =============================================================================
// Plik: modules/flows-builder.js
// Opis: Ekran Flow Buildera - orkiestracja paleta / canvas / config,
//       topbar (nazwa, status, zoom, testuj, zapisz, history), bottombar
//       (breadcrumb, undo/redo, mobile tabs), autosave co 10s, historia wersji.
// =============================================================================

import { escapeHtml, escapeAttr, formatRelative, toast } from '/js/utils.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { FlowCanvas } from '/js/modules/flows-builder/canvas.js';
import { FlowPalette } from '/js/modules/flows-builder/palette.js';
import { FlowConfig } from '/js/modules/flows-builder/config.js';
import { openVariablesEditor } from '/js/modules/flows-builder/variables.js';
import { currentPublication, openPublicationWindow } from '/js/modules/flows-builder/publication.js';
import { restServiceOf } from '/js/modules/flows-builder/rest-service.js';
import { openFlowRun, runBlocker } from '/js/modules/flows-builder/run-text.js';
import { TfWindow } from '/js/components/tf-window.js';
import { topOverlay } from '/js/components/overlay-stack.js';
import { I18n } from '/js/i18n.js';
import { loadUserNames } from '/js/lib/user-names.js';
import { getNodeDisplayTitle } from '/js/modules/flows-builder/node-i18n.js';
import { nodeColorVar } from '/js/modules/flows-builder/node-visuals.js';
import { resetReferences } from '/js/modules/flows-builder/references.js';
import { checkProcessDocument, processAttentionTargets, processBody, processCommand, processDistinctLabels, processEditorLabels, processElementNames, processExplainError, processHasTimer, processHasTimerStart, processAttentionContainers, processIsPristine, processImportFlagged, processImportNeedsReview, processNextAttention, processDiagnosticSeverity, processDiagnosticText, processDiagnosticDetail, processElementNode, processNodeLabels, processPublishProblems, processStartEntryLabels, processTimezoneCanonical, processTimezoneGaps, processTimezoneText, processBodyLabels } from '/js/modules/flows-builder/bpmn.js';
import { openProcessCalendar, openProcessDeclarations, openProcessInstances, openProcessMessageSend, openProcessMessages, openProcessModeling, openProcessRun, openProcessSchedule, openProcessVariables, processLifecycleReasonText, processTimerText } from '/js/modules/flows-builder/process-monitor.js';
import { openProcessSimulation, resumeProcessSimulation } from '/js/modules/flows-builder/process-simulation.js';
import { openProcessImportReview } from '/js/modules/flows-builder/process-import.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-file-input.js';
import '/js/components/tf-table.js';
import '/js/components/tf-menu.js';
import '/js/components/tf-tooltip.js';
import { explainServiceAccountError } from '/js/modules/flows-builder/bus-consumer.js';

// Delete and undo must keep working after a click on Save or a palette Enter
// leaves focus on a button, so only elements that consume these keys
// themselves (text fields, pickers, open dialogs and menus) swallow them.
// What an import left for the author: elements with warnings not yet reviewed, the diagnostics behind them,
// and the unbound steps seen so far (a step leaving that set was bound, which settles it).
// The import warnings that a bound implementation settles; any other note on the same element stays open.
const UNBOUND_RELATED_CODES = new Set(['CAMUNDA_SERVICE_UNBOUND', 'CAMUNDA_SERVICE_NO_IMPLEMENTATION', 'CAMUNDA_SUBPROCESS_SCOPE']);
const emptyAttention = () => ({ flagged: new Set(), notes: new Map(), unbound: new Set() });
const MINIMAP_COLLAPSED_KEY = 'tf_fb_minimap_collapsed';
// The widths where flows-builder.css changes what the side panels are.
const PHONE_QUERY = '(max-width: 767px)';
const NARROW_QUERY = '(max-width: 1279px)';
const TEXT_ENTRY_TAGS = new Set(['INPUT', 'TEXTAREA', 'SELECT', 'TF-INPUT', 'TF-TEXTAREA', 'TF-SEARCHBOX',
  'TF-COMBOBOX', 'TF-SELECT', 'TF-DATEPICKER', 'TF-MENU', 'TF-MODAL', 'TF-WINDOW', 'DIALOG']);
function isTextEntryOrDialog(element) {
  return element.isContentEditable === true || TEXT_ENTRY_TAGS.has(element.tagName)
    || element.getAttribute?.('role') === 'dialog';
}

export function openFlowBuilder(flowId, { mode = 'flow' } = {}) {
  return Router.navigate('flow-builder', { flowId, mode });
}

const FlowBuilderScreen = {
  title: 'Flow Builder',
  _state: null,

  render({ mode = 'flow' } = {}) {
    const process = mode === 'bpmn';
    return `
      <div class="fb-shell ${process ? 'fb-process-shell' : ''}" data-role="shell">
        <header class="fb-topbar">
          <tf-button variant="ghost" size="sm" data-role="back" data-fit-compact title="${escapeAttr(I18n.t('flows_builder.back_title'))}"><svg width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" style="transform:rotate(180deg)"><use href="#i-chevron-right"/></svg>${escapeHtml(I18n.t('flows_builder.back'))}</tf-button>
          <div class="fb-topbar-separator"></div>
          <${process ? 'tf-textarea autogrow rows="1"' : 'tf-input'} class="fb-flow-name" data-role="name" aria-label="${escapeAttr(I18n.t('flows_builder.name_label'))}" placeholder="${escapeAttr(I18n.t('flows_builder.name_placeholder'))}"></${process ? 'tf-textarea' : 'tf-input'}>
          <tf-select class="fb-status-select" data-role="status" ${process ? 'hidden' : ''} aria-label="${escapeAttr(I18n.t('flows_builder.status_label'))}">
            <option value="draft">${escapeHtml(I18n.t('flows_builder.status_draft'))}</option>
            <option value="active">${escapeHtml(I18n.t('flows_builder.status_active'))}</option>
            <option value="archived">${escapeHtml(I18n.t('flows_builder.status_archived'))}</option>
          </tf-select>
          <div class="fb-topbar-separator"></div>
          <tf-tooltip class="fb-autosave-tip" data-role="autosave-tip" side="bottom" fixed block text="${escapeAttr(I18n.t('flows_builder.autosave_saved'))}">
            <span class="fb-autosave" data-role="autosave" role="note" tabindex="0" aria-label="${escapeAttr(I18n.t('flows_builder.autosave_saved'))}">
              <svg aria-hidden="true"><use href="#i-check"/></svg>
              <span class="fb-autosave-count" data-role="autosave-count" aria-hidden="true"></span>
              <span data-role="autosave-text">${escapeHtml(I18n.t('flows_builder.autosave_saved'))}</span>
            </span>
          </tf-tooltip>
          <div class="fb-topbar-spacer"></div>
          <div class="fb-zoom-controls" role="group" aria-label="${escapeAttr(I18n.t('flows_builder.zoom_label'))}">
            <tf-button variant="ghost" size="sm" icon="min" data-role="zoom-out" title="${escapeAttr(I18n.t('flows_builder.zoom_out'))}"></tf-button>
            <span class="fb-zoom-level" data-role="zoom-level">100%</span>
            <tf-button variant="ghost" size="sm" icon="plus" data-role="zoom-in" title="${escapeAttr(I18n.t('flows_builder.zoom_in'))}"></tf-button>
            <tf-button variant="ghost" size="sm" icon="max" data-role="zoom-fit" title="${escapeAttr(I18n.t('flows_builder.zoom_fit'))}"></tf-button>
          </div>
          <div class="fb-topbar-separator"></div>
          ${process ? `<tf-button variant="secondary" size="sm" icon="check-circle" data-compact data-role="publish">${escapeHtml(I18n.t('bpmn.publish'))}</tf-button>
          <span class="fb-run-wrap" data-role="run-wrap"><tf-button variant="ghost" size="sm" icon="play" data-compact data-role="run" aria-describedby="fb-run-reason" disabled>${escapeHtml(I18n.t('bpmn.run'))}</tf-button><span class="fb-sr-only" id="fb-run-reason" data-role="run-reason"></span></span>
          <tf-button variant="primary" size="sm" icon="save" data-fit-compact data-role="save">${escapeHtml(I18n.t('flows_builder.save'))}</tf-button>
          <tf-button variant="ghost" size="sm" icon="more" data-role="more" aria-haspopup="menu" aria-expanded="false" title="${escapeAttr(I18n.t('bpmn.more_actions'))}" aria-label="${escapeAttr(I18n.t('bpmn.more_actions'))}"></tf-button>
          <tf-menu data-role="more-menu" placement="bottom-end">
            <tf-menu-item icon="fit" data-role="zoom-fit-more" hidden>${escapeHtml(I18n.t('flows_builder.zoom_fit'))}</tf-menu-item>
            <tf-menu-item icon="code" data-role="variables">${escapeHtml(I18n.t('flows_vars.button'))}</tf-menu-item>
            <tf-menu-item icon="arrow-up" data-role="import">${escapeHtml(I18n.t('bpmn.import_xml'))}</tf-menu-item>
            <tf-menu-item icon="download" data-role="export">${escapeHtml(I18n.t('bpmn.export_xml'))}</tf-menu-item>
            <tf-menu-divider></tf-menu-divider>
            <tf-menu-item icon="calendar" data-role="calendar">${escapeHtml(I18n.t('bpmn.calendar_title'))}</tf-menu-item>
            <tf-menu-item icon="refresh" data-role="refresh-calendar" hidden>${escapeHtml(I18n.t('bpmn.calendar_refresh'))}</tf-menu-item>
            <tf-menu-item icon="message" data-role="declarations">${escapeHtml(I18n.t('bpmn.declarations'))}</tf-menu-item>
            <tf-menu-item icon="layers" data-role="modeling">${escapeHtml(I18n.t('bpmn.modeling_title'))}</tf-menu-item>
            <tf-menu-divider></tf-menu-divider>
            <tf-menu-item icon="flask" data-role="simulate" disabled>${escapeHtml(I18n.t('bpmn.simulation'))}</tf-menu-item>
            <tf-menu-item icon="send" data-role="send-start" hidden>${escapeHtml(I18n.t('bpmn.send_message'))}</tf-menu-item>
            <tf-menu-item icon="clock" data-role="schedule" hidden>${escapeHtml(I18n.t('bpmn.timer_schedule'))}</tf-menu-item>
            <tf-menu-divider></tf-menu-divider>
            <tf-menu-item icon="list" data-role="instances">${escapeHtml(I18n.t('bpmn.instances'))}</tf-menu-item>
            <tf-menu-item icon="inbox" data-role="messages">${escapeHtml(I18n.t('bpmn.messages'))}</tf-menu-item>
            <tf-menu-divider></tf-menu-divider>
            <tf-menu-item icon="history" data-role="history">${escapeHtml(I18n.t('flows_builder.history_title'))}</tf-menu-item>
          </tf-menu>` : `<tf-button variant="ghost" size="sm" icon="globe" data-fit-compact data-role="flow-settings" title="${escapeAttr(I18n.t('flow_publication.button_title'))}">${escapeHtml(I18n.t('flow_publication.button'))}</tf-button><tf-button variant="ghost" size="sm" icon="code" data-fit-compact data-role="variables" title="${escapeAttr(I18n.t('flows_vars.button_title'))}">${escapeHtml(I18n.t('flows_vars.button'))}</tf-button>
          <tf-button variant="secondary" size="sm" icon="play" data-fit-compact data-role="run" title="${escapeAttr(I18n.t('flow_run.button_title'))}">${escapeHtml(I18n.t('flow_run.button'))}</tf-button>
          <tf-button variant="primary" size="sm" icon="check" data-role="save">${escapeHtml(I18n.t('flows_builder.save'))}</tf-button>
          <tf-button variant="ghost" size="sm" icon="clock" data-role="history" title="${escapeAttr(I18n.t('flows_builder.history_title'))}"></tf-button>`}
        </header>
        ${process ? `<div class="fb-process-notice" id="fb-process-notice"><tf-chip status="info" data-role="publication">${escapeHtml(I18n.t('bpmn.draft'))}</tf-chip><tf-button variant="ghost" size="sm" icon="chevron-down" data-role="notice-toggle" aria-controls="fb-process-notice">${escapeHtml(I18n.t('bpmn.process_settings'))}</tf-button><span data-role="process-hint">${escapeHtml(I18n.t('bpmn.supported_hint'))}</span><tf-select data-role="body-select" wrap-selected label="${escapeAttr(I18n.t('bpmn.process_body'))}"></tf-select><tf-select data-role="start-entry" wrap-selected label="${escapeAttr(I18n.t('bpmn.start_entry'))}"></tf-select><tf-button variant="secondary" size="sm" data-role="add-body">${escapeHtml(I18n.t('bpmn.add_process_body'))}</tf-button><tf-input data-role="body-name" label="${escapeAttr(I18n.t('bpmn.process_body_name'))}"></tf-input><tf-chip status="info" data-role="calendar-state" hidden></tf-chip><tf-input class="fb-timer-timezone" data-role="timer-timezone" label="${escapeAttr(I18n.t('bpmn.timer_timezone'))}" hint="${escapeAttr(I18n.t('bpmn.timer_timezone_hint'))}" placeholder="${escapeAttr(I18n.t('bpmn.timer_timezone_placeholder'))}" hidden></tf-input><tf-button variant="ghost" size="sm" data-role="draft" hidden>${escapeHtml(I18n.t('bpmn.return_draft'))}</tf-button><tf-button variant="ghost" size="sm" data-role="archive">${escapeHtml(I18n.t('bpmn.archive'))}</tf-button><span data-role="timer-summary" hidden></span></div>` : ''}
        <tf-alert data-role="error" tone="danger" live hidden><div slot="actions"><tf-button variant="secondary" size="sm" data-role="next-draft" hidden>${escapeHtml(I18n.t('bpmn.drafts_next'))}</tf-button></div></tf-alert>
        ${process ? `<tf-alert data-role="attention" tone="warning" inline-actions live hidden><div slot="actions"><tf-button variant="secondary" size="sm" icon="chevron-right" data-role="next-attention">${escapeHtml(I18n.t('bpmn.attention_next'))}</tf-button></div></tf-alert><span class="fb-sr-only" role="status" aria-live="polite" data-role="attention-status"></span>` : ''}

        <div class="fb-body" data-role="body">
          <aside class="fb-palette" id="fb-palette" data-role="palette"></aside>
          <main class="fb-canvas-wrap" data-role="canvas-wrap">
            <tf-button class="fb-palette-toggle" variant="secondary" size="sm" icon="plus" data-role="palette-toggle" aria-controls="fb-palette" aria-expanded="false">${escapeHtml(I18n.t('bpmn.palette_open'))}</tf-button>
            <div data-role="canvas"></div>
            <div class="fb-minimap" data-role="minimap" role="group" aria-label="${escapeAttr(I18n.t('flows_builder.minimap_label'))}">
              <span class="fb-minimap-label">${escapeHtml(I18n.t('flows_builder.minimap_name'))}</span>
              <tf-button class="fb-minimap-toggle" variant="ghost" size="sm" icon="min" data-role="minimap-toggle" aria-expanded="true" aria-label="${escapeAttr(I18n.t('flows_builder.minimap_collapse'))}" title="${escapeAttr(I18n.t('flows_builder.minimap_collapse'))}"></tf-button>
              <div class="fb-minimap-viewport" data-role="minimap-viewport"></div>
            </div>
          </main>
          <aside class="fb-config" data-role="config"></aside>
        </div>

        <footer class="fb-bottombar">
          <div class="fb-breadcrumb">
            <span class="fb-crumb">${escapeHtml(I18n.t(process ? 'bpmn.crumb_root' : 'flows_builder.crumb_root'))}</span>
            ${process ? `<span class="fb-sep" data-role="scope-sep" hidden>›</span><span class="fb-crumb" data-role="scope-path" hidden></span>` : ''}
            <span class="fb-sep" data-role="crumb-sep">›</span>
            <span class="fb-crumb active" data-role="crumb-name">${escapeHtml(I18n.t('flows_builder.crumb_empty'))}</span>
            ${process ? `<tf-button variant="ghost" size="sm" icon="arrow-up" data-fit-compact data-role="scope-up" hidden>${escapeHtml(I18n.t('bpmn.leave_subprocess'))}</tf-button>` : ''}
          </div>
          <div class="fb-bottombar-separator"></div>
          <div class="fb-tool-group" role="group" aria-label="${escapeAttr(I18n.t('flows_builder.history_group'))}">
            <tf-button variant="ghost" size="sm" icon="rotate" data-role="undo" title="${escapeAttr(I18n.t('flows_builder.undo_title'))}"></tf-button>
            <tf-button variant="ghost" size="sm" icon="refresh" data-role="redo" title="${escapeAttr(I18n.t('flows_builder.redo_title'))}"></tf-button>
          </div>
          <div class="fb-bottombar-spacer"></div>
          <span class="fb-stats" data-role="stats">${escapeHtml(I18n.t('flows_builder.stats', { nodes: 0, edges: 0 }))}</span>
          <tf-tabs class="fb-mobile-tabs" value="canvas" variant="bar" layout="stacked" indicator="top">
            <tf-tab id="palette" icon="plus" label="${escapeAttr(I18n.t('flows_builder.tab_palette'))}"></tf-tab>
            <tf-tab id="canvas" icon="flow" label="${escapeAttr(I18n.t('flows_builder.tab_canvas'))}"></tf-tab>
            <tf-tab id="config" icon="settings" label="${escapeAttr(I18n.t('flows_builder.tab_config'))}"></tf-tab>
          </tf-tabs>
        </footer>
      </div>
    `;
  },

  async mount({ flowId, mode = 'flow' } = {}) {
    if (!flowId) {
      // No flow selected (e.g. the builder route was hit directly) - the flow
      // list is the real entry point, so just go there. Not a warning.
      Router.navigate('flows');
      return;
    }

    const root = document.querySelector('[data-role="shell"]');
    // Whatever an earlier screen left to carry over belongs to its own process only.
    if (this._carry?.flowId !== flowId) this._carry = null;
    if (this._review?.flowId !== flowId) this._review = null;
    const state = {
      flowId,
      generation: this._mounts = (this._mounts ?? 0) + 1,
      mode,
      flow: null,
      root,
      canvas: null,
      palette: null,
      config: null,
      dirty: false,
      // System flows (`flows.is_system`) are rejected by the server on update,
      // so the builder opens them as a pure preview.
      readOnly: false,
      autosaveTimer: null,
      saving: false,
      editRevision: 0,
      previewVersion: null,
      processOptions: null,
      saveCommand: processCommand(),
      publishCommand: processCommand(),
      archiveCommand: processCommand(),
      templatesMap: new Map(),
      // Deklaracje zmiennych flow (§3.12 / R10). Wczytane z flow_json i
      // dopisywane z powrotem przy zapisie - bez tego save gubilby sekcje.
      flowVariables: [],
      // What an import left for the author: the elements with warnings not yet reviewed, and the lines to tell why.
      attention: emptyAttention(),
      attentionLive: false,
      // The language the screen was drawn in: a different one at unmount means the shell is repainting, not the author leaving.
      language: I18n.getLanguage(),
      cleanupFns: [],
    };
    this._state = state;
    resetReferences();

    // Załaduj flow
    try {
      if (state.mode === 'bpmn') {
        const [response, options] = await Promise.all([
          ApiBinary.one('processDefinitionGetRequest', { definitionId: flowId }),
          ApiBinary.one('processOptionsRequest', {}),
        ]);
        if (!this._current(state)) return;
        state.definition = response.definition;
        state.startCatalog = response.startCatalog;
        state.processOptions = options;
        state.flow = { id: flowId, name: response.definition.name, description: response.definition.description };
        state.readOnly = response.definition.archived;
      } else {
        const detail = await ApiBinary.one('flowDetailRequest', { flowId: String(flowId) });
        if (!this._current(state)) return;
        state.flow = { id: detail.id, name: detail.name, description: detail.description ?? null,
          flow_json: detail.graphJson ?? '{"nodes":[],"edges":[]}', status: detail.status ?? (detail.enabled ? 'active' : 'draft') };
        state.busConsumer = detail.busConsumer ?? null;
        state.readOnly = !!detail.isSystem;
      }
    } catch (err) {
      if (!this._current(state)) return;
      toast(I18n.t('flows_builder.load_error', { error: err.message }), 'error');
      if (this._current(state)) Router.navigate('flows');
      return;
    }

    // After a language switch the editor comes back as it was, not as the server last saw it. What is carried is
    // consumed only once this mount has a canvas: a mount torn down before that (a second switch) leaves it for the next.
    const carried = state.mode === 'bpmn' && this._carry?.flowId === flowId ? this._carry : null;
    let parsed = { nodes: [], edges: [] };
    try {
      if (state.mode === 'bpmn') parsed = carried ? carried.model : state.definition.model;
      else
      parsed = JSON.parse(state.flow.flow_json || '{"nodes":[],"edges":[]}');
    } catch (_) { parsed = { nodes: [], edges: [] }; }
    state.flowVariables = Array.isArray(parsed.variables) ? parsed.variables : [];
    state.flowAgentTool = parsed.agent_tool && typeof parsed.agent_tool === 'object' ? parsed.agent_tool : null;
    state.flowRestService = restServiceOf(state.flow.flow_json);

    // Paleta
    state.palette = new FlowPalette(root.querySelector('[data-role="palette"]'), {
      readOnly: state.readOnly,
      mode: state.mode,
      processOptions: state.processOptions,
      onTemplatesLoaded: (list) => {
        for (const t of list) {
          if (!(t.preset && state.templatesMap.has(t.nodeType))) state.templatesMap.set(t.nodeType, t);
        }
        state.canvas?.setTemplates(list);
      },
      onDrop: (tpl, clientX, clientY) => {
        state.canvas.addNodeFromTemplate(tpl, clientX, clientY);
        this._markDirty();
        state.closePalette?.();
      },
      onAdd: (tpl) => {
        const rect = root.querySelector('[data-role="canvas"]').getBoundingClientRect();
        state.canvas.addNodeFromTemplate(tpl, rect.left + rect.width / 2, rect.top + rect.height / 2, { cascade: true });
        state.closePalette?.();
      },
    });
    await state.palette.init();
    if (!this._current(state)) return;

    // Canvas
    const canvasRoot = root.querySelector('[data-role="canvas"]');
    state.canvas = new FlowCanvas(canvasRoot, {
      readOnly: state.readOnly,
      mode: state.mode,
      processOptions: state.processOptions,
      onModelReplace: (restored) => {
        state.config?.modelReplaced(restored);
        // A load or an import sets the flags itself afterwards; an undo keeps the ones still open.
        if (!restored) state.attention = emptyAttention();
        this._syncAttention(state, state.canvas?.processModel);
        this._syncDraftBanner(state); this._syncSaveBanner(state);
      },
      onChange: () => {
        this._markDirty();
        this._updateStats();
        this._renderMinimap();
        if (state.mode === 'bpmn' && state.config) {
          this._syncProcessPath();
          this._syncProcessControls();
          state.config.refreshRouting();
          if (state.attentionLive) this._syncAttention(state, state.canvas.getData());
          this._syncDraftBanner(state);
        } else {
          state.config?.refreshContext();
        }
        this._syncSaveBanner(state);
      },
      onSelect: (node, edge) => {
        const tpl = node ? state.templatesMap.get(node.type) : null;
        if (edge) state.config?.showEdge(edge);
        else state.config?.show(node, tpl);
        if ((node || edge) && state.mode === 'bpmn') state.showMobileTab?.('config');
        this._syncCrumb(state, node);
      },
      obstacles: () => [...root.querySelectorAll('[data-role="minimap"]:not([hidden])')]
        .map((element) => element.getBoundingClientRect()).filter((box) => box.width > 0 && box.height > 0),
      onViewChange: (v) => {
        const zl = root.querySelector('[data-role="zoom-level"]');
        if (zl) zl.textContent = `${Math.round(v.zoom * 100)}%`;
        this._renderMinimap();
      },
      onInvalidConnection: (msg) => {
        toast(msg, 'warning');
      },
    });
    state.canvas.setTemplates(state.palette.getTemplates());
    if (state.mode === 'bpmn') state.canvas.setData(parsed);
    else state.canvas.setData(parsed.nodes || [], parsed.edges || []);
    if (state.mode !== 'bpmn') state.canvas.setBusConsumer(state.busConsumer ?? null);
    if (state.mode === 'bpmn') {
      this._syncProcessBodySelect();
      this._syncStartCatalog();
    }
    if (carried) {
      state.attention = carried.attention;
      this._syncAttention(state, state.canvas.getData());
      if (carried.dirty) this._markDirty();
    }
    this._carry = null;
    if (state.mode === 'bpmn' && this._review) {
      const { response, xml, loaded } = this._review;
      this._openImportReview(state, response, xml, loaded);
    }
    // A run a language switch closed comes back as it was, for the same process only.
    if (state.mode === 'bpmn') void resumeProcessSimulation(state.flowId);

    this._bindMinimap(state);

    // Config
    state.config = new FlowConfig(root.querySelector('[data-role="config"]'), {
      readOnly: state.readOnly,
      mode: state.mode,
      processOptions: state.processOptions,
      // Declared flow variables (flow_json.variables) feed the per-node
      // io-mapping editor (§3.12): output_mapping targets must be declared (R10).
      getFlowVariables: () => state.flowVariables || [],
      // Lets the config panel ask the live graph for a node's loop-region role
      // (entry/exit/member) so region-level loop config renders on the entry node.
      getCanvas: () => state.canvas,
      getBusConsumer: () => state.busConsumer ?? null,
      // A node's config in the last loaded or saved flow: what the running
      // flow reads under, as opposed to the edit in progress.
      getSavedNodeConfig: (id) => {
        try {
          const graph = JSON.parse(state.flow?.flow_json || '{}');
          return (graph.nodes || []).find((n) => n.id === id)?.config ?? null;
        } catch {
          return null;
        }
      },
      onConfigChange: (id, patch, edit) => { state.canvas.updateNodeConfig(id, patch, edit); },
      getAttentionNotes: (id) => (state.attention.flagged.has(id) ? state.attention.notes.get(id) ?? [] : [])
        .map((diagnostic) => ({ text: processDiagnosticText(diagnostic), detail: processDiagnosticDetail(diagnostic) })),
      onAttentionDismiss: (id) => this._dismissAttention(state, id),
      onEdgeChange: (id, patch) => state.canvas.updateEdge(id, patch),
      onLabelChange: (id, label) => {
        state.canvas.updateNodeLabel(id, label);
        if (state.canvas.selectedIds.size !== 1 || !state.canvas.selectedIds.has(id)) return;
        const node = state.canvas.nodes.find((candidate) => candidate.id === id);
        if (node) this._syncCrumb(state, node);
      },
      onPositionChange: (id, patch) => {
        const n = state.canvas.nodes.find((x) => x.id === id);
        if (!n) return;
        if (patch.x !== undefined) n.x = patch.x;
        if (patch.y !== undefined) n.y = patch.y;
        state.canvas.render();
        this._markDirty();
      },
      onRawConfigChange: (id, cfg) => {
        const n = state.canvas.nodes.find((x) => x.id === id);
        if (!n) return;
        n.config = cfg;
        state.canvas._renderSingleNode(n);
        this._markDirty();
      },
      onDelete: (id) => { state.canvas.removeNodes([id]); state.config.renderEmpty(); },
      onDuplicate: (id) => { state.canvas.duplicateNodes([id]); },
      onEnterProcess: (id) => {
        state.canvas.navigateProcessBody([...state.canvas.processPath, id]);
        state.config.renderEmpty();
        this._syncProcessPath();
        this._updateStats();
        this._renderMinimap();
      },
    });

    // Topbar bindings
    const nameEl = root.querySelector('[data-role="name"]');
    const statusEl = root.querySelector('[data-role="status"]');
    nameEl.value = state.flow.name || '';
    statusEl.value = state.flow.status || 'draft';
    this._syncCrumb(state, null);
    root.querySelector('[data-role="scope-up"]')?.addEventListener('click', () => {
      state.canvas.navigateProcessBody(state.canvas.processPath.slice(0, -1));
      state.config.renderEmpty();
      this._syncProcessPath();
      this._updateStats();
      this._renderMinimap();
    });

    if (state.readOnly && state.mode !== 'bpmn') {
      root.classList.add('fb-readonly');
      nameEl.setAttribute('disabled', '');
      statusEl.setAttribute('disabled', '');
      for (const role of ['save', 'variables', 'flow-settings', 'test', 'undo', 'redo', 'autosave-tip']) {
        root.querySelector(`[data-role="${role}"]`)?.setAttribute('hidden', '');
      }
      const banner = document.createElement('tf-alert');
      banner.setAttribute('tone', 'info');
      banner.setAttribute('data-role', 'system-readonly');
      banner.setAttribute('message', I18n.t(state.mode === 'bpmn' ? 'bpmn.archived_hint' : 'flows_builder.system_readonly'));
      root.insertBefore(banner, root.querySelector('[data-role="body"]'));
    }

    nameEl.addEventListener('input', (event) => { if (event.target !== nameEl) return; this._markDirty(); this._syncCrumb(state); });
    statusEl.addEventListener('change', () => this._markDirty());

    // The router asks `canUnmount` before it leaves, so Back, the sidebar and the
    // address bar share ONE question; asking here as well made it twice.
    root.querySelector('[data-role="back"]').addEventListener('click', () => Router.navigate('flows'));
    // With several refused fields the banner offers the way to the next one.
    root.querySelector('[data-role="next-draft"]').addEventListener('click', () => this._revealDraft(state, (state.draftCursor ?? 0) + 1));
    root.querySelector('[data-role="next-attention"]')?.addEventListener('click', () => this._revealAttention(state));

    root.querySelector('[data-role="zoom-in"]').addEventListener('click', () => state.canvas.zoomBy(1.2));
    root.querySelector('[data-role="zoom-out"]').addEventListener('click', () => state.canvas.zoomBy(1 / 1.2));
    root.querySelector('[data-role="zoom-fit"]').addEventListener('click', () => state.canvas.fitToContent());
    root.querySelector('[data-role="zoom-fit-more"]')?.addEventListener('click', () => state.canvas.fitToContent());
    root.querySelector('[data-role="save"]').addEventListener('click', () => this._save());
    root.querySelector('[data-role="variables"]').addEventListener('click', () => this._openVariables());
    root.querySelector('[data-role="flow-settings"]')?.addEventListener('click', (event) => this._openPublication(event.currentTarget));
    if (state.mode !== 'bpmn') root.querySelector('[data-role="run"]').addEventListener('click', (event) => this._runFlow(event.currentTarget));
    root.querySelector('[data-role="history"]').addEventListener('click', () => this._openHistory());

    root.querySelector('[data-role="undo"]').addEventListener('click', () => state.canvas.undo());
    root.querySelector('[data-role="redo"]').addEventListener('click', () => state.canvas.redo());

    // On a phone both side panels are drawers and the tab bar names the one on
    // screen. From a tablet up the bar is gone: the inspector has its own column
    // and the palette its own button.
    const mobileTabs = root.querySelector('.fb-mobile-tabs');
    state.phone = window.matchMedia(PHONE_QUERY);
    const applyMobileTab = (tab) => {
      const body = root.querySelector('[data-role="body"]');
      state.setPaletteOpen(tab === 'palette');
      body.querySelector('[data-role="config"]').classList.toggle('open', tab === 'config');
      body.classList.toggle('overlay-backdrop', tab !== 'canvas');
    };
    mobileTabs.addEventListener('change', (event) => {
      if (event.target.tagName !== 'TF-TABS') return;
      applyMobileTab(event.detail.value);
    });
    const setMobileTab = (tab) => {
      mobileTabs.setAttribute('value', tab);
      applyMobileTab(tab);
    };
    // Choosing an element on a phone opens its inspector.
    state.showMobileTab = (tab) => {
      if (state.phone.matches && mobileTabs.value !== tab) setMobileTab(tab);
    };
    // The drawer goes and the keyboard lands on the tab that is now chosen,
    // not on a field that has just left the screen.
    state.closePhoneDrawer = () => {
      setMobileTab('canvas');
      mobileTabs.querySelector('#canvas .tf-tab')?.focus({ preventScroll: true });
    };
    // A block taken from the palette closes it, whichever kind of drawer it is.
    state.closePalette = () => {
      if (!state.phone.matches) state.setPaletteOpen(false);
      else if (mobileTabs.value === 'palette') setMobileTab('canvas');
    };
    // A drawer opened on one side of the breakpoint has no control that closes
    // it on the other. The selection stays, so the inspector shows it either way.
    const onPhoneChange = () => setMobileTab('canvas');
    state.phone.addEventListener('change', onPhoneChange);
    state.cleanupFns.push(() => state.phone.removeEventListener('change', onPhoneChange));

    this._bindShell(state);
    if (state.mode === 'bpmn') {
      // On a short window the settings row starts folded to its state chip, so the
      // canvas and inspector get the height; the toggle unfolds it again.
      const notice = root.querySelector('.fb-process-notice');
      const noticeToggle = root.querySelector('[data-role="notice-toggle"]');
      const showNotice = (open) => {
        notice.classList.toggle('fb-collapsed', !open);
        noticeToggle.setAttribute('aria-expanded', String(open));
        noticeToggle.setAttribute('icon', open ? 'chevron-down' : 'chevron-right');
      };
      const roomy = () => window.innerWidth >= 768 && window.innerHeight >= 820;
      state.showSettings = (open) => { noticeTouched = true; showNotice(open); };
      showNotice(roomy());
      // The window can be resized after the screen opened; until the author has
      // used the toggle, the row follows the room there is.
      let noticeTouched = false;
      noticeToggle.addEventListener('click', () => {
        noticeTouched = true;
        showNotice(notice.classList.contains('fb-collapsed'));
      });
      const onResize = () => { if (!noticeTouched) showNotice(roomy()); };
      window.addEventListener('resize', onResize);
      state.cleanupFns.push(() => window.removeEventListener('resize', onResize));
      // Everything the bar has no room for sits behind one menu that opens under
      // its button; Escape or a choice puts focus back on the button.
      const more = root.querySelector('[data-role="more"]');
      const moreMenu = root.querySelector('[data-role="more-menu"]');
      moreMenu.anchor = more;
      more.addEventListener('click', () => moreMenu.toggle());
      moreMenu.addEventListener('open', (event) => {
        if (event.target !== moreMenu) return;
        more.setAttribute('aria-expanded', 'true');
        // The arrow keys on the button open it at the first or the last item
        // themselves; only a press or a click still needs the first one.
        queueMicrotask(() => {
          if (moreMenu.contains(document.activeElement)) return;
          [...moreMenu.querySelectorAll(':scope > tf-menu-item:not([hidden]):not([disabled]) > .tf-menu-item')][0]?.focus();
        });
      });
      moreMenu.addEventListener('close', (event) => {
        if (event.target !== moreMenu) return;
        const wasOpen = more.dataset.expanded === 'true';
        more.setAttribute('aria-expanded', 'false');
        if (wasOpen && (moreMenu.contains(document.activeElement) || document.activeElement === document.body)) (more.querySelector('button') ?? more).focus?.();
      });
      root.querySelector('[data-role="body-select"]').addEventListener('change', (event) => {
        if (event.target !== root.querySelector('[data-role="body-select"]')) return;
        state.canvas.navigateProcessBody([], event.target.value);
        state.config.renderEmpty();
        this._syncProcessPath();
        this._updateStats();
        this._renderMinimap();
      });
      root.querySelector('[data-role="add-body"]').addEventListener('click', () => {
        state.canvas.addProcessBody();
        state.config.renderEmpty();
        this._syncProcessBodySelect();
        this._syncProcessPath();
      });
      root.querySelector('[data-role="body-name"]').addEventListener('change', (event) => {
        if (event.target !== root.querySelector('[data-role="body-name"]')) return;
        state.canvas.updateSelectedProcessName(event.target.value);
        this._syncProcessBodySelect();
      });
      root.querySelector('[data-role="start-entry"]').addEventListener('change', () => {
        this._syncProcessControls();
      });
      root.querySelector('[data-role="publish"]').addEventListener('click', () => this._publish());
      root.querySelector('[data-role="run"]').addEventListener('click', () => this._runProcess());
      root.querySelector('[data-role="simulate"]').addEventListener('click', () => this._simulateProcess());
      root.querySelector('[data-role="schedule"]').addEventListener('click', () => openProcessSchedule(state.flowId));
      root.querySelector('[data-role="calendar"]').addEventListener('click', () => {
        if (!this._current(state)) return;
        const body = processBody(state.canvas.processModel, [], state.canvas.selectedProcessId);
        openProcessCalendar(body.workCalendar ?? null,
          body.calendarPin ?? null, state.calendarPinState,
          state.readOnly, (value) => state.canvas.updateProcessCalendar(value));
      });
      root.querySelector('[data-role="declarations"]').addEventListener('click', () => {
        if (!this._current(state)) return;
        openProcessDeclarations(state.canvas.processModel, state.readOnly, (value) => {
          if (!this._current(state) || state.readOnly) return;
          state.canvas.updateProcessDeclarations(value);
          const selected = state.canvas.nodes.find((node) => state.canvas.selectedIds.has(node.id));
          if (selected) state.config.show(selected, state.templatesMap.get(selected.type));
        });
      });
      root.querySelector('[data-role="modeling"]').addEventListener('click', () => {
        if (!this._current(state)) return;
        openProcessModeling(state.canvas.getData(), state.canvas.processPath,
          state.canvas.selectedProcessId, state.readOnly, (value) => {
            if (!this._current(state) || state.readOnly) return;
            state.canvas.updateProcessModeling(value);
          });
      });
      root.querySelector('[data-role="refresh-calendar"]').addEventListener('click', () => this._publish({ refreshCalendar: true }));
      const timezone = root.querySelector('[data-role="timer-timezone"]');
      timezone.addEventListener('change', (event) => {
        if (event.target !== timezone || !this._current(state) || state.readOnly) return;
        this._commitTimezone(state);
      });
      timezone.addEventListener('input', () => timezone.removeAttribute('error'));
      root.querySelector('[data-role="instances"]').addEventListener('click', () => openProcessInstances(state.flowId));
      root.querySelector('[data-role="messages"]').addEventListener('click', () => openProcessMessages(state.flowId));
      root.querySelector('[data-role="send-start"]').addEventListener('click', () => {
        const entry = this._selectedStartEntry(state);
        if (!this._current(state) || !entry?.trigger?.MessageStart?.canSend
          || state.definition.archived) return;
        openProcessMessageSend({ Start: { definitionId: state.flowId,
          processId: entry.processId, startNodeId: entry.startNodeId } },
        [entry.trigger.MessageStart.messageName]);
      });
      root.querySelector('[data-role="import"]').addEventListener('click', () => this._importProcess());
      root.querySelector('[data-role="export"]').addEventListener('click', () => this._exportProcess());
      root.querySelector('[data-role="archive"]').addEventListener('click', () => this._archiveProcess());
      root.querySelector('[data-role="draft"]').addEventListener('click', () => this._loadDraft());
      this._syncProcessControls();
    }

    // Swipe z lewej krawędzi → paleta; z prawej → config (telefon)
    this._setupEdgeSwipes(state, setMobileTab);

    // Klawiatura
    const onKey = (ev) => this._onKey(ev);
    document.addEventListener('keydown', onKey);
    state.cleanupFns.push(() => document.removeEventListener('keydown', onKey));

    // Autosave co 10s gdy dirty
    if (!state.readOnly || state.mode === 'bpmn') {
      state.autosaveTimer = setInterval(() => {
        if (this._current(state) && state.dirty && !state.readOnly && !state.saving && !state.leaving && !state.config.typing) this._save({ silent: true });
      }, 10000);
    }

    this._updateStats();
    this._renderMinimap();
    if (!state.readOnly) this._setAutosave('ok');
  },

  // What the bar and the palette do in a window too narrow for all three columns.
  _bindShell(state) {
    const { root } = state;
    // Secondary buttons shrink to their icon on a narrow bar; the text stays as the tooltip.
    for (const button of root.querySelectorAll('tf-button:is([data-compact], [data-fit-compact])')) {
      const name = button.textContent.trim();
      if (!button.hasAttribute('title')) button.setAttribute('title', name);
      if (!button.hasAttribute('data-aria-label')) button.setAttribute('aria-label', name);
    }
    const topbar = root.querySelector('.fb-topbar');
    // The bar gives up room in steps. Measuring waits for the next frame so one
    // burst of changes is one measurement, and the observer never resizes what it
    // watches inside its own callback. A step is only given back once the bar is
    // clearly wider than where it was taken, so a width that sits on the edge
    // does not flip the buttons back and forth.
    const zoomFitMore = root.querySelector('[data-role="zoom-fit-more"]');
    let level = 0;
    let tightenedAt = 0;
    let measuring = false;
    const measureTopbar = () => {
      measuring = false;
      const width = topbar.clientWidth;
      topbar.classList.remove('fb-bar-1', 'fb-bar-2', 'fb-bar-3');
      let needed = 0;
      for (const step of [1, 2, 3]) {
        if (topbar.scrollWidth <= topbar.clientWidth) break;
        topbar.classList.add(`fb-bar-${step}`);
        needed = step;
      }
      if (needed < level && !state.phone.matches && width < tightenedAt + 16) {
        for (let step = needed + 1; step <= level; step += 1) topbar.classList.add(`fb-bar-${step}`);
        needed = level;
      }
      if (needed > level) tightenedAt = width;
      level = needed;
      // Level 3 hides the button in the bar; the menu keeps the action. The
      // attribute is written only on a change: the observer below watches
      // `hidden`, so even a write of the same value would schedule the next
      // measurement and the bar would measure itself on every frame.
      const hideMore = level < 3;
      if (zoomFitMore && zoomFitMore.hidden !== hideMore) zoomFitMore.hidden = hideMore;
    };
    const fitTopbar = () => {
      if (measuring) return;
      measuring = true;
      requestAnimationFrame(measureTopbar);
    };
    // A resize is measured in the observer's own turn, before the frame is
    // painted, so a narrowing window never shows the bar overflowing for a frame.
    // The shell is watched, not the bar: it is as wide, and the bar's own height
    // follows the step taken here.
    const barObserver = new ResizeObserver(measureTopbar);
    barObserver.observe(root);
    // Publish and Run appear and disappear with the process, and a language
    // change rewrites every label.
    const contentObserver = new MutationObserver(fitTopbar);
    contentObserver.observe(topbar, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['hidden'] });
    document.fonts?.ready.then(fitTopbar);
    state.cleanupFns.push(() => { barObserver.disconnect(); contentObserver.disconnect(); }, I18n.subscribe(fitTopbar));
    // The chip's words change its width.
    state.fitTopbar = fitTopbar;
    const paletteEl = root.querySelector('[data-role="palette"]');
    const paletteToggle = root.querySelector('[data-role="palette-toggle"]');
    state.setPaletteOpen = (open, { restoreFocus = false } = {}) => {
      const wasOpen = paletteEl.classList.contains('open');
      paletteEl.classList.toggle('open', open);
      paletteToggle.setAttribute('aria-expanded', String(open));
      // A drawer takes focus in when it opens and gives it back when it closes.
      if (open && !wasOpen && paletteToggle.offsetParent) {
        paletteEl.querySelector('tf-searchbox input, tf-searchbox')?.focus?.();
      } else if (!open && wasOpen && restoreFocus) {
        (paletteToggle.querySelector('button') ?? paletteToggle).focus?.();
      }
    };
    paletteToggle.addEventListener('click', () => state.setPaletteOpen(!paletteEl.classList.contains('open')));
    // The drawer answers Escape only when nothing sits above it: a window or
    // dialog (the overlay stack's top, which takes the key even with focus
    // fallen to the page), an open menu or a select takes that key for
    // itself, and this listener runs first (capture), so it must not steal
    // it. A select holds the focus, so the key is the drawer's only when it
    // comes from the drawer, its button, the canvas or the page itself. On a
    // phone the whole body lies under the drawer's backdrop, and the tab that
    // opened it still has the focus.
    const canvasWrap = root.querySelector('[data-role="canvas-wrap"]');
    const bodyEl = root.querySelector('[data-role="body"]');
    const bottombar = root.querySelector('.fb-bottombar');
    const closeDrawerOnEscape = (event) => {
      if (event.key !== 'Escape') return;
      const onPhone = bodyEl.classList.contains('overlay-backdrop');
      if (!onPhone && (!paletteToggle.offsetParent || !paletteEl.classList.contains('open'))) return;
      const origin = event.composedPath()[0];
      const own = origin === document.body || (onPhone ? [bodyEl, bottombar] : [paletteEl, canvasWrap]).some((place) => place.contains(origin));
      if (!own || document.querySelector('tf-menu[open]') || topOverlay()) return;
      // An open list of suggestions closes first.
      if (origin.getAttribute('role') === 'combobox' && origin.getAttribute('aria-expanded') === 'true') return;
      event.stopPropagation();
      if (onPhone) state.closePhoneDrawer();
      else state.setPaletteOpen(false, { restoreFocus: true });
    };
    document.addEventListener('keydown', closeDrawerOnEscape, true);
    state.cleanupFns.push(() => document.removeEventListener('keydown', closeDrawerOnEscape, true));
    const canvasEl = root.querySelector('[data-role="canvas"]');
    canvasEl.addEventListener('pointerdown', () => {
      if (paletteToggle.offsetParent) state.setPaletteOpen(false);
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
        ? { flowId: s.flowId, model: s.canvas.getData(), dirty: s.dirty, attention: s.attention } : null;
      if (!this._carry) this._review = null;
    }
    // The window belongs to this screen's state: a fresh one is drawn after a remount, never a stale one kept.
    if (this._reviewWindow?.isConnected) this._reviewWindow.close(true);
    this._reviewWindow = null;
    s.runWindow?.close(true);
    if (s.autosaveTimer) clearInterval(s.autosaveTimer);
    for (const fn of s.cleanupFns) { try { fn(); } catch (_) {} }
    s.palette?.destroy();
    s.canvas?.destroy();
    s.config?.destroy();
    this._state = null;
  },

  async canUnmount() {
    const state = this._state;
    if (!state || !this._hasUnsavedWork(state)) return true;
    if (state.saving || state.operationBusy || state.leaving) return false;
    // An autosave while the question is open would keep what the author is about to discard.
    state.leaving = true;
    let answer;
    try {
      // Only a button is an answer: Escape, the window's close button and the backdrop leave the question open-ended, which means stay.
      answer = await TfWindow.choose({ title: I18n.t('flows_builder.unsaved_title'), message: I18n.t('flows_builder.unsaved_message'),
        choices: [
          { action: 'stay', label: I18n.t('flows_builder.unsaved_stay') },
          { action: 'discard', label: I18n.t('flows_builder.unsaved_cancel'), variant: 'danger-solid', icon: 'trash' },
          { action: 'save', label: I18n.t('flows_builder.unsaved_confirm'), variant: 'primary' },
        ] });
    } finally { state.leaving = false; }
    if (answer === 'discard') return true;
    return answer === 'save' ? this._save() : false;
  },

  _current(state) { return this._state === state && state.root.isConnected; },

  // A value the inspector refused is not model state, so it never marks the
  // flow dirty; leaving the editor would still lose it, so it counts as unsaved.
  _hasUnsavedWork(state) {
    return state.dirty || (state.mode === 'bpmn' && (state.config?.processDraftProblems().length ?? 0) > 0);
  },

  // What the author typed and the inspector refused cannot be saved, and saving
  // around it would drop it unseen: the save says so and names the node.
  _draftSaveProblem(state, headingKey = 'bpmn.save_drafts_refused') {
    const drafts = state.config.processDraftProblems();
    if (!drafts.length) return null;
    return [I18n.t(headingKey), ...drafts].join('\n');
  },

  // Takes the author to the refused field `index` (wrapping): its body and
  // sub-processes are entered, the step is selected and the field takes focus.
  // Two steps of one name are told apart by being shown, one at a time.
  _revealDraft(state, index) {
    const targets = state.config.processDraftTargets();
    if (!targets.length) return;
    state.draftCursor = ((index % targets.length) + targets.length) % targets.length;
    const target = targets[state.draftCursor];
    const canvas = state.canvas;
    const here = canvas.selectedProcessId === target.processId && canvas.processPath.join('/') === target.path.join('/');
    if (!here) {
      canvas.navigateProcessBody(target.path, target.processId);
      state.config.renderEmpty();
      this._syncProcessPath();
      this._updateStats();
      this._renderMinimap();
    }
    canvas.selectNode(target.nodeId);
    state.config.focusDraftField(target.nodeId, target.field);
  },

  _syncProcessControls() {
    const state = this._state;
    if (!state || state.mode !== 'bpmn' || !this._current(state)) return;
    const readOnly = state.definition.archived || state.previewVersion !== null || !!state.operationBusy;
    state.readOnly = readOnly;
    state.canvas.readOnly = readOnly;
    if (state.config.readOnly !== readOnly) {
      state.config.readOnly = readOnly;
      const selected = state.canvas.nodes.find((node) => state.canvas.selectedIds.has(node.id));
      if (selected) state.config.show(selected, state.templatesMap.get(selected.type));
      else if (state.canvas.selectedEdgeId) state.config.showEdge(state.canvas.edges.find((edge) => edge.id === state.canvas.selectedEdgeId));
      else state.config.renderEmpty();
    }
    if (state.palette.readOnly !== readOnly) { state.palette.readOnly = readOnly; state.palette._render(); }
    state.root.querySelector('[data-role="name"]').toggleAttribute('disabled', readOnly);
    for (const role of ['save', 'variables', 'publish', 'import', 'undo', 'redo', 'refresh-calendar']) state.root.querySelector(`[data-role="${role}"]`).toggleAttribute('disabled', readOnly);
    state.root.querySelector('[data-role="add-body"]').toggleAttribute('disabled',
      readOnly || (state.canvas.processModel.additionalProcesses?.length || 0) >= 15);
    state.root.querySelector('[data-role="body-name"]').toggleAttribute('disabled', readOnly);
    state.root.querySelector('[data-role="start-entry"]').toggleAttribute('disabled',
      !!state.operationBusy || !state.startCatalog?.length);
    state.root.querySelector('[data-role="declarations"]').toggleAttribute('disabled', !!state.operationBusy);
    state.root.querySelector('[data-role="modeling"]').toggleAttribute('disabled', !!state.operationBusy);
    const entry = this._selectedStartEntry(state);
    const timedVersion = !!entry?.trigger?.TimerStart;
    const run = state.root.querySelector('[data-role="run"]');
    const messageVersion = !!entry?.trigger?.MessageStart;
    // A disabled button takes no pointer, so the tooltip hangs on its wrapper and
    // the same words are the button's description for assistive technology.
    const runReason = !state.definition.publishedVersion ? 'bpmn.run_reason_unpublished'
      : state.definition.archived ? 'bpmn.run_reason_archived'
        : state.operationBusy ? null
          : !entry ? 'bpmn.run_reason_choose_entry'
            : timedVersion ? 'bpmn.timer_start_manual_hint'
              : messageVersion ? 'bpmn.message_start_manual_hint'
                : !entry.trigger?.Start?.canStart ? 'bpmn.run_reason_no_access' : null;
    run.toggleAttribute('disabled', !!runReason || !!state.operationBusy);
    const runText = `${I18n.t('bpmn.run')} \u2014 ${I18n.t(runReason ?? 'bpmn.run_hint')}`;
    state.root.querySelector('[data-role="run-wrap"]').setAttribute('title', runText);
    state.root.querySelector('[data-role="run-reason"]').textContent = runText;
    const simulate = state.root.querySelector('[data-role="simulate"]');
    // Any manual start can be simulated, whichever entry the toolbar has selected; the window offers the choice.
    const simulateReason = !state.definition.publishedVersion ? 'bpmn.run_reason_unpublished'
      : state.definition.archived ? 'bpmn.run_reason_archived'
        : state.previewVersion !== null ? 'bpmn.simulation_reason_preview'
          : state.operationBusy ? null
            : !state.startCatalog?.some((candidate) => candidate.trigger?.Start?.canStart) ? 'bpmn.simulation_reason_no_manual_start' : null;
    simulate.toggleAttribute('disabled', !!simulateReason || !!state.operationBusy);
    simulate.setAttribute('title', I18n.t(simulateReason ?? 'bpmn.simulation_hint'));
    const sendStart = state.root.querySelector('[data-role="send-start"]');
    sendStart.hidden = !messageVersion || state.previewVersion !== null;
    sendStart.toggleAttribute('disabled', !!state.operationBusy || state.definition.archived
      || !entry?.trigger?.MessageStart?.canSend);
    const schedule = state.root.querySelector('[data-role="schedule"]');
    schedule.hidden = !state.startCatalog?.some((candidate) => candidate.trigger?.TimerStart);
    schedule.toggleAttribute('disabled', !!state.operationBusy);
    const timezone = state.root.querySelector('[data-role="timer-timezone"]');
    const selectedBody = processBody(state.canvas.processModel, [], state.canvas.selectedProcessId);
    timezone.hidden = !selectedBody.workCalendar && !processHasTimer({ ...selectedBody, additionalProcesses: [] });
    // Text the author typed that is not a zone stays with its error until it is
    // fixed or another body is shown; anything else follows the model.
    if (timezone.hasAttribute('error') && timezone.dataset.body === String(state.canvas.selectedProcessId)) {
      timezone.toggleAttribute('disabled', readOnly);
    } else {
      timezone.removeAttribute('error');
      timezone.value = selectedBody.timerTimezone || '';
    }
    timezone.toggleAttribute('disabled', readOnly);
    const calendarState = state.root.querySelector('[data-role="calendar-state"]');
    const currentCalendar = selectedBody.workCalendar;
    const pin = selectedBody.calendarPin;
    const locallyStale = pin && (JSON.stringify(pin.calendar) !== JSON.stringify(currentCalendar) ||
      pin.timezoneData?.ianaName !== selectedBody.timerTimezone);
    let stateName = null;
    if (currentCalendar) {
      if (!pin) stateName = 'Unpinned';
      else if (state.previewVersion !== null) stateName = 'Current';
      else stateName = locallyStale ? 'Stale' : state.definition.calendarPinState ?? 'Current';
    }
    state.calendarPinState = stateName;
    calendarState.hidden = !stateName;
    if (stateName) calendarState.textContent = I18n.t(`bpmn.calendar_state_${stateName.toLowerCase()}`);
    state.root.querySelector('[data-role="refresh-calendar"]').hidden = !currentCalendar;
    const timerSummary = state.root.querySelector('[data-role="timer-summary"]');
    const authoredTimers = state.startCatalog.filter((entry) => entry.trigger?.TimerStart?.persistedTimer);
    const timer = this._selectedStartEntry(state)?.trigger?.TimerStart?.persistedTimer
      || (authoredTimers.length === 1 ? authoredTimers[0].trigger.TimerStart.persistedTimer : null);
    timerSummary.hidden = !timer;
    timerSummary.textContent = timer ? I18n.t('bpmn.timer_latest_summary', {
      version: state.definition.publishedVersion, summary: processTimerText(timer),
    }) + (timer.lastReason ? ` · ${I18n.t('bpmn.timer_reason')}: ${processLifecycleReasonText(timer.lastReason)}` : '') : '';
    state.root.querySelector('[data-role="draft"]').hidden = state.previewVersion === null;
    state.root.querySelector('[data-role="archive"]').textContent = I18n.t(state.definition.archived ? 'bpmn.unarchive' : 'bpmn.archive');
    state.root.querySelector('[data-role="archive"]').toggleAttribute('disabled', !!state.operationBusy || state.previewVersion !== null);
    state.root.querySelector('[data-role="process-hint"]').textContent = I18n.t(state.definition.archived ? 'bpmn.archived_hint' : 'bpmn.supported_hint');
    state.root.querySelector('[data-role="publication"]').textContent = state.previewVersion !== null
      ? I18n.t('bpmn.preview_version', { version: state.previewVersion })
      : state.definition.archived ? I18n.t('bpmn.archived')
      : state.definition.publishedVersion ? I18n.t('bpmn.draft_published', { version: state.definition.publishedVersion }) : I18n.t('bpmn.draft');
  },

  async _processOperation(action) {
    const state = this._state;
    if (!state || !this._current(state) || state.operationBusy) return;
    state.operationBusy = true;
    // The banner follows the refused fields, not the operations: it stays while one is still refused.
    if (state.saveProblem !== 'draftsSave' && state.saveProblem !== 'draftsPublish') {
      this._clearSaveProblem(state);
      state.root.querySelector('[data-role="error"]').hidden = true;
    }
    this._syncProcessControls();
    try { await action(state); }
    catch (error) {
      if (!this._current(state)) return;
      this._reportPublishProblem(state, I18n.t('bpmn.request_error', { error: this._explain(state, error.message) }), 'request');
    } finally {
      state.operationBusy = false;
      if (this._current(state)) this._syncProcessControls();
    }
  },

  async _publish({ refreshCalendar = false } = {}) {
    const state = this._state;
    if (!state || state.readOnly || state.saving) return;
    this._clearSaveProblem(state);
    const drafts = this._draftSaveProblem(state, 'bpmn.publish_drafts_refused');
    if (drafts) {
      this._reportPublishProblem(state, drafts, 'draftsPublish');
      this._revealDraft(state, 0);
      return;
    }
    if (state.dirty && !await this._save()) return;
    if (!this._current(state) || state.dirty) return;
    // What the server would refuse is told here, by name, before it is asked.
    const problems = processPublishProblems(state.canvas.getData());
    if (problems.length) {
      this._reportPublishProblem(state, problems.join('\n'));
      return;
    }
    await this._processOperation(async (current) => {
      const selectedBody = processBody(current.canvas.processModel, [], current.canvas.selectedProcessId);
      const calendar = selectedBody.workCalendar;
      const stale = !!calendar && current.definition.calendarPinState === 'Stale';
      if (stale || refreshCalendar) {
        const approved = await TfWindow.confirm({ title: I18n.t('bpmn.calendar_refresh_title'),
          message: I18n.t('bpmn.calendar_refresh_hint'), confirmLabel: I18n.t('bpmn.calendar_refresh'),
          cancelLabel: I18n.t('common.cancel') });
        if (!approved || !this._current(current)) return;
      }
      if (processHasTimerStart(current.canvas.getData())) {
        const timerTimezones = [...new Set([current.canvas.processModel,
          ...(current.canvas.processModel.additionalProcesses || [])]
          .filter((body) => body.nodes.some((node) => node.kind?.TimerStart))
          .map((body) => body.timerTimezone || I18n.t('bpmn.timer_timezone_required')))];
        const approved = await TfWindow.confirm({ title: I18n.t('bpmn.timer_publish_title'), message: I18n.t('bpmn.timer_publish_hint', { timezone: timerTimezones.join(', ') }), confirmLabel: I18n.t('bpmn.publish') });
        if (!approved || !this._current(current)) return;
      }
      const response = await ApiBinary.one('processDefinitionPublishRequest', current.publishCommand({ definitionId: current.flowId,
        expectedRevision: current.definition.draftRevision, ...(stale || refreshCalendar ? { repinCalendar: true } : {}) }));
      if (!this._current(current)) return;
      current.definition = { ...response.definition, model: response.version.model };
      current.canvas.adoptPublishedProcessModel(response.version.model);
      toast(I18n.t('bpmn.published', { version: response.version.version }), 'success');
      const actual = await ApiBinary.one('processDefinitionGetRequest', { definitionId: current.flowId });
      if (!this._current(current)) return;
      current.startCatalog = actual.startCatalog;
      this._syncStartCatalog();
    });
  },

  async _runProcess() {
    const state = this._state;
    if (!state || state.definition.archived || !state.definition.publishedVersion) return;
    const version = state.previewVersion ?? state.definition.publishedVersion;
    this._warnIgnoredDrafts(state);
    await this._processOperation(async (current) => {
      const response = await ApiBinary.one('processVersionGetRequest', { definitionId: current.flowId, version });
      if (!this._current(current)) return;
      const entry = this._selectedStartEntry(current);
      const selected = response.startCatalog.find((candidate) =>
        candidate.processId === entry?.processId
          && candidate.startNodeId === entry?.startNodeId);
      if (!selected) throw new Error(I18n.t('bpmn.start_entry_changed'));
      if (selected.trigger?.TimerStart) {
        await openProcessSchedule(current.flowId);
        return;
      }
      if (selected.trigger?.MessageStart) {
        if (version === current.definition.publishedVersion && selected.trigger.MessageStart.canSend) {
          openProcessMessageSend({ Start: { definitionId: current.flowId,
            processId: selected.processId, startNodeId: selected.startNodeId } },
          [selected.trigger.MessageStart.messageName]);
        }
        return;
      }
      if (!selected.trigger?.Start?.canStart) throw new Error(I18n.t('bpmn.start_entry_changed'));
      openProcessRun({ ...current.definition, model: response.version.model },
        [response.version], response.startCatalog, selected);
    });
  },

  async _simulateProcess() {
    const state = this._state;
    if (!state || state.definition.archived || !state.definition.publishedVersion) return;
    const version = state.definition.publishedVersion;
    this._warnIgnoredDrafts(state);
    await this._processOperation(async (current) => {
      const response = await ApiBinary.one('processVersionGetRequest', { definitionId: current.flowId, version });
      if (!this._current(current)) return;
      const entry = this._selectedStartEntry(current);
      const manual = response.startCatalog.filter((candidate) => candidate.trigger?.Start?.canStart);
      // The chosen entry when it can be simulated, else the only one that can; with several the window asks.
      const selected = manual.find((candidate) => candidate.processId === entry?.processId
        && candidate.startNodeId === entry?.startNodeId) ?? (manual.length === 1 ? manual[0] : null);
      if (!manual.length) throw new Error(I18n.t('bpmn.start_entry_changed'));
      openProcessSimulation({ ...current.definition, model: response.version.model },
        response.version, response.startCatalog, selected,
        current.root.querySelector('[data-role="more"]'));
    });
  },

  async _archiveProcess() {
    const state = this._state;
    if (!state || state.operationBusy || state.previewVersion !== null) return;
    if (state.dirty && !await this._save()) return;
    const archived = !state.definition.archived;
    const approved = await TfWindow.confirm({ title: I18n.t(archived ? 'bpmn.archive' : 'bpmn.unarchive'), message: I18n.t(archived ? 'bpmn.archive_hint' : 'bpmn.unarchive_hint') });
    if (!approved || !this._current(state)) return;
    await this._processOperation(async (current) => {
      const response = await ApiBinary.one('processDefinitionArchiveRequest', current.archiveCommand({ definitionId: current.flowId, expectedRevision: current.definition.draftRevision, archived }));
      if (!this._current(current)) return;
      current.definition = response.definition;
      const actual = await ApiBinary.one('processDefinitionGetRequest', { definitionId: current.flowId });
      if (!this._current(current)) return;
      current.startCatalog = actual.startCatalog;
      this._syncStartCatalog();
      current.root.querySelector('[data-role="system-readonly"]')?.remove();
      current.root.classList.remove('fb-readonly');
    });
  },

  async _loadDraft() {
    await this._processOperation(async (state) => {
      const response = await ApiBinary.one('processDefinitionGetRequest', { definitionId: state.flowId });
      if (!this._current(state)) return;
      state.definition = response.definition;
      state.startCatalog = response.startCatalog;
      this._syncStartCatalog();
      state.previewVersion = null;
      state.canvas.setData(response.definition.model);
      this._syncProcessBodySelect();
      state.root.querySelector('[data-role="name"]').value = response.definition.name;
      state.dirty = false;
      this._setAutosave('ok');
    });
  },

  _importProcess(initialXml = '') {
    const state = this._state;
    if (!state || state.readOnly) return;
    const section = document.createElement('div');
    section.className = 'fb-process-import';
    section.innerHTML = `<tf-file-input accept=".bpmn,.xml" label="${escapeAttr(I18n.t('bpmn.xml_file'))}"></tf-file-input>
      <tf-code-editor language="html" aria-label="${escapeAttr(I18n.t('bpmn.xml_document'))}"></tf-code-editor>
      <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.import_editor_hint'))}</p>
      <tf-alert data-file-error tone="danger" hidden></tf-alert>`;
    const editor = section.querySelector('tf-code-editor');
    editor.labels = processEditorLabels();
    if (initialXml) editor.value = initialXml;
    // Escape inside the editor is its way out of the Tab trap (Escape, then Tab); it must not also close the window.
    editor.addEventListener('keydown', (event) => { if (event.key === 'Escape') event.stopPropagation(); });
    let fileGeneration = 0;
    let fileBusy = false;
    let submitted = false;
    const win = openFormWindow({ title: I18n.t('bpmn.import_xml'), icon: 'arrow-up', subject: state.definition.name,
      note: { text: I18n.t('bpmn.import_hint') }, sections: [section], submitLabel: I18n.t('bpmn.import_apply'),
      canSubmit: () => !fileBusy && !!section.querySelector('tf-code-editor').value.trim() && this._current(state) && !state.readOnly,
      collect: () => section.querySelector('tf-code-editor').value,
      onSubmit: async (xml) => {
        checkProcessDocument(xml);
        const response = await ApiBinary.one('processXmlImportRequest', { xml });
        if (!this._current(state) || !win.isConnected || state.readOnly) throw new Error(I18n.t('bpmn.editor_changed'));
        // A clean import has nothing to read; anything else is shown before a single element is loaded.
        if (processImportNeedsReview(response)) {
          submitted = true;
          this._openImportReview(state, response, xml, false);
          return undefined;
        }
        if (!await this._loadImport(state, response)) throw new Error(I18n.t('bpmn.import_not_loaded'));
        submitted = true;
        return { message: I18n.t('bpmn.imported_draft') };
      },
    });
    // Dismissing the form with pasted text in it (Escape, the backdrop) asks first; Cancel is the explicit way out.
    win.addEventListener('close-request', async (event) => {
      if (submitted || win._asking || !editor.value.trim()) return;
      event.preventDefault();
      win._asking = true;
      const discard = await TfWindow.confirm({ title: I18n.t('bpmn.import_discard_title'), message: I18n.t('bpmn.import_discard_hint'),
        confirmLabel: I18n.t('bpmn.import_discard'), cancelLabel: I18n.t('bpmn.import_keep_editing'), danger: true });
      win._asking = false;
      if (discard && win.isConnected) win.close(true);
    });
    section.querySelector('tf-file-input').addEventListener('change', async (event) => {
      if (event.target.tagName !== 'TF-FILE-INPUT') return;
      const generation = ++fileGeneration;
      const file = event.detail.files[0];
      if (!file) return;
      const error = section.querySelector('[data-file-error]');
      error.hidden = true;
      fileBusy = true;
      try {
        if (file.size > 512 * 1024) throw new Error(I18n.t('bpmn.document_too_large'));
        const xml = await file.text();
        if (generation !== fileGeneration || !win.isConnected) return;
        checkProcessDocument(xml);
        section.querySelector('tf-code-editor').value = xml;
      } catch (failure) {
        if (generation !== fileGeneration || !win.isConnected) return;
        error.hidden = false;
        error.setAttribute('message', failure.message);
      } finally {
        if (generation === fileGeneration) { fileBusy = false; section.dispatchEvent(new CustomEvent('change', { bubbles: true })); }
      }
    });
  },

  _openImportReview(state, response, xml, loaded) {
    this._review = { flowId: state.flowId, response, xml, loaded };
    this._reviewWindow = openProcessImportReview({ response, loaded,
      returnFocus: state.root.querySelector('[data-role="more"]'),
      onImport: async () => {
        const done = await this._loadImport(state, response);
        if (done && this._review?.response === response) this._review.loaded = true;
        return done;
      },
      onReveal: (row) => this._revealElement(state, row.nodeId),
      onBack: () => this._importProcess(xml),
      onDismiss: () => { if (state.generation === this._mounts && this._review?.response === response) this._review = null; } });
  },

  // Replaces the draft with an imported model. The import is the author's
  // consent to what it translated, so the elements it flagged are marked
  // afterwards; the replaced draft cannot be undone, hence the question when
  // it holds unsaved work.
  async _loadImport(state, response) {
    if (!this._current(state) || state.readOnly) {
      toast(I18n.t('bpmn.editor_changed'), 'warning');
      return false;
    }
    // Autosave clears the dirty flag within seconds, so what counts is whether the editor holds a drawing at all.
    if ((state.dirty || !processIsPristine(state.canvas.getData())) && !await TfWindow.confirm({ title: I18n.t('bpmn.import_replace_title'), message: I18n.t('bpmn.import_replace_hint'),
      confirmLabel: I18n.t('bpmn.import_as_draft'), cancelLabel: I18n.t('common.cancel') })) return false;
    if (!this._current(state) || state.readOnly) {
      toast(I18n.t('bpmn.editor_changed'), 'warning');
      return false;
    }
    state.canvas.setData(response.model);
    const notes = new Map();
    for (const diagnostic of response.diagnostics || []) {
      if (processDiagnosticSeverity(diagnostic) !== 'warning') continue;
      const where = processElementNode(response.model, diagnostic.elementId);
      if (where) notes.set(where.nodeId, [...(notes.get(where.nodeId) ?? []), diagnostic]);
    }
    state.attention = { flagged: processImportFlagged(response.model, response.diagnostics), notes, unbound: new Set() };
    this._syncAttention(state, state.canvas.getData());
    this._syncProcessBodySelect();
    this._markDirty();
    this._updateStats();
    this._renderMinimap();
    this._syncProcessControls();
    state.canvas.fitToContent();
    return true;
  },

  // The banner and the canvas marks follow the model: an element leaves the
  // list when its Service task gets an implementation or the author reviews it,
  // and the banner goes with the last one.
  _syncAttention(state, model) {
    if (state.mode !== 'bpmn' || !state.canvas) return;
    let targets = processAttentionTargets(model, state.attention.flagged);
    // The warning about an unbound step is the unboundness: once the step is bound it is settled, whatever else was said.
    const unboundNow = new Set(targets.filter((target) => target.reasons.includes('unbound')).map((target) => target.nodeId));
    let settled = false;
    for (const id of state.attention.unbound) {
      if (unboundNow.has(id)) continue;
      state.attention.unbound.delete(id); settled = true;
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
    if (!banner) return;
    banner.hidden = !targets.length;
    // The warnings of an import are not part of the model: they are listed only until the editor is left.
    const session = state.attention.flagged.size ? ` ${I18n.t('bpmn.attention_session_note')}` : '';
    banner.setAttribute('message', I18n.t('bpmn.attention_banner', { count: targets.length }) + session);
  },

  _revealAttention(state) {
    const targets = processAttentionTargets(state.canvas.getData(), state.attention.flagged);
    const selected = state.canvas.nodes.find((node) => state.canvas.selectedIds.has(node.id));
    const target = processNextAttention(targets, selected?.id);
    if (!target) return;
    this._revealElement(state, target.nodeId);
    // Focus stays on the button so the next press works from the keyboard; the status says where the jump went.
    const names = processElementNames(state.canvas.getData());
    state.root.querySelector('[data-role="attention-status"]').textContent = I18n.t('bpmn.attention_selected',
      { name: names.get(target.nodeId) ?? target.nodeId, position: targets.indexOf(target) + 1, total: targets.length });
  },

  // Enters the body that holds the element and selects it, as the jump to a refused field does.
  _revealElement(state, nodeId) {
    if (!this._current(state)) return;
    const where = processElementNode(state.canvas.getData(), nodeId);
    if (!where) return;
    const canvas = state.canvas;
    const here = canvas.selectedProcessId === where.processId && canvas.processPath.join('/') === where.path.join('/');
    if (!here) {
      canvas.navigateProcessBody(where.path, where.processId);
      state.config.renderEmpty();
      this._syncProcessPath();
      this._updateStats();
      this._renderMinimap();
    }
    canvas.selectNode(nodeId);
    canvas.revealNode(nodeId);
  },

  _dismissAttention(state, nodeId) {
    if (!this._current(state) || state.readOnly) return;
    state.attention.flagged.delete(nodeId);
    state.attention.notes.delete(nodeId);
    this._syncAttention(state, state.canvas.getData());
    const node = state.canvas.nodes.find((candidate) => candidate.id === nodeId);
    if (node && state.canvas.selectedIds.has(nodeId)) state.config.show(node, state.templatesMap.get(node.type));
  },

  async _exportProcess() {
    const state = this._state;
    if (!state || state.operationBusy) return;
    if (state.previewVersion === null && state.dirty && !await this._save()) return;
    if (state.previewVersion === null) this._warnIgnoredDrafts(state);
    await this._processOperation(async (current) => {
      const response = await ApiBinary.one('processXmlExportRequest', { definitionId: current.flowId, version: current.previewVersion });
      if (!this._current(current)) return;
      const url = URL.createObjectURL(new Blob([response.xml], { type: 'application/xml;charset=utf-8' }));
      const link = document.createElement('a');
      link.href = url;
      link.download = `${current.definition.name.replace(/[^\p{L}\p{N}_-]/gu, '_')}.bpmn`;
      link.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    });
  },

  async _openProcessVersions() {
    const state = this._state;
    if (!state || !this._current(state)) return;
    const win = document.createElement('tf-window');
    win.setAttribute('title', I18n.t('bpmn.versions'));
    win.setAttribute('modal', '');
    win.setAttribute('buttons', 'close');
    win.setAttribute('width', '800');
    win.setAttribute('initial-x', 'center');
    win.setAttribute('initial-y', 'center');
    win.innerHTML = `<div slot="body" class="fb-process-content"><tf-alert tone="danger" data-error hidden></tf-alert><tf-table page-size="25" page="1" empty-message="${escapeAttr(I18n.t('bpmn.versions_empty'))}"><tf-column key="label" label="${escapeAttr(I18n.t('bpmn.version'))}"></tf-column><tf-column key="at" label="${escapeAttr(I18n.t('bpmn.published_at'))}"></tf-column></tf-table></div>`;
    document.body.appendChild(win);
    const table = win.querySelector('tf-table');
    let offset = 0;
    let generation = 0;
    let previewGeneration = 0;
    const current = () => this._current(state) && win.isConnected;
    const error = (failure) => {
      if (!current()) return;
      const alert = win.querySelector('[data-error]');
      alert.hidden = false;
      alert.setAttribute('message', I18n.t('bpmn.request_error', { error: failure.message }));
    };
    table.rowKey = 'version';
    table.rowActionsKey = (row) => row.version;
    table.rowActions = (_row, _index, selected) => {
      const button = document.createElement('tf-button');
      button.setAttribute('variant', 'secondary');
      button.textContent = I18n.t('bpmn.preview');
      button.addEventListener('click', async () => {
        const request = ++previewGeneration;
        const version = selected().version;
        if (state.dirty && !await this._save()) return;
        if (!current() || request !== previewGeneration || state.dirty) return;
        try {
          const response = await ApiBinary.one('processVersionGetRequest', { definitionId: state.flowId, version });
          if (!current() || request !== previewGeneration) return;
          state.previewVersion = response.version.version;
          state.startCatalog = response.startCatalog;
          state.canvas.setData(response.version.model);
          this._syncProcessBodySelect();
          this._syncStartCatalog();
          this._syncProcessControls();
          this._updateStats();
          this._renderMinimap();
          win.close();
        } catch (failure) { if (request === previewGeneration) error(failure); }
      });
      return button;
    };
    const load = async () => {
      const request = ++generation;
      try {
        const response = await ApiBinary.one('processVersionListRequest', { definitionId: state.flowId, offset, limit: 25 });
        if (!current() || request !== generation) return;
        table.setAttribute('page', String(offset / 25 + 1));
        table.setAttribute('total', String(response.total));
        table.rows = response.versions.map((version) => ({ ...version, label: I18n.t('bpmn.version_number', { version: version.version }), at: new Date(version.publishedAtMs).toLocaleString(I18n.getLanguage()) }));
      } catch (failure) { if (request === generation) error(failure); }
    };
    table.addEventListener('page-change', (event) => { offset = (event.detail.page - 1) * 25; load(); });
    await load();
  },

  _markDirty() {
    const s = this._state;
    if (!s || s.readOnly) return;
    s.dirty = true;
    s.editRevision += 1;
    this._setAutosave('pending');
    this._updateStats();
  },

  // Jeden punkt, w którym powstaje napis o stanie zapisu - „Zapisano" obok
  // trzech bloków z czerwoną obwódką i wierszem „wymagane" przeczy płótnu, więc
  // stan zapisany raportuje też, ile bloków czeka na konfigurację.
  _setAutosave(kind, reason = '') {
    const s = this._state;
    if (!s) return;
    const el = s.root.querySelector('[data-role="autosave"]');
    const t = s.root.querySelector('[data-role="autosave-text"]');
    if (!el || !t) return;
    const incomplete = s.canvas.incompleteNodeCount();
    const warn = kind === 'blocked' || (kind === 'ok' && incomplete > 0);
    el.classList.toggle('pending', kind === 'pending');
    el.classList.toggle('error', kind === 'error');
    el.classList.toggle('warn', warn);
    const glyph = (kind === 'error' || warn) ? 'alert' : 'check';
    el.querySelector('svg use')?.setAttribute('href', `#i-${glyph}`);
    if (kind === 'pending') t.textContent = I18n.t('flows_builder.autosave_pending');
    else if (kind === 'error') t.textContent = I18n.t('flows_builder.autosave_error');
    else if (kind === 'blocked') t.textContent = I18n.t('flows_builder.autosave_blocked');
    else if (warn) t.textContent = I18n.t('flows_builder.autosave_incomplete', { count: incomplete });
    else t.textContent = I18n.t('flows_builder.autosave_saved');
    // A narrow bar has room for the number, not for the words.
    s.root.querySelector('[data-role="autosave-count"]').textContent = warn && incomplete ? String(incomplete) : '';
    // The whole message, for the pointer, a tap, the keyboard and a screen reader:
    // the chip has room for a short one, and a silent autosave has no toast to
    // name the element that blocks it.
    let hint = t.textContent;
    if (reason) hint = `${hint} - ${reason}`;
    else if (kind === 'ok' && warn) hint = I18n.t('flows_builder.autosave_incomplete_hint', { count: incomplete });
    s.root.querySelector('[data-role="autosave-tip"]').setAttribute('text', hint);
    el.setAttribute('aria-label', hint);
    s.fitTopbar?.();
  },

  _updateStats() {
    const s = this._state;
    if (!s || !s.canvas) return;
    const stats = s.root.querySelector('[data-role="stats"]');
    if (stats) stats.textContent = I18n.t('flows_builder.stats', { nodes: s.canvas.nodes.length, edges: s.canvas.edges.length });
  },

  _syncProcessPath() {
    const state = this._state;
    if (!state || state.mode !== 'bpmn') return;
    const path = state.canvas.processPath;
    state.palette.setProcessDepth(path.length);
    const up = state.root.querySelector('[data-role="scope-up"]');
    const label = state.root.querySelector('[data-role="scope-path"]');
    state.root.querySelector('.fb-breadcrumb').classList.toggle('fb-breadcrumb-scoped', path.length > 0);
    up.hidden = path.length === 0;
    label.hidden = path.length === 0;
    state.root.querySelector('[data-role="scope-sep"]').hidden = path.length === 0;
    let body = processBody(state.canvas.processModel, [],
      state.canvas.selectedProcessId);
    const elementNames = processElementNames(state.canvas.processModel);
    const names = [];
    for (const id of path) {
      // Siblings that share a name are numbered; the path as a whole is numbered
      // too, so "Sub-process › Sub-process" never reads as one place twice.
      const labels = processDistinctLabels(body.nodes.map((candidate) => [candidate.id, elementNames.get(candidate.id)]));
      names.push(labels.get(id));
      body = processBody(body, [id]);
    }
    const onPath = processDistinctLabels(names.map((name, index) => [index, name]));
    state.scopeNames = names.map((_, index) => onPath.get(index));
    this._syncCrumb(state);
    this._syncProcessBodySelect();
  },

  // The path reads from the outside in: process, the definition, the sub-processes
  // entered and, last, the element selected. Inside a sub-process the definition
  // name moves into the scope label so it stays before them, and the last crumb
  // appears only for a selection; unscoped it shows the definition when nothing is.
  _syncCrumb(state, selected = this._selectedNode(state)) {
    const root = state.root;
    const crumb = root.querySelector('[data-role="crumb-name"]');
    const separator = root.querySelector('[data-role="crumb-sep"]');
    const flowName = root.querySelector('[data-role="name"]')?.value || state.flow?.name || I18n.t('flows_builder.crumb_empty');
    const scoped = state.mode === 'bpmn' && state.canvas?.processPath.length > 0;
    const label = root.querySelector('[data-role="scope-path"]');
    if (label) label.textContent = [flowName, ...(state.scopeNames || [])].join(' › ');
    crumb.textContent = selected
      ? processNodeLabels(state.canvas.nodes, state.canvas.templates).get(selected.id) ?? getNodeDisplayTitle(selected, state.templatesMap.get(selected.type))
      : flowName;
    crumb.hidden = separator.hidden = scoped && !selected;
  },

  _selectedNode(state) {
    const canvas = state.canvas;
    return canvas?.selectedIds.size === 1 ? canvas.nodes.find((node) => canvas.selectedIds.has(node.id)) ?? null : null;
  },

  _syncProcessBodySelect() {
    const state = this._state;
    if (!state || state.mode !== 'bpmn' || !state.canvas) return;
    const model = state.canvas.processModel;
    const bodies = [model, ...(model.additionalProcesses || [])];
    const select = state.root.querySelector('[data-role="body-select"]');
    const labels = processBodyLabels(model);
    select?.setOptions(bodies.map((body) => ({
      value: body.processId, label: labels.get(body.processId),
    })), state.canvas.selectedProcessId);
    const name = state.root.querySelector('[data-role="body-name"]');
    if (name) name.value = processBody(model, [], state.canvas.selectedProcessId).processName || '';
  },

  _selectedStartEntry(state) {
    const value = state.root.querySelector('[data-role="start-entry"]')?.value;
    if (value == null || value === '') return undefined;
    const index = Number(value);
    return Number.isInteger(index) ? state.startCatalog?.[index] : undefined;
  },

  _syncStartCatalog() {
    const state = this._state;
    if (!state || state.mode !== 'bpmn') return;
    const select = state.root.querySelector('[data-role="start-entry"]');
    const current = select.value;
    const labels = processStartEntryLabels(state.startCatalog, state.canvas.processModel);
    // The only entry there is needs no choosing.
    const chosen = current && state.startCatalog[Number(current)] ? current : state.startCatalog.length === 1 ? '0' : '';
    select.setOptions([{ value: '', label: I18n.t('bpmn.start_entry'), disabled: true }, ...state.startCatalog.map((entry, index) => ({
      value: String(index), label: labels.get(index),
    }))], chosen);
  },

  // Takes what is typed in the time zone field into the model, as the engine
  // spells it. Returns the refusal text when the field holds something that is
  // not a zone: that text is never replaced by the saved value behind the
  // author's back.
  _commitTimezone(state) {
    const field = state.root.querySelector('[data-role="timer-timezone"]');
    if (!field || field.hidden || state.readOnly) return null;
    const typed = field.value.trim();
    const canonical = processTimezoneCanonical(typed);
    if (canonical === null) {
      const text = I18n.t('bpmn.timer_timezone_invalid', { zone: typed });
      field.dataset.body = String(state.canvas.selectedProcessId);
      field.setAttribute('error', text);
      return text;
    }
    field.removeAttribute('error');
    if (canonical !== field.value) field.value = canonical;
    const body = processBody(state.canvas.processModel, [], state.canvas.selectedProcessId);
    if (canonical !== (body.timerTimezone || '')) state.canvas.updateProcessTimezone(canonical);
    return null;
  },

  async _save({ silent = false } = {}) {
    const s = this._state;
    if (!s || s.saving || s.readOnly) return false;
    if (s.mode === 'bpmn') {
      const field = s.root.querySelector('[data-role="timer-timezone"]');
      // An autosave must not judge a zone that is still being typed.
      if (silent && field?.contains(document.activeElement)) return false;
      const problem = this._commitTimezone(s);
      if (problem) {
        this._reportSaveProblem(s, problem, silent);
        if (!silent) { s.showSettings(true); field?.focus(); }
        return false;
      }
    }
    // Walidacja klient-side przed wyslaniem do backendu - porty, wiszace
    // krawedzie, cykle. Backend ma swoj validate_flow_json_str, wiec to jest
    // ochrona przed zbednym round-tripem i czytelnym komunikatem inline.
    const drafts = s.mode === 'bpmn' ? this._draftSaveProblem(s) : null;
    if (drafts) {
      this._reportSaveProblem(s, drafts, silent, 'draftsSave');
      if (!silent) this._revealDraft(s, 0);
      return false;
    }
    // A protection block without its recipient or purpose is still being filled in,
    // not broken: a silent save waits and says so in the status, a save the author
    // asked for names the block.
    const unfinished = s.canvas.protectionProblems();
    if (silent && unfinished.length) {
      this._setAutosave('blocked', unfinished[0]);
      return false;
    }
    const errors = [...unfinished, ...s.canvas.validate()];
    if (errors.length > 0) {
      this._reportSaveProblem(s, errors.length > 1
        ? I18n.t('flows_builder.save_blocked_more', { first: errors[0], count: errors.length - 1 }) : errors[0], silent);
      if (!silent && s.mode === 'bpmn') this._revealMissingTimezone(s, errors);
      return false;
    }
    s.saving = true;
    s.inflight = new Promise((resolve) => { s.finishSave = resolve; });
    const editRevision = s.editRevision;
    try {
      const nameEl = s.root.querySelector('[data-role="name"]');
      const statusEl = s.root.querySelector('[data-role="status"]');
      const name = (nameEl.value || '').trim() || I18n.t('flows_builder.default_name');
      const status = statusEl.value || 'draft';
      const data = s.canvas.getData();
      if (s.mode === 'bpmn') {
        checkProcessDocument(JSON.stringify(data));
        const response = await ApiBinary.one('processDefinitionSaveRequest', s.saveCommand({
          definitionId: s.flowId, expectedRevision: s.definition.draftRevision,
          name, description: s.definition.description, model: data,
        }));
        if (!this._current(s)) return false;
        s.definition = response.definition;
        s.flow.name = response.definition.name;
        s.dirty = s.editRevision !== editRevision;
        this._syncProcessControls();
        this._clearSaveProblem(s);
        this._setAutosave(s.dirty ? 'pending' : 'ok');
        if (!silent) toast(I18n.t('bpmn.saved'), 'success');
        return true;
      }
      // `variables` dopisujemy tylko gdy niepuste - pusty flow round-trippuje
      // byte-identycznie z legacy flow_json (serde skip_serializing_if).
      const graph = { nodes: data.nodes, edges: data.edges };
      if (Array.isArray(s.flowVariables) && s.flowVariables.length > 0) {
        graph.variables = s.flowVariables;
      }
      if (s.flowAgentTool) graph.agent_tool = s.flowAgentTool;
      if (s.flowRestService) graph.rest_service = s.flowRestService;
      const graphJson = JSON.stringify(graph);
      await ApiBinary.action('flowUpdateRequest', {
        flowId: String(s.flowId),
        name,
        description: s.flow.description ?? null,
        flowJson: graphJson,
        status,
      });
      s.flow = {
        ...s.flow,
        name,
        status,
        flow_json: graphJson,
      };
      if (!this._current(s)) return false;
      s.dirty = s.editRevision !== editRevision;
      this._clearSaveProblem(s);
      this._setAutosave('ok');
      if (!silent) toast(I18n.t('flows_builder.save_success'), 'success');
      return true;
    } catch (err) {
      if (!this._current(s)) return false;
      this._reportSaveProblem(s, this._explain(s, err.message), silent);
      return false;
    } finally {
      s.saving = false;
      s.finishSave?.();
      s.inflight = null;
    }
  },

  // A refused save for want of a time zone takes the author to the field: its
  // body is shown, the settings row (folded on a short window) is opened and the
  // field is focused. A silent autosave never moves focus.
  _revealMissingTimezone(state, errors) {
    const gap = processTimezoneGaps(state.canvas.getData())[0];
    if (!gap || !errors.includes(processTimezoneText(gap))) return;
    if (gap.processId !== state.canvas.selectedProcessId) {
      state.canvas.navigateProcessBody([], gap.processId);
      state.config.renderEmpty();
      this._syncProcessPath();
      this._updateStats();
      this._renderMinimap();
    }
    state.showSettings(true);
    this._syncProcessControls();
    state.root.querySelector('[data-role="timer-timezone"]').focus();
  },

  // Messages from the server and the codec cite elements by internal id; the
  // author sees their names.
  _explain(state, message) {
    return state.mode === 'bpmn' ? processExplainError(message, state.canvas.getData(), state.processOptions) : explainServiceAccountError(message);
  },

  // A save that cannot go through says so where the author looks: the status
  // text, a banner under the toolbar naming the element, and, for a save the
  // author asked for, a toast. A silent autosave repeats every ten seconds and
  // must not toast each time.
  _reportSaveProblem(state, text, silent, kind = 'save') {
    this._setAutosave('error', text);
    const alert = state.root.querySelector('[data-role="error"]');
    if (alert) {
      alert.hidden = false;
      alert.setAttribute('message', text);
      state.saveProblem = kind;
    }
    this._syncDraftNext(state);
    if (!silent) toast(text, 'error');
  },

  // A publication the author asked for and the editor refuses before asking the
  // server is not a failed save: the draft stays as saved, so the status keeps
  // saying so and only the banner and a toast name the cause.
  _reportPublishProblem(state, text, kind = 'publish') {
    const alert = state.root.querySelector('[data-role="error"]');
    if (alert) {
      alert.hidden = false;
      alert.setAttribute('message', text);
      state.saveProblem = kind;
    }
    this._syncDraftNext(state);
    toast(text, 'error');
  },

  _clearSaveProblem(state) {
    if (!state.saveProblem) return;
    state.saveProblem = false;
    const alert = state.root.querySelector('[data-role="error"]');
    if (alert) alert.hidden = true;
    this._syncDraftNext(state);
  },

  // Only a banner about several refused fields has a next one to go to.
  _syncDraftNext(state) {
    const next = state.root.querySelector('[data-role="next-draft"]');
    if (!next) return;
    const drafts = state.saveProblem === 'draftsSave' || state.saveProblem === 'draftsPublish';
    next.hidden = !(drafts && state.config.processDraftTargets().length > 1);
  },

  // An operation on the saved or published model goes on without the refused
  // fields; the author is told which ones it leaves out.
  _warnIgnoredDrafts(state) {
    const text = this._draftSaveProblem(state, 'bpmn.operation_drafts_ignored');
    if (text) toast(text, 'warning');
  },

  // A refusal of the save follows the model: after an edit, a mode change or an
  // undo the banner lists the problems the editor still finds, and goes away when
  // there are none, so it never outlives its cause next to "Unsaved changes". A
  // refusal only the server can judge returns with the next save if it still holds.
  _syncSaveBanner(state) {
    if (state.saveProblem !== 'save') return;
    const errors = [...state.canvas.protectionProblems(), ...state.canvas.validate()];
    if (!errors.length) {
      this._clearSaveProblem(state);
      this._setAutosave(state.dirty ? 'pending' : 'ok');
      return;
    }
    const text = errors.length > 1 ? I18n.t('flows_builder.save_blocked_more', { first: errors[0], count: errors.length - 1 }) : errors[0];
    state.root.querySelector('[data-role="error"]')?.setAttribute('message', text);
    this._setAutosave('error', text);
  },

  // The banner for refused fields lists what is still refused: it follows the
  // fixes, and goes away with the last one instead of outliving them.
  _syncDraftBanner(state) {
    const kind = state.saveProblem;
    if (kind !== 'draftsSave' && kind !== 'draftsPublish') return;
    const text = this._draftSaveProblem(state, kind === 'draftsSave' ? 'bpmn.save_drafts_refused' : 'bpmn.publish_drafts_refused');
    if (!text) {
      this._clearSaveProblem(state);
      if (kind === 'draftsSave') this._setAutosave(state.dirty ? 'pending' : 'ok');
      return;
    }
    state.root.querySelector('[data-role="error"]')?.setAttribute('message', text);
    this._syncDraftNext(state);
    if (kind === 'draftsSave') this._setAutosave('error', text);
  },

  /** "Uruchom": one run of the saved flow on a text. Unsaved edits are saved first or nothing runs. */
  async _runFlow(anchor) {
    const s = this._state;
    if (s.openingRun) return;
    s.openingRun = true;
    try {
      // An autosave on its way decides whether anything is still unsaved.
      await s.inflight;
      if (this._current(s) && s.dirty) {
        const save = await TfWindow.confirm({ title: I18n.t('flows_builder.unsaved_title'),
          message: I18n.t('flow_run.unsaved'), confirmLabel: I18n.t('flow_run.unsaved_confirm') });
        if (!save) return;
        await s.inflight;
        if (this._current(s) && s.dirty) await this._save();
      }
      if (!this._current(s) || s.dirty) return;
      const blocker = runBlocker(s.flow);
      if (blocker) toast(I18n.t(`flow_run.blocked.${blocker}`), 'warning', 8000);
      else s.runWindow = openFlowRun({ flow: s.flow, anchor });
    } finally { s.openingRun = false; }
  },

  /** "Ustawienia przepływu": offer the flow as a /v1 model. The current name is read from the flow list, which carries it. */
  async _openPublication(anchor) {
    const s = this._state;
    if (!s || s.readOnly || s.mode === 'bpmn') return;
    let current;
    try {
      current = await currentPublication(String(s.flowId));
    } catch {
      toast(I18n.t('flow_publication.load_error'), 'error');
      return;
    }
    if (!this._current(s)) return;
    openPublicationWindow({
      flow: { id: String(s.flowId), name: s.flow?.name ?? '', flowJson: s.flow?.flow_json ?? '' },
      current,
      anchor,
      // The declarations are also kept for the next save of the canvas, which
      // writes the whole flow JSON again.
      onSaved: ({ publishedModelName, agentTool, restService, flowJson }) => {
        s.flow = { ...s.flow, publishedModelName, flow_json: flowJson };
        s.flowAgentTool = agentTool;
        s.flowRestService = restService;
      },
    });
  },

  async _openVariables() {
    const s = this._state;
    if (!s) return;
    if (s.readOnly) return;
    if (s.mode === 'bpmn') {
      openProcessVariables(processBody(s.canvas.processModel, s.canvas.processPath).variables, (values) => {
        if (!this._current(s) || s.readOnly) return;
        s.canvas.updateProcessVariables(values);
      });
      return;
    }
    const result = await openVariablesEditor(s.flowVariables || []);
    if (result === null || !this._current(s)) return;
    s.flowVariables = result;
    this._markDirty();
    toast(I18n.t('flows_vars.saved', { count: result.length }), 'success');
  },

  _onKey(ev) {
    const s = this._state;
    if (!s) return;
    if (ev.composedPath().some(isTextEntryOrDialog)) return;
    if (ev.key === 'Escape') {
      if (s.canvas.selectedIds.size || s.canvas.selectedEdgeId) s.canvas.clearSelection();
      return;
    }
    if (s.readOnly) return;
    if (ev.key === 'Delete' || ev.key === 'Backspace') {
      s.canvas.deleteSelected();
      ev.preventDefault();
      return;
    }
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 's') {
      ev.preventDefault();
      this._save();
      return;
    }
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && ev.key.toLowerCase() === 'z') {
      ev.preventDefault();
      s.canvas.undo();
      return;
    }
    if ((ev.ctrlKey || ev.metaKey) && (ev.key.toLowerCase() === 'y' || (ev.shiftKey && ev.key.toLowerCase() === 'z'))) {
      ev.preventDefault();
      s.canvas.redo();
      return;
    }
    if ((ev.ctrlKey || ev.metaKey) && ev.key.toLowerCase() === 'd') {
      ev.preventDefault();
      if (s.canvas.selectedIds.size) s.canvas.duplicateNodes([...s.canvas.selectedIds]);
      return;
    }
  },

  // Every way a panel opens or closes goes through `setMobileTab`, so the tab bar
  // always names the panel on screen; otherwise a closed inspector leaves its tab
  // active and the next tap on an element finds nothing to change.
  _setupEdgeSwipes({ root, phone }, setMobileTab) {
    const body = root.querySelector('[data-role="body"]');
    let startX = null;
    let target = null;
    let pressedBackdrop = false;
    body.addEventListener('touchstart', (ev) => {
      if (!phone.matches) return;
      const x = ev.touches[0].clientX;
      const rect = body.getBoundingClientRect();
      if (x - rect.left < 24) { startX = x; target = 'palette'; }
      else if (rect.right - x < 24) { startX = x; target = 'config'; }
      else { startX = null; target = null; }
    }, { passive: true });
    body.addEventListener('touchmove', (ev) => {
      if (startX == null) return;
      const dx = ev.touches[0].clientX - startX;
      if (target === 'palette' && dx > 60) { setMobileTab('palette'); startX = null; }
      if (target === 'config' && dx < -60) { setMobileTab('config'); startX = null; }
    }, { passive: true });
    // The press that opened a panel ends in a click on the backdrop it just
    // raised; only a press that began on the backdrop dismisses.
    body.addEventListener('pointerdown', (ev) => { pressedBackdrop = ev.target === body; }, true);
    body.addEventListener('click', (ev) => {
      if (!phone.matches || ev.target !== body || !pressedBackdrop) return;
      pressedBackdrop = false;
      setMobileTab('canvas');
    });
  },

  // The minimap pans the canvas: a press puts the spot under it at the middle
  // of the view and a drag carries on. It folds to its title bar, and the choice
  // is remembered (storage may be refused, then it simply is not kept). Until one
  // is made, a flow keeps it open only at a width where it leaves the canvas room.
  _bindMinimap(state) {
    const mini = state.root.querySelector('[data-role="minimap"]');
    const toggle = mini.querySelector('[data-role="minimap-toggle"]');
    const setCollapsed = (collapsed) => {
      mini.classList.toggle('collapsed', collapsed);
      toggle.setAttribute('aria-expanded', String(!collapsed));
      toggle.setAttribute('icon', collapsed ? 'max' : 'min');
      const label = I18n.t(collapsed ? 'flows_builder.minimap_expand' : 'flows_builder.minimap_collapse');
      toggle.setAttribute('aria-label', label);
      toggle.setAttribute('title', label);
      this._renderMinimap();
    };
    let remembered = null;
    try { remembered = localStorage.getItem(MINIMAP_COLLAPSED_KEY); } catch (_) { /* storage refused */ }
    const narrow = window.matchMedia(NARROW_QUERY);
    const followWidth = () => { if (!remembered && state.mode !== 'bpmn') setCollapsed(narrow.matches); };
    if (remembered === '1') setCollapsed(true);
    followWidth();
    narrow.addEventListener('change', followWidth);
    state.cleanupFns.push(() => narrow.removeEventListener('change', followWidth));
    toggle.addEventListener('click', () => {
      const collapsed = !mini.classList.contains('collapsed');
      remembered = collapsed ? '1' : '0';
      setCollapsed(collapsed);
      try { localStorage.setItem(MINIMAP_COLLAPSED_KEY, remembered); } catch (_) { /* storage refused */ }
    });
    const panTo = (event) => {
      const map = state.minimapMap;
      if (!map || !state.canvas) return;
      const box = mini.getBoundingClientRect();
      state.canvas.centerOn(map.minX + (event.clientX - box.left - map.offX) / map.scale,
        map.minY + (event.clientY - box.top - map.offY) / map.scale);
    };
    let pointer = null;
    mini.addEventListener('pointerdown', (event) => {
      if (event.button !== 0 || event.target.closest('[data-role="minimap-toggle"]') || mini.classList.contains('collapsed')) return;
      pointer = event.pointerId;
      try { mini.setPointerCapture(event.pointerId); } catch (_) { /* a synthetic pointer cannot be captured */ }
      panTo(event);
      event.preventDefault();
    });
    mini.addEventListener('pointermove', (event) => { if (pointer === event.pointerId) panTo(event); });
    const release = (event) => { if (pointer === event.pointerId) pointer = null; };
    mini.addEventListener('pointerup', release);
    mini.addEventListener('pointercancel', release);
  },

  _renderMinimap() {
    const s = this._state;
    if (!s) return;
    const mini = s.root.querySelector('[data-role="minimap"]');
    const vp = s.root.querySelector('[data-role="minimap-viewport"]');
    if (!mini || !vp) return;
    // Usuń poprzednie kropki
    mini.querySelectorAll('.fb-minimap-node').forEach((el) => el.remove());
    s.minimapMap = null;
    const nodes = s.canvas.nodes;
    if (nodes.length === 0 || mini.classList.contains('collapsed')) return;
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    for (const n of nodes) {
      minX = Math.min(minX, n.x); minY = Math.min(minY, n.y);
      maxX = Math.max(maxX, n.x + (s.mode === 'bpmn' ? n.width : 220)); maxY = Math.max(maxY, n.y + (s.mode === 'bpmn' ? n.height : 96));
    }
    const w = Math.max(1, maxX - minX);
    const h = Math.max(1, maxY - minY);
    // The caption and the fold button have a lane of their own above the map.
    const captionHeight = 18;
    const miniW = mini.clientWidth;
    const miniH = mini.clientHeight - captionHeight;
    if (miniW <= 0 || miniH <= 0) return;
    const scale = Math.min(miniW / w, miniH / h) * 0.85;
    const offX = (miniW - w * scale) / 2;
    const offY = captionHeight + (miniH - h * scale) / 2;
    s.minimapMap = { minX, minY, scale, offX, offY };
    for (const n of nodes) {
      const dot = document.createElement('div');
      dot.className = 'fb-minimap-node';
      dot.style.setProperty('--node-color', `var(${nodeColorVar(n.type, s.templatesMap.get(n.type)?.category)})`);
      dot.style.left = `${offX + (n.x - minX) * scale}px`;
      dot.style.top = `${offY + (n.y - minY) * scale}px`;
      dot.style.width = `${Math.max(8, (s.mode === 'bpmn' ? n.width : 220) * scale)}px`;
      dot.style.height = `${Math.max(4, (s.mode === 'bpmn' ? n.height : 40) * scale)}px`;
      mini.appendChild(dot);
    }
    // Viewport
    const canvas = s.canvas;
    const rect = canvas.root.getBoundingClientRect();
    const vWorldW = rect.width / canvas.view.zoom;
    const vWorldH = rect.height / canvas.view.zoom;
    const vWorldX = -canvas.view.x / canvas.view.zoom;
    const vWorldY = -canvas.view.y / canvas.view.zoom;
    const left = offX + (vWorldX - minX) * scale;
    const top = offY + (vWorldY - minY) * scale;
    const width = Math.max(8, vWorldW * scale);
    const height = Math.max(8, vWorldH * scale);
    const x = Math.max(0, Math.min(miniW, left));
    const y = Math.max(captionHeight, Math.min(mini.clientHeight, top));
    const right = Math.max(x, Math.min(miniW, left + width));
    const bottom = Math.max(y, Math.min(mini.clientHeight, top + height));
    vp.hidden = right === x || bottom === y;
    vp.style.left = `${x}px`;
    vp.style.top = `${y}px`;
    vp.style.width = `${right - x}px`;
    vp.style.height = `${bottom - y}px`;
  },

  async _openHistory() {
    const s = this._state;
    if (!s) return;
    if (s.mode === 'bpmn') return this._openProcessVersions();
    let versions = [];
    let authors;
    try {
      const [resp, names] = await Promise.all([
        ApiBinary.one('flowVersionListRequest', { flowId: String(s.flowId) }),
        loadUserNames(),
      ]);
      versions = resp?.versions ?? [];
      authors = names;
    } catch (err) {
      toast(I18n.t('flows_builder.history_load_error', { error: err.message }), 'error');
      return;
    }

    const body = document.createElement('div');
    body.style.display = 'flex';
    body.style.flexDirection = 'column';
    body.style.gap = '8px';
    if (!versions.length) {
      body.innerHTML = `<div style="padding:24px;text-align:center;color:var(--tf-text-3);">${escapeHtml(I18n.t('flows_builder.history_empty'))}</div>`;
    } else {
      body.innerHTML = versions.map((v) => {
        const id = v.id;
        const ts = v.createdAtEpoch || 0;
        const rel = typeof ts === 'number' ? formatRelative(ts) : '-';
        const name = v.name || s.flow.name || '-';
        const status = v.status || '-';
        return `
          <div class="fb-history-item" data-version-id="${escapeAttr(id)}" style="display:flex;align-items:center;gap:10px;padding:10px;border:1px solid var(--tf-border);border-radius:10px;">
            <div style="flex:1;min-width:0;">
              <div style="font-weight:600;font-size:13px;">${escapeHtml(name)}</div>
              <div style="font-size:11px;color:var(--tf-text-3);">${escapeHtml([rel, authors.get(v.createdBy), status].filter(Boolean).join(' · '))}</div>
            </div>
            <tf-button variant="secondary" size="sm" icon="rotate" data-action="restore">${escapeHtml(I18n.t('flows_builder.restore'))}</tf-button>
          </div>`;
      }).join('');
    }

    const foot = document.createElement('div');
    foot.innerHTML = `<tf-button variant="ghost" data-action="close">${escapeHtml(I18n.t('flows_builder.close'))}</tf-button>`;

    // Its footer button closes it like Escape, the header button and the
    // backdrop do.
    TfWindow.open({
      title: I18n.t('flows_builder.history_title'),
      icon: 'clock',
      body,
      footer: foot,
      buttons: 'close',
      draggable: false,
      width: 520,
      modal: true,
    });
    const win = body.closest('tf-window');
    body.addEventListener('click', async (ev) => {
      const btn = ev.target.closest('[data-action="restore"]');
      if (!btn) return;
      const item = btn.closest('.fb-history-item');
      const versionId = item?.dataset.versionId;
      if (!versionId) return;
      const ok = await TfWindow.confirm({
        title: I18n.t('flows_builder.restore_confirm_title'),
        message: I18n.t('flows_builder.restore_confirm_message'),
        description: I18n.t('flows_builder.restore_confirm_description'),
        confirmLabel: I18n.t('flows_builder.restore_confirm_label'),
        cancelLabel: I18n.t('flows_builder.restore_cancel_label'),
      });
      if (!ok) return;
      try {
        await ApiBinary.action('flowVersionRestoreRequest', {
          flowId: String(s.flowId),
          versionId: String(versionId),
        });
        toast(I18n.t('flows_builder.restore_success'), 'success');
        win.close(true);
        // Reload builder
        openFlowBuilder(s.flowId);
      } catch (err) {
        toast(I18n.t('flows_builder.restore_error', { error: err.message }), 'error');
      }
    });
  },
};

export default FlowBuilderScreen;
