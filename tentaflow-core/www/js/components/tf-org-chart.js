// =============================================================================
// File: components/tf-org-chart.js
// Description: The chart of an organization: cards on a plane that is dragged,
//   zoomed and edited in place. It draws what its `app` (the screen) gives it
//   and reports what the user did; it never changes the structure itself.
//
//   `chart.app` = {
//     structure      Structure (modules/org-structure/structure.js)
//     options        { mode, horizontal, detail ('auto'|0|1|2), functional, minimap, collapsed, expanded, peek, focus, edit, inline }
//     selection      { kind: 'unit'|'position', id } | null
//     multi, hits, changed   sets of ids; path = ids of the shown route
//     photo(key)     URL of a person's photo or null
//     people()       [{ key, name, note }] offered while a position is typed
//     inset()        pixels at the bottom covered by a panel (phone)
//     verdict(source, target)  what a drop would do: { ok, text, ... } | null
//     onSelect(sel, { quiet }), onMulti(id), onMenu(rect, kind, id), onOpen(kind, id),
//     onAct(name, id), onDrop(verdict, source), onInline(inline, { title, person, again }), onRefuse(text)
//   }
//
//   Keyboard on the chart: arrows walk the picture, Enter adds a position,
//   Tab a unit, F2 renames, Delete removes, Space folds, + - 0 zoom.
// =============================================================================

import { I18n } from '/js/i18n.js';
import { escapeAttr, escapeHtml } from '/js/utils.js';
import {
  edgePath, headHeight, layoutChart, levelOf, MAX_LETTERS, nameFontLoaded, ROW_LIMIT, unitColors,
} from '/js/components/org-chart/layout.js';
import { parseSeat } from '/js/modules/org-structure/seat.js';
import { initials } from '/js/modules/org-structure/structure.js';

const t = (key, params) => I18n.t(`org_structure.chart.${key}`, params);

// The strip of the zoom buttons at the bottom.
const FOOT = 34;
const MIN_ZOOM = 0.2;
const MAX_ZOOM = 1.8;
// The zoom from which a card shows the team as faces, and from which it shows everybody.
const FACES_AT = 0.42;
const ROWS_AT = 0.7;
const HOLD_MS = 380;
const SETTLE_MS = 600;

const icon = (id) => `<svg class="icon" aria-hidden="true"><use href="#i-${id}"/></svg>`;
const levelAt = (zoom) => (zoom >= ROWS_AT ? 2 : zoom >= FACES_AT ? 1 : 0);

const AVATAR_TONES = 8;
/** The tone of the circle of a person: 1 to 8, always the same for one person. */
export const toneOf = (key) => {
  let sum = 0;
  for (const c of String(key)) sum = (sum * 31 + c.charCodeAt(0)) % 9973;
  return (sum % AVATAR_TONES) + 1;
};

/** The circle of a person: the photo or the initials; an empty seat without `person`. */
export function avatarHtml(person, photo = null, size = '') {
  const cls = `oc-av${size ? ` is-${size}` : ''}`;
  if (!person) return `<span class="${cls} is-none">${icon('user')}</span>`;
  if (photo) return `<span class="${cls}" style="background-image:url('${escapeAttr(photo)}')"></span>`;
  const tone = person.key.startsWith('external:') ? 0 : toneOf(person.key);
  return `<span class="${cls} is-t${tone}">${escapeHtml(initials(person.name))}</span>`;
}

const splitKey = (key) => {
  const at = key.indexOf(':');
  return { kind: key.slice(0, at), id: key.slice(at + 1) };
};

export class TfOrgChart extends HTMLElement {
  constructor() {
    super();
    this.view = { x: 40, y: 30, zoom: 1 };
    this.level = 2;
    this.rows = 1;
    this.layout = { nodes: [], edges: [], width: 0, height: 0, byId: new Map() };
    this.cards = new Map();
    this.drag = null;
    this.pan = null;
    this.pinch = null;
    this.suggestions = null;
    this.moved = false;
    this.onMove = (e) => this.pointerMove(e);
    this.onUp = (e) => this.pointerUp(e, false);
    this.onCancel = (e) => this.pointerUp(e, true);
    this.onEscape = (e) => {
      if (e.key !== 'Escape' || !this.drag?.on) return;
      e.stopPropagation();
      this.dragEnd(true);
    };
  }

  connectedCallback() {
    if (!this.stage) this.build();
    window.addEventListener('pointermove', this.onMove);
    window.addEventListener('pointerup', this.onUp);
    window.addEventListener('pointercancel', this.onCancel);
    window.addEventListener('keydown', this.onEscape, true);
    this.resize = new ResizeObserver(() => {
      // The columns around the chart may still be moving when it is fitted: the picture then follows them.
      if (this.settling && performance.now() < this.settling.until) this.place(null, this.settling);
      else this.drawFrame();
    });
    this.resize.observe(this.stage);
    nameFontLoaded().then(() => this.render(), () => {});
  }

  disconnectedCallback() {
    window.removeEventListener('pointermove', this.onMove);
    window.removeEventListener('pointerup', this.onUp);
    window.removeEventListener('pointercancel', this.onCancel);
    window.removeEventListener('keydown', this.onEscape, true);
    this.resize.disconnect();
    this.closeSuggestions();
    this.drag?.ghost?.remove();
    this.drag = null;
  }

  build() {
    const zoomButton = (act, ic, key, label = t(key)) => `<button type="button" class="oc-zb" data-zoom="${act}" title="${escapeAttr(label)}" aria-label="${escapeAttr(label)}">${icon(ic)}</button>`;
    this.classList.add('oc');
    this.innerHTML = `
      <div class="oc-stage" tabindex="0" role="tree" aria-label="${escapeAttr(t('label'))}">
        <div class="oc-world"><svg class="oc-lines" aria-hidden="true"></svg></div>
      </div>
      <div class="oc-zoom" role="group" aria-label="${escapeAttr(t('zoom'))}">
        ${zoomButton('out', 'minus', 'zoom_out')}
        <button type="button" class="oc-zv" data-zoom="reset" title="${escapeAttr(t('zoom_reset'))}">100%</button>
        ${zoomButton('in', 'plus', 'zoom_in')}<i></i>
        ${zoomButton('fit', 'focus', 'fit')}${zoomButton('minimap', 'layout-columns', 'minimap')}
      </div>
      <div class="oc-minimap" hidden></div>`;
    this.stage = this.querySelector('.oc-stage');
    this.world = this.querySelector('.oc-world');
    this.lines = this.querySelector('.oc-lines');
    this.minimap = this.querySelector('.oc-minimap');
    this.querySelector('.oc-zoom').addEventListener('click', (e) => {
      const act = e.target.closest('[data-zoom]')?.dataset.zoom;
      if (act === 'in') this.zoomBy(1.2);
      else if (act === 'out') this.zoomBy(1 / 1.2);
      else if (act === 'reset') this.zoomBy(1 / this.view.zoom);
      else if (act === 'fit') this.fit(null, { smooth: true });
      else if (act === 'minimap') this.app.onAct('minimap');
    });
    this.wireStage();
    this.wireTouch();
    this.wireInline();
    this.minimap.addEventListener('pointerdown', (e) => this.minimapDrag(e));
  }

