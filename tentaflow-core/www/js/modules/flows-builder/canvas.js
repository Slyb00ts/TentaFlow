// ===== File: flows-builder/canvas.js - the model behind the canvas of the Flow Builder and every change of it =====
//
// Flows and processes share one canvas: canvas-view.js draws it, this file
// holds the graph, its history and what may be done to it. A stored drawing is
// kept in its own units; the canvas works in smaller ones, and what was not
// moved is written back exactly as it was read (`stored`).

import { toast } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { getNodeDisplayTitle, getPortName, isAutoNodeLabel } from '/js/modules/flows-builder/node-i18n.js';
import { CRITIC_CRITERIA_MAX_BYTES, DRAWING_SCALE, processCriteriaBytes, processToCanvas, canvasToProcess, processBody, cloneProcessBody, cloneProcessActivityIo, processNodeKind, processNodeConfig, processBoundaryKind, processNodeWarnings, processWarningText, processHandlerName, processBoundaryRefusals, processEscalationPathProblem, processTimeoutProblem, processRetryRefusalText, processHasTimer, processTimezoneCanonical, processTimezoneGaps, processTimezoneProblem, processTimezoneText } from './bpmn.js';
import { CanvasView, GRID } from './canvas-view.js';
import { isGateway, isProcessCard, missingSettings } from './cards.js';
import { protectionProblem } from './data-protection.js';
import { NODE_TYPE as COMBINE, moveField, nameFields } from './combine-fields.js';
import { addLane, growLanes, growPool, laneAt, laneRows, moveLane, poolRows, removeLane, renameLane, resizeLane, syncLaneSteps } from './lanes.js';
import { diagramSvg } from './canvas-image.js';
import { outcomeConditions } from './outcomes.js';
import { keepStagesOf, optionNamer } from './app-form.js';
import { freeOutcomeVariable, newWork, workMapping } from './task-work.js';

const MAX_HISTORY = 30;
const ESCALATION_PATH_KEYS = ['terminal_before_wait', 'scope_entry', 'call_entry', 'no_durable_wait'];
// Flows are stored with columns 360 apart, drawn for blocks 280 wide. Here a
// block is 168 wide, so the columns come closer in the same proportion.
const FLOW_SCALE = 0.64;
const MANY_LINES_IN = new Set(['combine', 'rag_accumulate', 'text_extract', 'output']);
// Room left between a step and the one added after it.
const GAP = { flow: 80, bpmn: 50 };
// Room above and below a block of a flow, for the arrows that pass between two rows.
const ROW_GAP = 40;
// An arrow out of a decision says when it is taken, and that needs its length.
const WAY_GAP = 100;
const LANE_ROOM = 70;

