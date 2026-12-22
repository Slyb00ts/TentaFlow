// =============================================================================
// File: tf-tree.js
// Description: <tf-tree> - hierarchical tree with chevron expand/collapse,
//              selectable rows, disabled nodes, DOM-node icons, status badges,
//              lazy children and roving-tabindex keyboard navigation. Controlled
//              component: expansion/selection state comes in via
//              `expandedIds`/`selectedId` properties; user intent is emitted as
//              `expand`/`collapse`/`select` events (non-bubbling, detail
//              `{ id }`, expand adds `lazy`). Draggable nodes emit controlled
//              `move` intent `{ id, parentId }`; callers persist or reject it.
//              A row with `menu` gets a "more" trigger; the trigger, a right
//              click and Shift+F10 / the ContextMenu key emit `menu`
//              `{ id, anchor, keyboard? }` and leave the selection alone - the caller
//              opens its own menu at `anchor`. Light DOM.
//
//              Node shape: { id, label, children?, hasChildren?, disabled?,
//                metadata? (a non-interactive DOM element after the label),
//                icon? (a DOM element, rendered BEFORE the label), actions?
//                (a DOM element after the badge), draggable?, droppable?,
//                count? (a muted number at the row's right edge, replaced by the
//                  menu trigger while that is shown), menu? (true = row menu),
//                badge? (a short status marker rendered AFTER the label and
//                  pushed to the row's right edge - either a string, or
//                  { text, tone } with tone a|m|d|c = added/modified/deleted/
//                  conflict) }
// Example: const tree = document.querySelector('tf-tree');
//          tree.nodes = [{id:'a', label:'A', children:[{id:'a1', label:'A1'}]}];
//          tree.expandedIds = ['a'];
//          tree.addEventListener('select', e => console.log(e.detail.id));
// =============================================================================

import { I18n } from '../i18n.js';
import { placeChildren, setText } from '../lib/dom-patch.js';

const VARIANTS = new Set(['default', 'compact', 'with_icons']);
// Status tones for `node.badge`: added / modified / deleted / conflict.
const BADGE_TONES = new Set(['a', 'm', 'd', 'c']);
// Defensive cap: cyclic or absurdly deep node graphs stop rendering instead of
// recursing forever. Callers needing strict validation enforce depth themselves.
const MAX_DEPTH = 32;

// Accepts a bare string or { text|label, tone }. Anything else yields no badge.
function normalizeBadge(badge) {
  if (badge == null) return null;
  if (typeof badge === 'string' || typeof badge === 'number') {
    const text = String(badge);
    return text ? { text, tone: '' } : null;
  }
  if (typeof badge !== 'object') return null;
  const raw = badge.text != null ? badge.text : badge.label;
  const text = raw == null ? '' : String(raw);
  if (!text) return null;
  const tone = typeof badge.tone === 'string' ? badge.tone.toLowerCase() : '';
  return { text, tone: BADGE_TONES.has(tone) ? tone : '' };
}

class TfTree extends HTMLElement {
  static get observedAttributes() {
    return ['variant', 'lazy'];
  }

  constructor() {
    super();
    this._container = null;
    this._rootList = null;
    this._nodes = [];
    this._expandedIds = new Set();
    this._selectedId = null;
    this._flatVisible = [];
    this._nodeElements = new Map();
    this._rowState = new WeakMap();
    this._tabStop = null;
    this._draggedId = null;
  }

  connectedCallback() {
    this._ensureBuilt();
    this._render();
  }

  attributeChangedCallback() {
    if (this._container) this._render();
  }

  set nodes(val) {
    this._nodes = Array.isArray(val) ? val : [];
    this._ensureBuilt();
    this._render();
  }

  get nodes() {
    return this._nodes;
  }

  // The set names nodes edited in place. A new root list also changes the topology, which
  // can affect the depth and caret of rows outside the set of edits.
  updateRows(nodes, roots) {
    if (roots) {
      this._nodes = roots;
      this._ensureBuilt();
      this._render(nodes);
      return;
    }
    for (const node of nodes) {
      const li = this._nodeElements.get(node.id);
      if (li) this._syncRow(li, node, this._rowState.get(li).depth);
    }
  }

