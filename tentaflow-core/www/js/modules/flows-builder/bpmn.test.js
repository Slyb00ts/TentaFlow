// ============ File: flows-builder/bpmn.test.js - real BPMN editor and participant window behavior ============

import { window } from '../../sdk-runtime/_dom-test-harness.js';
import test, { after, afterEach } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const name of ['MutationObserver', 'ResizeObserver', 'Document', 'CSS', 'navigator']) {
  if (globalThis[name] === undefined) globalThis[name] = window[name];
}
Object.defineProperty(globalThis, 'localStorage', { value: window.localStorage, configurable: true });
window.HTMLCanvasElement.prototype.getContext = () => ({ measureText: (value) => ({ width: String(value).length * 7 }) });
const hostFetch = globalThis.fetch;
globalThis.fetch = (url, options) => {
  const path = String(url);
  if (/^\/(i18n|css)\//.test(path)) return Promise.resolve(new Response(readFileSync(new URL(`../../..${path}`, import.meta.url)), { headers: { 'Content-Type': path.endsWith('.json') ? 'application/json' : 'text/css' } }));
  return hostFetch(url, options);
};
const { I18n } = await import('../../i18n.js');
const { ApiBinary } = await import('../../protocol/api-binary-shim.js');
const { Router } = await import('../../router.js');
const { TfWindow } = await import('../../components/tf-window.js');
const { emptyProcessModel } = await import('./bpmn.js');
const { FlowCanvas } = await import('./canvas.js');
const { processTemplates, processResultRouting, processRowFor, processRoutingTextKeys } = await import('./bpmn.js');
const { openProcessInstance, openProcessMessageDetail, openProcessSchedule } = await import('./process-monitor.js');
const { default: builder } = await import('../flows-builder.js');
const { default: flows } = await import('../flows.js');
localStorage.setItem('tentaflow_lang', 'en');
await I18n.init();

const calls = [];
const navigation = [];
let responder;
ApiBinary.one = async (kind, payload) => {
  calls.push({ kind, payload: structuredClone(payload) });
  if (kind === 'mePreferencesUpdateRequest') return {};
  return responder(kind, payload);
};
ApiBinary.action = ApiBinary.one;
ApiBinary.list = async (kind, options) => {
  const response = await ApiBinary.one(kind, options);
  return options?.arrayKey ? response[options.arrayKey] : response;
};
Router.navigate = async (view, params) => { navigation.push({ view, params }); return true; };
const confirm = TfWindow.confirm;
const choose = TfWindow.choose;
TfWindow.confirm = async () => true;
TfWindow.choose = async () => 'save';
const intervals = new Map();
const setIntervalOriginal = globalThis.setInterval;
const clearIntervalOriginal = globalThis.clearInterval;
globalThis.setInterval = (callback, delay, ...args) => {
  if (delay === 3000 || delay === 10000) { const token = {}; intervals.set(token, { callback, delay }); return token; }
  return setIntervalOriginal(callback, delay, ...args);
};
globalThis.clearInterval = (token) => { if (!intervals.delete(token)) clearIntervalOriginal(token); };
const flush = async (count = 5) => { for (let i = 0; i < count; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); };
const click = (element) => { assert.ok(element, 'the actual control exists'); element.dispatchEvent(new MouseEvent('click', { bubbles: true })); };
const change = (control, value) => { control.value = value; control.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } })); };
const options = { assignees: [{ userId: 'anna', displayName: 'Anna Kowalska' }, { userId: 'lee', displayName: 'Lee Chen' }], serviceFlows: [{ flowId: 'flow-one', name: 'Contract checker' }] };
// The agents the server offers as steps.
const serviceAgents = [
  { agentId: 'agent-1', name: 'Reviewer', description: 'Reviews a case', maxIterations: 8 },
  { agentId: 'agent-2', name: 'Writer', description: '', maxIterations: 3 },
];
// The server's allow-list; the inspector offers exactly these block types.
const serviceBlocks = [
  { nodeType: 'llm', label: 'Language model (LLM)', description: 'Generates text', category: 'service', requiredSettings: ['model'] },
  { nodeType: 'embeddings', label: 'Embeddings', description: 'Embeds text', category: 'service', requiredSettings: ['model'] },
  { nodeType: 'pii_filter', label: 'Personal data filter', description: 'Masks personal data', category: 'filter', requiredSettings: [] },
];
function definition(id = 'definition-one', overrides = {}) {
  return { definitionId: id, name: `Process ${id}`, description: '', ownerUserId: 'owner', draftRevision: 4, model: emptyProcessModel(), publishedVersion: null, archived: false, ...overrides };
}
function instance(id = 'instance-one', overrides = {}) {
  const value = { instanceId: id, definitionId: 'definition-one', definitionName: 'Document approval', initiatorUserId: 'owner', version: 2, revision: 11,
    status: 'Waiting', variables: { Purchase_ID: 'PO-7' }, activeNodeIds: ['Review'], userTasks: [], incidents: [], timers: [],
    subscriptions: [], eventRaces: [], outgoingMessages: [], messageNames: [], scopes: [], calls: [],
    repetitionGroups: [], repetitionOccurrences: [], selectedRepetitionOccurrence: null, canSendMessage: false,
    createdAtMs: 1000, updatedAtMs: 2000, canCancel: false, canRetry: false, ...overrides };
  value.pages ??= Object.fromEntries(['userTasks', 'incidents', 'timers', 'subscriptions', 'eventRaces', 'outgoingMessages', 'scopes', 'calls', 'repetitionGroups', 'repetitionOccurrences'].map((name) =>
    [name, { offset: 0, total: value[name].length, nextOffset: null, hasMore: false }]));
  return value;
}
function fixtures(values) {
  responder = (kind, payload) => {
    if (!(kind in values)) throw new Error(`Unexpected request ${kind}`);
    return typeof values[kind] === 'function' ? values[kind](payload) : structuredClone(values[kind]);
  };
}
function canvas(model = emptyProcessModel()) {
  const root = document.createElement('div'); document.body.append(root);
  const graph = new FlowCanvas(root, { mode: 'bpmn', processOptions: { ...options, serviceBlocks, serviceAgents } });
  graph.setTemplates(processTemplates()); graph.setData(model);
  return graph;
}

