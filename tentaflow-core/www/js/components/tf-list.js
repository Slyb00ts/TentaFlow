// =============================================================================
// File: tf-list.js
// Description: <tf-list> - scrollable list with selectable items, severity
//              borders, trailing chips and icon/avatar support. Light DOM.
//              Two modes:
//              - `items`: an array of plain item objects rendered as rows;
//              - `rowSource`: rows rendered by a callback and kept by key.
//                With `rowHeight` the list is virtual: only the rows around
//                the viewport exist in the DOM, positioned on a spacer as tall
//                as the whole list, and scrolling adds/removes rows once per
//                animation frame. A refresh keeps every row whose key is still
//                shown, so changing one element touches only that row. A list
//                without a bounded height (it grows with its rows and the page
//                or an ancestor scrolls) takes its window from the part of it
//                that ancestor and the viewport show; the DOM never holds more
//                than MAX_VIRTUAL_ROWS rows either way.
//              In rowSource mode `selectedKey` highlights one row and
//              `navigable` makes the list a focusable listbox: ArrowUp /
//              ArrowDown / Home / End move the selection in display order
//              (emitting `item-select`, scrolling the row into view, also in
//              a virtual list) and Enter emits `item-activate`. Focus stays
//              on the list; `aria-activedescendant` names the selected row.
//              `orientation = 'horizontal'` lays the rows out in one row (a
//              tab bar); navigable, it is a `tablist` of `tab` rows and
//              ArrowLeft / ArrowRight (mirrored right-to-left) move the
//              selection instead of ArrowUp / ArrowDown. A horizontal list is
//              never virtual. `orientation = 'wrap'` lays the rows out from
//              the left and breaks them onto further lines (a tag cloud);
//              navigable, it is a listbox moved through with ArrowLeft /
//              ArrowRight, never virtual. A tab must not hold another
//              focusable control, so the controls inside a tab (its close button) leave the tab
//              order and the accessibility tree; the mouse still reaches them
//              and Delete on the selected tab clicks its single control.
//              A click on a control inside a row (a close button) belongs to
//              that control: it emits no `item-click` and moves no selection.
//              Mod+click (Cmd on Apple, Ctrl elsewhere) and a middle click
//              emit `item-click` with `aux: true`.
// Example: const list = document.querySelector('tf-list');
//          list.items = [{id:'1', title:'Server A', sub:'Online', severity:'success'}];
//          list.rowSource = {
//            count: 10000, rowHeight: 32,
//            keyAt: (i) => ids[i],
//            renderRow: (i, key) => buildRowContent(key),
//            releaseRow: (el, key) => dispose(el),
//          };
//          list.refresh();             // count or order changed
//          list.scrollToTop();         // a new filter: start from the top
//          list.navigable = true;
//          list.selectedKey = 'n42';   // item-select / item-activate follow keys
//          list.orientation = 'horizontal'; // a tab bar
// =============================================================================

import { isMacPlatform } from '/js/utils.js';

// Upper bound on rows held in the DOM by a virtual list. The overscan shrinks
// so the viewport plus both margins never exceeds it, and a viewport taller
// than the budget shows only its first MAX_VIRTUAL_ROWS rows.
const MAX_VIRTUAL_ROWS = 120;

const SCROLLING_OVERFLOW = new Set(['auto', 'scroll', 'overlay']);

// Ids of row elements, for aria-activedescendant.
let rowIdSeq = 0;

// A click on one of these inside a row keeps its own focus.
const INTERACTIVE = 'a[href], button, input, select, textarea, [contenteditable], [tabindex], '
  + 'tf-button, tf-input, tf-select, tf-checkbox, tf-toggle, tf-textarea, tf-combobox';

const ORIENTATIONS = new Set(['vertical', 'horizontal', 'wrap']);

