// ===== File: flows-builder/outcomes.js - decisions of a person as conditions of the arrows that follow them =====

import { I18n } from '/js/i18n.js';

const ASKS = /^\s*vars\.([A-Za-z_]\w*)\s*(==|!=)\s*("(?:[^"\\]|\\.)*"|true|false)\s*$/u;
const negated = (label) => I18n.t('human_task.condition_not', { value: label });

export const answerCondition = (variable, value, negate = false) => `vars.${variable} ${negate ? '!=' : '=='} ${JSON.stringify(value)}`;

/** What a decision may go by: the buttons of a task with more than one, or a field answered from a list. `{ id, variable, name, icon, answers: [[value, label]] }` */
export function decisionSources({ nodes, processModel, optionName = (option) => option }) {
  const tasks = nodes.filter((node) => node.type === 'bpmn_user_task' && node.config.work?.outcomes.length > 1)
    .map((node) => ({ id: `task:${node.id}`, variable: node.config.work.outcomeVariable, name: node.label, answers: node.config.work.outcomes.map(({ id, label }) => [id, label]) }));
  const fields = (processModel?.fields ?? []).filter((field) => field.kind === 'YesNo' || (field.kind === 'Choice' && field.options.length))
    .map((field) => ({ id: `field:${field.id}`, variable: field.id, name: field.name, answers: field.kind === 'YesNo' ? [[true, I18n.t('common.yes')], [false, I18n.t('common.no')]] : field.options.map((option) => [option, optionName(option)]) }));
  return [...tasks, ...fields];
}

/** The answer a condition waits for: `{ source, value, negate, label }`, or null when it is a formula of its own. */
export function readAnswer(graph, condition) {
  const [, variable, sign, literal] = ASKS.exec(condition || '') ?? [];
  if (!variable) return null;
  let value;
  try { value = JSON.parse(literal); } catch { return null; }
  for (const source of decisionSources(graph)) {
    const answer = source.variable === variable && source.answers.find(([id]) => id === value);
    if (answer) return { source, value, negate: sign === '!=', label: sign === '!=' ? negated(answer[1]) : answer[1] };
  }
  return null;
}

/** The task whose decision a gateway sorts: the nearest one before it that ends in a choice. */
export function decisionBefore({ nodes, edges }, gatewayId) {
  const byId = new Map(nodes.map((node) => [node.id, node]));
  const seen = new Set([gatewayId]);
  let level = [gatewayId];
  while (level.length) {
    const next = [];
    for (const edge of edges) {
      if (!level.includes(edge.to_node) || seen.has(edge.from_node)) continue;
      seen.add(edge.from_node);
      const node = byId.get(edge.from_node);
      if (node?.type === 'bpmn_user_task' && node.config.work?.outcomes.length > 1) return node;
      next.push(edge.from_node);
    }
    level = next;
  }
  return null;
}

/**
 * The conditions a new arrow out of a decision brings: its own, the first answer no other arrow takes, and that of the
 * only arrow so far when it still has none, because that one stands for the answer before it.
 */
export function outcomeConditions(graph, gate) {
  const work = decisionBefore(graph, gate.id)?.config.work;
  const ways = graph.edges.filter((edge) => edge.from_node === gate.id);
  if (!work) return { own: null, first: null };
  const taken = new Set(ways.map((edge) => readAnswer(graph, edge.condition)?.value));
  const [one, two] = work.outcomes.filter((outcome) => !taken.has(outcome.id)).map((outcome) => answerCondition(work.outcomeVariable, outcome.id));
  return ways.length === 1 && !ways[0].condition && gate.config.defaultFlowId !== ways[0].id && two ? { own: two, first: one } : { own: one ?? null, first: null };
}
