// =============================================================================
// Plik: modules/flows-builder/palette.js
// Opis: Panel po lewej stronie edytora - wszystko, co mozna postawic na
//       diagramie, z ikona i opisem: najczesciej uzywane na gorze, reszta w
//       grupach, wyszukiwanie po wszystkim. Kafelek sie klika albo przeciaga
//       (mysz i palec).
// =============================================================================

import { escapeHtml, escapeAttr } from '/js/utils.js';
import { button, icon, isPhone } from '/js/lib/workspace.js';
import { ModelModalities } from '/js/modules/flows-builder/model-modalities.js';
import { ApiBinary } from '/js/protocol/api-binary-shim.js';
import { I18n } from '/js/i18n.js';
import { getNodeName, getNodeDescription } from '/js/modules/flows-builder/node-i18n.js';
import { NODE_GROUPS, nodeGroup, nodeIconId, nodeTone } from '/js/modules/flows-builder/node-visuals.js';
import { processTemplates } from './bpmn.js';
import '/js/components/tf-searchbox.js';

const TOP_BLOCKS = ['llm', 'agent', 'knowledge_search', 'condition', 'combine', 'ask_user', 'document_create', 'output'];
export const TOP_STEPS = ['user_task', 'service_task', 'exclusive_gateway', 'parallel_gateway', 'timer_catch', 'call_activity', 'end'];
/** The steps a process uses less often, in the words of what they are for. */
export const STEP_GROUPS = {
  tasks: ['script_task', 'manual_task', 'send_task', 'receive_task', 'sub_process'],
  gateways: ['inclusive_gateway', 'event_based_gateway'],
  boundary: ['boundary_timer', 'boundary_message', 'boundary_error', 'boundary_escalation'],
  signals: ['signal_throw', 'signal_catch', 'message_throw', 'message_catch', 'link_throw', 'link_catch'],
  events: ['start', 'timer_start', 'message_start', 'error_end', 'terminate_end'],
};
const TENTAFLOW_SUBGROUPS = ['flows', 'blocks', 'agents', 'tools'];
const LANE = 'lane';
const DRAG_FROM = 4;

const fold = (text) => String(text ?? '').toLowerCase().normalize('NFD').replace(/\p{M}/gu, '').replaceAll('ł', 'l');

/** The most used block of each kind, in the order they are offered. */
export function topTemplates(templates, mode) {
  const types = mode === 'bpmn' ? TOP_STEPS.map((name) => `bpmn_${name}`) : TOP_BLOCKS;
  return types.map((type) => templates.find((tpl) => tpl.nodeType === type && !tpl.preset)).filter(Boolean);
}

/** Whether a step may stand in a process nested `depth` sub-processes deep. */
export const allowedAtDepth = (tpl, depth) => depth === 0
  || (!['bpmn_timer_start', 'bpmn_message_start'].includes(tpl.nodeType) && (depth < 3 || tpl.nodeType !== 'bpmn_sub_process'));

export class FlowPalette {
  constructor(rootEl, opts = {}) {
    this.root = rootEl;
    this.opts = opts;
    this.mode = opts.mode || 'flow';
    this.processDepth = 0;
    this.templates = [];
    // node_type wystepujace w kilku wariantach (presety agentow). Dla nich
    // nazwa z i18n jest wspolna, wiec panel musi pokazac etykiete szablonu -
    // inaczej 17 roznych presetow to 17 wierszy "Agent".
    this.presetTypes = new Set();
    // Read-only builder: templates still load (the canvas needs them for
    // rendering) but nothing can be dragged onto the canvas.
    this.readOnly = !!opts.readOnly;
    this.words = [];
    this.folded = new Set();
    this.showsAll = this.mode !== 'bpmn';
    this._drag = null;
    this._disposed = false;
    this._onMove = this._onMove.bind(this);
    this._onUp = this._onUp.bind(this);
  }