// Natively focusable elements inside a tab (tf-* controls render one of these).
const TAB_FOCUSABLE = 'a[href], button, input, select, textarea, [contenteditable], [tabindex]';
// Marks a control tf-list took out of the tab order; the value is its own
// tabindex ('' = none), given back when the list leaves tab mode.
const TAMED = 'data-tf-list-tamed';

// The closest ancestor (across shadow roots) that scrolls its content, or
// null when only the page does.
function scrollingAncestor(el) {
  let node = el.parentElement || el.getRootNode?.().host || null;
  while (node && node !== document.body && node !== document.documentElement) {
    const style = getComputedStyle(node);
    if (SCROLLING_OVERFLOW.has(style.overflowY) && node.scrollHeight > node.clientHeight) return node;
    node = node.parentElement || node.getRootNode?.().host || null;
  }
  return null;
}
// Used while the list has no layout yet (not attached, display:none).
const FALLBACK_VIEWPORT_PX = 480;

class TfList extends HTMLElement {
  static get observedAttributes() {
    return ['compact', 'selectable'];
  }

  constructor() {
    super();
    this._container = null;
    this._items = [];
    this._selectedIndex = -1;
    this._source = null;
    // key -> { row, content } for rows rendered from `rowSource`.
    this._rows = new Map();
    this._spacer = null;
    this._frame = 0;
    this._onScroll = this._onScroll.bind(this);
    this._selectedKey = null;
    this._navigable = false;
    // Index rendered even outside the virtual window (the row the keyboard
    // just selected), until the next scroll recomputes the window.
    this._pinned = -1;
    this._orientation = 'vertical';
    // A tab bar brings the newly selected tab into its scrolled row once the
    // row exists and is laid out (a new tab arrives after its selection).
    this._revealAlong = false;
    this._revealFrame = 0;
  }

  connectedCallback() {
    if (!this._container) this._build();
    // A list that does not scroll itself moves with the page or an ancestor;
    // scroll events do not bubble, so they are caught on the way down.
    document.addEventListener('scroll', this._onScroll, { capture: true, passive: true });
    window.addEventListener('resize', this._onScroll, { passive: true });
    this._render();
  }

  disconnectedCallback() {
    document.removeEventListener('scroll', this._onScroll, { capture: true });
    window.removeEventListener('resize', this._onScroll);
    if (this._frame) {
      cancelAnimationFrame(this._frame);
      this._frame = 0;
    }
    if (this._revealFrame) {
      cancelAnimationFrame(this._revealFrame);
      this._revealFrame = 0;
    }
  }

  attributeChangedCallback() {
    if (this._container) this._render();
  }

  set items(val) {
    this._releaseRows();
    this._source = null;
    this._items = Array.isArray(val) ? val : [];
    this._selectedIndex = -1;
    if (this._container) this._render();
  }

  get items() {
    return this._items;
  }

  /// `{ count, keyAt(i), renderRow(i, key) -> Element, releaseRow?(el, key),
  /// rowHeight? }`. Setting it drops every row of the previous source.
  set rowSource(source) {
    this._releaseRows();
    this._items = [];
    this._selectedIndex = -1;
    this._source = source ? this._checkSource(source) : null;
    this._spacer = null;
    if (this._container) {
      this._container.replaceChildren();
      this._applyNavigable();
      this._render();
    }
  }

  get rowSource() {
    return this._source;
  }

  /// Re-reads `count` and the keys and renders the rows now in view. A row
  /// whose key is still shown keeps its element; only moved rows get a new
  /// position.
  refresh() {
    this._pinned = -1;
    if (this._source && this._container) this._renderRows();
  }

  /// Key of the highlighted row (rowSource mode), or null.
  set selectedKey(key) {
    const next = key == null ? null : String(key);
    if (next === this._selectedKey) return;
    this._selectedKey = next;
    for (const [k, entry] of this._rows) this._markSelected(entry.row, k);
    this._syncActiveDescendant();
    this._revealAlong = next !== null && this._horizontal;
    this._scheduleRevealAlong();
  }