  set expandedIds(val) {
    const ids = val instanceof Set ? [...val] : (Array.isArray(val) ? val : []);
    const next = new Set(ids.filter((s) => typeof s === 'string'));
    // Selection changes often hand the same expansion set back.
    if (this._container && next.size === this._expandedIds.size
      && [...next].every((id) => this._expandedIds.has(id))) return;
    this._expandedIds = next;
    this._ensureBuilt();
    this._render();
  }

  /// A copy: the setter compares with the held set, so a caller that edited
  /// it in place and handed it back would change nothing on screen.
  get expandedIds() {
    return new Set(this._expandedIds);
  }

  set selectedId(val) {
    const next = typeof val === 'string' ? val : null;
    if (this._container && next === this._selectedId) return;
    const previous = this._selectedId;
    this._selectedId = next;
    if (!this._container) {
      this._ensureBuilt();
      this._render();
      return;
    }
    this._markSelected(this._nodeElements.get(previous), false);
    this._markSelected(this._nodeElements.get(next), true);
    this._setTabStop(this._tabStopId(this._captureFocusedId()));
  }

  get selectedId() {
    return this._selectedId;
  }

  rowAt(target) {
    if (target?.closest?.('tf-tree,tf-list') !== this || target.closest('.tf-tree__more, .tf-tree__actions')) {
      return null;
    }
    const row = target.closest('.tf-tree__row');
    const li = row?.parentElement;
    const state = this._rowState.get(li);
    if (!state || state.disabled || this._nodeElements.get(state.id) !== li || li.firstElementChild !== row) return null;
    return { row, id: state.id };
  }

  _isLazy() {
    return this.hasAttribute('lazy');
  }

  _ensureBuilt() {
    if (this._container) return;
    this.innerHTML = '';
    const el = document.createElement('div');
    el.setAttribute('role', 'tree');
    el.addEventListener('click', (e) => this._onClick(e));
    el.addEventListener('keydown', (e) => this._onKeydown(e));
    el.addEventListener('contextmenu', (e) => this._onContextMenu(e));
    el.addEventListener('dragstart', (e) => this._onDragStart(e));
    el.addEventListener('dragover', (e) => this._onDragOver(e));
    el.addEventListener('dragleave', (e) => {
      const row = e.target.closest('.tf-tree__row');
      if (row && !row.contains(e.relatedTarget)) row.classList.remove('tf-tree__row--drop-target');
    });
    el.addEventListener('drop', (e) => this._onDrop(e));
    el.addEventListener('dragend', () => this._finishDrag());
    const root = document.createElement('ul');
    root.classList.add('tf-tree__root');
    root.setAttribute('role', 'group');
    el.appendChild(root);
    this.appendChild(el);
    this._container = el;
    this._rootList = root;
  }

  _emit(kind, detail) {
    this.dispatchEvent(new CustomEvent(kind, { bubbles: false, detail }));
  }

  _hasChildren(node) {
    return (Array.isArray(node.children) && node.children.length > 0)
      || (this._isLazy() && node.hasChildren === true);
  }

  _render(changed) {
    const variantAttr = this.getAttribute('variant');
    const variant = VARIANTS.has(variantAttr) ? variantAttr : 'default';
    const classes = `tf-tree tf-tree--variant-${variant}${this._isLazy() ? ' tf-tree--lazy' : ''}`;
    if (this._container.className !== classes) this._container.className = classes;

    const active = document.activeElement;
    const focusedId = this._captureFocusedId();
    // Keep an index across sibling lists so reparenting can carry the row,
    // its descendants and their controls over intact.
    const previous = this._nodeElements;
    this._nodeElements = new Map();
    this._flatVisible = [];
    this._syncChildren(this._rootList, this._nodes, 0, previous, changed);
    this._setTabStop(this._tabStopId(focusedId));
    if (focusedId != null && document.activeElement !== active) {
      const row = this._nodeElements.get(focusedId)?.firstElementChild;
      if (row?.contains(active)) active.focus({ preventScroll: true });
      else row?.focus({ preventScroll: true });
    }
  }