  async init() {
    const process = this.mode === 'bpmn';
    const search = I18n.t(process ? 'flows_palette.search_steps' : 'flows_palette.search_blocks');
    this.root.innerHTML = `
      <div class="fb-lib-head"><b>${escapeHtml(I18n.t(process ? 'flows_palette.title_steps' : 'flows_palette.title_blocks'))}</b><em data-role="count">0</em>
        ${button('side-toggle', I18n.t('flows_palette.collapse'), { variant: 'ghost', icon: 'panel-left', only: 'icon' })}</div>
      <tf-searchbox class="fb-lib-search" debounce="80" placeholder="${escapeAttr(I18n.t('flows_palette.search'))}" aria-label="${escapeAttr(search)}"></tf-searchbox>
      <div class="fb-lib-next" data-role="next" hidden><span></span>${button('lib-cancel', I18n.t('common.cancel'), { variant: 'ghost', icon: 'x', only: 'icon' })}</div>
      <div class="fb-lib-list" data-role="list"></div>`;
    this.listEl = this.root.querySelector('[data-role="list"]');
    this.countEl = this.root.querySelector('[data-role="count"]');
    this.nextEl = this.root.querySelector('[data-role="next"]');
    this.searchEl = this.root.querySelector('tf-searchbox');
    this.searchEl.addEventListener('search', (event) => {
      if (event.target !== this.searchEl || this._disposed) return;
      this.words = fold(event.detail.value).split(/\s+/).filter(Boolean);
      this._render();
    });
    this.root.addEventListener('click', (event) => this._onClick(event));
    this.root.addEventListener('pointerdown', (event) => this._onDown(event));

    // Which model can take what. A canvas that renders before the catalog
    // lands simply dims nothing, and the next render picks it up.
    if (!process) ModelModalities.load();
    try {
      this.templates = process ? processTemplates(this.opts.processOptions) : await ApiBinary.list('flowNodeTemplatesListRequest', { arrayKey: 'templates' });
    } catch (err) {
      if (this._disposed) return;
      this.templates = [];
      this.listEl.innerHTML = `<p class="os-hint">${escapeHtml(I18n.t('flows_palette.load_error', { error: err.message }))}</p>`;
      return;
    }
    if (this._disposed) return;
    const perType = new Map();
    for (const tpl of this.templates) perType.set(tpl.nodeType, (perType.get(tpl.nodeType) ?? 0) + 1);
    this.presetTypes = new Set([...perType.entries()].filter(([, n]) => n > 1).map(([t]) => t));
    this.opts.onTemplatesLoaded?.(this.templates);
    this._render();
  }

  getTemplates() { return this.templates; }

  setProcessDepth(depth) {
    this.processDepth = depth;
    if (this.listEl) this._render();
  }

  setReadOnly(readOnly) {
    if (this.readOnly === readOnly) return;
    this.readOnly = readOnly;
    if (this.listEl) this._render();
  }

  /** One place waits for a block (the plus of a step, a point on an arrow): says which, and takes the search. */
  waitFor(text) {
    this.nextEl.hidden = !text;
    this.nextEl.firstElementChild.textContent = text;
    if (text && !isPhone()) this.focusSearch();
  }

  focusSearch() { this.searchEl.querySelector('input')?.focus(); }

  /** Preset mowi wlasna etykieta, reszta tlumaczeniem typu. */
  nameOf(tpl) {
    if ((tpl.preset || this.presetTypes.has(tpl.nodeType)) && tpl.label) return tpl.label;
    return getNodeName(tpl.nodeType, tpl.label);
  }

  _descOf(tpl) {
    if ((tpl.preset || this.presetTypes.has(tpl.nodeType)) && tpl.description) return tpl.description;
    return getNodeDescription(tpl.nodeType, tpl.description);
  }

  // ---- what is listed --------------------------------------------------------------------------------

  _groups() {
    const templates = this.templates.filter((tpl) => allowedAtDepth(tpl, this.processDepth));
    const top = { id: 'top', name: I18n.t('flows_palette.top'), items: topTemplates(templates, this.mode) };
    if (this.mode !== 'bpmn') {
      const by = Object.groupBy(templates, (tpl) => nodeGroup(tpl.nodeType, tpl.category));
      return [top, ...NODE_GROUPS.map((id) => ({ id, name: I18n.t(`flows_palette.groups.${id}`), items: by[id] ?? [] }))];
    }
    const step = (name) => templates.find((tpl) => tpl.nodeType === `bpmn_${name}` && !tpl.preset);
    top.items = [...top.items, LANE];
    return [top, ...Object.entries(STEP_GROUPS).map(([id, names]) => ({ id, name: I18n.t(`bpmn.category_${id}`), items: names.map(step).filter(Boolean) })),
      { id: 'tentaflow', name: I18n.t('bpmn.category_tentaflow'), items: templates.filter((tpl) => tpl.category === 'tentaflow') }];
  }

