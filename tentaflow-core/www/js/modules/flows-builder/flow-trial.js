// ===== File: flows-builder/flow-trial.js - running a flow one block at a time, on its diagram =====
//
// Unlike the trial of a process nothing here is pretended: a block that is let go sends, writes and calls,
// so no step can be taken back and the panel says first what the block will do. The text, what the blocks
// were given and what they handed on live in this window only. The run belongs to it: when the window lets
// go of the run, the server stops it and the blocks that wait do not run.

import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { Router } from '/js/router.js';
import { button, icon } from '/js/lib/workspace.js';
import { getNodeName } from '/js/modules/flows-builder/node-i18n.js';
import { hint, note, panelHtml, properties, section } from '/js/modules/flows-builder/panel.js';
import { outcomeHead, sendText } from '/js/modules/flows-builder/run-text.js';
import '/js/components/tf-alert.js';
import '/js/components/tf-code-editor.js';
import '/js/components/tf-textarea.js';

const t = (key, values) => I18n.t(`flow_trial.${key}`, values);

// The server says whether a block does anything outside the run; its kind only names what. A kind missing
// here gets the general sentence, so a new block is never described by a wrong one.
const DOES = {
  bus_publish: 'message', send_email: 'email', camera_alert: 'alarm', external_service: 'service', document_create: 'file', persist_turn: 'conversation',
  memory: 'memory', vector: 'knowledge', store: 'knowledge', tentagraf_build: 'knowledge',
  agent: 'agent', spawn: 'agent', delegate_cli: 'agent', subflow: 'flow', loop: 'steps', map: 'steps', tool_exec: 'tool', exec_command: 'command', patch_review: 'patch',
};
// Longer values and deeper objects are read as they are, not as rows of a table.
const ROWS = 12;
const ROW_TEXT = 160;

/** What letting the block go will do outside the run, or an empty text for a block that does nothing there. */
export function warningOf(step, node) {
  if (!step.effect) return '';
  if (step.together.length) return t('does.steps');
  const what = step.effect === 'unknown' ? null : DOES[node?.type];
  const topic = what === 'message' ? String(node.config?.topic ?? '').trim() : '';
  if (topic) return t('does.message_to', { topic });
  return t(`does.${what ?? 'unknown'}`);
}

/**
 * The arrows the run surely went along. A block with several ways out does not tell which it took, so an
 * arrow of it counts only when nothing else explains how the block at its end was reached.
 */
export function takenEdges(edges, done, reached) {
  const ports = new Map();
  for (const edge of edges) ports.set(edge.from_node, (ports.get(edge.from_node) ?? new Set()).add(edge.from_port));
  const ways = edges.filter((edge) => done.has(edge.from_node) && reached.has(edge.to_node));
  return new Set(ways.filter((edge) => ports.get(edge.from_node).size === 1 || ways.filter((other) => other.to_node === edge.to_node).length === 1).map((edge) => edge.id));
}

function parsed(text) {
  try { return JSON.parse(text); } catch { return undefined; }
}

const isPlain = (value) => value === null || typeof value !== 'object';
const plainText = (value) => (typeof value === 'boolean' ? I18n.t(value ? 'common.yes' : 'common.no') : value === null ? '-' : String(value));

/** One side of a block as `{ html, text }`; `text` is the value of the field named `[data-side]` in `html`. */
export function sideOf(data) {
  if (!data) return { html: hint(t('nothing')) };
  if (data.hidden) return { html: note(t('hidden'), 'info') };
  const value = data.cut ? undefined : parsed(data.text);
  if (value === null || !data.text) return { html: hint(t('nothing')) };
  if (typeof value?.binary === 'string') return { html: hint(t('file', { type: value.binary })) };
  if (value?.embedding_dim) return { html: hint(t('vector')) };
  const cut = data.cut ? hint(t('cut')) : '';
  // What a model answered comes as a turn of a conversation; its author wants the answer.
  if (value?.role === 'assistant' && typeof value.content === 'string' && value.content && !value.tool_calls) return { html: textHtml(), text: value.content };
  if (!value || typeof value !== 'object') return { html: `${textHtml()}${cut}`, text: data.text };
  const rows = Object.entries(value);
  if (!Array.isArray(value) && rows.length && rows.length <= ROWS && rows.every(([, one]) => isPlain(one) && String(one).length <= ROW_TEXT)) {
    return { html: properties(rows.map(([name, one]) => [name, escapeHtml(plainText(one))])) };
  }
  return { html: `<tf-code-editor data-side readonly language="json" aria-label="${escapeAttr(t('content'))}"></tf-code-editor>`, text: JSON.stringify(value, null, 2) };
}

const textHtml = () => `<tf-textarea data-side readonly autogrow rows="2" aria-label="${escapeAttr(t('content'))}"></tf-textarea>`;