  _scheduleRevealAlong() {
    if (!this._revealAlong || this._revealFrame || !this.isConnected) return;
    this._revealFrame = requestAnimationFrame(() => {
      this._revealFrame = 0;
      this._revealSelectedAlong();
    });
  }

  // Scrolls the row just enough to show the selected tab whole, at once:
  // a smooth scroll would still be moving while the tab's content renders.
  _revealSelectedAlong() {
    const c = this._container;
    const entry = this._selectedKey === null ? null : this._rows.get(this._selectedKey);
    if (!this._revealAlong || !this._horizontal || !c) return;
    if (!entry || c.clientWidth === 0) return; // the next render tries again
    this._revealAlong = false;
    const box = c.getBoundingClientRect();
    const row = entry.row.getBoundingClientRect();
    let left = c.scrollLeft;
    if (row.left < box.left) left += row.left - box.left;
    else if (row.right > box.right) left += Math.min(row.right - box.right, row.left - box.left);
    if (left !== c.scrollLeft) c.scrollTo({ left, behavior: 'instant' });
  }

  get selectedKey() {
    return this._selectedKey;
  }

  /// A focusable listbox whose selection the keyboard moves (rowSource mode).
  set navigable(on) {
    this._navigable = !!on;
    if (this._container) this._applyNavigable();
  }

  get navigable() {
    return this._navigable;
  }

  /// `'vertical'` (default), `'horizontal'`: rows side by side, a `tablist`
  /// when navigable, moved through with ArrowLeft / ArrowRight, or `'wrap'`:
  /// rows from the left broken onto further lines (a tag cloud), a listbox
  /// moved through with the same arrows.
  set orientation(value) {
    const next = value == null ? 'vertical' : String(value);
    if (!ORIENTATIONS.has(next)) throw new TypeError(`tf-list.orientation: unknown '${next}'`);
    if (next === this._orientation) return;
    this._orientation = next;
    this.toggleAttribute('horizontal', next === 'horizontal');
    this.toggleAttribute('wrap', next === 'wrap');
    if (this._container) this._applyNavigable();
  }

  get orientation() {
    return this._orientation;
  }

  get _horizontal() {
    return this._orientation === 'horizontal';
  }

  // Rows that run along a line (a tab bar or a wrapping cloud): never
  // virtual, moved through with ArrowLeft / ArrowRight.
  get _alongLine() {
    return this._orientation !== 'vertical';
  }

  // Row role for the current mode.
  _rowRole() {
    if (!(this._navigable && this._source)) return 'listitem';
    return this._horizontal ? 'tab' : 'option';
  }

  /// Scrolls the list back to its first row (the next render starts there).
  scrollToTop() {
    if (this._container) this._container.scrollTop = 0;
  }

  /// Number of row elements the list holds right now (virtual mode keeps
  /// this near twice the viewport).
  get renderedRowCount() {
    return this._rows.size;
  }

  _checkSource(source) {
    if (typeof source.keyAt !== 'function' || typeof source.renderRow !== 'function') {
      throw new TypeError('tf-list.rowSource needs keyAt() and renderRow()');
    }
    if (source.rowHeight != null && !(Number.isFinite(source.rowHeight) && source.rowHeight > 0)) {
      throw new TypeError('tf-list.rowSource.rowHeight must be a positive number');
    }
    if (source.rowHeight != null && this._alongLine) {
      throw new TypeError(`tf-list: a ${this._orientation} list cannot be virtual`);
    }
    return source;
  }

  _build() {
    this.innerHTML = '';
    const el = document.createElement('div');
    el.className = 'tf-list tf-scroll';
    el.setAttribute('role', 'list');
    el.addEventListener('click', (e) => this._onClick(e, isMacPlatform() ? e.metaKey : e.ctrlKey));
    el.addEventListener('auxclick', (e) => { if (e.button === 1) this._onClick(e, true); });
    el.addEventListener('keydown', (e) => this._onKeyDown(e));
    el.addEventListener('scroll', this._onScroll, { passive: true });
    this.appendChild(el);
    this._container = el;
    this._applyNavigable();
  }