  // ---- layout options -----------------------------------------------------------------

  layoutOptions(extra = {}) {
    return { ...this.app.options, level: this.level, rows: this.rows, ...extra };
  }

  get autoDetail() { return this.app.options.detail === 'auto'; }

  relayout() {
    this.layout = layoutChart(this.app.structure, this.layoutOptions());
  }

  // ---- cards ----------------------------------------------------------------------------

  isSelected(kind, id) {
    const s = this.app.selection;
    return Boolean(s) && s.kind === kind && s.id === id;
  }

  person(holder) { return holder ? avatarHtml(holder, this.app.photo(holder.key)) : avatarHtml(null); }

  flags(positionId) {
    const s = this.app.structure;
    const holder = s.holder(positionId);
    const count = s.position(positionId).assignments.length;
    const tag = (cls, text, tip) => `<i class="oc-tag${cls}"${tip ? ` title="${escapeAttr(tip)}"` : ''}>${escapeHtml(text)}</i>`;
    let out = '';
    if (count > 1) out += tag('', `+${count - 1}`, s.position(positionId).assignments.slice(1).map((a) => a.name).join(', '));
    if (holder?.type === 'acting') out += tag(' is-acting', t('acting'), t('acting_hint'));
    if (holder?.key.startsWith('external:')) out += tag('', t('external'), t('external_hint'));
    if (holder && s.isAway(holder.key)) out += tag(' is-away', t('away'), t('away_hint'));
    if (holder && s.isMe(holder.key)) out += tag(' is-me', t('me'));
    return out;
  }

  rowHtml({ id, tag }) {
    const { structure: s, options, multi, hits, changed } = this.app;
    const p = s.position(id);
    const holder = s.holder(id);
    const head = tag === 'head' ? ' is-head' : '';
    if (options.inline?.kind === 'position' && options.inline.id === id) {
      return `<div class="oc-row${head} is-inline"><input class="oc-inline" value="${escapeAttr(p.name)}" aria-label="${escapeAttr(t('position_name'))}"></div>`;
    }
    const name = holder ? holder.name : t('vacancy');
    const role = tag === 'deputy' ? `<i class="oc-tag" title="${escapeAttr(t('deputy_hint'))}">${escapeHtml(t('deputy'))}</i>`
      : tag === 'staff' ? `<i class="oc-tag" title="${escapeAttr(t('staff_hint'))}">${escapeHtml(t('staff'))}</i>` : '';
    const flags = `<span class="oc-flags">${this.flags(id)}${role}</span>`;
    const cls = [
      'oc-row', head.trim(), holder ? '' : 'is-vacant', this.isSelected('position', id) ? 'is-selected' : '',
      multi.has(id) ? 'is-multi' : '', hits.has(id) ? 'is-hit' : '', changed.has(id) ? 'is-changed' : '',
    ].filter(Boolean).join(' ');
    return `<div class="${cls}" data-node="position:${escapeAttr(id)}" data-drop="position:${escapeAttr(id)}"${options.edit ? ' data-drag' : ''} role="treeitem" aria-label="${escapeAttr(`${p.name}, ${name}`)}">`
      + `${holder ? avatarHtml(holder, this.app.photo(holder.key), head ? 'lg' : 'sm') : avatarHtml(null, null, head ? 'lg' : 'sm')}`
      + (head ? `<span class="oc-who"><b>${escapeHtml(name)}</b><span class="oc-line"><small>${escapeHtml(p.name)}</small>${flags}</span></span>`
        : `<span class="oc-who"><b>${escapeHtml(name)}</b><small>${escapeHtml(p.name)}</small></span>${flags}`)
      + `${options.edit ? this.dots('position', id, p.name) : ''}</div>`;
  }

  dots(kind, id, name) {
    return `<button type="button" class="oc-dots" data-act="menu" data-node="${kind}:${escapeAttr(id)}" tabindex="-1" aria-label="${escapeAttr(t('actions_for', { name }))}">${icon('more')}</button>`;
  }

  newSeatHtml(placeholder) {
    return `<div class="oc-row is-inline"><input class="oc-inline" data-seat placeholder="${escapeAttr(placeholder)}" aria-label="${escapeAttr(placeholder)}" autocomplete="off" role="combobox" aria-expanded="false"></div>`;
  }

  countHtml(unitId, vacancies) {
    const people = this.app.structure.peopleIn(unitId).size;
    return `<span class="oc-count" title="${escapeAttr(t('count_hint'))}">${icon('users')}${people}${vacancies ? `<em>${escapeHtml(t('vacancies_short', { count: vacancies }))}</em>` : ''}</span>`;
  }

