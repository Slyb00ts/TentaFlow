// ===== File: lib/editor/schema.test.js - parity of the editor schema with the converter's richdoc-schema.js =====
// y-prosemirror DELETES from the shared document, for everybody, every node,
// mark or attribute the page's schema does not know (P0 K3). This keeps the
// three readers of a document in step with the converter's one definition
// (`generated/richdoc-schema.js`, from tentaflow-richdoc): the ProseMirror
// schema (specs, attributes, defaults), its DOM mapping (what the editor draws,
// copies and pastes) and the Yjs binding (what survives being opened). A sample
// document holding every node, mark and attribute must come back equal through
// both, and the sample must cover the whole generated schema, so a new
// converter node fails here until the editor maps it.

import '/js/sdk-runtime/_dom-test-harness.js';
import test from 'node:test';
import assert from 'node:assert/strict';

import { RICHDOC_NODES, RICHDOC_MARKS, RICHDOC_SCHEMA_VERSION } from '/js/generated/richdoc-schema.js';
import { buildSchema, initialDocument } from './schema.js';
import { editorCommands } from './commands.js';

const vendor = await import('/js/vendor/editor/editor-vendor.js');
const { model, Y, yPm } = vendor;
const schema = buildSchema(model);

const SPEC_FIELDS = ['content', 'group', 'inline', 'atom', 'marks', 'code', 'defining', 'isolating', 'tableRole'];

function attrSpec(attrs) {
  return Object.fromEntries(Object.entries(attrs || {}).map(([k, v]) => [k, 'default' in v ? { default: v.default } : {}]));
}

function sampleDoc() {
  const s = schema;
  const n = (name, attrs, content) => s.nodes[name].create(attrs, content);
  const p = (...content) => n('paragraph', null, content);
  const txt = (text, ...marks) => s.text(text, marks);
  const mk = (name, attrs) => s.marks[name].create(attrs);
  const cell = (type, attrs, text) => n(type, attrs, [p(txt(text))]);
  return n('doc', null, [
    n('heading', { level: 1 }, [txt('Title')]),
    n('heading', { level: 2 }, [txt('Section')]),
    n('heading', { level: 3 }, [txt('Sub')]),
    p(
      txt('plain '),
      txt('bold', mk('strong')),
      txt(' '),
      txt('em', mk('em')),
      txt(' '),
      txt('under', mk('underline')),
      txt(' '),
      txt('strike', mk('strike')),
      txt(' '),
      txt('mark', mk('highlight')),
      txt(' '),
      txt('code', mk('code')),
      txt(' '),
      txt('link', mk('link', { href: 'https://example.com/a', title: 'Ex' })),
      txt(' '),
      txt('download', mk('link', { href: 'att:0123abcd', title: 'Report' })),
      txt(' '),
      txt('big', mk('size', { value: 'xl' }), mk('color', { value: 'danger' })),
      n('hard_break'),
      n('wiki_link', { target: 'Other note', anchor: 'Part', label: 'see' }),
      txt(' '),
      n('wiki_link', { target: 'Plain' }),
      txt(' '),
      n('embed', { target: 'Embedded', anchor: null, label: 'emb' }),
      txt(' '),
      n('tag', { name: 'work/plan' }),
      txt(' '),
      n('mention', { name: 'anna.k' }),
      n('footnote_ref', { label: '1' }),
    ),
    n('blockquote', null, [p(txt('quoted'))]),
    n('callout', { kind: 'warning' }, [p(txt('careful'))]),
    n('code_block', { language: 'rust' }, [txt('fn main() {}\n  x')]),
    n('horizontal_rule'),
    n('bullet_list', null, [n('list_item', null, [p(txt('one')), n('bullet_list', null, [n('list_item', null, [p(txt('nested'))])])])]),
    n('ordered_list', { order: 3 }, [n('list_item', null, [p(txt('three'))])]),
    n('task_list', null, [
      n('task_item', { checked: true }, [p(txt('done'))]),
      n('task_item', { checked: false }, [p(txt('todo'))]),
    ]),
    n('table', null, [
      n('table_row', null, [cell('table_header', { align: 'center' }, 'H1'), cell('table_header', null, 'H2')]),
      n('table_row', null, [cell('table_cell', { align: 'right' }, 'a'), cell('table_cell', null, 'b')]),
    ]),
    n('image', { src: 'att:0123abcd', alt: 'chart', title: 'Q3', width: 480 }),
    n('image', { src: 'https://example.com/x.png', alt: 'web' }),
    n('footnote_definition', { label: '1' }, [p(txt('note text'))]),
    n('raw_block', null, [txt('<div align="center">raw</div>')]),
  ]);
}