  _applyNavigable() {
    const c = this._container;
    const on = this._navigable && !!this._source;
    c.setAttribute('role', on ? (this._horizontal ? 'tablist' : 'listbox') : 'list');
    if (on && this._alongLine) c.setAttribute('aria-orientation', 'horizontal');
    else c.removeAttribute('aria-orientation');
    if (on) c.setAttribute('tabindex', '0');
    else c.removeAttribute('tabindex');
    const role = this._rowRole();
    for (const [key, entry] of this._rows) {
      entry.row.setAttribute('role', role);
      this._markSelected(entry.row, key);
      this._tameTabControls(entry.row);
    }
    this._syncActiveDescendant();
  }

  // A tab (ARIA) holds no interactive descendant: its controls get
  // `tabindex=-1` + `aria-hidden` and the tab announces Delete when it has
  // exactly one of them. Outside tab mode the marks are removed again.
  _tameTabControls(row) {
    const tab = row.getAttribute('role') === 'tab';
    if (!tab) {
      for (const el of row.querySelectorAll(`[${TAMED}]`)) {
        const before = el.getAttribute(TAMED);
        if (before === '') el.removeAttribute('tabindex');
        else el.setAttribute('tabindex', before);
        el.removeAttribute('aria-hidden');
        el.removeAttribute(TAMED);
      }
      row.removeAttribute('aria-keyshortcuts');
      return;
    }
    for (const el of row.querySelectorAll(TAB_FOCUSABLE)) {
      if (el === row || el.hasAttribute(TAMED)) continue;
      el.setAttribute(TAMED, el.getAttribute('tabindex') ?? '');
      el.setAttribute('tabindex', '-1');
      el.setAttribute('aria-hidden', 'true');
    }
    if (this._closeControl(row)) row.setAttribute('aria-keyshortcuts', 'Delete');
    else row.removeAttribute('aria-keyshortcuts');
  }

  // The one control of a tab Delete clicks, or null (none or several).
  _closeControl(row) {
    const controls = row.querySelectorAll(`[${TAMED}]`);
    return controls.length === 1 ? controls[0] : null;
  }

  _markSelected(row, key) {
    const selected = key === this._selectedKey;
    row.classList.toggle('selected', selected);
    if (this._navigable) row.setAttribute('aria-selected', selected ? 'true' : 'false');
    else row.removeAttribute('aria-selected');
  }

  _syncActiveDescendant() {
    const c = this._container;
    if (!c) return;
    const entry = this._selectedKey === null ? null : this._rows.get(this._selectedKey);
    if (this._navigable && entry) c.setAttribute('aria-activedescendant', entry.row.id);
    else c.removeAttribute('aria-activedescendant');
  }

  // Display index of `key`, or -1.
  _indexOf(key) {
    const source = this._source;
    if (!source || key === null) return -1;
    if (typeof source.indexOf === 'function') return source.indexOf(key);
    const count = Math.max(0, Math.floor(Number(source.count) || 0));
    for (let i = 0; i < count; i++) if (String(source.keyAt(i)) === key) return i;
    return -1;
  }

  // Brings row `index` on screen and renders it, so it can be the active
  // descendant even in a virtual list (and one an ancestor scrolls).
  _reveal(index) {
    const source = this._source;
    const c = this._container;
    if (source.rowHeight != null && c.clientHeight > 0 && c.scrollHeight - c.clientHeight > 1) {
      const h = source.rowHeight;
      if (index * h < c.scrollTop) c.scrollTop = index * h;
      else if ((index + 1) * h > c.scrollTop + c.clientHeight) c.scrollTop = (index + 1) * h - c.clientHeight;
    }
    this._pinned = index;
    this._renderRows();
    const entry = this._rows.get(String(source.keyAt(index)));
    if (entry && typeof entry.row.scrollIntoView === 'function') entry.row.scrollIntoView({ block: 'nearest' });
  }

