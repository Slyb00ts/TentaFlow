// =============================================================================
// File: lib/editor/paste.js
// Purpose: Content rules of the rich note editor that ProseMirror's schema
//          cannot state. Pasted HTML is read by the schema's own parse rules
//          (a white list: unknown tags leave only their text); before that,
//          spreadsheet and web table cells holding several blocks are joined
//          into one line with `<br>`, and anything pasted into a table cell is
//          flattened into that cell's ONE paragraph. Inline atoms (wiki links,
//          embeds, tags, mentions, footnote refs, line breaks) never carry
//          marks: the dialect writes them unformatted and y-prosemirror does
//          not store marks on elements, so a mark there would exist in one tab
//          only. Every transaction drops such marks in the range it touched.
//          Pasted plain text with markdown blocks goes to Core
//          (`InsertMarkdown`): the one markdown parser is the converter's, so
//          the blocks are exactly what the note's markdown would hold. A
//          selection it replaces travels as two Yjs relative positions with
//          the state vector the editor has seen (`pasteSelection`); Core
//          resolves them on the live room document, deletes the known
//          content between them and inserts, in one write. A refused paste
//          leaves the note as it was, and text another user added meanwhile
//          stays. The pasted blocks go between the start and the end block.
// Example: plugins.push(contentRulesPlugin(vendor, schema));
//          plugins.push(markdownPastePlugin(vendor, { editable, ready, insert }));
// =============================================================================

import { blockIndexAt } from './images.js';

