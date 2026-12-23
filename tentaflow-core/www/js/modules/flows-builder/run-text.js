// ===== File: modules/flows-builder/run-text.js - "Uruchom": one real run of the saved flow on a text typed by the author =====
//
// The run writes, publishes and calls models as it would for any other caller. So nothing starts by
// itself, every run is confirmed on its own, and the text goes out with the hash of the graph the author
// sees: the server starts no other graph. The text and the answer live in this window only: they are never
// stored, logged or put in the address, and after a failure no content is shown.

import { I18n } from '/js/i18n.js';
import { bytesToHex, escapeAttr, escapeHtml, formatBytes } from '/js/utils.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { Router } from '/js/router.js';
import { protectionStop } from '/js/lib/protection-stop.js';
import { serviceStop } from '/js/lib/failure-reason.js';
import { focusTarget } from '/js/lib/actions/fields.js';
import '/js/components/tf-window.js';
import '/js/components/tf-button.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-textarea.js';
import '/js/components/tf-checkbox.js';

// The server closes the whole connection on a frame over 1 MiB; the rest is room for the envelope.
export const INPUT_MAX_BYTES = 1000 * 1024;

const T = (key, vars) => I18n.t(`flow_run.${key}`, vars);
const withoutText = (state) => ({ state, message: T(`state.${state}`), text: '' });

// Whether a node of `type` has an edge out of one of `ports`. `from` and `source` are the names
// of `from_node` in older graphs, which the server and the canvas read as well.
function hasEdge({ nodes, edges = [] }, type, ports) {
  const ids = new Set(nodes.filter((node) => node.type === type).map((node) => node.id));
  return edges.some((edge) => ids.has(edge.from_node ?? edge.from ?? edge.source) && ports.includes(edge.from_port));
}

/** Why the saved flow cannot be run on a text (a key of `flow_run.blocked`), or `null` when it can. */
export function runBlocker({ status, flow_json: flowJson }) {
  if (status !== 'active') return 'inactive';
  const graph = JSON.parse(flowJson);
  if (graph.nodes.some((node) => node.type === 'bus_consume')) return 'from_topic';
  if (graph.nodes.some((node) => node.type === 'on_subagent_complete')) return 'from_agents';
  // The trigger opens only the branches of the kind of input it got; with none open the run would
  // hand the text straight back as its result.
  return hasEdge(graph, 'trigger', ['text']) ? null : 'no_text';
}

/** Whether the author wired a refusal of data protection to a branch: such a run ends without an error. */
export const handlesRefusal = (flowJson) => hasEdge(JSON.parse(flowJson), 'data_protection', ['review', 'blocked']);

// The server writes a result that is not text as JSON.
function jsonObject(text) {
  try {
    const value = JSON.parse(text);
    return value && typeof value === 'object' ? value : {};
  } catch { return {}; }
}
// What a wired refusal hands on: the number of a case and a reason code.
const isCase = ({ case_id: id, reason }) => typeof id === 'string' && typeof reason === 'string' && /^[a-z_]+$/.test(reason);
// A file, an image or a recording is only named by its internal id.
const isFile = ({ blob_id: id, mime }) => typeof id === 'string' && typeof mime === 'string';

// The server's text names flows by id and may quote content, so it only picks the sentence to show.
const FAILURES = [
  // Only the flow asked for itself: the same words from a flow it calls come after the run has started.
  [/^dispatch failed: flow \S+ ACL denied\b/, 'denied'],
  [/^dispatch failed: flow \S+ compile failed\b/, 'unavailable'],
  [/^flow\.changed\b/, 'changed'],
  [/^flow\.outcome_lost\b/, 'lost'],
  [/^flow\.trial_forgotten\b/, 'forgotten'],
  [/^flow_trial\.denied\b/, 'denied'],
  [/^(?:sla\.overloaded|backend\.busy)\b/, 'busy'],
  [/^sla\.timeout\b|deadline exceeded|timeout after/, 'timeout'],
  [/^cancelled\b/, 'cancelled'],
];
const FINISHED = new Set(['stop', 'length', 'toolcalls']);

/**
 * What the end of a run means to its author: `{ state, message, text }`. Only a run that finished
 * without an error has `text`; what had arrived before a failure is dropped here.
 * `streamed` is the text of the chunks, `otherOutput` says that something else than text came,
 * `ownPath` is `handlesRefusal` of the flow.
 */
