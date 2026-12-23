// ===== File: flows-builder/menus.js - the menus of the diagram: of a step, a lane, a loop, and of adding =====
//
// `ctx` is what a menu acts on: `{ canvas, palette, mode, waitFor(place), openBody(id), openCalled(id), showForm(id) }`.
// An entry of a menu does the same as the button or the key that stands for it.

import { I18n } from '/js/i18n.js';
import { openActionMenu } from '/js/lib/actions/index.js';
import { openFormWindow } from '/js/lib/actions/form-window.js';
import { allowedAtDepth, STEP_GROUPS, topTemplates } from '/js/modules/flows-builder/palette.js';
import { acceptsIncoming, acceptsOutgoing, isProcessCard } from '/js/modules/flows-builder/cards.js';
import { nodeIconId } from '/js/modules/flows-builder/node-visuals.js';
import { getNodeDisplayTitle } from '/js/modules/flows-builder/node-i18n.js';
import { loopName } from '/js/modules/flows-builder/canvas-view.js';
import { processNodeLabels } from '/js/modules/flows-builder/bpmn.js';
import { formHtml, row, textInput } from '/js/modules/flows-builder/panel.js';

const LINE = { separator: true };
const GROUP_ICON = { tasks: 'check-square', gateways: 'branch', boundary: 'clock', signals: 'broadcast', events: 'play' };
// A finger near an entry of a long list is lost; past this many the panel with its search is the better list.
const LONGEST_LIST = 14;

export const openMenu = (anchor, items) => openActionMenu(anchor, items.filter(Boolean), '', { cls: 'os-menu' });

/** A menu where the pointer let go: it hangs on a point of the screen instead of a button. */
export function openMenuAt({ x, y }, items) {
  const anchor = document.createElement('span');
  anchor.className = 'os-anchor';
  anchor.style.cssText = `left:${x}px;top:${y}px;width:1px;height:1px`;
  document.body.append(anchor);
  const menu = openMenu(anchor, items);
  menu?.addEventListener('close', () => setTimeout(() => anchor.remove(), 0));
}

const titleOf = (canvas, node) => getNodeDisplayTitle(node, canvas.templates.get(node.type));
const iconOf = (canvas, node) => nodeIconId(node.type, canvas.templates.get(node.type)?.icon, canvas.templates.get(node.type)?.category);

/**
 * What can be put in one place: after a step (`from`, `port`), where an arrow was let go (`at`) or on an
 * arrow (`edge`). The most used ones first; the rest is in the panel, which then waits for a choice.
 */
export function addItems(ctx, place) {
  const { canvas, palette, mode } = ctx;
  const process = mode === 'bpmn';
  const templates = palette.getTemplates().filter((tpl) => allowedAtDepth(tpl, canvas.processPath?.length ?? 0));
  const from = canvas.node(place.from);
  const fits = (tpl) => !process || !place.edge || acceptsOutgoing(tpl.nodeType);
  const entry = (tpl) => ({ label: palette.nameOf(tpl), icon: nodeIconId(tpl.nodeType, tpl.icon, tpl.category), run: () => canvas.addStep(tpl, place) });
  const items = topTemplates(templates, mode).filter(fits).map(entry);
  const all = { label: I18n.t(process ? 'flows_palette.all_steps' : 'flows_palette.all_blocks'), icon: 'search', run: () => ctx.waitFor(place) };
  if (!process) return [...items, LINE, all];
  const groups = Object.entries(STEP_GROUPS).map(([id, names]) => {
    // An event on the edge belongs to a step, not to a place; nothing leads to a start or to the end of a jump.
    if (id === 'boundary' && (place.at || place.edge || !from || !isProcessCard(from.type))) return null;
    const list = names.map((name) => templates.find((tpl) => tpl.nodeType === `bpmn_${name}` && !tpl.preset))
      .filter((tpl) => tpl && (id === 'boundary' || acceptsIncoming(tpl.nodeType)) && fits(tpl));
    return list.length ? { label: I18n.t(`bpmn.category_${id}`), icon: GROUP_ICON[id], items: list.map(entry) } : null;
  });
  return [...items, LINE, ...groups.filter(Boolean), all];
}

