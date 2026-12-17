// =============================================================================
// File: lib/editor/tables.js
// Purpose: Tables of the rich note editor on prosemirror-tables: insertion
//          from a size grid (header row first, as GFM needs one), Tab / Shift+Tab
//          between cells with a new row after the last cell, rows and columns
//          added or removed around the caret, column alignment and deletion.
//          A cell holds exactly ONE paragraph (the dialect writes a cell as one
//          line, `<br>` inside it), so Enter in a cell is a line break and
//          pasted blocks are flattened into the cell's paragraph by paste.js.
// Example: const tables = tableCommands(vendor, schema);
//          tables.insert(3, 3)(view.state, view.dispatch);
//          tables.nextCell(1)(view.state, view.dispatch);
// =============================================================================

export const GRID_MAX_COLS = 8;
export const GRID_MAX_ROWS = 8;

export function tableCommands(vendor, schema) {
  const T = vendor.tables;
  const { state: ps } = vendor;
  const table = schema.nodes.table;
  const row = schema.nodes.table_row;
  const cell = schema.nodes.table_cell;
  const header = schema.nodes.table_header;
  if (!table || !row || !cell || !header) throw new Error('lib/editor: schema lacks table nodes');

  const insert = (cols, rows) => (state, dispatch) => {
    if (cols < 1 || rows < 2 || cols > GRID_MAX_COLS || rows > GRID_MAX_ROWS) return false;
    if (T.isInTable(state)) return false;
    const index = state.selection.$from.index(0);
    if (!state.doc.canReplaceWith(index, index, table)) return false;
    if (dispatch) {
      const line = (type) => row.create(null, Array.from({ length: cols }, () => type.createAndFill()));
      const node = table.create(null, [line(header), ...Array.from({ length: rows - 1 }, () => line(cell))]);
      const tr = state.tr.replaceSelectionWith(node);
      // Caret into the first header cell of the new table.
      const at = Math.max(0, tr.mapping.map(state.selection.from, -1) - 1);
      let target = null;
      tr.doc.nodesBetween(at, Math.min(tr.doc.content.size, at + node.nodeSize + 4), (n, pos) => {
        if (target === null && n.type === header) target = pos + 2;
        return target === null;
      });
      if (target !== null) tr.setSelection(ps.TextSelection.create(tr.doc, target));
      dispatch(tr.scrollIntoView());
    }
    return true;
  };

  /// Tab: the next cell; after the last one a new row first.
  const nextCell = (dir) => (state, dispatch) => {
    if (!T.isInTable(state)) return false;
    if (T.goToNextCell(dir)(state, dispatch)) return true;
    if (dir < 0) return true;
    let added = null;
    if (!T.addRowAfter(state, (tr) => { added = tr; })) return true;
    if (dispatch) {
      const after = state.apply(added);
      T.goToNextCell(1)(after, (tr) => {
        for (const step of tr.steps) added.step(step);
        added.setSelection(ps.Selection.fromJSON(added.doc, tr.selection.toJSON()));
      });
      dispatch(added.scrollIntoView());
    }
    return true;
  };

  /// Sets `align` on every cell of the caret's column (GFM aligns columns).
  const alignColumn = (align) => (state, dispatch) => {
    if (!T.isInTable(state)) return false;
    if (dispatch) {
      const rect = T.selectedRect(state);
      const tr = state.tr;
      const seen = new Set();
      for (let col = rect.left; col < rect.right; col += 1) {
        for (let r = 0; r < rect.map.height; r += 1) {
          const pos = rect.map.map[r * rect.map.width + col];
          if (seen.has(pos)) continue;
          seen.add(pos);
          const node = rect.table.nodeAt(pos);
          if (node && node.attrs.align !== align) {
            tr.setNodeMarkup(rect.tableStart + pos, null, { ...node.attrs, align });
          }
        }
      }
      if (tr.docChanged) dispatch(tr);
    }
    return true;
  };

  /// Row 0 is the header GFM requires; it cannot be removed on its own.
  const inHeaderRow = (state) => T.isInTable(state) && T.selectedRect(state).top === 0;

  const columnAlign = (state) => {
    if (!T.isInTable(state)) return null;
    const $cell = T.selectionCell(state);
    return $cell.nodeAfter?.attrs.align ?? null;
  };

  return {
    insert,
    nextCell,
    inTable: (state) => T.isInTable(state),
    inHeaderRow,
    columnAlign,
    addRowBefore: (state, dispatch) => !inHeaderRow(state) && T.addRowBefore(state, dispatch),
    addRowAfter: T.addRowAfter,
    addColumnBefore: T.addColumnBefore,
    addColumnAfter: T.addColumnAfter,
    deleteRow: (state, dispatch) => !inHeaderRow(state) && T.deleteRow(state, dispatch),
    deleteColumn: T.deleteColumn,
    deleteTable: T.deleteTable,
    alignColumn,
  };
}

/// The table plugin (cell selection, table repair). Column resizing is left
/// out: the dialect writes no column widths.
export function tablePlugins(vendor) {
  return [vendor.tables.tableEditing()];
}