  unitHtml(node) {
    const { structure: s, options } = this.app;
    const u = s.unit(node.id);
    const level = levelOf(s, this.layoutOptions(), u.id);
    const drag = options.edit ? ' data-drag' : '';
    if (level === 0) {
      return `<div class="oc-tiny" data-node="unit:${escapeAttr(u.id)}"${drag} title="${escapeAttr(s.path(u.id).map((x) => x.name).join(' / '))}">`
        + `<b class="oc-name">${escapeHtml(u.short || u.name)}</b>${this.countHtml(u.id, s.vacanciesIn(u.id).length)}</div>`;
    }
    const rows = s.rows(u.id);
    const hasHead = rows[0]?.tag === 'head';
    const inline = options.inline;
    const typing = inline?.kind === 'seat' && inline.unitId === u.id;
    let body;
    if (hasHead) body = this.rowHtml(rows[0]);
    else if (typing && inline.head) body = this.newSeatHtml(t('new_head_placeholder'));
    else if (options.edit) body = `<button type="button" class="oc-nohead" data-act="add-head" data-id="${escapeAttr(u.id)}" tabindex="-1">${icon('crown')}${escapeHtml(rows.length ? t('pick_head') : t('add_head'))}</button>`;
    else body = `<div class="oc-nohead is-info">${icon('alert')}${escapeHtml(t('no_head'))}</div>`;

    let rest = hasHead ? rows.slice(1) : rows;
    if (level === 1) {
      if (rest.length) {
        body += `<div class="oc-faces">${rest.slice(0, 7).map(({ id }) => {
          const holder = s.holder(id);
          return `<span data-node="position:${escapeAttr(id)}" data-drop="position:${escapeAttr(id)}"${drag} title="${escapeAttr(`${holder?.name ?? t('vacancy')} · ${s.position(id).name}`)}">${this.person(holder)}</span>`;
        }).join('')}${rest.length > 7 ? `<em>+${rest.length - 7}</em>` : ''}`
          + `<button type="button" class="oc-peek" data-act="peek" data-id="${escapeAttr(u.id)}" tabindex="-1" title="${escapeAttr(t('show_all'))}" aria-label="${escapeAttr(t('show_all'))}">${icon('chevron-down')}</button></div>`;
      }
    } else {
      let more = '';
      if (rest.length > ROW_LIMIT) {
        const open = options.expanded.has(u.id);
        more = `<button type="button" class="oc-more" data-act="${open ? 'fewer' : 'more'}" data-id="${escapeAttr(u.id)}" tabindex="-1">${escapeHtml(open ? t('fewer') : t('more', { count: rest.length - ROW_LIMIT + 1 }))}</button>`;
        if (!open) rest = rest.slice(0, ROW_LIMIT - 1);
      }
      body += rest.map((r) => this.rowHtml(r)).join('') + more;
      if (options.edit) {
        body += typing && !inline.head
          ? this.newSeatHtml(t('new_seat_placeholder'))
          : `<button type="button" class="oc-add" data-act="add-seat" data-id="${escapeAttr(u.id)}" tabindex="-1">${icon('plus')}${escapeHtml(t('add_position'))}</button>`;
      }
    }
    const type = s.types.get(u.typeId);
    const name = inline?.kind === 'unit' && inline.id === u.id
      ? `<input class="oc-inline" value="${escapeAttr(u.name)}" aria-label="${escapeAttr(t('unit_name'))}">`
      : `<b class="oc-name"${u.name.length > 40 ? ` title="${escapeAttr(u.name)}"` : ''}>${escapeHtml(u.name)}</b>`;
    return `<div class="oc-head${headHeight(u) > 50 ? ' is-long' : ''}" data-node="unit:${escapeAttr(u.id)}"${drag}>`
      + `<span class="oc-kind">${icon(type?.icon || 'users')}<span>${escapeHtml(type?.name ?? '')}</span>${this.countHtml(u.id, s.vacanciesIn(u.id, false).length)}</span>${name}`
      + `${options.edit ? this.dots('unit', u.id, u.name) : ''}</div>${body}`;
  }

  positionHtml(node) {
    const { structure: s, options } = this.app;
    const p = s.position(node.id);
    const holder = s.holder(p.id);
    const typing = options.inline?.kind === 'position' && options.inline.id === p.id;
    const role = p.staff ? t('staff') : s.isDeputy(p.id) ? t('deputy') : '';
    return `<div class="oc-person" data-node="position:${escapeAttr(p.id)}"${options.edit ? ' data-drag' : ''}>${holder ? avatarHtml(holder, this.app.photo(holder.key), 'lg') : avatarHtml(null, null, 'lg')}`
      + `<span class="oc-who"><span class="oc-line"><b>${escapeHtml(holder ? holder.name : t('vacancy'))}</b>`
      + `<span class="oc-flags">${this.flags(p.id)}${role ? `<i class="oc-tag">${escapeHtml(role)}</i>` : ''}</span></span>${typing ? `<input class="oc-inline" value="${escapeAttr(p.name)}" aria-label="${escapeAttr(t('position_name'))}">` : `<small>${escapeHtml(p.name)}</small>`}</span>`
      + `${options.edit ? this.dots('position', p.id, p.name) : ''}</div>`;
  }

  extrasHtml(node) {
    const { structure: s, options } = this.app;
    const id = escapeAttr(node.id);
    let out = '';
    if (node.hidden) {
      out += `<button type="button" class="oc-fold is-hidden" data-act="peek" data-id="${id}" tabindex="-1" title="${escapeAttr(t('show_reports'))}">+${node.hidden}</button>`;
    } else if (node.total) {
      const below = node.kind === 'unit' ? s.subtree(node.id).length - 1 : s.below(node.id).length;
      out += `<button type="button" class="oc-fold" data-act="fold" data-id="${id}" tabindex="-1" aria-expanded="${!node.closed}" title="${escapeAttr(t(node.closed ? 'unfold' : 'fold'))}">${node.closed ? `+${below}` : icon('minus')}</button>`;
    }
    if (!options.edit) return out;
    const plus = (act, side, label) => `<button type="button" class="oc-plus is-${side}" data-act="${act}" data-id="${id}" tabindex="-1" title="${escapeAttr(label)}" aria-label="${escapeAttr(label)}">${icon('plus')}</button>`;
    if (node.kind === 'unit') {
      out += plus('add-child', 'below', t('add_unit_below'));
      if (s.unit(node.id).parentId) out += plus('add-sibling', 'beside', t('add_unit_beside'));
    } else if (!s.position(node.id).staff) out += plus('add-report', 'below', t('add_report'));
    return out;
  }