  _onKeyDown(e) {
    if (!this._navigable || !this._source || e.target !== this._container) return;
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    const count = Math.max(0, Math.floor(Number(this._source.count) || 0));
    if (count === 0) return;
    const current = this._indexOf(this._selectedKey);
    // In a row of tabs the arrows follow the reading direction.
    const rtl = this._alongLine && getComputedStyle(this._container).direction === 'rtl';
    const forwardKey = this._alongLine ? (rtl ? 'ArrowLeft' : 'ArrowRight') : 'ArrowDown';
    const backwardKey = this._alongLine ? (rtl ? 'ArrowRight' : 'ArrowLeft') : 'ArrowUp';
    let next;
    switch (e.key) {
      case forwardKey: next = current < 0 ? 0 : Math.min(count - 1, current + 1); break;
      case backwardKey: next = current < 0 ? count - 1 : Math.max(0, current - 1); break;
      case 'Home': next = 0; break;
      case 'End': next = count - 1; break;
      case 'Delete': {
        if (!this._horizontal || current < 0) return;
        const entry = this._rows.get(this._selectedKey);
        const control = entry ? this._closeControl(entry.row) : null;
        if (!control || control.disabled || control.closest('[disabled]')) return;
        e.preventDefault();
        control.click();
        return;
      }
      case 'Enter':
        if (current < 0) return;
        e.preventDefault();
        this.dispatchEvent(new CustomEvent('item-activate', {
          bubbles: true,
          detail: { key: this._selectedKey, index: current },
        }));
        return;
      default: return;
    }
    e.preventDefault();
    const key = String(this._source.keyAt(next));
    this._reveal(next);
    this.selectedKey = key;
    if (next === current) return;
    this.dispatchEvent(new CustomEvent('item-select', { bubbles: true, detail: { key, index: next } }));
  }

  _render() {
    if (this._source) {
      this._renderRows();
      return;
    }
    this._renderItems();
  }

  // Items come from addon/store data, so every value is treated as untrusted:
  // rows are built via createElement/textContent (never innerHTML with
  // interpolated strings) and class-bearing fields are reduced to a safe token.
  _renderItems() {
    this.removeAttribute('virtual');
    this._spacer = null;
    const compact = this.hasAttribute('compact');
    const items = this._items;

    if (!items.length) {
      this._container.replaceChildren();
      return;
    }

    const classToken = (v) => String(v).replace(/[^a-zA-Z0-9_-]/g, '');

    const frag = document.createDocumentFragment();
    items.forEach((item, i) => {
      const row = document.createElement('div');
      row.className = 'tf-list-item'
        + (item.severity ? ` severity-${classToken(item.severity)}` : '')
        + (this._selectedIndex === i ? ' selected' : '')
        + (compact ? ' compact' : '');
      row.dataset.index = String(i);

      if (item.icon) {
        const iconWrap = document.createElement('div');
        iconWrap.className = 'tf-list-item-icon';
        const SVG_NS = 'http://www.w3.org/2000/svg';
        const svg = document.createElementNS(SVG_NS, 'svg');
        svg.setAttribute('width', '16');
        svg.setAttribute('height', '16');
        svg.setAttribute('fill', 'none');
        svg.setAttribute('stroke', 'currentColor');
        svg.setAttribute('stroke-width', '2');
        svg.setAttribute('stroke-linecap', 'round');
        svg.setAttribute('stroke-linejoin', 'round');
        svg.setAttribute('aria-hidden', 'true');
        const use = document.createElementNS(SVG_NS, 'use');
        use.setAttribute('href', `#i-${item.icon}`);
        svg.appendChild(use);
        iconWrap.appendChild(svg);
        row.appendChild(iconWrap);
      }

      const body = document.createElement('div');
      body.className = 'tf-list-item-body';
      const title = document.createElement('span');
      title.className = 'tf-list-item-title';
      title.textContent = item.title || '';
      body.appendChild(title);
      if (item.sub) {
        const sub = document.createElement('span');
        sub.className = 'tf-list-item-sub';
        sub.textContent = item.sub;
        body.appendChild(sub);
      }
      row.appendChild(body);

      if (item.chip) {
        const chip = document.createElement('span');
        chip.className = `tf-chip ${item.chipTone ? classToken(item.chipTone) : 'info'}`;
        chip.textContent = item.chip;
        row.appendChild(chip);
      }

      frag.appendChild(row);
    });

    this._container.replaceChildren(frag);
  }

