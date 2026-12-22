// =============================================================================
// File: lib/editor/schema.js
// Purpose: ProseMirror schema of rich notes. Node and mark specs (names,
//          content, attributes, defaults) come only from the generated
//          `richdoc-schema.js` (tentaflow-richdoc, the converter's own
//          definition); this file adds the DOM mapping. `initialDocument`
//          checks a Yjs document before y-prosemirror is bound to it, because
//          the binding DELETES unknown nodes, marks and attributes from the
//          shared document (P0 K3) - a tab with an older bundle would strip
//          everybody's newer content.
// Example: const schema = buildSchema(vendor.model);
//          if (!initialDocument(vendor.Y, ydoc, schema).doc) openReadOnly();
// =============================================================================

import {
  RICHDOC_NODES, RICHDOC_MARKS, RICHDOC_SIZES, RICHDOC_COLORS, RICHDOC_CALLOUT_KINDS,
  RICHDOC_SCHEMA_VERSION,
} from '/js/generated/richdoc-schema.js';

const SIZES = new Set(RICHDOC_SIZES);
const COLORS = new Set(RICHDOC_COLORS);
const CALLOUT_KINDS = new Set(RICHDOC_CALLOUT_KINDS);

// Link targets resolve against this base, never against the page: a relative
// target stays relative, and the scheme the browser would act on is the one
// the URL parser reads, not the one a pattern guessed.
const LINK_BASE = 'https://note.invalid/';
const LINK_SCHEMES = new Set(['http:', 'https:', 'mailto:']);
// The URL parser strips ASCII tab/newline anywhere and C0 controls and spaces
// at the ends, so `java\tscript:` reads as `javascript:`; such a value is
// never a link.
const UNSAFE_LINK_CHARS = /[\u0000-\u0020\u007f-\u00a0\u1680\u2000-\u200f\u2028-\u202f\u205f\u3000\ufeff]/;

// A file id is resolved inside the open document, never by URL navigation.
export function attachmentId(src) {
  return typeof src === 'string' ? /^att:([A-Za-z0-9_-]{1,128})$/.exec(src)?.[1] ?? null : null;
}

/// The link target as written when the URL parser reads it as web, mail or a
/// relative target of the note; null for anything else (javascript:, data:,
/// a control character or a space anywhere). Every way a link enters the
/// editor (paste, typing, a remote Yjs change rendered by `toDOM`) passes
/// through here.
export function safeHref(href) {
  if (typeof href !== 'string' || !href || UNSAFE_LINK_CHARS.test(href)) return null;
  let url;
  try {
    url = new URL(href, LINK_BASE);
  } catch {
    return null;
  }
  return LINK_SCHEMES.has(url.protocol) ? href : null;
}

const cellAttrs = (node) => {
  const attrs = {};
  if (node.attrs.colspan !== 1) attrs.colspan = String(node.attrs.colspan);
  if (node.attrs.rowspan !== 1) attrs.rowspan = String(node.attrs.rowspan);
  if (node.attrs.align) attrs.style = `text-align:${node.attrs.align}`;
  if (Array.isArray(node.attrs.colwidth)) attrs['data-colwidth'] = node.attrs.colwidth.join(',');
  return attrs;
};

const parseCell = (dom) => {
  const colwidth = dom.getAttribute('data-colwidth');
  const widths = colwidth ? colwidth.split(',').map((w) => Number.parseInt(w, 10)) : null;
  const align = dom.style.textAlign;
  return {
    colspan: Number.parseInt(dom.getAttribute('colspan') || '1', 10) || 1,
    rowspan: Number.parseInt(dom.getAttribute('rowspan') || '1', 10) || 1,
    colwidth: widths && widths.every((w) => Number.isFinite(w)) ? widths : null,
    align: align === 'left' || align === 'center' || align === 'right' ? align : null,
  };
};

const inlineAtom = (cls, text, attrs = {}) => ['span', { class: `tf-rich-editor__${cls}`, ...attrs }, text];

const targetAttrs = (n) => ({
  'data-target': n.attrs.target,
  'data-anchor': n.attrs.anchor,
  'data-label': n.attrs.label,
});

const parseTarget = (dom) => ({
  target: dom.getAttribute('data-target'),
  anchor: dom.getAttribute('data-anchor') || null,
  label: dom.getAttribute('data-label') || null,
});

const positiveInt = (value) => {
  const n = Number.parseInt(value || '', 10);
  return Number.isSafeInteger(n) && n > 0 ? n : null;
};

