// =============================================================================
// File: lib/editor/version-diff.js
// Purpose: Comparison of two ProseMirror documents of a note (N08): an older
//          version and the current text. Top-level blocks are aligned by the
//          longest common subsequence; unmatched neighbours of the same type
//          become one changed block, compared again inside (list items and
//          table rows by LCS, cells by position) down to words of a text
//          block, where formatting marks are part of a word's identity. Every
//          row comes out three times, so the view can switch layouts without
//          a new diff: the old side (removals marked `<del>`), the new side
//          (additions marked `<ins>`) and both in one text. Whole blocks
//          added or removed carry `tf-version-diff__add` / `__del`. With
//          `attributeWords` an addition wears the colour of the person who
//          wrote it (`--tf-version-ins`), and the result names them.
// Example: const authors = attributeWords(liveDoc, newerVersions);
//          const diff = diffDocuments(versionDoc, liveDoc, { DOMSerializer, document, authors });
//          for (const row of diff.rows) pane.append(row.uni);  // diff.stats.ins
// =============================================================================

// Past this many cells of the LCS table the middle of a sequence is shown as
// removed and added whole (a pasted book against an empty note), instead of
// stalling the page.
const LCS_MAX_CELLS = 4_000_000;
// A word with the whitespace before it, or trailing whitespace alone.
const WORD = /\s*\S+|\s+/g;
// Blocks never compared inside: shown as removed and added.
const WHOLE_ONLY = new Set(['image', 'horizontal_rule']);
const LISTS = new Set(['bullet_list', 'ordered_list', 'task_list']);

