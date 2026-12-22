// =============================================================================
// File: lib/editor/table-handles.js
// Purpose: Row and column handles of a note table (N02): a layer over the
//          editor page, outside the document, with a bar above every column
//          and beside every row of the table under the pointer or the caret,
//          a `+` after the last column and under the last row, and a menu per
//          bar (insert, align, delete). Dragging a bar moves its row or column
//          (`moveTableRow` / `moveTableColumn`); the header row GFM requires is
//          never moved and nothing moves above it. The dialect writes no column
//          widths, so there is nothing to resize.
// Example: plugins.push(tableHandlesPlugin(vendor, page, { t, tables, editable }));
// =============================================================================

import '/js/components/tf-button.js';
import '/js/components/tf-menu.js';

// Pointer travel before a press on a bar becomes a drag instead of a click.
const DRAG_SLOP_PX = 4;
// Thickness of the strips beside the table that hold the bars.
const STRIP_PX = 14;

function menuItem(action, label, icon, extra = {}) {
  const item = document.createElement('tf-menu-item');
  item.setAttribute('action', action);
  item.setAttribute('label', label);
  if (icon) item.setAttribute('icon', icon);
  if (extra.danger) item.setAttribute('danger', '');
  if (extra.disabled) item.setAttribute('disabled', '');
  return item;
}

function bar(className) {
  const button = document.createElement('tf-button');
  button.className = className;
  button.setAttribute('variant', 'ghost');
  button.setAttribute('aria-haspopup', 'menu');
  return button;
}

function place(el, x, y, w, h) {
  el.style.left = `${Math.round(x)}px`;
  el.style.top = `${Math.round(y)}px`;
  el.style.width = `${Math.round(w)}px`;
  el.style.height = `${Math.round(h)}px`;
}

class TableHandles {
  constructor(vendor, view, host, opts) {
    this.vendor = vendor;
    this.view = view;
    this.host = host;
    // The window of the editor's document, not the global one (tests run in a DOM shim).
    this.win = view.dom.ownerDocument.defaultView;
    this.t = opts.t;
    this.tables = opts.tables;
    this.editable = opts.editable;
    this.hoverTable = null;
    // The table a menu or a drag was started on stays drawn until it ends.
    this.heldTable = null;
    this.drawn = null;
    this.drag = null;
    this.menuTarget = null;
    this.frame = 0;
    this.suppressClick = false;

    this.layer = null;
    this.destroyed = false;
    this.onOver = (event) => {
      const table = event.target instanceof Element ? event.target.closest('table') : null;
      const hover = table && view.dom.contains(table) ? table : null;
      if (hover !== this.hoverTable) {
        this.hoverTable = hover;
        this.schedule();
      }
    };
    this.onLeave = (event) => {
      // Moving onto a bar keeps the table it belongs to.
      if (event.relatedTarget instanceof Node && this.layer?.contains(event.relatedTarget)) return;
      if (this.hoverTable) {
        this.hoverTable = null;
        this.schedule();
      }
    };
    view.dom.addEventListener('mouseover', this.onOver);
    view.dom.addEventListener('mouseleave', this.onLeave);
    this.schedule();
  }