export class FlowTrial {
  /** `flow` is `{ id, name, flow_json }` as last saved, `text` what its start gets. */
  constructor({ flow, text }) {
    Object.assign(this, { flow, text, steps: new Map(), waiting: null, working: null, free: false, stopping: false, busy: false, error: '', picked: '', trialId: '', eventsId: '', outcome: null, mayReadEvents: false, ended: false, release: () => {} });
  }

  /**
   * Where the trial is drawn: `host` is the details panel, `canvas` the diagram, `onChange()` is told after every
   * step, `onShow(nodeId)` brings a block to view, `onAgain()` opens the window of a run with the same text. A
   * repainted screen attaches the same trial again, and the run goes on.
   */
  attach({ host, canvas, onChange, onShow, onAgain }) { Object.assign(this, { host, canvas, onChange, onShow, onAgain }); }

  async begin() {
    ApiBinary.one('authMeRequest').then((me) => {
      this.mayReadEvents = ['events.read', 'events.read_all'].some((right) => me.orgPermissions?.includes(right));
      if (this.outcome) this._settle();
    }).catch(() => { /* Without the reader's rights the panel only leaves out the way to Events. */ });
    this.outcome = await sendText(this.flow, this.text, (id) => { this.eventsId = id; }, {
      stepwise: true,
      onStep: (step) => this._take(step),
      onOpen: (release) => { this.release = release; if (this.ended) release(); },
    });
    // Its author stopped it, so this is not something that went wrong.
    if (this.stopping && this.outcome.state === 'cancelled') this._stopped();
    Object.assign(this, { waiting: null, working: null, busy: false, error: '', picked: '', release: () => {} });
    this._settle();
  }

  _stopped() { this.outcome = { state: 'stopped', message: I18n.t('flow_run.state.stopped'), text: '' }; }

  _take({ runId, nodeId, ...rest }) {
    const step = { nodeId, ...rest };
    this.trialId = runId;
    if (step.state === 'waiting') {
      Object.assign(this, { waiting: step, working: null, busy: false, picked: '' });
    } else {
      // The course is told in the order in which the blocks ended.
      this.steps.delete(nodeId);
      this.steps.set(nodeId, step);
      if (this.working?.nodeId === nodeId) this.working = null;
    }
    this._settle();
  }

  _settle() {
    if (this.ended) return;
    this.draw();
    this.onChange();
    const at = this.picked || this.waiting?.nodeId;
    if (at && at !== this.shown) this.onShow(at);
    this.shown = at;
  }

  // ---- what the author asks for ----------------------------------------------------------------------------

  act(what) {
    if (what.startsWith('show:')) this._pick(what.slice(5));
    else if (what === 'back') this._pick('');
    else if (what === 'again') this.onAgain();
    else if (what === 'events') Router.navigate('events', { run: this.eventsId });
    else if (this.outcome || this.stopping) return;
    else if (what === 'stop') this._command('Stop', { stopping: true });
    else if (this.waiting && !this.busy) this._command(what === 'finish' ? 'Finish' : 'Next', { working: this.waiting, waiting: null, free: what === 'finish' });
  }

  /** Shows a block that is behind; false when the run has not been there. */
  pick(nodeId) {
    const step = [...this.steps.values()].find((one) => one.nodeId === nodeId || one.together.includes(nodeId));
    if (step) this._pick(step.nodeId);
    else if (this.waiting?.nodeId === nodeId) this._pick('');
    return !!step || this.waiting?.nodeId === nodeId;
  }

  _pick(nodeId) {
    this.picked = nodeId;
    this._settle();
  }

  async _command(command, change) {
    // Before the first block has reported there is no name to stop the run by; letting go of it does the same.
    if (!this.trialId) { this.release(); this._stopped(); this._settle(); return; }
    const { waiting, working, free, stopping } = this;
    Object.assign(this, change, { busy: true, error: '' });
    this._settle();
    try {
      await ApiBinary.one('flowTrialRequest', { runId: this.trialId, command, nodeId: waiting?.nodeId });
    } catch (error) {
      // The end of the run or its next block may have come first; then nothing was lost.
      if (this.outcome || this.waiting || (command !== 'Stop' && this.working !== waiting)) return;
      console.warn('[trial] a command was not taken:', error?.message);
      Object.assign(this, { waiting, working, free, stopping, busy: false, error: t('not_taken') });
      this._settle();
    }
  }

  /** The author leaves the trial, or the screen. */
  end() {
    this.ended = true;
    this.release();
  }

  // ---- the diagram -----------------------------------------------------------------------------------------

  overlay() {
    const nodes = new Map();
    const done = new Set();
    const mark = (step, tone, sprite, label) => { for (const id of [step.nodeId, ...step.together]) nodes.set(id, { count: 0, tone, icon: sprite, label }); };
    for (const step of this.steps.values()) {
      if (step.state === 'ok') for (const id of [step.nodeId, ...step.together]) done.add(id);
      if (step.state === 'error') mark(step, 'incident', 'alert', t('failed'));
    }
    if (this.working && !this.free) mark(this.working, 'waiting', 'clock', t('works'));
    if (this.waiting) mark(this.waiting, 'active', 'play', t('waits'));
    return { nodes, visitedNodeIds: done, takenEdgeIds: takenEdges(this.canvas.edges, done, new Set([...done, ...nodes.keys()])), edgeTakenLabel: I18n.t('bpmn.diagram_edge_taken'), edgeNotTakenLabel: I18n.t('bpmn.diagram_edge_not_taken') };
  }