function poll() { return [...intervals.values()].find((row) => row.delay === 3000)?.callback(); }
async function monitor(current, additions = {}) {
  fixtures({ processInstanceGetRequest: { instance: current }, processHistoryRequest: { events: [], nextSeq: 0, hasMore: false }, ...additions });
  return openProcessInstance(current.instanceId, current);
}
afterEach(async () => {
  await builder.unmount(); flows.unmount();
  document.body.replaceChildren();
  await flush(2);
  calls.length = 0; navigation.length = 0; intervals.clear();
});
after(async () => { TfWindow.confirm = confirm; TfWindow.choose = choose; globalThis.setInterval = setIntervalOriginal; globalThis.clearInterval = clearIntervalOriginal; await window.happyDOM.close(); });

test('participant inspects a scoped run through authorized ScopeGet without definition access', async () => {
  const scope = { scopeId: 'scope-child-1', parentScopeId: 'instance-scoped', subprocessNodeId: 'Scope_Review',
    subprocessNodeName: 'Review department', parentTokenId: 'waiting-parent', revision: 2,
    status: 'Running', depth: 1, createdAtMs: 10, updatedAtMs: 20 };
  const current = instance('instance-scoped', { scopes: [scope], activeNodeIds: ['Local_Review'] });
  const win = await monitor(current, { processScopeGetRequest: (request) => {
    assert.deepEqual(request, { instanceId: 'instance-scoped', scopeId: 'scope-child-1' });
    return { scope, variables: { local_ID: { business_key: '<kept>' } }, activeNodeIds: ['Local_Review'] };
  } });
  const row = win.querySelector('[data-scope-id="scope-child-1"]');
  assert.ok(row);
  assert.match(row.textContent, /Review department/);
  click(row.querySelector('[data-scope-inspect]'));
  await flush(2);
  const detail = win.querySelector('[data-scope-detail]');
  assert.match(detail.textContent, /Local_Review/);
  assert.match(detail.querySelector('tf-code-editor').value, /<kept>/);
  assert.equal(detail.querySelector('kept'), null, 'business values remain text');
  assert.equal(calls.some((call) => call.kind === 'processVersionGetRequest'), false);
});

