// ============ File: flows-builder/process-simulation.test.js - simulated Service steps: waits, fixtures, verdicts, refusals ============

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
const { emptyProcessModel } = await import('./bpmn.js');
const { simulationWindow } = await import('./process-simulation.js');
localStorage.setItem('tentaflow_lang', 'en');
await I18n.init();

const calls = [];
let responder = () => { throw new Error('no responder'); };
// The language switch and the release of a closed window are not under test.
const releases = [];
ApiBinary.one = async (kind, payload) => {
  if (kind === 'mePreferencesUpdateRequest') return {};
  if (kind === 'processSimulationReleaseRequest') { releases.push(payload.simulationId); return {}; }
  calls.push({ kind, payload: structuredClone(payload) });
  return responder(kind, payload);
};
ApiBinary.action = ApiBinary.one;
const deferred = () => { let resolve; const promise = new Promise((yes) => { resolve = yes; }); return { promise, resolve }; };
const flush = async (count = 5) => { for (let i = 0; i < count; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); };
const click = (element) => { assert.ok(element, 'the actual control exists'); element.dispatchEvent(new MouseEvent('click', { bubbles: true })); };
const change = (control, value) => { control.value = value; control.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { value } })); };

afterEach(async () => {
  document.body.replaceChildren();
  await flush(2);
  calls.length = 0;
  releases.length = 0;
  await I18n.setLanguage('en');
});
after(async () => { await window.happyDOM.close(); });

const serviceTask = (overrides = {}) => ({ ServiceTask: { flowId: 'flow-one', inputMapping: {}, outputMapping: {}, verification: 'Human', timeoutSeconds: 60, ...overrides } });

function serviceModel(tasks) {
  const model = emptyProcessModel();
  model.nodes.push(...tasks.map(([id, name, kind, extra = {}]) => ({ id, name, kind, ...extra })));
  return model;
}

const MODEL = serviceModel([
  ['Plain', 'Plain step', serviceTask()],
  ['Expr', 'Expression step', serviceTask({ resultExpression: "{'outcome':'Completed','code':null,'summary':'','outputs':{},'evidence':[]}" })],
  ['Checked', 'Checked step', serviceTask({ verification: { Test: { flowId: 'test-flow', onFailure: 'Error' } } })],
  ['Agent', 'Agent step', serviceTask({ implementation: { Agent: { agentId: 'a-1' } } })],
  ['Unbound', 'Unbound step', serviceTask({ implementation: { Unbound: { origin: 'x' } } })],
  ['WithIo', 'Io step', serviceTask(), { activityIo: { dataOutputs: [{ id: 'o' }] } }],
  ['Script', 'Script step', { ScriptTask: { script: '1', outputMapping: {} } }],
]);

const baseView = (overrides = {}) => ({
  simulationId: 'sim-1', clock: { nowMs: 5, horizonMs: 100, stepIndex: 1 }, instance: null,
  userTasks: [], timers: [], events: [], serviceWaits: [], eventsOmitted: 0, traceStepsOmitted: 0, ...overrides,
});

const taskOf = (overrides = {}) => ({ userTaskId: 'ut-1', nodeId: 'Plain', name: 'Check it', kind: 'Verification', status: 'Open', instructions: '', canComplete: true, ...overrides });
const event = (kind, nodeId = null, data = null, atMs = 1000) => ({ atMs, kind, nodeId, data });

test('a decision cannot be taken twice: the buttons go busy, and a task that finished meanwhile sends nothing', async () => {
  const gate = deferred();
  responder = () => gate.promise;
  const win = simulationWindow(baseView({ userTasks: [taskOf()] }), MODEL);
  await flush(2);
  const approve = win.querySelector('[data-simulation-decide="true"]');
  click(approve);
  click(win.querySelector('[data-simulation-decide="true"]'));
  click(win.querySelector('[data-simulation-decide="false"]'));
  await flush(2);
  assert.equal(calls.length, 1, 'the second and third press are dropped while the first is in flight');
  gate.resolve({ view: baseView({ userTasks: [taskOf({ status: 'Completed' })], events: [event('verification_approved', 'Plain', { user_task_id: 'ut-1' })] }) });
  await flush(5);
  assert.equal(win.querySelector('[data-simulation-decide]'), null);
  assert.equal(win.querySelector('[data-simulation-decision]').dataset.simulationDecision, 'approved');
});

const sub = (overrides = {}) => ({ subscriptionId: 'sub-1', kind: 'MessageCatch', nodeId: 'Plain', nodeName: '', scopeId: 's', tokenId: 't',
  messageName: 'order_paid', correlationKey: 'PO-7', signalNamespaceUri: null, signalDeclarationId: null, raceId: null, dueAtMs: null, ...overrides });

const inst = (overrides = {}) => ({ instanceId: 'inst-1', definitionId: 'def-1', definitionName: 'Order', version: 3, processId: 'P1', status: 'Waiting', parentInstanceId: null, depth: 0, ...overrides });

test('a task assigned to someone else is shown read-only with the reason instead of live buttons', async () => {
  const win = simulationWindow(baseView({ instance: { status: 'Waiting' }, userTasks: [taskOf({ userTaskId: 'ut-mine' }), taskOf({ userTaskId: 'ut-theirs', name: 'Their task', kind: 'Work', canComplete: false })] }), MODEL);
  await flush(2);
  const theirs = win.querySelector('[data-simulation-open-task="ut-theirs"]');
  assert.ok(theirs.querySelector('[data-simulation-task]') === null);
  assert.ok(theirs.querySelector('tf-code-editor') === null);
  assert.match(theirs.querySelector('[data-task-foreign]').textContent, /assigned to someone else/);
  assert.ok(win.querySelector('[data-simulation-open-task="ut-mine"] [data-simulation-task]'));
});