  // ---- the panel -------------------------------------------------------------------------------------------

  _name({ nodeId, together }) { return [nodeId, ...together].map((id) => this.canvas.nameOf(this.canvas.node(id))).join(', '); }

  draw() {
    const { host, outcome, waiting, working } = this;
    const picked = this.steps.get(this.picked);
    const [title, body, texts] = picked ? this._behind(picked) : outcome ? this._over(outcome) : waiting && !this.stopping ? this._before(waiting) : this._moving(working);
    const step = picked ?? (outcome || this.stopping ? null : waiting ?? (this.free ? null : working));
    const node = step && this.canvas.node(step.nodeId);
    const kind = node ? getNodeName(node.type, this.canvas.templates.get(node.type)?.label) : '';
    host.innerHTML = panelHtml({ icon: 'play', type: I18n.t('bpmn.trial_kind'), menu: false, title, sub: kind === title ? '' : escapeHtml(kind),
      body: `<div role="alert">${this.error ? `<tf-alert tone="danger" message="${escapeAttr(this.error)}"></tf-alert>` : ''}</div><div data-role="trial-step">${body}</div>${this._courseHtml()}` });
    host.querySelectorAll('[data-side]').forEach((field, index) => { field.value = texts[index]; });
  }

  _before(step) {
    const warning = warningOf(step, this.canvas.node(step.nodeId));
    const given = sideOf(step.input);
    return [this._name(step), `${hint(t('waits_hint'))}${warning ? note(warning) : ''}${section(t('given'))}${given.html}
      <div class="os-actions">${button('trial', t('next'), { id: 'next', icon: 'play', variant: 'primary', disabled: this.busy })}${button('trial', t('finish'), { id: 'finish', disabled: this.busy })}</div>`, [given.text].filter((text) => text !== undefined)];
  }

  _behind(step) {
    const back = `<div class="os-actions">${button('trial', t('back'), { id: 'back', icon: 'undo' })}</div>`;
    if (step.state === 'skipped') return [this._name(step), `${hint(t('skipped_hint'))}${back}`, []];
    const [given, gave] = [sideOf(step.input), sideOf(step.output)];
    const result = step.state === 'error' ? note(t('failed_hint'), 'bad') : `${section(t('gave'))}${gave.html}`;
    return [this._name(step), `${section(t('was_given'))}${given.html}${result}${back}`, [given.text, step.state === 'error' ? undefined : gave.text].filter((text) => text !== undefined)];
  }

  _moving(step) {
    if (this.stopping) return [t('stopping'), hint(t('stopping_hint')), []];
    return step && !this.free ? [this._name(step), hint(t('works_hint')), []] : [t('goes'), hint(t('goes_hint')), []];
  }

  _over({ state, message, text }) {
    const { tone, title } = outcomeHead(state);
    const events = this.mayReadEvents && this.eventsId ? `<div class="fb-trial-side">${button('trial', I18n.t('governance.open_events'), { id: 'events', variant: 'link' })}</div>` : '';
    return [t('over'), `<div class="fb-trial-end is-${tone}">${icon(tone === 'success' ? 'check-circle' : 'alert')}<b>${escapeHtml(title)}</b><p class="os-hint">${escapeHtml(message)}</p></div>
      ${text ? `${section(I18n.t('flow_run.output'))}${textHtml()}` : ''}
      <div class="os-actions">${button('trial', t('again'), { id: 'again', icon: 'refresh' })}${button('trial-end', I18n.t('bpmn.trial_back_to_edit'), { variant: 'primary' })}</div>${events}`, text ? [text] : []];
  }

  _courseHtml() {
    const rows = [...this.steps.values()].filter((step) => step.state !== 'skipped').reverse();
    if (!rows.length) return '';
    return `<section class="fb-course"><div class="os-section">${icon('history')}${escapeHtml(I18n.t('bpmn.trial_course'))}<span class="fb-count">${rows.length}</span></div><ol>${rows.map((step) => {
      const bad = step.state === 'error';
      return `<li class="${bad ? 'is-bad' : ''}"><tf-button variant="ghost" class="ft-step" trailing-icon="chevron-right" data-act="trial" data-id="show:${escapeAttr(step.nodeId)}"${step.nodeId === this.picked ? ' aria-pressed="true"' : ''}><span class="fb-course-ico">${icon(bad ? 'alert' : 'check')}</span><span class="fb-own-text"><b>${escapeHtml(this._name(step))}</b><small>${escapeHtml(t(bad ? 'failed' : 'done'))}</small></span></tf-button></li>`;
    }).join('')}</ol></section>`;
  }
}