const edge = (from, to) => ({ id: `${from}-${to}`, from_node: from, to_node: to });
const routingGraph = (nodes, edges, extra = {}) => ({ nodes, edges, processModel: { errors: [], escalations: [], ...extra.model }, processPath: extra.path || [] });

// The routing table and the engine read the same cases: tests/fixtures/process_result_routing.json
// is also driven through the real engine by processes::result_routing_tests.
const routingFixture = JSON.parse(readFileSync(new URL('../../../../tests/fixtures/process_result_routing.json', import.meta.url), 'utf8'));
const routingCases = routingFixture.cases;

function graphOfCase(entry) {
  const { task } = entry;
  const model = { errors: [], escalations: [] };
  const nodes = [{ id: 'T', type: 'bpmn_service_task', label: 'Task', config: {
    flowId: task.kind === 'tool' ? '' : 'flow-one', inputMapping: {}, outputMapping: {}, timeoutSeconds: task.timeoutSeconds ?? 60,
    verification: task.verification === 'Human' ? 'Human' : { Condition: { expression: task.conditionAccepts === false ? 'false' : 'true' } },
    ...(task.kind === 'tool' ? { implementation: { AddonTool: { addonId: 'notes-1', toolName: 'search' } } } : {}),
    ...(task.resultExpression ? { resultExpression: 'outputs.result' } : {}) },
  ...(task.repeat ? { repeat: { MultiInstance: { mode: 'Sequential', input: { CollectionExpression: { expression: 'vars.items' } }, outputCollectionVariable: 'results' } } } : {}) },
  { id: 'X', type: 'bpmn_end', label: 'Done', config: {} }];
  const edges = [edge('T', 'X')];
  const attach = (id, type, config) => { nodes.push({ id, type, label: id, config: { attachedToId: 'T', ...config } }); edges.push(edge(id, 'X')); };
  for (const handler of entry.errors || []) {
    if (handler.code !== null) model.errors.push({ errorId: `Decl_${handler.id}`, name: handler.id, errorCode: handler.code });
    attach(handler.id, 'bpmn_boundary_error', { errorRef: handler.code === null ? null : `Decl_${handler.id}` });
  }
  for (const handler of entry.escalations || []) {
    if (handler.code !== null) model.escalations.push({ escalationId: `Decl_${handler.id}`, name: handler.id, escalationCode: handler.code });
    attach(handler.id, 'bpmn_boundary_escalation', { escalationRef: handler.code === null ? null : `Decl_${handler.id}`, cancelActivity: handler.interrupting });
  }
  for (const timer of entry.timers || []) attach(timer.id, 'bpmn_boundary_timer', { cancelActivity: timer.interrupting, timer: { Duration: { seconds: timer.seconds } } });
  // The enclosing sub-process of a nested case, with its catch-all error handler when the case says so.
  if (entry.nested) {
    model.processId = 'Root';
    model.nodes = [{ id: 'Scope', name: 'Scope', kind: { SubProcess: { body: { nodes: [] } } } },
      ...(entry.scopeCatch ? [{ id: 'ScopeCatch', name: 'ScopeCatch', kind: { BoundaryError: { attachedToId: 'Scope', errorRef: null } } }] : [])];
  }
  return routingGraph(nodes, edges, { model, path: entry.nested ? ['Scope'] : [] });
}

