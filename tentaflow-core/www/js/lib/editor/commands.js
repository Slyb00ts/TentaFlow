// =============================================================================
// File: lib/editor/commands.js
// Purpose: Editing commands of the rich note editor, shared by the toolbar,
//          the selection bubble, the slash menu and the keymap, plus the
//          state queries that light their buttons. Every command is a plain
//          ProseMirror command `(state, dispatch?) => boolean` and is built
//          against the richdoc schema by node and mark NAME: a name the schema
//          does not have fails `editorCommands` at once, so a renamed
//          converter node cannot leave a dead button behind.
// Example: const cmd = editorCommands(vendor, schema);
//          cmd.toggle('strong')(view.state, view.dispatch);
//          cmd.blockKind(view.state);   // 'paragraph' | 'h1' | ... | null
// =============================================================================

import { RICHDOC_SIZES, RICHDOC_COLORS } from '/js/generated/richdoc-schema.js';
import { safeHref } from './schema.js';

/// Headings of the dialect: deeper levels are raw blocks in markdown.
export const HEADING_LEVELS = [1, 2, 3];

const SIZES = new Set(RICHDOC_SIZES);
const COLORS = new Set(RICHDOC_COLORS);

/// Link targets the editor writes: what `safeHref` keeps, with
/// "example.com/page" typed without a scheme read as https.
function normalizeHref(raw) {
  const value = String(raw ?? '').trim();
  if (!value) return null;
  const bare = !/^[a-z][a-z0-9+.-]*:/i.test(value) && !value.startsWith('/') && !value.startsWith('#');
  if (bare && !/^[^\s/]+\.[^\s/]+/.test(value)) return null;
  return safeHref(bare ? `https://${value}` : value);
}

function need(map, name, kind) {
  const type = map[name];
  if (!type) throw new Error(`lib/editor: schema has no ${kind} '${name}'`);
  return type;
}