  /** Draws the picture. Cards are kept by id, so a card that moved slides to its new place. */
  render() {
    if (!this.isConnected || !this.app?.structure) return;
    const { structure: s, options, selection, multi, hits, changed, path } = this.app;
    this.relayout();
    const colors = unitColors(s);
    const seen = new Set();
    for (const node of this.layout.nodes) {
      const key = `${node.kind}:${node.id}`;
      seen.add(key);
      let card = this.cards.get(key);
      if (!card) {
        card = document.createElement('div');
        card.dataset.drop = key;
        this.cards.set(key, card);
        this.world.appendChild(card);
      }
      const unitId = node.kind === 'unit' ? node.id : s.position(node.id).unitId;
      card.className = [
        'oc-card', `is-${node.kind}`, `is-l${node.kind === 'unit' ? levelOf(s, this.layoutOptions(), node.id) : 2}`,
        multi.has(node.id) ? 'is-multi' : '', selection?.id === node.id && selection.kind === node.kind ? 'is-selected' : '',
        hits.has(node.id) ? 'is-hit' : '', changed.has(node.id) ? 'is-changed' : '',
        node.kind === 'position' && s.vacant(node.id) ? 'is-vacant' : '', node.depth === 0 ? 'is-root' : '', options.edit ? 'is-edit' : '',
        path.length ? (path.includes(node.id) ? 'is-path' : 'is-dim') : '',
      ].filter(Boolean).join(' ');
      card.style.cssText = `width:${node.w}px;height:${node.h}px;transform:translate(${node.x}px,${node.y}px);--c:${colors.get(unitId) ?? 'var(--accent-2)'}`;
      const html = (node.kind === 'unit' ? this.unitHtml(node) : this.positionHtml(node)) + this.extrasHtml(node);
      if (card.drawn !== html) {
        card.innerHTML = html;
        card.drawn = html;
      }
    }
    for (const [key, card] of this.cards) {
      if (seen.has(key)) continue;
      card.remove();
      this.cards.delete(key);
    }
    const onPath = (id) => path.includes(id);
    this.lines.innerHTML = this.layout.edges.map((e) => `<path d="${edgePath(e)}"${onPath(e.from.id) && onPath(e.to.id) ? ' class="is-path"' : ''}/>`).join('')
      + (options.functional ? this.functionalLines() : '');
    this.lines.setAttribute('width', this.layout.width + 40);
    this.lines.setAttribute('height', this.layout.height + 40);
    this.applyView();
    this.drawMinimap(colors);
    const input = this.world.querySelector('.oc-inline');
    if (input && document.activeElement !== input) {
      input.focus({ preventScroll: true });
      input.select();
    }
    if (!input?.hasAttribute('data-seat')) this.closeSuggestions();
  }

  anchorOf(positionId) {
    const s = this.app.structure;
    if (this.app.options.mode === 'people') {
      const node = this.layout.byId.get(positionId);
      return node ? [node.x + node.w, node.y + node.h / 2] : null;
    }
    const node = this.layout.byId.get(s.position(positionId)?.unitId);
    if (!node) return null;
    const row = this.cards.get(`unit:${node.id}`)?.querySelector(`.oc-row[data-node="position:${CSS.escape(positionId)}"]`);
    return [node.x + node.w, node.y + (row ? row.offsetTop + row.offsetHeight / 2 : 25)];
  }

  functionalLines() {
    let out = '';
    for (const p of this.app.structure.positions.values()) {
      for (const target of p.functionalIds) {
        const a = this.anchorOf(p.id);
        const b = this.anchorOf(target);
        if (!a || !b) continue;
        const m = Math.max(a[0], b[0]) + 16;
        out += `<path class="is-functional" d="M${a[0]} ${a[1]}C${m} ${a[1]} ${m} ${b[1]} ${b[0]} ${b[1]}"/>`;
      }
    }
    return out;
  }

  // ---- pan and zoom ----------------------------------------------------------------------

  applyView() {
    const { x, y, zoom } = this.view;
    this.world.style.transform = `translate(${x}px,${y}px) scale(${zoom})`;
    const style = this.stage.style;
    style.setProperty('--grid-x', `${x}px`);
    style.setProperty('--grid-y', `${y}px`);
    style.setProperty('--grid', `${22 * zoom}px`);
    // Zoomed out, letters grow inside their cards, so the whole company stays readable.
    style.setProperty('--letters', Math.min(MAX_LETTERS, Math.max(1, 0.94 / zoom)).toFixed(3));
    // Buttons for a finger keep their size at any zoom.
    style.setProperty('--touch', Math.min(3.2, 1 / zoom).toFixed(3));
    this.stage.classList.toggle('is-far', zoom < 0.78);
    this.stage.classList.toggle('is-tiny', zoom < 0.45);
    this.querySelector('.oc-zv').textContent = `${Math.round(zoom * 100)}%`;
    this.drawFrame();
  }

  glide() {
    this.world.classList.add('is-gliding');
    clearTimeout(this.glideTimer);
    this.glideTimer = setTimeout(() => this.world.classList.remove('is-gliding'), 340);
  }

  /** Zooms by `factor` around a point of the stage (its middle by default). */
  zoomBy(factor, px, py) {
    this.settling = null;
    const r = this.stage.getBoundingClientRect();
    const cx = px ?? r.width / 2;
    const cy = py ?? r.height / 2;
    const v = this.view;
    const zoom = Math.max(Math.min(MIN_ZOOM, v.zoom), Math.min(MAX_ZOOM, v.zoom * factor));
    // The level goes up only while zooming in and down only while zooming out, so it does not flicker at the edge.
    let level = this.level;
    if (this.autoDetail && !this.drag?.on) level = factor > 1 ? Math.max(level, levelAt(zoom)) : Math.min(level, levelAt(zoom));
    if (level === this.level) {
      v.x = cx - ((cx - v.x) * zoom) / v.zoom;
      v.y = cy - ((cy - v.y) * zoom) / v.zoom;
      v.zoom = zoom;
      this.applyView();
      return;
    }
    // Cards change their size with the level: the one under the pointer keeps its place.
    const wx = (cx - v.x) / v.zoom;
    const wy = (cy - v.y) / v.zoom;
    const distance = (n) => Math.hypot(Math.max(n.x - wx, 0, wx - n.x - n.w), Math.max(n.y - wy, 0, wy - n.y - n.h));
    const near = this.layout.nodes.reduce((best, n) => (!best || distance(n) < distance(best) ? n : best), null);
    if (level < this.level) this.app.options.peek.clear();
    this.level = level;
    v.zoom = zoom;
    this.relayout();
    let node = near && this.layout.byId.get(near.id);
    if (near && !node) node = this.app.structure.above(near.id).map((id) => this.layout.byId.get(id)).find(Boolean);
    if (node) {
      v.x = cx - (node.x + Math.min(Math.max(wx - near.x, 0), node.w)) * zoom;
      v.y = cy - (node.y + Math.min(Math.max(wy - near.y, 0), node.h)) * zoom;
    }
    this.render();
  }

  frame() {
    const r = this.stage.getBoundingClientRect();
    return { width: r.width, height: r.height - (this.app.inset?.() ?? 0) };
  }

