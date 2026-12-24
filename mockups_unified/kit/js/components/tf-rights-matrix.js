// =============================================================================
// File: js/components/tf-rights-matrix.js
// Description: <tf-rights-matrix> - who may do what, the one table of rights of
//              the whole program. Two kinds of a cell:
//                choice - has it / does not have it / inherits,
//                level  - none / R / RW / RWD / inherits (letters that light up).
//              An inherited cell has a dashed edge and shows, dimmed, what holds
//              now; the list it opens says where that comes from.
// Attributes:  kind - choice (default) | level, for columns that name none;
//              row-label - what the rows are ("Kto"); readonly;
//              no-legend - no explanation of the marks under the table.
// Properties:  columns   - [{ id, label, hint?, kind?, noInherit? }]
//              rows      - [{ id, label, sub?, icon?, group?, locked?, noInherit? }];
//                          `locked` is the reason the row cannot be changed,
//                          `group` the heading the row stands under
//              values    - { rowId: { columnId: value } }: 'allow' | 'deny' or the
//                          id of a level; a value that is not there is inherited
//              inherited - { rowId: { columnId: { value, from? } } }: what holds
//                          where nothing is set
//              levels    - [{ id, label, letters, danger? }] from the least to the
//                          most, the first one with no letters
// Slots:       children with slot="note" stand at the right of the legend.
// Event:       `change` { changes: [{ row, column, value, previous }], until }.
//              `value` null means "inherits". `until(promise)` keeps the cells
//              busy until it settles and puts the old values back when it fails.
// Keyboard:    arrows / Home / End move between cells, Enter opens the choice.
// Example:     m.columns = [{ id: 'read', label: 'Czyta' }];
//              m.rows = [{ id: 'g:12', label: 'Lekarze', icon: 'users' }];
//              m.addEventListener('change', (e) => e.detail.until(save(e.detail.changes)));
// =============================================================================

import { I18n } from '/js/i18n.js';
import { safeIconName } from './icon-name.js';
import './tf-menu.js';

const t = (key, vars) => I18n.t('components.rights_' + key, vars);
// Narrower than this the table turns into one card per row.
const CARDS_BELOW = 620;

const MARKS = { allow: 'check', deny: 'x', none: 'minus' };

const el = (tag, className, text) => {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
};

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('aria-hidden', 'true');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#i-${safeIconName(name)}`);
  svg.append(use);
  return svg;
}

class TfRightsMatrix extends HTMLElement {
  static get observedAttributes() { return ['kind', 'row-label', 'readonly', 'no-legend']; }

  constructor() {
    super();
    this._columns = [];
    this._rows = [];
    this._values = {};
    this._inherited = {};
    this._levels = null;
    this._cells = new Map();
    this._open = new Set();
    this._at = null;
  }

  get columns() { return this._columns; }
  set columns(v) { this._columns = Array.isArray(v) ? v : []; this._later(); }
  get rows() { return this._rows; }
  set rows(v) { this._rows = Array.isArray(v) ? v : []; this._later(); }
  get values() { return this._values; }
  set values(v) { this._values = v || {}; this._later(); }
  get inherited() { return this._inherited; }
  set inherited(v) { this._inherited = v || {}; this._later(); }
  get levels() {
    return this._levels ?? [
      { id: 'none', label: t('level_none'), letters: '' },
      { id: 'read', label: t('level_read'), letters: 'R' },
      { id: 'write', label: t('level_write'), letters: 'RW' },
      { id: 'delete', label: t('level_delete'), letters: 'RWD', danger: true },
    ];
  }
  set levels(v) { this._levels = Array.isArray(v) && v.length ? v : null; this._later(); }

  connectedCallback() {
    for (const prop of ['columns', 'rows', 'values', 'inherited', 'levels']) {
      if (!Object.prototype.hasOwnProperty.call(this, prop)) continue;
      const value = this[prop];
      delete this[prop];
      this[prop] = value;
    }
    if (!this._root) this._build();
    this._width = new ResizeObserver(() => this.toggleAttribute('data-cards', this.clientWidth > 0 && this.clientWidth < CARDS_BELOW));
    this._width.observe(this);
    this._draw();
  }