export function runOutcome(end, { streamed = '', otherOutput = false, ownPath = false } = {}) {
  if (end._variant === 'StreamBody.Closed') return withoutText('lost');
  const error = String(end.error ?? '');
  const finish = String(end.finishReason ?? '').toLowerCase();
  const refusal = protectionStop(error);
  if (refusal) return { state: 'refused', message: refusal, text: '' };
  const service = serviceStop(error);
  if (service) return { state: 'failed', message: service, text: '' };
  if (error || !FINISHED.has(finish)) {
    const known = FAILURES.find(([pattern]) => pattern.test(error));
    return withoutText(known ? known[1] : finish === 'cancelled' ? 'cancelled' : 'failed');
  }
  const answer = end.text || streamed;
  const value = jsonObject(answer);
  if (isCase(value)) return { state: 'refused', message: protectionStop(`data_protection.${value.reason}`), text: '' };
  const file = isFile(value);
  const text = file ? '' : answer;
  // A branch for the refusal may have turned the case into any text, so its flow is never a plain success.
  let state = 'done';
  if (ownPath) state = 'own_path';
  else if (finish === 'length') state = 'cut';
  else if (!text) state = otherOutput || file ? 'other' : 'empty';
  return { ...withoutText(state), text };
}

// An error frame answers a request the server refused to start, except for a stream cut half way.
const refusedFrame = (code) => {
  if (code === 'StreamCancelled') return 'lost';
  return code === 'PolicyDenied' || code === 'AuthRequired' ? 'denied' : 'not_sent';
};

/**
 * Sends the text once and resolves with the outcome; `onRun(runId)` tells the run's id as soon as it is recorded.
 * It rejects only when nothing has been sent. A `stepwise` run stops before every block and tells `onStep` of each;
 * `onOpen(release)` hands over what lets go of the run before its end.
 */
export async function sendText(flow, text, onRun, { stepwise = false, onStep = () => {}, onOpen = () => {} } = {}) {
  const graph = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(flow.flow_json));
  return new Promise((resolve, reject) => {
    const got = { streamed: '', otherOutput: false, ownPath: handlesRefusal(flow.flow_json) };
    ApiBinary.subscribe('flowInvokeRequest', {
      flowId: String(flow.id),
      // Also what tells the server that this is a run from the editor and not a conversation.
      graphSha256: bytesToHex(new Uint8Array(graph)),
      text,
      sessionId: crypto.randomUUID(),
      outputAudio: false,
      stepwise,
    }, {
      onChunk: (body) => {
        const kind = body._variant.split('.')[1];
        if (kind === 'TrialStep') onStep(body);
        else if (kind === 'Run') onRun(body.runId);
        else if (kind === 'Text') got.streamed += body.delta;
        else if (kind !== 'Transcript') got.otherOutput = true;
      },
      onEnd: (end) => resolve(runOutcome(end, got)),
      onError: (error) => resolve(withoutText(refusedFrame(error.code))),
    }).then(onOpen, reject);
  });
}

const RESULTS = {
  running: ['info', 'running'],
  done: ['success', 'done'],
  empty: ['success', 'done'],
  other: ['success', 'done'],
  cut: ['warning', 'check'],
  own_path: ['warning', 'check'],
  lost: ['warning', 'unknown'],
  refused: ['danger', 'refused'],
  busy: ['danger', 'failed'],
  timeout: ['danger', 'failed'],
  cancelled: ['danger', 'failed'],
  stopped: ['warning', 'stopped'],
  forgotten: ['warning', 'stopped'],
  failed: ['danger', 'failed'],
  denied: ['danger', 'not_run'],
  unavailable: ['danger', 'not_run'],
  changed: ['danger', 'not_run'],
  not_sent: ['danger', 'not_run'],
};
/** The tone and the title of an outcome. */
export const outcomeHead = (state) => ({ tone: RESULTS[state][0], title: T(`result.${RESULTS[state][1]}`) });

/**
 * Opens the window for `flow` (`{ id, name, flow_json }` as last saved) and returns it. Closing it does
 * not stop a run: the server may be half way through its writes, and the run is in Events either way.
 * `onTrial(text)` starts a run that stops before every block; that one is watched on the diagram, so the window goes.
 */