  _syncChildren(list, nodes, depth, previous, changed) {
    const rows = [];
    for (const node of nodes) {
      if (typeof node?.id !== 'string' || depth > MAX_DEPTH) continue;
      let li = previous.get(node.id);
      if (li) {
        previous.delete(node.id);
      } else {
        li = document.createElement('li');
        li.className = 'tf-tree__node';
        li.setAttribute('role', 'treeitem');
        li.setAttribute('data-node-id', node.id);
        if (this._selectedId === node.id) this._markSelected(li, true);
      }
      this._nodeElements.set(node.id, li);
      let state = this._rowState.get(li);
      if (!changed || !state || changed.has(node) || state.depth !== depth
        || state.hasChildren !== this._hasChildren(node)) {
        state = this._syncRow(li, node, depth);
      }
      this._flatVisible.push(state);
      let group = li.firstElementChild.nextElementSibling;
      if (state.expanded && Array.isArray(node.children) && node.children.length && depth < MAX_DEPTH) {
        if (!group) {
          group = document.createElement('ul');
          group.className = 'tf-tree__children';
          group.setAttribute('role', 'group');
          li.appendChild(group);
        }
        this._syncChildren(group, node.children, depth + 1, previous, changed);
      } else {
        group?.remove();
      }
      rows.push(li);
    }
    // A deletion must never move its following siblings.
    let keep;
    let i = 0;
    for (let li = list.firstElementChild, next; li; li = next) {
      next = li.nextElementSibling;
      if (li !== rows[i++] && !(keep ??= new Set(rows)).has(li)) li.remove();
    }
    placeChildren(list, rows);
  }

  // The one row Tab stops at: the focused one, else the selected one, else
  // the first that can be used.
  _tabStopId(focusedId) {
    if (this._nodeElements.has(focusedId)) return focusedId;
    if (this._nodeElements.has(this._selectedId)) return this._selectedId;
    return (this._flatVisible.find((node) => !node.disabled) || this._flatVisible[0])?.id;
  }

  _setTabStop(id) {
    const row = this._nodeElements.get(id)?.firstElementChild;
    if (row === this._tabStop) return;
    this._tabStop?.setAttribute('tabindex', '-1');
    row?.setAttribute('tabindex', '0');
    this._tabStop = row;
  }

  _markSelected(li, selected) {
    if (!li) return;
    li.classList.toggle('tf-tree__node--selected', selected);
    if (selected) li.setAttribute('aria-selected', 'true');
    else li.removeAttribute('aria-selected');
  }