  /** Picks the most detailed picture that is still readable, in as many rows as fill the area best. */
  compose(width, height, { pad = 28, level = null, foot = FOOT } = {}) {
    // How small a level may get before the next one takes over.
    const need = this.app.options.edit ? [0, 0.45, 0.6] : [0, 0.5, 0.66];
    const levels = level !== null ? [level] : this.autoDetail ? [2, 1, 0] : [Number(this.app.options.detail)];
    let best = null;
    for (const lv of levels) {
      best = null;
      this.level = lv;
      for (let rows = 1; rows <= (this.app.options.horizontal ? 1 : 5); rows += 1) {
        this.rows = rows;
        this.relayout();
        const zoom = Math.min((width - pad * 2) / this.layout.width, (height - pad * 2 - foot) / this.layout.height);
        if (!best || zoom > best.zoom * 1.06) best = { zoom, rows };
      }
      if (best.zoom >= need[lv]) break;
    }
    this.rows = best.rows;
    this.relayout();
  }

  /** Shows the whole structure, or the cards named in `ids`. */
  fit(ids = null, options = {}) {
    this.settling = ids ? null : { ...options, smooth: false, until: performance.now() + SETTLE_MS };
    this.place(ids, options);
  }

  place(ids, { smooth = false, max = 1.05, pad = 28 }) {
    if (!this.isConnected || this.app.structure.empty) return;
    const area = this.frame();
    if (area.width < 40 || area.height < 40) return;
    const box = (nodes) => ({
      x: Math.min(...nodes.map((n) => n.x)), y: Math.min(...nodes.map((n) => n.y)),
      right: Math.max(...nodes.map((n) => n.x + n.w)), bottom: Math.max(...nodes.map((n) => n.y + n.h)),
    });
    const scale = (b) => Math.min((area.width - pad * 2) / (b.right - b.x), (area.height - pad * 2 - FOOT) / (b.bottom - b.y));
    let b = null;
    if (!ids) {
      this.app.options.peek.clear();
      this.compose(area.width, area.height, { pad });
      if (!this.layout.nodes.length) return;
      b = box(this.layout.nodes);
    } else {
      for (const level of this.autoDetail ? [2, 1, 0] : [this.level]) {
        this.level = level;
        this.relayout();
        const nodes = this.layout.nodes.filter((n) => ids.includes(n.id));
        if (!nodes.length) continue;
        b = box(nodes);
        if (scale(b) >= ROWS_AT) break;
      }
      if (!b) return;
    }
    const zoom = Math.min(max, scale(b));
    this.view = {
      zoom,
      x: (area.width - (b.right - b.x) * zoom) / 2 - b.x * zoom,
      y: Math.max(pad, (area.height - FOOT - (b.bottom - b.y) * zoom) / 2) - b.y * zoom,
    };
    if (smooth) this.glide();
    this.render();
  }

  /** The detail setting changed: draws the whole picture again in it. */
  detailChanged() {
    this.level = this.autoDetail ? levelAt(this.view.zoom) : Number(this.app.options.detail);
    this.fit(null, { smooth: true });
  }

  /** The shortest move that shows a card; `near` brings it so close that it can be read. */
  reveal(id, near = false) {
    if (near && this.view.zoom < 0.6) {
      this.view.zoom = 0.85;
      if (this.autoDetail) this.level = 2;
      this.render();
    }
    const node = this.layout.byId.get(id);
    if (!node) return;
    this.settling = null;
    const area = this.frame();
    const v = this.view;
    const margin = 40;
    const x = v.x + node.x * v.zoom;
    const y = v.y + node.y * v.zoom;
    const w = Math.min(node.w * v.zoom, area.width - margin * 2);
    const h = Math.min(node.h * v.zoom, area.height - margin * 2);
    const dx = x < margin ? margin - x : x + w > area.width - margin ? area.width - margin - x - w : 0;
    const dy = y < margin ? margin - y : y + h > area.height - margin ? area.height - margin - y - h : 0;
    if (!dx && !dy) return;
    v.x += dx;
    v.y += dy;
    this.glide();
    this.applyView();
  }

  /** The card that stands for a thing in this picture: a position is a row of its unit's card. */
  cardFor(selection) {
    if (!selection) return null;
    const s = this.app.structure;
    if (this.app.options.mode === 'units') return selection.kind === 'unit' ? selection.id : s.position(selection.id)?.unitId ?? null;
    return selection.kind === 'position' ? selection.id : s.unit(selection.id)?.headId ?? null;
  }

  drawMinimap(colors) {
    const { width, height, nodes } = this.layout;
    const s = this.app.structure;
    const k = Math.min(168 / (width || 1), 104 / (height || 1));
    this.miniScale = k;
    this.minimap.innerHTML = `<svg width="${width * k}" height="${height * k}">${nodes.map((n) => (
      `<rect x="${n.x * k}" y="${n.y * k}" width="${n.w * k}" height="${Math.max(2, n.h * k)}" rx="1" fill="${colors.get(n.kind === 'unit' ? n.id : s.position(n.id).unitId) ?? ''}"/>`
    )).join('')}<rect class="oc-frame" rx="2"/></svg>`;
    this.drawFrame();
  }

  drawFrame() {
    const f = this.minimap?.querySelector('.oc-frame');
    if (!f) return;
    const r = this.stage.getBoundingClientRect();
    const { x, y, zoom } = this.view;
    const k = this.miniScale;
    // A map of what is on the screen anyway only covers the cards.
    const fits = x >= -1 && y >= -1 && x + this.layout.width * zoom <= r.width + 1 && y + this.layout.height * zoom <= r.height + 1;
    this.minimap.hidden = !this.app.options.minimap || fits;
    f.setAttribute('x', (-x / zoom) * k);
    f.setAttribute('y', (-y / zoom) * k);
    f.setAttribute('width', (r.width / zoom) * k);
    f.setAttribute('height', (r.height / zoom) * k);
  }

  minimapDrag(e) {
    const go = (ev) => {
      const map = this.minimap.querySelector('svg').getBoundingClientRect();
      const r = this.stage.getBoundingClientRect();
      this.view.x = r.width / 2 - ((ev.clientX - map.left) / this.miniScale) * this.view.zoom;
      this.view.y = r.height / 2 - ((ev.clientY - map.top) / this.miniScale) * this.view.zoom;
      this.applyView();
    };
    const up = () => {
      window.removeEventListener('pointermove', go);
      window.removeEventListener('pointerup', up);
    };
    window.addEventListener('pointermove', go);
    window.addEventListener('pointerup', up);
    go(e);
  }