// DOM mapping per node name. A node without an entry here fails buildSchema,
// so a new converter node cannot slip in without a rendering.
const NODE_DOM = {
  doc: {},
  text: {},
  paragraph: { toDOM: () => ['p', 0], parseDOM: [{ tag: 'p' }] },
  heading: {
    toDOM: (n) => [`h${Math.min(Math.max(n.attrs.level, 1), 6)}`, 0],
    parseDOM: [1, 2, 3, 4, 5, 6].map((level) => ({ tag: `h${level}`, attrs: { level: Math.min(level, 3) } })),
  },
  blockquote: { toDOM: () => ['blockquote', 0], parseDOM: [{ tag: 'blockquote' }] },
  callout: {
    toDOM: (n) => ['div', { class: 'tf-rich-editor__callout', 'data-kind': n.attrs.kind }, 0],
    parseDOM: [{
      tag: 'div.tf-rich-editor__callout',
      getAttrs: (dom) => ({ kind: CALLOUT_KINDS.has(dom.getAttribute('data-kind')) ? dom.getAttribute('data-kind') : 'note' }),
    }],
  },
  code_block: {
    toDOM: (n) => ['pre', { 'data-language': n.attrs.language || null }, ['code', 0]],
    parseDOM: [{
      tag: 'pre',
      preserveWhitespace: 'full',
      getAttrs: (dom) => ({ language: dom.getAttribute('data-language') || '' }),
    }],
  },
  horizontal_rule: { toDOM: () => ['hr'], parseDOM: [{ tag: 'hr' }] },
  bullet_list: { toDOM: () => ['ul', 0], parseDOM: [{ tag: 'ul:not([data-type])' }] },
  ordered_list: {
    toDOM: (n) => ['ol', n.attrs.order === 1 ? {} : { start: String(n.attrs.order) }, 0],
    parseDOM: [{ tag: 'ol', getAttrs: (dom) => ({ order: Number.parseInt(dom.getAttribute('start') || '1', 10) || 1 }) }],
  },
  list_item: { toDOM: () => ['li', 0], parseDOM: [{ tag: 'li:not([data-checked])' }] },
  task_list: {
    toDOM: () => ['ul', { 'data-type': 'task_list', class: 'tf-rich-editor__tasks' }, 0],
    parseDOM: [{ tag: 'ul[data-type="task_list"]', priority: 60 }],
  },
  task_item: {
    toDOM: (n) => ['li', { 'data-checked': String(n.attrs.checked) }, 0],
    parseDOM: [{ tag: 'li[data-checked]', getAttrs: (dom) => ({ checked: dom.getAttribute('data-checked') === 'true' }) }],
  },
  table: { toDOM: () => ['table', ['tbody', 0]], parseDOM: [{ tag: 'table' }] },
  table_row: { toDOM: () => ['tr', 0], parseDOM: [{ tag: 'tr' }] },
  table_cell: { toDOM: (n) => ['td', cellAttrs(n), 0], parseDOM: [{ tag: 'td', getAttrs: parseCell }] },
  table_header: { toDOM: (n) => ['th', cellAttrs(n), 0], parseDOM: [{ tag: 'th', getAttrs: parseCell }] },
  // Images load through Core (attachments) - never from the address itself.
  // The editor draws them with the node view of images.js; this mapping is
  // the clipboard form. Pasted HTML gives an image only for a web address,
  // which the editor shows as a placeholder (no request leaves the page).
  // The caption is the `title` attribute, written as a figcaption.
  image: {
    toDOM: (n) => ['figure', {
      class: 'tf-rich-editor__image',
      'data-src': n.attrs.src,
      'data-width': n.attrs.width == null ? null : String(n.attrs.width),
    }, ['span', { class: 'tf-rich-editor__image-alt' }, n.attrs.alt || ''],
    ...(n.attrs.title ? [['figcaption', n.attrs.title]] : [])],
    parseDOM: [
      {
        tag: 'figure.tf-rich-editor__image[data-src]',
        getAttrs: (dom) => ({
          src: dom.getAttribute('data-src'),
          alt: dom.querySelector(':scope > .tf-rich-editor__image-alt')?.textContent || '',
          title: dom.querySelector(':scope > figcaption')?.textContent || null,
          width: positiveInt(dom.getAttribute('data-width')),
        }),
      },
      {
        tag: 'img[src]',
        getAttrs: (dom) => {
          const src = dom.getAttribute('src') || '';
          return /^https?:\/\//i.test(src)
            ? { src, alt: dom.getAttribute('alt') || '', title: dom.getAttribute('title') || null, width: null }
            : false;
        },
      },
    ],
  },
  footnote_definition: {
    toDOM: (n) => ['div', { class: 'tf-rich-editor__footnote', 'data-label': n.attrs.label }, 0],
    parseDOM: [{
      tag: 'div.tf-rich-editor__footnote[data-label]',
      getAttrs: (dom) => ({ label: dom.getAttribute('data-label') }),
    }],
  },
  raw_block: {
    toDOM: () => ['pre', { class: 'tf-rich-editor__raw' }, ['code', 0]],
    parseDOM: [{ tag: 'pre.tf-rich-editor__raw', preserveWhitespace: 'full', priority: 60 }],
  },
  hard_break: { toDOM: () => ['br'], parseDOM: [{ tag: 'br' }] },
  wiki_link: {
    toDOM: (n) => inlineAtom('wikilink', n.attrs.label || n.attrs.target, targetAttrs(n)),
    parseDOM: [{ tag: 'span.tf-rich-editor__wikilink[data-target]', getAttrs: parseTarget }],
  },
  embed: {
    toDOM: (n) => inlineAtom('embed', n.attrs.label || n.attrs.target, targetAttrs(n)),
    parseDOM: [{ tag: 'span.tf-rich-editor__embed[data-target]', getAttrs: parseTarget }],
  },
  tag: {
    toDOM: (n) => inlineAtom('tag', `#${n.attrs.name}`, { 'data-name': n.attrs.name }),
    parseDOM: [{ tag: 'span.tf-rich-editor__tag[data-name]', getAttrs: (dom) => ({ name: dom.getAttribute('data-name') }) }],
  },
  mention: {
    toDOM: (n) => inlineAtom('mention', `@${n.attrs.name}`, { 'data-name': n.attrs.name }),
    parseDOM: [{ tag: 'span.tf-rich-editor__mention[data-name]', getAttrs: (dom) => ({ name: dom.getAttribute('data-name') }) }],
  },
  footnote_ref: {
    toDOM: (n) => ['sup', { class: 'tf-rich-editor__footnote-ref', 'data-label': n.attrs.label }, n.attrs.label],
    parseDOM: [{ tag: 'sup.tf-rich-editor__footnote-ref[data-label]', getAttrs: (dom) => ({ label: dom.getAttribute('data-label') }) }],
  },
};

