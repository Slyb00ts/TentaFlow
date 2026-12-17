// =============================================================================
// File: components/tf-grid-picker.js
// Description: Size picker over a grid of cells (a table's columns x rows):
//              hover or the arrow keys choose a size, a click or Enter/Space
//              picks it. Attributes: max-cols, max-rows (grid size, default
//              8), min-cols, min-rows (default 1), cols, rows (the chosen
//              size, default 3 x 3), label (aria-label). The `format`
//              property turns a size into the caption under the grid
//              (default "C x R"). Events: `size-change` and `pick`, both
//              with detail {cols, rows}. A `grid` for assistive technology:
//              the cell at the chosen size is its active cell
//              (aria-activedescendant), the cells inside the size are
//              selected. Light DOM, styled in controls.css.
// Example: const picker = document.createElement('tf-grid-picker');
//          picker.format = ({ cols, rows }) => t('table_grid', { cols, rows });
//          picker.addEventListener('pick', (e) => insertTable(e.detail.cols, e.detail.rows));
// =============================================================================

const DEFAULT_MAX = 8;
const DEFAULT_SIZE = 3;

let nextId = 1;

function intAttr(el, name, fallback) {
  const n = Number(el.getAttribute(name));
  return Number.isInteger(n) && n > 0 ? n : fallback;
}

const clamp = (v, min, max) => Math.min(Math.max(v, min), max);

class TfGridPicker extends HTMLElement {
  static get observedAttributes() {
    return ['max-cols', 'max-rows', 'min-cols', 'min-rows', 'cols', 'rows', 'label'];
  }

  constructor() {
    super();
    this._format = ({ cols, rows }) => `${cols} × ${rows}`;
    this._cells = [];
    this._id = `tf-grid-picker-${nextId++}`;
    this._onKey = this._onKey.bind(this);
  }

  /// Caption of a size: `({cols, rows}) => string`.
  get format() {
    return this._format;
  }

  set format(fn) {
    if (typeof fn === 'function') this._format = fn;
    if (this.isConnected) this._paint();
  }

  /// The chosen size, clamped to the grid and the minimum.
  get size() {
    return this._clamped(intAttr(this, 'cols', DEFAULT_SIZE), intAttr(this, 'rows', DEFAULT_SIZE));
  }

  /// `cols` x `rows` within the grid and the minimum. Applied to the raw
  /// numbers, so a step below the minimum stays at it.
  _clamped(cols, rows) {
    return {
      cols: clamp(cols, intAttr(this, 'min-cols', 1), intAttr(this, 'max-cols', DEFAULT_MAX)),
      rows: clamp(rows, intAttr(this, 'min-rows', 1), intAttr(this, 'max-rows', DEFAULT_MAX)),
    };
  }

  connectedCallback() {
    this.classList.add('tf-grid-picker');
    this.tabIndex = 0;
    this.setAttribute('role', 'grid');
    this.addEventListener('keydown', this._onKey);
    this._render();
  }

  disconnectedCallback() {
    this.removeEventListener('keydown', this._onKey);
  }

  attributeChangedCallback(name) {
    if (!this.isConnected) return;
    if (name === 'cols' || name === 'rows' || name === 'label') this._paint();
    else this._render();
  }

  _set(cols, rows) {
    const before = this.size;
    const after = this._clamped(cols, rows);
    this.setAttribute('cols', String(after.cols));
    this.setAttribute('rows', String(after.rows));
    if (after.cols !== before.cols || after.rows !== before.rows) {
      this.dispatchEvent(new CustomEvent('size-change', { detail: after, bubbles: true }));
    }
  }

  _pick() {
    this.dispatchEvent(new CustomEvent('pick', { detail: this.size, bubbles: true }));
  }

  _onKey(event) {
    const moves = { ArrowRight: [1, 0], ArrowLeft: [-1, 0], ArrowDown: [0, 1], ArrowUp: [0, -1] };
    const move = moves[event.key];
    if (move) {
      event.preventDefault();
      event.stopPropagation();
      const { cols, rows } = this.size;
      this._set(cols + move[0], rows + move[1]);
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      this._pick();
    }
  }

  _render() {
    const maxCols = intAttr(this, 'max-cols', DEFAULT_MAX);
    const maxRows = intAttr(this, 'max-rows', DEFAULT_MAX);
    const grid = document.createElement('div');
    grid.className = 'tf-grid-picker__cells';
    grid.setAttribute('role', 'presentation');
    grid.style.setProperty('--tf-grid-picker-cols', String(maxCols));
    this.setAttribute('aria-colcount', String(maxCols));
    this.setAttribute('aria-rowcount', String(maxRows));
    this._cells = [];
    for (let r = 1; r <= maxRows; r += 1) {
      const row = document.createElement('div');
      row.className = 'tf-grid-picker__row';
      row.setAttribute('role', 'row');
      row.setAttribute('aria-rowindex', String(r));
      for (let c = 1; c <= maxCols; c += 1) {
        const cell = document.createElement('span');
        cell.className = 'tf-grid-picker__cell';
        cell.id = `${this._id}-${r}-${c}`;
        cell.setAttribute('role', 'gridcell');
        cell.setAttribute('aria-colindex', String(c));
        cell.addEventListener('pointerenter', () => this._set(c, r));
        cell.addEventListener('click', () => {
          this._set(c, r);
          this._pick();
        });
        this._cells.push({ cell, c, r });
        row.append(cell);
      }
      grid.append(row);
    }
    this._caption = document.createElement('div');
    this._caption.className = 'tf-grid-picker__caption';
    // The active cell announces the same text.
    this._caption.setAttribute('aria-hidden', 'true');
    this.replaceChildren(grid, this._caption);
    this._paint();
  }

  _paint() {
    const { cols, rows } = this.size;
    for (const { cell, c, r } of this._cells) {
      const on = c <= cols && r <= rows;
      cell.classList.toggle('is-on', on);
      cell.setAttribute('aria-selected', String(on));
      cell.setAttribute('aria-label', this._format({ cols: c, rows: r }));
    }
    const text = this._format({ cols, rows });
    if (this._caption) this._caption.textContent = text;
    const active = this._cells.find(({ c, r }) => c === cols && r === rows);
    if (active) this.setAttribute('aria-activedescendant', active.cell.id);
    const label = this.getAttribute('label');
    if (label) this.setAttribute('aria-label', label);
  }
}

if (!customElements.get('tf-grid-picker')) customElements.define('tf-grid-picker', TfGridPicker);

export { TfGridPicker };