  // Plain text needs no table controls, layout observer or menu.
  mount() {
    const { host, view } = this;
    this.layer = document.createElement('div');
    this.layer.className = 'tf-table-handles';
    this.layer.hidden = true;
    this.cols = document.createElement('div');
    this.cols.className = 'tf-table-handles__strip';
    this.rows = document.createElement('div');
    this.rows.className = 'tf-table-handles__strip';
    this.addCol = bar('tf-table-handles__add tf-table-handles__add--col');
    this.addCol.setAttribute('icon', 'plus');
    this.addCol.removeAttribute('aria-haspopup');
    this.addCol.setAttribute('aria-label', this.t('rich_editor_table_add_col'));
    this.addCol.setAttribute('title', this.t('rich_editor_table_add_col'));
    this.addRow = bar('tf-table-handles__add tf-table-handles__add--row');
    this.addRow.setAttribute('icon', 'plus');
    this.addRow.removeAttribute('aria-haspopup');
    this.addRow.setAttribute('aria-label', this.t('rich_editor_table_add_row'));
    this.addRow.setAttribute('title', this.t('rich_editor_table_add_row'));
    this.indicator = document.createElement('div');
    this.indicator.className = 'tf-table-handles__drop';
    this.indicator.hidden = true;
    this.layer.append(this.cols, this.rows, this.addCol, this.addRow, this.indicator);
    this.menu = document.createElement('tf-menu');
    this.menu.setAttribute('placement', 'bottom-start');
    this.menu.classList.add('tf-table-handles__menu');
    host.append(this.layer, this.menu);

    // Nothing in the layer takes the caret out of the note.
    this.layer.addEventListener('mousedown', (event) => event.preventDefault());
    this.menu.addEventListener('pointerdown', (event) => event.preventDefault());
    this.layer.addEventListener('click', (event) => this.clicked(event));
    this.layer.addEventListener('pointerdown', (event) => this.pressed(event));
    this.layer.addEventListener('keydown', (event) => this.keyed(event));
    this.layer.addEventListener('focusin', (event) => this.focused(event));
    this.menu.addEventListener('action', (event) => {
      event.stopPropagation();
      this.menuAction(event.detail.action);
    });
    this.menu.addEventListener('open', (event) => event.stopPropagation());
    this.menu.addEventListener('close', (event) => {
      event.stopPropagation();
      this.menuTarget?.button.removeAttribute('data-expanded');
      this.menuTarget = null;
      if (!this.drag) this.heldTable = null;
      this.schedule();
    });

    this.onLayerLeave = (event) => {
      if (event.relatedTarget instanceof Node && (view.dom.contains(event.relatedTarget) || this.layer.contains(event.relatedTarget))) return;
      if (this.hoverTable) {
        this.hoverTable = null;
        this.schedule();
      }
    };
    this.onResize = () => this.schedule();
    this.layer.addEventListener('mouseleave', this.onLayerLeave);
    this.resize = typeof ResizeObserver === 'function' ? new ResizeObserver(this.onResize) : null;
    this.resize?.observe(view.dom);
    this.win.addEventListener('resize', this.onResize);
  }

  update() {
    // A row or column number is meaningful only in the table for which
    // the interaction started. Other blocks may move that table intact.
    if (this.menuTarget && this.tableNode(this.menuTarget.table) !== this.menuTarget.node) {
      this.menu.close();
    }
    if (this.drag && this.tableNode(this.drag.table) !== this.drag.node) {
      this.suppressClick = true;
      this.endDrag();
    }
    this.schedule();
  }

  destroy() {
    this.destroyed = true;
    if (this.frame) cancelAnimationFrame(this.frame);
    this.endDrag();
    this.view.dom.removeEventListener('mouseover', this.onOver);
    this.view.dom.removeEventListener('mouseleave', this.onLeave);
    if (!this.layer) return;
    this.resize?.disconnect();
    this.win.removeEventListener('resize', this.onResize);
    this.menu.remove();
    this.layer.remove();
  }