  // ---------------------------------------------------------------------------
  // rowSource mode
  // ---------------------------------------------------------------------------

  _renderRows() {
    const source = this._source;
    const count = Math.max(0, Math.floor(Number(source.count) || 0));
    const virtual = source.rowHeight != null;
    this.toggleAttribute('virtual', virtual);
    const compact = this.hasAttribute('compact');

    let start = 0;
    let end = count;
    let host = this._container;
    if (virtual) {
      const h = source.rowHeight;
      if (!this._spacer) {
        this._container.replaceChildren();
        this._spacer = document.createElement('div');
        this._spacer.className = 'tf-list__spacer';
        this._container.appendChild(this._spacer);
      }
      const total = `${count * h}px`;
      if (this._spacer.style.height !== total) this._spacer.style.height = total;
      // Layout is read once per pass; every write below comes after it.
      const view = this._viewWindow();
      const visible = Math.min(MAX_VIRTUAL_ROWS, Math.ceil(view.height / h) + 1);
      const overscan = Math.max(0, Math.min(Math.ceil(visible / 2),
        Math.floor((MAX_VIRTUAL_ROWS - visible) / 2)));
      start = Math.max(0, Math.min(Math.floor(view.top / h), count - 1) - overscan);
      end = Math.min(count, start + visible + 2 * overscan);
      host = this._spacer;
    } else if (this._spacer) {
      this._spacer = null;
      this._container.replaceChildren();
    }

    const wanted = new Map();
    for (let i = start; i < end; i++) {
      const key = String(source.keyAt(i));
      if (!wanted.has(key)) wanted.set(key, i);
    }
    if (virtual && this._pinned >= 0 && this._pinned < count) {
      const key = String(source.keyAt(this._pinned));
      if (!wanted.has(key)) wanted.set(key, this._pinned);
    }

    for (const [key, entry] of this._rows) {
      if (!wanted.has(key)) {
        this._rows.delete(key);
        entry.row.remove();
        if (typeof source.releaseRow === 'function') source.releaseRow(entry.content, key);
      }
    }

    let prev = null;
    for (const [key, index] of wanted) {
      let entry = this._rows.get(key);
      if (!entry) {
        const row = document.createElement('div');
        row.className = `tf-list-item tf-list-item--row${compact ? ' compact' : ''}`;
        row.setAttribute('role', this._rowRole());
        row.id = `tf-list-row-${++rowIdSeq}`;
        row.dataset.key = key;
        this._markSelected(row, key);
        const content = source.renderRow(index, key);
        if (content) row.appendChild(content);
        entry = { row, content, index: -1 };
        this._rows.set(key, entry);
      }
      if (entry.index !== index) {
        entry.index = index;
        entry.row.dataset.index = String(index);
        entry.row.setAttribute('aria-posinset', String(index + 1));
        if (virtual) entry.row.style.transform = `translateY(${index * source.rowHeight}px)`;
      }
      if (entry.row.getAttribute('aria-setsize') !== String(count)) {
        entry.row.setAttribute('aria-setsize', String(count));
      }
      if (virtual) {
        // Absolutely positioned rows need no DOM order; only new ones go in.
        if (entry.row.parentNode !== host) host.appendChild(entry.row);
      } else {
        const ref = prev ? prev.nextSibling : host.firstChild;
        if (entry.row !== ref) host.insertBefore(entry.row, ref);
        prev = entry.row;
        // After insertion: tf-* controls render their inner element when
        // connected. Tabs are few and their content may have re-rendered.
        if (this._horizontal) this._tameTabControls(entry.row);
      }
    }
    this._syncActiveDescendant();
    this._scheduleRevealAlong();
  }