export function nodeItems(ctx, id) {
  const { canvas, mode } = ctx;
  const node = canvas.node(id);
  if (!node) return [];
  const process = mode === 'bpmn';
  const edits = !canvas.readOnly && !canvas.runtimeOverlay;
  const goesOn = edits && canvas.leadsOn(id);
  const labels = process ? processNodeLabels(canvas.nodes, canvas.templates) : null;
  const targets = goesOn ? canvas.nodes.filter((other) => !canvas.connectionRefusal(id, other.id)) : [];
  const regions = process ? [] : canvas.regions();
  const inLoop = !process && node.region;
  const template = (name) => canvas.templates.get(`bpmn_${name}`);
  return [
    node.type === 'bpmn_sub_process' && { label: I18n.t('bpmn.enter_subprocess'), icon: 'enter', run: () => ctx.openBody(id) },
    goesOn && { label: I18n.t(process ? 'flows_builder.menu_next_step' : 'flows_builder.menu_next_block'), icon: 'plus', items: addItems(ctx, { from: id }) },
    goesOn && targets.length > 0 && { label: I18n.t('flows_builder.menu_connect'), icon: 'arrow-right',
      items: targets.slice(0, LONGEST_LIST).map((other) => ({ label: labels?.get(other.id) ?? titleOf(canvas, other), icon: iconOf(canvas, other), run: () => canvas.tryConnect(id, other.id) })) },
    edits && isProcessCard(node.type) && { label: I18n.t('flows_builder.menu_boundary'), icon: 'clock',
      items: STEP_GROUPS.boundary.map((name) => template(name)).filter(Boolean).map((tpl) => ({ label: ctx.palette.nameOf(tpl), icon: nodeIconId(tpl.nodeType, tpl.icon, tpl.category), run: () => canvas.addStep(tpl, { from: id }) })) },
    edits && { label: I18n.t('flows_builder.menu_rename'), icon: 'edit', shortcut: 'F2', run: () => canvas.renameNode(id) },
    edits && { label: I18n.t('flows_config.duplicate'), icon: 'copy', shortcut: 'Mod+D', run: () => canvas.duplicateNodes([id]) },
    edits && inLoop && { label: I18n.t('flows_builder.menu_leave_loop'), icon: 'refresh', run: () => canvas.ungroupRegion([id]) },
    edits && !process && !inLoop && { label: I18n.t('flows_builder.menu_add_to_loop'), icon: 'refresh', items: [
      ...regions.map((region, order) => ({ label: I18n.t('flows_builder.loop_region_label', { id: loopName(region, order) }), icon: 'refresh', run: () => canvas.groupIntoRegion([id], region) })),
      { label: I18n.t('flows_builder.menu_new_loop'), icon: 'plus', run: () => canvas.groupIntoRegion(canvas.selectedIds.has(id) ? [...canvas.selectedIds] : [id]) },
    ] },
    process && node.config?.work && { label: I18n.t('bpmn.work_show_form'), icon: 'eye', run: () => ctx.showForm(id) },
    process && node.config?.calledDefinitionId && { label: I18n.t('flows_builder.menu_open_called'), icon: 'external-link', run: () => ctx.openCalled(node.config.calledDefinitionId) },
    edits && LINE,
    edits && { label: I18n.t('flows_config.delete'), icon: 'trash', shortcut: 'Del', danger: true, run: () => canvas.removeNodes([id]) },
  ].filter(Boolean);
}

export function edgeItems(ctx, id) {
  const { canvas } = ctx;
  if (canvas.readOnly) return [];
  const edge = canvas.edges.find((candidate) => candidate.id === id);
  return [
    edge.kind !== 'loop_back' && { label: I18n.t(ctx.mode === 'bpmn' ? 'flows_builder.menu_insert_step' : 'flows_builder.menu_insert_block'), icon: 'plus', items: addItems(ctx, { edge: id }) },
    { label: I18n.t('flows_config.delete'), icon: 'trash', shortcut: 'Del', danger: true, run: () => { canvas.selectEdge(id); canvas.deleteSelected(); } },
  ].filter(Boolean);
}

/** One name asked for in a window; what is written is trimmed and never empty. */
export function askName({ title, icon, label, value = '', submitLabel, anchor }) {
  return new Promise((resolve) => {
    const section = document.createElement('div');
    section.innerHTML = formHtml([row(label, textInput('name', value, label))]);
    const input = section.querySelector('tf-input');
    let name = null;
    const win = openFormWindow({ title, icon, width: 420, sections: [section], cls: 'os-window', anchor, submitLabel,
      canSubmit: () => !!input.value.trim(), collect: () => input.value.trim(), onSubmit: async (text) => { name = text; } });
    win.addEventListener('closed', () => resolve(name), { once: true });
    input.focus();
    input.select?.();
  });
}

