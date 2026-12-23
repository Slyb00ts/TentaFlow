// ===== File: flows-builder/whole-form.js - the whole form at once: what every step does with every section, on every way a case may go =====

import { escapeAttr, escapeHtml } from '/js/utils.js';
import { I18n } from '/js/i18n.js';
import { icon } from '/js/lib/workspace.js';
import { TfWindow } from '/js/components/tf-window.js';
import { openMenu } from '/js/modules/flows-builder/menus.js';
import { onControls, select } from '/js/modules/flows-builder/panel.js';
import { processBoundaryKind, processElementNames, processToCanvas } from '/js/modules/flows-builder/bpmn.js';
import { readAnswer } from '/js/modules/flows-builder/outcomes.js';
import { BYSTANDERS, conditionContext, conditionText, formOf, ownFields, sectionFields } from '/js/modules/flows-builder/app-form.js';

const t = (key, params) => I18n.t(`app_form.${key}`, params);
const SIGN = { fill: 'edit', see: 'eye', when: 'branch', hide: 'minus' };
const STARTS = new Set(['bpmn_start', 'bpmn_timer_start', 'bpmn_message_start']);
const OWN = '';

/** The steps of one body and what follows each of them; an event on an edge follows its step, a jump its landing. */
function wayOf(model, path = []) {
  const graph = { ...processToCanvas(model, path, model.processId), processModel: model };
  const out = Map.groupBy(graph.edges, (edge) => edge.from_node);
  const beside = (node) => graph.nodes.filter((other) => (processBoundaryKind(other.type) && other.config.attachedToId === node.id)
    || (node.type === 'bpmn_link_throw' && other.type === 'bpmn_link_catch' && other.config.definition?.name === node.config.definition?.name)).map((other) => other.id);
  return { graph, byId: new Map(graph.nodes.map((node) => [node.id, node])), out: (id) => out.get(id) ?? [], beside, starts: graph.nodes.filter((node) => STARTS.has(node.type)).map((node) => node.id) };
}

/** The answer of a field an arrow waits for, or null. */
const waitsFor = (graph, edge, fieldId) => { const said = readAnswer(graph, edge.condition); return said?.source.id === `field:${fieldId}` ? said : null; };

/**
 * The steps a case can get to while a field has one value; without a field, every step. `without` is a step it never
 * passes. A way that leads back lets the field change, so the second time round every arrow is open.
 */
export function reached(way, fieldId = null, value = null, without = null) {
  const sorts = (id) => !!fieldId && way.out(id).some((edge) => waitsFor(way.graph, edge, fieldId));
  const fitting = (id) => {
    const edges = way.out(id);
    const match = edges.filter((edge) => { const said = waitsFor(way.graph, edge, fieldId); return said && (String(said.value) === value) !== said.negate; });
    return match.length ? match : edges.filter((edge) => way.byId.get(id).config.defaultFlowId === edge.id);
  };
  const next = (id, edges) => [...edges.map((edge) => edge.to_node), ...way.beside(way.byId.get(id))];
  const walk = (onlyFitting, never = null) => {
    const seen = new Set();
    const queue = [...way.starts];
    while (queue.length) {
      const id = queue.pop();
      if (seen.has(id) || id === never) continue;
      seen.add(id);
      queue.push(...next(id, onlyFitting && sorts(id) ? fitting(id) : way.out(id)));
    }
    return seen;
  };
  const first = walk(true);
  // Whether the fitting arrows alone bring a case to its end does not depend on the step left out.
  const ends = !fieldId || [...first].some((id) => !way.out(id).length && !way.beside(way.byId.get(id)).length);
  return ends && !without ? first : walk(ends, without);
}

/** People's tasks in the order a case comes to them, those of a sub-process in its place: `[{ id, root, path, node }]`. */
function tasksOf(model) {
  const visit = (path, root) => {
    const way = wayOf(model, path);
    const order = [];
    const queue = [...way.starts];
    const seen = new Set();
    while (queue.length) {
      const id = queue.shift();
      if (seen.has(id)) continue;
      seen.add(id);
      order.push(way.byId.get(id));
      queue.push(...way.out(id).map((edge) => edge.to_node), ...way.beside(way.byId.get(id)));
    }
    return [...order, ...way.graph.nodes.filter((node) => !seen.has(node.id))].flatMap((node) => {
      if (node.type === 'bpmn_sub_process') return visit([...path, node.id], root ?? node.id);
      return node.type === 'bpmn_user_task' && node.config.work ? [{ id: node.id, root: root ?? node.id, path, node }] : [];
    });
  };
  return visit([], null);
}

