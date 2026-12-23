// ===== File: flows-builder/problems.js - what is still to be put right in a process before it can be published =====

import { escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { icon } from '/js/lib/workspace.js';
import { TfWindow } from '/js/components/tf-window.js';
import { acceptsIncoming, acceptsOutgoing } from '/js/modules/flows-builder/cards.js';
import { processBodies, processBoundaryKind, processElementNames, processNodeWarnings, processRepeatOutputGaps, processToCanvas, processUnusedDeclarations, processWarningText } from '/js/modules/flows-builder/bpmn.js';
import { workProblems } from '/js/modules/flows-builder/task-work.js';
import { formProblems } from '/js/modules/flows-builder/app-form.js';

const STARTS = new Set(['bpmn_start', 'bpmn_timer_start', 'bpmn_message_start']);
const ENDS = new Set(['bpmn_end', 'bpmn_error_end', 'bpmn_terminate_end']);
const SORTS = new Set(['bpmn_exclusive_gateway', 'bpmn_inclusive_gateway']);
const FORKS = new Set([...SORTS, 'bpmn_parallel_gateway', 'bpmn_event_based_gateway']);

// The steps a case can get to; an event on the edge of a step and the landing of a jump are reached without an arrow.
function reachable({ nodes, edges }) {
  const out = Map.groupBy(edges, (edge) => edge.from_node);
  const seen = new Set();
  const queue = nodes.filter((node) => STARTS.has(node.type)).map((node) => node.id);
  while (queue.length) {
    const id = queue.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    const jump = nodes.find((node) => node.id === id);
    for (const edge of out.get(id) ?? []) queue.push(edge.to_node);
    for (const node of nodes) {
      if (processBoundaryKind(node.type) && node.config.attachedToId === id) queue.push(node.id);
      if (jump?.type === 'bpmn_link_throw' && node.type === 'bpmn_link_catch' && node.config.definition?.name === jump.config.definition?.name) queue.push(node.id);
    }
  }
  return seen;
}

/**
 * `[{ tone: 'bad' | 'warn', text, nodeId, tab }]` for the whole model, every body included. A `bad` one is what the
 * server refuses at publication; `tab` names the part of the panel where it is put right.
 */
export function processProblems(model, options) {
  const blocks = options?.serviceBlocks;
  const names = processElementNames(model);
  const found = formProblems(model, options?.forms);
  const add = (tone, nodeId, text, tab = null) => found.push({ tone, nodeId, text, tab });
  const say = (tone, nodeId, key, params) => add(tone, nodeId, I18n.t(`bpmn.problem_${key}`, { name: names.get(nodeId), ...params }));
  for (const { processId, path } of processBodies(model)) {
    const graph = processToCanvas(model, path, processId);
    const { nodes, edges } = graph;
    if (!nodes.some((node) => STARTS.has(node.type))) say('bad', path.at(-1) ?? null, 'no_start');
    if (!nodes.some((node) => ENDS.has(node.type))) say('bad', path.at(-1) ?? null, 'no_end');
    const reached = reachable(graph);
    for (const node of nodes) {
      const out = edges.filter((edge) => edge.from_node === node.id);
      if (!reached.has(node.id) && !processBoundaryKind(node.type) && acceptsIncoming(node.type)) say('bad', node.id, 'unreachable');
      if (acceptsOutgoing(node.type) && !out.length) say('bad', node.id, 'no_way_on');
      if (!FORKS.has(node.type) && out.length > 1) say('bad', node.id, 'many_ways');
      if (SORTS.has(node.type) && out.length > 1) {
        for (const edge of out) if (!edge.condition?.trim() && node.config.defaultFlowId !== edge.id) say('bad', node.id, 'way_without_condition', { to: names.get(edge.to_node) });
      }
      for (const key of processNodeWarnings(node, blocks)) add('bad', node.id, `${names.get(node.id)}: ${processWarningText(node, key, blocks)}`);
      if (node.type === 'bpmn_service_task' && !node.config.implementation && !node.config.flowId) say('bad', node.id, 'nothing_to_run');
      if (node.type === 'bpmn_script_task' && !node.config.script?.trim()) say('bad', node.id, 'no_script');
      if (node.config.messageRef === '') say('bad', node.id, 'no_message');
      if (node.config.signalRef === '') say('bad', node.id, 'no_signal');
      if (node.config.work) for (const { tone, text, tab } of workProblems(model, node, graph)) add(tone, node.id, `${names.get(node.id)}: ${text}`, tab);
    }
  }
  for (const { kind, name } of processUnusedDeclarations(model)) add('bad', null, I18n.t(`bpmn.unused_${kind}`, { name }));
  for (const { name, nodeId = null } of processRepeatOutputGaps(model)) add('bad', nodeId, I18n.t('bpmn.repeat_output_missing', { node: name }));
  return found.sort((a, b) => (a.tone === 'warn') - (b.tone === 'warn'));
}

/** Lists them; a press on one closes the window and shows the place (`go(problem)`). */
export function openProblems(problems, { lead = '', go }) {
  const body = document.createElement('div');
  body.className = 'fb-problems';
  body.innerHTML = `${lead ? `<p>${escapeHtml(lead)}</p>` : ''}${problems.map(({ tone, text, nodeId }, index) => `<tf-button variant="ghost" class="fb-problem is-${tone}" data-index="${index}"${nodeId ? '' : ' data-still'}>${icon('alert')}<span>${escapeHtml(text)}</span>${nodeId ? icon('chevron-right') : ''}</tf-button>`).join('') || `<p>${escapeHtml(I18n.t('bpmn.problems_none'))}</p>`}`;
  TfWindow.open({ title: I18n.t(problems.length ? 'bpmn.problems_title' : 'bpmn.problems_ready'), icon: problems.length ? 'alert' : 'check-circle', body, buttons: 'close', width: 520, modal: true });
  const win = body.closest('tf-window');
  win.classList.add('os-window');
  body.addEventListener('click', (event) => {
    const problem = problems[Number(event.target.closest('[data-index]')?.dataset.index ?? -1)];
    if (!problem?.nodeId) return;
    win.close(true);
    go(problem);
  });
}