  /// `{ top, height }`: the part of the rows (in list pixels) on screen. A
  /// list that scrolls itself reports its scroll position; a list as tall as
  /// its rows is clipped by its scrolling ancestor and the viewport instead,
  /// so a list in a page that scrolls never renders all of its rows.
  _viewWindow() {
    const c = this._container;
    const clientHeight = c.clientHeight;
    if (!clientHeight) return { top: c.scrollTop || 0, height: FALLBACK_VIEWPORT_PX };
    if (c.scrollHeight - clientHeight > 1) return { top: c.scrollTop, height: clientHeight };
    const rect = c.getBoundingClientRect();
    let clipTop = 0;
    let clipBottom = window.innerHeight || document.documentElement.clientHeight || FALLBACK_VIEWPORT_PX;
    const ancestor = scrollingAncestor(this);
    if (ancestor) {
      const r = ancestor.getBoundingClientRect();
      clipTop = Math.max(clipTop, r.top);
      clipBottom = Math.min(clipBottom, r.bottom);
    }
    const top = Math.min(rect.height, Math.max(0, clipTop - rect.top));
    const bottom = Math.max(top, Math.min(rect.height, clipBottom - rect.top));
    return { top, height: bottom - top };
  }

  _releaseRows() {
    const source = this._source;
    for (const [key, entry] of this._rows) {
      entry.row.remove();
      if (source && typeof source.releaseRow === 'function') source.releaseRow(entry.content, key);
    }
    this._rows.clear();
  }

  // Scroll (of the list, an ancestor or the page) and resize only schedule:
  // the window is recomputed once per frame, so a fast fling costs one layout
  // read and a batch of writes per frame.
  _onScroll() {
    if (!this._source || this._source.rowHeight == null || this._frame) return;
    this._pinned = -1;
    this._frame = requestAnimationFrame(() => {
      this._frame = 0;
      if (this._source) this._renderRows();
    });
  }

  // `aux` marks a Mod+click or a middle click ("open aside"); it travels in
  // the detail and otherwise behaves as a click.
  _onClick(e, aux) {
    const row = e.target.closest('.tf-list-item');
    if (!row || !this._container.contains(row)) return;
    const index = parseInt(row.dataset.index, 10);
    // A control inside the row (a tab's close button) handles its own click;
    // the row is neither selected nor clicked through it.
    const control = e.target.closest(INTERACTIVE);
    if (control && control !== row && row.contains(control)) return;

    if (this._source) {
      if (this._navigable) {
        // The list takes focus so the arrows continue from the clicked row.
        this._container.focus({ preventScroll: true });
        this.selectedKey = row.dataset.key;
      }
      this.dispatchEvent(new CustomEvent('item-click', {
        bubbles: true,
        detail: { key: row.dataset.key, index, aux },
      }));
      return;
    }

    const item = this._items[index];
    if (!item) return;

    if (this.hasAttribute('selectable')) {
      this._selectedIndex = index;
      this._container.querySelectorAll('.tf-list-item').forEach((el, i) => {
        el.classList.toggle('selected', i === index);
      });
    }

    this.dispatchEvent(new CustomEvent('item-click', {
      bubbles: true,
      detail: { item, index, aux },
    }));
  }
}

customElements.define('tf-list', TfList);
export { TfList };