function laneItems(ctx, id, anchor) {
  const { canvas } = ctx;
  const lanes = canvas.lanes();
  const index = lanes.findIndex((lane) => lane.lane.id === id);
  if (index < 0 || canvas.readOnly) return [];
  const { lane, x, y, width, height } = lanes[index];
  const held = canvas.nodes.some((node) => { const cx = node.x + node.width / 2; const cy = node.y + node.height / 2; return cx >= x && cx < x + width && cy >= y && cy < y + height; });
  const ask = async (title, value, submitLabel) => askName({ title, icon: 'grid-rows', label: I18n.t('bpmn.lane_name'), value, submitLabel, anchor });
  return [
    { header: lane.name || I18n.t('bpmn.lane') },
    { label: I18n.t('flows_builder.menu_rename'), icon: 'edit', run: async () => { const name = await ask(I18n.t('bpmn.lane_rename'), lane.name, I18n.t('common.save')); if (name) canvas.renameLane(id, name); } },
    { label: I18n.t('bpmn.lane_up'), icon: 'arrow-up', disabled: index === 0, reason: I18n.t('bpmn.lane_is_first'), run: () => canvas.moveLane(id, -1) },
    { label: I18n.t('bpmn.lane_down'), icon: 'arrow-down', disabled: index === lanes.length - 1, reason: I18n.t('bpmn.lane_is_last'), run: () => canvas.moveLane(id, 1) },
    { label: I18n.t('bpmn.lane_add'), icon: 'plus', run: () => newLane(canvas, anchor) },
    LINE,
    { label: I18n.t('bpmn.lane_delete'), icon: 'trash', danger: true, disabled: held, reason: I18n.t('bpmn.lane_has_steps'), run: () => canvas.removeLane(id) },
  ];
}

export async function newLane(canvas, anchor) {
  const name = await askName({ title: I18n.t('bpmn.lane_add'), icon: 'grid-rows', label: I18n.t('bpmn.lane_name'), submitLabel: I18n.t('common.add'), anchor });
  if (name) canvas.addLane(name);
}

function loopItems(ctx, id, anchor) {
  const { canvas } = ctx;
  if (canvas.readOnly) return [];
  const known = I18n.t(`flows_builder.loop_names.${id}`) !== `flows_builder.loop_names.${id}`;
  return [
    { header: I18n.t('flows_builder.loop_region_label', { id: loopName(id, canvas.regions().indexOf(id)) }) },
    { label: I18n.t('flows_builder.menu_rename'), icon: 'edit', run: async () => {
      const name = await askName({ title: I18n.t('flows_builder.loop_rename'), icon: 'refresh', label: I18n.t('flows_builder.loop_name'), value: known ? '' : loopName(id, canvas.regions().indexOf(id)), submitLabel: I18n.t('common.save'), anchor });
      if (name) canvas.renameRegion(id, name);
    } },
    { label: I18n.t('flows_builder.loop_ungroup'), icon: 'trash', hint: I18n.t('flows_builder.loop_ungroup_hint'), run: () => canvas.ungroupRegion(canvas.nodes.filter((node) => node.region === id).map((node) => node.id)) },
  ];
}

/** What the diagram asks a menu for. */
export function openCanvasMenu(ctx, { kind, id, anchor, point = null, ...place }) {
  const items = { node: () => nodeItems(ctx, id), lane: () => laneItems(ctx, id, anchor), loop: () => loopItems(ctx, id, anchor),
    add: () => [{ header: I18n.t(place.at ? 'flows_builder.menu_put_here' : 'flows_builder.menu_after', { node: place.from ? titleOf(ctx.canvas, ctx.canvas.node(place.from)) : '' }) }, ...addItems(ctx, place)] }[kind]();
  if (!items.length) return;
  if (point) openMenuAt(point, items);
  else openMenu(anchor, items);
}

/** What the search panel says while one place waits for a choice. */
export function placeText(canvas, { from, edge, at }) {
  const name = (id) => titleOf(canvas, canvas.node(id));
  const arrow = edge && canvas.edges.find((candidate) => candidate.id === edge);
  if (arrow) return I18n.t('flows_palette.waits_between', { from: name(arrow.from_node), to: name(arrow.to_node) });
  return at || !from ? I18n.t('flows_palette.waits_here') : I18n.t('flows_palette.waits_after', { node: name(from) });
}