for (const entry of routingCases) {
  test(`result routing fixture: ${entry.name}`, () => {
    const routing = processResultRouting(graphOfCase(entry), 'T');
    const stimulus = routingFixture.stimuli[entry.stimulus.type];
    const row = processRowFor(routing, stimulus.row, entry.stimulus.code ?? null);
    assert.ok(row, 'the table has a row for this outcome');
    assert.equal(row.route, entry.expect.route);
    for (const key of ['code', 'reason']) if (entry.expect[key] !== undefined) assert.equal(row[key], entry.expect[key]);
    if (entry.expect.boundary) assert.equal(row.boundary.id, entry.expect.boundary);
    // The texts the row shows are decided by the product code from the row alone.
    assert.deepEqual(processRoutingTextKeys(row, routing.verification), entry.expect.text);
    if (entry.expect.warning) assert.ok(routing.warnings.some((warning) => warning.key === entry.expect.warning));
    else assert.equal(routing.warnings.some((warning) => warning.key.startsWith('timer_')), false);
  });
}

test('result routing fixture covers every route the table can show and pairs each with an engine fact that can honour it', () => {
  const routes = new Set(routingCases.map((entry) => entry.expect.route));
  assert.deepEqual([...routes].sort(), ['boundary', 'boundary_keep', 'caller', 'incident', 'next', 'parent', 'review', 'unavailable']);
  assert.deepEqual(Object.keys(routingFixture.routeFacts).sort(), [...routes].sort());
  assert.ok(routingCases.every((entry) => entry.engine !== undefined && (entry.engine !== null || entry.engineReason)), 'a row without an engine probe says why');
  for (const entry of routingCases.filter((candidate) => candidate.engine)) {
    assert.ok(routingFixture.routeFacts[entry.expect.route].includes(entry.engine.fact),
      `${entry.name}: the table says ${entry.expect.route}, the engine fact ${entry.engine.fact} cannot honour it`);
  }
  for (const [type, stimulus] of Object.entries(routingFixture.stimuli)) assert.ok(stimulus.row, `stimulus ${type} names its table row`);
});

test('revoked message read clears the previously authorized payload and actions on refresh', async () => {
  const summary = { messageId: 'message-1', senderUserId: 'owner', messageName: 'order.received',
    correlationKey: 'case-1', status: 'Pending', revision: 1, payloadAvailable: true,
    canResolve: true, canCancel: true };
  let readable = true;
  fixtures({ processMessageGetRequest: () => {
    if (!readable) throw new Error('Current message access was revoked');
    return { message: { message: summary, payload: { private_ID: 'secret' } } };
  } });
  const win = await openProcessMessageDetail(summary);
  assert.match(win.querySelector('tf-code-editor').value, /private_ID/);
  readable = false;
  await poll(); await flush();
  assert.equal(win.querySelector('tf-code-editor'), null);
  assert.equal(win.querySelector('[data-resolve]'), null);
  assert.equal(win.querySelector('[data-cancel-message]'), null);
  assert.match(win.querySelector('[data-error]').getAttribute('message'), /revoked/);
});

function timedModel(kind = 'TimerStart', type = 'Duration', spec = { seconds: 60 }) {
  const model = emptyProcessModel();
  model.timerTimezone = 'Europe/Warsaw';
  model.variables = { Request_ID: { Preserve_Me: true } };
  if (kind === 'TimerStart') {
    model.nodes[0].kind = { TimerStart: { timer: { [type]: spec } } };
  } else {
    model.nodes.splice(1, 0, { id: 'Wait', name: 'Saved deadline', kind: { TimerCatch: { timer: { [type]: spec } } } });
    model.sequenceFlows = [{ id: 'e_before_wait', sourceId: 'Start', targetId: 'Wait', condition: null }, { id: 'e_after_wait', sourceId: 'Wait', targetId: 'End', condition: null }];
    model.diagram.shapes.splice(1, 0, { elementId: 'Wait', x: 240, y: 160, width: 56, height: 56 });
    model.diagram.edges = [{ sequenceFlowId: 'e_before_wait', waypoints: [{ x: 136, y: 188 }, { x: 240, y: 188 }] }, { sequenceFlowId: 'e_after_wait', waypoints: [{ x: 296, y: 188 }, { x: 400, y: 188 }] }];
  }
  return model;
}
function savedTimer(overrides = {}) {
  return { timerId: 'private-timer-id', nodeId: 'Start', nodeName: 'Daily approval', kind: 'Start', status: 'Pending', dueAtMs: Date.UTC(2026, 9, 3, 7), timezone: 'Europe/Warsaw', occurrence: 3, totalFirings: 7, lastReason: null, ...overrides };
}
function timerStartCatalog(definition, persistedTimer) {
  if (!persistedTimer) return [];
  const start = definition.model.nodes.find((node) => node.id === persistedTimer.nodeId);
  return [{ processId: definition.model.processId, processName: definition.model.processName ?? null,
    startNodeId: persistedTimer.nodeId, startNodeName: persistedTimer.nodeName,
    version: definition.publishedVersion ?? 1, trigger: { TimerStart: {
      timer: start?.kind?.TimerStart?.timer ?? { Duration: { seconds: 60 } },
      timezone: persistedTimer.timezone, workingTime: null, persistedTimer,
    } } }];
}