const MARK_DOM = {
  link: {
    toDOM: (m) => {
      const fileId = attachmentId(m.attrs.href);
      const attrs = fileId
        ? { 'data-attachment': fileId, role: 'link', tabindex: 0 }
        : { href: safeHref(m.attrs.href), rel: 'noopener noreferrer' };
      return ['a', { ...attrs, title: m.attrs.title }, 0];
    },
    parseDOM: [{
      tag: 'a[data-attachment]:not([href])',
      getAttrs: (dom) => {
        const href = `att:${dom.getAttribute('data-attachment')}`;
        return attachmentId(href) ? { href, title: dom.getAttribute('title') || null } : false;
      },
    }, {
      tag: 'a[href]',
      getAttrs: (dom) => {
        const href = safeHref(dom.getAttribute('href'));
        return href ? { href, title: dom.getAttribute('title') || null } : false;
      },
    }],
  },
  underline: { toDOM: () => ['u', 0], parseDOM: [{ tag: 'u' }] },
  size: {
    toDOM: (m) => ['span', { 'data-size': m.attrs.value }, 0],
    parseDOM: [{ tag: 'span[data-size]', getAttrs: (dom) => (SIZES.has(dom.getAttribute('data-size')) ? { value: dom.getAttribute('data-size') } : false) }],
  },
  color: {
    toDOM: (m) => ['span', { 'data-color': m.attrs.value }, 0],
    parseDOM: [{ tag: 'span[data-color]', getAttrs: (dom) => (COLORS.has(dom.getAttribute('data-color')) ? { value: dom.getAttribute('data-color') } : false) }],
  },
  strong: { toDOM: () => ['strong', 0], parseDOM: [{ tag: 'strong' }, { tag: 'b' }] },
  em: { toDOM: () => ['em', 0], parseDOM: [{ tag: 'em' }, { tag: 'i' }] },
  strike: { toDOM: () => ['s', 0], parseDOM: [{ tag: 's' }, { tag: 'del' }] },
  highlight: { toDOM: () => ['mark', 0], parseDOM: [{ tag: 'mark' }] },
  code: { toDOM: () => ['code', 0], parseDOM: [{ tag: 'code' }] },
};

function withDom(spec, dom, kind) {
  if (!dom) throw new Error(`richdoc ${kind} '${spec.name}' has no DOM mapping in lib/editor/schema.js`);
  const { name, ...rest } = spec;
  return [name, { ...rest, ...dom }];
}

let _schema = null;

