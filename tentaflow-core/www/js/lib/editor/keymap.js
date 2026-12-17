// =============================================================================
// File: lib/editor/keymap.js
// Purpose: Keyboard of the rich note editor. Only keys the browser leaves to
//          the page (NOTATKI_PLAN §9.2): Mod+Z / Mod+Shift+Z / Mod+Y, Mod+B /
//          Mod+I / Mod+U, Mod+S (flush the author's batch now), Enter in lists
//          and cells, Shift+Enter for a line break, Tab / Shift+Tab between
//          table cells and list levels. Mod+K, Mod+\ and Mod+Shift+\ stay with
//          the palette and the workspace panels.
// Example: plugins.push(...buildKeymap(vendor, { commands, tables, flush, schema }));
// =============================================================================

import { closeAtomAtCaret } from './input-rules.js';

export function buildKeymap(vendor, { commands: cmd, tables, flush, schema }) {
  const { keymap } = vendor.keymap;
  const { chainCommands, exitCode, baseKeymap } = vendor.commands;
  const { undoInputRule } = vendor.inputrules;

  const inCell = (state) => tables.inTable(state);
  const cellBreak = (state, dispatch) => inCell(state) && cmd.hardBreak(state, dispatch);
  const enter = chainCommands(cellBreak, cmd.splitItem);

  const keys = {
    'Mod-z': cmd.undo,
    'Mod-Shift-z': cmd.redo,
    'Mod-y': cmd.redo,
    'Mod-b': cmd.toggle('strong'),
    'Mod-i': cmd.toggle('em'),
    'Mod-u': cmd.toggle('underline'),
    'Mod-s': () => {
      flush();
      return true;
    },
    Backspace: undoInputRule,
    // A cell holds one paragraph: Enter there is a line break. A tag or
    // mention ending the line becomes its atom first; the split then reads
    // the new state, and baseKeymap's Enter still runs when neither applies.
    Enter: (state, dispatch, view) => {
      const closed = dispatch && view ? closeAtomAtCaret(state, schema) : null;
      if (!closed) return enter(state, dispatch, view);
      view.dispatch(closed);
      return enter(view.state, view.dispatch, view);
    },
    'Shift-Enter': chainCommands(exitCode, cmd.hardBreak),
    'Mod-Enter': exitCode,
    Tab: chainCommands(tables.nextCell(1), cmd.indent),
    'Shift-Tab': chainCommands(tables.nextCell(-1), cmd.outdent),
  };
  return [keymap(keys), keymap(baseKeymap)];
}