  // ---- drag and drop -----------------------------------------------------------------------

  /** Starts carrying `source` (`{ kind, id }`); the drag begins once the pointer really moves. */
  startDrag(e, source, label, extra = {}) {
    this.drag = { source, label, x: e.clientX, y: e.clientY, on: false, key: null, verdict: null, ...extra };
  }

  pickUp(e, node, extra) {
    const { kind, id } = splitKey(node.dataset.node);
    const { structure: s, multi } = this.app;
    if (kind === 'position' && multi.has(id) && multi.size > 1) {
      this.startDrag(e, { kind: 'many', id: [...multi] }, `${icon('users')}${escapeHtml(t('selected', { count: multi.size }))}`, extra);
    } else if (kind === 'unit') {
      this.startDrag(e, { kind, id }, `${icon('sitemap')}${escapeHtml(s.unit(id).name)}`, extra);
    } else {
      const holder = s.holder(id);
      this.startDrag(e, { kind, id }, `${avatarHtml(holder, holder && this.app.photo(holder.key), 'sm')}${escapeHtml(holder?.name ?? s.position(id).name)}`, extra);
    }
  }

  clearDropMarks() {
    this.world.querySelectorAll('.is-over, .is-refused').forEach((el) => el.classList.remove('is-over', 'is-refused'));
  }

  dragMove(e) {
    const d = this.drag;
    if (!d.on) {
      if (Math.hypot(e.clientX - d.x, e.clientY - d.y) < 5) return;
      d.on = true;
      d.ghost = document.createElement('div');
      d.ghost.className = 'oc-ghost';
      d.ghost.innerHTML = `<b>${d.label}</b><span></span>`;
      document.body.appendChild(d.ghost);
      this.stage.classList.add('is-dragging');
      this.app.onDragStart?.();
    }
    d.ghost.style.transform = `translate(${e.clientX + 12}px,${e.clientY + 10}px)`;
    const under = document.elementFromPoint(e.clientX, e.clientY);
    const target = under && this.stage.contains(under) ? under.closest('[data-drop]') : null;
    const key = target?.dataset.drop ?? '';
    if (key !== d.key) {
      this.clearDropMarks();
      d.key = key;
      d.verdict = key ? this.app.verdict(d.source, splitKey(key)) : null;
      if (d.verdict) target.classList.add(d.verdict.ok ? 'is-over' : 'is-refused');
      d.ghost.lastElementChild.textContent = d.verdict?.text ?? t('drop_hint');
      d.ghost.dataset.state = d.verdict ? (d.verdict.ok ? 'ok' : 'refused') : 'none';
    }
    // Near an edge the plane follows the card.
    const r = this.stage.getBoundingClientRect();
    const edge = 44;
    const dx = e.clientX < r.left + edge ? 12 : e.clientX > r.right - edge ? -12 : 0;
    const dy = e.clientY < r.top + edge ? 12 : e.clientY > r.bottom - edge ? -12 : 0;
    if ((dx || dy) && this.stage.contains(under)) {
      this.view.x += dx;
      this.view.y += dy;
      this.applyView();
    }
  }

  /** Ends the drag; answers whether there was one. */
  dragEnd(cancelled) {
    const d = this.drag;
    this.drag = null;
    if (!d?.on) return false;
    d.ghost.remove();
    this.stage.classList.remove('is-dragging');
    this.clearDropMarks();
    if (!cancelled && d.verdict) {
      if (d.verdict.ok) this.app.onDrop(d.verdict, d.source);
      else this.app.onRefuse(d.verdict.text);
    }
    return true;
  }

  // ---- pointers -------------------------------------------------------------------------------

  pointerMove(e) {
    if (this.touches?.size > 1) return;
    if (this.drag) {
      this.dragMove(e);
      return;
    }
    const p = this.pan;
    if (!p) return;
    if (!p.on && Math.hypot(e.clientX - p.startX, e.clientY - p.startY) < 4) return;
    p.on = true;
    this.stage.classList.add('is-panning');
    this.view.x = e.clientX - p.x;
    this.view.y = e.clientY - p.y;
    this.applyView();
  }

  pointerUp(e, cancelled) {
    if (this.drag) {
      const held = this.drag.onTap;
      if (this.dragEnd(cancelled)) this.moved = true;
      else if (held && !cancelled) held();
    }
    if (this.pan?.on) this.moved = true;
    this.pan = null;
    this.stage.classList.remove('is-panning');
    this.world.querySelectorAll('.is-held').forEach((el) => el.classList.remove('is-held'));
    // The click that follows a drag is not a click on a card.
    setTimeout(() => { this.moved = false; }, e.pointerType === 'touch' ? 60 : 0);
  }

  wireStage() {
    const { stage } = this;
    stage.addEventListener('wheel', (e) => {
      e.preventDefault();
      const r = stage.getBoundingClientRect();
      if (e.ctrlKey || e.metaKey) {
        this.zoomBy(Math.exp(-e.deltaY * (e.deltaMode ? 0.05 : 0.0045)), e.clientX - r.left, e.clientY - r.top);
        return;
      }
      const sideways = e.shiftKey && !e.deltaX;
      this.view.x -= sideways ? e.deltaY : e.deltaX;
      this.view.y -= sideways ? 0 : e.deltaY;
      this.applyView();
    }, { passive: false });

    stage.addEventListener('pointerdown', (e) => {
      if (e.button !== 0 || !e.isPrimary || e.target.closest('input,button')) return;
      const card = this.app.options.edit && e.pointerType !== 'touch' ? e.target.closest('[data-drag]') : null;
      if (card) this.pickUp(e, card);
      else this.pan = { x: e.clientX - this.view.x, y: e.clientY - this.view.y, startX: e.clientX, startY: e.clientY, on: false };
    });

    stage.addEventListener('click', (e) => this.click(e));
    stage.addEventListener('dblclick', (e) => {
      const node = e.target.closest('[data-node]');
      if (!node || e.pointerType === 'touch' || e.target.closest('button,input')) return;
      const { kind, id } = splitKey(node.dataset.node);
      this.app.onOpen(kind, id);
    });
    stage.addEventListener('contextmenu', (e) => {
      const node = e.target.closest('[data-node]');
      if (!node) return;
      e.preventDefault();
      const { kind, id } = splitKey(node.dataset.node);
      this.app.onSelect({ kind, id }, { quiet: true });
      this.app.onMenu(new DOMRect(e.clientX, e.clientY, 0, 0), kind, id);
    });
    stage.addEventListener('keydown', (e) => this.key(e));
  }