  disconnectedCallback() {
    this._width?.disconnect();
    this._menu?.remove();
    this._menu = null;
  }

  attributeChangedCallback() { if (this._root) this._later(); }

  _later() {
    if (this._pending || !this._root) return;
    this._pending = true;
    queueMicrotask(() => { this._pending = false; if (this.isConnected) this._draw(); });
  }

  _build() {
    const notes = [...this.children].filter((c) => c.getAttribute('slot') === 'note');
    this._root = el('div', 'tf-rights');
    this._scroll = el('div', 'tf-rights__scroll');
    this._table = el('table', 'tf-rights__table');
    this._scroll.append(this._table);
    this._foot = el('div', 'tf-rights__foot');
    this._legend = el('div', 'tf-rights__legend');
    this._note = el('div', 'tf-rights__note');
    this._note.append(...notes);
    this._foot.append(this._legend, this._note);
    this._root.append(this._scroll, this._foot);
    this.replaceChildren(this._root);
    // The names stay while the table is pushed: only then do they need a ground of their own.
    this._scroll.addEventListener('scroll', () => {
      this._scroll.toggleAttribute('data-pushed', this._scroll.scrollLeft > 0);
      this._scroll.toggleAttribute('data-down', this._scroll.scrollTop > 0);
    }, { passive: true });
    this._table.addEventListener('click', (event) => this._clicked(event));
    this._table.addEventListener('keydown', (event) => this._key(event));
    this._table.addEventListener('focusin', (event) => {
      const cell = event.target.closest?.('.tf-right');
      if (cell) this._reach(cell);
    });
  }

  // --- what holds -------------------------------------------------------------

  _kind(column) { return column.kind || this.getAttribute('kind') || 'choice'; }
  _set(row, column) { return this._values[row]?.[column] ?? null; }

  _state(row, column) {
    const own = this._set(row.id, column.id);
    const above = this._inherited[row.id]?.[column.id];
    return { own, value: own ?? above?.value ?? null, inherits: own === null, from: above?.from || '' };
  }

  _word(column, value) {
    if (this._kind(column) === 'level') return (this.levels.find((l) => l.id === value) ?? this.levels[0]).label;
    return t(value === 'allow' ? 'has' : 'has_not');
  }

  _canInherit(row, column) { return !row.noInherit && !column.noInherit; }

  // --- drawing ----------------------------------------------------------------

  _draw() {
    const readonly = this.hasAttribute('readonly');
    this._cells.clear();
    const head = el('thead');
    const top = el('tr');
    const corner = el('th', 'tf-rights__corner', this.getAttribute('row-label') || '');
    corner.scope = 'col';
    top.append(corner);
    for (const column of this._columns) {
      const th = el('th');
      th.scope = 'col';
      th.dataset.column = column.id;
      const name = el(readonly ? 'span' : 'button', 'tf-rights__col', column.label);
      if (!readonly) { name.type = 'button'; name.dataset.all = 'column'; name.title = column.hint || t('whole_column'); }
      else if (column.hint) name.title = column.hint;
      th.append(name);
      top.append(th);
    }
    head.append(top);

    const body = el('tbody');
    let group = null;
    for (const row of this._rows) {
      if (row.group && row.group !== group) {
        const tr = el('tr', 'tf-rights__group');
        const th = el('th', '', row.group);
        th.colSpan = this._columns.length + 1;
        th.scope = 'rowgroup';
        tr.append(th);
        body.append(tr);
      }
      group = row.group || null;
      body.append(this._drawRow(row, readonly));
    }
    this._table.replaceChildren(head, body);
    this._table.style.setProperty('--n', this._columns.length);
    this._table.setAttribute('role', 'grid');
    const first = this._cells.get(this._at) ?? [...this._cells.values()].find((c) => !c.disabled);
    if (first) first.tabIndex = 0;
    this._drawLegend();
  }

