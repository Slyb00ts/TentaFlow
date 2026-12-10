// ============ File: flows-builder/process-retry.test.js - retry offer of an incident: button, confirmation, busy state, result, refusal in words ============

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
const { TfWindow } = await import('../../components/tf-window.js');
const { RETRY_REASONS } = await import('./process-retry.js');
localStorage.setItem('tentaflow_lang', 'en');
await I18n.init();

const calls = [];
let responder = () => ({});
ApiBinary.one = async (kind, payload) => {
  calls.push({ kind, payload: structuredClone(payload) });
  if (kind === 'mePreferencesUpdateRequest') return {};
  return responder(kind, payload);
};
ApiBinary.action = ApiBinary.one;
const confirm = TfWindow.confirm;
let confirmations = [];
TfWindow.confirm = async (options) => { confirmations.push(options); return true; };
const intervals = new Map();
const setIntervalOriginal = globalThis.setInterval;
const clearIntervalOriginal = globalThis.clearInterval;
globalThis.setInterval = (callback, delay, ...args) => {
  if (delay === 3000 || delay === 10000) { const token = {}; intervals.set(token, { callback, delay }); return token; }
  return setIntervalOriginal(callback, delay, ...args);
};
globalThis.clearInterval = (token) => { if (!intervals.delete(token)) clearIntervalOriginal(token); };
const flush = async (count = 6) => { for (let i = 0; i < count; i += 1) await new Promise((resolve) => setTimeout(resolve, 0)); };
const click = (element) => { assert.ok(element, 'the actual control exists'); element.dispatchEvent(new MouseEvent('click', { bubbles: true })); };

afterEach(async () => {
  document.body.replaceChildren();
  await flush(2);
  calls.length = 0; intervals.clear(); confirmations = []; created.length = 0; responder = () => ({});
  await I18n.setLanguage('en');
});
after(async () => {
  document.createElement = createElement; TfWindow.confirm = confirm; globalThis.setInterval = setIntervalOriginal; globalThis.clearInterval = clearIntervalOriginal;
  await window.happyDOM.close();
});

function run(incidents, overrides = {}) {
  const value = { instanceId: 'run-1', definitionId: 'definition-one', definitionName: 'Document approval', initiatorUserId: 'owner', version: 2, revision: 11,
    status: 'Incident', variables: {}, activeNodeIds: ['Check'], userTasks: [], incidents, timers: [], subscriptions: [], eventRaces: [],
    outgoingMessages: [], messageNames: [], scopes: [], calls: [], repetitionGroups: [], repetitionOccurrences: [], selectedRepetitionOccurrence: null,
    canSendMessage: false, createdAtMs: 1000, updatedAtMs: 2000, canCancel: false, canRetry: incidents.some((row) => row.canRetry), ...overrides };
  value.pages = Object.fromEntries(['userTasks', 'incidents', 'timers', 'subscriptions', 'eventRaces', 'outgoingMessages', 'scopes', 'calls', 'repetitionGroups', 'repetitionOccurrences']
    .map((name) => [name, { offset: 0, total: value[name].length, nextOffset: null, hasMore: false }]));
  return value;
}
// Toasts live in a container the page keeps across tests, so the ones made are collected as they are created.
const created = [];
const createElement = document.createElement;
document.createElement = (...args) => { const node = createElement.apply(document, args); created.push(node); return node; };

test('every reason the server can give has a sentence in all five locales and the list matches the wire enum', () => {
  const protocol = readFileSync(new URL('../../../../../tentaflow-protocol/src/processes.rs', import.meta.url), 'utf8');
  const body = protocol.match(/pub enum ProcessRetryDenied \{([\s\S]*?)\n\}/)[1];
  const variants = [...body.matchAll(/^\s{4}([A-Z][A-Za-z]+),/gm)].map((match) => match[1]);
  assert.ok(variants.length >= 10, `read ${variants.length} variants`);
  assert.deepEqual([...RETRY_REASONS].sort(), [...variants].sort());
  const keys = [...RETRY_REASONS.map((reason) => `retry_denied_${reason.replace(/([a-z])([A-Z])/g, '$1_$2').toLowerCase()}`),
    'retry_denied_generic', 'retry_denied_quota', 'retry_denied_permission', 'incident_token_quota_exceeded', 'incident_tool_permission_denied',
    'retry_output', 'retry_output_hint', 'retry_output_started', 'retry_output_failed_again', 'retry_denied_view_only_output', 'retry_denied_initiator_not_owner_output', 'retry_denied_initiator_unavailable_output', 'incident_mapping_failed', 'incident_mapping_reason', 'summary_flow_result', 'diagram_wait_blocked', 'event_output_retried', 'event_output_retry_failed', 'retry_started', 'retry_refused', 'retry_hint'];
  const english = JSON.parse(readFileSync(new URL('../../../i18n/en.json', import.meta.url), 'utf8')).bpmn;
  for (const language of ['en', 'pl', 'de', 'es', 'fr']) {
    const bpmn = JSON.parse(readFileSync(new URL(`../../../i18n/${language}.json`, import.meta.url), 'utf8')).bpmn;
    for (const key of keys) {
      assert.equal(typeof bpmn[key], 'string', `${language}.${key}`);
      assert.ok(bpmn[key].length > 10, `${language}.${key}`);
      if (language !== 'en') assert.notEqual(bpmn[key], english[key], `${language}.${key} is translated`);
    }
    for (const key of keys.filter((name) => name.startsWith('retry_denied_'))) assert.doesNotMatch(bpmn[key], /węzeł/i, `${language}.${key}`);
  }
});