/// The ProseMirror schema (one instance per page).
export function buildSchema(model) {
  if (_schema) return _schema;
  const nodes = Object.fromEntries(RICHDOC_NODES.map((n) => withDom(n, NODE_DOM[n.name], 'node')));
  const marks = Object.fromEntries(RICHDOC_MARKS.map((m) => withDom(m, MARK_DOM[m.name], 'mark')));
  _schema = new model.Schema({ nodes, marks });
  return _schema;
}

const NODE_ATTRS = new Map(RICHDOC_NODES.map((n) => [n.name, new Set(Object.keys(n.attrs || {}))]));
const MARK_ATTRS = new Map(RICHDOC_MARKS.map((m) => [m.name, new Set(Object.keys(m.attrs || {}))]));

/// y-prosemirror stores overlapping marks of one type as `name--<hash>`.
const markName = (key) => key.replace(/--[a-zA-Z0-9+/=]{8}$/, '');

function readText(Y, schema, ytext, children, offset) {
  // A single visible ContentString cannot contain marks or embeds. Most
  // paragraphs need no delta, attribute map or formatted runs on open.
  const items = Y.getTypeChildren(ytext);
  if (items.length === 1 && !items[0].deleted && items[0].content instanceof Y.ContentString) {
    const text = items[0].content.str;
    if (text) children[offset++] = schema.text(text);
    return offset;
  }
  for (const op of ytext.toDelta()) {
    if (typeof op.insert !== 'string') return 'embedded content in text';
    const marks = op.attributes && [];
    for (const key in op.attributes) {
      const value = op.attributes[key];
      const name = markName(key);
      const allowed = MARK_ATTRS.get(name);
      if (!allowed) return `mark ${name}`;
      if (value && typeof value === 'object') {
        for (const attr of Object.keys(value)) if (!allowed.has(attr)) return `mark attribute ${name}.${attr}`;
      }
      marks.push(schema.mark(name, value));
    }
    children[offset++] = schema.text(op.insert, marks);
  }
  return offset;
}

function readChildren(Y, schema, parent, mapping) {
  // Avoid a temporary array and spare capacity for every paragraph and
  // list item. One Y.XmlText can supply zero or several marked spans.
  const children = new Array(parent.length);
  let seen = 0;
  let size = 0;
  for (let child = parent.firstChild; child; child = child.nextSibling) {
    seen++;
    if (child instanceof Y.XmlText) {
      size = readText(Y, schema, child, children, size);
      if (typeof size === 'string') return size;
      continue;
    }
    if (!(child instanceof Y.XmlElement)) return 'unknown child type';
    const name = child.nodeName;
    const allowed = NODE_ATTRS.get(name);
    if (!allowed || name === 'doc' || name === 'text') return `node ${name}`;
    const attrs = child.getAttributes();
    for (const attr in attrs) if (!allowed.has(attr)) return `attribute ${name}.${attr}`;
    const content = readChildren(Y, schema, child, mapping);
    if (typeof content === 'string') return content;
    const node = schema.node(name, allowed.size ? attrs : null, content);
    mapping.set(child, node);
    children[size++] = node;
  }
  // A non-XML value in the sequence has no nextSibling.
  if (seen !== parent.length) return 'unknown child type';
  children.length = size;
  return children;
}

/// Build the initial tree and the element mapping ySyncPlugin needs in the
/// same pass that checks the schema. No binding may see a partial result:
/// y-prosemirror removes unrecognized content from the shared document.
export function initialDocument(Y, ydoc, schema) {
  const version = ydoc.getMap('meta').get('schema');
  if (typeof version === 'number' && version > RICHDOC_SCHEMA_VERSION) return { problem: `schema ${version}` };
  const body = ydoc.getXmlFragment('body');
  const mapping = new Map();
  try {
    const children = readChildren(Y, schema, body, mapping);
    if (typeof children === 'string') return { problem: children };
    const doc = children.length ? schema.node('doc', null, children) : schema.topNodeType.createAndFill();
    return { doc, mapping, body };
  } catch (error) {
    if (error instanceof RangeError) return { problem: 'invalid document structure' };
    throw error;
  }
}

/// Plain text of the body, block per line - the read-only view of a document
/// this page cannot bind.
export function plainTextOf(Y, ydoc) {
  const lines = [];
  const walk = (node) => {
    for (const child of node.toArray()) {
      if (child instanceof Y.XmlText) {
        const text = child.toDelta().map((op) => (typeof op.insert === 'string' ? op.insert : '')).join('');
        if (text) lines.push(text);
      } else if (child instanceof Y.XmlElement) {
        walk(child);
      }
    }
  };
  walk(ydoc.getXmlFragment('body'));
  return lines.join('\n');
}