  _drawRow(row, readonly) {
    const tr = el('tr', 'tf-rights__row');
    tr.dataset.row = row.id;
    tr.classList.toggle('is-open', this._open.has(row.id));
    const th = el('th');
    th.scope = 'row';
    const changes = !readonly && !row.locked;
    const name = el('button', 'tf-rights__name');
    name.type = 'button';
    name.dataset.all = 'row';
    // Beside the table the name changes the whole row; on a card it opens it.
    name.toggleAttribute('data-fixed', !changes);
    if (changes) name.title = t('whole_row');
    if (row.icon) name.append(icon(row.icon));
    const words = el('span', 'tf-rights__words');
    words.append(el('b', '', row.label));
    const sub = row.locked || row.sub;
    if (sub) words.append(el('small', '', sub));
    name.append(words);
    if (row.locked) name.append(icon('lock'));
    const sum = el('span', 'tf-rights__sum');
    name.append(sum, icon('chevron-down'));
    name.lastChild.classList.add('tf-rights__fold');
    th.append(name);
    tr.append(th);
    for (const column of this._columns) {
      const td = el('td');
      td.setAttribute('role', 'gridcell');
      td.dataset.label = column.label;
      const cell = el('button', 'tf-right');
      cell.type = 'button';
      cell.tabIndex = -1;
      cell.disabled = !changes;
      cell.dataset.row = row.id;
      cell.dataset.column = column.id;
      td.append(cell);
      tr.append(td);
      this._cells.set(`${row.id}\n${column.id}`, cell);
      this._drawCell(cell, row, column);
    }
    if (changes && this._columns.length > 1) {
      const td = el('td', 'tf-rights__all');
      const all = el('button', 'tf-rights__allbtn', t('set_all'));
      all.type = 'button';
      all.dataset.all = 'row';
      td.append(all);
      tr.append(td);
    }
    this._drawSum(row, sum);
    return tr;
  }

  _drawCell(cell, row, column) {
    const state = this._state(row, column);
    const level = this._kind(column) === 'level';
    cell.classList.toggle('tf-right--level', level);
    cell.toggleAttribute('data-inherits', state.inherits);
    if (level) this._letters(cell, state.value);
    else {
      cell.dataset.value = state.value === 'allow' || state.value === 'deny' ? state.value : 'none';
      cell.replaceChildren(icon(MARKS[cell.dataset.value]));
    }
    const word = this._word(column, state.value);
    const says = state.inherits
      ? (state.from ? t('inherits_from', { value: word, from: state.from }) : t('inherits_now', { value: word }))
      : word;
    cell.setAttribute('aria-label', `${row.label}, ${column.label}: ${says}`);
    cell.title = says;
  }

  _letters(cell, value) {
    const levels = this.levels;
    const at = Math.max(0, levels.findIndex((l) => l.id === value));
    const all = levels.at(-1).letters;
    cell.dataset.value = at === 0 ? 'none' : 'some';
    if (at === 0) { cell.replaceChildren(icon('x')); return; }
    const lit = levels[at].letters;
    cell.replaceChildren(...[...all].map((letter) => {
      const mark = el('i', lit.includes(letter) ? 'is-on' : '', letter);
      const owner = levels.find((l) => l.letters.includes(letter));
      if (owner?.danger) mark.dataset.danger = '';
      return mark;
    }));
  }

  _drawSum(row, sum) {
    let has = 0;
    for (const column of this._columns) {
      const { value } = this._state(row, column);
      if (this._kind(column) === 'level' ? value && value !== this.levels[0].id : value === 'allow') has += 1;
    }
    sum.textContent = t('sum', { has, all: this._columns.length });
    sum.toggleAttribute('data-none', has === 0);
  }