  _syncRow(li, node, depth) {
    const disabled = node.disabled === true;
    const expanded = this._expandedIds.has(node.id);
    const hasChildren = this._hasChildren(node);
    const badge = normalizeBadge(node.badge);
    const count = Number.isFinite(node.count) && node.count >= 0 ? node.count : null;
    const label = String(node.label ?? node.id);
    const menu = node.menu === true && !disabled;
    const draggable = node.draggable === true;
    const prev = this._rowState.get(li);
    // On the node, so a skin can draw its connector past everything below the row.
    if (prev?.depth !== depth) {
      li.setAttribute('data-depth', String(depth));
      li.style.setProperty('--tf-tree-depth', String(depth));
    }
    if (!prev || prev.disabled !== disabled) {
      li.classList.toggle('tf-tree__node--disabled', disabled);
      if (disabled) li.setAttribute('aria-disabled', 'true');
      else li.removeAttribute('aria-disabled');
    }
    if (!prev || prev.hasChildren !== hasChildren || prev.expanded !== expanded) {
      if (hasChildren) li.setAttribute('aria-expanded', String(expanded));
      else li.removeAttribute('aria-expanded');
    }
    const row = li.firstElementChild;
    let icon = node.icon?.nodeType === 1 ? node.icon : null;
    if (icon && !icon.classList.contains('tf-tree__icon')) icon.classList.add('tf-tree__icon');
    if (!prev || prev.disabled !== disabled
      || prev.draggable !== draggable || prev.menu !== menu || prev.actions !== node.actions
      || prev.badge?.tone !== badge?.tone || !!prev.badge !== !!badge) {
      const next = this._buildRow(node, disabled, expanded, hasChildren, badge, count);
      if (row) row.replaceWith(next);
      else li.appendChild(next);
    } else {
      if (prev.icon !== icon) {
        if (prev.icon?.isEqualNode?.(icon)) icon = prev.icon;
        else {
          prev.icon?.remove();
          if (icon) row.insertBefore(icon, row.querySelector('.tf-tree__label'));
        }
      }
      if (prev.hasChildren !== hasChildren) {
        row.firstElementChild.replaceWith(this._buildCaret(hasChildren, expanded));
      } else if (hasChildren && prev.expanded !== expanded) {
        row.firstElementChild.classList.toggle('tf-tree__caret--open', expanded);
      }
      if (prev.metadata !== node.metadata && !prev.metadata?.isEqualNode?.(node.metadata ?? null)) {
        const previous = row.querySelector(':scope > .tf-tree__metadata');
        if (previous) previous.remove();
        if (node.metadata) this._attachMetadata(row, node.metadata);
      }
      if (prev.label !== label) {
        setText(row.querySelector('.tf-tree__label'), label);
        if (menu) row.querySelector('.tf-tree__more').setAttribute('aria-label',
          I18n.t('components.tree_row_menu', { label }));
      }
      if (prev.badge?.text !== badge?.text) row.querySelector('.tf-tree__badge').textContent = badge.text;
      if (prev.count !== count) this._setCount(row, count);
    }
    const state = Object.assign(prev ?? {}, { id: node.id, depth, disabled, expanded, hasChildren,
      draggable, droppable: node.droppable === true, menu, actions: node.actions, metadata: node.metadata, badge, icon, label, count });
    if (!prev) this._rowState.set(li, state);
    return state;
  }

  _setCount(row, count) {
    let el = row.querySelector('.tf-tree__count');
    if (count == null) {
      el?.remove();
      return;
    }
    if (!el) {
      el = document.createElement('span');
      el.className = 'tf-tree__count';
      row.insertBefore(el, row.querySelector('.tf-tree__more, .tf-tree__actions'));
    }
    setText(el, count);
  }

  _buildCaret(hasChildren, expanded) {
    const caret = document.createElement('span');
    caret.classList.add('tf-tree__caret');
    caret.setAttribute('aria-hidden', 'true');
    if (hasChildren) {
      caret.innerHTML = '<svg width="12" height="12" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><use href="#i-chevron-right"/></svg>';
      caret.classList.add('tf-tree__caret--clickable');
      if (expanded) caret.classList.add('tf-tree__caret--open');
    } else {
      caret.textContent = ' ';
      caret.classList.add('tf-tree__caret--empty');
    }
    return caret;
  }

  _attachMetadata(row, content) {
    const meta = document.createElement('span');
    meta.className = 'tf-tree__metadata';
    meta.appendChild(content);
    row.querySelector('.tf-tree__label').after(meta);
  }

