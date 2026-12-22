// =============================================================================
// Plik: modules/flows-builder/config.js
// Opis: Panel konfiguracji wybranego node'a w Flow Builderze. Generuje
//       formularz na podstawie params_schema z template, zakładki
//       (Konfiguracja/Porty/Zaawansowane), preview JSON, akcje Duplikuj/Usuń.
// =============================================================================

import { escapeHtml, escapeAttr, toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { getNodeName, getNodeDisplayTitle, isAutoNodeLabel } from '/js/modules/flows-builder/node-i18n.js';
import { nodeIconId, nodeColorVar } from '/js/modules/flows-builder/node-visuals.js';
import { busConsumerText, busGroupProblem } from '/js/modules/flows-builder/bus-consumer.js';
import { conditionOperator, needsValue, opensOnExpression, operatorLabel, valueHint } from '/js/modules/flows-builder/condition.js';
import { celPath, knownFields, loadPatternFields, messageFields, messageOrigin, readMessageFields } from '/js/modules/flows-builder/message-fields.js';
import '/js/components/tf-input.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-toggle.js';
import '/js/components/tf-select.js';
import '/js/components/tf-keyvalue-editor.js';
import '/js/components/tf-disclosure.js';
import '/js/components/tf-person-picker.js';
import '/js/components/tf-tabs.js';
import '/js/components/tf-table.js';
import '/js/components/tf-alert.js';
import { PROCESS_RETRY_LIMITS, CRITIC_CRITERIA_MAX_BYTES, processCriteriaBytes, processNodeKind, processAgentPreset, processAgentIterationLimit, processTimeoutCeiling, processTimeoutProblem, processRetryMode, processRetryChange, processRetryProblems, processSortedAgents, processBoundaryKind, processBoundaryHosts, processBody, processBlockTemplate, processBlockLabel, processNodeWarnings, processWarningText, processResultRouting, processRoutingTextKeys, processVerificationMode, processVerificationFor, processHandlerName, processBodyLabels, processDistinctLabels, processExplainError, processNodeLabels, processElementNames, processStartEntryLabels, processItemLabels } from './bpmn.js';
import { openProcessCallPreview } from './process-monitor.js';
import { ModelModalities } from './model-modalities.js';

const RETRY_POLICY_KEYS = ['retryAttempts', 'retryDelaySeconds', 'retryBackoff', 'retryFactorPercent', 'retryMaxDelaySeconds'];
const PROCESS_RETRY_MAX_ATTEMPTS = PROCESS_RETRY_LIMITS.attempts;

// The config key of each block that is an expression over the message.
const FIELD_EXPRESSIONS = { condition: 'expression', bus_transform: 'expression', bus_publish: 'key', map: 'items' };

// Hardcoded prompt/config fields per harness node type (Part 4-5). Backend reads
// these from `node.config`; an empty value means "use the built-in default".
// Schema-driven fields (params_schema) still render via `_renderField`; these
// supplement node types whose prompts are not surfaced in the template schema.
// `textarea` → tf-textarea, `number` → tf-input[type=number], `bool` → tf-toggle.
const HARNESS_FIELDS = {
  agent_context: [
    { key: 'skills_template', kind: 'textarea', rows: 4, defaultHint: true },
    { key: 'anti_injection_note', kind: 'textarea', rows: 3, defaultHint: true },
    { key: 'delegated_results_template', kind: 'textarea', rows: 4, defaultHint: true },
  ],
  compact_context: [
    { key: 'summary_system_prompt', kind: 'textarea', rows: 4, defaultHint: true },
    { key: 'update_system_prompt', kind: 'textarea', rows: 4, defaultHint: true },
    { key: 'summary_prefix', kind: 'textarea', rows: 2, defaultHint: true },
    { key: 'summary_suffix', kind: 'textarea', rows: 2, defaultHint: true },
  ],
  agent_router: [
    { key: 'system_prompt', kind: 'textarea', rows: 5, defaultHint: true },
  ],
  spawn: [
    { key: 'agent_id', kind: 'text' },
    { key: 'agent_name', kind: 'text' },
    { key: 'task', kind: 'textarea', rows: 3 },
    { key: 'output_variable', kind: 'text' },
  ],
  await_subagents: [
    { key: 'run_ids_var', kind: 'text' },
    { key: 'timeout_secs', kind: 'number', min: 1, step: 1, placeholder: '300' },
    { key: 'mode', kind: 'enum', options: ['all', 'any'] },
  ],
  subagent_status: [
    { key: 'output_variable', kind: 'text' },
  ],
  interval: [
    { key: 'seconds', kind: 'number', min: 1, step: 1, placeholder: '10' },
  ],
  persist_turn: [
    { key: 'session_id', kind: 'text' },
  ],
};

// Region-level loop config (loop_max_iterations, loop_final_pass). These live on
// the region-ENTRY node - the target of the region's `loop_back` edge - regardless
// of its node_type (e.g. a seeded "Agent Run" uses `compact_context` as the entry,
// not a node typed `loop`). The backend reads them off the entry node (cache.rs).
const LOOP_REGION_FIELDS = [
  { key: 'loop_max_iterations', kind: 'number', min: 1, max: 100, step: 1, placeholder: '25' },
  { key: 'loop_final_pass', kind: 'bool' },
];

const ACTIVITY_IO_KINDS = new Set([
  'UserTask', 'ServiceTask', 'ScriptTask', 'ManualTask', 'SendTask', 'ReceiveTask',
  'SubProcess', 'CallActivity',
]);

function activityIoId(prefix) {
  return `${prefix}_${crypto.randomUUID().replaceAll('-', '_')}`;
}

function emptyActivityIo() {
  return {
    dataInputs: [], dataOutputs: [],
    inputSetId: activityIoId('InputSet'), inputSet: [],
    outputSetId: activityIoId('OutputSet'), outputSet: [],
    inputAssociations: [], outputAssociations: [],
  };
}

// Wezly wizyjne (FAZA 6, CV przez executor) nie maja params_schema w
// flow_node_templates - pole `alias` renderujemy tutaj jako SELECT zasilany
// katalogiem serwisow (surface `camera_cv`). Backend czyta `node.config["alias"]`;
// pusta wartosc oznacza "uzyj domyslnego aliasu" (defaultAlias, vision_impl.rs).
const VISION_ALIAS_FIELDS = {
  vision_classify: { key: 'alias', defaultAlias: 'tentavision-action' },
  vision_ocr: { key: 'alias', defaultAlias: 'tentavision-ocr' },
};

// Seedowane aliasy CV (seed_camera_cv_aliases) - fallback dropdowna gdy
// katalog jest chwilowo niedostepny albo pusty.
const CV_SEED_ALIASES = [
  'tentavision-detect',
  'tentavision-stan',
  'tentavision-ocr',
  'tentavision-action',
];

// Cache dla dynamic_enum dropdown opcji. Klucz `<source>:<category>`. Wartosc
// to Promise<Array<{value,label}>> - pojedynczy fetch na cala sesje GUI.
// Inwalidacja po przeladowaniu strony (Ctrl+Shift+R) - zmiana modeli/aliasow
// w sesji wymaga reload zeby builder zobaczyl nowe wpisy w dropdownie.
const _dynamicEnumCache = new Map();

async function loadDynamicEnumOptions(source, category) {
  const key = `${source}:${category || '_all'}`;
  if (_dynamicEnumCache.has(key)) return _dynamicEnumCache.get(key);
  const promise = (async () => {
    if (source === 'models') {
      const [modelsRaw, aliasesRaw] = await Promise.all([
        ApiBinary.list('modelListRequest', { arrayKey: 'models' }).catch(() => []),
        ApiBinary.list('modelAliasListRequest', { arrayKey: 'aliases' }).catch(() => []),
      ]);
      const models = Array.isArray(modelsRaw) ? modelsRaw : [];
      const aliases = Array.isArray(aliasesRaw) ? aliasesRaw : [];
      const modelByName = new Map();
      for (const m of models) {
        const name = m.modelName;
        if (name) modelByName.set(name, m);
      }
      const cat = (category || '').toLowerCase();
      const filtered = cat
        ? models.filter((m) => (m.category || '').toLowerCase() === cat)
        : models;
      const opts = filtered.map((m) => {
        const value = m.modelName || '';
        const display = m.displayName || value;
        const engine = m.engineId;
        const label = engine ? `${display} (${engine})` : display;
        return { value, label };
      });
      // Aliasy ktore kieruja do modelu z tej kategorii - uzytkownik widzi je
      // pod prawdziwymi modelami z prefixem `↪`.
      for (const a of aliases) {
        if (a.isActive === false) continue;
        const target = a.targetModel;
        const targetModel = target ? modelByName.get(target) : null;
        if (!targetModel) continue;
        if (cat && (targetModel.category || '').toLowerCase() !== cat) continue;
        opts.push({
          value: a.alias,
          label: `↪ ${a.alias} → ${target}`,
        });
      }
      return opts;
    }
    if (source === 'cv_services') {
      // Zunifikowany katalog (serwisy + aliasy + flow) zawezony klientowo do
      // surface `camera_cv` - ten sam endpoint co zakladka Models w Services.
      const entries = await ApiBinary.list('catalogListRequest', { arrayKey: 'entries' }).catch(() => []);
      const cv = (Array.isArray(entries) ? entries : []).filter((e) => {
        const surfaces = e?.serviceSurfaces || [];
        return Array.isArray(surfaces) && surfaces.includes('camera_cv');
      });
      // Aliasy najpierw (z celem po strzalce, jak przy modelach), potem
      // bezposrednie wpisy serwisow/flow.
      const aliasOpts = [];
      const directOpts = [];
      for (const e of cv) {
        if (!e?.id) continue;
        const aliasKind = e.kind?.Alias;
        if (aliasKind) {
          const target = aliasKind.target || '';
          aliasOpts.push({ value: e.id, label: target ? `↪ ${e.id} → ${target}` : e.id });
        } else {
          directOpts.push({ value: e.id, label: e.id });
        }
      }
      const opts = [...aliasOpts, ...directOpts];
      if (opts.length) return opts;
      return CV_SEED_ALIASES.map((a) => ({ value: a, label: a }));
    }
    if (source === 'prompts') {
      const list = await ApiBinary.list('promptListRequest', { arrayKey: 'prompts' }).catch(() => []);
      return (Array.isArray(list) ? list : []).map((p) => ({
        value: p.id || '',
        label: p.name || p.id || '',
      }));
    }
    if (source === 'flows') {
      // Sub Flow picker (Harness §3.5 block 8): only active flows. The current
      // flow id is not available to this loader yet, so self-reference is not
      // filtered here - the subflow runtime guard rejects a self/cycle
      // reference (UI gap noted in the adapter).
      const list = await ApiBinary.list('flowListRequest', { arrayKey: 'flows' }).catch(() => []);
      return (Array.isArray(list) ? list : [])
        .filter((f) => f.enabled)
        .map((f) => ({
          value: f.id || '',
          label: f.name || f.id || '',
        }));
    }
    if (source === 'agents') {
      // Agent picker (Harness §3.5 blocks 3/6/7): only enabled agents. Used by
      // agent_context, agent and agent_router config. The agents list response
      // carries a JSON string (agentsJson), not a structured array, so parse it
      // here. The value is the agent id; the label prefers display_name.
      const resp = await ApiBinary.one('agentsListRequest', {}).catch(() => null);
      let rows = [];
      try {
        rows = JSON.parse(resp?.agentsJson ?? '[]');
      } catch (_e) {
        rows = [];
      }
      return (Array.isArray(rows) ? rows : [])
        .filter((a) => a.is_enabled !== false)
        .map((a) => ({
          value: a.id || '',
          label: a.display_name || a.name || a.id || '',
        }));
    }
    if (source === 'document_purposes') {
      // Document block: the purposes the editing user may generate with.
      const resp = await ApiBinary.one('documentsPurposesListRequest', {}).catch(() => null);
      return (Array.isArray(resp?.purposes) ? resp.purposes : [])
        .filter((p) => p.enabled !== false)
        .map((p) => ({ value: p.id, label: p.name || p.id }));
    }
    if (source === 'reasoning_levels') {
      // What an `agent` block may ask of its agent: every level some model of
      // the catalog declares, plus the explicit switch-off.
      await ModelModalities.load();
      return [...ModelModalities.allReasoningLevels(), 'none'].map((level) => ({ value: level, label: level }));
    }
    if (source === 'knowledge_sources') {
      // Knowledge source picker (knowledge_search node): the value is the
      // opaque handle the block takes (`project:<id>`). Projects are the only
      // kind today; the response is already filtered server-side to projects
      // the caller is a member of, so no client-side ACL is applied.
      const resp = await ApiBinary.one('projectStudioProjectsListRequest', {
        includeArchived: false,
      }).catch(() => null);
      const rows = Array.isArray(resp?.projects) ? resp.projects : [];
      return rows
        .filter((p) => p.projectId)
        .map((p) => ({
          value: `project:${p.projectId}`,
          label: p.name || p.projectId,
        }));
    }
    if (source === 'bus_instances') {
      // TentaBus instance picker (`bus_publish`/`bus_consume`/`bus_transform`,
      // SUM/tentabus/PLAN-APP-PLATFORM.md §3.3) - reuses the same unified
      // `appsListRequest` roster the sidebar/apps-home tiles are built from
      // (`app.js:426`), narrowed to this one package. Only ENABLED instances
      // are offered: a disabled one is not addressable (`app_gate`'s
      // `AppUnavailable`), and an already-saved reference to one that later
      // got disabled or uninstalled surfaces through the generic "stale
      // value" branch above (`flows_config.dynamic_stale`) instead of a
      // bespoke error state here.
      const apps = await ApiBinary.list('appsListRequest', { arrayKey: 'apps' }).catch(() => []);
      return (Array.isArray(apps) ? apps : [])
        .filter((a) => a.packageId === 'tentabus' && a.enabled !== false)
        .map((a) => ({
          value: String(a.addonId ?? ''),
          label: String((a.titleKey && I18n.t(a.titleKey)) || a.title || a.addonId || ''),
        }))
        .filter((o) => o.value);
    }
    if (source === 'bus_service_accounts') {
      // Service-account picker of a `bus_consume` node: the active general API
      // keys, by uid and name (`ServiceAccountListRequest`, PowerUser - the full
      // key list is Admin-only and carries far more than a picker needs). A
      // failed call is NOT turned into an empty list: the field then says the
      // accounts could not be loaded instead of "no keys". A saved uid that is
      // no longer offered falls into the "stale value" branch above.
      const accounts = await ApiBinary.list('serviceAccountListRequest', { arrayKey: 'accounts' });
      return (Array.isArray(accounts) ? accounts : [])
        .map((a) => ({ value: String(a.keyId ?? ''), label: String(a.name || a.keyId || '') }))
        .filter((o) => o.value);
    }
    return [];
  })();
  _dynamicEnumCache.set(key, promise);
  // A failed load must not stay cached for the whole session.
  promise.catch(() => _dynamicEnumCache.delete(key));
  return promise;
}

export class FlowConfig {
  constructor(rootEl, opts = {}) {
    this.root = rootEl;
    this.opts = opts;
    this.node = null;
    this.template = null;
    this.activeTab = 'config';
    this.processTab = 'impl';
    this.processTabNode = null;
    // Text of a field the author typed that cannot be saved yet, keyed by node and
    // field: a re-render must show it with its error, not the last valid value.
    // Leaving the node does not discard it, and publishing refuses while one is
    // left (`processDraftProblems`). A refused draft is not model state and does
    // not mark the flow dirty, so replacing the model (version preview, import,
    // draft load) or an undo that removes its node discards it without a prompt.
    this.processDrafts = new Map();
    this.pendingImpl = null;
    // What the inspector cut back for one node ({ nodeId, iterations, timeout }): the toast passes, the field hint stays.
    this.reduction = null;
    this.readOnly = !!opts.readOnly;
    this.mode = opts.mode || 'flow';
    this.root.classList.add('fb-config');
    this.renderEmpty();
  }

  setTemplate(tpl) { this.template = tpl; }

  /** The draft of one field of a node, scoped by the body the canvas shows: ids are only unique within a body. */
  _draftScope(node, field) {
    const canvas = this.opts.getCanvas?.();
    const processId = canvas?.selectedProcessId ?? null;
    const path = [...(canvas?.processPath || [])];
    return { key: JSON.stringify([processId, path, node.id, field]), processId, path, nodeId: node.id, field };
  }

  _draftText(draft) { return I18n.t(draft.errorKey, draft.errorParams); }

  _setDraft(node, field, draft) { const scope = this._draftScope(node, field); this.processDrafts.set(scope.key, { ...draft, ...scope }); }

  _clearDraft(node, field) { this.processDrafts.delete(this._draftScope(node, field).key); }

  /** Forget every refused draft: the model was replaced, so no node of it is the one the text was typed for. */
  clearProcessDrafts() { this.processDrafts.clear(); this.pendingImpl = null; }

  /** The canvas swapped its model: `restored` is undo/redo, otherwise a load, whose selection no longer exists. */
  modelReplaced(restored) {
    if (restored) { this.pruneProcessDrafts(); return; }
    this.clearProcessDrafts();
    this.renderEmpty();
  }

  /** Drop drafts whose node is gone or is no longer an agent step (undo, redo): there is no field left to fix them in. */
  pruneProcessDrafts() {
    const model = this.opts.getCanvas?.()?.getData();
    if (!model) return;
    for (const [key, draft] of this.processDrafts) {
      let node;
      try { node = processBody(model, draft.path, draft.processId ?? model.processId).nodes.find((candidate) => candidate.id === draft.nodeId); } catch { node = null; }
      if (!node?.kind?.ServiceTask?.implementation?.Agent) this.processDrafts.delete(key);
    }
  }

  /** Where each refused field lives, in the order `processDraftProblems` lists them. */
  processDraftTargets() {
    this.pruneProcessDrafts();
    return [...this.processDrafts.values()].map(({ processId, path, nodeId, field }) => ({ processId, path, nodeId, field }));
  }

  /**
   * One line per field whose typed text was refused and is still unfixed. The
   * step is named by its place: the body (when the document has several) and
   * every sub-process entered, so two steps of one name in different places do
   * not read alike; two in the same place get their occurrence number.
   */
  processDraftProblems() {
    this.pruneProcessDrafts();
    const model = this.opts.getCanvas?.()?.getData();
    if (!model) return [];
    const names = processElementNames(model);
    const bodies = processBodyLabels(model);
    const places = [...this.processDrafts.values()].map((draft) => {
      const where = [...(model.additionalProcesses?.length ? [bodies.get(draft.processId ?? model.processId)] : []),
        ...draft.path.map((id) => names.get(id) ?? id), names.get(draft.nodeId)];
      return [draft, where.join(' › ')];
    });
    const labels = processDistinctLabels(places.map(([draft, place]) => [draft.key, place]));
    return places.map(([draft]) => I18n.t('bpmn.draft_line', { node: labels.get(draft.key), message: this._draftText(draft) }));
  }

  /** Shows a refused field again: its tab is opened when another one is in front, and the control takes focus. */
  focusDraftField(nodeId, field) {
    let control = this.root.querySelector(`[data-process="${field}"]`);
    const panel = control?.closest('[data-service-panel]');
    if (panel?.hidden && this.node?.id === nodeId) {
      this.processTab = panel.dataset.servicePanel;
      this._renderProcess();
      control = this.root.querySelector(`[data-process="${field}"]`);
    }
    control?.focus?.();
  }

  show(node, template) {
    this.node = node;
    this.template = template;
    this.activeTab = 'config';
    if (!node) { this.renderEmpty(); return; }
    // A re-show of the same node (a declaration changed, the view became
    // read-only) keeps the tab the author was on, and so does a visit to one of
    // its boundary events: looking at the handler and coming back must not
    // throw the author off the tab.
    const owner = processBoundaryKind(node.type) ? node.config.attachedToId : node.id;
    if (owner !== this.processTabNode) {
      this.processTab = 'impl';
    }
    this.processTabNode = owner;
    if (this.mode === 'bpmn') this._renderProcess();
    else this._render();
  }

  showEdge(edge) {
    this.node = null;
    this.edge = edge;
    if (!edge) { this.renderEmpty(); return; }
    const canvas = this.opts.getCanvas();
    const source = canvas.nodes.find((node) => node.id === edge.from_node);
    const target = canvas.nodes.find((node) => node.id === edge.to_node);
    const labels = processNodeLabels(canvas.nodes, canvas.templates);
    const name = (node) => labels.get(node?.id) ?? getNodeName(node?.type);
    const exclusive = source?.type === 'bpmn_exclusive_gateway';
    const inclusive = source?.type === 'bpmn_inclusive_gateway'
      && canvas.edges.filter((candidate) => candidate.from_node === source.id).length >= 2;
    const inclusiveJoin = source?.type === 'bpmn_inclusive_gateway' && !inclusive;
    const inclusiveDefault = inclusive && source.config.defaultFlowId === edge.id;
    const calledProcessId = target?.config?.localBody?.processId;
    const calledBody = calledProcessId ? [canvas.processModel, ...(canvas.processModel.additionalProcesses || [])]
      .find((body) => body.processId === calledProcessId) : null;
    const localStarts = calledBody?.nodes.filter((node) => node.kind === 'Start') || [];
    const startLabels = processDistinctLabels(localStarts.map((node) => [node.id, String(node.name || '').trim() || I18n.t('bpmn.node_start')]));
    this.root.innerHTML = `
      <div class="fb-config-header"><div class="fb-config-title-wrap">
        <div class="fb-config-title">${escapeHtml(I18n.t('bpmn.sequence_flow'))}</div>
        <div class="fb-config-subtitle">${escapeHtml(name(source))} → ${escapeHtml(name(target))}</div>
      </div></div>
      <div class="fb-config-body">
        ${inclusiveJoin ? '' : inclusive ? `<tf-textarea data-process="condition" autogrow rows="3" label="${escapeAttr(I18n.t('bpmn.condition'))}" hint="${escapeAttr(I18n.t('bpmn.or_condition_hint'))}" value="${escapeAttr(edge.condition || '')}" ${this.readOnly || inclusiveDefault ? 'disabled' : ''}></tf-textarea>`
          : `<tf-input data-process="condition" label="${escapeAttr(I18n.t('bpmn.condition'))}" hint="${escapeAttr(I18n.t('bpmn.condition_hint'))}" value="${escapeAttr(edge.condition || '')}" ${this.readOnly ? 'disabled' : ''}></tf-input>`}
        ${exclusive || inclusive ? `<tf-toggle data-process="default" label="${escapeAttr(I18n.t('bpmn.default_path'))}" ${source.config.defaultFlowId === edge.id ? 'checked' : ''} ${this.readOnly ? 'disabled' : ''}></tf-toggle>` : ''}
        ${target?.type === 'bpmn_call_activity' ? (calledBody
          ? `<tf-select data-process="callStartNodeId" label="${escapeAttr(I18n.t('bpmn.call_start_entry'))}" value="${escapeAttr(edge.callStartNodeId || '')}" ${this.readOnly ? 'disabled' : ''}>
              <option value="">${escapeHtml(I18n.t('bpmn.call_start_automatic'))}</option>
              ${localStarts.map((node) => `<option value="${escapeAttr(node.id)}">${escapeHtml(startLabels.get(node.id))}</option>`).join('')}
            </tf-select>`
          : `<tf-input data-process="callStartNodeId" label="${escapeAttr(I18n.t('bpmn.call_start_entry'))}" value="${escapeAttr(edge.callStartNodeId || '')}" ${this.readOnly ? 'disabled' : ''}></tf-input>`) : ''}
        <tf-disclosure label="${escapeAttr(I18n.t('bpmn.technical_details'))}" data-technical><tf-textarea data-process="elementId" readonly autogrow rows="2" label="${escapeAttr(I18n.t('bpmn.element_id'))}" value="${escapeAttr(edge.id)}"></tf-textarea></tf-disclosure>
      </div>
      ${this.readOnly ? '' : `<footer class="fb-config-footer"><tf-button variant="danger" icon="trash" data-process="delete">${escapeHtml(I18n.t('flows_config.delete'))}</tf-button></footer>`}`;
    this.root.querySelector('[data-process="condition"]')?.addEventListener('change', (event) => {
      if (!['TF-INPUT', 'TF-TEXTAREA'].includes(event.target.tagName) || this.readOnly) return;
      this.opts.onEdgeChange(edge.id, { condition: event.target.value.trim() || null });
    });
    this.root.querySelector('[data-process="callStartNodeId"]')?.addEventListener('change', (event) => {
      if (this.readOnly || !['TF-INPUT', 'TF-SELECT'].includes(event.target.tagName)) return;
      this.opts.onEdgeChange(edge.id, { callStartNodeId: event.target.value.trim() || null });
    });
    this.root.querySelector('[data-process="default"]')?.addEventListener('change', (event) => {
      if (event.target.tagName !== 'TF-TOGGLE' || this.readOnly) return;
      if (inclusive && event.detail.checked) this.opts.onEdgeChange(edge.id, { condition: null });
      this.opts.onConfigChange(source.id, { defaultFlowId: event.detail.checked ? edge.id : null });
      if (inclusive) this.root.querySelector('[data-process="condition"]').toggleAttribute('disabled', event.detail.checked);
    });
    this.root.querySelector('[data-process="delete"]')?.addEventListener('click', () => {
      canvas.selectedEdgeId = edge.id;
      canvas.deleteSelected();
      this.renderEmpty();
    });
  }

  // Server messages cite elements by id; the author reads their names.
  _explain(error) {
    return processExplainError(error.message, this.opts.getCanvas().getData(), this.opts.processOptions);
  }

  _activityIoReferences() {
    const canvas = this.opts.getCanvas();
    const body = processBody(canvas.processModel, canvas.processPath, canvas.selectedProcessId);
    return body.modeling?.dataObjectReferences || [];
  }

  _activityIoSelectOptions(items, value, emptyLabel) {
    const options = [`<option value="">${escapeHtml(emptyLabel)}</option>`];
    const labels = processItemLabels(items);
    for (const item of items) options.push(`<option value="${escapeAttr(item.id)}">${escapeHtml(labels.get(item.id))}</option>`);
    if (value && !items.some((item) => item.id === value)) {
      options.push(`<option value="${escapeAttr(value)}" disabled>${escapeHtml(I18n.t('bpmn.declaration_unavailable'))}</option>`);
    }
    return options.join('');
  }

  _renderActivityIo(node, kind, disabled) {
    if (!ACTIVITY_IO_KINDS.has(kind)) return '';
    const io = node.activityIo;
    if (!io) {
      return `<section class="fb-activity-io" data-activity-io>
        <div class="fb-field-section">${escapeHtml(I18n.t('bpmn.activity_io'))}</div>
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.activity_io_not_configured'))}</p>
        ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="enable">${escapeHtml(I18n.t('bpmn.activity_io_enable'))}</tf-button>`}
      </section>`;
    }
    const refs = this._activityIoReferences();
    const inputRows = (io.dataInputs || []).map((input) => `<div class="fb-activity-io-row" data-activity-row="input" data-id="${escapeAttr(input.id)}">
      <tf-input data-activity-field="name" label="${escapeAttr(I18n.t('bpmn.activity_io_input_name'))}" value="${escapeAttr(input.name || '')}" ${disabled}></tf-input>
      <tf-textarea data-activity-field="id" readonly rows="1" label="${escapeAttr(I18n.t('bpmn.activity_io_item_id'))}" value="${escapeAttr(input.id)}"></tf-textarea>
      ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-activity-action="remove-input" title="${escapeAttr(I18n.t('bpmn.activity_io_remove'))}"></tf-button>`}
    </div>`).join('');
    const outputRows = (io.dataOutputs || []).map((output) => `<div class="fb-activity-io-row" data-activity-row="output" data-id="${escapeAttr(output.id)}">
      <tf-input data-activity-field="name" label="${escapeAttr(I18n.t('bpmn.activity_io_output_name'))}" value="${escapeAttr(output.name || '')}" ${disabled}></tf-input>
      <tf-textarea data-activity-field="expression" rows="2" label="${escapeAttr(I18n.t('bpmn.activity_io_output_expression'))}" value="${escapeAttr(output.valueExpression || '')}" ${disabled}></tf-textarea>
      <tf-textarea data-activity-field="id" readonly rows="1" label="${escapeAttr(I18n.t('bpmn.activity_io_item_id'))}" value="${escapeAttr(output.id)}"></tf-textarea>
      ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-activity-action="remove-output" title="${escapeAttr(I18n.t('bpmn.activity_io_remove'))}"></tf-button>`}
    </div>`).join('');
    const inputAssociationRows = (io.inputAssociations || []).map((association) => {
      const direct = association.DirectRef;
      const cel = association.CelAssignment;
      const value = direct || cel || {};
      const directSelected = direct ? 'direct' : '';
      return `<div class="fb-activity-io-row" data-activity-row="input-association" data-id="${escapeAttr(value.id || '')}">
        <tf-select data-activity-field="association-kind" label="${escapeAttr(I18n.t('bpmn.activity_io_association_kind'))}" value="${directSelected || 'cel'}" ${disabled}>
          <option value="direct">${escapeHtml(I18n.t('bpmn.activity_io_direct_ref'))}</option>
          <option value="cel">${escapeHtml(I18n.t('bpmn.activity_io_cel_assignment'))}</option>
        </tf-select>
        <tf-select data-activity-field="target-input" wrap-selected label="${escapeAttr(I18n.t('bpmn.activity_io_target_input'))}" value="${escapeAttr(value.targetInputId || '')}" ${disabled}>
          ${this._activityIoSelectOptions(io.dataInputs || [], value.targetInputId || '', I18n.t('bpmn.activity_io_choose_input'))}
        </tf-select>
        ${direct ? `<tf-select data-activity-field="source-object" wrap-selected label="${escapeAttr(I18n.t('bpmn.activity_io_source_object'))}" value="${escapeAttr(direct.sourceObjectRefId || '')}" ${disabled}>
          ${this._activityIoSelectOptions(refs, direct.sourceObjectRefId || '', I18n.t('bpmn.activity_io_choose_object'))}
        </tf-select>` : `<tf-textarea data-activity-field="from-expression" rows="2" label="${escapeAttr(I18n.t('bpmn.activity_io_from_expression'))}" value="${escapeAttr(cel?.fromExpression || '')}" ${disabled}></tf-textarea>`}
        ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-activity-action="remove-input-association" title="${escapeAttr(I18n.t('bpmn.activity_io_remove'))}"></tf-button>`}
      </div>`;
    }).join('');
    const outputAssociationRows = (io.outputAssociations || []).map((association) => `<div class="fb-activity-io-row" data-activity-row="output-association" data-id="${escapeAttr(association.id || '')}">
      <tf-select data-activity-field="source-output" wrap-selected label="${escapeAttr(I18n.t('bpmn.activity_io_source_output'))}" value="${escapeAttr(association.sourceOutputId || '')}" ${disabled}>
        ${this._activityIoSelectOptions(io.dataOutputs || [], association.sourceOutputId || '', I18n.t('bpmn.activity_io_choose_output'))}
      </tf-select>
      <tf-select data-activity-field="target-object" wrap-selected label="${escapeAttr(I18n.t('bpmn.activity_io_target_object'))}" value="${escapeAttr(association.targetObjectRefId || '')}" ${disabled}>
        ${this._activityIoSelectOptions(refs, association.targetObjectRefId || '', I18n.t('bpmn.activity_io_choose_object'))}
      </tf-select>
      ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-activity-action="remove-output-association" title="${escapeAttr(I18n.t('bpmn.activity_io_remove'))}"></tf-button>`}
    </div>`).join('');
    const coordinator = io.coordinatorOutput;
    const coordinatorRows = (coordinator?.dataOutputs || []).map((output) => `<div class="fb-activity-io-row" data-activity-row="coordinator-output" data-id="${escapeAttr(output.id)}">
      <tf-input data-activity-field="name" label="${escapeAttr(I18n.t('bpmn.activity_io_output_name'))}" value="${escapeAttr(output.name || '')}" ${disabled}></tf-input>
      <tf-textarea data-activity-field="expression" rows="2" label="${escapeAttr(I18n.t('bpmn.activity_io_output_expression'))}" value="${escapeAttr(output.valueExpression || '')}" ${disabled}></tf-textarea>
      <tf-textarea data-activity-field="id" readonly rows="1" label="${escapeAttr(I18n.t('bpmn.activity_io_item_id'))}" value="${escapeAttr(output.id)}"></tf-textarea>
      ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-activity-action="remove-coordinator-output" title="${escapeAttr(I18n.t('bpmn.activity_io_remove'))}"></tf-button>`}
    </div>`).join('');
    const coordinatorAssociations = (coordinator?.outputAssociations || []).map((association) => `<div class="fb-activity-io-row" data-activity-row="coordinator-association" data-id="${escapeAttr(association.id || '')}">
      <tf-select data-activity-field="source-output" wrap-selected label="${escapeAttr(I18n.t('bpmn.activity_io_source_output'))}" value="${escapeAttr(association.sourceOutputId || '')}" ${disabled}>
        ${this._activityIoSelectOptions(coordinator?.dataOutputs || [], association.sourceOutputId || '', I18n.t('bpmn.activity_io_choose_output'))}
      </tf-select>
      <tf-select data-activity-field="target-object" wrap-selected label="${escapeAttr(I18n.t('bpmn.activity_io_target_object'))}" value="${escapeAttr(association.targetObjectRefId || '')}" ${disabled}>
        ${this._activityIoSelectOptions(refs, association.targetObjectRefId || '', I18n.t('bpmn.activity_io_choose_object'))}
      </tf-select>
      ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" icon="trash" data-activity-action="remove-coordinator-association" title="${escapeAttr(I18n.t('bpmn.activity_io_remove'))}"></tf-button>`}
    </div>`).join('');
    return `<section class="fb-activity-io" data-activity-io>
      <div class="fb-field-section">${escapeHtml(I18n.t('bpmn.activity_io'))}</div>
      <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.activity_io_hint'))}</p>
      ${this.readOnly ? '' : `<tf-button variant="ghost" size="sm" data-activity-action="disable">${escapeHtml(I18n.t('bpmn.activity_io_disable'))}</tf-button>`}
      <div class="fb-activity-io-group"><div class="fb-label">${escapeHtml(I18n.t('bpmn.activity_io_inputs'))}</div>
        ${inputRows || `<div class="fb-vars-empty">${escapeHtml(I18n.t('bpmn.activity_io_empty'))}</div>`}
        ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="add-input">${escapeHtml(I18n.t('bpmn.activity_io_add_input'))}</tf-button>`}
      </div>
      <div class="fb-activity-io-group"><div class="fb-label">${escapeHtml(I18n.t('bpmn.activity_io_outputs'))}</div>
        ${outputRows || `<div class="fb-vars-empty">${escapeHtml(I18n.t('bpmn.activity_io_empty'))}</div>`}
        ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="add-output">${escapeHtml(I18n.t('bpmn.activity_io_add_output'))}</tf-button>`}
      </div>
      <div class="fb-activity-io-group"><div class="fb-label">${escapeHtml(I18n.t('bpmn.activity_io_input_associations'))}</div>
        ${inputAssociationRows || `<div class="fb-vars-empty">${escapeHtml(I18n.t('bpmn.activity_io_empty'))}</div>`}
        ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="add-input-association" ${io.dataInputs?.length ? '' : 'disabled'}>${escapeHtml(I18n.t('bpmn.activity_io_add_input_association'))}</tf-button>`}
      </div>
      <div class="fb-activity-io-group"><div class="fb-label">${escapeHtml(I18n.t('bpmn.activity_io_output_associations'))}</div>
        ${outputAssociationRows || `<div class="fb-vars-empty">${escapeHtml(I18n.t('bpmn.activity_io_empty'))}</div>`}
        ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="add-output-association" ${io.dataOutputs?.length ? '' : 'disabled'}>${escapeHtml(I18n.t('bpmn.activity_io_add_output_association'))}</tf-button>`}
      </div>
      ${node.repeat ? `<div class="fb-activity-io-group"><div class="fb-label">${escapeHtml(I18n.t('bpmn.activity_io_coordinator'))}</div>
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.activity_io_coordinator_hint'))}</p>
        <tf-toggle data-activity-field="coordinator-enabled" label="${escapeAttr(I18n.t('bpmn.activity_io_coordinator'))}" ${coordinator ? 'checked' : ''} ${disabled}></tf-toggle>
        ${coordinator ? `<div data-activity-coordinator>
          ${coordinatorRows || `<div class="fb-vars-empty">${escapeHtml(I18n.t('bpmn.activity_io_empty'))}</div>`}
          ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="add-coordinator-output">${escapeHtml(I18n.t('bpmn.activity_io_add_output'))}</tf-button>`}
          ${coordinatorAssociations || `<div class="fb-vars-empty">${escapeHtml(I18n.t('bpmn.activity_io_empty'))}</div>`}
          ${this.readOnly ? '' : `<tf-button variant="secondary" size="sm" data-activity-action="add-coordinator-association" ${coordinator.dataOutputs?.length ? '' : 'disabled'}>${escapeHtml(I18n.t('bpmn.activity_io_add_output_association'))}</tf-button>`}
        </div>` : ''}
      </div>` : ''}
    </section>`;
  }

  _bindActivityIo(node) {
    const section = this.root.querySelector('[data-activity-io]');
    if (!section) return;
    section.querySelectorAll('tf-select[data-activity-field]').forEach((select) => {
      const options = Array.from(select.children)
        .filter((option) => option.tagName === 'OPTION')
        .map((option) => ({ value: option.value, label: option.textContent, disabled: option.disabled }));
      if (options.length) select.setOptions(options, select.getAttribute('value') || '');
    });
    const update = (mutate, rerender = false) => {
      const next = structuredClone(node.activityIo);
      mutate(next);
      next.inputSet = (next.dataInputs || []).map((input) => input.id);
      next.outputSet = (next.dataOutputs || []).map((output) => output.id);
      if (next.coordinatorOutput) {
        next.coordinatorOutput.outputSet = (next.coordinatorOutput.dataOutputs || []).map((output) => output.id);
      }
      this.opts.onConfigChange?.(node.id, { activityIo: next });
      if (rerender) this._renderProcess();
    };
    section.querySelector('[data-activity-action="enable"]')?.addEventListener('click', () => {
      this.opts.onConfigChange?.(node.id, { activityIo: emptyActivityIo() });
      this._renderProcess();
    });
    section.querySelector('[data-activity-action="disable"]')?.addEventListener('click', () => {
      this.opts.onConfigChange?.(node.id, { activityIo: null });
      this._renderProcess();
    });
    section.addEventListener('change', (event) => {
      const control = event.target.closest('[data-activity-field]');
      if (!control || control !== event.target || this.readOnly) return;
      const row = control.closest('[data-activity-row]');
      const key = control.dataset.activityField;
      if (key === 'coordinator-enabled') {
        if (control.checked) update((next) => {
          next.coordinatorOutput ??= { dataOutputs: [], outputSetId: activityIoId('CoordinatorOutputSet'), outputSet: [], outputAssociations: [] };
        }, true);
        else update((next) => { next.coordinatorOutput = undefined; }, true);
        return;
      }
      if (!row) return;
      const id = row.dataset.id;
      update((next) => {
        if (row.dataset.activityRow === 'input') {
          const item = next.dataInputs.find((candidate) => candidate.id === id);
          if (item && key === 'name') item.name = control.value || null;
        } else if (row.dataset.activityRow === 'output') {
          const item = next.dataOutputs.find((candidate) => candidate.id === id);
          if (item && key === 'name') item.name = control.value || null;
          if (item && key === 'expression') item.valueExpression = control.value;
        } else if (row.dataset.activityRow === 'input-association') {
          const index = next.inputAssociations.findIndex((candidate) =>
            (candidate.DirectRef || candidate.CelAssignment)?.id === id);
          const association = index >= 0 ? next.inputAssociations[index] : null;
          if (!association) return;
          const value = association.DirectRef || association.CelAssignment;
          if (key === 'association-kind') {
            next.inputAssociations[index] = control.value === 'direct'
              ? { DirectRef: { id, sourceObjectRefId: '', targetInputId: value.targetInputId || '' } }
              : { CelAssignment: { id, fromExpression: '', targetInputId: value.targetInputId || '' } };
          } else if (key === 'target-input') value.targetInputId = control.value;
          else if (key === 'source-object' && association.DirectRef) value.sourceObjectRefId = control.value;
          else if (key === 'from-expression' && association.CelAssignment) value.fromExpression = control.value;
        } else if (row.dataset.activityRow === 'output-association') {
          const item = next.outputAssociations.find((candidate) => candidate.id === id);
          if (!item) return;
          if (key === 'source-output') item.sourceOutputId = control.value;
          else if (key === 'target-object') item.targetObjectRefId = control.value;
        } else if (row.dataset.activityRow === 'coordinator-output' && next.coordinatorOutput) {
          const item = next.coordinatorOutput.dataOutputs.find((candidate) => candidate.id === id);
          if (item && key === 'name') item.name = control.value || null;
          if (item && key === 'expression') item.valueExpression = control.value;
        } else if (row.dataset.activityRow === 'coordinator-association' && next.coordinatorOutput) {
          const item = next.coordinatorOutput.outputAssociations.find((candidate) => candidate.id === id);
          if (!item) return;
          if (key === 'source-output') item.sourceOutputId = control.value;
          else if (key === 'target-object') item.targetObjectRefId = control.value;
        }
      }, key === 'association-kind');
    });
    const actions = {
      'add-input': (next) => next.dataInputs.push({ id: activityIoId('DataInput'), name: null }),
      'add-output': (next) => next.dataOutputs.push({ id: activityIoId('DataOutput'), name: null, valueExpression: '' }),
      'add-input-association': (next) => next.inputAssociations.push({ CelAssignment: {
        id: activityIoId('InputAssociation'), fromExpression: '', targetInputId: next.dataInputs[0]?.id || '',
      } }),
      'add-output-association': (next) => next.outputAssociations.push({ id: activityIoId('OutputAssociation'),
        sourceOutputId: next.dataOutputs[0]?.id || '', targetObjectRefId: '' }),
      'add-coordinator-output': (next) => next.coordinatorOutput?.dataOutputs.push({
        id: activityIoId('CoordinatorDataOutput'), name: null, valueExpression: '',
      }),
      'add-coordinator-association': (next) => next.coordinatorOutput?.outputAssociations.push({
        id: activityIoId('CoordinatorOutputAssociation'),
        sourceOutputId: next.coordinatorOutput.dataOutputs[0]?.id || '', targetObjectRefId: '',
      }),
    };
    for (const [action, mutate] of Object.entries(actions)) {
      section.querySelector(`[data-activity-action="${action}"]`)?.addEventListener('click', () => update(mutate, true));
    }
    const remove = {
      'remove-input': (next, id) => {
        next.dataInputs = next.dataInputs.filter((item) => item.id !== id);
        next.inputAssociations = next.inputAssociations.filter((association) =>
          (association.DirectRef || association.CelAssignment)?.targetInputId !== id);
      },
      'remove-output': (next, id) => {
        next.dataOutputs = next.dataOutputs.filter((item) => item.id !== id);
        next.outputAssociations = next.outputAssociations.filter((association) => association.sourceOutputId !== id);
      },
      'remove-input-association': (next, id) => { next.inputAssociations = next.inputAssociations.filter((association) => (association.DirectRef || association.CelAssignment)?.id !== id); },
      'remove-output-association': (next, id) => { next.outputAssociations = next.outputAssociations.filter((association) => association.id !== id); },
      'remove-coordinator-output': (next, id) => {
        if (!next.coordinatorOutput) return;
        next.coordinatorOutput.dataOutputs = next.coordinatorOutput.dataOutputs.filter((item) => item.id !== id);
        next.coordinatorOutput.outputAssociations = next.coordinatorOutput.outputAssociations.filter((association) => association.sourceOutputId !== id);
      },
      'remove-coordinator-association': (next, id) => {
        if (next.coordinatorOutput) next.coordinatorOutput.outputAssociations = next.coordinatorOutput.outputAssociations.filter((association) => association.id !== id);
      },
    };
    section.addEventListener('click', (event) => {
      const button = event.target.closest('[data-activity-action]');
      const mutate = button && remove[button.dataset.activityAction];
      const row = button?.closest('[data-activity-row]');
      if (!mutate || !row || this.readOnly) return;
      update((next) => mutate(next, row.dataset.id), true);
    });
  }

  // Declares the typed name as a process variable (an empty list, which the
  // engine fills with the collected results) and makes it the collection of the
  // repeating task, so the author is never sent elsewhere to fix what the
  // section itself asks for. The engine publishes only a declared name that the
  // task's own output mapping does not write.
  _declareRepeatOutput() {
    const node = this.node;
    const field = this.root.querySelector('[data-repeat-new-output]');
    if (!node?.repeat || !field || this.readOnly) return;
    const name = String(field.value ?? '').trim();
    const canvas = this.opts.getCanvas();
    const variables = processBody(canvas.processModel, canvas.processPath).variables;
    if (!/^[A-Za-z][A-Za-z0-9_.-]{0,127}$/.test(name)) {
      field.setAttribute('error', I18n.t('bpmn.repeat_output_new_invalid'));
      return;
    }
    if (Object.hasOwn(node.config.outputMapping ?? {}, name)) {
      field.setAttribute('error', I18n.t('bpmn.repeat_output_new_mapped', { name }));
      return;
    }
    if (!Object.hasOwn(variables, name)) canvas.updateProcessVariables({ ...variables, [name]: [] });
    const next = structuredClone(node.repeat);
    (next.MultiInstance ?? next.StructuredLoop).outputCollectionVariable = name;
    this.opts.onConfigChange(node.id, { repeat: next });
    this._renderProcess();
    this.root.querySelector('[data-process="repeatOutput"]')?.focus();
  }

  // An unbound step stays unbound until the author has chosen a COMPLETE implementation: a bare category
  // (a flow not picked yet, a tool without its names) is kept here, so the not-bound state and its named
  // refusal stay true. Returns true when the change was taken here.
  _pendingImplementation(node, key, control) {
    if (!['implementation', 'flowId', 'addonId', 'toolName'].includes(key)) return false;
    if (key === 'implementation' && !['flow', 'tool'].includes(control.value)) return false;
    const pending = this.pendingImpl?.nodeId === node.id ? this.pendingImpl : { nodeId: node.id, kind: null, tool: { addonId: '', toolName: '' } };
    this.pendingImpl = pending;
    if (key === 'implementation') {
      pending.kind = control.value;
      this._renderProcess();
      return true;
    }
    if (key === 'flowId') {
      if (!control.value) return true;
      this.pendingImpl = null;
      this.opts.onConfigChange(node.id, { flowId: control.value, implementation: 'Flow' });
      this._renderProcess();
      return true;
    }
    pending.tool[key] = control.value.trim();
    if (pending.tool.addonId && pending.tool.toolName) {
      this.pendingImpl = null;
      this.opts.onConfigChange(node.id, { flowId: '', implementation: { AddonTool: { ...pending.tool } } });
      this._renderProcess();
    }
    return true;
  }

  // What the import said about this element and the author has not yet settled; the way out is a review, which only the author can give.
  _attentionHtml(node) {
    const notes = this.opts.getAttentionNotes?.(node.id) ?? [];
    if (!notes.length) return '';
    return `<div class="fb-import-notes" data-import-attention>${notes.map(({ text, detail }) => `<tf-alert tone="warning" message="${escapeAttr(text)}"></tf-alert>${detail && detail !== text ? `<p class="fb-field-hint" data-note-detail>${escapeHtml(detail)}</p>` : ''}`).join('')}
      ${this.readOnly || node.config?.implementation?.Unbound ? '' : `<tf-button variant="secondary" size="sm" icon="check" data-attention-dismiss>${escapeHtml(I18n.t('bpmn.attention_dismiss'))}</tf-button>`}</div>`;
  }

  _renderProcess() {
    const node = this.node;
    const kind = processNodeKind(node.type);
    const config = node.config;
    const disabled = this.readOnly ? 'disabled' : '';
    const input = (key, label, value, attrs = '') => `<tf-input data-process="${key}" label="${escapeAttr(I18n.t(`bpmn.${label}`))}" value="${escapeAttr(String(value ?? ''))}" ${attrs} ${disabled}></tf-input>`;
    const textarea = (key, label, value, rows = 2, attrs = '') => `<tf-textarea data-process="${key}" label="${escapeAttr(I18n.t(`bpmn.${label}`))}" value="${escapeAttr(String(value ?? ''))}" autogrow rows="${rows}" ${attrs} ${disabled}></tf-textarea>`;
    const draftOf = (key) => this.processDrafts.get(this._draftScope(node, key).key);
    if (this.reduction && this.reduction.nodeId !== node.id) this.reduction = null;
    const reduced = (field) => (this.reduction?.nodeId === node.id ? this.reduction[field] : null);
    const draftError = (key) => (draftOf(key) ? `error="${escapeAttr(this._draftText(draftOf(key)))}"` : '');
    const mapping = (key, label) => `<tf-keyvalue-editor data-process="${key}" multiline label="${escapeAttr(I18n.t(`bpmn.${label}`))}" add-label="${escapeAttr(I18n.t('bpmn.add_mapping'))}" remove-label="${escapeAttr(I18n.t('bpmn.remove_mapping'))}" key-placeholder="${escapeAttr(I18n.t('bpmn.mapping_key'))}" value-placeholder="${escapeAttr(I18n.t('bpmn.mapping_expression'))}" ${disabled}></tf-keyvalue-editor>`;
    const model = this.opts.getCanvas().processModel;
    const targetLabels = processNodeLabels(this.opts.getCanvas().nodes, this.opts.getCanvas().templates);
    const declaration = (key, label, choices, idKey, selected) => {
      const labels = processDistinctLabels((choices || []).map((choice) => [choice[idKey], choice.name]));
      return `<tf-select data-process="${key}" wrap-selected label="${escapeAttr(I18n.t(`bpmn.${label}`))}" value="${escapeAttr(selected || '')}" ${disabled}><option value="">${escapeHtml(I18n.t('bpmn.choose_declaration'))}</option>${(choices || []).map((choice) => `<option value="${escapeAttr(choice[idKey])}">${escapeHtml(labels.get(choice[idKey]))}</option>`).join('')}${selected && !(choices || []).some((choice) => choice[idKey] === selected) ? `<option value="${escapeAttr(selected)}" disabled>${escapeHtml(I18n.t('bpmn.declaration_unavailable'))}</option>` : ''}</tf-select>`;
    };
    const boundary = () => {
      const graph = this.opts.getCanvas();
      const activities = processBoundaryHosts(graph, kind);
      const target = activities.find((candidate) => candidate.id === config.attachedToId);
      const names = targetLabels;
      const scopeHint = target?.repeat ? 'bpmn.boundary_repeat_group_hint'
        : target && graph.processPath.length ? 'bpmn.boundary_child_local_hint' : null;
      return `<tf-select data-process="attachedToId" wrap-selected label="${escapeAttr(I18n.t('bpmn.boundary_attach'))}" value="${escapeAttr(config.attachedToId || '')}" ${disabled}><option value="">${escapeHtml(I18n.t('bpmn.boundary_choose_activity'))}</option>${activities.map((candidate) => `<option value="${escapeAttr(candidate.id)}">${escapeHtml(names.get(candidate.id))}</option>`).join('')}${config.attachedToId && !target ? `<option value="${escapeAttr(config.attachedToId)}" disabled>${escapeHtml(I18n.t('bpmn.boundary_unavailable_option'))}</option>` : ''}</tf-select><p class="fb-field-hint" data-boundary-target>${escapeHtml(target ? names.get(target.id) : I18n.t(config.attachedToId ? 'bpmn.boundary_unavailable' : 'bpmn.boundary_required'))}</p>${scopeHint ? `<p class="fb-field-hint" data-boundary-scope>${escapeHtml(I18n.t(scopeHint))}</p>` : ''}`;
    };
    let servicePanels = '';
    let servicePanel = null;
    let serviceRouting = null;
    let fields = `<tf-textarea data-process="name" label="${escapeAttr(I18n.t('bpmn.element_name'))}" value="${escapeAttr(node.label || '')}" autogrow rows="1" ${disabled}></tf-textarea>`;
    if (kind === 'UserTask' || kind === 'ManualTask') {
      const available = !config.assigneeUserId || this.opts.processOptions.assignees.some((user) => user.userId === config.assigneeUserId);
      fields += `<tf-person-picker data-process="assigneeUserId" label="${escapeAttr(I18n.t('bpmn.assignee'))}" ${this.readOnly ? 'inert' : ''}></tf-person-picker>
        ${available ? '' : `<tf-alert tone="warning" message="${escapeAttr(I18n.t('bpmn.assignee_unavailable'))}"></tf-alert>`}
        ${this.readOnly ? '' : `<tf-button variant="secondary" data-initiator>${escapeHtml(I18n.t('bpmn.use_initiator'))}</tf-button>`}
        <p class="fb-field-hint" data-assignee-hint>${escapeHtml(I18n.t(kind === 'ManualTask'
          ? (config.assigneeUserId ? 'bpmn.manual_assignee_hint' : 'bpmn.manual_initiator_hint')
          : (config.assigneeUserId ? 'bpmn.assignee_hint' : 'bpmn.initiator')))}</p>
        ${kind === 'ManualTask' ? `${textarea('instructions', 'manual_instructions', config.instructions, 3)}
          <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.manual_access_disclosure'))}</p>
          <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.node_manual_task_hint'))}</p>`
          : mapping('outputMapping', 'output_mapping')}`;
    } else if (kind === 'ServiceTask') {
      const flows = this.opts.processOptions.serviceFlows;
      const blocks = this.opts.processOptions.serviceBlocks || [];
      const flowLabels = processDistinctLabels(flows.map((flow) => [flow.flowId, flow.name]));
      const options = `<option value="">${escapeHtml(I18n.t('bpmn.choose_flow'))}</option>` + flows.map((flow) => `<option value="${escapeAttr(flow.flowId)}">${escapeHtml(flowLabels.get(flow.flowId))}</option>`).join('');
      const unavailable = config.flowId && !flows.some((flow) => flow.flowId === config.flowId);
      const tool = config.implementation?.AddonTool;
      const blockTask = config.implementation?.Block;
      const agentTask = config.implementation?.Agent;
      const unboundTask = config.implementation?.Unbound;
      const agents = processSortedAgents(this.opts.processOptions.serviceAgents);
      const agentLabels = processDistinctLabels(agents.map((agent) => [agent.agentId, agent.name]));
      const listedAgent = agentTask && agents.find((agent) => agent.agentId === agentTask.agentId);
      const iterationLimit = agentTask ? processAgentIterationLimit(listedAgent, agentTask.maxIterations) : 0;
      // A category chosen for an unbound step is held here until it is complete; the model keeps the placeholder meanwhile.
      if (this.pendingImpl && (this.pendingImpl.nodeId !== node.id || !unboundTask)) this.pendingImpl = null;
      const pendingKind = unboundTask && this.pendingImpl?.nodeId === node.id ? this.pendingImpl.kind : null;
      const flowPicker = `<tf-select data-process="flowId" wrap-selected label="${escapeAttr(I18n.t('bpmn.service_flow'))}" value="${escapeAttr(config.flowId)}" ${disabled}>${options}${unavailable ? `<option value="${escapeAttr(config.flowId)}" disabled>${escapeHtml(I18n.t('bpmn.flow_unavailable'))}</option>` : ''}</tf-select>`;
      const source = pendingKind === 'flow' ? flowPicker
        : pendingKind === 'tool' ? `${input('addonId', 'tool_addon_id', this.pendingImpl.tool.addonId)}${input('toolName', 'tool_name', this.pendingImpl.tool.toolName)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.tool_hint'))}</p>`
        : agentTask
        ? `<tf-select data-process="agentId" wrap-selected label="${escapeAttr(I18n.t('bpmn.agent_label'))}" value="${escapeAttr(agentTask.agentId)}" ${disabled}>${agents.map((agent) => `<option value="${escapeAttr(agent.agentId)}">${escapeHtml(agentLabels.get(agent.agentId))}</option>`).join('')}${agents.some((agent) => agent.agentId === agentTask.agentId) ? '' : `<option value="${escapeAttr(agentTask.agentId)}" disabled>${escapeHtml(I18n.t('bpmn.agent_unavailable'))}</option>`}</tf-select>
        ${listedAgent ? '' : `<tf-alert tone="warning" live data-agent-warning message="${escapeAttr(I18n.t('bpmn.agent_unavailable_warning'))}"></tf-alert>`}
        ${textarea('agentGoal', 'agent_goal', agentTask.goalExpression, 3)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.agent_goal_hint'))}</p>
        ${textarea('agentTools', 'agent_tools', agentTask.allowedTools.join('\n'), 3)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.agent_tools_hint'))}</p>
        ${input('agentIterations', 'agent_iterations', draftOf('agentIterations')?.text ?? agentTask.maxIterations, `type="number" min="1" max="${iterationLimit}" step="1" ${draftError('agentIterations')}`)}
        <p class="fb-field-hint" data-agent-iterations-hint>${escapeHtml(reduced('iterations') ?? I18n.t(listedAgent ? 'bpmn.agent_iterations_hint' : 'bpmn.agent_iterations_hint_unavailable', { max: iterationLimit }))}</p>
        ${textarea('agentSchema', 'agent_output_schema', draftOf('agentSchema')?.text ?? (agentTask.outputSchema == null ? '' : JSON.stringify(agentTask.outputSchema, null, 2)), 4, draftError('agentSchema'))}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.agent_hint'))}</p>`
        : blockTask
        ? `<tf-select data-process="blockType" label="${escapeAttr(I18n.t('bpmn.block_type'))}" value="${escapeAttr(blockTask.nodeType)}" ${disabled}>${blocks.map((block) => `<option value="${escapeAttr(block.nodeType)}">${escapeHtml(processBlockLabel(block))}</option>`).join('')}${blocks.some((block) => block.nodeType === blockTask.nodeType) ? '' : `<option value="${escapeAttr(blockTask.nodeType)}" disabled>${escapeHtml(blockTask.nodeType)}</option>`}</tf-select>
        ${textarea('blockConfig', 'block_config', JSON.stringify(blockTask.config, null, 2), 5)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.block_hint'))}</p>`
        : tool
        ? `${input('addonId', 'tool_addon_id', tool.addonId)}${input('toolName', 'tool_name', tool.toolName)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.tool_hint'))}</p>`
        : unboundTask ? ''
        : flowPicker;
      const verificationMode = processVerificationMode(config.verification);
      const testVerification = config.verification?.Test;
      const criticVerification = config.verification?.Critic;
      // The critic must be another agent than the one that does the work.
      const criticAgents = agents.filter((agent) => agent.agentId !== agentTask?.agentId);
      const criticLabels = processDistinctLabels(criticAgents.map((agent) => [agent.agentId, agent.name]));
      // The flow that does the work is never offered as its own test; a saved model that names it keeps the choice visible and flagged.
      const testFlowId = testVerification?.flowId;
      const testFlowOwn = !!testFlowId && testFlowId === config.flowId;
      const testFlowGone = !!testFlowId && !testFlowOwn && !flows.some((flow) => flow.flowId === testFlowId);
      const testFlowOption = testFlowOwn ? `<option value="${escapeAttr(testFlowId)}" disabled>${escapeHtml(I18n.t('bpmn.verification_test_own_option'))}</option>`
        : testFlowGone ? `<option value="${escapeAttr(testFlowId)}" disabled>${escapeHtml(I18n.t('bpmn.flow_unavailable'))}</option>` : '';
      const testFlowWarning = testFlowOwn ? 'bpmn.verification_test_own_warning' : testFlowGone ? 'bpmn.verification_test_unavailable_warning' : null;
      const criticId = criticVerification?.agentId;
      const criticIsWorker = !!criticId && criticId === agentTask?.agentId;
      const criticGone = !!criticId && !criticIsWorker && !criticAgents.some((agent) => agent.agentId === criticId);
      const criticOption = criticIsWorker ? `<option value="${escapeAttr(criticId)}" disabled>${escapeHtml(I18n.t('bpmn.verification_critic_is_worker'))}</option>`
        : criticGone ? `<option value="${escapeAttr(criticId)}" disabled>${escapeHtml(I18n.t('bpmn.agent_unavailable'))}</option>` : '';
      const criticWarning = criticIsWorker ? 'bpmn.verification_critic_is_worker_warning' : criticGone ? 'bpmn.verification_critic_unavailable_warning' : null;
      const criteriaBytes = processCriteriaBytes(criticVerification?.criteria);
      const routing = processResultRouting(this.opts.getCanvas(), node.id);
      const tabs = [['impl', 'tab_implementation', 'puzzle'], ['io', 'tab_io', 'transform'], ['result', 'tab_result', 'check-circle'],
        ['time', 'tab_time', 'clock'], ['advanced', 'tab_advanced', 'settings']];
      if (!tabs.some(([id]) => id === this.processTab)) this.processTab = 'impl';
      const panel = servicePanel = (id, html) => `<section class="fb-process-panel" role="tabpanel" id="svc-panel-${id}" aria-labelledby="${id}" data-service-panel="${id}" ${this.processTab === id ? '' : 'hidden'}>${html}</section>`;
      servicePanels = `<tf-tabs variant="bar" layout="stacked" value="${this.processTab}" data-service-tabs>${tabs.map(([id, label, icon]) => `<tf-tab id="${id}" icon="${icon}" panel="svc-panel-${id}" label="${escapeAttr(I18n.t(`bpmn.${label}`))}" title="${escapeAttr(I18n.t(`bpmn.${label}_title`))}"></tf-tab>`).join('')}</tf-tabs>`
        + panel('impl', `${blockTask ? `<tf-alert tone="warning" data-service-warning="empty_setting" message="${escapeAttr(processWarningText(node, 'empty_setting', blocks))}" ${processNodeWarnings(node, blocks).includes('empty_setting') ? '' : 'hidden'}></tf-alert>` : ''}${unboundTask ? `<tf-alert tone="warning" data-unbound-notice message="${escapeAttr(I18n.t('bpmn.unbound_notice', { origin: unboundTask.origin }))}"></tf-alert>` : ''}<tf-select data-process="implementation" label="${escapeAttr(I18n.t('bpmn.service_implementation'))}" value="${agentTask ? 'agent' : blockTask ? 'block' : tool ? 'tool' : unboundTask ? (pendingKind ?? '') : 'flow'}" ${disabled}>
          ${unboundTask ? `<option value="" disabled>${escapeHtml(I18n.t('bpmn.implementation_choose'))}</option>` : ''}
          <option value="flow">${escapeHtml(I18n.t('bpmn.implementation_flow'))}</option>
          <option value="tool">${escapeHtml(I18n.t('bpmn.implementation_tool'))}</option>
          ${blocks.length || blockTask ? `<option value="block">${escapeHtml(I18n.t('bpmn.implementation_block'))}</option>` : ''}
          ${agents.length || agentTask ? `<option value="agent">${escapeHtml(I18n.t('bpmn.implementation_agent'))}</option>` : ''}
        </tf-select>
        ${source}`)
        + panel('io', `${mapping('inputMapping', 'input_mapping')}${mapping('outputMapping', 'output_mapping')}${this._renderActivityIo(node, kind, disabled)}`)
        + panel('result', `${agentTask
    ? `<p class="fb-field-hint" data-agent-result>${escapeHtml(I18n.t('bpmn.agent_result_hint'))}</p>`
    : `${textarea('resultExpression', 'result_expression', config.resultExpression || '', 4)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.result_expression_hint'))}</p>`}
        <tf-select data-process="verification" label="${escapeAttr(I18n.t('bpmn.verification'))}" value="${verificationMode}" ${disabled}>
          <option value="Human">${escapeHtml(I18n.t('bpmn.verification_human'))}</option>
          <option value="Condition">${escapeHtml(I18n.t('bpmn.verification_condition'))}</option>
          <option value="Test">${escapeHtml(I18n.t('bpmn.verification_test'))}</option>
          <option value="Critic">${escapeHtml(I18n.t('bpmn.verification_critic'))}</option>
        </tf-select>
        <div data-process-condition ${verificationMode === 'Condition' ? '' : 'hidden'}>${input('expression', 'verification_expression', config.verification?.Condition?.expression)}</div>
        <div data-process-test ${verificationMode === 'Test' ? '' : 'hidden'}>
          <tf-select data-process="verifyFlowId" wrap-selected label="${escapeAttr(I18n.t('bpmn.verification_test_flow'))}" value="${escapeAttr(testVerification?.flowId || '')}" ${disabled}><option value="">${escapeHtml(I18n.t('bpmn.choose_flow'))}</option>${flows.filter((flow) => flow.flowId !== config.flowId).map((flow) => `<option value="${escapeAttr(flow.flowId)}">${escapeHtml(flowLabels.get(flow.flowId))}</option>`).join('')}${testFlowOption}</tf-select>
          ${testFlowWarning ? `<tf-alert tone="warning" live data-test-warning message="${escapeAttr(I18n.t(testFlowWarning))}"></tf-alert>` : ''}
          <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.verification_test_hint'))}</p>
          ${config.flowId ? `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.verification_test_own_hint'))}</p>` : ''}
        </div>
        <div data-process-critic ${verificationMode === 'Critic' ? '' : 'hidden'}>
          <tf-select data-process="verifyAgentId" wrap-selected label="${escapeAttr(I18n.t('bpmn.verification_critic_agent'))}" value="${escapeAttr(criticVerification?.agentId || '')}" ${disabled}><option value="">${escapeHtml(I18n.t('bpmn.verification_critic_choose'))}</option>${criticAgents.map((agent) => `<option value="${escapeAttr(agent.agentId)}">${escapeHtml(criticLabels.get(agent.agentId))}</option>`).join('')}${criticOption}</tf-select>
          ${criticWarning ? `<tf-alert tone="warning" live data-critic-warning message="${escapeAttr(I18n.t(criticWarning))}"></tf-alert>` : ''}
          ${textarea('verifyCriteria', 'verification_criteria', criticVerification?.criteria, 3, criteriaBytes > CRITIC_CRITERIA_MAX_BYTES ? `error="${escapeAttr(I18n.t('bpmn.verification_criteria_over_field', { max: CRITIC_CRITERIA_MAX_BYTES }))}"` : '')}
          <p class="fb-field-hint" data-criteria-counter>${escapeHtml(I18n.t('bpmn.verification_criteria_counter', { used: criteriaBytes, max: CRITIC_CRITERIA_MAX_BYTES }))}</p>
          <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.verification_critic_hint'))}</p>
        </div>
        <div data-process-failure ${testVerification || criticVerification ? '' : 'hidden'}>
          <tf-select data-process="verifyOnFailure" label="${escapeAttr(I18n.t('bpmn.verification_on_failure'))}" value="${(testVerification || criticVerification)?.onFailure === 'NeedsHuman' ? 'NeedsHuman' : 'Error'}" ${disabled}>
            <option value="Error">${escapeHtml(I18n.t('bpmn.verification_on_failure_error'))}</option>
            <option value="NeedsHuman">${escapeHtml(I18n.t('bpmn.verification_on_failure_human'))}</option>
          </tf-select>
          <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.verification_on_failure_hint'))}</p>
        </div>
        ${verificationMode === 'Test' || verificationMode === 'Critic' ? '' : `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.verification_hint'))}</p>`}
        <div data-routing-view></div>`)
        + panel('time', `${input('timeoutSeconds', 'timeout', config.timeoutSeconds, `type="number" min="1" max="${processTimeoutCeiling(config)}" step="1" ${processTimeoutProblem(config) ? `error="${escapeAttr(I18n.t('bpmn.timeout_invalid', { max: processTimeoutCeiling(config) }))}"` : ''}`)}
        <p class="fb-field-hint" data-timeout-hint>${escapeHtml(reduced('timeout') ?? I18n.t(agentTask ? 'bpmn.timeout_agent_hint' : 'bpmn.timeout_hint'))}</p>
        ${this._retryPolicyHtml(config, input, disabled, Boolean(agentTask))}`);
      serviceRouting = routing;
    } else if (kind === 'ScriptTask') {
      fields += `${textarea('script', 'script_body', config.script, 3)}
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.script_task_hint'))}</p>
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.script_format'))}</p>
        ${mapping('outputMapping', 'output_mapping')}`;
    } else if (kind === 'SignalThrow' || kind === 'SignalCatch') {
      fields += declaration('signalRef', 'signal_reference', model.signals, 'signalId', config.signalRef);
      if (kind === 'SignalThrow') fields += `${textarea('payloadExpression', 'signal_payload_expression', config.payloadExpression, 4)}
        ${input('ttlSeconds', 'signal_ttl', config.ttlSeconds, 'type="number" min="1" max="604800" step="1"')}`;
      else fields += mapping('outputMapping', 'output_mapping');
      fields += `<p class="fb-field-hint">${escapeHtml(I18n.t(`bpmn.node_${kind === 'SignalThrow' ? 'signal_throw' : 'signal_catch'}_hint`))}</p>`;
    } else if (kind === 'LinkThrow' || kind === 'LinkCatch') {
      const definition = config.definition;
      const candidates = this.opts.getCanvas().nodes.filter((candidate) =>
        candidate.type === (kind === 'LinkThrow' ? 'bpmn_link_catch' : 'bpmn_link_throw')
          && candidate.id !== node.id);
      const candidateNames = processDistinctLabels(candidates.map((candidate) =>
        [candidate.config.definition.id, candidate.label || candidate.config.definition.name || getNodeName(candidate.type)]));
      fields += `${input('linkDefinitionId', 'link_definition_id', definition.id)}
        ${input('linkName', 'link_name', definition.name)}`;
      if (kind === 'LinkThrow') {
        fields += `<tf-select data-process="linkTargetRef" wrap-selected label="${escapeAttr(I18n.t('bpmn.link_target'))}" value="${escapeAttr(definition.targetRef || '')}" ${disabled}>
          <option value="">${escapeHtml(I18n.t('bpmn.link_choose_catch'))}</option>
          ${candidates.map((candidate) => `<option value="${escapeAttr(candidate.config.definition.id)}">${escapeHtml(candidateNames.get(candidate.config.definition.id))}</option>`).join('')}
        </tf-select>`;
      } else {
        fields += textarea('linkSourceRefs', 'link_sources', definition.sourceRefs.join('\n'), 3);
      }
      fields += `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.link_pair_hint'))}</p>`;
    } else if (kind === 'SubProcess') {
      fields += `${mapping('inputMapping', 'input_mapping')}${mapping('outputMapping', 'output_mapping')}
        <tf-button variant="secondary" data-process-enter>${escapeHtml(I18n.t('bpmn.enter_subprocess'))}</tf-button>
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.subprocess_hint'))}</p>`;
    } else if (kind === 'CallActivity') {
      const published = config.localBody ? null : {
        definitionId: config.calledDefinitionId, version: config.calledVersion,
        calledElement: config.calledElement,
      };
      const local = config.localBody ? { calledElement: config.localBody } : null;
      const target = published?.calledElement || local?.calledElement || { namespaceUri: '', processId: '' };
      const localBodies = [model, ...(model.additionalProcesses || [])];
      const bodyNames = processBodyLabels(model);
      fields += `<tf-alert tone="warning" data-call-version-warning message="${escapeAttr(I18n.t('bpmn.warning_call_version'))}" ${processNodeWarnings(node).includes('call_version') ? '' : 'hidden'}></tf-alert>
        <tf-alert tone="warning" data-call-target-warning hidden></tf-alert>
        <tf-select data-process="callTargetMode" label="${escapeAttr(I18n.t('bpmn.call_target_mode'))}" value="${local ? 'local' : 'published'}" ${disabled}>
          <option value="published">${escapeHtml(I18n.t('bpmn.call_published_target'))}</option>
          <option value="local">${escapeHtml(I18n.t('bpmn.call_local_target'))}</option>
        </tf-select>
        <tf-select data-process="localBodyChoice" label="${escapeAttr(I18n.t('bpmn.call_local_body'))}" value="${escapeAttr(local?.calledElement?.processId || '')}" ${disabled} ${local ? '' : 'hidden'}>
          <option value="">${escapeHtml(I18n.t('bpmn.call_choose_body'))}</option>
          ${localBodies.map((body) => `<option value="${escapeAttr(body.processId)}">${escapeHtml(bodyNames.get(body.processId))}</option>`).join('')}
        </tf-select>
        <tf-select data-process="calledDefinitionChoice" wrap-selected label="${escapeAttr(I18n.t('bpmn.call_definition'))}" value="${escapeAttr(published?.definitionId || '')}" ${disabled} ${local ? 'hidden' : ''}>
          <option value="">${escapeHtml(I18n.t('bpmn.call_choose_definition'))}</option>
          ${published?.definitionId ? `<option value="${escapeAttr(published.definitionId)}">${escapeHtml(I18n.t('bpmn.call_definition_checking'))}</option>` : ''}
        </tf-select>
        ${this.readOnly ? '' : `<tf-button variant="secondary" data-load-calls hidden>${escapeHtml(I18n.t('bpmn.call_load_definitions'))}</tf-button>`}
        <tf-select data-process="calledVersionChoice" label="${escapeAttr(I18n.t('bpmn.call_version'))}" value="${escapeAttr(String(published?.version || ''))}" ${disabled} ${local ? 'hidden' : ''}>
          <option value="">${escapeHtml(I18n.t('bpmn.call_choose_version'))}</option>
          ${published?.version ? `<option value="${escapeAttr(String(published.version))}">${escapeHtml(I18n.t('bpmn.version_number', { version: published.version }))}</option>` : ''}
        </tf-select>
        <tf-select data-process="calledProcessChoice" label="${escapeAttr(I18n.t('bpmn.call_choose_body'))}" value="${escapeAttr(published?.calledElement?.processId || '')}" ${disabled} ${local ? 'hidden' : ''}>
          <option value="">${escapeHtml(I18n.t('bpmn.call_choose_body'))}</option>
          ${published?.calledElement?.processId ? `<option value="${escapeAttr(published.calledElement.processId)}">${escapeHtml(I18n.t('bpmn.call_definition_checking'))}</option>` : ''}
        </tf-select>
        ${this.readOnly ? '' : `<tf-button variant="secondary" data-load-call-versions hidden>${escapeHtml(I18n.t('bpmn.call_load_versions'))}</tf-button>`}
        <tf-disclosure label="${escapeAttr(I18n.t('bpmn.technical_details'))}" data-technical><tf-textarea readonly autogrow rows="2" data-process="calledElement" label="${escapeAttr(I18n.t('bpmn.call_qname'))}" value="${escapeAttr(target.namespaceUri && target.processId ? `${target.namespaceUri} · ${target.processId}` : '')}"></tf-textarea></tf-disclosure>
        <p class="fb-field-hint" data-call-capability>${escapeHtml(I18n.t('bpmn.call_exact_hint'))}</p>
        <tf-button variant="secondary" data-preview-called ${published?.definitionId && published?.version && !local ? '' : 'disabled'} ${local ? 'hidden' : ''}>${escapeHtml(I18n.t('bpmn.call_preview'))}</tf-button>
        ${mapping('inputMapping', 'input_mapping')}${mapping('outputMapping', 'output_mapping')}`;
    } else if (kind === 'ErrorEnd') {
      fields += declaration('errorRef', 'error_reference', model.errors, 'errorId', config.errorRef)
        + `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.error_end_hint'))}</p>`;
    } else if (kind === 'TerminateEnd') {
      fields += `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.node_terminate_end_hint'))}</p>`;
    } else if (kind === 'TimerStart' || kind === 'TimerCatch' || kind === 'BoundaryTimer') {
      if (kind === 'BoundaryTimer') {
        fields += `${boundary()}
        <tf-toggle data-process="cancelActivity" label="${escapeAttr(I18n.t('bpmn.boundary_interrupting'))}" ${config.cancelActivity ? 'checked' : ''} ${disabled}></tf-toggle>
        <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.boundary_mode_hint'))}</p>`;
      }
      const timerKind = Object.keys(config.timer)[0];
      const timer = config.timer[timerKind];
      const types = kind === 'TimerStart' ? ['Date', 'Duration', 'Cycle', 'Daily', 'WorkingDuration'] : ['Date', 'Duration', 'WorkingDuration'];
      fields += `<tf-select data-process="timerType" label="${escapeAttr(I18n.t('bpmn.timer_type'))}" value="${escapeAttr(timerKind)}" ${disabled}>${types.map((type) => `<option value="${type}">${escapeHtml(I18n.t(`bpmn.timer_type_${type.toLowerCase()}`))}</option>`).join('')}</tf-select>`;
      if (timerKind === 'Date') fields += input('timerAt', 'timer_at', timer.at, 'placeholder="2026-10-02T15:30:00+02:00"') + `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.timer_date_hint'))}</p><p class="fb-timer-literal" data-timer-literal>${escapeHtml(timer.at)}</p>`;
      else if (timerKind === 'Duration' || timerKind === 'Cycle' || timerKind === 'WorkingDuration') fields += input('timerSeconds', timerKind === 'WorkingDuration' ? 'timer_working_seconds' : 'timer_seconds', timer.seconds, `type="number" min="${timerKind === 'Cycle' ? 300 : 1}" max="31536000" step="1"`) + `<p class="fb-field-hint">${escapeHtml(I18n.t(timerKind === 'Cycle' ? 'bpmn.timer_cycle_hint' : timerKind === 'WorkingDuration' ? 'bpmn.timer_working_hint' : 'bpmn.timer_duration_hint'))}</p>`;
      else if (timerKind === 'Daily') fields += `<div class="fb-timer-clock">${input('timerHour', 'timer_hour', timer.hour, 'type="number" min="0" max="23" step="1"')}${input('timerMinute', 'timer_minute', timer.minute, 'type="number" min="0" max="59" step="1"')}</div><p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.timer_daily_hint'))}</p>`;
      if (timerKind === 'Cycle' || timerKind === 'Daily') fields += input('timerTotal', 'timer_total', timer.totalFirings, 'type="number" min="1" max="4294967295" step="1"') + `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.timer_total_hint'))}</p>`;
      fields += `<p class="fb-field-hint">${escapeHtml(I18n.t(kind === 'TimerStart' ? 'bpmn.timer_start_hint' : kind === 'BoundaryTimer' ? 'bpmn.boundary_timer_hint' : 'bpmn.timer_catch_hint'))}</p>`;
    } else if (kind === 'MessageStart' || kind === 'MessageCatch' || kind === 'BoundaryMessage' || kind === 'MessageThrow' || kind === 'SendTask' || kind === 'ReceiveTask' || kind === 'BoundaryError' || kind === 'BoundaryEscalation') {
      if (processBoundaryKind(node.type)) fields += boundary();
      if (kind === 'BoundaryMessage') fields += `<tf-toggle data-process="cancelActivity" label="${escapeAttr(I18n.t('bpmn.boundary_interrupting'))}" ${config.cancelActivity ? 'checked' : ''} ${disabled}></tf-toggle>`;
      if (kind === 'BoundaryEscalation') fields += `<tf-toggle data-process="cancelActivity" label="${escapeAttr(I18n.t('bpmn.boundary_interrupting'))}" ${config.cancelActivity ? 'checked' : ''} ${disabled}></tf-toggle>`;
      if (kind === 'BoundaryError') fields += declaration('errorRef', 'error_reference', model.errors, 'errorId', config.errorRef) + `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.error_catch_all_hint'))}</p>`;
      else if (kind === 'BoundaryEscalation') fields += declaration('escalationRef', 'escalation_reference', model.escalations, 'escalationId', config.escalationRef)
        + `<p class="fb-field-hint">${escapeHtml(I18n.t(this.opts.getCanvas().nodes.find((candidate) => candidate.id === config.attachedToId)?.config?.implementation?.Agent ? 'bpmn.escalation_catch_all_agent_hint' : 'bpmn.escalation_catch_all_hint'))}</p>`;
      else fields += declaration('messageRef', 'message_reference', model.messages, 'messageId', config.messageRef);
      if (kind === 'MessageCatch' || kind === 'ReceiveTask' || kind === 'BoundaryMessage' || kind === 'MessageThrow' || kind === 'SendTask') fields += textarea('correlationExpression', 'correlation_expression', config.correlationExpression, 3);
      if (kind === 'MessageThrow' || kind === 'SendTask') {
        const target = config.target || { Start: { definitionId: '' } };
        const targetKind = Object.keys(target)[0];
        fields += `<tf-select data-process="targetType" label="${escapeAttr(I18n.t('bpmn.message_target_type'))}" value="${escapeAttr(targetKind)}" ${disabled}><option value="Start">${escapeHtml(I18n.t('bpmn.message_target_start'))}</option><option value="Catch">${escapeHtml(I18n.t('bpmn.message_target_catch'))}</option></tf-select>`;
        fields += `<tf-select data-process="targetDefinitionChoice" wrap-selected label="${escapeAttr(I18n.t('bpmn.message_target_choice'))}" ${disabled}><option value="">${escapeHtml(I18n.t('bpmn.choose_target_definition'))}</option></tf-select>
          ${this.readOnly ? '' : `<tf-button variant="secondary" data-load-targets>${escapeHtml(I18n.t('bpmn.load_target_definitions'))}</tf-button>`}
          <p class="fb-field-hint" data-target-capability>${escapeHtml(I18n.t('bpmn.target_capability_hint'))}</p>`;
        fields += `<tf-disclosure label="${escapeAttr(I18n.t('bpmn.technical_details'))}" data-technical>${textarea('targetDefinitionId', 'message_target_definition', target[targetKind]?.definitionId, 2)}</tf-disclosure>`;
        if (targetKind === 'Start') fields += `<tf-select data-process="targetStartChoice" wrap-selected label="${escapeAttr(I18n.t('bpmn.message_target_start_entry'))}" ${disabled}></tf-select>`;
        if (targetKind === 'Catch') fields += textarea('instanceIdExpression', 'message_target_instance_expression', target.Catch.instanceIdExpression || '', 3) + textarea('subscriptionIdExpression', 'message_target_subscription_expression', target.Catch.subscriptionIdExpression || '', 3);
        fields += textarea('payloadExpression', 'message_payload_expression', config.payloadExpression, 4) + input('ttlSeconds', 'message_ttl', config.ttlSeconds, 'type="number" min="1" max="604800" step="1"');
      }
      if (kind !== 'MessageThrow' && kind !== 'SendTask') fields += mapping('outputMapping', 'output_mapping');
      if (kind === 'SendTask' || kind === 'ReceiveTask') fields += `<p class="fb-field-hint">${escapeHtml(I18n.t(`bpmn.node_${kind === 'SendTask' ? 'send' : 'receive'}_task_hint`))}</p>`;
    } else if (kind === 'ExclusiveGateway' || kind === 'InclusiveGateway') {
      const canvas = this.opts.getCanvas();
      const outgoing = canvas.edges.filter((edge) => edge.from_node === node.id);
      const pathLabels = processDistinctLabels(outgoing.map((edge) => [edge.id,
        `${targetLabels.get(edge.to_node) ?? ''}${edge.condition ? ` \u2014 ${edge.condition}` : ''}`]));
      if (kind === 'InclusiveGateway' && outgoing.length < 2) {
        fields += `<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.or_join_hint'))}</p>`;
      } else fields += `<tf-select data-process="defaultFlowId" wrap-selected label="${escapeAttr(I18n.t('bpmn.default_path'))}" value="${escapeAttr(config.defaultFlowId || '')}" ${disabled}>
        <option value="">${escapeHtml(I18n.t('bpmn.no_default'))}</option>
        ${outgoing.map((edge) => `<option value="${escapeAttr(edge.id)}">${escapeHtml(pathLabels.get(edge.id))}</option>`).join('')}</tf-select><p class="fb-field-hint">${escapeHtml(I18n.t(kind === 'InclusiveGateway' ? 'bpmn.or_hint' : 'bpmn.xor_hint'))}</p>`;
    } else {
      fields += `<p class="fb-field-hint">${escapeHtml(getNodeName(node.type))}: ${escapeHtml(I18n.t(`bpmn.node_${node.type.slice(5)}_hint`))}</p>`;
    }
    if (kind !== 'ServiceTask') fields += this._renderActivityIo(node, kind, disabled);
    let repeatHtml = '';
    if (['UserTask', 'ServiceTask', 'ScriptTask', 'ManualTask', 'SendTask', 'ReceiveTask', 'SubProcess', 'CallActivity'].includes(kind)) {
      const repeat = node.repeat;
      const mode = repeat?.MultiInstance
        ? `mi_${repeat.MultiInstance.mode.toLowerCase()}` : repeat?.StructuredLoop ? 'loop' : 'off';
      const output = repeat?.MultiInstance?.outputCollectionVariable
        ?? repeat?.StructuredLoop?.outputCollectionVariable ?? '';
      const variables = Object.keys(processBody(model, this.opts.getCanvas().processPath).variables);
      repeatHtml += `<section class="fb-repeat-fields" data-repeat-fields>
        <tf-select data-process="repeatMode" label="${escapeAttr(I18n.t('bpmn.repeat_mode'))}" value="${mode}" ${disabled}>
          ${['off', 'mi_sequential', 'mi_parallel', 'loop'].map((value) => `<option value="${value}">${escapeHtml(I18n.t(`bpmn.repeat_${value}`))}</option>`).join('')}
        </tf-select>`;
      if (repeat) {
        repeatHtml += `<tf-select data-process="repeatOutput" wrap-selected label="${escapeAttr(I18n.t('bpmn.repeat_output'))}" value="${escapeAttr(output)}" ${disabled}>
          <option value="">${escapeHtml(I18n.t('bpmn.repeat_choose_output'))}</option>
          ${variables.map((name) => `<option value="${escapeAttr(name)}">${escapeHtml(name)}</option>`).join('')}
        </tf-select>${output ? '' : `<tf-alert tone="warning" data-repeat-warning message="${escapeAttr(I18n.t(variables.length ? 'bpmn.repeat_output_choose_or_declare' : 'bpmn.repeat_output_declare', { node: targetLabels.get(node.id) ?? getNodeName(node.type) }))}"></tf-alert>
          ${this.readOnly ? '' : `<tf-input data-repeat-new-output label="${escapeAttr(I18n.t('bpmn.repeat_output_new'))}" value="${variables.includes('results') ? '' : 'results'}"></tf-input>
          <tf-button variant="secondary" data-repeat-declare-output>${escapeHtml(I18n.t('bpmn.repeat_output_declare_use'))}</tf-button>`}`}`;
      }
      if (repeat?.MultiInstance) {
        const repeatInput = repeat.MultiInstance.input;
        const source = repeatInput.Cardinality ? 'cardinality' : 'collection';
        repeatHtml += `<tf-select data-process="repeatInputMode" label="${escapeAttr(I18n.t('bpmn.repeat_input'))}" value="${source}" ${disabled}>
          <option value="cardinality">${escapeHtml(I18n.t('bpmn.repeat_cardinality'))}</option>
          <option value="collection">${escapeHtml(I18n.t('bpmn.repeat_collection'))}</option>
        </tf-select>${source === 'cardinality'
    ? input('repeatCount', 'repeat_count', repeatInput.Cardinality.count, 'type="number" min="0" max="16" step="1"')
    : textarea('repeatCollection', 'repeat_collection_expression', repeatInput.CollectionExpression.expression, 4)}`;
      } else if (repeat?.StructuredLoop) {
        repeatHtml += `${textarea('repeatCondition', 'repeat_condition', repeat.StructuredLoop.condition, 4)}
          <tf-toggle data-process="repeatTestBefore" label="${escapeAttr(I18n.t('bpmn.repeat_test_before'))}" ${repeat.StructuredLoop.testBefore ? 'checked' : ''} ${disabled}></tf-toggle>
          ${input('repeatMaximum', 'repeat_maximum', repeat.StructuredLoop.maxIterations, 'type="number" min="1" max="32" step="1"')}`;
      }
      const repeatMeaning = ({ ManualTask: 'manual', SendTask: 'send', ReceiveTask: 'receive',
        SubProcess: 'subprocess', CallActivity: 'call' })[kind];
      const repeatHint = kind === 'ScriptTask' ? (mode === 'loop' ? 'repeat_script_loop_meaning' : 'repeat_script_mi_meaning')
        : repeatMeaning ? `repeat_${repeatMeaning}_meaning` : 'repeat_hint';
      repeatHtml += `<p class="fb-field-hint">${escapeHtml(I18n.t(`bpmn.${repeatHint}`))}</p></section>`;
    }
    const canvas = this.opts.getCanvas();
    const outgoing = canvas.edges.filter((edge) => edge.from_node === node.id);
    let sequenceHtml = '';
    const sequenceLabels = processDistinctLabels(outgoing.map((edge) => [edge.id, targetLabels.get(edge.to_node) ?? '']));
    if (outgoing.length) sequenceHtml += `<tf-select data-process="editSequence" label="${escapeAttr(I18n.t('bpmn.edit_sequence'))}"><option value="">${escapeHtml(I18n.t('bpmn.choose_sequence'))}</option>${outgoing.map((edge) => `<option value="${escapeAttr(edge.id)}">${escapeHtml(sequenceLabels.get(edge.id))}</option>`).join('')}</tf-select>`;
    if (!['End', 'ErrorEnd', 'TerminateEnd'].includes(kind) && !this.readOnly) sequenceHtml += `<div class="fb-process-connect"><tf-select data-connect label="${escapeAttr(I18n.t('bpmn.connect_to'))}"><option value="">${escapeHtml(I18n.t('bpmn.choose_element'))}</option>${canvas.nodes.filter((target) => target.id !== node.id && !['bpmn_start', 'bpmn_timer_start', 'bpmn_message_start'].includes(target.type) && !processBoundaryKind(target.type)).map((target) => `<option value="${escapeAttr(target.id)}">${escapeHtml(targetLabels.get(target.id))}</option>`).join('')}</tf-select><tf-button variant="secondary" data-connect-add disabled>${escapeHtml(I18n.t('bpmn.add_sequence'))}</tf-button></div>`;
    const elementIdHtml = `<tf-disclosure label="${escapeAttr(I18n.t('bpmn.technical_details'))}" data-technical><tf-textarea data-process="elementId" readonly autogrow rows="2" label="${escapeAttr(I18n.t('bpmn.element_id'))}" value="${escapeAttr(node.id)}"></tf-textarea></tf-disclosure>`;
    fields += kind === 'ServiceTask'
      ? `${servicePanels}${servicePanel('advanced', repeatHtml + elementIdHtml)}${sequenceHtml}`
      : `${repeatHtml}${sequenceHtml}${elementIdHtml}`;
    this.root.innerHTML = `<div class="fb-config-header"><div class="fb-config-title-wrap"><div class="fb-config-title">${escapeHtml(getNodeDisplayTitle(node, this.template))}</div><div class="fb-config-subtitle">${escapeHtml(getNodeName(node.type))}</div></div></div>
      <div class="fb-config-body fb-process-fields">${this._attentionHtml(node)}${fields}<p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.mapping_hint'))}</p></div>
      ${this.readOnly ? '' : `<footer class="fb-config-footer"><tf-button variant="secondary" icon="copy" data-process="duplicate">${escapeHtml(I18n.t('flows_config.duplicate'))}</tf-button><tf-button variant="danger" icon="trash" data-process="delete">${escapeHtml(I18n.t('flows_config.delete'))}</tf-button></footer>`}`;
    const repeatModeChoice = this.root.querySelector('[data-process="repeatMode"]');
    if (repeatModeChoice) repeatModeChoice.setOptions(['off', 'mi_sequential', 'mi_parallel', 'loop'].map((value) => ({
      value, label: I18n.t(`bpmn.repeat_${value}`),
    })), repeatModeChoice.getAttribute('value'));
    this.root.querySelectorAll('tf-keyvalue-editor').forEach((editor) => { editor.value = config[editor.dataset.process]; });
    this.root.querySelector('[data-attention-dismiss]')?.addEventListener('click', () => {
      if (!this.readOnly) this.opts.onAttentionDismiss?.(node.id);
    });
    this._bindActivityIo(node);
    if (serviceRouting) this._bindServiceTabs(node);
    this.root.querySelector('[data-process-enter]')?.addEventListener('click', () => this.opts.onEnterProcess?.(node.id));
    const choice = this.root.querySelector('[data-process="targetDefinitionChoice"]');
    if (choice) {
      const loadTargets = this.root.querySelector('[data-load-targets]');
      const capability = this.root.querySelector('[data-target-capability]');
      const startChoice = this.root.querySelector('[data-process="targetStartChoice"]');
      const savedTarget = Object.values(node.config.target || {})[0];
      const savedDefinitionId = savedTarget?.definitionId || '';
      const rows = [{ value: '', label: I18n.t('bpmn.choose_target_definition') }];
      const names = new Map();
      let offset = 0;
      let targetStarts = [];
      const startRows = [{ value: '', label: I18n.t('bpmn.start_entry') }];
      // Two definitions with one name get a number; the id is never a label.
      const showTargets = () => {
        const labels = processDistinctLabels([...names]);
        for (const row of rows) if (labels.has(row.value)) row.label = labels.get(row.value);
        choice.setOptions(rows, choice.value || savedDefinitionId);
      };
      if (savedDefinitionId) rows.push({ value: savedDefinitionId, label: I18n.t('bpmn.call_definition_checking') });
      choice.setOptions(rows, savedDefinitionId);
      // The published version of a target says which entries and message names it
      // offers; `selected` keeps the entry the node already points at.
      const describeTarget = async (definitionId, selected) => {
        const detail = await ApiBinary.one('processDefinitionGetRequest', { definitionId });
        if (!this.root.contains(choice) || choice.value !== definitionId) return;
        names.set(definitionId, detail.definition.name);
        showTargets();
        if (!detail.definition.publishedVersion) { capability.textContent = I18n.t('bpmn.target_unpublished'); return; }
        const published = await ApiBinary.one('processVersionGetRequest', { definitionId, version: detail.definition.publishedVersion });
        if (!this.root.contains(choice) || choice.value !== definitionId) return;
        const publishedModel = published.version.model;
        targetStarts = published.startCatalog.filter((entry) => entry.trigger?.MessageStart);
        const startLabels = processStartEntryLabels(targetStarts, publishedModel);
        startRows.splice(1, startRows.length, ...targetStarts.map((entry, index) => ({ value: String(index), label: startLabels.get(index) })));
        const chosen = selected ? targetStarts.findIndex((entry) => entry.processId === selected.processId && entry.startNodeId === selected.startNodeId) : -1;
        startChoice?.setOptions(startRows, chosen < 0 ? '' : String(chosen));
        const declared = [publishedModel, ...(publishedModel.additionalProcesses || [])].flatMap((bodyModel) => bodyModel.nodes).flatMap((candidate) => {
          if (typeof candidate.kind !== 'object') return [];
          const [tag, body] = Object.entries(candidate.kind)[0];
          if (!['MessageStart', 'MessageCatch', 'ReceiveTask', 'BoundaryMessage'].includes(tag)) return [];
          return publishedModel.messages.filter((declaration) => declaration.messageId === body.messageRef).map((declaration) => declaration.name);
        });
        capability.textContent = `${I18n.t('bpmn.target_declared_names')}: ${[...new Set(declared)].join(', ') || I18n.t('bpmn.none')}`;
      };
      const explainFailure = (error) => {
        if (this.root.contains(capability)) capability.textContent = this._explain(error);
      };
      if (savedDefinitionId) {
        startChoice?.setOptions([{ value: '', label: I18n.t('bpmn.start_entry') }, ...(savedTarget.processId && savedTarget.startNodeId
          ? [{ value: '0', label: I18n.t('bpmn.call_definition_checking') }] : [])], savedTarget.processId && savedTarget.startNodeId ? '0' : '');
        describeTarget(savedDefinitionId, savedTarget).catch(explainFailure);
      }
      const loadPage = async () => {
        loadTargets?.setAttribute('disabled', '');
        try {
          const page = await ApiBinary.one('processDefinitionListRequest', { offset, limit: 100 });
          if (!this.root.contains(choice)) return;
          for (const definition of page.definitions) {
            names.set(definition.definitionId, definition.name);
            if (!rows.some((row) => row.value === definition.definitionId)) rows.push({ value: definition.definitionId, label: definition.name });
          }
          showTargets();
          offset += page.definitions.length;
          if (loadTargets) loadTargets.hidden = !page.hasMore;
        } catch (error) { explainFailure(error); }
        finally { loadTargets?.removeAttribute('disabled'); }
      };
      loadTargets?.addEventListener('click', loadPage);
      // A target is chosen from what exists, so the first page is already there
      // when the inspector opens; the button only asks for the rest.
      if (!this.readOnly) loadPage();
      choice.addEventListener('change', async () => {
        if (!choice.value || this.readOnly) return;
        const target = node.config.target;
        this.opts.onConfigChange(node.id, { target: { [Object.keys(target)[0]]: target.Start
          ? { definitionId: choice.value }
          : { ...Object.values(target)[0], definitionId: choice.value } } });
        this.root.querySelector('[data-process="targetDefinitionId"]').value = choice.value;
        startChoice?.setOptions([{ value: '', label: I18n.t('bpmn.start_entry') }], '');
        try { await describeTarget(choice.value, null); } catch (error) { explainFailure(error); }
      });
      startChoice?.addEventListener('change', () => {
        if (this.readOnly || !node.config.target?.Start) return;
        const entry = startChoice.value === '' ? null : targetStarts[Number(startChoice.value)];
        this.opts.onConfigChange(node.id, { target: { Start: { definitionId: node.config.target.Start.definitionId,
          ...(entry ? { processId: entry.processId, startNodeId: entry.startNodeId } : {}) } } });
      });
    }
    const callChoice = this.root.querySelector('[data-process="calledDefinitionChoice"]');
    if (callChoice) {
      const targetMode = this.root.querySelector('[data-process="callTargetMode"]');
      const localBodyChoice = this.root.querySelector('[data-process="localBodyChoice"]');
      localBodyChoice.setOptions([{ value: '', label: I18n.t('bpmn.call_choose_body') },
        ...[model, ...(model.additionalProcesses || [])].map((body) => ({
          value: body.processId, label: processBodyLabels(model).get(body.processId),
        }))], localBodyChoice.getAttribute('value'));
      targetMode.addEventListener('change', () => {
        if (this.readOnly) return;
        const namespaceUri = this.opts.getCanvas().processModel.targetNamespace || 'https://tentaflow.app/bpmn/1';
        const target = targetMode.value === 'local'
          ? { localBody: { namespaceUri, processId: '' } }
          : { calledDefinitionId: '', calledVersion: 0,
            calledElement: { namespaceUri: '', processId: '' } };
        this.opts.onConfigChange(node.id, target);
        this._renderProcess();
      });
      localBodyChoice.addEventListener('change', () => {
        if (this.readOnly || node.config.localBody == null) return;
        this.opts.onConfigChange(node.id, { localBody: {
          namespaceUri: this.opts.getCanvas().processModel.targetNamespace || 'https://tentaflow.app/bpmn/1',
          processId: localBodyChoice.value,
        } });
        this._renderProcess();
      });
      const versionChoice = this.root.querySelector('[data-process="calledVersionChoice"]');
      const processChoice = this.root.querySelector('[data-process="calledProcessChoice"]');
      const capability = this.root.querySelector('[data-call-capability]');
      const preview = this.root.querySelector('[data-preview-called]');
      const versionWarning = this.root.querySelector('[data-call-version-warning]');
      const syncVersionWarning = () => { versionWarning.hidden = !processNodeWarnings(node).includes('call_version'); };
      const definitions = [{ value: '', label: I18n.t('bpmn.call_choose_definition') }];
      const published = node.config.localBody ? null : node.config;
      const definitionNames = new Map();
      const targetWarning = this.root.querySelector('[data-call-target-warning]');
      // Names tell definitions apart; only two with the same name get a number.
      const showDefinitions = () => {
        const labels = processDistinctLabels([...definitionNames]);
        for (const item of definitions) if (labels.has(item.value)) item.label = labels.get(item.value);
        callChoice.setOptions(definitions, callChoice.value);
      };
      if (published?.calledDefinitionId) definitions.push({ value: published.calledDefinitionId, label: I18n.t('bpmn.call_definition_checking') });
      const versions = [{ value: '', label: I18n.t('bpmn.call_choose_version') }];
      if (published?.calledVersion) versions.push({ value: String(published.calledVersion), label: I18n.t('bpmn.version_number', { version: published.calledVersion }) });
      // The selects adopt their markup options asynchronously, so until then
      // `.value` is empty and nothing would load for the saved target.
      callChoice.setOptions(definitions, published?.calledDefinitionId || '');
      versionChoice.setOptions(versions, published?.calledVersion ? String(published.calledVersion) : '');
      // `listGeneration` follows the chosen definition: a version list still in
      // flight for it stays valid when only the version changes. `pickGeneration`
      // follows the chosen version and discards a slower answer for an earlier one.
      let definitionOffset = 0, versionOffset = 0, listGeneration = 0, pickGeneration = 0;
      const loadDefinitions = this.root.querySelector('[data-load-calls]');
      const loadVersions = this.root.querySelector('[data-load-call-versions]');
      const say = (key, params) => { if (this.root.contains(capability)) capability.textContent = I18n.t(key, params); };
      // Only a definition with a published, unarchived version can be called: a
      // draft would list a name that then has no version to choose. The edited
      // process stays when it has a published version, since calling an earlier
      // version of itself is allowed.
      const fetchDefinitions = async () => {
        loadDefinitions?.setAttribute('disabled', '');
        try {
          const response = await ApiBinary.one('processDefinitionListRequest', { offset: definitionOffset, limit: 100 });
          if (!this.root.contains(callChoice)) return;
          for (const definition of response.definitions) {
            if (definition.archived || !definition.publishedVersion) continue;
            definitionNames.set(definition.definitionId, definition.name);
            if (!definitions.some((row) => row.value === definition.definitionId)) definitions.push({ value: definition.definitionId, label: definition.name });
          }
          definitionOffset += response.definitions.length;
          showDefinitions();
          if (loadDefinitions) loadDefinitions.hidden = !response.hasMore;
          if (definitions.length === 1 && !response.hasMore && !callChoice.value) say('bpmn.call_no_published');
        } catch (error) { if (this.root.contains(capability)) capability.textContent = this._explain(error); }
        finally { loadDefinitions?.removeAttribute('disabled'); }
      };
      // The saved target is looked up by itself: it may be archived or gone, so
      // the list of callable definitions cannot name it, and a bare id is no name.
      const resolveStoredTarget = async () => {
        const definitionId = published?.calledDefinitionId;
        if (!definitionId) return;
        const stored = definitions.find((row) => row.value === definitionId);
        // The author may pick another definition while this is in flight; an
        // answer about the stored one must not touch the new choice.
        const request = listGeneration;
        const superseded = () => !this.root.contains(callChoice) || request !== listGeneration || callChoice.value !== definitionId;
        let problem = null;
        try {
          const { definition } = await ApiBinary.one('processDefinitionGetRequest', { definitionId });
          if (superseded()) return;
          definitionNames.set(definitionId, definition.name);
          if (definition.archived) problem = 'archived';
          if (published.calledVersion) {
            const response = await ApiBinary.one('processVersionGetRequest', { definitionId, version: published.calledVersion });
            if (superseded()) return;
            const labels = processBodyLabels(response.version.model);
            processChoice.setOptions([{ value: '', label: I18n.t('bpmn.call_choose_body') },
              ...[...labels].map(([value, label]) => ({ value, label }))], processChoice.value || published.calledElement?.processId || '');
          }
        } catch (error) {
          if (superseded()) return;
          if (/not found|denied/i.test(error.message)) problem = 'missing';
          else say('bpmn.call_definition_unavailable');
          if (stored) stored.label = I18n.t('bpmn.call_definition_unavailable');
        }
        if (problem === 'missing' && stored) stored.label = I18n.t('bpmn.call_definition_unavailable');
        targetWarning.hidden = !problem;
        if (problem) targetWarning.setAttribute('message', I18n.t(`bpmn.call_target_${problem}`));
        showDefinitions();
      };
      const fetchVersions = async () => {
        const definitionId = callChoice.value;
        if (!definitionId) return;
        const request = listGeneration;
        loadVersions?.setAttribute('disabled', '');
        try {
          const response = await ApiBinary.one('processVersionListRequest', { definitionId, offset: versionOffset, limit: 100 });
          if (!this.root.contains(versionChoice) || request !== listGeneration || callChoice.value !== definitionId) return;
          for (const version of response.versions) {
            const value = String(version.version);
            if (!versions.some((item) => item.value === value)) versions.push({ value,
              label: I18n.t('bpmn.version_number', { version: version.version }) });
          }
          versionOffset += response.versions.length;
          versionChoice.setOptions(versions, versionChoice.value);
          if (loadVersions) loadVersions.hidden = !response.hasMore;
          if (versions.length === 1 && !response.hasMore) say('bpmn.call_no_versions');
          else if (!versionChoice.value) say('bpmn.call_choose_version');
        } catch (error) { if (request === listGeneration && this.root.contains(capability)) capability.textContent = this._explain(error); }
        finally { loadVersions?.removeAttribute('disabled'); }
      };
      loadDefinitions?.addEventListener('click', fetchDefinitions);
      loadVersions?.addEventListener('click', fetchVersions);
      callChoice.addEventListener('change', () => {
        if (this.readOnly) return;
        listGeneration++;
        pickGeneration++;
        targetWarning.hidden = true;
        versionOffset = 0;
        versions.splice(1);
        versionChoice.setOptions(versions, '');
        processChoice.setOptions([{ value: '', label: I18n.t('bpmn.call_choose_body') }], '');
        preview.setAttribute('disabled', '');
        const calledDefinitionId = callChoice.value;
        if (loadVersions) loadVersions.hidden = true;
        this.opts.onConfigChange(node.id, { calledDefinitionId, calledVersion: 0,
          calledElement: { namespaceUri: '', processId: '' } });
        syncVersionWarning();
        this.root.querySelector('[data-process="calledElement"]').value = '';
        capability.textContent = calledDefinitionId ? I18n.t('bpmn.call_choose_version') : I18n.t('bpmn.call_exact_hint');
        fetchVersions();
      });
      // The lists fill themselves: a published target is chosen from what exists,
      // so nothing waits behind a "Load" button.
      if (!this.readOnly && !node.config.localBody) {
        fetchDefinitions();
        if (callChoice.value || published?.calledDefinitionId) fetchVersions();
      }
      if (published?.calledDefinitionId) resolveStoredTarget();
      versionChoice.addEventListener('change', async () => {
        if (this.readOnly) return;
        if (!versionChoice.value) {
          pickGeneration++;
          preview.setAttribute('disabled', '');
          processChoice.setOptions([{ value: '', label: I18n.t('bpmn.call_choose_body') }], '');
          this.opts.onConfigChange(node.id, { calledDefinitionId: callChoice.value,
            calledVersion: 0, calledElement: { namespaceUri: '', processId: '' } });
          syncVersionWarning();
          this.root.querySelector('[data-process="calledElement"]').value = '';
          capability.textContent = I18n.t('bpmn.call_choose_version');
          return;
        }
        if (!callChoice.value) return;
        const request = ++pickGeneration;
        const definitionId = callChoice.value, version = Number(versionChoice.value);
        preview.setAttribute('disabled', '');
        try {
          const response = await ApiBinary.one('processVersionGetRequest', { definitionId, version });
          if (!this.root.contains(versionChoice) || request !== pickGeneration || callChoice.value !== definitionId || Number(versionChoice.value) !== version) return;
          const calledElement = { namespaceUri: response.version.model.targetNamespace || 'https://tentaflow.app/bpmn/1', processId: '' };
          processChoice.setOptions([{ value: '', label: I18n.t('bpmn.call_choose_body') },
            ...[...processBodyLabels(response.version.model)].map(([value, label]) => ({ value, label }))], '');
          this.opts.onConfigChange(node.id, { calledDefinitionId: definitionId,
            calledVersion: version, calledElement });
          syncVersionWarning();
          this.root.querySelector('[data-process="calledElement"]').value = '';
          capability.textContent = I18n.t('bpmn.call_choose_body');
        } catch (error) { if (request === pickGeneration && this.root.contains(capability)) capability.textContent = this._explain(error); }
      });
      processChoice.addEventListener('change', () => {
        if (this.readOnly || !processChoice.value || !versionChoice.value || !callChoice.value) return;
        const definitionId = callChoice.value, version = Number(versionChoice.value);
        const calledElement = { namespaceUri: node.config.calledElement?.namespaceUri || '',
          processId: processChoice.value };
        this.opts.onConfigChange(node.id, { calledDefinitionId: definitionId,
          calledVersion: version, calledElement });
        this.root.querySelector('[data-process="calledElement"]').value = `${calledElement.namespaceUri} · ${calledElement.processId}`;
        capability.textContent = I18n.t('bpmn.call_exact_target', { version });
        preview.removeAttribute('disabled');
      });
      preview.addEventListener('click', async () => {
        const { calledDefinitionId, calledVersion } = node.config;
        const processId = node.config.calledElement?.processId;
        if (!calledDefinitionId || !calledVersion || !processId) return;
        try {
          const response = await ApiBinary.one('processVersionGetRequest', { definitionId: calledDefinitionId, version: calledVersion });
          if (this.root.contains(preview)) openProcessCallPreview(response.version, processId);
        } catch (error) { if (this.root.contains(capability)) capability.textContent = this._explain(error); }
      });
    }
    const picker = this.root.querySelector('tf-person-picker');
    if (picker) {
      picker.items = this.opts.processOptions.assignees.map((user) => ({ id: user.userId, name: user.displayName }));
      picker.value = config.assigneeUserId || '';
      this.root.querySelector('[data-initiator]')?.addEventListener('click', () => {
        this.opts.onConfigChange(node.id, { assigneeUserId: null });
        picker.value = null;
        this.root.querySelector('[data-assignee-hint]').textContent = I18n.t(kind === 'ManualTask'
          ? 'bpmn.manual_initiator_hint' : 'bpmn.initiator');
      });
    }
    this.root.querySelector('[data-repeat-declare-output]')?.addEventListener('click', () => this._declareRepeatOutput());
    this.root.querySelector('[data-repeat-new-output]')?.addEventListener('input', (event) => event.currentTarget.removeAttribute('error'));
    this.root.querySelector('[data-process="verifyCriteria"]')?.addEventListener('input', (event) => this._syncCriteriaCounter(event.currentTarget));
    this.root.querySelector('.fb-process-fields').addEventListener('change', (event) => {
      const control = event.target.closest('[data-process]');
      if (!control || control !== event.target || !this.root.contains(control)) return;
      const key = control.dataset.process;
      if (key === 'editSequence') { canvas.selectEdge(control.value); return; }
      if (this.readOnly) return;
      if (RETRY_POLICY_KEYS.includes(key)) { this._changeRetry(node, key, control); return; }
      if (key === 'callTargetMode' || key === 'localBodyChoice'
        || key === 'calledDefinitionChoice' || key === 'calledVersionChoice' || key === 'calledProcessChoice'
        || key === 'calledElement') return;
      if (node.config.implementation?.Unbound && this._pendingImplementation(node, key, control)) return;
      if (key === 'name') {
        this.opts.onLabelChange(node.id, control.value);
        this.root.querySelector('.fb-config-title').textContent = getNodeDisplayTitle(node, this.template);
      }
      else if (key === 'cancelActivity') {
        this.opts.onConfigChange(node.id, { cancelActivity: event.detail?.checked ?? control.checked });
      } else if (key === 'attachedToId') {
        this.opts.onConfigChange(node.id, { attachedToId: control.value || (kind === 'BoundaryTimer' ? null : '') });
        const selected = canvas.nodes.find((candidate) => candidate.id === control.value);
        this.root.querySelector('[data-boundary-target]').textContent = selected
          ? targetLabels.get(selected.id) : I18n.t('bpmn.boundary_required');
      } else if (key === 'verification') {
        const mode = control.value;
        // What was typed for a mode survives a visit to another one within this session.
        const previous = node.config.verification;
        const previousMode = processVerificationMode(previous);
        this.verificationDrafts ??= new Map();
        const drafts = this.verificationDrafts.get(node.id) ?? {};
        if (previousMode !== 'Human') drafts[previousMode] = previous[previousMode];
        this.verificationDrafts.set(node.id, drafts);
        this.opts.onConfigChange(node.id, { verification: processVerificationFor(mode, drafts[mode] ? { [mode]: drafts[mode] } : previous) });
        this._renderProcess();
        this.root.querySelector('[data-process="verification"]')?.focus();
      } else if (['verifyFlowId', 'verifyAgentId', 'verifyCriteria', 'verifyOnFailure'].includes(key)) {
        const mode = processVerificationMode(node.config.verification);
        const current = node.config.verification[mode] ?? {};
        const field = { verifyFlowId: 'flowId', verifyAgentId: 'agentId', verifyCriteria: 'criteria', verifyOnFailure: 'onFailure' }[key];
        this.opts.onConfigChange(node.id, { verification: { [mode]: { ...current, [field]: control.value } } });
      } else if (key === 'repeatMode' || key === 'repeatInputMode') {
        const current = node.repeat;
        const currentMode = current?.MultiInstance
          ? `mi_${current.MultiInstance.mode.toLowerCase()}` : current?.StructuredLoop ? 'loop' : 'off';
        if (key === 'repeatMode' && control.value === currentMode) return;
        if (key === 'repeatInputMode'
          && control.value === (current?.MultiInstance?.input?.Cardinality ? 'cardinality' : 'collection')) return;
        const outputCollectionVariable = current?.MultiInstance?.outputCollectionVariable
          ?? current?.StructuredLoop?.outputCollectionVariable ?? '';
        let next = null;
        if (key === 'repeatInputMode') {
          const prior = current.MultiInstance;
          next = { MultiInstance: { ...prior, input: control.value === 'cardinality'
            ? { Cardinality: { count: 1 } } : { CollectionExpression: { expression: '' } } } };
        } else if (control.value === 'loop') {
          next = { StructuredLoop: { condition: '', testBefore: false, maxIterations: 1, outputCollectionVariable } };
        } else if (control.value.startsWith('mi_')) {
          next = { MultiInstance: { mode: control.value === 'mi_sequential' ? 'Sequential' : 'Parallel',
            input: current?.MultiInstance?.input ?? { Cardinality: { count: 1 } }, outputCollectionVariable } };
        }
        this.opts.onConfigChange(node.id, { repeat: next });
        this._renderProcess();
        this.root.querySelector(`[data-process="${key}"]`)?.focus();
      } else if (key.startsWith('repeat')) {
        const next = structuredClone(node.repeat);
        if ((key === 'repeatCount' || key === 'repeatMaximum') && control.value.trim() === '') {
          control.value = String(key === 'repeatCount'
            ? next.MultiInstance.input.Cardinality.count : next.StructuredLoop.maxIterations);
          return;
        }
        if (key === 'repeatOutput') (next.MultiInstance ?? next.StructuredLoop).outputCollectionVariable = control.value;
        else if (key === 'repeatCount') next.MultiInstance.input.Cardinality.count = Number(control.value);
        else if (key === 'repeatCollection') next.MultiInstance.input.CollectionExpression.expression = control.value;
        else if (key === 'repeatCondition') next.StructuredLoop.condition = control.value;
        else if (key === 'repeatMaximum') next.StructuredLoop.maxIterations = Number(control.value);
        else if (key === 'repeatTestBefore') next.StructuredLoop.testBefore = event.detail?.checked ?? control.checked;
        this.opts.onConfigChange(node.id, { repeat: next });
      } else if (key === 'timerType') {
        const values = { Date: { at: '' }, Duration: { seconds: 60 }, Cycle: { seconds: 300, totalFirings: null }, Daily: { hour: 9, minute: 0, totalFirings: null }, WorkingDuration: { seconds: 3600 } };
        this.opts.onConfigChange(node.id, { timer: { [control.value]: values[control.value] } });
        this._renderProcess();
        this.root.querySelector('[data-process="timerType"]').focus();
      } else if (key.startsWith('timer')) {
        const timerKind = Object.keys(node.config.timer)[0];
        const field = { timerAt: 'at', timerSeconds: 'seconds', timerHour: 'hour', timerMinute: 'minute', timerTotal: 'totalFirings' }[key];
        const value = key === 'timerAt' ? control.value : (control.value.trim() === '' ? null : Number(control.value));
        this.opts.onConfigChange(node.id, { timer: { [timerKind]: { ...node.config.timer[timerKind], [field]: value } } });
        if (key === 'timerAt') this.root.querySelector('[data-timer-literal]').textContent = control.value;
      } else if (key === 'expression') this.opts.onConfigChange(node.id, { verification: { Condition: { expression: control.value } } });
      else if (['linkDefinitionId', 'linkName', 'linkTargetRef', 'linkSourceRefs'].includes(key)) {
        const field = { linkDefinitionId: 'id', linkName: 'name', linkTargetRef: 'targetRef', linkSourceRefs: 'sourceRefs' }[key];
        const value = key === 'linkSourceRefs' ? control.value.split(/\r?\n/).map((part) => part.trim()).filter(Boolean)
          : key === 'linkTargetRef' ? control.value || null : control.value;
        this.opts.onConfigChange(node.id, { definition: { ...node.config.definition, [field]: value } });
      }
      else if (key === 'targetType') {
        const target = node.config.target;
        this.opts.onConfigChange(node.id, { target: { [control.value]: control.value === 'Start'
          ? { definitionId: Object.values(target)[0].definitionId }
          : { definitionId: Object.values(target)[0].definitionId, instanceIdExpression: null, subscriptionIdExpression: null } } });
        this._renderProcess();
      } else if (['targetDefinitionId', 'instanceIdExpression', 'subscriptionIdExpression'].includes(key)) {
        const target = node.config.target;
        const targetKind = Object.keys(target)[0];
        const field = key === 'targetDefinitionId' ? 'definitionId' : key;
        const updated = field === 'definitionId' && targetKind === 'Start'
          ? { definitionId: control.value }
          : { ...target[targetKind], [field]: field === 'definitionId' ? control.value : control.value || null };
        this.opts.onConfigChange(node.id, { target: { [targetKind]: updated } });
      } else if (key === 'targetDefinitionChoice' || key === 'targetStartChoice') {
        return;
      } else if (key === 'implementation') {
        // A Flow task never carries the field on the wire; 'Flow' is how the form says "back to default".
        const firstBlock = (this.opts.processOptions.serviceBlocks || [])[0];
        const firstAgent = (this.opts.processOptions.serviceAgents || [])[0];
        if (control.value === 'block' && !firstBlock) return;
        if (control.value === 'agent' && (node.config.implementation?.Agent || !firstAgent)) return;
        const next = control.value === 'agent'
          ? processAgentPreset(firstAgent)
          : control.value === 'tool'
            ? { flowId: '', implementation: { AddonTool: { addonId: '', toolName: '' } } }
            : control.value === 'block'
              ? { flowId: '', implementation: { Block: { nodeType: firstBlock.nodeType, config: processBlockTemplate(firstBlock) } },
                inputMapping: { ...node.config.inputMapping, payload: node.config.inputMapping?.payload ?? 'vars.text' } }
              : { implementation: 'Flow' };
        // Only an agent may work longer than ten minutes.
        if (node.config.implementation?.Agent && node.config.timeoutSeconds > 600) {
          next.timeoutSeconds = 600;
          const text = I18n.t('bpmn.timeout_reduced', { was: node.config.timeoutSeconds, max: 600 });
          this.reduction = { nodeId: node.id, timeout: text };
          toast(text, 'info');
        }
        for (const field of ['agentIterations', 'agentSchema']) this._clearDraft(node, field);
        this.opts.onConfigChange(node.id, next);
        this._renderProcess();
      } else if (key === 'agentId' || key === 'agentGoal' || key === 'agentIterations') {
        const current = node.config.implementation.Agent;
        const chosenId = key === 'agentId' ? control.value : current.agentId;
        const limit = processAgentIterationLimit((this.opts.processOptions.serviceAgents || []).find((agent) => agent.agentId === chosenId), current.maxIterations);
        const next = { ...current };
        if (key === 'agentIterations') {
          // An empty field reads as 0 and a typed number ignores the input's own
          // bounds, so neither may reach the model unchecked.
          const text = String(control.value ?? '').trim();
          const count = Number(text);
          const hint = this.root.querySelector('[data-agent-iterations-hint]');
          if (!text || !Number.isInteger(count) || count < 1) {
            const draft = { text, errorKey: 'bpmn.agent_iterations_invalid', errorParams: { max: limit } };
            this._setDraft(node, 'agentIterations', draft);
            control.setAttribute('error', this._draftText(draft));
            // A hint about a value the field no longer holds would mislead.
            this.reduction = null;
            if (hint) hint.textContent = I18n.t(this._iterationsHintKey(chosenId), { max: limit });
            return;
          }
          this._clearDraft(node, 'agentIterations');
          control.removeAttribute('error');
          next.maxIterations = Math.min(count, limit);
          this.reduction = null;
          if (hint) hint.textContent = I18n.t(next.maxIterations !== count ? 'bpmn.agent_iterations_clamped' : this._iterationsHintKey(chosenId), { max: limit, entered: count });
          if (next.maxIterations !== count) {
            control.value = String(next.maxIterations);
            toast(I18n.t('bpmn.agent_iterations_clamped', { max: limit }), 'info');
          }
        } else if (key === 'agentGoal') {
          next.goalExpression = control.value;
        } else {
          next.agentId = control.value;
          // A step may not ask for more iterations than its agent allows.
          next.maxIterations = Math.min(next.maxIterations, limit);
          this.reduction = null;
          if (next.maxIterations < current.maxIterations) {
            const text = I18n.t('bpmn.agent_iterations_reduced', { was: current.maxIterations, max: next.maxIterations });
            this.reduction = { nodeId: node.id, iterations: text };
            toast(text, 'info');
          }
          this._clearDraft(node, 'agentIterations');
        }
        this.opts.onConfigChange(node.id, { implementation: { Agent: next } });
        if (key === 'agentId') this._renderProcess();
      } else if (key === 'agentTools') {
        const allowedTools = [...new Set(control.value.split(/\r?\n/).map((tool) => tool.trim()).filter(Boolean))];
        this.opts.onConfigChange(node.id, { implementation: { Agent: {
          ...node.config.implementation.Agent, allowedTools } } });
        // What the field shows is what is stored: no duplicate or padded line survives the edit.
        control.value = allowedTools.join('\n');
      } else if (key === 'agentSchema') {
        let parsed = null;
        const text = control.value.trim();
        if (text) { try { parsed = JSON.parse(text); } catch { parsed = undefined; } }
        const valid = parsed === null ? !text : parsed !== undefined && typeof parsed === 'object' && !Array.isArray(parsed);
        if (valid) {
          this._clearDraft(node, 'agentSchema');
          control.removeAttribute('error');
          this.opts.onConfigChange(node.id, { implementation: { Agent: {
            ...node.config.implementation.Agent, outputSchema: parsed } } });
        } else {
          // The stored schema stays what the model holds; the field keeps the
          // text and its error until the author fixes it or the node changes.
          const draft = { text: control.value, errorKey: 'bpmn.agent_output_schema_invalid' };
          this._setDraft(node, 'agentSchema', draft);
          control.setAttribute('error', this._draftText(draft));
        }
      } else if (key === 'blockType') {
        const chosen = (this.opts.processOptions.serviceBlocks || []).find((block) => block.nodeType === control.value);
        this.opts.onConfigChange(node.id, { implementation: { Block: {
          nodeType: control.value, config: processBlockTemplate(chosen) } } });
        this._renderProcess();
      } else if (key === 'blockConfig') {
        let parsed = null;
        try { parsed = JSON.parse(control.value); } catch { /* reported below */ }
        const valid = parsed !== null && typeof parsed === 'object' && !Array.isArray(parsed);
        if (valid) control.removeAttribute('error');
        else control.setAttribute('error', I18n.t('bpmn.block_config_invalid'));
        if (valid) {
          this.opts.onConfigChange(node.id, { implementation: { Block: {
            ...node.config.implementation.Block, config: parsed } } });
          const warning = this.root.querySelector('[data-service-warning="empty_setting"]');
          const blocks = this.opts.processOptions.serviceBlocks;
          if (warning) {
            warning.hidden = !processNodeWarnings(node, blocks).includes('empty_setting');
            warning.setAttribute('message', processWarningText(node, 'empty_setting', blocks));
          }
        }
      } else if (key === 'addonId' || key === 'toolName') {
        this.opts.onConfigChange(node.id, { implementation: { AddonTool: {
          ...node.config.implementation.AddonTool, [key]: control.value } } });
      } else if (key === 'errorRef' || key === 'escalationRef') {
        // A handler named by its code follows the code; a name the author wrote stays.
        const list = key === 'errorRef' ? model.errors : model.escalations;
        const codeOf = (ref) => (ref ? (list || []).find((entry) => entry[key === 'errorRef' ? 'errorId' : 'escalationId'] === ref)?.[key === 'errorRef' ? 'errorCode' : 'escalationCode'] : null);
        const previous = processHandlerName(node.type, codeOf(node.config[key]) ?? null);
        this.opts.onConfigChange(node.id, { [key]: control.value || null });
        if (node.label === previous) this.opts.onLabelChange(node.id, processHandlerName(node.type, codeOf(control.value) ?? null));
      } else if (key === 'resultExpression') this.opts.onConfigChange(node.id, { [key]: control.value || null });
      else if (key !== 'elementId') {
        if (key === 'defaultFlowId' && kind === 'InclusiveGateway' && control.value) this.opts.onEdgeChange(control.value, { condition: null });
        this.opts.onConfigChange(node.id, { [key]: key === 'timeoutSeconds' || key === 'ttlSeconds' ? Number(control.value) : (control.value || (key === 'assigneeUserId' || key === 'defaultFlowId' ? null : '')) });
        if (key === 'timeoutSeconds') {
          if (this.reduction?.nodeId === node.id) this.reduction = { ...this.reduction, timeout: null };
          const hint = this.root.querySelector('[data-timeout-hint]');
          if (hint) hint.textContent = I18n.t(node.config.implementation?.Agent ? 'bpmn.timeout_agent_hint' : 'bpmn.timeout_hint');
          const ceiling = processTimeoutProblem({ ...node.config, timeoutSeconds: Number(control.value) });
          if (ceiling) control.setAttribute('error', I18n.t('bpmn.timeout_invalid', { max: ceiling }));
          else control.removeAttribute('error');
        }
      }
      if (serviceRouting && ['resultExpression', 'verification', 'expression', 'timeoutSeconds', 'verifyFlowId', 'verifyAgentId', 'verifyCriteria', 'verifyOnFailure'].includes(key)) this._renderRouting(node);
      if (key === 'assigneeUserId') this.root.querySelector('[data-assignee-hint]').textContent = I18n.t(kind === 'ManualTask'
        ? (control.value ? 'bpmn.manual_assignee_hint' : 'bpmn.manual_initiator_hint')
        : (control.value ? 'bpmn.assignee_hint' : 'bpmn.initiator'));
    });
    const connect = this.root.querySelector('[data-connect]');
    const add = this.root.querySelector('[data-connect-add]');
    connect?.addEventListener('change', (event) => {
      if (event.target !== connect) return;
      add.toggleAttribute('disabled', !connect.value);
    });
    add?.addEventListener('click', () => {
      if (!canvas.connectNodes(node.id, connect.value)) return;
      this._renderProcess();
    });
    this.root.querySelector('[data-process="delete"]')?.addEventListener('click', () => { this.opts.onDelete(node.id); this.renderEmpty(); });
    this.root.querySelector('[data-process="duplicate"]')?.addEventListener('click', () => this.opts.onDuplicate(node.id));
  }

  // The retry policy of a Service task, in the Timing tab: nothing is hidden, the
  // detail fields only appear once there is a policy to describe. An agent step may
  // have one too, with a note that every repeat runs the whole agent again.
  _retryPolicyHtml(config, input, disabled, agentStep = false) {
    const retry = config.retry ?? null;
    const grown = retry?.backoff?.Exponential;
    const problems = processRetryProblems(retry);
    const error = (key, text) => (problems[key] ? `error="${escapeAttr(I18n.t(text, problems[key]))}"` : '');
    return `<section class="fb-process-retry" data-retry-policy>
      <h4>${escapeHtml(I18n.t('bpmn.retry_policy_title'))}</h4>
      ${input('retryAttempts', 'retry_attempts', retry?.maxAttempts ?? 0, `type="number" min="0" max="${PROCESS_RETRY_MAX_ATTEMPTS}" step="1" ${error('retryAttempts', 'bpmn.retry_attempts_invalid')}`)}
      <div data-retry-detail ${retry ? '' : 'hidden'}>
        ${input('retryDelaySeconds', 'retry_delay', retry?.delaySeconds ?? '', `type="number" min="1" max="86400" step="1" ${error('retryDelaySeconds', 'bpmn.retry_delay_invalid')}`)}
        <tf-segmented data-process="retryBackoff" size="sm" label="${escapeAttr(I18n.t('bpmn.retry_backoff'))}" value="${processRetryMode(retry)}" ${disabled}>
          <option value="Fixed">${escapeHtml(I18n.t('bpmn.retry_backoff_fixed'))}</option>
          <option value="Exponential">${escapeHtml(I18n.t('bpmn.retry_backoff_exponential'))}</option>
        </tf-segmented>
        <div data-retry-growing ${grown ? '' : 'hidden'}>
          ${input('retryFactorPercent', 'retry_factor', grown?.factorPercent ?? '', `type="number" min="101" max="1000" step="1" ${error('retryFactorPercent', 'bpmn.retry_factor_invalid')}`)}
          ${input('retryMaxDelaySeconds', 'retry_max_delay', grown?.maxDelaySeconds ?? '', `type="number" min="1" max="86400" step="1" ${error('retryMaxDelaySeconds', 'bpmn.retry_max_delay_invalid')}`)}
        </div>
      </div>
      <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.retry_policy_hint'))}</p>
      ${agentStep ? `<p class="fb-field-hint" data-retry-agent-cost>${escapeHtml(I18n.t('bpmn.retry_agent_cost_hint'))}</p>` : ''}
    </section>`;
  }

  // Applies one field of the retry section to the node and brings the other
  // controls in line (values the section chose, errors, which fields show).
  _changeRetry(node, key, control) {
    const next = processRetryChange(node.config.retry ?? null, key, control.value);
    this.opts.onConfigChange(node.id, { retry: next });
    const problems = processRetryProblems(next);
    const grown = next?.backoff?.Exponential;
    const shown = { retryAttempts: next?.maxAttempts ?? 0, retryDelaySeconds: next?.delaySeconds ?? '',
      retryFactorPercent: grown?.factorPercent ?? '', retryMaxDelaySeconds: grown?.maxDelaySeconds ?? '' };
    const messages = { retryAttempts: 'bpmn.retry_attempts_invalid', retryDelaySeconds: 'bpmn.retry_delay_invalid',
      retryFactorPercent: 'bpmn.retry_factor_invalid', retryMaxDelaySeconds: 'bpmn.retry_max_delay_invalid' };
    for (const [field, value] of Object.entries(shown)) {
      const target = this.root.querySelector(`[data-process="${field}"]`);
      if (!target) continue;
      if (field !== key && String(target.value) !== String(value)) target.value = String(value);
      if (problems[field]) target.setAttribute('error', I18n.t(messages[field], problems[field]));
      else target.removeAttribute('error');
    }
    this.root.querySelector('[data-process="retryBackoff"]').value = processRetryMode(next);
    this.root.querySelector('[data-retry-detail]').hidden = !next;
    this.root.querySelector('[data-retry-growing]').hidden = !grown;
  }

  _bindServiceTabs(node) {
    const tabs = this.root.querySelector('[data-service-tabs]');
    tabs.addEventListener('change', (event) => {
      if (event.target !== tabs) return;
      this.processTab = event.detail.value;
      this.root.querySelectorAll('[data-service-panel]').forEach((panel) => {
        panel.hidden = panel.dataset.servicePanel !== this.processTab;
      });
      if (this.processTab === 'result') this._renderRouting(node);
    });
    this._renderRouting(node);
  }

  // The criteria limit is in bytes, which no length attribute counts: the
  // counter and the field's error follow what is typed.
  _syncCriteriaCounter(control) {
    const used = processCriteriaBytes(control.value);
    const counter = this.root.querySelector('[data-criteria-counter]');
    if (counter) counter.textContent = I18n.t('bpmn.verification_criteria_counter', { used, max: CRITIC_CRITERIA_MAX_BYTES });
    if (used > CRITIC_CRITERIA_MAX_BYTES) control.setAttribute('error', I18n.t('bpmn.verification_criteria_over_field', { max: CRITIC_CRITERIA_MAX_BYTES }));
    else control.removeAttribute('error');
  }

  // The canvas changed while the inspector stays on the same task (an edge was
  // drawn from one of its handlers, a handler was renamed or deleted).
  refreshRouting() {
    const node = this.node;
    if (!node || node.type !== 'bpmn_service_task' || !this.root.querySelector('[data-routing-view]')) return;
    if (!this.opts.getCanvas().nodes.some((candidate) => candidate.id === node.id)) return;
    this._renderRouting(node);
  }

  // The "what happens" table is derived from the live graph on every call, so
  // a boundary event added or removed elsewhere is never shown stale.
  _renderRouting(node) {
    const host = this.root.querySelector('[data-routing-view]');
    if (!host) return;
    const focused = host.contains(document.activeElement)
      ? document.activeElement.closest('[data-routing-add]')?.dataset.routingAdd : null;
    const routing = processResultRouting(this.opts.getCanvas(), node.id);
    const name = (entry) => entry.name || entry.label || getNodeName(entry.type);
    const targets = (list) => (list.length ? list.map(name).join(', ') : I18n.t('bpmn.routing_no_flow'));
    const timerText = (timer) => {
      const [kind] = Object.keys(timer || {});
      const value = timer?.[kind];
      if (kind === 'Duration') return I18n.t('bpmn.routing_timer_seconds', { seconds: value.seconds });
      if (kind === 'WorkingDuration') return I18n.t('bpmn.routing_timer_working', { seconds: value.seconds });
      if (kind === 'Date') return value.at || I18n.t('bpmn.routing_timer_unset');
      return kind ? I18n.t(`bpmn.timer_type_${kind.toLowerCase()}`) : I18n.t('bpmn.routing_timer_unset');
    };
    // A code such as EXTERNAL_OUTCOME_UNCERTAIN may only wrap after an underscore;
    // without these break points a narrow cell cuts it in the middle of a word.
    const breakable = (text) => escapeHtml(text).replace(/\w+(?:_\w+)+/g, (code) => code.replaceAll('_', '_<wbr>'));
    const rowTexts = (row) => {
      const keys = processRoutingTextKeys(row, routing.verification);
      const params = {
        targets: targets(row.targets || []), code: row.code, reason: row.reason, seconds: row.seconds,
        name: row.boundary ? name(row.boundary) : row.parent?.name ?? '', scope: row.parent?.scope ?? '',
        when: row.timer ? timerText(row.timer) : '',
      };
      const outcome = I18n.t(keys.outcome, params);
      const route = I18n.t(keys.route, params);
      return { outcome, route, outcomeHtml: breakable(outcome), routeHtml: breakable(route) };
    };
    const warningText = (warning) => I18n.t(`bpmn.routing_warning_${warning.key}`, { names: warning.names.join(', ') });
    const addReason = (kind) => {
      const reason = routing.add[`${kind}Reason`];
      return reason ? I18n.t(`bpmn.routing_add_reason_${kind}_${reason}`) : '';
    };
    const addButton = (kind) => {
      const reason = addReason(kind);
      return `<tf-button variant="secondary" size="sm" data-routing-add="${kind}" aria-describedby="routing-add-hint" ${reason ? `disabled title="${escapeAttr(reason)}"` : ''}>${escapeHtml(I18n.t(`bpmn.routing_add_${kind}`))}</tf-button>`;
    };
    const reasons = [...new Set(['error', 'escalation'].map(addReason).filter(Boolean))];
    // The table is the longest thing the tab holds; a short window starts it
    // folded, and what the author chose stays through every redraw.
    const open = this.routingOpen ?? window.innerHeight >= 860;
    host.innerHTML = `<tf-disclosure data-routing-disclosure label="${escapeAttr(I18n.t('bpmn.routing_title'))}" ${open ? 'open' : ''}>
      <p class="fb-field-hint">${escapeHtml(I18n.t('bpmn.routing_hint'))}</p>
      <tf-table data-routing density="compact">
        <tf-column key="outcomeHtml" renderer="html" label="${escapeAttr(I18n.t('bpmn.routing_column_outcome'))}" width="34%"></tf-column>
        <tf-column key="routeHtml" renderer="html" label="${escapeAttr(I18n.t('bpmn.routing_column_route'))}" fill></tf-column>
      </tf-table></tf-disclosure>
      <div class="fb-routing-warnings" data-routing-warnings>${routing.warnings.map((warning) => `<tf-alert tone="${warning.tone}" data-routing-warning="${warning.key}" message="${escapeAttr(warningText(warning))}"></tf-alert>`).join('')}</div>
      ${this.readOnly ? '' : `<div class="fb-routing-actions">${addButton('error')}${addButton('escalation')}</div>
      <p class="fb-field-hint" id="routing-add-hint" data-routing-add-hint>${escapeHtml([I18n.t('bpmn.routing_add_hint'), ...reasons].join(' '))}</p>`}`;
    host.querySelector('tf-table').rows = routing.rows.map(rowTexts);
    host.querySelector('tf-disclosure').addEventListener('toggle', (event) => { this.routingOpen = event.detail.open; });
    if (focused) host.querySelector(`[data-routing-add="${focused}"]:not([disabled])`)?.focus();
    host.querySelectorAll('[data-routing-add]').forEach((button) => button.addEventListener('click', () => {
      const kind = button.dataset.routingAdd;
      const next = processResultRouting(this.opts.getCanvas(), node.id).add[kind];
      if (this.readOnly || !next) return;
      this.opts.getCanvas().addBoundaryNode(node.id, kind === 'error' ? 'bpmn_boundary_error' : 'bpmn_boundary_escalation', next.ref);
      this._renderRouting(node);
    }));
  }

  _iterationsHintKey(agentId) {
    return this.opts.processOptions.serviceAgents?.some((agent) => agent.agentId === agentId) ? 'bpmn.agent_iterations_hint' : 'bpmn.agent_iterations_hint_unavailable';
  }

  renderEmpty() {
    this.node = null;
    this.root.innerHTML = `
      <div class="fb-config-empty">
        <div class="fb-config-empty-icon">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>
        </div>
        <h4>${escapeHtml(I18n.t('flows_config.empty_title'))}</h4>
        <p>${escapeHtml(I18n.t('flows_config.empty_hint'))}</p>
      </div>`;
  }

  _paramsSchema() {
    if (!this.template) return { properties: {}, required: [] };
    const raw = this.template.paramsSchema;
    if (!raw) return { properties: {}, required: [] };
    try {
      const s = typeof raw === 'string' ? JSON.parse(raw) : raw;
      return {
        properties: s.properties || {},
        required: Array.isArray(s.required) ? s.required : [],
        order: Array.isArray(s.order) ? s.order : Object.keys(s.properties || {}),
      };
    } catch (_) {
      return { properties: {}, required: [] };
    }
  }

  _render() {
    const n = this.node;
    const iconId = nodeIconId(n.type, this.template?.icon, this.template?.category);
    const varName = nodeColorVar(n.type, this.template?.category);
    const title = getNodeDisplayTitle(n, this.template);
    const subtitle = I18n.t('flows_config.subtitle', { type: n.type, id: n.id });

    this.root.innerHTML = `
      <div class="fb-config-header">
        <div class="fb-node-badge" style="--node-color: var(${varName})"><svg><use href="#i-${iconId}"/></svg></div>
        <div class="fb-config-title-wrap">
          <div class="fb-config-title">${escapeHtml(title)}</div>
          <div class="fb-config-subtitle">${escapeHtml(subtitle)}</div>
        </div>
      </div>
      <tf-tabs class="fb-config-tabs" value="${this.activeTab}" variant="underline">
        <tf-tab id="config" label="${escapeAttr(I18n.t('flows_config.tab_config'))}"></tf-tab>
        <tf-tab id="mapping" label="${escapeAttr(I18n.t('flows_config.tab_mapping'))}"></tf-tab>
        <tf-tab id="ports" label="${escapeAttr(I18n.t('flows_config.tab_ports'))}"></tf-tab>
        <tf-tab id="advanced" label="${escapeAttr(I18n.t('flows_config.tab_advanced'))}"></tf-tab>
      </tf-tabs>
      <div class="fb-config-body" data-role="body"></div>
      ${this.readOnly ? '' : `<footer class="fb-config-footer">
        <tf-button variant="secondary" size="sm" icon="copy" data-action="duplicate">${escapeHtml(I18n.t('flows_config.duplicate'))}</tf-button>
        <tf-button variant="danger" size="sm" icon="trash" data-action="delete">${escapeHtml(I18n.t('flows_config.delete'))}</tf-button>
      </footer>`}
    `;

    this.root.querySelector('tf-tabs').addEventListener('change', (event) => {
      if (event.target.tagName !== 'TF-TABS') return;
      this.activeTab = event.detail.value;
      this._renderBody();
    });

    this.root.querySelectorAll('[data-action]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const act = btn.dataset.action;
        if (act === 'delete') this.opts.onDelete?.(n.id);
        else if (act === 'duplicate') this.opts.onDuplicate?.(n.id);
      });
    });

    this._renderBody();
  }

  _renderBody() {
    const body = this.root.querySelector('[data-role="body"]');
    if (!body) return;
    if (this.activeTab === 'config') body.innerHTML = this._renderConfigTab();
    else if (this.activeTab === 'mapping') body.innerHTML = this._renderMappingTab();
    else if (this.activeTab === 'ports') body.innerHTML = this._renderPortsTab();
    else body.innerHTML = this._renderAdvancedTab();

    if (this.activeTab === 'config') this._bindConfigInputs(body);
    if (this.activeTab === 'mapping') this._bindMappingInputs(body);
    if (this.activeTab === 'advanced') this._bindAdvancedInputs(body);
    if (this.activeTab === 'ports') this._bindPortsInputs(body);
    if (this.readOnly) {
      body.querySelectorAll('input, select, textarea, button, tf-button, tf-input, tf-select, tf-textarea, tf-toggle, tf-checkbox, tf-combobox')
        .forEach((el) => el.setAttribute('disabled', ''));
    }
  }

  _bindPortsInputs(body) {
    const n = this.node;
    if (!(n.type === 'switch' || n.type === 'router')) return;
    const readCases = () => {
      const list = [];
      body.querySelectorAll('[data-bind-case]').forEach((inp) => {
        const v = (inp.value || '').trim();
        if (v) list.push(v);
      });
      return list;
    };
    body.querySelectorAll('[data-bind-case]').forEach((inp) => {
      inp.addEventListener('change', () => {
        this.opts.onConfigChange?.(n.id, { cases: readCases() });
        this._refreshPreview();
      });
    });
    const addBtn = body.querySelector('[data-action="add-case"]');
    addBtn?.addEventListener('click', () => {
      const current = readCases();
      current.push(`case_${current.length + 1}`);
      this.opts.onConfigChange?.(n.id, { cases: current });
      this._refreshPreview();
      // Re-render ports tab żeby pojawił się nowy wiersz
      this._renderBody();
    });
    body.querySelectorAll('[data-action="remove-case"]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const idx = parseInt(btn.dataset.idx, 10);
        const current = readCases();
        current.splice(idx, 1);
        this.opts.onConfigChange?.(n.id, { cases: current });
        this._refreshPreview();
        this._renderBody();
      });
    });
  }

  _renderConfigTab() {
    const n = this.node;
    const schema = this._paramsSchema();
    const props = schema.properties;
    const required = schema.required;
    const keys = schema.order && schema.order.length ? schema.order : Object.keys(props);

    const labelVal = isAutoNodeLabel(n.label, n.type, this.template?.label) ? '' : (n.label || '');
    let html = this._renderBusConsumerBanner();
    html += `
      <div class="fb-field">
        <tf-input data-bind="label" data-type="string" label="${escapeAttr(I18n.t('flows_config.name'))}" value="${escapeAttr(labelVal)}" placeholder="${escapeAttr(getNodeName(n.type, this.template?.label))}"></tf-input>
      </div>
    `;

    // Schema-driven config keys already covered by HARNESS_FIELDS are skipped
    // here so each prompt/field renders exactly once (harness fields win, they
    // carry the "empty → default" hint the backend expects).
    const harness = HARNESS_FIELDS[n.type] || [];
    const harnessKeys = new Set(harness.map((f) => f.key));

    if (n.type === 'condition') html += this._renderCondition(props);
    else for (const key of keys) {
      if (harnessKeys.has(key)) continue;
      const def = props[key];
      if (!def) continue;
      const value = n.config?.[key];
      html += this._renderField(key, this._withRealFields(key, def), value, required.includes(key));
      html += this._renderBusConsumeNote(key);
      if (FIELD_EXPRESSIONS[n.type] === key) html += this._renderMessageFields();
    }

    for (const f of harness) {
      html += this._renderHarnessField(f, n.config?.[f.key]);
    }

    // Wezly wizyjne: wybor serwisu CV (aliasu) z katalogu zamiast recznego
    // wpisywania. Renderowane tylko gdy schema nie pokrywa juz tego klucza.
    const visionField = VISION_ALIAS_FIELDS[n.type];
    if (visionField && !keys.includes(visionField.key)) {
      html += this._renderField(visionField.key, {
        type: 'string',
        title: I18n.t('flows_config.vision_alias_label'),
        description: I18n.t('flows_config.vision_alias_hint', { default: visionField.defaultAlias }),
        dynamic_enum: { source: 'cv_services' },
      }, n.config?.[visionField.key], false);
    }

    // Region-level loop config belongs to the region-ENTRY node only (target of
    // the region's loop_back edge), independent of node_type. The role is read
    // from the live graph so it tracks edits without a schema marker.
    const isRegionEntry = this.opts.getCanvas?.()?.regionRole?.(n.id) === 'entry';
    if (isRegionEntry) {
      html += `<div class="fb-field-section">${escapeHtml(I18n.t('flows_config.loop_region_section'))}</div>`;
      for (const f of LOOP_REGION_FIELDS) {
        html += this._renderHarnessField(f, n.config?.[f.key]);
      }
    }

    if (keys.length === 0 && harness.length === 0 && !visionField && !isRegionEntry) {
      html += `<div class="fb-field-hint">${escapeHtml(I18n.t('flows_config.no_params_hint'))}</div>`;
    }

    // Preview input/output
    html += `
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.preview_label'))}</label>
        <div class="fb-config-preview">${this._jsonPreview({ label: n.label, type: n.type, config: n.config })}</div>
      </div>
    `;
    return html;
  }

  // The block decides on one field or on an expression. Which one is in use is
  // told by the config itself (a written expression wins), so the choice made
  // here is kept only until the block has something to show for it, and the
  // expression put aside comes back when the author returns to it.
  _renderCondition(props) {
    const config = this.node.config || {};
    if (this._condition?.nodeId !== this.node.id) {
      this._condition = { nodeId: this.node.id, expression: opensOnExpression(config), text: config.expression || '' };
    }
    const byExpression = this._condition.expression;
    const mode = byExpression ? 'expression' : 'field';
    let html = `
      <div class="fb-field">
        <tf-segmented data-role="condition-mode" size="sm" label="${escapeAttr(I18n.t('flows_config.condition.mode'))}" value="${mode}">
          <option value="field">${escapeHtml(I18n.t('flows_config.condition.mode_field'))}</option>
          <option value="expression">${escapeHtml(I18n.t('flows_config.condition.mode_expression'))}</option>
        </tf-segmented>
      </div>`;
    if (byExpression) {
      return html + this._renderField('expression', this._withRealFields('expression', props.expression), config.expression, true)
        + this._renderMessageFields();
    }
    const operator = conditionOperator(config);
    html += `
      <div class="fb-field">
        <tf-combobox data-bind="field" data-type="string" data-role="field-options" free-input label="${escapeAttr(I18n.t(props.field.title_key))} *"
          placeholder="${escapeAttr(this._exampleField().join('.'))}" value="${escapeAttr(config.field || '')}"></tf-combobox>
      </div>
      ${this._renderMessageFields()}
      ${this._renderField('operator', props.operator, operator, true)}`;
    if (needsValue(config)) {
      html += this._renderField('value', { ...props.value, description: valueHint(config) }, config.value, Boolean(valueHint(config)));
    }
    return html;
  }

  _bindCondition(body) {
    const node = this.node;
    if (node.type !== 'condition') return;
    body.querySelector('[data-role="condition-mode"]')?.addEventListener('change', (event) => {
      const byExpression = event.detail.value === 'expression';
      if (byExpression === this._condition.expression) return;
      if (!byExpression) this._condition.text = node.config?.expression || '';
      this._condition.expression = byExpression;
      this.opts.onConfigChange?.(node.id, { expression: byExpression ? this._condition.text : undefined });
      this._renderBody();
    });
    // The operator decides whether a value is asked for and how it is written.
    const shown = conditionOperator(node.config);
    body.querySelector('[data-bind="operator"]')?.addEventListener('change', () => {
      if (this.node === node && conditionOperator(node.config) !== shown) this._renderBody();
    });
  }

  _messageOrigin() {
    const canvas = this.opts.getCanvas?.();
    return messageOrigin(this.node.id, canvas?.nodes ?? [], canvas?.edges ?? []);
  }

  _messageFields() {
    const origin = this._messageOrigin();
    return messageFields(origin, origin.entry ? knownFields(origin.entry) : null, this._declaredVariables());
  }

  /** A field this flow has, for an example: the first one inside the message, else the message itself. */
  _exampleField() {
    const fields = this._messageFields();
    return (fields.find((field) => field.path[0] === 'payload' && field.path.length > 1) ?? { path: ['payload'] }).path;
  }

  // An example written into a form must work when it is copied, so the ones that
  // name a field name one this flow has.
  _withRealFields(key, def) {
    if (FIELD_EXPRESSIONS[this.node.type] !== key || !def) return def;
    const field = celPath(this._exampleField());
    if (this.node.type === 'condition') return { ...def, placeholder: `${field} == 'ok'` };
    return this.node.type === 'bus_transform' ? { ...def, placeholder: `{'wynik': ${field}}` } : def;
  }

  _renderMessageFields() {
    return '<div class="fb-field" data-role="message-fields"></div>';
  }

  // The fields open to this block, and for a topic the way to learn more of them.
  _fillMessageFields(body, status = '') {
    const host = body.querySelector('[data-role="message-fields"]');
    if (!host) return;
    const fields = this._messageFields();
    const picker = body.querySelector('[data-role="field-options"]');
    if (picker) {
      picker.options = fields.map(({ path, note }) => ({
        value: path.join('.'),
        label: path.join('.'),
        description: note ? I18n.t(`flows_config.message_fields.note_${note}`) : '',
      }));
      picker.setAttribute('placeholder', this._exampleField().join('.'));
    } else {
      const bound = body.querySelector(`[data-bind="${FIELD_EXPRESSIONS[this.node.type]}"]`);
      const placeholder = this._withRealFields(bound?.dataset.bind, {}).placeholder;
      if (placeholder) bound.setAttribute('placeholder', placeholder);
    }
    const list = fields.map(({ path }) => celPath(path)).join(', ');
    const lines = [];
    if (!fields.length) lines.push(I18n.t('flows_config.message_fields.connect'));
    else if (picker) lines.push(I18n.t('flows_config.message_fields.pick', { example: this._exampleField().join('.') }));
    else lines.push(I18n.t('flows_config.message_fields.available', { fields: list }));
    if (status) lines.push(status);
    const { shaper } = this._messageOrigin();
    const readable = shaper?.type === 'bus_consume' && shaper.config?.topic && !this.readOnly;
    host.innerHTML = `${lines.map((line) => `<div class="fb-field-hint">${escapeHtml(line)}</div>`).join('')}
      ${readable ? `<div><tf-button variant="ghost" size="sm" icon="eye" data-action="read-fields" title="${escapeAttr(I18n.t('flows_config.message_fields.read_audit'))}">${escapeHtml(I18n.t('flows_config.message_fields.read'))}</tf-button></div>` : ''}`;
    host.querySelector('[data-action="read-fields"]')?.addEventListener('click', (event) => this._readMessageFields(event.currentTarget, body, shaper));
  }

  async _readMessageFields(button, body, consume) {
    button.setAttribute('disabled', '');
    let status;
    try {
      const { messages, readable } = await readMessageFields(consume);
      status = messages === 0 ? I18n.t('flows_config.message_fields.none')
        : readable === 0 ? I18n.t('flows_config.message_fields.not_json') : '';
    } catch (err) {
      status = I18n.t('flows_config.message_fields.failed', { error: err.message });
    }
    if (body.contains(button)) this._fillMessageFields(body, status);
  }

  _bindMessageFields(body) {
    if (!body.querySelector('[data-role="message-fields"]')) return;
    this._fillMessageFields(body);
    const { entry } = this._messageOrigin();
    if (entry?.type !== 'bus_consume' || knownFields(entry)) return;
    const node = this.node;
    // Without the pattern the author still has the button and the free text.
    loadPatternFields(entry).then(() => {
      if (this.node === node && body.querySelector('[data-role="message-fields"]')) this._fillMessageFields(body);
    }, (err) => console.warn('[fb-config] message pattern load failed:', err));
  }

  // `bus_consume` runs as a service account: its consumer group is that key's
  // own `k:<uid>.<group>`, and the group a flow reads from is new whenever the
  // account is. The author types the plain group; both facts are shown here
  // instead of left to be discovered in TentaBus.
  _busEffectiveGroupText() {
    const cfg = this.node?.config || {};
    const uid = String(cfg.service_account || '').trim();
    const group = String(cfg.group || '').trim();
    if (group && busGroupProblem(group)) return I18n.t('flows_config.group_invalid');
    if (!uid || !group) return I18n.t('flows_config.effective_group_pending');
    return I18n.t('flows_config.effective_group', { group: `k:${uid}.${group}` });
  }

  _renderBusConsumeNote(key) {
    if (this.node?.type !== 'bus_consume') return '';
    if (key === 'group') {
      const bad = busGroupProblem(this.node?.config?.group) ? ' fb-map-warn' : '';
      return `<div class="fb-field-hint${bad}" data-role="bus-effective-group" aria-live="polite">${escapeHtml(this._busEffectiveGroupText())}</div>`;
    }
    if (key === 'service_account') {
      // Shown while the account differs from the one in the last loaded or
      // saved flow (not from the live node, which already holds the edit): a
      // flow reading under an unchanged account keeps its group and position.
      const live = String(this.node?.config?.service_account || '').trim();
      const savedConfig = this.opts?.getSavedNodeConfig?.(this.node?.id);
      const saved = String((savedConfig ? savedConfig.service_account : live) || '').trim();
      const hidden = live === saved ? ' hidden' : '';
      return `<div class="fb-field-hint fb-map-warn" data-role="bus-new-group-warning" aria-live="polite" data-saved-account="${escapeAttr(saved)}"${hidden}>${escapeHtml(I18n.t('flows_config.service_account_new_group_warning'))}</div>`;
    }
    return '';
  }

  _renderBusConsumerBanner() {
    if (this.node?.type !== 'bus_consume') return '';
    const info = busConsumerText(this.opts.getBusConsumer?.());
    if (!info) return '';
    return `<div class="fb-field fb-consumer-banner" data-state="${escapeAttr(info.state)}" role="status">${escapeHtml(info.detail)}</div>`;
  }

  _renderField(key, def, value, isRequired) {
    const type = def.type || 'string';
    const title = def.title_key ? I18n.t(def.title_key) : (def.title || key);
    const hint = def.description_key ? I18n.t(def.description_key) : (def.description || '');
    const curVal = value !== undefined && value !== null ? value : (def.default !== undefined ? def.default : '');
    const reqMark = isRequired ? ' *' : '';
    const labelAttr = escapeAttr(title + reqMark);
    const hintAttr = hint ? ` hint="${escapeAttr(hint)}"` : '';

    if (type === 'boolean') {
      return `
        <div class="fb-field fb-field-row">
          <div>
            <label class="fb-label">${escapeHtml(title)}${reqMark}</label>
            ${hint ? `<div class="fb-field-hint">${escapeHtml(hint)}</div>` : ''}
          </div>
          <tf-toggle data-bind="${escapeAttr(key)}" data-type="boolean" ${curVal ? 'checked' : ''}></tf-toggle>
        </div>`;
    }

    if (Array.isArray(def.enum)) {
      // A value saved elsewhere that the list does not have is shown as such,
      // never as if another option were chosen.
      const known = def.enum.some((opt) => String(typeof opt === 'object' ? opt.value : opt) === String(curVal));
      const stray = known || curVal === '' ? [] : [{
        value: curVal,
        label: this.node?.type === 'condition' ? operatorLabel(curVal) : I18n.t('flows_config.enum_unsupported', { value: curVal }),
      }];
      const opts = [...def.enum, ...stray].map((opt) => {
        const v = typeof opt === 'object' ? opt.value : opt;
        const l = typeof opt === 'object' ? (opt.label_key ? I18n.t(opt.label_key) : opt.label) : opt;
        const sel = String(curVal) === String(v) ? 'selected' : '';
        return `<option value="${escapeAttr(v)}" ${sel}>${escapeHtml(l)}</option>`;
      }).join('');
      return `
        <div class="fb-field">
          <tf-select data-bind="${escapeAttr(key)}" data-type="string" label="${labelAttr}"${hintAttr} value="${escapeAttr(String(curVal))}">${opts}</tf-select>
        </div>`;
    }

    if (def.dynamic_enum && typeof def.dynamic_enum === 'object') {
      // Renderujemy placeholder tf-select; opcje zaciagamy async po renderze
      // (loadDynamicEnumOptions z cache). Aktualna wartosc trzymana jako
      // jedyna opcja zeby preview JSON pokazywal poprawnie.
      const source = String(def.dynamic_enum.source || '');
      const category = String(def.dynamic_enum.category || '');
      const placeholder = curVal ? escapeHtml(String(curVal)) : escapeHtml(I18n.t('flows_config.select_placeholder'));
      return `
        <div class="fb-field">
          <tf-select data-bind="${escapeAttr(key)}" data-type="string" label="${labelAttr}"${hintAttr}
                  data-dynamic-source="${escapeAttr(source)}"
                  data-dynamic-category="${escapeAttr(category)}" value="${escapeAttr(curVal || '')}">
            <option value="${escapeAttr(curVal || '')}" selected>${placeholder}</option>
          </tf-select>
        </div>`;
    }

    if (type === 'number' || type === 'integer') {
      const step = def.step || (type === 'integer' ? 1 : 'any');
      const rangeAttrs = `${def.minimum != null ? ` min="${def.minimum}"` : ''}${def.maximum != null ? ` max="${def.maximum}"` : ''} step="${step}"`;
      return `
        <div class="fb-field">
          <tf-input type="number" data-bind="${escapeAttr(key)}" data-type="number" label="${labelAttr}"${hintAttr}${rangeAttrs} value="${escapeAttr(String(curVal))}"></tf-input>
        </div>`;
    }

    if (type === 'object') {
      // Scalar-valued map (JSON-schema `additionalProperties` of a simple
      // type, e.g. bus_publish's `headers`). The editor's own initial
      // `.value` is set in `_bindConfigInputs` (an object cannot round-trip
      // through an HTML attribute), so this arm only lays out the tag.
      return `
        <div class="fb-field">
          <label class="fb-label">${escapeHtml(title)}${reqMark}</label>
          ${hint ? `<div class="fb-field-hint">${escapeHtml(hint)}</div>` : ''}
          <tf-keyvalue-editor data-bind="${escapeAttr(key)}" data-type="object"
            key-placeholder="${escapeAttr(I18n.t('settings.key'))}"
            value-placeholder="${escapeAttr(I18n.t('settings.value'))}"
            add-label="${escapeAttr(I18n.t('flows_config.map_add'))}"
            remove-label="${escapeAttr(I18n.t('flows_config.map_remove'))}"></tf-keyvalue-editor>
        </div>`;
    }

    if (def.format === 'textarea' || (typeof curVal === 'string' && curVal.length > 80)) {
      return `
        <div class="fb-field">
          <tf-textarea data-bind="${escapeAttr(key)}" data-type="string" label="${labelAttr}"${hintAttr} rows="4" placeholder="${escapeAttr(def.placeholder || '')}" value="${escapeAttr(String(curVal))}"></tf-textarea>
        </div>`;
    }

    return `
      <div class="fb-field">
        <tf-input type="text" data-bind="${escapeAttr(key)}" data-type="string" label="${labelAttr}"${hintAttr} value="${escapeAttr(String(curVal))}" placeholder="${escapeAttr(def.placeholder || '')}"></tf-input>
      </div>`;
  }

  // Renders a hardcoded harness field (prompts / loop region / background block
  // params from Part 4-5) through tf-* primitives. `defaultHint` shows the
  // "empty → built-in default" note the backend relies on.
  _renderHarnessField(f, value) {
    const title = I18n.t(`flows_config.harness.${f.key}`);
    const curVal = value !== undefined && value !== null ? value : '';
    const hint = f.defaultHint ? ` hint="${escapeAttr(I18n.t('flows_config.harness_default_hint'))}"` : '';
    const labelAttr = escapeAttr(title);

    if (f.kind === 'bool') {
      return `
        <div class="fb-field fb-field-row">
          <div>
            <label class="fb-label">${escapeHtml(title)}</label>
            ${f.defaultHint ? `<div class="fb-field-hint">${escapeHtml(I18n.t('flows_config.harness_default_hint'))}</div>` : ''}
          </div>
          <tf-toggle data-bind="${escapeAttr(f.key)}" data-type="boolean" ${curVal ? 'checked' : ''}></tf-toggle>
        </div>`;
    }
    if (f.kind === 'number') {
      const rangeAttrs = `${f.min != null ? ` min="${f.min}"` : ''}${f.max != null ? ` max="${f.max}"` : ''}${f.step != null ? ` step="${f.step}"` : ''}`;
      return `
        <div class="fb-field">
          <tf-input type="number" data-bind="${escapeAttr(f.key)}" data-type="number" label="${labelAttr}"${hint}${rangeAttrs} value="${escapeAttr(String(curVal))}" placeholder="${escapeAttr(f.placeholder || '')}"></tf-input>
        </div>`;
    }
    if (f.kind === 'enum') {
      const opts = (f.options || []).map((opt) => {
        const sel = String(curVal) === String(opt) ? 'selected' : '';
        return `<option value="${escapeAttr(opt)}" ${sel}>${escapeHtml(opt)}</option>`;
      }).join('');
      return `
        <div class="fb-field">
          <tf-select data-bind="${escapeAttr(f.key)}" data-type="string" label="${labelAttr}"${hint} value="${escapeAttr(String(curVal))}">${opts}</tf-select>
        </div>`;
    }
    if (f.kind === 'textarea') {
      return `
        <div class="fb-field">
          <tf-textarea data-bind="${escapeAttr(f.key)}" data-type="string" label="${labelAttr}"${hint} rows="${f.rows || 3}" placeholder="${escapeAttr(f.placeholder || '')}" value="${escapeAttr(String(curVal))}"></tf-textarea>
        </div>`;
    }
    return `
      <div class="fb-field">
        <tf-input type="text" data-bind="${escapeAttr(f.key)}" data-type="string" label="${labelAttr}"${hint} value="${escapeAttr(String(curVal))}" placeholder="${escapeAttr(f.placeholder || '')}"></tf-input>
      </div>`;
  }

  _bindConfigInputs(body) {
    // Captured ONCE per render, at bind time - not re-read as `this.node`
    // inside the listeners below. `this.node` is reassigned synchronously by
    // `show()` the moment a different node is selected, and switching
    // selection while a field here still has focus tears this body out of the
    // DOM, which fires that field's own `blur`/`change` on the way out. A
    // listener reading `this.node.id` at that point would commit the pending
    // edit onto the NEWLY selected node instead of the one this panel was
    // opened for.
    const node = this.node;
    body.querySelectorAll('[data-bind]').forEach((el) => {
      const key = el.dataset.bind;
      if (key === 'label') {
        // tf-input emits `change` with detail.value; read .value for both.
        el.addEventListener('change', () => {
          this.opts.onLabelChange?.(node.id, el.value);
        });
        return;
      }
      // tf-toggle reports its new state in detail.checked (no .value).
      if (el.tagName === 'TF-TOGGLE') {
        el.addEventListener('change', (e) => {
          const on = e.detail?.checked ?? el.checked;
          this.opts.onConfigChange?.(node.id, { [key]: on });
          this._refreshPreview();
        });
        return;
      }
      // tf-keyvalue-editor exposes `.value` as a plain object, not a string -
      // its initial value comes from node.config (an object cannot round-trip
      // through an HTML attribute the way `_renderField` writes the rest).
      if (el.tagName === 'TF-KEYVALUE-EDITOR') {
        const current = node.config?.[key];
        el.value = current && typeof current === 'object' ? current : {};
        el.addEventListener('change', (e) => {
          this.opts.onConfigChange?.(node.id, { [key]: e.detail?.value ?? el.value });
          this._refreshPreview();
        });
        return;
      }
      const type = el.dataset.type;
      // tf-input/tf-textarea/tf-select all expose `.value` and emit `change`.
      // The group line and its check follow the typing, not only the blur.
      if (node.type === 'bus_consume' && key === 'group') {
        el.addEventListener('input', () => {
          const line = body.querySelector('[data-role="bus-effective-group"]');
          if (!line) return;
          const group = String(el.value || '').trim();
          const cfg = this.node?.config || {};
          const uid = String(cfg.service_account || '').trim();
          line.textContent = busGroupProblem(group)
            ? I18n.t('flows_config.group_invalid')
            : (uid && group ? I18n.t('flows_config.effective_group', { group: `k:${uid}.${group}` }) : I18n.t('flows_config.effective_group_pending'));
          line.classList.toggle('fb-map-warn', !!busGroupProblem(group));
        });
      }
      el.addEventListener('change', () => {
        let v = el.value;
        if (type === 'number') v = v === '' ? undefined : parseFloat(v);
        this.opts.onConfigChange?.(node.id, { [key]: v });
        this._refreshPreview();
        if (node.type === 'bus_consume' && (key === 'group' || key === 'service_account')) {
          const line = body.querySelector('[data-role="bus-effective-group"]');
          if (line) {
            line.textContent = this._busEffectiveGroupText();
            line.classList.toggle('fb-map-warn', !!busGroupProblem(this.node?.config?.group));
          }
          const warning = body.querySelector('[data-role="bus-new-group-warning"]');
          if (warning && key === 'service_account') {
            warning.hidden = String(v || '').trim() === warning.dataset.savedAccount;
          }
        }
      });
    });

    this._bindCondition(body);
    this._bindMessageFields(body);

    // Async populate dynamic_enum tf-select. Bierzemy aktualna wartosc z
    // node.config zeby zachowac selekcje po refresh listy. Jak fetch
    // failuje, zostawiamy single-option placeholder + log do konsoli.
    body.querySelectorAll('tf-select[data-dynamic-source]').forEach(async (sel) => {
      const source = sel.dataset.dynamicSource;
      const category = sel.dataset.dynamicCategory || '';
      const key = sel.dataset.bind;
      const currentValue = (this.node.config && this.node.config[key]) || '';
      try {
        const opts = await loadDynamicEnumOptions(source, category);
        if (!opts.length) {
          const label = source === 'bus_service_accounts'
            ? I18n.t('flows_config.service_account_none')
            : I18n.t('flows_config.dynamic_empty', { source, category });
          const rows = [{ value: '', label, disabled: true }];
          // The bound key stays visible and selected even when the list is
          // empty, so a hidden picker never reads as "no account".
          if (currentValue) rows.push({ value: currentValue, label: I18n.t('flows_config.dynamic_stale', { value: currentValue }) });
          sel.setOptions(rows, currentValue || '');
          return;
        }
        const list = [{ value: '', label: I18n.t('flows_config.select_placeholder') }, ...opts];
        // Jesli aktualna wartosc nie jest na liscie (np. usuniety alias),
        // dodajemy ja jako "niedostepne" zeby user widzial ze cos przepadlo.
        if (currentValue && !opts.some((o) => String(o.value) === String(currentValue))) {
          list.push({ value: currentValue, label: I18n.t('flows_config.dynamic_stale', { value: currentValue }) });
        }
        sel.setOptions(list, currentValue || '');
      } catch (err) {
        // eslint-disable-next-line no-console
        console.warn(`[fb-config] dynamic_enum load failed for ${source}:${category}:`, err);
        if (source === 'bus_service_accounts') {
          const rows = [{ value: '', label: I18n.t('flows_config.service_account_load_failed'), disabled: true }];
          if (currentValue) rows.push({ value: currentValue, label: I18n.t('flows_config.dynamic_stale', { value: currentValue }) });
          sel.setOptions(rows, currentValue || '');
        }
      }
    });
  }

  // Io-mapping editor (§3.12, phase 7): CEL expressions feeding node config
  // (input_mapping) and writing flow variables (output_mapping). The backend
  // executor evaluates these around the adapter; it also rejects malformed
  // shapes and undeclared output targets (R10) on save, so the client only adds
  // a lightweight sanity hint and never reimplements CEL validation.
  _renderMappingTab() {
    const n = this.node;
    const input = this._mappingRowsFrom(n.config?.input_mapping);
    const output = this._mappingRowsFrom(n.config?.output_mapping);
    const declaredVars = this._declaredVariables();

    return `
      <div class="fb-map-section" data-mapping="input_mapping">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.map_input_label'))}</label>
        <div class="fb-field-hint">${escapeHtml(I18n.t('flows_config.map_input_hint'))}</div>
        <div class="fb-map-list" data-role="rows">${
          input.length
            ? input.map((r, i) => this._renderMappingRow('input_mapping', r, i)).join('')
            : `<div class="fb-vars-empty">${escapeHtml(I18n.t('flows_config.map_input_empty'))}</div>`
        }</div>
        <tf-button variant="secondary" size="sm" icon="plus" data-action="add-row">${escapeHtml(I18n.t('flows_config.map_add'))}</tf-button>
      </div>
      <div class="fb-map-section" data-mapping="output_mapping">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.map_output_label'))}</label>
        <div class="fb-field-hint">${escapeHtml(I18n.t('flows_config.map_output_hint'))}</div>
        ${
          declaredVars.length
            ? ''
            : `<div class="fb-field-hint fb-map-warn">${escapeHtml(I18n.t('flows_config.map_no_vars'))}</div>`
        }
        <div class="fb-map-list" data-role="rows">${
          output.length
            ? output.map((r, i) => this._renderMappingRow('output_mapping', r, i)).join('')
            : `<div class="fb-vars-empty">${escapeHtml(I18n.t('flows_config.map_output_empty'))}</div>`
        }</div>
        <tf-button variant="secondary" size="sm" icon="plus" data-action="add-row">${escapeHtml(I18n.t('flows_config.map_add'))}</tf-button>
      </div>
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.map_scope_label'))}</label>
        <div class="fb-field-hint">${escapeHtml(I18n.t('flows_config.map_scope_hint'))}</div>
      </div>
    `;
  }

  _renderMappingRow(mapping, row, idx) {
    const keyPlaceholder = mapping === 'input_mapping'
      ? I18n.t('flows_config.map_key_placeholder')
      : I18n.t('flows_config.map_var_placeholder');
    const warn = this._expressionHint(row.expression);
    return `
      <div class="fb-map-row" data-idx="${idx}">
        <tf-combobox class="fb-map-key" data-field="key" placeholder="${escapeAttr(keyPlaceholder)}" value="${escapeAttr(row.key)}"></tf-combobox>
        <span class="fb-map-arrow" aria-hidden="true">→</span>
        <tf-input class="fb-map-expr" data-field="expression" placeholder="${escapeAttr(I18n.t('flows_config.map_expr_placeholder'))}" value="${escapeAttr(row.expression)}"></tf-input>
        <tf-button variant="ghost" size="sm" icon="trash" data-action="remove-row" title="${escapeAttr(I18n.t('flows_config.map_remove'))}"></tf-button>
        <div class="fb-map-rowhint ${warn ? 'warn' : ''}" data-role="rowhint">${warn ? escapeHtml(warn) : ''}</div>
      </div>`;
  }

  // Populates each row's tf-combobox key field with suggestions (config keys for
  // input_mapping, declared variables for output_mapping). tf-combobox ingests
  // options only via the `.options` property, so it must be set after mount.
  _populateMappingKeys(sectionEl, mapping) {
    const keys = mapping === 'input_mapping'
      ? this._knownConfigKeys()
      : this._declaredVariables();
    const options = keys.map((k) => ({ value: k, label: k }));
    sectionEl.querySelectorAll('tf-combobox[data-field="key"]').forEach((cb) => {
      cb.options = options;
    });
  }

  // Converts a stored {key: "<CEL>"} object into ordered editable rows. Keeps
  // insertion order from Object.entries so re-rendering is stable.
  _mappingRowsFrom(obj) {
    if (!obj || typeof obj !== 'object') return [];
    return Object.entries(obj).map(([key, expression]) => ({
      key: String(key),
      expression: typeof expression === 'string' ? expression : '',
    }));
  }

  // Config keys the adapter declares in params_schema - suggested as
  // input_mapping targets. Free text is still allowed (combobox), because some
  // adapters read keys not surfaced in the schema.
  _knownConfigKeys() {
    const schema = this._paramsSchema();
    const props = schema.properties || {};
    return (schema.order && schema.order.length ? schema.order : Object.keys(props))
      .filter((k) => k !== 'input_mapping' && k !== 'output_mapping');
  }

  // Declared flow variables (flow_json.variables) - the only legal
  // output_mapping targets (R10). Supplied by the builder page via getFlowVariables.
  _declaredVariables() {
    const list = this.opts.getFlowVariables?.() || [];
    return (Array.isArray(list) ? list : [])
      .map((v) => v?.name)
      .filter((name) => typeof name === 'string' && name.length > 0);
  }

  // Lightweight, non-blocking sanity hint. NOT a CEL validator - the backend
  // rejects bad expressions on save with a precise message surfaced as a toast.
  // Here we only flag obviously broken input: empty, unbalanced quotes or parens.
  _expressionHint(expr) {
    const e = (expr ?? '').trim();
    if (e === '') return I18n.t('flows_config.map_hint_empty');
    let inSingle = false;
    let inDouble = false;
    let depth = 0;
    for (let i = 0; i < e.length; i += 1) {
      const c = e[i];
      if (c === "'" && !inDouble) inSingle = !inSingle;
      else if (c === '"' && !inSingle) inDouble = !inDouble;
      else if (!inSingle && !inDouble) {
        if (c === '(' || c === '[' || c === '{') depth += 1;
        else if (c === ')' || c === ']' || c === '}') depth -= 1;
        if (depth < 0) return I18n.t('flows_config.map_hint_unbalanced');
      }
    }
    if (inSingle || inDouble) return I18n.t('flows_config.map_hint_quotes');
    if (depth !== 0) return I18n.t('flows_config.map_hint_unbalanced');
    return '';
  }

  _bindMappingInputs(body) {
    const n = this.node;

    // Reads all rows of one section back into a {key: expr} object. Empty keys
    // and empty expressions are dropped so half-typed rows never reach flow_json.
    const readMapping = (sectionEl) => {
      const out = {};
      sectionEl.querySelectorAll('.fb-map-row').forEach((rowEl) => {
        const keyEl = rowEl.querySelector('[data-field="key"]');
        const exprEl = rowEl.querySelector('[data-field="expression"]');
        const key = (keyEl?.value ?? '').trim();
        const expr = (exprEl?.value ?? '').trim();
        if (key === '' || expr === '') return;
        out[key] = expr;
      });
      return out;
    };

    const commit = (sectionEl) => {
      const mapping = sectionEl.dataset.mapping;
      const obj = readMapping(sectionEl);
      // Empty object → remove the key entirely so legacy flows round-trip
      // byte-identically (backend uses skip_serializing_if on absent mappings).
      const patch = { [mapping]: Object.keys(obj).length ? obj : undefined };
      this.opts.onConfigChange?.(n.id, patch);
      this._refreshPreview();
    };

    body.querySelectorAll('.fb-map-section').forEach((sectionEl) => {
      this._populateMappingKeys(sectionEl, sectionEl.dataset.mapping);
      // `input` only updates the cheap inline hint (no canvas/history churn);
      // `change` (blur/commit) persists into node.config - matches the switch
      // cases editor and avoids pushing history on every keystroke.
      sectionEl.addEventListener('input', (ev) => {
        const rowEl = ev.target.closest('.fb-map-row');
        if (rowEl && ev.target.dataset.field === 'expression') {
          const hintEl = rowEl.querySelector('[data-role="rowhint"]');
          const warn = this._expressionHint(ev.target.value);
          if (hintEl) {
            hintEl.textContent = warn;
            hintEl.classList.toggle('warn', Boolean(warn));
          }
        }
      });
      sectionEl.addEventListener('change', () => commit(sectionEl));
      // tf-combobox only emits `change` when a suggestion is picked, not after
      // free typing; `focusout` guarantees a free-typed key gets persisted when
      // the field loses focus.
      sectionEl.addEventListener('focusout', () => commit(sectionEl));

      sectionEl.querySelector('[data-action="add-row"]')?.addEventListener('click', () => {
        const mapping = sectionEl.dataset.mapping;
        // Current visible rows (including half-typed ones) plus one fresh empty
        // row; reading from the DOM keeps in-flight edits during the re-render.
        const rows = this._readMappingRows(sectionEl).concat([{ key: '', expression: '' }]);
        this._renderMappingSection(sectionEl, mapping, rows);
      });

      sectionEl.addEventListener('click', (ev) => {
        const btn = ev.target.closest('[data-action="remove-row"]');
        if (!btn) return;
        const rowEl = btn.closest('.fb-map-row');
        rowEl?.remove();
        commit(sectionEl);
        const mapping = sectionEl.dataset.mapping;
        this._renderMappingSection(sectionEl, mapping, this._readMappingRows(sectionEl));
      });
    });
  }

  // Reads visible rows of a section as ordered {key, expression} pairs,
  // including half-typed ones (so a re-render after add/remove keeps edits).
  _readMappingRows(sectionEl) {
    const rows = [];
    sectionEl.querySelectorAll('.fb-map-row').forEach((rowEl) => {
      const keyEl = rowEl.querySelector('[data-field="key"]');
      const exprEl = rowEl.querySelector('[data-field="expression"]');
      rows.push({ key: keyEl?.value ?? '', expression: exprEl?.value ?? '' });
    });
    return rows;
  }

  // Re-renders one mapping section's row list in place (after add/remove)
  // without rebuilding the whole tab - preserves the other section's focus.
  _renderMappingSection(sectionEl, mapping, rows) {
    const list = sectionEl.querySelector('[data-role="rows"]');
    if (!list) return;
    list.innerHTML = rows.length
      ? rows.map((r, i) => this._renderMappingRow(mapping, r, i)).join('')
      : `<div class="fb-vars-empty">${escapeHtml(I18n.t(
          mapping === 'input_mapping' ? 'flows_config.map_input_empty' : 'flows_config.map_output_empty',
        ))}</div>`;
    this._populateMappingKeys(sectionEl, mapping);
  }

  _renderPortsTab() {
    const n = this.node;
    const { inputs, outputs } = this._computePorts(n);

    const listHtml = (list, side) => {
      if (list.length === 0) {
        const key = side === 'in' ? 'flows_config.no_inputs' : 'flows_config.no_outputs';
        return `<div class="fb-field-hint">${escapeHtml(I18n.t(key))}</div>`;
      }
      return `<ul class="fb-port-list">${list.map((p) => {
        const t = (p.type || 'any').toLowerCase();
        return `<li><span class="fb-port-dot fb-port-type-${escapeAttr(t)}" aria-hidden="true" title="${escapeAttr(t)}"></span><code>${escapeHtml(p.name)}</code><span class="fb-port-type-tag">${escapeHtml(t)}</span></li>`;
      }).join('')}</ul>`;
    };

    const dynamicHtml = (n.type === 'switch' || n.type === 'router')
      ? this._renderSwitchCasesEditor(n)
      : '';

    return `
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.ports_inputs'))}</label>
        ${listHtml(inputs, 'in')}
      </div>
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.ports_outputs'))}</label>
        ${listHtml(outputs, 'out')}
      </div>
      ${dynamicHtml}
    `;
  }

  _computePorts(n) {
    const isTrigger = n.type === 'trigger' || n.type === 'start';
    const isOutput = n.type === 'output' || n.type === 'end' || n.type === 'activity_result';
    // Adapter metadata z backendu ma priorytet (input_ports/output_ports +
    // input_port_types/output_port_types z `FlowDataType::as_wire_str`).
    const tpl = this.template;
    const tplIn = (tpl && Array.isArray(tpl.inputPorts) && tpl.inputPorts.length > 0) ? tpl.inputPorts : null;
    const tplOut = (tpl && Array.isArray(tpl.outputPorts) && tpl.outputPorts.length > 0) ? tpl.outputPorts : null;
    const tplInTypes = (tpl && Array.isArray(tpl.inputPortTypes)) ? tpl.inputPortTypes : null;
    const tplOutTypes = (tpl && Array.isArray(tpl.outputPortTypes)) ? tpl.outputPortTypes : null;
    const withType = (names, types) => names.map((name, i) => ({
      name,
      type: (types && typeof types[i] === 'string') ? types[i] : 'any',
    }));
    const inputs = tplIn
      ? withType(tplIn, tplInTypes)
      : (isTrigger ? [] : [{ name: 'in', type: 'any' }]);
    let outputs;
    if (tplOut) {
      outputs = withType(tplOut, tplOutTypes);
    } else if (n.type === 'condition') outputs = [{ name: 'true', type: 'any' }, { name: 'false', type: 'any' }];
    else if (n.type === 'switch' || n.type === 'router') {
      const cases = Array.isArray(n.config?.cases) ? n.config.cases : [];
      if (cases.length > 0) {
        outputs = cases.map((c, i) => ({ name: typeof c === 'string' ? c : (c.name || `case_${i + 1}`), type: 'any' }));
        outputs.push({ name: 'default', type: 'any' });
      } else {
        outputs = [{ name: 'case_1', type: 'any' }, { name: 'case_2', type: 'any' }, { name: 'default', type: 'any' }];
      }
    } else if (isOutput) outputs = [];
    else outputs = [{ name: 'full', type: 'any' }];
    return { inputs, outputs };
  }

  _renderSwitchCasesEditor(n) {
    const cases = Array.isArray(n.config?.cases) ? n.config.cases : ['case_1', 'case_2'];
    const rows = cases.map((c, i) => {
      const name = typeof c === 'string' ? c : (c.name || `case_${i + 1}`);
      return `
        <div class="fb-field-row" data-case-idx="${i}">
          <tf-input data-bind-case="${i}" value="${escapeAttr(name)}"></tf-input>
          <tf-button variant="ghost" size="sm" icon="trash" data-action="remove-case" data-idx="${i}"></tf-button>
        </div>`;
    }).join('');
    return `
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.cases_label'))}</label>
        <div class="fb-field-hint">${I18n.t('flows_config.cases_hint')}</div>
        <div data-role="cases-list" style="display:flex;flex-direction:column;gap:6px;">${rows}</div>
        <tf-button variant="secondary" size="sm" icon="plus" data-action="add-case">${escapeHtml(I18n.t('flows_config.cases_add'))}</tf-button>
      </div>
    `;
  }

  _renderAdvancedTab() {
    const n = this.node;
    return `
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.advanced_node_id'))}</label>
        <tf-input value="${escapeAttr(n.id)}" readonly></tf-input>
      </div>
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.advanced_position'))}</label>
        <div style="display:flex; gap:8px;">
          <tf-input type="number" data-bind-pos="x" value="${n.x}"></tf-input>
          <tf-input type="number" data-bind-pos="y" value="${n.y}"></tf-input>
        </div>
      </div>
      <div class="fb-field">
        <label class="fb-label">${escapeHtml(I18n.t('flows_config.advanced_raw'))}</label>
        <tf-textarea data-bind-raw="config" rows="6" value="${escapeAttr(JSON.stringify(n.config || {}, null, 2))}"></tf-textarea>
        <div class="fb-field-hint">${escapeHtml(I18n.t('flows_config.advanced_raw_hint'))}</div>
      </div>
    `;
  }

  _bindAdvancedInputs(body) {
    // The node is captured once, as in `_bindConfigInputs`: selecting another
    // node reassigns `this.node` before the panel is re-rendered, and tearing a
    // focused field out fires its `change` on the way - which would write this
    // node's position, or its pasted JSON, onto the node just selected.
    const node = this.node;
    body.querySelectorAll('[data-bind-pos]').forEach((el) => {
      el.addEventListener('change', () => {
        const axis = el.dataset.bindPos;
        const v = parseInt(el.value, 10) || 0;
        this.opts.onPositionChange?.(node.id, { [axis]: v });
      });
    });
    const raw = body.querySelector('[data-bind-raw="config"]');
    if (raw) {
      raw.addEventListener('change', () => {
        try {
          const parsed = JSON.parse(raw.value);
          this.opts.onRawConfigChange?.(node.id, parsed);
        } catch (_) { /* czekamy aż użytkownik naprawi */ }
      });
    }
  }

  /// Re-renders the "Podgląd konfiguracji" block from the node's CURRENT
  /// config. The panel renders that JSON once when it opens, so every later
  /// edit left it showing the values the node had on open - a `bus_publish`
  /// node whose instance and topic were both set still displayed
  /// `"instance_id": "", "topic": ""`, which reads as "nothing was saved".
  /// `onConfigChange` routes through `canvas.updateNodeConfig`, which mutates
  /// this same node object, so re-reading `this.node` here is enough.
  _refreshPreview() {
    const el = this.root?.querySelector('.fb-config-preview');
    const n = this.node;
    if (!el || !n) return;
    el.innerHTML = this._jsonPreview({ label: n.label, type: n.type, config: n.config });
  }

  _jsonPreview(obj) {
    // Prosta kolorowa serializacja JSON
    const json = JSON.stringify(obj, null, 2);
    return escapeHtml(json)
      .replace(/&quot;([^&]+)&quot;(\s*:)/g, '<span class="k">&quot;$1&quot;</span>$2')
      .replace(/:\s*&quot;([^&]*)&quot;/g, ': <span class="s">&quot;$1&quot;</span>')
      .replace(/:\s*(-?\d+\.?\d*)/g, ': <span class="n">$1</span>')
      .replace(/:\s*(true|false|null)/g, ': <span class="n">$1</span>');
  }

  destroy() {
    this.root.innerHTML = '';
  }
}