  schedule() {
    if (this.destroyed || this.frame || (!this.drawn && !this.activeTable())) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.draw();
    });
  }

  /// The DOM table of the caret's table, or null.
  caretTable() {
    const { $from } = this.view.state.selection;
    for (let d = $from.depth; d > 0; d -= 1) {
      if ($from.node(d).type.spec.tableRole === 'table') {
        const dom = this.view.nodeDOM($from.before(d));
        return dom instanceof HTMLTableElement ? dom : null;
      }
    }
    return null;
  }

  activeTable() {
    if (!this.editable() || !this.view.editable) return null;
    const alive = (table) => (table && table.isConnected && this.view.dom.contains(table) ? table : null);
    return alive(this.heldTable) || alive(this.hoverTable) || this.caretTable();
  }

  /// Document position of DOM table `table`, read now: remote edits move it.
  tablePos(table) {
    if (this.destroyed || !this.editable() || !this.view.editable || !table?.isConnected) return null;
    let pos;
    try {
      pos = this.view.posAtDOM(table, 0);
    } catch {
      return null;
    }
    const $pos = this.view.state.doc.resolve(pos);
    for (let d = $pos.depth; d >= 0; d -= 1) {
      const at = d > 0 ? $pos.before(d) : null;
      if (at !== null && this.view.nodeDOM(at) === table) return at;
    }
    const after = $pos.nodeAfter;
    if (after?.type.spec.tableRole === 'table' && this.view.nodeDOM(pos) === table) return pos;
    return null;
  }

  tableNode(table) {
    const pos = this.tablePos(table);
    return pos === null ? null : this.view.state.doc.nodeAt(pos);
  }

  draw() {
    const table = this.activeTable();
    const head = table?.rows[0];
    this.drawn = table;
    if (!head) {
      this.layer?.toggleAttribute('hidden', true);
      return;
    }
    // Read every rectangle before placing any bar. Interleaving the two
    // would force a layout for each row when resizing a long table.
    const H = this.host.getBoundingClientRect();
    const R = table.getBoundingClientRect();
    const columns = Array.from(head.cells, (cell) => cell.getBoundingClientRect());
    const rows = Array.from(table.rows, (row) => row.getBoundingClientRect());
    const x = R.left - H.left;
    const y = R.top - H.top;
    if (!this.layer) this.mount();
    this.layer.toggleAttribute('hidden', false);
    place(this.cols, x, y - STRIP_PX, R.width, STRIP_PX);
    place(this.rows, x - STRIP_PX, y, STRIP_PX, R.height);
    this.bars(this.cols, columns.length, 'col');
    this.bars(this.rows, rows.length, 'row');
    columns.forEach((c, i) => place(this.cols.children[i], c.left - R.left + 3, 5, Math.max(8, c.width - 6), 6));
    rows.forEach((r, i) => place(this.rows.children[i], 5, r.top - R.top + 3, 6, Math.max(8, r.height - 6)));
    place(this.addCol, x + R.width, y, 16, R.height);
    place(this.addRow, x, y + R.height, R.width, 12);
  }

  bars(strip, count, kind) {
    while (strip.children.length > count) strip.lastChild.remove();
    while (strip.children.length < count) {
      const button = bar('tf-table-handles__bar');
      const i = strip.children.length;
      const label = kind === 'col' ? 'rich_editor_table_col_handle'
        : i === 0 ? 'rich_editor_table_header_handle' : 'rich_editor_table_row_handle';
      button.dataset.kind = kind;
      button.dataset.index = String(i);
      button.setAttribute('aria-label', this.t(label, { n: i + 1 }));
      button.toggleAttribute('data-fixed', kind === 'row' && i === 0);
      strip.append(button);
    }
  }

  // ---------------------------------------------------------------------------
  // Commands: each runs with the caret in the cell its bar stands for.
  // ---------------------------------------------------------------------------

  /// Puts the caret into cell (row, col) of the table at `pos`; false when
  /// the table changed shape meanwhile.
  caretInto(pos, row, col) {
    const { tables: T, state: ps } = this.vendor;
    const node = this.view.state.doc.nodeAt(pos);
    if (!node || node.type.spec.tableRole !== 'table') return false;
    const map = T.TableMap.get(node);
    if (row >= map.height || col >= map.width) return false;
    const cellPos = pos + 1 + map.map[row * map.width + col];
    const sel = ps.TextSelection.near(this.view.state.doc.resolve(cellPos + 1));
    this.view.dispatch(this.view.state.tr.setSelection(sel));
    return true;
  }

  run(table, row, col, command) {
    const pos = this.tablePos(table);
    if (pos === null || !this.caretInto(pos, row, col)) return;
    command(this.view.state, this.view.dispatch);
    this.view.focus();
  }

  clicked(event) {
    if (this.suppressClick && event.detail) {
      this.suppressClick = false;
      return;
    }
    const target = event.target instanceof Element ? event.target.closest('tf-button') : null;
    const table = this.drawn;
    if (!target || !table) return;
    const { tables } = this;
    if (target === this.addCol) {
      this.run(table, 0, table.rows[0].cells.length - 1, tables.addColumnAfter);
    } else if (target === this.addRow) {
      this.run(table, table.rows.length - 1, 0, tables.addRowAfter);
    } else if (target.dataset.kind) {
      this.openMenu(target, table, target.dataset.kind, Number(target.dataset.index));
    }
  }

  openMenu(button, table, kind, index) {
    const node = this.tableNode(table);
    if (!node) return;
    const { t } = this;
    this.heldTable = table;
    this.menuTarget = { button, table, node, kind, index };
    button.setAttribute('aria-expanded', 'true');
    let items;
    if (kind === 'col') {
      const align = table.rows[0].cells[index]?.style.textAlign || 'left';
      this.menu.setAttribute('heading', t('rich_editor_table_column'));
      items = [
        menuItem('col-before', t('rich_editor_table_col_before'), 'arrow-left'),
        menuItem('col-after', t('rich_editor_table_col_after'), 'arrow-right'),
        document.createElement('tf-menu-divider'),
        ...['left', 'center', 'right'].map((a) =>
          menuItem(`align-${a}`, t(`rich_editor_table_align_${a}`), align === a ? 'check' : null)),
        document.createElement('tf-menu-divider'),
        menuItem('col-delete', t('rich_editor_table_col_delete'), 'trash', { danger: true }),
      ];
    } else {
      // GFM needs the header row: nothing goes above it and it is never removed alone.
      const header = index === 0;
      this.menu.setAttribute('heading', t('rich_editor_table_row'));
      items = [
        menuItem('row-before', t('rich_editor_table_row_before'), 'arrow-up', { disabled: header }),
        menuItem('row-after', t('rich_editor_table_row_after'), 'arrow-down'),
        document.createElement('tf-menu-divider'),
        menuItem('row-delete', t('rich_editor_table_row_delete'), 'trash', { danger: true, disabled: header }),
        menuItem('table-delete', t('rich_editor_table_delete'), 'table', { danger: true }),
      ];
    }
    this.menu.replaceChildren(...items);
    this.menu.anchor = button;
    this.menu.open();
  }

  menuAction(action) {
    const target = this.menuTarget;
    this.menu.close();
    if (!target || this.tableNode(target.table) !== target.node) return;
    const { tables } = this;
    const map = {
      'row-before': tables.addRowBefore,
      'row-after': tables.addRowAfter,
      'col-before': tables.addColumnBefore,
      'col-after': tables.addColumnAfter,
      'row-delete': tables.deleteRow,
      'col-delete': tables.deleteColumn,
      'table-delete': tables.deleteTable,
      'align-left': tables.alignColumn(null),
      'align-center': tables.alignColumn('center'),
      'align-right': tables.alignColumn('right'),
    };
    const command = map[action];
    if (!command) return;
    const row = target.kind === 'row' ? target.index : 0;
    const col = target.kind === 'col' ? target.index : 0;
    this.run(target.table, row, col, command);
  }

  // ---------------------------------------------------------------------------
  // Moving rows and columns: drag a bar, or Alt+arrow on a focused bar.
  // ---------------------------------------------------------------------------

  /// Final index of a dragged row / column for the pointer at `clientPos`.
  dropIndex(kind, from, clientPos) {
    const table = this.drag.table;
    const rects = kind === 'col'
      ? [...table.rows[0].cells].map((c) => c.getBoundingClientRect()).map((r) => r.left + r.width / 2)
      : [...table.rows].map((r) => r.getBoundingClientRect()).map((r) => r.top + r.height / 2);
    let to = 0;
    rects.forEach((center, i) => { if (i !== from && center < clientPos) to += 1; });
    // Nothing moves above the header row.
    return kind === 'row' ? Math.max(1, to) : to;
  }

  showDrop(kind, from, to) {
    const table = this.drag.table;
    if (to === from) {
      this.indicator.hidden = true;
      return;
    }
    const H = this.host.getBoundingClientRect();
    const R = table.getBoundingClientRect();
    if (kind === 'col') {
      const cell = table.rows[0].cells[to].getBoundingClientRect();
      const edge = to > from ? cell.right : cell.left;
      place(this.indicator, edge - H.left - 1, R.top - H.top, 2, R.height);
    } else {
      const row = table.rows[to].getBoundingClientRect();
      const edge = to > from ? row.bottom : row.top;
      place(this.indicator, R.left - H.left, edge - H.top - 1, R.width, 2);
    }
    this.indicator.hidden = false;
  }

  pressed(event) {
    if (this.drag) return;
    this.suppressClick = false;
    const button = event.target instanceof Element ? event.target.closest('.tf-table-handles__bar') : null;
    if (!button || event.button !== 0 || !this.drawn) return;
    const kind = button.dataset.kind;
    const from = Number(button.dataset.index);
    if (kind === 'row' && from === 0) return;
    const start = kind === 'col' ? event.clientX : event.clientY;
    const table = this.drawn;
    const node = this.tableNode(table);
    if (!node) return;
    const pointer = event.pointerId;
    const move = (e) => {
      if (e.pointerId !== pointer) return;
      const at = kind === 'col' ? e.clientX : e.clientY;
      if (!this.drag.moved) {
        if (Math.abs(at - start) < DRAG_SLOP_PX) return;
        this.drag.moved = true;
        button.setAttribute('data-dragging', '');
        this.layer.setAttribute('data-dragging', kind);
      }
      this.drag.to = this.dropIndex(kind, from, at);
      this.showDrop(kind, from, this.drag.to);
    };
    const up = (e) => {
      if (e.pointerId !== pointer) return;
      const drag = this.drag;
      this.suppressClick = drag.moved;
      this.endDrag();
      if (drag.moved && drag.to !== from && e.type === 'pointerup') this.move(table, kind, from, drag.to);
    };
    const cleanup = () => {
      this.win.removeEventListener('pointermove', move);
      this.win.removeEventListener('pointerup', up);
      this.win.removeEventListener('pointercancel', up);
    };
    // Track the press even below the drag threshold so unmount and a
    // concurrent edit can release the window listeners immediately.
    this.drag = { table, node, to: from, button, cleanup, moved: false };
    this.heldTable = table;
    this.win.addEventListener('pointermove', move);
    this.win.addEventListener('pointerup', up);
    this.win.addEventListener('pointercancel', up);
  }

  endDrag() {
    const drag = this.drag;
    if (!drag) return;
    this.drag = null;
    drag.cleanup();
    drag.button.removeAttribute('data-dragging');
    this.layer.removeAttribute('data-dragging');
    this.indicator.hidden = true;
    if (!this.menuTarget) this.heldTable = null;
    this.schedule();
  }

  /// Moves row / column `from` to index `to`; the caret follows it, so the
  /// table stays the drawn one. From the keyboard the focus stays on the bar.
  move(table, kind, from, to, keepFocus = false) {
    const { tables: T } = this.vendor;
    const pos = this.tablePos(table);
    if (pos === null) return;
    const command = kind === 'col' ? T.moveTableColumn : T.moveTableRow;
    command({ from, to, select: true, pos: pos + 1 })(this.view.state, this.view.dispatch);
    if (!keepFocus) {
      this.view.focus();
      return;
    }
    this.heldTable = table;
    if (this.frame) cancelAnimationFrame(this.frame);
    this.frame = 0;
    this.draw();
    this.heldTable = null;
    const strip = kind === 'col' ? this.cols : this.rows;
    strip.children[to]?.querySelector('button')?.focus();
  }

  // A focused bar is the menu's anchor, so its arrow keys open the menu before
  // any click has opened it once.
  focused(event) {
    const button = event.target instanceof Element ? event.target.closest('.tf-table-handles__bar') : null;
    if (button && !this.menu.hasAttribute('open')) this.menu.anchor = button;
  }

  keyed(event) {
    const button = event.target instanceof Element ? event.target.closest('.tf-table-handles__bar') : null;
    if (!button || !event.altKey || !this.drawn) return;
    const kind = button.dataset.kind;
    const step = {
      col: { ArrowLeft: -1, ArrowRight: 1 },
      row: { ArrowUp: -1, ArrowDown: 1 },
    }[kind]?.[event.key];
    if (!step) return;
    event.preventDefault();
    const from = Number(button.dataset.index);
    const count = kind === 'col' ? this.drawn.rows[0].cells.length : this.drawn.rows.length;
    const to = from + step;
    const floor = kind === 'row' ? 1 : 0;
    if (from < floor || to < floor || to >= count) return;
    this.move(this.drawn, kind, from, to, true);
  }
}

/**
 * @param {object} vendor - editor vendor bundle
 * @param {HTMLElement} host - positioned element that scrolls with the text
 * @param {object} opts
 * @param {(key: string, vars?: object) => string} opts.t
 * @param {object} opts.tables - tableCommands()
 * @param {() => boolean} opts.editable
 */
export function tableHandlesPlugin(vendor, host, opts) {
  return new vendor.state.Plugin({
    view: (view) => new TableHandles(vendor, view, host, opts),
  });
}