  click(e) {
    if (this.moved) {
      this.moved = false;
      return;
    }
    const button = e.target.closest('[data-act]');
    if (button) {
      if (button.dataset.act === 'menu') {
        const { kind, id } = splitKey(button.dataset.node);
        this.app.onSelect({ kind, id }, { quiet: true });
        this.app.onMenu(button.getBoundingClientRect(), kind, id);
      } else this.app.onAct(button.dataset.act, button.dataset.id);
      return;
    }
    if (e.target.closest('input')) return;
    this.focusStage();
    const node = e.target.closest('[data-node], .oc-card');
    if (!node) {
      this.app.onSelect(null, {});
      return;
    }
    const { kind, id } = splitKey(node.dataset.node ?? node.dataset.drop);
    const touch = e.pointerType === 'touch';
    const adds = e.ctrlKey || e.metaKey || e.shiftKey || (touch && this.app.multi.size > 0);
    if (this.app.options.edit && kind === 'position' && adds) {
      this.app.onMulti(id);
      return;
    }
    if (!touch) {
      this.app.onSelect({ kind, id }, {});
      return;
    }
    // Not every phone sends a double click. The panel waits for it, because it moves the card from under the finger.
    clearTimeout(this.tap?.timer);
    if (this.tap?.id === id && e.timeStamp - this.tap.at < 320) {
      this.tap = null;
      this.app.onOpen(kind, id);
      return;
    }
    this.app.onSelect({ kind, id }, { quiet: true });
    this.tap = { id, at: e.timeStamp, timer: setTimeout(() => { if (this.isConnected && this.isSelected(kind, id) && !this.app.options.inline) this.app.onSelect({ kind, id }, {}); }, 330) };
  }