/**
 * `{ columns, sections, cell(section, column), ways, on(column) }` for one chosen way (`{ fieldId, value }` or null).
 * A condition this way settles for good is shown settled; the rest stays "it depends".
 */
export function wholeForm(model, forms, way) {
  const form = formOf(model, forms);
  const names = processElementNames(model);
  const context = conditionContext(model, forms, true);
  const main = wayOf(model);
  const tasks = tasksOf(model);
  const roots = new Map(tasks.map((task) => [task.id, task.root]));
  const field = (id) => (model.fields ?? []).find((entry) => entry.id === id);
  const all = reached(main, way?.fieldId, way?.value);
  const without = new Map();
  const settled = (when, column) => {
    if (when.Field) return way?.fieldId === when.Field.fieldId && when.Field.equals ? (when.Field.equals === way.value) !== when.Field.negate : null;
    const step = roots.get(when.Step.nodeId) ?? when.Step.nodeId;
    if (!main.byId.has(step)) return null;
    if (!all.has(step)) return !when.Step.done;
    if (column.who || column.root === step) return null;
    if (!without.has(step)) without.set(step, reached(main, way?.fieldId, way?.value, step));
    return without.get(step).has(column.root) ? null : when.Step.done;
  };
  const filled = (column) => (column.who ? model.application[column.who].edit : column.node.config.work.form.filter((entry) => entry.mode !== 'ReadOnly'));
  const sectionOf = (id) => field(id)?.section ?? OWN;
  const cell = (section, column) => {
    const mine = filled(column).filter((entry) => sectionOf(entry.fieldId) === section.id);
    const rules = column.who && model.application[column.who];
    const { sees = [], sections = [] } = column.node?.config.work ?? {};
    const shown = section.id === OWN ? sees.some((id) => sectionOf(id) === OWN) : rules ? !rules.hidden.includes(section.id) : sections.some((entry) => entry.section === section.id);
    if (mine.length && (shown || !rules)) return ['fill', mine.map((entry) => `${field(entry.fieldId).name}${column.who && entry.when ? ` (${conditionText(entry.when, context)})` : ''}`).join(', ')];
    if (!shown) return ['hide', ''];
    const when = section.id === OWN ? null : (rules ? rules.when : sections).find((entry) => entry.section === section.id)?.when;
    if (!when) return ['see', section.id === OWN ? sees.map((id) => field(id)?.name).filter(Boolean).join(', ') : sectionFields(form, section.id)];
    const known = settled(when, column);
    return [known === null ? 'when' : known ? 'see' : 'hide', conditionText(when, context)];
  };
  // The fields that send a case one way or another: a decision goes by them and there is more than one way out.
  const splits = new Map();
  for (const id of main.byId.keys()) if (main.out(id).length > 1) for (const edge of main.out(id)) { const said = readAnswer(main.graph, edge.condition); if (said?.source.id.startsWith('field:')) splits.set(said.source.id.slice(6), said.source); }
  const ways = [...splits].flatMap(([fieldId, source]) => source.answers.map(([value, label]) => ({ fieldId, value: String(value), label: `${source.name}: ${context.optionName(label)}` })));
  return {
    columns: [...BYSTANDERS.map((who) => ({ id: `@${who}`, who, name: t(`${who}_without`) })), ...tasks.map((task) => ({ ...task, name: names.get(task.id) }))],
    sections: [...form.sections, ...(ownFields(model).length ? [{ id: OWN, name: t('own_fields'), icon: 'list' }] : [])],
    cell, ways, on: (column) => !!column.who || all.has(column.root),
  };
}

/** What stands in the model for a section and a column, whatever the chosen way settles: `hide`, `see` or `when`. */
function ruleAt(model, section, column) {
  if (column.who) { const rules = model.application[column.who]; return rules.hidden.includes(section) ? 'hide' : rules.when.some((entry) => entry.section === section) ? 'when' : 'see'; }
  const entry = column.node.config.work.sections?.find((candidate) => candidate.section === section);
  return !entry ? 'hide' : entry.when ? 'when' : 'see';
}

/**
 * The window of the whole form. `edit(section, column, rule)` writes a change of a cell, `go(column, tab)` closes the
 * window and shows where the settings of the cell are.
 */