  _render() {
    const [top, ...groups] = this._groups();
    const process = this.mode === 'bpmn';
    const rest = groups.reduce((sum, group) => sum + group.items.length, 0);
    const total = process ? rest + top.items.length : rest;
    this.countEl.textContent = String(total);
    this.countEl.setAttribute('aria-label', I18n.t('flows_palette.count_title', { count: total }));
    const search = this.words.length > 0;
    // What is called by the words looked for comes before what only mentions them in its description.
    const rank = (item) => { const name = fold(this._label(item)); return name === this.words.join(' ') ? 0 : this.words.every((word) => name.includes(word)) ? 1 : 2; };
    const named = ({ items }) => (search ? items.toSorted((a, b) => rank(a) - rank(b)) : items);
    const best = ({ items }) => Math.min(2, ...items.map(rank));
    const section = (group) => {
      const items = named(group).map((item) => [item, this._tile(item, group.name)]).filter(([, tile]) => tile);
      const explained = group.id === 'tentaflow' && !search && this.opts.processOptions;
      if (!items.length && !explained) return '';
      const open = search || !this.folded.has(group.id);
      return `<section class="fb-palette-category${open ? '' : ' is-folded'}" data-cat="${group.id}">
        <tf-button variant="ghost" class="fb-lib-group" data-group="${group.id}" aria-expanded="${open}"><span>${escapeHtml(group.name)}</span><i>${items.length}</i>${icon('chevron-down')}</tf-button>
        <div>${group.id === 'tentaflow' ? this._tentaflow(items, search) : items.map(([, tile]) => tile).join('')}</div></section>`;
    };
    const body = search
      // The most used ones are in their groups too, except in a process, whose groups hold the rest.
      ? [...(process ? [top] : []), ...groups].toSorted((a, b) => best(a) - best(b)).map(section).join('')
      : `${section(top)}${process ? `<tf-button variant="outline" class="fb-lib-more" data-group-more aria-expanded="${this.showsAll}">${icon('more')}<span>${escapeHtml(I18n.t(this.showsAll ? 'flows_palette.fewer' : 'flows_palette.more'))}</span><i>${rest}</i>${icon('chevron-down')}</tf-button>` : ''}${this.showsAll ? groups.map(section).join('') : ''}`;
    this.listEl.innerHTML = body || `<p class="os-hint">${escapeHtml(I18n.t('flows_palette.nothing_found'))}</p>`;
  }

  _tentaflow(items, search) {
    return TENTAFLOW_SUBGROUPS.map((subgroup) => {
      const rows = items.filter(([tpl]) => tpl.subgroup === subgroup);
      if (!rows.length && search) return '';
      return `<h4 class="fb-lib-sub" data-subgroup="${subgroup}">${escapeHtml(I18n.t(`bpmn.palette_${subgroup}`))}</h4>
        ${rows.length ? rows.map(([, tile]) => tile).join('') : `<p class="os-hint fb-palette-note">${escapeHtml(I18n.t(subgroup === 'agents' ? 'bpmn.palette_agents_empty' : 'bpmn.palette_group_empty'))}</p>`}`;
    }).join('');
  }

  _label(item) { return item === LANE ? I18n.t('bpmn.lane') : item.rowName ?? this.nameOf(item); }

  // One thing that can be added; empty when the search leaves it out.
  _tile(item, group) {
    const lane = item === LANE;
    const name = this._label(item);
    const hint = lane ? I18n.t('bpmn.lane_hint') : item.rowSub ?? this._descOf(item);
    const found = fold(`${name} ${hint} ${group} ${lane ? '' : `${item.nodeType} ${this.nameOf(item)}`}`);
    if (!this.words.every((word) => found.includes(word))) return '';
    const sprite = lane ? 'grid-rows' : nodeIconId(item.nodeType, item.icon, item.category);
    const tone = this.mode === 'bpmn' ? '' : nodeTone(nodeGroup(item.nodeType, item.category));
    return `<tf-button variant="ghost" class="fb-node-item" data-item="${lane ? LANE : this.templates.indexOf(item)}" ${lane ? '' : `data-node-type="${escapeAttr(item.nodeType)}"`} title="${escapeAttr(hint ? `${lane ? name : this.nameOf(item)}\n${hint}` : name)}" ${this.readOnly ? 'disabled' : ''}${tone ? ` style="--node-color: ${tone}"` : ''}>
      <span class="fb-node-icon">${icon(sprite)}</span><span class="fb-node-text"><b class="fb-node-name">${escapeHtml(name)}</b>${hint ? `<small class="fb-node-desc">${escapeHtml(hint)}</small>` : ''}</span></tf-button>`;
  }