test('editor schema specs equal richdoc-schema.js (names, content, attributes, defaults)', () => {
  assert.deepEqual(Object.keys(schema.nodes).sort(), RICHDOC_NODES.map((x) => x.name).sort());
  assert.deepEqual(Object.keys(schema.marks).sort(), RICHDOC_MARKS.map((x) => x.name).sort());
  for (const def of RICHDOC_NODES) {
    const spec = schema.nodes[def.name].spec;
    for (const field of SPEC_FIELDS) assert.equal(spec[field], def[field], `${def.name}.${field}`);
    assert.deepEqual(attrSpec(spec.attrs), attrSpec(def.attrs), `${def.name} attrs`);
  }
  for (const def of RICHDOC_MARKS) {
    const spec = schema.marks[def.name].spec;
    assert.equal(spec.inclusive, def.inclusive, `${def.name}.inclusive`);
    assert.deepEqual(attrSpec(spec.attrs), attrSpec(def.attrs), `${def.name} attrs`);
  }
});

test('every node and mark survives the DOM mapping and the Yjs binding', () => {
  const doc = sampleDoc();
  doc.check();
  const nodes = new Set();
  const marks = new Set();
  doc.descendants((node) => {
    nodes.add(node.type.name);
    for (const m of node.marks) marks.add(m.type.name);
  });
  nodes.add('doc');
  assert.deepEqual([...nodes].sort(), RICHDOC_NODES.map((x) => x.name).sort(), 'sample covers every node');
  assert.deepEqual([...marks].sort(), RICHDOC_MARKS.map((x) => x.name).sort(), 'sample covers every mark');

  // DOM: what the editor draws and copies parses back to the same document.
  const dom = model.DOMSerializer.fromSchema(schema).serializeFragment(doc.content);
  const host = document.createElement('div');
  host.append(dom);
  assert.equal(host.querySelector('a[data-attachment]').hasAttribute('href'), false);
  const parsed = model.DOMParser.fromSchema(schema).parse(host, { preserveWhitespace: 'full' });
  assert.deepEqual(parsed.toJSON(), doc.toJSON());

  // Yjs: the binding keeps every node, mark and attribute, and the check run
  // before binding accepts the document.
  const ydoc = yPm.prosemirrorToYDoc(doc, 'body');
  ydoc.getMap('meta').set('schema', RICHDOC_SCHEMA_VERSION);
  const initial = initialDocument(Y, ydoc, schema);
  assert.deepEqual(initial.doc.toJSON(), doc.toJSON());
  assert.equal(initial.mapping.get(initial.body.get(0)), initial.doc.firstChild);
  const back = yPm.yXmlFragmentToProseMirrorRootNode(ydoc.getXmlFragment('body'), schema);
  assert.deepEqual(back.toJSON(), doc.toJSON());
});

test('a late unknown mark never reaches a writable binding or changes the shared document', () => {
  const ydoc = yPm.prosemirrorToYDoc(sampleDoc(), 'body');
  const body = ydoc.getXmlFragment('body');
  const paragraph = new Y.XmlElement('paragraph');
  const text = new Y.XmlText('keep this');
  paragraph.insert(0, [text]);
  body.insert(body.length, [paragraph]);
  text.format(0, 4, { strong: { newer: true } });
  const before = Y.encodeStateAsUpdate(ydoc);
  assert.deepEqual(initialDocument(Y, ydoc, schema), { problem: 'mark attribute strong.newer' });
  assert.deepEqual(Y.encodeStateAsUpdate(ydoc), before);
});

test('a link the URL parser would read as script never gets an href (paste, remote change, typed)', () => {
  const hostile = [
    'javascript:alert(1)',
    'JaVaScRiPt:alert(1)',
    'java\u0001script:alert(1)',
    'java\tscript:alert(1)',
    'java\nscript:alert(1)',
    '\u0000javascript:alert(1)',
    ' javascript:alert(1)',
    'data:text/html,<script>alert(1)</script>',
    'vbscript:msgbox(1)',
  ];
  const serializer = vendor.model.DOMSerializer.fromSchema(schema);
  const parser = vendor.model.DOMParser.fromSchema(schema);
  const commands = editorCommands(vendor, schema);
  for (const href of hostile) {
    // A remote Yjs change carries any attribute; `toDOM` draws it.
    const text = schema.text('x', [schema.marks.link.create({ href })]);
    const dom = serializer.serializeFragment(model.Fragment.from(schema.nodes.paragraph.create(null, [text])));
    assert.equal(dom.querySelector('a').hasAttribute('href'), false, JSON.stringify(href));
    // Pasted HTML goes through parseDOM.
    const host = document.createElement('div');
    const a = document.createElement('a');
    a.setAttribute('href', href);
    a.textContent = 'x';
    host.append(a);
    const parsed = parser.parse(host);
    let linked = false;
    parsed.descendants((n) => { if (n.marks.some((m) => m.type.name === 'link')) linked = true; });
    assert.equal(linked, false, JSON.stringify(href));
    // The link dialog refuses it.
    const state = vendor.state.EditorState.create({ schema });
    assert.equal(commands.setLink(href, 'x')(state, () => {}), false, JSON.stringify(href));
  }
  for (const href of ['https://example.com/a', 'mailto:a@example.com', '#part', '/docs/a']) {
    const text = schema.text('x', [schema.marks.link.create({ href })]);
    const dom = serializer.serializeFragment(model.Fragment.from(schema.nodes.paragraph.create(null, [text])));
    assert.equal(dom.querySelector('a').getAttribute('href'), href);
  }
});
