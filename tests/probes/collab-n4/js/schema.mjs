// =============================================================================
// Plik: tests/probes/collab-n4/js/schema.mjs
// Opis: Schemat ProseMirror sondy P0 (zbliżony do planowanego richdoc) i kanoniczny
//       zrzut dokumentu Yjs w tym samym formacie co `collab-n4-probe dump`.
// =============================================================================
import { Schema } from 'prosemirror-model';
import { tableNodes } from 'prosemirror-tables';
import * as Y from 'yjs';

const tn = tableNodes({
  tableGroup: 'block',
  cellContent: 'paragraph+',
  cellAttributes: {
    align: {
      default: null,
      getFromDOM: (dom) => dom.style.textAlign || null,
      setDOMAttr: (v, attrs) => { if (v) attrs.style = (attrs.style || '') + `text-align:${v};`; },
    },
  },
});

export const schema = new Schema({
  nodes: {
    doc: { content: 'block+' },
    paragraph: { group: 'block', content: 'inline*', toDOM: () => ['p', 0], parseDOM: [{ tag: 'p' }] },
    heading: {
      group: 'block', content: 'inline*', attrs: { level: { default: 1 } },
      toDOM: (n) => ['h' + n.attrs.level, 0],
      parseDOM: [1, 2, 3].map((l) => ({ tag: 'h' + l, attrs: { level: l } })),
    },
    blockquote: { group: 'block', content: 'block+', toDOM: () => ['blockquote', 0], parseDOM: [{ tag: 'blockquote' }] },
    code_block: {
      group: 'block', content: 'text*', marks: '', code: true, attrs: { language: { default: '' } },
      toDOM: () => ['pre', ['code', 0]], parseDOM: [{ tag: 'pre', preserveWhitespace: 'full' }],
    },
    horizontal_rule: { group: 'block', toDOM: () => ['hr'], parseDOM: [{ tag: 'hr' }] },
    bullet_list: { group: 'block', content: 'list_item+', toDOM: () => ['ul', 0], parseDOM: [{ tag: 'ul' }] },
    ordered_list: {
      group: 'block', content: 'list_item+', attrs: { order: { default: 1 } },
      toDOM: () => ['ol', 0], parseDOM: [{ tag: 'ol' }],
    },
    list_item: { content: 'paragraph block*', defining: true, toDOM: () => ['li', 0], parseDOM: [{ tag: 'li' }] },
    task_list: { group: 'block', content: 'task_item+', toDOM: () => ['ul', { class: 'tasks' }, 0] },
    task_item: {
      content: 'paragraph block*', attrs: { checked: { default: false } }, defining: true,
      toDOM: (n) => ['li', { 'data-checked': String(n.attrs.checked) }, 0],
    },
    image: {
      group: 'block', atom: true,
      attrs: { src: {}, alt: { default: '' }, title: { default: null }, width: { default: null } },
      toDOM: (n) => ['figure', { 'data-src': n.attrs.src }, n.attrs.alt],
    },
    hard_break: { inline: true, group: 'inline', selectable: false, toDOM: () => ['br'], parseDOM: [{ tag: 'br' }] },
    text: { group: 'inline' },
    ...tn,
  },
  marks: {
    strong: { toDOM: () => ['strong', 0], parseDOM: [{ tag: 'strong' }, { tag: 'b' }] },
    em: { toDOM: () => ['em', 0], parseDOM: [{ tag: 'em' }, { tag: 'i' }] },
    underline: { toDOM: () => ['u', 0] },
    strike: { toDOM: () => ['s', 0] },
    code: { toDOM: () => ['code', 0] },
    highlight: { toDOM: () => ['mark', 0] },
    size: { attrs: { value: {} }, toDOM: (m) => ['span', { 'data-size': m.attrs.value }, 0] },
    color: { attrs: { value: {} }, toDOM: (m) => ['span', { 'data-color': m.attrs.value }, 0] },
    link: {
      attrs: { href: {}, title: { default: null } }, inclusive: false,
      toDOM: (m) => ['a', { href: m.attrs.href, title: m.attrs.title }, 0],
      parseDOM: [{ tag: 'a[href]', getAttrs: (d) => ({ href: d.getAttribute('href'), title: d.getAttribute('title') }) }],
    },
    // Znak nakładający się (excludes: '') - do sprawdzenia nazw z sufiksem skrótu (K7).
    comment: { attrs: { id: {} }, excludes: '', toDOM: (m) => ['span', { 'data-comment': m.attrs.id }, 0] },
  },
});

const sortObj = (v) => {
  if (Array.isArray(v)) return v.map(sortObj);
  if (v && typeof v === 'object' && !(v instanceof Uint8Array)) {
    const o = {};
    for (const k of Object.keys(v).sort()) o[k] = sortObj(v[k]);
    return o;
  }
  return v === undefined ? null : v;
};

const dumpNode = (n) => {
  if (n instanceof Y.XmlText) {
    return { x: n.toDelta().map((d) => (d.attributes ? { f: sortObj(d.attributes), i: d.insert } : { i: d.insert })) };
  }
  const a = sortObj(n.getAttributes());
  return { a, c: n.toArray().map(dumpNode), t: n.nodeName };
};

/** Zrzut w formacie identycznym z `collab-n4-probe dump` (klucze posortowane). */
export const dump = (ydoc) => sortObj({
  body: ydoc.getXmlFragment('body').toArray().map(dumpNode),
  meta: ydoc.getMap('meta').toJSON(),
  title: ydoc.getText('title').toString(),
});

export const canon = (v) => JSON.stringify(sortObj(v));