export function openWholeForm({ model, forms, name, readOnly, edit, go }) {
  const body = document.createElement('div');
  body.className = 'fb-whole-window';
  let chosen = '';
  let at = '@author';
  let whole = null;
  const read = () => {
    const [fieldId, value] = chosen ? JSON.parse(chosen) : [];
    whole = wholeForm(model(), forms, chosen ? { fieldId, value } : null);
  };
  const mark = (section, column) => {
    const [kind, text] = whole.cell(section, column);
    const label = `${section.name}, ${column.name}: ${t(`cell_${kind}`)}${text && kind !== 'hide' ? `. ${text}` : ''}`;
    return `<tf-button variant="ghost" class="fb-whole-cell is-${kind}" data-cell="${escapeAttr(JSON.stringify([section.id, column.id]))}" aria-haspopup="menu" aria-label="${escapeAttr(label)}" title="${escapeAttr(label)}">${icon(SIGN[kind])}</tf-button>`;
  };
  const draw = () => {
    read();
    const { columns, sections, cell, ways, on } = whole;
    const left = body.querySelector('.fb-whole-table')?.scrollLeft ?? 0;
    const one = columns.find((column) => column.id === at) ?? columns[0];
    body.innerHTML = `<div class="fb-whole-head">${ways.length ? `<label><span>${escapeHtml(t('way'))}</span>${select('way', [['', t('way_any')], ...ways.map((way) => [JSON.stringify([way.fieldId, way.value]), way.label])], chosen, t('way_label'))}</label>` : ''}<span class="tf-toolbar-spacer"></span>
      <span class="fb-whole-keys">${Object.entries(SIGN).map(([kind, sprite]) => `<span class="is-${kind}">${icon(sprite)}${escapeHtml(t(`cell_${kind}`))}</span>`).join('')}</span></div>
      <div class="fb-whole-table"><table><thead><tr><th scope="col">${escapeHtml(t('section'))}</th>${columns.map((column) => `<th scope="col" class="${on(column) ? '' : 'is-out'}">${escapeHtml(column.name)}</th>`).join('')}</tr></thead>
        <tbody>${sections.map((section) => `<tr><th scope="row"><span>${icon(section.icon)}${escapeHtml(section.name)}</span></th>${columns.map((column) => `<td class="${on(column) ? '' : 'is-out'}">${mark(section, column)}</td>`).join('')}</tr>`).join('')}</tbody></table></div>
      <div class="fb-whole-one"><label><span>${escapeHtml(t('step'))}</span>${select('at', columns.map((column) => [column.id, on(column) ? column.name : t('step_off_way', { name: column.name })]), one.id, t('step'))}</label>
        ${sections.map((section) => { const [kind, text] = cell(section, one); return `<div class="fb-own">${icon(section.icon)}<span class="fb-own-text"><b>${escapeHtml(section.name)}</b><small>${escapeHtml([t(`cell_${kind}`), ['when', 'fill'].includes(kind) ? text : ''].filter(Boolean).join(': '))}</small></span>${mark(section, one)}</div>`; }).join('')}</div>
      <div class="os-hint">${escapeHtml(t(readOnly ? 'whole_reading' : 'whole_hint'))}</div>`;
    body.querySelector('.fb-whole-table').scrollLeft = left;
  };
  draw();
  onControls(body, (key, value) => { if (key === 'way') chosen = value; else at = value; draw(); });
  TfWindow.open({ title: t('whole_title', { name }), icon: 'table', width: 1160, body, buttons: 'close', modal: true });
  const win = body.closest('tf-window');
  win.classList.add('os-window');
  const jump = (column, tab) => { win.close(true); go(column, tab); };
  body.addEventListener('click', (event) => {
    const button = event.target.closest('[data-cell]');
    if (!button) return;
    const [sectionId, columnId] = JSON.parse(button.dataset.cell);
    const column = whole.columns.find((entry) => entry.id === columnId);
    const rule = sectionId === OWN ? null : ruleAt(model(), sectionId, column);
    const set = (next) => { if (next !== rule) edit(sectionId, column, next); if (next === 'when') jump(column, 'sees'); else draw(); };
    openMenu(button, [
      ...(readOnly || !rule ? [] : ['see', 'when', 'hide'].map((id) => ({ label: t(`cell_set_${id}`), icon: SIGN[id], checked: id === rule, run: () => set(id) }))),
      !readOnly && rule && { separator: true },
      column.who ? { label: t('may_change'), icon: 'edit', run: () => jump(column, 'sees') } : { label: I18n.t('human_task.tab_form'), icon: 'edit', run: () => jump(column, 'form') },
      !column.who && { label: t('show_step'), icon: 'enter', run: () => jump(column, 'sees') },
    ]);
  });
}