// Lines that open a markdown block: heading, list item, task, quote, fence,
// table row, thematic break.
const MARKDOWN_BLOCK = /^ {0,3}(?:#{1,6}\s|[-*+]\s+\S|\d{1,9}[.)]\s+\S|>|```|~~~|\|.*\||(?:[-*_]\s*){3,}$)/m;
// Markdown larger than this is pasted as text (Core takes 1 MiB of UTF-8
// per write).
const MARKDOWN_PASTE_MAX = 1024 * 1024;
const utf8 = new TextEncoder();

/// Whether pasted plain text reads as markdown with blocks.
export function looksLikeMarkdown(text) {
  return typeof text === 'string' && text.length <= MARKDOWN_PASTE_MAX
    && MARKDOWN_BLOCK.test(text) && utf8.encode(text).length <= MARKDOWN_PASTE_MAX;
}

const CELL_ROLES = new Set(['cell', 'header_cell']);

function inCell($pos) {
  for (let d = $pos.depth; d > 0; d -= 1) {
    if (CELL_ROLES.has($pos.node(d).type.spec.tableRole)) return true;
  }
  return false;
}

/// Pasted HTML with every table cell's blocks joined by line breaks.
export function joinCellBlocks(html) {
  if (!/<t[dh][\s>]/i.test(html) || typeof DOMParser === 'undefined') return html;
  const doc = new DOMParser().parseFromString(html, 'text/html');
  for (const cell of doc.querySelectorAll('td, th')) {
    const blocks = [...cell.querySelectorAll('p, div, li, h1, h2, h3, h4, h5, h6, pre, blockquote')]
      .filter((b) => !b.querySelector('p, div, li, h1, h2, h3, h4, h5, h6, pre, blockquote'));
    if (blocks.length < 2) continue;
    const parts = [];
    for (const block of blocks) {
      if (parts.length) parts.push(doc.createElement('br'));
      parts.push(...block.childNodes);
    }
    cell.replaceChildren(...parts);
  }
  return doc.body.innerHTML;
}

/**
 * The selection of `state` (an editor bound by ySyncPlugin) as Core reads
 * it: anchor and head as encoded Yjs relative positions, and the encoded
 * state vector of what the editor has seen; null for an empty selection.
 */
export function pasteSelection(vendor, state) {
  const { selection } = state;
  if (selection.empty) return null;
  const { Y, yPm } = vendor;
  const sync = yPm.ySyncPluginKey.getState(state);
  const position = (pos) => Y.encodeRelativePosition(
    yPm.absolutePositionToRelativePosition(pos, sync.type, sync.binding.mapping),
  );
  return {
    anchor: position(selection.anchor),
    head: position(selection.head),
    seen: Y.encodeStateVector(sync.doc),
  };
}

/**
 * Plain text with markdown blocks pasted outside code and table cells goes to
 * `insert(text, index, selection)` (blocks before top-level block `index`;
 * `selection` is `pasteSelection` of the selection the paste replaces, or
 * null) while
 * `ready()` (the room takes writes); otherwise the text is pasted as text.
 * HTML from the clipboard keeps the schema's own reading.
 */
export function markdownPastePlugin(vendor, { editable, ready, insert }) {
  const { Plugin } = vendor.state;
  return new Plugin({
    props: {
      handlePaste(view, event) {
        const data = event.clipboardData;
        if (!data || !editable() || !ready() || data.types?.includes?.('text/html')) return false;
        const text = data.getData('text/plain');
        if (!looksLikeMarkdown(text)) return false;
        const { $from } = view.state.selection;
        if ($from.parent.type.spec.code || inCell($from)) return false;
        // The pasted blocks go between the start block and the end block of
        // a replaced selection: both keep their unselected content.
        insert(text, blockIndexAt(view.state, $from), pasteSelection(vendor, view.state));
        event.preventDefault();
        return true;
      },
    },
  });
}

export function contentRulesPlugin(vendor, schema) {
  const { Plugin } = vendor.state;
  const { Slice, Fragment } = vendor.model;
  const { AddMarkStep } = vendor.transform;
  const hardBreak = schema.nodes.hard_break;
  const atoms = new Set(Object.values(schema.nodes).filter((t) => t.isInline && t.isAtom && !t.isText));

  /// The slice's inline content in one line; blocks joined by hard breaks.
  const flatten = (slice) => {
    if (slice.content.childCount === 0) return slice;
    let blocks = false;
    slice.content.forEach((n) => { if (!n.isInline) blocks = true; });
    if (!blocks) return slice;
    const inline = [];
    slice.content.descendants((n) => {
      if (n.isTextblock) {
        if (inline.length && n.content.size) inline.push(hardBreak.create());
        n.forEach((child) => inline.push(child));
        return false;
      }
      return !n.isLeaf;
    });
    return new Slice(Fragment.fromArray(inline), 0, 0);
  };

  /// Ranges a transaction changed, in its final document.
  const touched = (tr) => {
    const ranges = [];
    tr.steps.forEach((step, i) => {
      const rest = tr.mapping.slice(i + 1);
      if (step instanceof AddMarkStep) {
        ranges.push([rest.map(step.from, -1), rest.map(step.to, 1)]);
        return;
      }
      step.getMap().forEach((_os, _oe, start, end) => {
        ranges.push([rest.map(start, -1), rest.map(end, 1)]);
      });
    });
    return ranges;
  };

  return new Plugin({
    props: {
      transformPastedHTML: joinCellBlocks,
      transformPasted: (slice, view) => (inCell(view.state.selection.$from) ? flatten(slice) : slice),
    },
    appendTransaction(trs, _old, state) {
      let fix = null;
      const ranges = [];
      trs.forEach((tr, j) => {
        if (!tr.docChanged) return;
        for (let [from, to] of touched(tr)) {
          for (const later of trs.slice(j + 1)) {
            from = later.mapping.map(from, -1);
            to = later.mapping.map(to, 1);
          }
          ranges.push([from, to]);
        }
      });
      for (const [from, to] of ranges) {
        const a = Math.max(0, Math.min(from, state.doc.content.size));
        const b = Math.max(a, Math.min(to, state.doc.content.size));
        state.doc.nodesBetween(a, b, (node, pos) => {
          if (atoms.has(node.type) && node.marks.length) {
            fix = fix || state.tr;
            for (const mark of node.marks) fix.removeMark(pos, pos + node.nodeSize, mark.type);
          }
          return !node.isTextblock || node.childCount > 0;
        });
      }
      return fix;
    },
  });
}