export function openFlowRun({ flow, anchor = null, onTrial, text: given = '' }) {
  const win = document.createElement('tf-window');
  const attributes = {
    title: T('title'), icon: 'play', buttons: 'close', modal: '', draggable: '',
    width: '640', 'min-width': '320', 'initial-x': 'center', 'initial-y': 'center',
  };
  for (const [name, value] of Object.entries(attributes)) win.setAttribute(name, value);
  win.innerHTML = `
    <div slot="body" class="tf-act fb-run">
      <div class="tf-act__subject">${escapeHtml(I18n.t('flow_publication.subject', { name: flow.name }))}</div>
      <tf-alert tone="warning" title="${escapeAttr(T('warning_title'))}" message="${escapeAttr(T('warning'))}"></tf-alert>
      <tf-textarea data-role="input" rows="7" label="${escapeAttr(T('input'))}" hint="${escapeAttr(T('input_hint'))}"></tf-textarea>
      <tf-checkbox data-role="stepwise" label="${escapeAttr(I18n.t('flow_trial.choice'))}"${given ? ' checked' : ''}></tf-checkbox>
      <tf-checkbox data-role="consent" label="${escapeAttr(T('consent'))}"></tf-checkbox>
      <tf-alert data-role="result" live hidden></tf-alert>
      <tf-textarea data-role="output" rows="7" readonly label="${escapeAttr(T('output'))}" hidden></tf-textarea>
    </div>
    <div slot="footer">
      <tf-button variant="ghost" icon="clock-glance" data-role="events" hidden>${escapeHtml(I18n.t('governance.open_events'))}</tf-button>
      <tf-button variant="ghost" data-role="close">${escapeHtml(I18n.t('common.close'))}</tf-button>
      <tf-button variant="primary" icon="play" data-role="submit" disabled>${escapeHtml(T('button'))}</tf-button>
    </div>`;
  const part = (role) => win.querySelector(`[data-role="${role}"]`);
  const [input, consent, result, output, events, close, submit] =
    ['input', 'consent', 'result', 'output', 'events', 'close', 'submit'].map(part);
  const stepwise = part('stepwise');

  let busy = false;
  let closed = false;
  let runId = null;
  let state = null;
  let mayReadEvents = false;
  // The author is at the outcome and has not gone back to the text or the consent.
  let reading = false;

  const syncSubmit = () => submit.toggleAttribute('disabled', busy || !consent.checked || !input.value.trim());
  // Without the id of the run only a lost connection still sends the reader there, to look for it.
  const syncEvents = () => { events.hidden = !mayReadEvents || !(runId || state === 'lost'); };
  const setBusy = (on) => {
    busy = on;
    input.toggleAttribute('readonly', on);
    consent.toggleAttribute('disabled', on);
    stepwise.toggleAttribute('disabled', on);
    submit.setAttribute('label', T(on ? 'busy' : 'button'));
    syncSubmit();
  };
  const show = (outcome) => {
    state = outcome.state;
    result.hidden = false;
    output.hidden = !outcome.text;
    output.value = outcome.text;
    output.moveToStart();
    syncEvents();
    const [tone, title] = RESULTS[state];
    result.setAttribute('tone', tone);
    result.setAttribute('title', T(`result.${title}`));
    result.setAttribute('message', outcome.message);
  };
  // The outcome stands last, so this ends at the bottom of the window's body when all of it fits.
  const reveal = () => result.scrollIntoView({ block: 'start' });
  const onResize = () => { if (reading) reveal(); };

  const run = async () => {
    if (busy || submit.hasAttribute('disabled')) return;
    const text = input.value;
    const size = new TextEncoder().encode(text).length;
    if (size > INPUT_MAX_BYTES) {
      input.setAttribute('error', T('input_too_long', { size: formatBytes(size), max: formatBytes(INPUT_MAX_BYTES) }));
      input.focus();
      return;
    }
    if (stepwise.checked) {
      win.close(true);
      onTrial(text);
      return;
    }
    setBusy(true);
    runId = null;
    reading = true;
    show(withoutText('running'));
    reveal();
    const outcome = await sendText(flow, text, (id) => { runId = id; syncEvents(); })
      .catch(() => withoutText('not_sent'));
    if (closed) return;
    // One consent stands for one run.
    consent.checked = false;
    setBusy(false);
    show(outcome);
    // The button that had the keyboard is locked now.
    const active = document.activeElement;
    if (!win.contains(active) || active.disabled) (output.hidden ? input : output).focus();
    // After the focus, which scrolls to its own field.
    reading = true;
    reveal();
  };

  input.addEventListener('input', () => { input.removeAttribute('error'); syncSubmit(); });
  consent.addEventListener('change', syncSubmit);
  submit.addEventListener('click', run);
  close.addEventListener('click', () => win.close());
  events.addEventListener('click', () => {
    win.close(true);
    Router.navigate('events', runId ? { run: runId } : {});
  });
  win.querySelector('.fb-run').addEventListener('focusin', ({ target }) => { reading = output.contains(target); });
  win.addEventListener('closing', () => {
    closed = true;
    window.removeEventListener('resize', onResize);
  });

  win.opener = focusTarget(anchor);
  document.body.appendChild(win);
  if (given) input.value = given;
  // A turned phone or a smaller browser window would leave the outcome under the footer. Added after the
  // window's own listener, which settles its size first.
  window.addEventListener('resize', onResize);
  ApiBinary.one('authMeRequest').then((me) => {
    mayReadEvents = ['events.read', 'events.read_all'].some((right) => me.orgPermissions?.includes(right));
    syncEvents();
  }).catch(() => { /* Without the reader's rights the window only leaves out the way to Events. */ });
  return win;
}