/// Edit script from key list `a` to key list `b`: `{t: 'eq'|'del'|'ins', i?, j?}`
/// in document order, `i` indexing `a` and `j` indexing `b`.
function editScript(a, b) {
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start += 1;
  let end = 0;
  while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end += 1;
  const ops = [];
  for (let k = 0; k < start; k += 1) ops.push({ t: 'eq', i: k, j: k });
  const n = a.length - start - end;
  const m = b.length - start - end;
  if (n * m > LCS_MAX_CELLS) {
    for (let i = 0; i < n; i += 1) ops.push({ t: 'del', i: start + i });
    for (let j = 0; j < m; j += 1) ops.push({ t: 'ins', j: start + j });
  } else {
    const w = m + 1;
    const L = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i -= 1) {
      for (let j = m - 1; j >= 0; j -= 1) {
        L[i * w + j] = a[start + i] === b[start + j] ? L[(i + 1) * w + j + 1] + 1 : Math.max(L[(i + 1) * w + j], L[i * w + j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (a[start + i] === b[start + j]) {
        ops.push({ t: 'eq', i: start + i, j: start + j });
        i += 1;
        j += 1;
      } else if (L[(i + 1) * w + j] >= L[i * w + j + 1]) {
        ops.push({ t: 'del', i: start + i });
        i += 1;
      } else {
        ops.push({ t: 'ins', j: start + j });
        j += 1;
      }
    }
    for (; i < n; i += 1) ops.push({ t: 'del', i: start + i });
    for (; j < m; j += 1) ops.push({ t: 'ins', j: start + j });
  }
  for (let k = end; k > 0; k -= 1) ops.push({ t: 'eq', i: a.length - k, j: b.length - k });
  return ops;
}

const keyOf = (node) => JSON.stringify(node.toJSON());
// A word is the same word whatever space stands before it: the first word
// of a block has none, and deleting the words before it must not make it new.
const wordKey = (text) => text.trimStart() || text;

/// The token the combined text shows for a kept word: the new one, unless
/// removed words stand right before it and only the old one keeps the space
/// that separates it from them.
function keptInText(a, b, prev) {
  return prev === 'del' && !/^\s/.test(b.text ?? ' ') && /^\s/.test(a.text ?? '') ? a : b;
}

/// Kind of a top-level block, for the summary and the label of a whole one.
function blockKind(node) {
  const name = node.type.name;
  if (name === 'paragraph') return 'text';
  if (name === 'heading') return 'heading';
  if (LISTS.has(name)) return 'list';
  if (name === 'table') return 'table';
  if (name === 'image') return 'image';
  return 'other';
}

class Differ {
  constructor({ DOMSerializer, document, authors = null }) {
    this.DOMSerializer = DOMSerializer;
    this.document = document;
    this.serializer = null;
    this.stats = { ins: 0, del: 0, blocks: 0, tables: 0, images: 0 };
    // Text block of the newer document -> the author of each of its tokens.
    this.authors = authors;
    // Authors of what the comparison shows as added, and whether some of
    // it has none it can be put down to.
    this.wrote = new Set();
    this.unattributed = false;
  }

  /// The one author of everything in `node`, null when it has several or
  /// none known, undefined when it holds nothing to write (an empty block).
  authorOf(node) {
    if (!this.authors) return null;
    let found;
    const visit = (block) => {
      for (const author of this.authors.get(block) ?? [null]) {
        if (found === undefined) found = author;
        else if (found !== author) found = null;
      }
    };
    if (node.isTextblock || node.isLeaf) visit(node);
    else node.descendants((child) => {
      if (!child.isTextblock && !child.isLeaf) return true;
      visit(child);
      return false;
    });
    return found;
  }

  /// Records who the added `author` (null: unknown) is, for the legend.
  added(author) {
    if (author) this.wrote.add(author);
    else this.unattributed = true;
  }

  render(node) {
    if (!this.serializer) this.serializer = this.DOMSerializer.fromSchema(node.type.schema);
    return this.serializer.serializeNode(node, { document: this.document });
  }

  /// The element of `node` without its content, and where content goes.
  shell(node) {
    const { dom, contentDOM } = this.DOMSerializer.renderSpec(this.document, node.type.spec.toDOM(node));
    return { dom, content: contentDOM ?? dom };
  }

  whole(node, side) {
    const dom = this.render(node);
    if (dom.nodeType === 1) dom.classList.add(side === 'add' ? 'tf-version-diff__add' : 'tf-version-diff__del');
    if (side === 'add') {
      const author = this.authorOf(node);
      if (author !== undefined) this.added(author);
      if (author && dom.nodeType === 1) dom.style.setProperty('--tf-version-ins', author.color);
    }
    this.stats[side === 'add' ? 'ins' : 'del'] += node.textContent.length || 1;
    return dom;
  }

  /// Same-type nodes compared inside: `{old, neu, uni}` elements.
  node(a, b) {
    if (a.isTextblock) return this.inline(a, b);
    const old = this.shell(a);
    const neu = this.shell(b);
    const uni = this.shell(b);
    if (a.type.name === 'table_row') {
      a.forEach((cell, _, k) => {
        const d = this.node(cell, b.child(k));
        old.content.append(d.old);
        neu.content.append(d.neu);
        uni.content.append(d.uni);
      });
    } else {
      for (const row of this.children(a, b)) {
        if (row.old) old.content.append(row.old);
        if (row.neu) neu.content.append(row.neu);
        uni.content.append(row.uni);
      }
    }
    return { old: old.dom, neu: neu.dom, uni: uni.dom };
  }

  /// Children of `a` and `b` aligned: rows of `{type, a?, b?, old?, neu?, uni}`.
  children(a, b) {
    const as = [];
    const bs = [];
    a.forEach((c) => as.push(c));
    b.forEach((c) => bs.push(c));
    const rows = [];
    let removed = [];
    let added = [];
    // Within a gap, removed and added blocks of the same shape pair up in
    // order (an LCS over shapes), the rest stay removed or added whole.
    const shape = (node, side, k) => (WHOLE_ONLY.has(node.type.name)
      ? `${side}${k}`
      : `${node.type.name}${node.type.name === 'table_row' ? `:${node.childCount}` : ''}`);
    const flush = () => {
      const ops = editScript(removed.map((x, k) => shape(x, 'a', k)), added.map((y, k) => shape(y, 'b', k)));
      for (const op of ops) {
        if (op.t === 'eq') {
          const x = removed[op.i];
          const y = added[op.j];
          rows.push({ type: 'mod', a: x, b: y, ...this.node(x, y) });
        } else if (op.t === 'del') {
          const x = removed[op.i];
          const dom = this.whole(x, 'del');
          rows.push({ type: 'del', a: x, old: dom, neu: null, uni: dom.cloneNode(true) });
        } else {
          const y = added[op.j];
          const dom = this.whole(y, 'add');
          rows.push({ type: 'add', b: y, old: null, neu: dom, uni: dom.cloneNode(true) });
        }
      }
      removed = [];
      added = [];
    };
    for (const op of editScript(as.map(keyOf), bs.map(keyOf))) {
      if (op.t === 'del') removed.push(as[op.i]);
      else if (op.t === 'ins') added.push(bs[op.j]);
      else {
        flush();
        rows.push({ type: 'same', a: as[op.i], b: bs[op.j], old: this.render(as[op.i]), neu: this.render(bs[op.j]), uni: this.render(bs[op.j]) });
      }
    }
    flush();
    return rows;
  }

  /// Words of a text block, each with its marks; an inline node is one token.
  tokens(node) {
    const out = [];
    const authors = this.authors?.get(node);
    node.forEach((child) => {
      const marks = child.marks;
      const markKey = JSON.stringify(marks.map((m) => m.toJSON()));
      if (child.isText) {
        for (const text of child.text.match(WORD) ?? []) out.push({ text, marks, key: `${markKey}\u0001${wordKey(text)}` });
      } else {
        out.push({ atom: child, marks, key: `${markKey}\u0002${keyOf(child)}` });
      }
    });
    if (authors) out.forEach((token, k) => { token.author = authors[k] ?? null; });
    return out;
  }

  inline(a, b) {
    const old = new Writer(this, this.shell(a));
    const neu = new Writer(this, this.shell(b));
    const uni = new Writer(this, this.shell(b));
    this.words(this.tokens(a), this.tokens(b), old, neu, uni);
    return { old: old.root, neu: neu.root, uni: uni.root };
  }

  /// Writes the word comparison of `ta` with `tb` into the three writers.
  words(ta, tb, old, neu, uni) {
    let prev = null;
    for (const op of editScript(ta.map((x) => x.key), tb.map((x) => x.key))) {
      if (op.t === 'eq') {
        const x = ta[op.i];
        const y = tb[op.j];
        const wsA = leadingSpace(x);
        const wsB = leadingSpace(y);
        // Next to removed or added words the space before a kept word moves
        // with them; elsewhere a different space is the change itself
        // (`a b` to `a  b`), which an equal word key would otherwise hide.
        if (wsA !== wsB && prev !== 'del' && prev !== 'ins') {
          if (wsA) {
            this.stats.del += wsA.length;
            old.put(spaceOf(x, wsA), 'del');
            uni.put(spaceOf(x, wsA), 'del');
          }
          if (wsB) {
            this.stats.ins += wsB.length;
            this.added(y.author ?? null);
            neu.put(spaceOf(y, wsB), 'ins');
            uni.put(spaceOf(y, wsB), 'ins');
          }
          old.put(wordOf(x, wsA), null);
          neu.put(wordOf(y, wsB), null);
          uni.put(wordOf(y, wsB), null);
        } else {
          old.put(x, null);
          neu.put(y, null);
          uni.put(keptInText(x, y, prev), null);
        }
      } else if (op.t === 'del') {
        this.stats.del += tokenSize(ta[op.i]);
        old.put(ta[op.i], 'del');
        uni.put(ta[op.i], 'del');
      } else {
        this.stats.ins += tokenSize(tb[op.j]);
        this.added(tb[op.j].author ?? null);
        neu.put(tb[op.j], 'ins');
        uni.put(tb[op.j], 'ins');
      }
      prev = op.t;
    }
  }
}

const tokenSize = (token) => (token.atom ? 1 : token.text.trim().length || token.text.length);
const leadingSpace = (token) => (token.atom ? '' : /^\s*/.exec(token.text)[0]);
const spaceOf = (token, ws) => ({ text: ws, marks: token.marks, author: token.author ?? null });
const wordOf = (token, ws) => (token.atom ? token : { ...token, text: token.text.slice(ws.length) });

/// Writes tokens into a block element: formatting marks are opened and
/// closed as the tokens need them, and a run of added or removed words
/// sits in one `<ins>` / `<del>` inside the innermost mark. The whitespace
/// before a run stays outside it, so a wrapped line never ends in a stub.
class Writer {
  constructor(differ, { dom, content }) {
    this.differ = differ;
    this.root = dom;
    this.base = content;
    // Open marks: [{ mark, content }], outermost first.
    this.stack = [];
    this.run = null;
  }

  parent() {
    return this.stack.length ? this.stack[this.stack.length - 1].content : this.base;
  }

  openMarks(marks) {
    let keep = 0;
    while (keep < this.stack.length && keep < marks.length && this.stack[keep].mark.eq(marks[keep])) keep += 1;
    if (keep < this.stack.length) {
      this.stack.length = keep;
      this.run = null;
    }
    for (let k = keep; k < marks.length; k += 1) {
      const mark = marks[k];
      const { dom, contentDOM } = this.differ.DOMSerializer.renderSpec(this.differ.document, mark.type.spec.toDOM(mark, true));
      this.parent().append(dom);
      this.stack.push({ mark, content: contentDOM ?? dom });
      this.run = null;
    }
  }

  put(token, op) {
    this.openMarks(token.marks);
    const parent = this.parent();
    const content = token.atom ? this.differ.render(token.atom) : this.differ.document.createTextNode(token.text);
    if (!op) {
      parent.append(content);
      this.run = null;
      return;
    }
    const author = op === 'ins' ? token.author ?? null : null;
    if (this.run && this.run.op === op && this.run.author === author && parent.lastChild === this.run.el) {
      this.run.el.append(content);
      return;
    }
    // A run of only whitespace is the change itself: it stays inside the
    // element, marked so the spaces are not collapsed away.
    const space = !token.atom && !/\S/.test(token.text);
    if (!token.atom && !space) {
      const ws = /^\s*/.exec(token.text)[0];
      if (ws) parent.append(this.differ.document.createTextNode(ws));
      content.data = token.text.slice(ws.length);
    }
    const el = this.differ.document.createElement(op);
    if (space) el.className = 'tf-version-diff__ws';
    if (author) el.style.setProperty('--tf-version-ins', author.color);
    el.append(content);
    parent.append(el);
    this.run = { op, el, author };
  }
}

/// Rows of the comparison of `oldDoc` with `newDoc` (top-level blocks):
/// `{type: 'same'|'mod'|'add'|'del', kind, old, neu, uni}`, with `old` /
/// `neu` null where that side has nothing; and the totals: characters
/// added and removed, changed text blocks, tables and images.
export function diffDocuments(oldDoc, newDoc, { DOMSerializer, document, authors = null }) {
  const differ = new Differ({ DOMSerializer, document, authors });
  const rows = differ.children(oldDoc, newDoc).map((row) => {
    const kind = blockKind(row.b ?? row.a);
    if (row.type !== 'same') {
      if (kind === 'table') differ.stats.tables += 1;
      else if (kind === 'image') differ.stats.images += 1;
      else differ.stats.blocks += 1;
    }
    return { type: row.type, kind, old: row.old, neu: row.neu, uni: row.uni };
  });
  return { rows, stats: differ.stats, wrote: [...differ.wrote], unattributed: differ.unattributed };
}

/// Text blocks and leaf blocks (an image, a rule) of `doc` in order, each
/// with the keys of its tokens; a leaf block is one token.
function blockTokens(differ, doc) {
  const blocks = [];
  doc.descendants((node) => {
    if (node.isTextblock) blocks.push({ node, keys: differ.tokens(node).map((x) => x.key) });
    else if (node.isLeaf) blocks.push({ node, keys: [`\u0004${keyOf(node)}`] });
    else return true;
    return false;
  });
  return blocks;
}

/// Who wrote each word of `liveDoc`: `versions` are the versions after the
/// compared one, oldest first, `{doc, author}` with the version's one author
/// (null when it has several). A word is put down to the first of them that
/// already holds it, aligned word by word over the whole document; a word
/// none of them holds (typed after the newest) has no author. Answers a map
/// of each text or leaf block of `liveDoc` to the author of each of its tokens, for
/// `diffDocuments({authors})`.
export function attributeWords(liveDoc, versions) {
  const differ = new Differ({ DOMSerializer: null, document: null });
  const live = blockTokens(differ, liveDoc);
  // A block boundary is a token too, so words never align across blocks.
  const flat = (blocks) => blocks.flatMap((b) => ['\u0003', ...b.keys]);
  const liveKeys = flat(live);
  const owner = new Array(liveKeys.length).fill(undefined);
  for (const { doc, author } of versions) {
    for (const op of editScript(flat(blockTokens(differ, doc)), liveKeys)) {
      if (op.t === 'eq' && owner[op.j] === undefined) owner[op.j] = author;
    }
  }
  const out = new Map();
  let at = 0;
  for (const block of live) {
    at += 1;
    out.set(block.node, block.keys.map((_, k) => owner[at + k] ?? null));
    at += block.keys.length;
  }
  return out;
}

/// Word comparison of two plain texts (a title) into three copies of
/// element `tag`; `changed` tells whether they differ.
export function diffText(oldText, newText, tag, document) {
  const differ = new Differ({ DOMSerializer: null, document });
  const tokens = (text) => (text.match(WORD) ?? []).map((t) => ({ text: t, marks: [], key: wordKey(t) }));
  const ta = tokens(oldText);
  const tb = tokens(newText);
  const shell = () => {
    const dom = document.createElement(tag);
    return { dom, content: dom };
  };
  const old = new Writer(differ, shell());
  const neu = new Writer(differ, shell());
  const uni = new Writer(differ, shell());
  differ.words(ta, tb, old, neu, uni);
  return { old: old.root, neu: neu.root, uni: uni.root, changed: oldText !== newText };
}