test('schedule renders a long unbroken definition name and untrusted markup as text', async () => {
  const name = `${'Approval'.repeat(24)}X<img src=x onerror=alert(1)>`;
  assert.equal(name.length, 221);
  const current = definition('long-schedule', { name, model: timedModel(), publishedVersion: 1 });
  fixtures({ processDefinitionGetRequest: { definition: current, startCatalog: timerStartCatalog(current, savedTimer()) } });
  const win = await openProcessSchedule('long-schedule');
  const summary = win.querySelector('[data-schedule-summary]');
  assert.ok(summary.textContent.startsWith(name));
  assert.equal(summary.querySelector('img'), null);
  assert.equal(win.querySelector('[data-timers]').textContent.includes('Daily approval'), true);
});

// ---------------------------------------------------------------------------
// Round 2 of the Service task inspector: what the live critic and the code
// review found, each pinned where it was seen.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Round 4 of the designer review: names instead of ids, numbered repeats,
// declarations and time zones told before the server refuses them.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------- B3.5 review of the verification modes

// ----- B3.6b: the Camunda import window, unbound steps and the attention banner -----

// ----- B3.6b GUI round 3 -----

// ---- Run diagram: token overlay in the instance window (B4.2) ----

const tokens = (model, fields) => ({ instanceRevision: 11, notModified: false, version: 2, processId: model.processId, tokens: [], takenEdgeIds: [], visitedNodeIds: [], truncated: false, ...fields });

// Regression (round 25 #3): the palette drawer took Escape (in the capture
// phase, stopping it) unless a tf-modal was open, so under a modal window with
// focus fallen to the page the key closed the drawer, not the window.
test('the open palette drawer leaves Escape to a modal window above it', async () => {
  fixtures({ processDefinitionGetRequest: { definition: definition('drawer'), startCatalog: [] }, processOptionsRequest: { ...options, serviceBlocks, serviceAgents } });
  const shell = document.createElement('div');
  shell.dataset.role = 'shell';
  shell.innerHTML = builder.render({ mode: 'bpmn' });
  document.body.append(shell);
  await builder.mount({ flowId: 'drawer', mode: 'bpmn' });
  const toggle = shell.querySelector('[data-role="palette-toggle"]');
  const drawer = shell.querySelector('[data-role="palette"]');
  // A narrow screen shows the drawer's button; layout is not computed here.
  Object.defineProperty(toggle, 'offsetParent', { configurable: true, get: () => document.body });
  click(toggle);
  assert.equal(drawer.classList.contains('open'), true);
  TfWindow.open({ title: 'Question', body: 'Sure?', modal: true });
  const win = document.querySelector('tf-window[modal]');
  await flush(1);
  document.activeElement?.blur?.();
  document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true, composed: true }));
  assert.equal(drawer.classList.contains('open'), true, 'the drawer under the window stays');
  assert.equal(win._closing, true, 'the window took the key');
});