  // ---- picking and dragging ---------------------------------------------------------------------------

  _itemOf(el) { return el.dataset.item === LANE ? LANE : this.templates[Number(el.dataset.item)]; }

  _onClick(event) {
    const group = event.target.closest('[data-group]')?.dataset.group;
    if (group) {
      if (!this.folded.delete(group)) this.folded.add(group);
      this._render();
      this.listEl.querySelector(`[data-group="${group}"] button`)?.focus({ preventScroll: true });
      return;
    }
    if (event.target.closest('[data-group-more]')) {
      this.showsAll = !this.showsAll;
      this._render();
      const more = this.listEl.querySelector('.fb-lib-more');
      more.querySelector('button')?.focus({ preventScroll: true });
      if (this.showsAll) this.listEl.scrollTo({ top: more.offsetTop - 42, behavior: 'smooth' });
      return;
    }
    const el = event.target.closest('.fb-node-item');
    if (!el || this.readOnly || this._dragged) return;
    const index = el.dataset.item;
    this._pick(this._itemOf(el));
    // Adding redraws the list, which drops the focused tile; a keyboard user
    // would restart from the top of the list for every block.
    if (event.detail === 0 && !this.root.contains(document.activeElement)) this.listEl.querySelector(`.fb-node-item[data-item="${index}"] button`)?.focus();
  }

  _pick(item, point = null) {
    if (item === LANE) this.opts.onAddLane?.();
    else if (point) this.opts.onDrop?.(item, point);
    else this.opts.onAdd?.(item);
  }

  _onDown(event) {
    const el = event.target.closest('.fb-node-item');
    this._dragged = false;
    if (!el || this.readOnly || event.button) return;
    const item = this._itemOf(el);
    if (item === LANE) return;
    this._drag = { item, el, x: event.clientX, y: event.clientY, touch: event.pointerType === 'touch', ghost: null };
    if (!this._drag.touch) event.preventDefault();
    window.addEventListener('pointermove', this._onMove);
    window.addEventListener('pointerup', this._onUp);
    window.addEventListener('pointercancel', this._onUp);
  }

  _onMove(event) {
    const drag = this._drag;
    const dx = event.clientX - drag.x;
    const dy = event.clientY - drag.y;
    if (!drag.ghost) {
      if (Math.hypot(dx, dy) < DRAG_FROM) return;
      // A finger going up or down reads the list; sideways it takes the block out.
      if (drag.touch && Math.abs(dy) > Math.abs(dx)) { this._endDrag(); return; }
      this._dragged = true;
      drag.ghost = document.createElement('div');
      drag.ghost.className = 'fb-ghost';
      drag.ghost.style.cssText = drag.el.style.cssText;
      drag.ghost.innerHTML = `${drag.el.querySelector('.fb-node-icon').innerHTML}<b>${escapeHtml(this.nameOf(drag.item))}</b>`;
      document.body.appendChild(drag.ghost);
      this.root.classList.toggle('is-away', this.opts.isOver());
    }
    drag.ghost.style.transform = `translate(${event.clientX + 10}px, ${event.clientY + 8}px)`;
    this.opts.canvasRoot().classList.toggle('drop-target', this._over(event));
  }

  _over({ clientX, clientY }) {
    const box = this.opts.canvasRoot().getBoundingClientRect();
    return clientX >= box.left && clientX <= box.right && clientY >= box.top && clientY <= box.bottom;
  }

  _onUp(event) {
    const { item, ghost } = this._drag;
    const dropped = ghost && event.type === 'pointerup' && this._over(event);
    // Asked before the drag ends: only during it an arrow is wide enough to be hit with a block.
    const edge = dropped ? document.elementsFromPoint(event.clientX, event.clientY).find((el) => el.matches('.fb-edge-hit'))?.dataset.edgeId ?? null : null;
    this._endDrag();
    if (dropped) this._pick(item, { x: event.clientX, y: event.clientY, edge });
  }

  _endDrag() {
    window.removeEventListener('pointermove', this._onMove);
    window.removeEventListener('pointerup', this._onUp);
    window.removeEventListener('pointercancel', this._onUp);
    this._drag?.ghost?.remove();
    this._drag = null;
    this.root.classList.remove('is-away');
    this.opts.canvasRoot()?.classList.remove('drop-target');
  }

  destroy() {
    this._disposed = true;
    this._endDrag();
    this.root.replaceChildren();
  }
}