  _buildRow(node, disabled, expanded, hasChildren, badge, count) {
    const row = document.createElement('div');
    row.classList.add('tf-tree__row');
    row.setAttribute('tabindex', '-1');
    if (!disabled && node.draggable === true) row.setAttribute('draggable', 'true');

    row.appendChild(this._buildCaret(hasChildren, expanded));

    if (node.icon != null && typeof node.icon === 'object' && node.icon.nodeType === 1) {
      row.appendChild(node.icon);
    }

    const label = document.createElement('span');
    label.classList.add('tf-tree__label');
    label.textContent = node.label != null ? String(node.label) : node.id;
    row.appendChild(label);
    if (node.metadata) this._attachMetadata(row, node.metadata);

    // The badge follows the label so a file name reads first and its status
    // marker sits at the row's right edge.

    if (badge) {
      const badgeEl = document.createElement('span');
      badgeEl.classList.add('tf-tree__badge');
      if (badge.tone) badgeEl.classList.add(`tf-tree__badge--${badge.tone}`);
      badgeEl.textContent = badge.text;
      row.appendChild(badgeEl);
    }

    if (count != null) this._setCount(row, count);
    if (node.menu === true && !disabled) {
      row.classList.add('tf-tree__row--menu');
      const more = document.createElement('tf-button');
      more.className = 'tf-tree__more';
      more.setAttribute('variant', 'ghost');
      more.setAttribute('size', 'sm');
      more.setAttribute('icon', 'more');
      more.setAttribute('aria-haspopup', 'menu');
      more.setAttribute('aria-label', I18n.t('components.tree_row_menu', {
        label: node.label != null ? String(node.label) : node.id,
      }));
      row.appendChild(more);
    }
    if (node.actions?.nodeType === 1) {
      const actions = document.createElement('span');
      actions.className = 'tf-tree__actions';
      actions.appendChild(node.actions);
      row.appendChild(actions);
    }

    return row;
  }

  _onClick(e) {
    if (e.target.closest('.tf-tree__actions')) return;
    const more = e.target.closest('.tf-tree__more');
    if (more) {
      e.stopPropagation();
      const id = more.closest('.tf-tree__node')?.getAttribute('data-node-id');
      if (id != null) this._emit('menu', { id, anchor: more });
      return;
    }
    const row = e.target.closest('.tf-tree__row');
    if (!row || !this._container.contains(row)) return;
    const li = row.parentElement;
    const id = li && li.getAttribute('data-node-id');
    if (id == null) return;
    const meta = this._flatVisible.find((n) => n.id === id);
    if (!meta) return;
    e.preventDefault();
    if (meta.disabled) return;
    const caret = row.querySelector('.tf-tree__caret');
    if (caret && (e.target === caret || caret.contains(e.target))) {
      if (!meta.hasChildren) return;
      e.stopPropagation();
      if (meta.expanded) this._emit('collapse', { id });
      else this._emit('expand', { id, lazy: this._isLazy() });
      return;
    }
    this._emit('select', { id });
  }

  // The menu opens on the row's own trigger, so it lands where the pointer
  // would have found it; a row without a menu keeps the browser's menu.
  _onContextMenu(e) {
    const row = e.target.closest('.tf-tree__row');
    if (!row || !this._container.contains(row) || e.target.closest('.tf-tree__actions')) return;
    const id = row.parentElement.getAttribute('data-node-id');
    if (!this._flatVisible.find((n) => n.id === id)?.menu) return;
    e.preventDefault();
    this._emit('menu', { id, anchor: row.querySelector('.tf-tree__more') || row });
  }

