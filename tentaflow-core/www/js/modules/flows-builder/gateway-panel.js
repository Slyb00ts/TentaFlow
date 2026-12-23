// ===== File: flows-builder/gateway-panel.js - the panel of a decision: what it goes by and which answer leads where =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { button, icon } from '/js/lib/workspace.js';
import { getNodeName } from '/js/modules/flows-builder/node-i18n.js';
import { processNodeLabels } from '/js/modules/flows-builder/bpmn.js';
import { answerCondition, decisionBefore, decisionSources, readAnswer } from '/js/modules/flows-builder/outcomes.js';
import { formHtml, hint, row, section, select, textArea, textInput, toggle } from '/js/modules/flows-builder/panel.js';

const t = (key, params) => I18n.t(`bpmn.${key}`, params);
const FORMULA = 'formula';
const sorts = (node) => ['bpmn_exclusive_gateway', 'bpmn_inclusive_gateway'].includes(node?.type);

/** Whether the arrows out of a step are ways to choose from. */
export const isDecision = (canvas, node) => sorts(node) && canvas.edges.filter((edge) => edge.from_node === node.id).length > 1;

export class GatewayPanel {
  constructor(opts, redraw) {
    Object.assign(this, { opts, redraw, chosen: new Map() });
    this.acts = { 'way-delete': (_el, id) => { const canvas = this.canvas; canvas.selectEdge(id); canvas.deleteSelected(); } };
  }

  get canvas() { return this.opts.getCanvas(); }

  _ways(node) { return this.canvas.edges.filter((edge) => edge.from_node === node.id); }

  /** What the ways go by: what was picked, what their conditions already ask about, or the decision that comes before. */
  _source(node) {
    const picked = this.chosen.get(node.id);
    const sources = decisionSources(this.canvas);
    if (picked) return sources.find((source) => source.id === picked) ?? (picked === FORMULA ? FORMULA : null);
    const conditions = this._ways(node).map((edge) => edge.condition).filter((condition) => condition?.trim());
    if (conditions.length) {
      const asked = conditions.map((condition) => readAnswer(this.canvas, condition)?.source.id);
      return (asked[0] && asked.every((id) => id === asked[0]) && sources.find((source) => source.id === asked[0])) || FORMULA;
    }
    const before = decisionBefore(this.canvas, node.id);
    return sources.find((source) => source.id === `task:${before?.id}`) ?? null;
  }

  _wayHtml(node, edge, source, on = false) {
    const { readOnly: disabled } = this.canvas;
    const name = processNodeLabels(this.canvas.nodes, this.canvas.templates).get(edge.to_node) ?? getNodeName(this.canvas.node(edge.to_node)?.type);
    const fallback = node.config.defaultFlowId === edge.id;
    const said = readAnswer(this.canvas, edge.condition);
    // A value travels through the list as its place in it, so any text of an option is safe there.
    const at = source && source !== FORMULA && said ? `${said.negate ? '!' : '='}${source.answers.findIndex(([value]) => value === said.value)}` : '';
    // Of several ways that may all run, the one for "nothing else fits" carries no condition of its own.
    const bare = fallback && node.type === 'bpmn_inclusive_gateway';
    const condition = source === FORMULA
      ? `<div class="fb-over">${textArea(`way.formula.${edge.id}`, edge.condition, t('condition'), { rows: 2, disabled: disabled || bare, placeholder: 'vars.kwota > 100000.0' })}</div>`
      : formHtml([row(t('way_when'), select(`way.answer.${edge.id}`, [['', t('way_none')], ...(source?.answers ?? []).map(([, label], index) => [`=${index}`, label]), ...(source?.answers.length > 2 || said?.negate ? source.answers.map(([, label], index) => [`!${index}`, I18n.t('human_task.condition_not', { value: label })]) : [])], at, t('way_when'), { disabled: disabled || bare || !source }))]);
    return `<div class="fb-way${on ? ' is-on' : ''}" data-way="${escapeAttr(edge.id)}"><div class="fb-way-head">${icon('arrow-right')}<b title="${escapeAttr(name)}">${escapeHtml(name)}</b>${disabled ? '' : button('way-delete', t('way_delete', { name }), { id: edge.id, icon: 'trash', variant: 'ghost', only: 'icon' })}</div>
      ${condition}${toggle(`way.default.${edge.id}`, fallback, t('way_default'), { disabled })}</div>`;
  }

  html(node) {
    const { readOnly: disabled } = this.canvas;
    const ways = this._ways(node);
    const several = node.type === 'bpmn_inclusive_gateway';
    if (ways.length < 2) {
      const joins = this.canvas.edges.filter((edge) => edge.to_node === node.id).length > 1;
      return `${formHtml([row(I18n.t('flows.col_name'), textInput('name', node.label, I18n.t('flows.col_name'), { disabled }))])}${hint(t(joins ? (several ? 'or_join_hint' : 'way_join') : 'way_too_few'))}`;
    }
    const source = this._source(node);
    const sources = decisionSources(this.canvas);
    const list = [['', t('way_choose')], ...sources.map(({ id, name }) => [id, t(id.startsWith('task:') ? 'way_by_task' : 'way_by_field', { name })]), [FORMULA, t('way_by_formula')]];
    return `${formHtml([
      row(t('way_question'), textInput('name', node.label, t('way_question'), { disabled })),
      row(t('way_by'), select('gate.by', list, source?.id ?? source ?? '', t('way_by'), { disabled }), sources.length ? '' : t('way_no_sources')),
    ])}${several ? hint(t('or_hint')) : ''}${section(t('ways'), 'branch')}<div class="fb-ways">${ways.map((edge) => this._wayHtml(node, edge, source)).join('')}</div>`;
  }

  /** The panel of one arrow out of a decision: the same way as on the list of all of them. */
  wayHtml(node, edge) { return this._wayHtml(node, edge, this._source(node), true); }

  /** One finished change of a control about `node`, the gateway; `false` when the control is not one of a decision. */
  set(node, key, value) {
    const [part, what, ...rest] = key.split('.');
    const id = rest.join('.');
    const { onEdgeChange, onConfigChange } = this.opts;
    if (part === 'gate') {
      this.chosen.set(node.id, value);
      const source = decisionSources(this.canvas).find((entry) => entry.id === value);
      // A condition about something else would stay behind unseen.
      if (value !== FORMULA) for (const edge of this._ways(node)) if (edge.condition && readAnswer(this.canvas, edge.condition)?.source.id !== source?.id) onEdgeChange(edge.id, { condition: null });
    } else if (part === 'way') {
      const source = this._source(node);
      if (what === 'formula') onEdgeChange(id, { condition: value.trim() || null });
      if (what === 'answer') { const answer = source.answers[Number(value.slice(1))]; onEdgeChange(id, { condition: value ? answerCondition(source.variable, answer[0], value.startsWith('!')) : null }); }
      if (what === 'default') {
        if (value && node.type === 'bpmn_inclusive_gateway') onEdgeChange(id, { condition: null });
        onConfigChange(node.id, { defaultFlowId: value ? id : null });
      }
    } else return false;
    this.redraw();
    return true;
  }
}