export function editorCommands(vendor, schema) {
  const { commands: pc, schemaList, state: ps, yPm } = vendor;
  const node = (name) => need(schema.nodes, name, 'node');
  const mark = (name) => need(schema.marks, name, 'mark');

  const N = {
    paragraph: node('paragraph'),
    heading: node('heading'),
    blockquote: node('blockquote'),
    callout: node('callout'),
    code_block: node('code_block'),
    horizontal_rule: node('horizontal_rule'),
    bullet_list: node('bullet_list'),
    ordered_list: node('ordered_list'),
    list_item: node('list_item'),
    task_list: node('task_list'),
    task_item: node('task_item'),
    hard_break: node('hard_break'),
  };
  const M = {
    strong: mark('strong'),
    em: mark('em'),
    underline: mark('underline'),
    strike: mark('strike'),
    highlight: mark('highlight'),
    code: mark('code'),
    link: mark('link'),
    size: mark('size'),
    color: mark('color'),
  };
  const LIST_ITEM = { bullet_list: N.list_item, ordered_list: N.list_item, task_list: N.task_item };

  /// Runs commands one after another as ONE transaction (one undo step, one
  /// Yjs update); stops at the first that does not apply.
  const sequence = (...cmds) => (state, dispatch) => {
    let current = state;
    let tr = null;
    for (const cmd of cmds) {
      let step = null;
      if (!cmd(current, (t) => { step = t; })) return false;
      if (!step) continue;
      if (!tr) tr = state.tr;
      for (const s of step.steps) tr.step(s);
      tr.setSelection(ps.Selection.fromJSON(tr.doc, step.selection.toJSON()));
      if (step.storedMarksSet) tr.setStoredMarks(step.storedMarks);
      current = current.apply(step);
    }
    if (dispatch && tr) dispatch(tr.scrollIntoView());
    return true;
  };

  /// The innermost ancestor of the selection start of one of `types`.
  const ancestor = (state, types) => {
    const { $from } = state.selection;
    for (let d = $from.depth; d > 0; d -= 1) {
      const n = $from.node(d);
      if (types.includes(n.type)) return { node: n, depth: d, pos: $from.before(d) };
    }
    return null;
  };

  const markActive = (state, type) => {
    const { from, $from, to, empty } = state.selection;
    if (empty) return !!type.isInSet(state.storedMarks || $from.marks());
    return state.doc.rangeHasMark(from, to, type);
  };

  /// Value of a mark with a `value` attribute (size, colour) at the selection.
  const markValue = (state, type) => {
    const { $from, empty, from, to } = state.selection;
    if (empty) return type.isInSet(state.storedMarks || $from.marks())?.attrs.value ?? null;
    let value;
    let mixed = false;
    state.doc.nodesBetween(from, to, (n) => {
      if (!n.isText) return true;
      const v = type.isInSet(n.marks)?.attrs.value ?? null;
      if (value === undefined) value = v;
      else if (value !== v) mixed = true;
      return false;
    });
    return mixed ? null : (value ?? null);
  };

  /// Sets (or with null clears) a valued mark over the selection.
  const setValued = (type, allowed) => (value) => (state, dispatch) => {
    if (value !== null && !allowed.has(value)) return false;
    const { from, to, empty } = state.selection;
    if (empty) {
      if (dispatch) {
        const marks = type.removeFromSet(state.storedMarks || state.selection.$from.marks());
        dispatch(state.tr.setStoredMarks(value === null ? marks : type.create({ value }).addToSet(marks)));
      }
      return true;
    }
    if (dispatch) {
      const tr = state.tr.removeMark(from, to, type);
      if (value !== null) tr.addMark(from, to, type.create({ value }));
      dispatch(tr.scrollIntoView());
    }
    return true;
  };

  const blockKind = (state) => {
    if (ancestor(state, [N.code_block])) return 'code_block';
    if (ancestor(state, [N.blockquote])) return 'blockquote';
    const parent = state.selection.$from.parent;
    if (parent.type === N.heading) return `h${parent.attrs.level}`;
    if (parent.type === N.paragraph) return 'paragraph';
    return null;
  };

  const liftOut = (type) => (state, dispatch) => {
    const found = ancestor(state, [type]);
    if (!found) return false;
    const { $from, $to } = state.selection;
    const range = $from.blockRange($to, (n) => n === found.node);
    const target = range && vendor.transform.liftTarget(range);
    if (target == null) return false;
    if (dispatch) dispatch(state.tr.lift(range, target).scrollIntoView());
    return true;
  };

  const setBlock = (kind) => {
    if (kind === 'blockquote') {
      return (state, dispatch) => (ancestor(state, [N.blockquote])
        ? liftOut(N.blockquote)(state, dispatch)
        : pc.wrapIn(N.blockquote)(state, dispatch));
    }
    if (kind === 'code_block') return pc.setBlockType(N.code_block);
    if (kind === 'paragraph') {
      return (state, dispatch) => (ancestor(state, [N.blockquote]) && blockKind(state) === 'blockquote'
        ? liftOut(N.blockquote)(state, dispatch)
        : pc.setBlockType(N.paragraph)(state, dispatch));
    }
    const level = Number(kind.slice(1));
    if (!HEADING_LEVELS.includes(level)) throw new Error(`lib/editor: unknown block kind '${kind}'`);
    return pc.setBlockType(N.heading, { level });
  };

  const listKind = (state) => {
    const found = ancestor(state, [N.bullet_list, N.ordered_list, N.task_list]);
    return found ? found.node.type.name : null;
  };

  /// Toggles a list: off when the caret is in that list, a switch when it is
  /// in another one (lift, then wrap - one undo step).
  const toggleList = (name) => {
    const listType = node(name);
    const itemType = LIST_ITEM[name];
    return (state, dispatch) => {
      const current = listKind(state);
      if (current === name) return schemaList.liftListItem(itemType)(state, dispatch);
      if (current) {
        return sequence(schemaList.liftListItem(LIST_ITEM[current]), schemaList.wrapInList(listType))(state, dispatch);
      }
      return schemaList.wrapInList(listType)(state, dispatch);
    };
  };

  const itemType = (state) => {
    const found = ancestor(state, [N.list_item, N.task_item]);
    return found ? found.node.type : null;
  };

  const indent = (state, dispatch) => {
    const type = itemType(state);
    return !!type && schemaList.sinkListItem(type)(state, dispatch);
  };
  const outdent = (state, dispatch) => {
    const type = itemType(state);
    return !!type && schemaList.liftListItem(type)(state, dispatch);
  };
  const splitItem = (state, dispatch) => {
    const type = itemType(state);
    return !!type && schemaList.splitListItem(type, type === N.task_item ? { checked: false } : undefined)(state, dispatch);
  };

  const insertBlock = (type) => (state, dispatch) => {
    const { $to } = state.selection;
    const index = $to.index(0);
    if (!state.doc.canReplaceWith(index, index, type)) return false;
    if (dispatch) {
      const tr = state.tr.replaceSelectionWith(type.create());
      dispatch(tr.scrollIntoView());
    }
    return true;
  };

  const toggleCallout = (state, dispatch) => (ancestor(state, [N.callout])
    ? liftOut(N.callout)(state, dispatch)
    : pc.wrapIn(N.callout, { kind: 'note' })(state, dispatch));

  /// The link mark around the caret (or the selection), as a range.
  const linkRange = (state) => {
    const { $from, from, to, empty } = state.selection;
    if (!empty) {
      let href = null;
      state.doc.nodesBetween(from, to, (n) => {
        const m = n.isText ? M.link.isInSet(n.marks) : null;
        if (m && href === null) href = m.attrs.href;
      });
      return { from, to, href };
    }
    const m = M.link.isInSet($from.marks());
    if (!m) return null;
    const parent = $from.parent;
    const start = $from.start();
    let lo = $from.parentOffset;
    let hi = $from.parentOffset;
    parent.forEach((child, offset) => {
      if (child.isText && m.isInSet(child.marks) && offset <= lo && offset + child.nodeSize >= hi) {
        lo = Math.min(lo, offset);
        hi = Math.max(hi, offset + child.nodeSize);
      }
    });
    return { from: start + lo, to: start + hi, href: m.attrs.href };
  };

  const setLink = (href, text) => (state, dispatch) => {
    const target = normalizeHref(href);
    if (!target) return false;
    if (dispatch) {
      const range = linkRange(state);
      const tr = state.tr;
      if (range && range.from < range.to) {
        tr.removeMark(range.from, range.to, M.link).addMark(range.from, range.to, M.link.create({ href: target }));
      } else {
        const label = text && text.trim() ? text.trim() : target;
        tr.replaceSelectionWith(schema.text(label, [M.link.create({ href: target })]), false);
      }
      dispatch(tr.scrollIntoView());
    }
    return true;
  };

  const removeLink = (state, dispatch) => {
    const range = linkRange(state);
    if (!range || range.from === range.to) return false;
    if (dispatch) dispatch(state.tr.removeMark(range.from, range.to, M.link));
    return true;
  };

  const hardBreak = (state, dispatch) => {
    if (dispatch) dispatch(state.tr.replaceSelectionWith(N.hard_break.create()).scrollIntoView());
    return true;
  };

  return {
    undo: yPm.undo,
    redo: yPm.redo,
    toggle: (name) => pc.toggleMark(mark(name)),
    isMarkActive: (state, name) => markActive(state, mark(name)),
    setSize: setValued(M.size, SIZES),
    setColor: setValued(M.color, COLORS),
    sizeOf: (state) => markValue(state, M.size),
    setBlock,
    blockKind,
    toggleList,
    listKind,
    indent,
    outdent,
    splitItem,
    insertRule: insertBlock(N.horizontal_rule),
    toggleCallout,
    linkRange,
    setLink,
    removeLink,
    hardBreak,
    inCode: (state) => state.selection.$from.parent.type.spec.code === true,
  };
}