  _onKeydown(e) {
    if (e.target.closest('.tf-tree__actions, .tf-tree__more')) return;
    const active = document.activeElement;
    const activeRow = active && active.closest ? active.closest('.tf-tree__row') : null;
    if (!activeRow || !this._container.contains(activeRow)) return;
    const activeLi = activeRow.parentElement;
    const id = activeLi && activeLi.getAttribute('data-node-id');
    if (id == null) return;
    const flat = this._flatVisible;
    const idx = flat.findIndex((n) => n.id === id);
    const cur = flat[idx];
    if (!cur) return;
    if ((e.key === 'F10' && e.shiftKey) || e.key === 'ContextMenu') {
      if (!cur.menu) return;
      e.preventDefault();
      this._emit('menu', { id: cur.id, anchor: activeRow.querySelector('.tf-tree__more') || activeRow, keyboard: true });
      return;
    }
    switch (e.key) {
      case 'ArrowDown': {
        e.preventDefault();
        if (idx + 1 < flat.length) this._focusNode(flat[idx + 1].id);
        return;
      }
      case 'ArrowUp': {
        e.preventDefault();
        if (idx > 0) this._focusNode(flat[idx - 1].id);
        return;
      }
      case 'ArrowRight': {
        if (!cur.hasChildren) return;
        e.preventDefault();
        if (cur.disabled) return;
        if (!cur.expanded) this._emit('expand', { id: cur.id, lazy: this._isLazy() });
        else if (idx + 1 < flat.length && flat[idx + 1].depth > cur.depth) {
          this._focusNode(flat[idx + 1].id);
        }
        return;
      }
      case 'ArrowLeft': {
        e.preventDefault();
        if (cur.expanded) {
          if (cur.disabled) return;
          this._emit('collapse', { id: cur.id });
        } else if (cur.depth > 0) {
          for (let i = idx - 1; i >= 0; i--) {
            if (flat[i].depth < cur.depth) { this._focusNode(flat[i].id); break; }
          }
        }
        return;
      }
      case 'Enter':
      case ' ': {
        e.preventDefault();
        if (!cur.disabled) this._emit('select', { id: cur.id });
        return;
      }
      case 'Home': {
        e.preventDefault();
        if (flat.length > 0) this._focusNode(flat[0].id);
        return;
      }
      case 'End': {
        e.preventDefault();
        if (flat.length > 0) this._focusNode(flat[flat.length - 1].id);
        return;
      }
    }
  }

  _captureFocusedId() {
    const active = document.activeElement;
    if (!active || !this._container || !this._container.contains(active)) return null;
    const row = active.closest ? active.closest('.tf-tree__row') : null;
    if (!row) return null;
    const li = row.parentElement;
    return li && li.hasAttribute('data-node-id') ? li.getAttribute('data-node-id') : null;
  }

  _onDragStart(e) {
    const row = e.target.closest('.tf-tree__row');
    const id = row?.parentElement.getAttribute('data-node-id');
    const node = this._flatVisible.find((item) => item.id === id);
    if (!node?.draggable || node.disabled || !e.dataTransfer || e.target.closest('.tf-tree__actions')) {
      e.preventDefault();
      return;
    }
    this._draggedId = id;
    e.dataTransfer.setData('application/x-tf-tree-node', id);
    e.dataTransfer.effectAllowed = 'move';
  }

  _canDrop(parentId) {
    if (!this._draggedId || parentId === this._draggedId) return false;
    const source = this._flatVisible.find((node) => node.id === this._draggedId);
    if (!source?.draggable || source.disabled) return false;
    const target = this._flatVisible.find((node) => node.id === parentId);
    if (!target?.droppable || target.disabled) return false;
    return !this._nodeElements.get(this._draggedId)?.contains(this._nodeElements.get(parentId));
  }

  _onDragOver(e) {
    const row = e.target.closest('.tf-tree__row');
    const id = row?.parentElement.getAttribute('data-node-id');
    if (!this._canDrop(id)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    for (const target of this._container.querySelectorAll('.tf-tree__row--drop-target')) target.classList.remove('tf-tree__row--drop-target');
    row.classList.add('tf-tree__row--drop-target');
  }

  _onDrop(e) {
    const row = e.target.closest('.tf-tree__row');
    const parentId = row?.parentElement.getAttribute('data-node-id');
    if (this._canDrop(parentId)) {
      e.preventDefault();
      const id = this._draggedId;
      this._finishDrag();
      this._emit('move', { id, parentId });
    } else this._finishDrag();
  }

  _finishDrag() {
    this._draggedId = null;
    for (const row of this._container.querySelectorAll('.tf-tree__row--drop-target')) row.classList.remove('tf-tree__row--drop-target');
  }

  _focusNode(id) {
    const li = this._nodeElements.get(id);
    if (!li) return;
    const row = li.querySelector('.tf-tree__row');
    if (!row) return;
    this._setTabStop(id);
    try { row.focus(); } catch { /* detached element */ }
  }
}

customElements.define('tf-tree', TfTree);
export { TfTree };