  // Cards fill the screen of a phone, so one finger always moves the plane. A finger held on a card picks it up,
  // and lifted in place it opens the card's menu; two fingers zoom.
  wireTouch() {
    const { stage } = this;
    this.touches = new Map();
    let last = null;
    let timer = 0;
    const two = () => {
      const [a, b] = [...this.touches.values()];
      return { d: Math.max(1, Math.hypot(a.x - b.x, a.y - b.y)), x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
    };
    stage.addEventListener('pointerdown', (e) => {
      if (e.pointerType !== 'touch') return;
      this.touches.set(e.pointerId, { x: e.clientX, y: e.clientY, x0: e.clientX, y0: e.clientY });
      clearTimeout(timer);
      if (this.touches.size === 2) {
        last = two();
        this.pan = null;
        if (this.drag) this.dragEnd(true);
        this.moved = true;
        return;
      }
      timer = setTimeout(() => this.hold(e), HOLD_MS);
    }, true);
    stage.addEventListener('pointermove', (e) => {
      const p = this.touches.get(e.pointerId);
      if (!p) return;
      p.x = e.clientX;
      p.y = e.clientY;
      if (Math.hypot(p.x - p.x0, p.y - p.y0) > 8) clearTimeout(timer);
      if (this.touches.size !== 2 || !last) return;
      const r = stage.getBoundingClientRect();
      const now = two();
      this.view.x += now.x - last.x;
      this.view.y += now.y - last.y;
      this.zoomBy(now.d / last.d, now.x - r.left, now.y - r.top);
      last = now;
    }, true);
    const lift = (e) => {
      if (!this.touches.delete(e.pointerId)) return;
      last = null;
      clearTimeout(timer);
    };
    stage.addEventListener('pointerup', lift, true);
    stage.addEventListener('pointercancel', lift, true);
    // The system menu of a long press would take the finger away.
    stage.addEventListener('contextmenu', (e) => {
      if (e.pointerType !== 'touch' && !this.touches.size) return;
      e.preventDefault();
      e.stopImmediatePropagation();
    }, true);
  }

  hold(e) {
    const node = e.target.closest('[data-node]');
    if (!node?.isConnected || e.target.closest('input')) return;
    navigator.vibrate?.(12);
    const { kind, id } = splitKey(node.dataset.node);
    const openMenu = () => {
      this.app.onSelect({ kind, id }, { quiet: true });
      this.app.onMenu(new DOMRect(e.clientX, e.clientY, 0, 0), kind, id);
    };
    this.pan = null;
    this.moved = true;
    const card = this.app.options.edit ? e.target.closest('[data-drag]') : null;
    if (!card) {
      openMenu();
      return;
    }
    // Lifting the finger still makes a click, which would close the menu it has just opened.
    this.pickUp(e, card, { onTap: () => setTimeout(openMenu, 90) });
    node.classList.add('is-held');
  }

  // ---- names typed on the cards ---------------------------------------------------------------------

  wireInline() {
    const { world } = this;
    world.addEventListener('keydown', (e) => { if (e.target.matches('.oc-inline')) this.inlineKey(e); });
    world.addEventListener('input', (e) => { if (e.target.matches('[data-seat]')) this.drawSuggestions(e.target); });
    world.addEventListener('focusout', (e) => {
      if (!e.target.matches('.oc-inline') || !this.app.options.inline) return;
      this.closeSuggestions();
      const value = e.target.value;
      if (this.seatProblem(value) && !parseSeat(value, this.app.people()).title) {
        this.app.onInline(null, null);
        this.app.onRefuse(t('seat_not_added'));
        return;
      }
      this.commitInline(value, false);
    });
  }

  /** Why the typed text cannot become a position yet; null when it can. */
  seatProblem(value) {
    if (this.app.options.inline?.kind !== 'seat' || !value.trim()) return null;
    const seat = parseSeat(value, this.app.people());
    if (!seat.title) return t('seat_needs_name');
    return !seat.person && seat.list.length > 1 ? t('seat_ambiguous') : null;
  }

  commitInline(value, again, personKey = null) {
    const inline = this.app.options.inline;
    const text = value.trim();
    if (inline.kind !== 'seat') {
      this.app.onInline(inline, text ? { title: text } : null);
      return;
    }
    if (!text) {
      this.app.onInline(null, null);
      return;
    }
    const seat = parseSeat(text, this.app.people());
    this.app.onInline(inline, {
      title: seat.title, who: seat.who, matches: seat.list.length, person: personKey ?? seat.person?.key ?? null, again,
    });
  }

  inlineKey(e) {
    e.stopPropagation();
    const sug = this.suggestions;
    if (sug?.list.length && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
      e.preventDefault();
      sug.at = Math.max(0, Math.min(sug.list.length - 1, sug.at + (e.key === 'ArrowDown' ? 1 : -1)));
      sug.el.querySelectorAll('[data-suggestion]').forEach((b, i) => b.setAttribute('aria-selected', String(i === sug.at)));
    } else if (e.key === 'Escape') {
      this.closeSuggestions();
      this.app.onInline(null, null);
      this.focusStage();
    } else if (e.key === 'Enter' || e.key === 'Tab') {
      e.preventDefault();
      if (sug && sug.at >= 0) {
        this.takeSuggestion(sug.at);
        return;
      }
      const problem = this.seatProblem(e.target.value);
      if (problem) {
        e.target.classList.add('is-invalid');
        this.app.onRefuse(problem);
        return;
      }
      this.commitInline(e.target.value, e.key === 'Enter');
      if (!this.app.options.inline) this.focusStage();
    }
  }

  closeSuggestions() {
    this.suggestions?.el.remove();
    this.suggestions = null;
  }

  drawSuggestions(input) {
    const seat = parseSeat(input.value, this.app.people());
    const kept = this.suggestions?.who === seat.who ? this.suggestions.at : null;
    this.closeSuggestions();
    input.classList.remove('is-invalid');
    if (!seat.who || seat.exact) return;
    const list = seat.list.slice(0, 6);
    const at = kept ?? (list.length === 1 ? 0 : -1);
    const el = document.createElement('div');
    el.className = 'oc-suggestions';
    el.setAttribute('role', 'listbox');
    const hint = !list.length ? t('no_account', { name: seat.who })
      : seat.list.length > 6 ? t('more_matches', { count: seat.list.length - 6 })
        : list.length > 1 ? t('choose_person') : t('enter_takes');
    el.innerHTML = `${list.map((p, i) => (
      `<button type="button" role="option" aria-selected="${i === at}" data-suggestion="${i}">${avatarHtml(p, this.app.photo(p.key))}<span class="oc-who"><b>${escapeHtml(p.name)}</b><small>${escapeHtml(p.note)}</small></span></button>`
    )).join('')}<div class="oc-hint">${escapeHtml(hint)}</div>`;
    document.body.appendChild(el);
    const r = input.getBoundingClientRect();
    const box = el.getBoundingClientRect();
    el.style.left = `${Math.max(8, Math.min(r.left, window.innerWidth - box.width - 8))}px`;
    el.style.top = `${r.bottom + 4 + box.height > window.innerHeight ? Math.max(8, r.top - box.height - 4) : r.bottom + 4}px`;
    // The field keeps the focus, so choosing with the mouse does not end the typing first.
    el.addEventListener('pointerdown', (e) => {
      e.preventDefault();
      const b = e.target.closest('[data-suggestion]');
      if (b) this.takeSuggestion(Number(b.dataset.suggestion));
    });
    this.suggestions = { el, list, at, who: seat.who, input };
  }

  takeSuggestion(index) {
    const { list, input } = this.suggestions;
    const person = list[index];
    const { title } = parseSeat(input.value, []);
    if (!title) {
      input.classList.add('is-invalid');
      this.app.onRefuse(t('seat_needs_name'));
      return;
    }
    this.closeSuggestions();
    this.commitInline(`${title}: ${person.name}`, true, person.key);
  }

  // ---- keyboard -----------------------------------------------------------------------------------------

  key(e) {
    if (e.target !== this.stage || e.ctrlKey || e.metaKey || e.altKey) return;
    const { app, layout } = this;
    const zoomKeys = { '+': () => this.zoomBy(1.2), '=': () => this.zoomBy(1.2), '-': () => this.zoomBy(1 / 1.2), 0: () => this.fit(null, { smooth: true }) };
    if (zoomKeys[e.key]) {
      e.preventDefault();
      zoomKeys[e.key]();
      return;
    }
    const current = this.cardFor(app.selection);
    const node = current && layout.byId.get(current);
    if (e.key.startsWith('Arrow')) {
      e.preventDefault();
      this.walk(e.key, node);
      return;
    }
    if (e.key === 'Escape') {
      app.onAct('escape');
      return;
    }
    if (e.key === ' ' && node?.total) {
      e.preventDefault();
      app.onAct('fold', node.id);
      return;
    }
    if (!app.selection) return;
    if (e.key === 'Enter' && !app.options.edit) {
      app.onAct('details');
      return;
    }
    if (!app.options.edit) return;
    const { kind, id } = app.selection;
    if (e.key === 'F2') {
      e.preventDefault();
      app.onAct(kind === 'unit' ? 'rename-unit' : 'rename-position', id);
    } else if (e.key === 'Enter' && node) {
      e.preventDefault();
      app.onAct(node.kind === 'unit' ? 'add-seat' : 'add-report', node.id);
    } else if (e.key === 'Tab' && !e.shiftKey && node?.kind === 'unit') {
      e.preventDefault();
      app.onAct('add-child', node.id);
    } else if (e.key === 'Delete' || e.key === 'Backspace') {
      e.preventDefault();
      app.onAct(kind === 'unit' ? 'remove-unit' : 'close-position', id);
    }
  }

  walk(key, node) {
    const { layout } = this;
    const go = (id) => {
      if (!id) return;
      this.app.onSelect({ kind: layout.byId.get(id).kind, id }, {});
      this.reveal(id);
    };
    if (!node) {
      go(layout.nodes[0]?.id);
      return;
    }
    const parent = layout.edges.find((edge) => edge.to.id === node.id)?.from ?? null;
    const siblings = parent ? parent.kids : layout.nodes.filter((n) => n.depth === 0);
    const at = siblings.findIndex((n) => n.id === node.id);
    const before = siblings[at - 1]?.id;
    const after = siblings[at + 1]?.id;
    // Below the top the children hang one under another, so up and down walk between siblings.
    const hangs = node.depth >= 1 && !this.app.options.horizontal;
    if (key === 'ArrowUp') go((hangs && before) || parent?.id);
    else if (key === 'ArrowDown') go(node.kids[0]?.id ?? (hangs ? after : null));
    else if (key === 'ArrowLeft') go(before ?? parent?.id);
    else go(after);
  }

  focusStage() { this.stage.focus({ preventScroll: true }); }
}

if (!customElements.get('tf-org-chart')) customElements.define('tf-org-chart', TfOrgChart);