const nodeId = () => `n_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
const edgeId = () => `e_${crypto.randomUUID().replaceAll('-', '_')}`;
const finite = (value) => (Number.isFinite(value) ? value : 0);
const snap = (value) => Math.round(value / GRID) * GRID || 0;

// `any` on either side of a connection takes everything, as on the server.
function arePortTypesCompatible(fromType, toType) {
  const a = (fromType || 'any').toLowerCase();
  const b = (toType || 'any').toLowerCase();
  return a === 'any' || b === 'any' || a === b;
}

export class FlowCanvas extends CanvasView {
  constructor(rootEl, opts = {}) {
    super(rootEl, opts);
    this.processPath = [];
    this.selectedProcessId = null;
    this.scale = DRAWING_SCALE;
    this.attentionIds = new Set();
    this.attentionContainerIds = new Set();
    this.history = [];
    this.historyIndex = -1;
    this.onChange = opts.onChange || (() => {});
    // `restored` is true for undo/redo (same model lineage), false when a different model was loaded.
    this.onModelReplace = opts.onModelReplace || (() => {});
    // Types offered as several presets (`agent`): the type alone does not say
    // which block it is, so the node keeps the label of its preset.
    this.presetTypes = new Set();
  }

  setTemplates(list) {
    this.templates.clear();
    this.presetTypes.clear();
    for (const t of list || []) {
      // A drop-in Service task shares its node_type with the plain element and
      // must not replace how that element is drawn.
      if (t.preset && this.templates.has(t.nodeType)) continue;
      if (this.templates.has(t.nodeType)) this.presetTypes.add(t.nodeType);
      this.templates.set(t.nodeType, t);
    }
    this._normalizeNodeLabels();
    this._normalizeEdgePorts();
  }

  // -------------------------------------------------------------------------
  // Data
  // -------------------------------------------------------------------------
  setData(nodes, edges, { reset = true } = {}) {
    if (this.mode === 'bpmn') {
      this.processPath = [];
      this.selectedProcessId = nodes.processId;
      this.processModel = structuredClone(nodes);
      this._loadBody();
      // Told once the steps are here: whoever listens may read the model back at once.
      this.onModelReplace(false);
    } else {
      this.nodes = (nodes || []).map(({ position, ...node }) => {
        const stored = { x: finite(node.x ?? position?.x), y: finite(node.y ?? position?.y) };
        // An empty `region` must not become a loop of its own.
        const region = typeof node.region === 'string' && node.region ? node.region : undefined;
        return { ...node, x: Math.round(stored.x * FLOW_SCALE), y: Math.round(stored.y), stored, region, config: node.config || {} };
      });
      this.edges = (edges || []).map((raw, index) => {
        // The engine also accepts from/to and source/target; the editor and the
        // serializer know only from_node/to_node, so any other spelling must be
        // folded in here or the connection is counted but never drawn.
        const { from, to, source, target, ...rest } = raw;
        const edge = { ...rest, from_node: raw.from_node ?? from ?? source, to_node: raw.to_node ?? to ?? target };
        return { ...edge, id: edge.id || `e${index}_${edge.from_node || ''}-${edge.to_node || ''}_${edge.from_port || ''}-${edge.to_port || ''}` };
      });
      this._spread();
    }
    this._normalizeNodeLabels();
    this._normalizeEdgePorts();
    this.selectedIds.clear();
    this.selectedEdgeId = null;
    if (reset) {
      this.history = [];
      this.historyIndex = -1;
      this._edited = false;
      this._pushHistory();
    }
    this.render();
    if (reset) this.openView();
  }

  _loadBody(model = this.processModel) {
    const graph = processToCanvas(model, this.processPath, this.selectedProcessId);
    this.nodes = graph.nodes.map((node) => ({ ...node, x: finite(node.x), y: finite(node.y) }));
    this.edges = graph.edges;
    this.scale = graph.scale;
  }

  getData() {
    if (this.mode === 'bpmn') {
      this._arrange();
      this.processModel = canvasToProcess(this.processModel, this.nodes, this.edges,
        (edge) => this._processEdgePoints(edge), this.processPath, this.selectedProcessId, this.scale);
      const data = structuredClone(this.processModel);
      if (data.application) keepStagesOf(data);
      // A zone only means something to a process with a timer or a calendar, and
      // the server refuses one on any other, so it is left out of what is sent.
      // The editor keeps it: deleting the last timer and adding another must not
      // make the field forget it at the next autosave.
      for (const body of [data, ...(data.additionalProcesses || [])]) {
        if (body.timerTimezone != null && !body.workCalendar && !processHasTimer({ ...body, additionalProcesses: [] })) delete body.timerTimezone;
      }
      return data;
    }
    this._normalizeEdgePorts();
    // Default ports, an empty region and an absent kind are left out: the server
    // reads their absence, and an unchanged flow is saved byte for byte.
    return {
      nodes: this.nodes.map(({ x, y, stored, region, ...node }) => ({
        ...node,
        ...(region ? { region } : {}),
        position: {
          x: stored && Math.round(stored.x * FLOW_SCALE) === x ? stored.x : Math.round(x / FLOW_SCALE),
          y: stored && Math.round(stored.y) === y ? stored.y : y,
        },
        config: { ...node.config },
      })),
      edges: this.edges.map((edge) => {
        const out = { ...edge };
        // The id is a handle of the editor, made from the place in the list.
        if (typeof out.id === 'string' && out.id.startsWith('e')) delete out.id;
        if (out.from_port === 'full') delete out.from_port;
        if (out.to_port === 'in') delete out.to_port;
        if (!out.kind) delete out.kind;
        return out;
      }),
    };
  }

  navigateProcessBody(path, processId = this.selectedProcessId) {
    if (this.mode !== 'bpmn') return;
    const complete = this.getData();
    processBody(complete, path, processId);
    this.selectedProcessId = processId;
    this.processPath = [...path];
    this._loadBody(complete);
    this._normalizeNodeLabels();
    this.selectedIds.clear();
    this.selectedEdgeId = null;
    this.onSelect(null);
    this.render();
    this.openView();
  }

  addProcessBody() {
    if (this.readOnly || this.mode !== 'bpmn') return;
    const model = this.getData();
    if ((model.additionalProcesses?.length || 0) >= 15) return;
    const suffix = crypto.randomUUID().replaceAll('-', '_');
    const processId = `Process_${suffix}`;
    const start = `Start_${suffix}`, end = `End_${suffix}`;
    model.additionalProcesses ||= [];
    model.additionalProcesses.push({
      processId, nodes: [{ id: start, name: '', kind: 'Start' },
        { id: end, name: '', kind: 'End' }],
      sequenceFlows: [{ id: `Flow_${suffix}`, sourceId: start,
        targetId: end, condition: null }],
      variables: {}, diagram: { shapes: [
        { elementId: start, x: 80, y: 160, width: 56, height: 56 },
        { elementId: end, x: 400, y: 160, width: 56, height: 56 },
      ], edges: [{ sequenceFlowId: `Flow_${suffix}`,
        waypoints: [{ x: 136, y: 188 }, { x: 400, y: 188 }] }] },
    });
    this.processModel = model;
    this.navigateProcessBody([], processId);
    this._changed();
  }

  updateSelectedProcessName(name) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    this.getData();
    const body = processBody(this.processModel, [], this.selectedProcessId);
    if (body.processName === name) return;
    body.processName = name;
    this._changed();
  }

  // What an author calls the element in a message: its name, else its kind.
  nameOf(node) {
    return getNodeDisplayTitle(node, this.templates.get(node.type));
  }

  // Waliduje klient-side przed zapisem: kazdy edge musi wskazywac istniejace
  // node'y i porty obecne w adapter metadata. Zwraca liste bledow jako
  // stringi (juz zlokalizowane) - pusta lista oznacza flow gotowy do zapisu.
  validate() {
    if (this.mode === 'bpmn') {
      const errors = [];
      const selectedBody = processBody(this.processModel, [], this.selectedProcessId);
      const model = this.getData();
      for (const gap of processTimezoneGaps(model)) errors.push(processTimezoneText(gap));
      for (const body of [model, ...(model.additionalProcesses || [])]) {
        if (processTimezoneProblem(body.timerTimezone)) errors.push(I18n.t('bpmn.timer_timezone_invalid', { zone: body.timerTimezone }));
      }
      for (const node of this.nodes) {
        const condition = node.type === 'bpmn_service_task' && node.config.verification?.Condition;
        if (condition && !(condition.expression || '').trim()) {
          errors.push(I18n.t('bpmn.verification_expression_required', { node: this.nameOf(node) }));
        }
        if (node.config.verification?.Test && !node.config.verification.Test.flowId) {
          errors.push(I18n.t('bpmn.verification_flow_required', { node: this.nameOf(node) }));
        } else if (node.config.verification?.Test && node.config.verification.Test.flowId === node.config.flowId) {
          errors.push(I18n.t('bpmn.verification_test_own_flow', { node: this.nameOf(node) }));
        }
        if (node.config.verification?.Critic) {
          const critic = node.config.verification.Critic;
          if (!critic.agentId) errors.push(I18n.t('bpmn.verification_agent_required', { node: this.nameOf(node) }));
          else if (critic.agentId === node.config.implementation?.Agent?.agentId) {
            errors.push(I18n.t('bpmn.verification_critic_same_agent', { node: this.nameOf(node) }));
          }
          if (!(critic.criteria || '').trim()) errors.push(I18n.t('bpmn.verification_criteria_required', { node: this.nameOf(node) }));
          else if (processCriteriaBytes(critic.criteria) > CRITIC_CRITERIA_MAX_BYTES) {
            errors.push(I18n.t('bpmn.verification_criteria_over', { node: this.nameOf(node), used: processCriteriaBytes(critic.criteria), max: CRITIC_CRITERIA_MAX_BYTES }));
          }
        }
        const timeoutCeiling = node.type === 'bpmn_service_task' ? processTimeoutProblem(node.config) : null;
        if (timeoutCeiling) errors.push(I18n.t('bpmn.timeout_out_of_range', { node: this.nameOf(node), max: timeoutCeiling }));
        const retryRefusal = node.type === 'bpmn_service_task' ? processRetryRefusalText(this.nameOf(node), node.config.retry) : null;
        if (retryRefusal) errors.push(retryRefusal);
        const called = node.type === 'bpmn_call_activity' ? node.config : null;
        if (called && !(called.localBody ? called.localBody.processId
          : called.calledDefinitionId && Number.isInteger(called.calledVersion) && called.calledVersion >= 1
            && called.calledElement?.processId)) {
          errors.push(I18n.t('bpmn.call_target_required', { node: this.nameOf(node) }));
        }
        if (['bpmn_boundary_error', 'bpmn_boundary_escalation'].includes(node.type)
          && !this.nodes.some((candidate) => candidate.id === node.config.attachedToId)) {
          errors.push(I18n.t('bpmn.boundary_required_named', { node: this.nameOf(node) }));
        }
        if (processBoundaryKind(node.type) && node.config.attachedToId) {
          const host = this.nodes.find((candidate) => candidate.id === node.config.attachedToId);
          const refusal = host?.repeat ? processBoundaryRefusals(this, processNodeKind(node.type)).get(host.id) : null;
          if (refusal === 'error_type' || refusal === 'escalation_type') {
            errors.push(I18n.t(`bpmn.boundary_attached_refused_${refusal}`, { node: this.nameOf(node), host: this.nameOf(host) }));
          }
        }
        const problem = node.type === 'bpmn_boundary_escalation' ? processEscalationPathProblem(this, node.id) : null;
        if (problem) errors.push(I18n.t(`bpmn.routing_warning_escalation_path_${ESCALATION_PATH_KEYS.includes(problem.reason) ? problem.reason : 'other'}`, { names: this.nameOf(node) }));
        if (!['bpmn_timer_start', 'bpmn_timer_catch', 'bpmn_boundary_timer'].includes(node.type)) continue;
        const [kind, timer] = Object.entries(node.config.timer)[0];
        if (kind === 'Date' && (!timer.at || !timer.at.trim())) {
          errors.push(I18n.t('bpmn.timer_date_required', { node: this.nameOf(node) }));
        }
        if (processBoundaryKind(node.type)) {
          const parent = this.nodes.find((candidate) => candidate.id === node.config.attachedToId);
          if (!parent || !(['bpmn_user_task', 'bpmn_service_task', 'bpmn_sub_process', 'bpmn_call_activity'].includes(parent.type)
            || ['bpmn_script_task', 'bpmn_send_task', 'bpmn_manual_task', 'bpmn_receive_task'].includes(parent.type))) {
            errors.push(I18n.t('bpmn.boundary_required_named', { node: this.nameOf(node) }));
          }
          if (!['Date', 'Duration', 'WorkingDuration'].includes(kind) || this.edges.some((edge) => edge.to_node === node.id)) {
            errors.push(I18n.t('bpmn.boundary_timer_invalid', { node: this.nameOf(node) }));
          }
        }
        const fields = kind === 'Daily'
          ? [['hour', 'timer_hour', 0, 23], ['minute', 'timer_minute', 0, 59]]
          : ['Duration', 'Cycle', 'WorkingDuration'].includes(kind) ? [['seconds', kind === 'WorkingDuration' ? 'timer_working_seconds' : 'timer_seconds', kind === 'Cycle' ? 300 : 1, 31536000]] : [];
        if (kind === 'WorkingDuration' && !selectedBody.workCalendar) {
          errors.push(I18n.t('bpmn.calendar_required'));
        }
        if (['Cycle', 'Daily'].includes(kind) && timer.totalFirings != null) fields.push(['totalFirings', 'timer_total', 1, 4294967295]);
        for (const [field, label, min, max] of fields) {
          if (!Number.isInteger(timer[field]) || timer[field] < min || timer[field] > max) {
            errors.push(I18n.t('bpmn.timer_number_invalid', { node: this.nameOf(node), field: I18n.t(`bpmn.${label}`), min, max }));
          }
        }
      }
      for (const node of this.nodes.filter((candidate) => candidate.type === 'bpmn_boundary_message')) {
        const parent = this.nodes.find((candidate) => candidate.id === node.config.attachedToId);
        if (!parent || !(['bpmn_user_task', 'bpmn_service_task', 'bpmn_sub_process', 'bpmn_call_activity'].includes(parent.type)
          || ['bpmn_script_task', 'bpmn_send_task', 'bpmn_manual_task', 'bpmn_receive_task'].includes(parent.type))) {
          errors.push(I18n.t('bpmn.boundary_required_named', { node: this.nameOf(node) }));
        }
      }
      for (const gateway of this.nodes.filter((candidate) => candidate.type === 'bpmn_event_based_gateway')) {
        const branches = this.edges.filter((edge) => edge.from_node === gateway.id)
          .map((edge) => this.nodes.find((node) => node.id === edge.to_node)).filter(Boolean);
        if (branches.some((node) => node.type === 'bpmn_receive_task')
          && branches.some((node) => node.type === 'bpmn_message_catch')) {
          errors.push(I18n.t('bpmn.event_gateway_receive_message_mix', { node: this.nameOf(gateway) }));
        }
        for (const branch of branches) {
          if (this.edges.filter((edge) => edge.to_node === branch.id).length !== 1
            || this.edges.filter((edge) => edge.from_node === branch.id).length !== 1) {
            errors.push(I18n.t('bpmn.event_gateway_branch_incoming', { node: this.nameOf(branch) }));
          }
          if (branch.type === 'bpmn_receive_task'
            && this.nodes.some((node) => processBoundaryKind(node.type) && node.config.attachedToId === branch.id)) {
            errors.push(I18n.t('bpmn.event_gateway_receive_boundary', { node: this.nameOf(branch) }));
          }
        }
      }
      return errors;
    }
    this._normalizeEdgePorts();
    const errors = [];
    const nodeById = new Map(this.nodes.map((n) => [n.id, n]));
    for (const edge of this.edges) {
      const from = nodeById.get(edge.from_node);
      const to = nodeById.get(edge.to_node);
      if (!from || !to) {
        errors.push(I18n.t('flows_builder.edge_dangling'));
        continue;
      }
      const fromTpl = this.templates.get(from.type);
      const toTpl = to ? this.templates.get(to.type) : null;
      const fromPort = edge.from_port || 'full';
      const toPort = edge.to_port || 'in';
      if (fromTpl && Array.isArray(fromTpl.outputPorts) && fromTpl.outputPorts.length > 0) {
        if (!fromTpl.outputPorts.includes(fromPort)) {
          errors.push(I18n.t('flows_builder.invalid_port', { node_type: this.nameOf(from), port: getPortName(fromPort) }));
        }
      }
      if (toTpl && Array.isArray(toTpl.inputPorts) && toTpl.inputPorts.length > 0) {
        if (!toTpl.inputPorts.includes(toPort)) {
          errors.push(I18n.t('flows_builder.invalid_port', { node_type: this.nameOf(to), port: getPortName(toPort) }));
        }
      }
    }
    // Integralnosc regionu petli (lustro backendowej R11): krawedz `loop_back`
    // musi laczyc wylacznie wezly tego samego `region`. To jest jedyny
    // dozwolony cykl - kazda inna krawedz wsteczna jest bledem.
    for (const edge of this.edges) {
      if (edge.kind !== 'loop_back') continue;
      const from = nodeById.get(edge.from_node);
      const to = nodeById.get(edge.to_node);
      if (!from || !to) continue; // juz zlapane wyzej jako dangling
      if (!from.region || from.region !== to.region) {
        errors.push(I18n.t('flows_builder.loop_back_cross_region'));
      }
    }

    // Wykrywanie cykli - DFS z kolorowaniem; zwracamy pojedynczy blad jesli
    // jakikolwiek cykl istnieje, bo lista cykli nie wnosi wiecej dla usera.
    // Krawedzie `loop_back` SA pomijane w grafie sasiedztwa: region petli ma
    // jedna jawna krawedz wsteczna, ktora backend (cache.rs Kahn) tez wylacza
    // z in-degree, wiec zewnetrzny DAG pozostaje acykliczny. Bez tego wyjatku
    // walidacja klienta odrzucalaby kazdy poprawny region.
    const adj = new Map();
    for (const e of this.edges) {
      if (e.kind === 'loop_back') continue;
      if (!adj.has(e.from_node)) adj.set(e.from_node, []);
      adj.get(e.from_node).push(e.to_node);
    }
    const WHITE = 0, GRAY = 1, BLACK = 2;
    const color = new Map(this.nodes.map((n) => [n.id, WHITE]));
    const dfs = (id) => {
      color.set(id, GRAY);
      for (const next of adj.get(id) || []) {
        const c = color.get(next);
        if (c === GRAY) return true;
        if (c === WHITE && dfs(next)) return true;
      }
      color.set(id, BLACK);
      return false;
    };
    for (const n of this.nodes) {
      if (color.get(n.id) === WHITE && dfs(n.id)) {
        errors.push(I18n.t('flows_builder.cycle_detected'));
        break;
      }
    }
    return errors;
  }

  /** What keeps the protection blocks from being saved, one sentence for each. */
  protectionProblems() {
    return this.nodes.filter((node) => node.type === 'data_protection').map((node) => protectionProblem(this.nameOf(node), node.config)).filter(Boolean);
  }

  // An edge saved under a port name the block no longer has goes to the port of
  // the same type, else to the first one, so it is drawn where it can be read.
  _normalizeEdgePorts() {
    if (this.mode === 'bpmn') return;
    for (const edge of this.edges) {
      const from = this.node(edge.from_node);
      const to = this.node(edge.to_node);
      const outputs = from ? this._ports(from, 'out') : [];
      if (from) {
        const wanted = edge.from_port || 'full';
        const named = (name) => outputs.some((port) => port.name === name);
        if (named(wanted)) edge.from_port = wanted;
        else if (outputs.length === 1) edge.from_port = outputs[0].name;
        else if (named('full')) edge.from_port = 'full';
      }
      if (to) {
        const inputs = this._ports(to, 'in');
        const wanted = edge.to_port || 'in';
        const type = (outputs.find((port) => port.name === edge.from_port)?.type || 'any').toLowerCase();
        const port = inputs.find((entry) => entry.name === wanted) ?? (inputs.length === 1 ? inputs[0]
          : inputs.find((entry) => entry.name === 'in') ?? inputs.find((entry) => (entry.type || 'any').toLowerCase() === type) ?? inputs[0]);
        if (port) edge.to_port = port.name;
      }
    }
  }

  _clearRemovedDefaults() {
    if (this.mode !== 'bpmn') return;
    const ids = new Set(this.edges.map((edge) => edge.id));
    for (const node of this.nodes) {
      if (['bpmn_exclusive_gateway', 'bpmn_inclusive_gateway'].includes(node.type) && !ids.has(node.config.defaultFlowId)) node.config.defaultFlowId = null;
    }
  }

  updateEdge(id, patch) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    const edge = this.edges.find((value) => value.id === id);
    if (!edge || Object.entries(patch).every(([key, value]) => edge[key] === value)) return;
    Object.assign(edge, patch);
    this._changed();
  }

  // The way an arrow is stored: as its author drew it while nothing it depends
  // on has changed, else as it is drawn now.
  _processEdgePoints(edge) {
    if (this._storedRoute(edge) && (this._layout.keep[edge.id] || !this._edited)) return structuredClone(edge.waypoints);
    const from = this.node(edge.from_node);
    const to = this.node(edge.to_node);
    const points = this._layout.routes[edge.id]
      ?? [this._portPoint(from ?? { x: 0, y: 0, width: 0, height: 0, type: '' }, 'full', 'out'), this._portPoint(to ?? { x: 0, y: 0, width: 0, height: 0, type: '' }, 'in', 'in')].map(({ x, y }) => [x, y]);
    return points.map(([x, y]) => ({ x: Math.round(x / this.scale), y: Math.round(y / this.scale) }));
  }

  // -------------------------------------------------------------------------
  // History
  // -------------------------------------------------------------------------
  /** Ends every change: one step of the history, a fresh drawing, a word to the screen. */
  _changed(edit = null) {
    this._edited = true;
    if (this.mode !== 'bpmn') nameFields(this, (node) => this.nameOf(node));
    this._pushHistory(edit);
    this.render();
    this._announce();
  }

  /** Ends a change that moved, added or removed something: the lanes follow the steps. */
  _geometryChanged() {
    this._settleLanes();
    this._changed();
  }

  // A text is taken over while it is typed; `edit` names that visit to the field,
  // and all of it stays one step until something else is done.
  _pushHistory(edit = null) {
    const goesOn = edit !== null && edit === this._openEdit;
    this._openEdit = edit;
    // A new step cuts off what was undone before it. A process snapshot is the
    // whole model: the body being viewed is not part of the step, so an undo
    // never moves the author between bodies.
    this.history = this.history.slice(0, this.historyIndex + (goesOn ? 0 : 1));
    this.history.push(structuredClone(this.mode === 'bpmn'
      ? { processModel: this.getData() } : { nodes: this.nodes, edges: this.edges }));
    if (this.history.length > MAX_HISTORY) this.history.shift();
    this.historyIndex = this.history.length - 1;
  }

  undo() {
    if (this.readOnly || this.historyIndex <= 0) return;
    this._restoreHistory(this.historyIndex - 1);
  }

  redo() {
    if (this.readOnly || this.historyIndex >= this.history.length - 1) return;
    this._restoreHistory(this.historyIndex + 1);
  }

  // A process step restores the model and redraws the scope that is on screen;
  // only when that scope no longer exists (the step removed the sub-process or
  // body being viewed) does the view climb to the nearest one that does. A step
  // that left the shown scope unchanged says where it happened instead of
  // looking like a dead button.
  _restoreHistory(index) {
    const forward = index > this.historyIndex;
    this.historyIndex = index;
    this._openEdit = null;
    const snap = structuredClone(this.history[index]);
    let hidden = false;
    let settingsChanged = false;
    if (this.mode === 'bpmn') {
      const before = this.getData();
      const model = snap.processModel;
      const known = model.processId === this.selectedProcessId
        || (model.additionalProcesses || []).some((body) => body.processId === this.selectedProcessId);
      const processId = known ? this.selectedProcessId : model.processId;
      let path = known ? [...this.processPath] : [];
      for (; path.length > 0; path = path.slice(0, -1)) {
        try { processBody(model, path, processId); break; } catch (_) { /* sub-process is gone */ }
      }
      const graph = processToCanvas(model, path, processId);
      this.processModel = model;
      this.processPath = path;
      this.selectedProcessId = processId;
      this.nodes = graph.nodes;
      this.edges = graph.edges;
      this.scale = graph.scale;
      try { hidden = JSON.stringify(processToCanvas(before, path, processId)) === JSON.stringify(graph); } catch (_) { /* the scope is new */ }
      // What changed instead of the drawing: the settings of the process (zone,
      // calendar, variables, declarations), which have no place on the canvas.
      const withoutDrawing = (full) => JSON.stringify(full, (key, value) => (['nodes', 'sequenceFlows', 'diagram'].includes(key) ? undefined : value));
      settingsChanged = hidden && withoutDrawing(before) !== withoutDrawing(model);
    } else {
      this.nodes = snap.nodes;
      this.edges = snap.edges;
    }
    this._edited = index > 0;
    if (this.mode === 'bpmn') this.onModelReplace(true);
    this.selectedIds.clear();
    this.selectedEdgeId = null;
    this.onSelect(null);
    this.render();
    this.onChange();
    if (hidden) toast(I18n.t(settingsChanged ? (forward ? 'bpmn.redo_settings' : 'bpmn.undo_settings') : 'bpmn.undo_elsewhere'), 'info');
  }

  // -------------------------------------------------------------------------
  // Settings of the process
  // -------------------------------------------------------------------------
  // -------------------------------------------------------------------------
  // CRUD nody / krawędzie
  // -------------------------------------------------------------------------
  updateProcessTimezone(value) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    const body = processBody(this.processModel, [], this.selectedProcessId);
    const zone = String(value ?? '').trim();
    const canonical = processTimezoneCanonical(zone);
    if (canonical === null) return;
    if (canonical === '') delete body.timerTimezone;
    else body.timerTimezone = canonical;
    this._changed();
  }

  /** The fields every case of the process carries; they belong to the whole model, not to one of its bodies. */
  updateProcessFields(fields) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    if (fields.length) this.processModel.fields = structuredClone(fields);
    else delete this.processModel.fields;
    this._changed();
  }

  /** How an answer of a field is shown: the application names the options of its own form. */
  get optionName() { return optionNamer(this.processModel, this.opts.processOptions?.forms); }

  /** Changes any part of the whole model, in every body, as one step of the history. */
  editModel(edit) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    this.getData();
    edit(this.processModel);
    this._loadBody();
    this._normalizeNodeLabels();
    this._changed();
    this.render();
    this.onSelect(this.selectedIds.size === 1 ? this.node([...this.selectedIds][0]) : null, null, { quiet: true });
  }

  updateProcessVariables(values) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    this.getData();
    processBody(this.processModel, this.processPath, this.selectedProcessId).variables = structuredClone(values);
    this._changed();
  }

  updateProcessCalendar(calendar) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    const body = processBody(this.processModel, [], this.selectedProcessId);
    if (calendar === null) {
      delete body.workCalendar;
      delete body.calendarPin;
    } else {
      body.workCalendar = structuredClone(calendar);
    }
    this._changed();
  }

  updateProcessDeclarations({ messages, errors, escalations, signals = [], targetNamespace }) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    this.processModel.messages = structuredClone(messages);
    this.processModel.errors = structuredClone(errors);
    this.processModel.escalations = structuredClone(escalations);
    if (signals.length) this.processModel.signals = structuredClone(signals);
    else delete this.processModel.signals;
    if (targetNamespace) this.processModel.targetNamespace = targetNamespace;
    else delete this.processModel.targetNamespace;
    this._changed();
  }

  updateProcessModeling({ modeling, modelingShapes, modelingEdges, collaboration, dataStores }) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    this.getData();
    const body = processBody(this.processModel, this.processPath, this.selectedProcessId);
    if (modeling) body.modeling = structuredClone(modeling);
    else delete body.modeling;
    if (modelingShapes.length) body.diagram.modelingShapes = structuredClone(modelingShapes);
    else delete body.diagram.modelingShapes;
    if (modelingEdges.length) body.diagram.modelingEdges = structuredClone(modelingEdges);
    else delete body.diagram.modelingEdges;
    if (collaboration) this.processModel.collaboration = structuredClone(collaboration);
    else delete this.processModel.collaboration;
    if (dataStores.length) this.processModel.dataStores = structuredClone(dataStores);
    else delete this.processModel.dataStores;
    this._changed();
  }

  adoptPublishedProcessModel(model) {
    if (this.mode !== 'bpmn') return;
    this.processModel = structuredClone(model);
    for (const snapshot of this.history) {
      for (const body of [snapshot.processModel, ...(snapshot.processModel.additionalProcesses || [])]) {
        const published = [model, ...(model.additionalProcesses || [])]
          .find((candidate) => candidate.processId === body.processId);
        if (published && body.workCalendar) body.calendarPin = structuredClone(published.calendarPin ?? null);
      }
    }
    if (this.historyIndex >= 0) {
      this.history[this.historyIndex].processModel = structuredClone(model);
    }
  }

  // -------------------------------------------------------------------------
  // Steps
  // -------------------------------------------------------------------------
  /**
   * Adds a block. `from` (with `port`) = the step it stands after, `edge` = the
   * arrow it stands on, `at` = where its middle goes; without any of them it
   * takes a free place in the middle of what is seen. Returns the node, or null
   * when it cannot be added there.
   */
  addStep(template, { from = null, port = null, edge = null, at = null } = {}) {
    if (this.readOnly) return null;
    const process = this.mode === 'bpmn';
    const type = template.nodeType;
    if (process && this.processPath.length > 0 && ['bpmn_timer_start', 'bpmn_message_start'].includes(type)) return null;
    if (process && this.processPath.length >= 3 && type === 'bpmn_sub_process') return null;
    let config = {};
    try { config = JSON.parse(template.defaultConfig || '{}'); } catch { /* a template without defaults */ }
    const node = { id: nodeId(), type, label: this.presetTypes.has(type) ? String(template.label || '') : '', x: 0, y: 0, config };
    if (process) {
      node.config = { ...processNodeConfig(processNodeKind(type)), ...structuredClone(template.preset ?? {}) };
      if (template.preset) node.label = String(template.label || '');
      if (type === 'bpmn_user_task') { const work = newWork(this.getData()); node.config = { ...node.config, work, outputMapping: workMapping(work) }; }
      node.width = 2 * Math.round(template.width * DRAWING_SCALE / 2);
      node.height = 2 * Math.round(template.height * DRAWING_SCALE / 2);
      if (processBoundaryKind(type)) return this._addBoundary(node, from, at);
    }
    const target = this.edges.find((candidate) => candidate.id === edge) ?? null;
    let before = this.node(from);
    if (before && (!this._ports(before, 'out').length || !this._ports(node, 'in').length)) before = null;
    // An end dropped on an arrow would cut off what the arrow leads to, so it lands beside it.
    if (target && this._ports(node, 'in').length && (!at || this._ports(node, 'out').length)) this._insertOn(target, node, at);
    else if (before) this._addAfter(before, node, port, at);
    else {
      const { w, h } = this._size(node);
      const place = at ?? this._middleOfView();
      this._put(node, at ? { x: place.x - w / 2, y: place.y - h / 2 } : this._freeSpot(w, h, place.x - w / 2, place.y - h / 2));
      this.nodes.push(node);
      this._keepApart(new Set([node.id]));
    }
    this._geometryChanged();
    this.selectNode(node.id);
    // The step it now leads to comes into view with it, and it itself last: where both do not fit, it wins.
    const next = this.edges.find((candidate) => candidate.from_node === node.id);
    if (next) this.revealNode(next.to_node);
    this.revealNode(node.id);
    return node;
  }

  _middleOfView() {
    const rect = this.root.getBoundingClientRect();
    const point = this._clientToWorld(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return { x: finite(point.x), y: finite(point.y) };
  }

  // Puts a step on the grid by its centre (a process) or its corner (a flow), inside the lanes; in a row or a
  // column it takes the place of its neighbour, on the grid or not, so the arrows between them are straight.
  _put(node, { x, y }, { row = false, column = false } = {}) {
    const { w, h } = this._size(node);
    const [ax, ay] = this.mode === 'bpmn' ? [w / 2, h / 2] : [0, 0];
    node.x = column ? x : snap(x + ax) - ax;
    node.y = row ? y : snap(y + ay) - ay;
    if (this.mode !== 'bpmn') return;
    const { left, up, down } = this._dragLimits([[node, node.x, node.y]]);
    node.x += Math.max(0, left);
    node.y += Math.min(Math.max(0, up), down);
  }

  // The nearest place right of the wanted one where a step touches nothing.
  _freeSpot(w, h, x, y, within = null) {
    const process = this.mode === 'bpmn';
    const [mx, my, row] = process ? [14, 14, 90] : [GAP.flow, 30, 120];
    const boxes = [...this.nodes.filter((node) => !processBoundaryKind(node.type)).map((node) => this._box(node)), ...this._modelingItems()];
    const taken = (left, top) => boxes.some((box) => left < box.x + box.w + mx && left + w > box.x - mx && top < box.y + box.h + my && top + h > box.y - my);
    for (let step = 0; step < 80; step += 1) {
      for (const shift of [0, row, -row]) {
        const top = y + shift;
        if (within && (top < within.y + 4 || top + h > within.y + within.height - 4)) continue;
        if (!taken(x + step * 40, top)) return { x: x + step * 40, y: top };
      }
    }
    return { x: Math.max(...boxes.map((box) => box.x + box.w)) + GAP[this.mode], y };
  }

  // A flow written by hand, by a program or in an older editor may have its blocks side by side with no room for an
  // arrow, or all in one place. What stands right of (or below) a crowded block moves on together, so the columns and
  // rows of the author stay; a flow with enough room is not touched.
  _spread() {
    const boxes = this.nodes.map((node) => ({ node, ...this._size(node) }));
    const across = (a, b) => a.node.x < b.node.x + b.w && b.node.x < a.node.x + a.w;
    const level = (a, b) => a.node.y < b.node.y + b.h && b.node.y < a.node.y + a.h;
    const same = (a, b) => a.node.x === b.node.x && a.node.y === b.node.y;
    const pass = (axis, size, gap, crowds) => {
      boxes.sort((a, b) => a.node[axis] - b.node[axis]);
      boxes.forEach((box, at) => {
        const before = boxes.slice(0, at).filter((other) => crowds(other, box));
        const by = Math.ceil(Math.max(0, ...before.map((other) => other.node[axis] + other[size] + gap - box.node[axis])) / GRID) * GRID;
        if (!by) return;
        const line = box.node[axis];
        const onward = before.some((other) => same(other, box)) ? boxes.slice(at) : boxes.filter((other) => other.node[axis] >= line);
        for (const { node } of onward) node[axis] += by;
      });
    };
    // Two in one column are told apart by their rows, unless they are in one place.
    pass('x', 'w', GAP.flow, (a, b) => level(a, b) && (a.node.x !== b.node.x || same(a, b)));
    pass('y', 'h', ROW_GAP, across);
  }

  // Blocks let go too close to others slide off the shortest way: under another a block cannot be read, and between
  // two that touch an arrow has no room.
  _keepApart(ids) {
    if (this.mode === 'bpmn') return;
    const boxes = this.nodes.map((node) => ({ id: node.id, ...this._box(node) }));
    const moved = boxes.filter((box) => ids.has(box.id));
    const others = boxes.filter((box) => !ids.has(box.id));
    const crowded = ([dx, dy]) => moved.some((box) => others.some((other) => box.x + dx < other.x + other.w + GAP.flow && box.x + dx + box.w > other.x - GAP.flow
      && box.y + dy < other.y + other.h + ROW_GAP && box.y + dy + box.h > other.y - ROW_GAP));
    if (!crowded([0, 0])) return;
    const outward = (by) => Math.sign(by) * Math.ceil(Math.abs(by) / GRID) * GRID;
    const [dx, dy] = moved.flatMap((box) => others.flatMap((other) => [
      [outward(other.x + other.w + GAP.flow - box.x), 0], [outward(other.x - GAP.flow - box.w - box.x), 0],
      [0, outward(other.y + other.h + ROW_GAP - box.y)], [0, outward(other.y - ROW_GAP - box.h - box.y)],
    ])).sort((a, b) => Math.abs(a[0] + a[1]) - Math.abs(b[0] + b[1])).find((by) => !crowded(by));
    for (const node of this.nodes) if (ids.has(node.id)) { node.x += dx; node.y += dy; }
  }

  _laneOf(node) {
    return this.mode === 'bpmn' ? laneAt(laneRows(this._body(), this.scale), node.x + node.width / 2, node.y + node.height / 2) : null;
  }

  // Where the step after `before` starts, in line with it.
  _placeAfter(before, node) {
    const from = this._box(before);
    const { w, h } = this._size(node);
    const y = this.mode === 'bpmn' ? from.y + from.h / 2 - h / 2 : from.y;
    // Ways out of one decision end in one column.
    const beside = isGateway(before.type) && this.edges.filter((edge) => edge.from_node === before.id && edge.kind !== 'loop_back').map((edge) => this._box(this.node(edge.to_node))).find((box) => box.x > from.x + from.w);
    return { x: beside ? Math.max(from.x + from.w + this._gapAfter(before), beside.x + (beside.w - w) / 2) : from.x + from.w + this._gapAfter(before), y, w, h, column: !!beside };
  }

  _gapAfter(node) { return this.mode === 'bpmn' && isGateway(node.type) ? WAY_GAP : GAP[this.mode]; }

  // Moves what stands right of `from` out of the way of a step that needs `room`.
  _makeRoom(from, to, room) {
    const free = to.x - (from.x + this._size(from).w);
    if (to.x <= from.x || free >= room) return;
    const by = Math.ceil((room - free) / GRID) * GRID;
    const line = to.x;
    for (const node of this.nodes) if ((this._host(node) ?? node).x >= line && node !== from) node.x += by;
  }

  _insertOn(edge, node, at = null) {
    const from = this.node(edge.from_node);
    const to = this.node(edge.to_node);
    const { w, h } = this._size(node);
    const forward = to.x >= from.x + this._size(from).w;
    if (forward) {
      const gap = this._gapAfter(from);
      const room = w + gap + this._gapAfter(node);
      this._makeRoom(from, to, room);
      const { x, w: width } = this._box(from);
      const row = this._placeAfter(from, node).y;
      // Dropped away from the row of the step before, as in another lane, it stays where it was let go.
      if (at && Math.abs(at.y - h / 2 - row) > h) this._put(node, this._freeSpot(w, h, at.x - w / 2, at.y - h / 2));
      else this._put(node, { x: x + width + gap + (to.x - x - width - room) / 2, y: row }, { row: true });
    } else {
      const points = this._layout.routes[edge.id];
      const [x, y] = points?.[Math.floor(points.length / 2)] ?? [from.x, from.y + h];
      this._put(node, this._freeSpot(w, h, x - w / 2, y - h / 2));
    }
    if (from.region && from.region === to.region) node.region = from.region;
    this.nodes.push(node);
    const [, into] = this._fitPorts(from, node, edge.from_port);
    const next = { ...edge, id: edgeId(), from_node: node.id, condition: this.mode === 'bpmn' ? null : undefined, waypoints: undefined, originalEndpoints: undefined };
    const { to_port: toPort } = edge;
    edge.to_node = node.id;
    edge.to_port = into;
    delete edge.waypoints;
    if (!this._ports(node, 'out').length) return;
    const [out] = this._fitPorts(node, to, null, toPort);
    this.edges.push(this._edge(next, node.id, to.id, out, toPort));
    moveField(to, { from: from.id, port: edge.from_port }, { from: node.id, port: out });
    if (edge.kind === 'loop_back') delete edge.kind;
  }

  _addAfter(before, node, port, at) {
    const { w, h } = this._size(node);
    const next = this.edges.filter((edge) => edge.from_node === before.id && edge.kind !== 'loop_back');
    // In a row the new step comes in between; only a decision has several ways out.
    if (this.mode === 'bpmn' && next.length === 1 && !at && !isGateway(before.type) && this._ports(node, 'out').length) { this._insertOn(next[0], node); return; }
    if (at) this._put(node, { x: at.x, y: at.y - h / 2 });
    else {
      const wanted = this._placeAfter(before, node);
      const spot = this._freeSpot(w, h, wanted.x, wanted.y, this._laneOf(before));
      this._put(node, spot, { row: spot.y === wanted.y, column: wanted.column && spot.x === wanted.x });
    }
    if (before.region) node.region = before.region;
    this.nodes.push(node);
    if (at) this._keepApart(new Set([node.id]));
    this._join(before, node, port);
  }

  // An event for the edge of a step: on the one it was dropped on, or the selected one.
  _addBoundary(node, from, at) {
    const host = at ? this._boundaryHostAt(node, at) : this.node(from);
    const refusal = host && processBoundaryRefusals(this, processNodeKind(node.type)).get(host.id);
    if (!host || !isProcessCard(host.type) || refusal) {
      toast(refusal ? I18n.t(`bpmn.boundary_refused_${refusal}`, { node: this.nameOf(host) }) : I18n.t(at ? 'bpmn.boundary_drop_on_step' : 'bpmn.boundary_select_step'), refusal ? 'warning' : 'info');
      return null;
    }
    node.config.attachedToId = host.id;
    if (!this._placeNewBoundary(node, host, at)) {
      toast(I18n.t('bpmn.boundary_no_room', { node: this.nameOf(host) }), 'warning');
      return null;
    }
    this.nodes.push(node);
    this._geometryChanged();
    this.selectNode(node.id);
    this.revealNode(node.id);
    return node;
  }

  _boundaryHostAt(node, point) {
    const margin = node.width;
    const distance = (box) => Math.hypot(Math.max(box.x - point.x, 0, point.x - box.x - box.width), Math.max(box.y - point.y, 0, point.y - box.y - box.height));
    return this.nodes.filter((candidate) => isProcessCard(candidate.type) && distance(candidate) <= margin)
      .sort((a, b) => distance(a) - distance(b))[0] ?? null;
  }

  /**
   * Attaches a new error or escalation boundary event to a Service task as one
   * undo step. `ref` is the declaration it catches, null for any. The event is
   * named after the code it catches so the table and the canvas read the same.
   */
  addBoundaryNode(parentId, type, ref = null) {
    if (this.readOnly || this.mode !== 'bpmn') return null;
    const parent = this.node(parentId);
    if (!parent || parent.type !== 'bpmn_service_task'
      || !['bpmn_boundary_error', 'bpmn_boundary_escalation'].includes(type)) return null;
    const declarations = type === 'bpmn_boundary_error'
      ? { list: this.processModel.errors, id: 'errorId', code: 'errorCode' }
      : { list: this.processModel.escalations, id: 'escalationId', code: 'escalationCode' };
    const code = ref == null ? null : (declarations.list || []).find((entry) => entry[declarations.id] === ref)?.[declarations.code] ?? null;
    const node = {
      id: nodeId(), type, label: processHandlerName(type, code), x: parent.x, y: parent.y, ...this._boundarySize(type),
      config: { ...processNodeConfig(processNodeKind(type)), attachedToId: parentId,
        ...(type === 'bpmn_boundary_error' ? { errorRef: ref } : { escalationRef: ref }) },
    };
    if (!this._placeNewBoundary(node, parent)) return null;
    this.nodes.push(node);
    this._geometryChanged();
    return node;
  }

  _boundarySize(type) {
    const { width = 40, height = 40 } = this.templates.get(type) ?? {};
    return { width: 2 * Math.round(width * DRAWING_SCALE / 2), height: 2 * Math.round(height * DRAWING_SCALE / 2) };
  }

  // The places on the border of a step an event can take, in the order they
  // fill: along the bottom from the left, then along the top. The sides belong
  // to the arrows, so a step has room for a fixed number of events.
  _freeBoundarySlots(parent, size, ignore = null) {
    const pitch = size.width + 6;
    const start = parent.x + 12;
    const count = Math.max(1, Math.floor((parent.width - 24 - size.width) / pitch) + 1);
    const centres = Array.from({ length: count }, (_, index) => start + size.width / 2 + index * pitch);
    const siblings = this.nodes.filter((node) => node !== ignore && processBoundaryKind(node.type) && node.config.attachedToId === parent.id);
    return [parent.y + parent.height, parent.y].flatMap((y) => centres.map((x) => [x, y]))
      .filter(([x, y]) => !siblings.some((other) => Math.abs(other.x + other.width / 2 - x) < size.width + 2 && Math.abs(other.y + other.height / 2 - y) < size.height));
  }

  /** How many more boundary events fit on the border of a step. */
  boundaryRoom(parentId) {
    const parent = this.node(parentId);
    return parent ? this._freeBoundarySlots(parent, this._boundarySize('bpmn_boundary_error')).length : 0;
  }

  // False when the border is full: nothing is placed on top of another event.
  _placeNewBoundary(node, parent, near = null) {
    const slots = this._freeBoundarySlots(parent, node, node);
    if (!slots.length) return false;
    if (near) slots.sort((a, b) => Math.hypot(a[0] - near.x, a[1] - near.y) - Math.hypot(b[0] - near.x, b[1] - near.y));
    node.x = Math.round(slots[0][0] - node.width / 2);
    node.y = Math.round(slots[0][1] - node.height / 2);
    return true;
  }

  // A boundary event let go near a step stays on it; anywhere else it goes back.
  _attachBoundary(node) {
    const centre = { x: node.x + node.width / 2, y: node.y + node.height / 2 };
    const host = this._boundaryHostAt(node, centre);
    if (!host) return false;
    const refusal = processBoundaryRefusals(this, processNodeKind(node.type)).get(host.id);
    if (refusal) {
      toast(I18n.t(`bpmn.boundary_refused_${refusal}`, { node: this.nameOf(host) }), 'warning');
      return false;
    }
    if (!this._placeNewBoundary(node, host, centre)) return false;
    node.config = { ...node.config, attachedToId: host.id };
    return true;
  }

  updateNodeConfig(id, patch, edit = null) {
    if (this.readOnly) return;
    const node = this.node(id);
    if (!node) return;
    // Fields report a change while they are being filled in; without a check
    // every one would be a step of the history.
    const now = (key) => (key === 'repeat' ? node.repeat : key === 'activityIo' ? node.activityIo : node.config?.[key]);
    if (Object.keys(patch).every((key) => now(key) === patch[key])) return;
    for (const key of ['repeat', 'activityIo']) {
      if (!Object.hasOwn(patch, key)) continue;
      if (patch[key] == null) delete node[key];
      else node[key] = structuredClone(patch[key]);
    }
    const config = Object.fromEntries(Object.entries(patch).filter(([key]) => key !== 'repeat' && key !== 'activityIo'));
    if (node.type === 'bpmn_call_activity' && (Object.hasOwn(config, 'localBody') || Object.hasOwn(config, 'calledDefinitionId'))) {
      node.config = { inputMapping: node.config.inputMapping, outputMapping: node.config.outputMapping, ...config };
    } else {
      node.config = { ...node.config, ...config };
    }
    if (node.type === COMBINE && Object.hasOwn(patch, 'result')) this._refitLines(node);
    if (processBoundaryKind(node.type) && Object.hasOwn(patch, 'attachedToId')) {
      const parent = this.node(node.config.attachedToId);
      if (parent) this._placeNewBoundary(node, parent);
      this._geometryChanged();
    } else {
      this._changed(edit);
    }
  }

  updateNodeLabel(id, label) {
    if (this.readOnly) return;
    const node = this.node(id);
    if (!node || (node.label || '') === (label || '')) return;
    node.label = label;
    this._changed();
  }

  _normalizeNodeLabels() {
    if (this.mode === 'bpmn') return;
    for (const node of this.nodes) {
      // The label of a preset is the only trace of which one was chosen.
      if (!this.presetTypes.has(node.type) && isAutoNodeLabel(node.label, node.type, this.templates.get(node.type)?.label)) node.label = '';
    }
  }

  /** Removes steps with what hangs on them. A row that loses one step in the middle closes up. */
  removeNodes(ids) {
    if (this.readOnly) return;
    const gone = new Set(ids);
    if (this.mode === 'bpmn') for (const node of this.nodes) if (processBoundaryKind(node.type) && gone.has(node.config.attachedToId)) gone.add(node.id);
    if (ids.length === 1) this._closeRow(ids[0]);
    this.nodes = this.nodes.filter((node) => !gone.has(node.id));
    this.edges = this.edges.filter((edge) => !gone.has(edge.from_node) && !gone.has(edge.to_node));
    this._clearRemovedDefaults();
    this.selectedIds.clear();
    this._geometryChanged();
    this.onSelect(null);
  }

  _closeRow(id) {
    const incoming = this.edges.filter((edge) => edge.to_node === id && edge.kind !== 'loop_back');
    const outgoing = this.edges.filter((edge) => edge.from_node === id && edge.kind !== 'loop_back');
    if (outgoing.length !== 1 || !incoming.length || (this.mode !== 'bpmn' && incoming.length > 1)) return;
    const [{ to_node: next, to_port: into }] = outgoing;
    for (const edge of incoming) {
      if (edge.from_node === next || this.edges.some((other) => other.from_node === edge.from_node && other.to_node === next)) continue;
      const [from, to] = [this.node(edge.from_node), this.node(next)];
      if (!from || !to || this._typeRefusal(from, to, edge.from_port, into)) continue;
      edge.to_node = next;
      edge.to_port = into;
      delete edge.waypoints;
      moveField(to, { from: id, port: outgoing[0].from_port }, { from: from.id, port: edge.from_port });
    }
  }

  duplicateNodes(ids) {
    if (this.readOnly) return;
    const sources = ids.map((id) => this.node(id)).filter(Boolean);
    if (!sources.length) return;
    const boxes = sources.map((node) => this._box(node));
    const x = Math.min(...boxes.map((box) => box.x));
    const y = Math.min(...boxes.map((box) => box.y));
    const w = Math.max(...boxes.map((box) => box.x + box.w)) - x;
    const h = Math.max(...boxes.map((box) => box.y + box.h)) - y;
    const spot = this._freeSpot(w, h, x + 30, y + h + 40);
    const [dx, dy] = [snap(spot.x - x), snap(spot.y - y)];
    const copies = new Map();
    const clones = sources.map((node) => {
      const { stored, ...rest } = node;
      const clone = { ...rest, id: nodeId(), x: node.x + dx, y: node.y + dy, config: structuredClone(node.config),
        ...(node.repeat == null ? {} : { repeat: structuredClone(node.repeat) }),
        ...(node.activityIo == null ? {} : { activityIo: cloneProcessActivityIo(node.activityIo) }) };
      copies.set(node.id, clone.id);
      if (['bpmn_exclusive_gateway', 'bpmn_inclusive_gateway'].includes(clone.type)) clone.config.defaultFlowId = null;
      if (clone.type === 'bpmn_sub_process') clone.config.body = cloneProcessBody(clone.config.body);
      return clone;
    });
    const alone = clones.filter((clone) => processBoundaryKind(clone.type) && !copies.has(clone.config.attachedToId));
    for (const clone of clones) if (processBoundaryKind(clone.type)) clone.config.attachedToId = copies.get(clone.config.attachedToId) ?? clone.config.attachedToId;
    this.nodes.push(...clones);
    // A decision kept under the name another task uses would overwrite it.
    for (const { config } of clones) {
      if (!config.work) continue;
      config.work.outcomeVariable = freeOutcomeVariable(this.getData());
      config.outputMapping = workMapping(config.work, config.outputMapping);
    }
    for (const clone of alone) { const parent = this.node(clone.config.attachedToId); if (parent) this._placeNewBoundary(clone, parent); }
    this.selectedIds = new Set(clones.map((clone) => clone.id));
    this.selectedEdgeId = null;
    this._geometryChanged();
    if (clones.length === 1) { this.selectNode(clones[0].id); this.revealNode(clones[0].id); } else this.onSelect(null);
  }

  deleteSelected() {
    if (this.readOnly) return;
    if (this.selectedIds.size > 0) { this.removeNodes([...this.selectedIds]); return; }
    if (!this.selectedEdgeId) return;
    this.edges = this.edges.filter((edge) => edge.id !== this.selectedEdgeId);
    this._clearRemovedDefaults();
    this.selectedEdgeId = null;
    this._changed();
    this.onSelect(null);
  }

  // -------------------------------------------------------------------------
  // Selection
  // -------------------------------------------------------------------------
  /** `quiet` = chosen on the way to something else (a drag, the first tap): the screen need not open the settings. */
  selectNode(id, { additive = false, quiet = false } = {}) {
    if (!additive) this.selectedIds.clear();
    if (id && additive && this.selectedIds.has(id)) this.selectedIds.delete(id);
    else if (id) this.selectedIds.add(id);
    this.selectedEdgeId = null;
    this._applySelectionClasses();
    this.onSelect(this.selectedIds.size === 1 ? this.node([...this.selectedIds][0]) : null, undefined, { quiet });
  }

  selectEdge(id) {
    this.selectedIds.clear();
    this.selectedEdgeId = id;
    this._applySelectionClasses();
    this.onSelect(null, this.edges.find((edge) => edge.id === id));
  }

  clearSelection() {
    this.selectedIds.clear();
    this.selectedEdgeId = null;
    this._applySelectionClasses();
    this.onSelect(null);
  }

  // -------------------------------------------------------------------------
  // Connections
  // -------------------------------------------------------------------------
  // Ports for a connection that names none: the first way out, and the way in that takes its type.
  _fitPorts(from, to, fromPort = null, toPort = null) {
    const outputs = this._ports(from, 'out');
    const inputs = this._ports(to, 'in');
    const out = fromPort ?? outputs[0]?.name ?? 'full';
    const type = outputs.find((port) => port.name === out)?.type;
    const into = toPort ?? (inputs.find((port) => port.type === type) ?? inputs.find((port) => arePortTypesCompatible(type, port.type)) ?? inputs[0])?.name ?? 'in';
    return [out, into];
  }

  // A block that now gives another kind of data keeps its lines: each goes to the input that takes it, where there is one.
  _refitLines(from) {
    for (const edge of this.edges.filter((line) => line.from_node === from.id)) {
      const to = this.node(edge.to_node);
      if (!this._typeRefusal(from, to, edge.from_port, edge.to_port)) continue;
      const [, into] = this._fitPorts(from, to, edge.from_port);
      if (!this._typeRefusal(from, to, edge.from_port, into)) edge.to_port = into;
    }
  }

  /** The blocks a line of `node` leads to although they do not take what it gives. */
  refusedBy(node) {
    return this.edges.filter((edge) => edge.from_node === node.id).map((edge) => [this.node(edge.to_node), edge])
      .filter(([to, edge]) => this._typeRefusal(node, to, edge.from_port, edge.to_port)).map(([to]) => to);
  }

  _typeRefusal(from, to, fromPort, toPort) {
    const output = this._ports(from, 'out').find((port) => port.name === fromPort);
    const input = this._ports(to, 'in').find((port) => port.name === toPort);
    if (!output) return I18n.t('flows_builder.invalid_port', { node_type: this.nameOf(from), port: getPortName(fromPort) });
    if (!input) return I18n.t('flows_builder.invalid_port', { node_type: this.nameOf(to), port: getPortName(toPort) });
    return arePortTypesCompatible(output.type, input.type) ? '' : I18n.t('flows_builder.invalid_port_type', { from_type: getPortName(output.type), to_type: getPortName(input.type) });
  }

  // Whether an arrow from→to would close a circle of arrows that go forward.
  _closesCircle(fromId, toId) {
    const seen = new Set();
    const waiting = [toId];
    while (waiting.length) {
      const id = waiting.pop();
      if (id === fromId) return true;
      if (seen.has(id)) continue;
      seen.add(id);
      for (const edge of this.edges) if (edge.from_node === id && edge.kind !== 'loop_back') waiting.push(edge.to_node);
    }
    return false;
  }

  /** Why two steps cannot be joined, in words for the person drawing; empty when they can. */
  connectionRefusal(fromId, toId, fromPort = null, toPort = null) {
    const from = this.node(fromId);
    const to = this.node(toId);
    if (!from || !to || from === to) return I18n.t('flows_builder.connect_nothing');
    if (!this._ports(from, 'out').length) return I18n.t('flows_builder.connect_no_output', { node: this.nameOf(from) });
    if (!this._ports(to, 'in').length) return I18n.t('flows_builder.connect_no_input', { node: this.nameOf(to) });
    const [out, into] = this._fitPorts(from, to, fromPort, toPort);
    if (this.edges.some((edge) => edge.from_node === fromId && edge.to_node === toId && (this.mode === 'bpmn' || (edge.from_port === out && edge.to_port === into)))) return I18n.t('flows_builder.connect_already');
    if (this.mode === 'bpmn') return '';
    // An arrow back is the next round of a loop; outside of one the run would never end.
    if (this._closesCircle(fromId, toId) && !(from.region && from.region === to.region)) return I18n.t('flows_builder.connect_circle');
    // One line per block (R4, flow_engine/validation.rs), except where lines are meant to meet.
    const own = (edge) => edge.to_node === toId && edge.kind !== 'loop_back' && (to.type !== 'llm' || edge.to_port === into);
    if (!MANY_LINES_IN.has(to.type) && !(from.region && from.region === to.region && this._closesCircle(fromId, toId)) && this.edges.some(own)) return I18n.t('flows_builder.connect_one_line', { node: this.nameOf(to) });
    return this._typeRefusal(from, to, out, into);
  }

  /** Joins two steps the way a person asks for it: says why when it cannot, and adds the decision a second way out needs. */
  tryConnect(fromId, toId, fromPort = null, toPort = null) {
    if (this.readOnly) return false;
    const refusal = this.connectionRefusal(fromId, toId, fromPort, toPort);
    if (refusal) { toast(refusal, 'info'); return false; }
    this._join(this.node(fromId), this.node(toId), fromPort, toPort);
    this._geometryChanged();
    return true;
  }

  _edge(base, fromId, toId, fromPort, toPort) {
    const { waypoints, originalEndpoints, ...rest } = base;
    const edge = { ...rest, id: base.id ?? edgeId(), from_node: fromId, to_node: toId, from_port: fromPort, to_port: toPort };
    if (this.mode === 'bpmn') edge.condition = base.condition ?? null;
    else delete edge.condition;
    return edge;
  }

  _join(from, to, fromPort = null, toPort = null) {
    const [out, into] = this._fitPorts(from, to, fromPort, toPort);
    const loop = this.mode !== 'bpmn' && from.region && from.region === to.region && this._closesCircle(from.id, to.id);
    if (this.mode === 'bpmn' && !isGateway(from.type)) {
      const [first] = this.edges.filter((edge) => edge.from_node === from.id);
      // Two plain arrows out of one step would mean "both at once"; what is meant is a choice.
      if (first) { this._joinByDecision(from, first, to); return; }
    }
    const { own: condition, first } = from.type === 'bpmn_exclusive_gateway' ? outcomeConditions(this, from) : {};
    if (first) this.edges.find((edge) => edge.from_node === from.id).condition = first;
    this.edges.push(this._edge({ condition, ...(loop ? { kind: 'loop_back' } : {}) }, from.id, to.id, out, into));
  }

  _joinByDecision(from, first, to) {
    const template = this.templates.get('bpmn_exclusive_gateway');
    const gate = { id: nodeId(), type: 'bpmn_exclusive_gateway', label: '', x: 0, y: 0, config: processNodeConfig('ExclusiveGateway'),
      width: 2 * Math.round(template.width * DRAWING_SCALE / 2), height: 2 * Math.round(template.height * DRAWING_SCALE / 2) };
    const next = this.node(first.to_node);
    if (next) this._makeRoom(from, next, gate.width + 2 * GAP.bpmn);
    this._put(gate, this._placeAfter(from, gate), { row: true });
    this.nodes.push(gate);
    this.edges.push(this._edge({}, from.id, gate.id, 'full', 'in'));
    first.from_node = gate.id;
    delete first.waypoints;
    first.condition = null;
    const said = outcomeConditions(this, gate);
    first.condition = said.first;
    this.edges.push(this._edge({ condition: said.own }, gate.id, to.id, 'full', 'in'));
    // Without answers to go by, the way that was there stays the one taken when nothing else fits.
    if (!first.condition) gate.config.defaultFlowId = first.id;
  }

  // -------------------------------------------------------------------------
  // Loops of a flow
  // -------------------------------------------------------------------------
  /** Puts steps in a loop: the named one, the one a step is already in, or a new one. Returns its id. */
  groupIntoRegion(ids, name = '') {
    if (this.readOnly) return null;
    const members = this.nodes.filter((node) => ids.includes(node.id));
    if (!members.length) return null;
    const region = name || members.map((node) => node.region).find(Boolean) || `loop_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6).padEnd(4, '0')}`;
    for (const node of members) node.region = region;
    this._changed();
    return region;
  }

  /** Takes steps out of their loop. An arrow back that leaves the loop would never end, so it goes. */
  ungroupRegion(ids) {
    if (this.readOnly) return;
    const members = this.nodes.filter((node) => ids.includes(node.id) && node.region);
    if (!members.length) return;
    for (const node of members) node.region = undefined;
    this.edges = this.edges.filter((edge) => {
      const region = this.node(edge.from_node)?.region;
      return edge.kind !== 'loop_back' || (region && region === this.node(edge.to_node)?.region);
    });
    this._changed();
  }

  renameRegion(from, to) {
    if (this.readOnly || from === to || !to) return;
    for (const node of this.nodes) if (node.region === from) node.region = to;
    this._changed();
  }

  regions() { return [...new Set(this.nodes.map((node) => node.region).filter(Boolean))]; }

  /**
   * The part of a step in its loop: 'entry' (the arrow back leads to it, and it
   * carries the settings of the loop), 'exit' (the arrow back leaves it),
   * 'member' or null.
   */
  regionRole(id) {
    const region = this.node(id)?.region;
    if (!region) return null;
    for (const edge of this.edges) {
      if (edge.kind !== 'loop_back' || this.node(edge.from_node)?.region !== region || this.node(edge.to_node)?.region !== region) continue;
      if (edge.to_node === id) return 'entry';
      if (edge.from_node === id) return 'exit';
    }
    return 'member';
  }

  // -------------------------------------------------------------------------
  // Lanes of a process
  // -------------------------------------------------------------------------
  lanes() { return this.mode === 'bpmn' ? laneRows(this._body(), this.scale) : []; }

  _settleLanes() {
    if (this.mode !== 'bpmn') return;
    const body = this._body();
    growLanes(body, this.nodes, this.scale, LANE_ROOM);
    syncLaneSteps(body, this.nodes, this.scale);
    const pool = this.processPath.length ? null : poolRows(this.processModel.collaboration, this.scale)
      .find((row) => row.participant.processRef?.processId === this.selectedProcessId);
    const inner = [...laneRows(body, this.scale), ...(this.lanes().length ? [] : this.nodes.map((node) => ({ x: node.x - 50, y: node.y - 20, width: node.width + 70, height: node.height + 40 })))];
    if (pool && inner.length) {
      const x = Math.min(...inner.map((row) => row.x));
      const y = Math.min(...inner.map((row) => row.y));
      growPool(pool, { x, y, width: Math.max(...inner.map((row) => row.x + row.width)) - x, height: Math.max(...inner.map((row) => row.y + row.height)) - y }, this.scale);
    }
    this._arrange();
    for (const { edge, points, kept } of this._modelingRoutes()) {
      if (!kept) edge.waypoints = points.map(([x, y]) => ({ x: Math.round(x / this.scale), y: Math.round(y / this.scale) }));
    }
  }

  _resizeLane(id, height) { resizeLane(this._body(), this.nodes, this.scale, id, height); }

  _changeLanes(change) {
    if (this.readOnly || this.mode !== 'bpmn') return;
    change(this._body());
    this._geometryChanged();
  }

  addLane(name) {
    const suffix = crypto.randomUUID().replaceAll('-', '_');
    this._changeLanes((body) => addLane(body, this.nodes, this.scale, { id: `Lane_${suffix}`, shapeId: `Lane_${suffix}_di`, setId: `LaneSet_${suffix}`, name }));
  }

  renameLane(id, name) { this._changeLanes((body) => renameLane(body, this.scale, id, name)); }

  moveLane(id, by) { this._changeLanes((body) => moveLane(body, this.nodes, this.scale, id, by)); }

  removeLane(id) { this._changeLanes((body) => removeLane(body, this.scale, id)); }

  // -------------------------------------------------------------------------
  // What is wrong with a step
  // -------------------------------------------------------------------------
  _processWarnings(node) {
    const warnings = processNodeWarnings(node, this.opts.processOptions?.serviceBlocks);
    const agents = this.opts.processOptions?.serviceAgents;
    const agent = node.type === 'bpmn_service_task' ? node.config?.implementation?.Agent : null;
    if (agent && Array.isArray(agents) && !agents.some((candidate) => candidate.agentId === agent.agentId)) warnings.push('agent_unavailable');
    if (node.type === 'bpmn_boundary_escalation' && processEscalationPathProblem(this, node.id)) warnings.push('escalation_path');
    if (this.attentionIds.has(node.id)) warnings.push('import_attention');
    if (this.attentionContainerIds.has(node.id)) warnings.push('attention_inside');
    return warnings;
  }

  _processWarningText(node, key) {
    if (key === 'agent_unavailable') return I18n.t('bpmn.agent_unavailable_warning');
    if (key !== 'escalation_path') return processWarningText(node, key, this.opts.processOptions?.serviceBlocks);
    const reason = processEscalationPathProblem(this, node.id)?.reason;
    return I18n.t(`bpmn.routing_warning_escalation_path_${ESCALATION_PATH_KEYS.includes(reason) ? reason : 'other'}`, { names: this.nameOf(node) });
  }

  /** The imported elements whose warnings are still open; each is marked on the canvas until it is reviewed. */
  setAttentionIds(ids, containerIds = new Set()) {
    this.attentionIds = new Set(ids);
    this.attentionContainerIds = new Set(containerIds);
    if (this.mode === 'bpmn' && this.nodes.length) this.render();
  }

  /**
   * Consumer status of the flow (`busConsumer` of its detail response), drawn on
   * its `bus_consume` block: a refused or waiting subscription reads nothing, and
   * the block is where the author looks for why.
   */
  setBusConsumer(status) {
    this.busConsumer = status || null;
    if (this.nodes.some((node) => node.type === 'bus_consume')) this.render();
  }

  /** The names of the required settings a block still lacks. */
  missingOf(node) { return missingSettings(node, this.templates.get(node.type)); }

  /** The diagram as a picture for a file. */
  toSvg() { return diagramSvg(this); }
}