  _drawLegend() {
    this._legend.hidden = this.hasAttribute('no-legend');
    this._foot.hidden = this._legend.hidden && !this._note.childNodes.length;
    if (this._legend.hidden) return;
    const kinds = new Set(this._columns.map((c) => this._kind(c)));
    const says = (mark, text) => { const item = el('span'); item.append(mark, document.createTextNode(text)); return item; };
    const mark = (value, inherits) => {
      const m = el('span', 'tf-right');
      m.dataset.value = value;
      m.toggleAttribute('data-inherits', !!inherits);
      m.append(icon(MARKS[value]));
      return m;
    };
    const items = [];
    if (kinds.has('choice')) items.push(says(mark('allow'), t('has')), says(mark('deny'), t('has_not')));
    if (kinds.has('level')) {
      let known = '';
      for (const level of this.levels.slice(1)) {
        const letter = [...level.letters].find((l) => !known.includes(l));
        known = level.letters;
        if (!letter) continue;
        const m = el('span', 'tf-right tf-right--level');
        m.dataset.value = 'some';
        const i = el('i', 'is-on', letter);
        if (level.danger) i.dataset.danger = '';
        m.append(i);
        items.push(says(m, level.short || t(`letter_${letter.toLowerCase()}`)));
      }
      if (!kinds.has('choice')) { const m = el('span', 'tf-right'); m.dataset.value = 'deny'; m.append(icon('x')); items.push(says(m, this.levels[0].label)); }
    }
    if (this._rows.some((r) => this._columns.some((c) => this._canInherit(r, c)))) items.push(says(mark(kinds.has('choice') ? 'allow' : 'none', true), t('inherits')));
    this._legend.replaceChildren(...items);
  }

  // --- choosing ---------------------------------------------------------------

  _clicked(event) {
    const all = event.target.closest('[data-all]');
    if (all) {
      const row = this._rows.find((r) => r.id === all.closest('tr').dataset.row);
      if (all.classList.contains('tf-rights__name')) {
        if (this.hasAttribute('data-cards')) { this._fold(row, all.closest('tr')); return; }
        if (all.hasAttribute('data-fixed')) return;
      }
      if (all.dataset.all === 'row') this._choose(all, row.label, this._columns.map((column) => ({ row, column })));
      else {
        const column = this._columns.find((c) => c.id === all.closest('th').dataset.column);
        this._choose(all, column.label, this._rows.filter((r) => !r.locked).map((r) => ({ row: r, column })));
      }
      return;
    }
    const cell = event.target.closest('.tf-right');
    if (!cell || cell.disabled || cell.hasAttribute('data-busy')) return;
    const row = this._rows.find((r) => r.id === cell.dataset.row);
    const column = this._columns.find((c) => c.id === cell.dataset.column);
    this._choose(cell, `${row.label} · ${column.label}`, [{ row, column }]);
  }

  _fold(row, tr) {
    if (this._open.has(row.id)) this._open.delete(row.id); else this._open.add(row.id);
    tr.classList.toggle('is-open', this._open.has(row.id));
  }

  _choose(anchor, heading, targets) {
    if (!targets.length) return;
    this._menu?.remove();
    const menu = document.createElement('tf-menu');
    menu.setAttribute('placement', 'bottom-start');
    menu.setAttribute('heading', heading);
    const one = targets.length === 1 ? targets[0] : null;
    const state = one && this._state(one.row, one.column);
    const levels = targets.every(({ column }) => this._kind(column) === 'level');
    const mixed = !levels && targets.some(({ column }) => this._kind(column) === 'level');
    const add = (value, label, look, hint) => {
      const item = document.createElement('tf-menu-item');
      item.setAttribute('action', value);
      item.setAttribute('label', label);
      if (hint) item.setAttribute('hint', hint);
      if (one) item.setAttribute('checked', String((state.own ?? 'inherit') === value));
      item.lead = look;
      menu.append(item);
    };
    const mark = (value, inherits) => { const m = el('span', 'tf-right'); m.dataset.value = value; m.toggleAttribute('data-inherits', !!inherits); m.append(icon(MARKS[value])); return m; };
    if (levels) {
      for (const level of this.levels) {
        const m = el('span', 'tf-right tf-right--level');
        this._letters(m, level.id);
        add(level.id, level.label, m);
      }
    } else if (!mixed) {
      add('allow', t('has'), mark('allow'));
      add('deny', t('has_not'), mark('deny'));
    }
    if (mixed || targets.some(({ row, column }) => this._canInherit(row, column))) {
      if (menu.childElementCount) menu.append(document.createElement('tf-menu-divider'));
      const above = one && this._inherited[one.row.id]?.[one.column.id];
      const now = above ? (above.from ? t('now_from', { value: this._word(one.column, above.value), from: above.from }) : t('now', { value: this._word(one.column, above.value) })) : '';
      add('inherit', t('inherits'), mark('none', true), now);
    }
    menu.anchor = anchor;
    menu.addEventListener('tf-menu-select', (event) => {
      const value = event.detail.action === 'inherit' ? null : event.detail.action;
      this._apply(targets.filter(({ row, column }) => value !== null || this._canInherit(row, column)), value);
      anchor.focus?.({ preventScroll: true });
    });
    this.append(menu);
    this._menu = menu;
    menu.setAttribute('open', '');
  }

