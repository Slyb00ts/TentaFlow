// ============ File: flows-builder/process-simulation.test.js - a trial never answers a task twice or for somebody else ============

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
const { ProcessTrial } = await import('./process-simulation.js');
localStorage.setItem('tentaflow_lang', 'en');
await I18n.init();

const calls = [];
let responder = () => { throw new Error('no responder'); };
// The language switch is not under test.
ApiBinary.one = async (kind, payload) => {
  if (kind === 'mePreferencesUpdateRequest') return {};
  calls.push({ kind, payload: structuredClone(payload) });
  return responder(kind, payload);
};
ApiBinary.action = ApiBinary.one;
const deferred = () => { let resolve; const promise = new Promise((yes) => { resolve = yes; }); return { promise, resolve }; };
const flush = async (count = 5) => { for (let i = 0; i < count; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); };
const click = (element) => { assert.ok(element, 'the actual control exists'); element.dispatchEvent(new MouseEvent('click', { bubbles: true })); };

afterEach(async () => {
  document.body.replaceChildren();
  await flush(2);
  calls.length = 0;
  await I18n.setLanguage('en');
});
after(async () => { await window.happyDOM.close(); });

const model = emptyProcessModel();
model.nodes.push({ id: 'Plain', name: 'Plain step', kind: { ServiceTask: { flowId: 'flow-one', inputMapping: {}, outputMapping: {}, verification: 'Human', timeoutSeconds: 60 } } });

const viewOf = (userTasks) => ({ simulationId: 'sim-1', clock: { nowMs: 5, horizonMs: 100, stepIndex: 1 }, instance: { status: 'Waiting' },
  userTasks, timers: [], events: [], serviceWaits: [], eventsOmitted: 0, traceStepsOmitted: 0 });
const taskOf = (overrides = {}) => ({ userTaskId: 'ut-1', nodeId: 'Plain', name: 'Check it', kind: 'Verification', status: 'Open', instructions: '', canComplete: true, ...overrides });

// The trial draws into the panel of the editor, whose frame passes the pressed control on; so does this one.
function trialOf(view) {
  const host = document.body.appendChild(document.createElement('aside'));
  const trial = new ProcessTrial(host, { definition: { definitionId: 'def-1', name: 'Order', model }, starts: [], people: null, params: {} });
  host.addEventListener('click', (event) => { const el = event.target.closest('[data-act="trial"]'); if (el && !el.hasAttribute('disabled')) trial.act(el.dataset.id); });
  trial.view = view;
  trial.draw();
  return { trial, control: (id) => host.querySelector(`[data-act="trial"][data-id="${id}"]`), host };
}

test('a decision cannot be taken twice: a second press while the first is in flight sends nothing', async () => {
  const gate = deferred();
  responder = () => gate.promise;
  const { control } = trialOf(viewOf([taskOf()]));
  await flush(2);
  click(control('approve'));
  click(control('approve'));
  click(control('reject'));
  await flush(2);
  assert.deepEqual(calls.map(({ payload }) => payload.approved), [true]);
  gate.resolve({ view: viewOf([taskOf({ status: 'Completed' })]) });
  await flush(5);
  assert.equal(control('approve'), null);
});

test('a task assigned to someone else says so and has no live buttons', async () => {
  const { host, control } = trialOf(viewOf([taskOf({ kind: 'Work', canComplete: false })]));
  await flush(2);
  assert.match(host.querySelector('[data-task-foreign]').textContent, /assigned to someone else/);
  assert.equal(host.querySelectorAll('[data-role="trial-step"] tf-code-editor').length, 0);
  assert.equal(control('complete'), null);
});