  _apply(targets, value) {
    const changes = targets
      .map(({ row, column }) => ({ row: row.id, column: column.id, value, previous: this._set(row.id, column.id) }))
      .filter((c) => c.value !== c.previous);
    if (!changes.length) return;
    this._write(changes, 'value');
    let wait = null;
    this.dispatchEvent(new CustomEvent('change', { bubbles: true, detail: { changes, until: (promise) => { wait = promise; } } }));
    if (!wait) return;
    this._busy(changes, true);
    Promise.resolve(wait).then(() => this._busy(changes, false), () => { this._busy(changes, false); this._write(changes, 'previous'); });
  }

  _write(changes, side) {
    const rows = new Set();
    for (const change of changes) {
      const row = this._rows.find((r) => r.id === change.row);
      const column = this._columns.find((c) => c.id === change.column);
      const own = { ...this._values[change.row] };
      if (change[side] === null) delete own[change.column]; else own[change.column] = change[side];
      this._values = { ...this._values, [change.row]: own };
      const cell = this._cells.get(`${change.row}\n${change.column}`);
      if (row && column && cell) { this._drawCell(cell, row, column); rows.add(row); }
    }
    for (const row of rows) {
      const sum = this._table.querySelector(`tr[data-row="${CSS.escape(row.id)}"] .tf-rights__sum`);
      if (sum) this._drawSum(row, sum);
    }
  }

  _busy(changes, on) {
    for (const change of changes) this._cells.get(`${change.row}\n${change.column}`)?.toggleAttribute('data-busy', on);
  }

  // --- keyboard ---------------------------------------------------------------

  _reach(cell) {
    this._cells.get(this._at)?.setAttribute('tabindex', '-1');
    this._table.querySelector('.tf-right[tabindex="0"]')?.setAttribute('tabindex', '-1');
    cell.tabIndex = 0;
    this._at = `${cell.dataset.row}\n${cell.dataset.column}`;
  }

  _key(event) {
    const cell = event.target.closest('.tf-right');
    if (!cell) return;
    const rows = this._rows.filter((r) => !r.locked);
    let r = rows.findIndex((x) => x.id === cell.dataset.row);
    let c = this._columns.findIndex((x) => x.id === cell.dataset.column);
    if (event.key === 'ArrowRight') c += 1;
    else if (event.key === 'ArrowLeft') c -= 1;
    else if (event.key === 'ArrowDown') r += 1;
    else if (event.key === 'ArrowUp') r -= 1;
    else if (event.key === 'Home') c = 0;
    else if (event.key === 'End') c = this._columns.length - 1;
    else return;
    event.preventDefault();
    const next = this._cells.get(`${rows[r]?.id}\n${this._columns[c]?.id}`);
    if (next) { next.focus(); next.scrollIntoView({ block: 'nearest', inline: 'nearest' }); }
  }
}

customElements.define('tf-rights-matrix', TfRightsMatrix);
export { TfRightsMatrix };
