// =============================================================================
// Plik: tests/probes/collab-n4/web/app.js
// Opis: Strona sondy P0 (K3, K4, K8, K9, K11, K12): edytor ProseMirror + Yjs
//       z paczki ładowanej dynamicznym import(), bez dostawcy sieciowego Yjs.
// =============================================================================
const t0 = performance.now();
const V = await import('./editor-vendor.js');
const importMs = performance.now() - t0;
const { model, state, view, commands, keymap, tables, Y, yPm, awareness: AW } = V;

const tn = tables.tableNodes({
  tableGroup: 'block', cellContent: 'paragraph+',
  cellAttributes: { align: { default: null, getFromDOM: (d) => d.style.textAlign || null, setDOMAttr: (v, a) => { if (v) a.style = `text-align:${v}`; } } },
});
const schema = new model.Schema({
  nodes: {
    doc: { content: 'block+' },
    paragraph: { group: 'block', content: 'inline*', toDOM: () => ['p', 0], parseDOM: [{ tag: 'p' }] },
    heading: { group: 'block', content: 'inline*', attrs: { level: { default: 1 } }, toDOM: (n) => ['h' + n.attrs.level, 0], parseDOM: [1, 2, 3].map((l) => ({ tag: 'h' + l, attrs: { level: l } })) },
    blockquote: { group: 'block', content: 'block+', toDOM: () => ['blockquote', 0], parseDOM: [{ tag: 'blockquote' }] },
    code_block: { group: 'block', content: 'text*', marks: '', code: true, attrs: { language: { default: '' } }, toDOM: () => ['pre', ['code', 0]], parseDOM: [{ tag: 'pre', preserveWhitespace: 'full' }] },
    horizontal_rule: { group: 'block', toDOM: () => ['hr'], parseDOM: [{ tag: 'hr' }] },
    bullet_list: { group: 'block', content: 'list_item+', toDOM: () => ['ul', 0], parseDOM: [{ tag: 'ul' }] },
    ordered_list: { group: 'block', content: 'list_item+', attrs: { order: { default: 1 } }, toDOM: () => ['ol', 0], parseDOM: [{ tag: 'ol' }] },
    list_item: { content: 'paragraph block*', defining: true, toDOM: () => ['li', 0], parseDOM: [{ tag: 'li' }] },
    task_list: { group: 'block', content: 'task_item+', toDOM: () => ['ul', { class: 'tasks' }, 0] },
    task_item: { content: 'paragraph block*', attrs: { checked: { default: false } }, defining: true, toDOM: (n) => ['li', { 'data-checked': String(n.attrs.checked) }, 0] },
    image: { group: 'block', atom: true, attrs: { src: {}, alt: { default: '' }, title: { default: null }, width: { default: null } }, toDOM: (n) => ['figure', { 'data-src': n.attrs.src }, n.attrs.alt] },
    hard_break: { inline: true, group: 'inline', selectable: false, toDOM: () => ['br'], parseDOM: [{ tag: 'br' }] },
    text: { group: 'inline' },
    ...tn,
  },
  marks: {
    strong: { toDOM: () => ['strong', 0], parseDOM: [{ tag: 'strong' }, { tag: 'b' }] },
    em: { toDOM: () => ['em', 0], parseDOM: [{ tag: 'em' }, { tag: 'i' }] },
    underline: { toDOM: () => ['u', 0] }, strike: { toDOM: () => ['s', 0] }, code: { toDOM: () => ['code', 0] },
    highlight: { toDOM: () => ['mark', 0] },
    size: { attrs: { value: {} }, toDOM: (m) => ['span', { 'data-size': m.attrs.value }, 0] },
    color: { attrs: { value: {} }, toDOM: (m) => ['span', { 'data-color': m.attrs.value }, 0] },
    link: { attrs: { href: {}, title: { default: null } }, inclusive: false, toDOM: (m) => ['a', { href: m.attrs.href, title: m.attrs.title }, 0], parseDOM: [{ tag: 'a[href]', getAttrs: (d) => ({ href: d.getAttribute('href'), title: d.getAttribute('title') }) }] },
  },
});

const b64 = (s) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));

/** Montuje edytor w kontenerze; zwraca uchwyt z licznikami porcji. */
function mount(container, ydoc, aw, opts = {}) {
  const updates = [];
  ydoc.on('update', (u, origin) => updates.push({ len: u.length, origin: origin && origin.key ? origin.key : String(origin) }));
  const frag = ydoc.getXmlFragment('body');
  const plugins = [
    yPm.ySyncPlugin(frag),
    ...(aw ? [yPm.yCursorPlugin(aw)] : []),
    yPm.yUndoPlugin(),
    keymap.keymap({ 'Mod-z': yPm.undo, 'Mod-y': yPm.redo, 'Mod-Shift-z': yPm.redo }),
    keymap.keymap(commands.baseKeymap),
    tables.columnResizing(), tables.tableEditing(),
  ];
  const el = document.createElement('div');
  el.className = 'panel';
  container.appendChild(el);
  const v = new view.EditorView(el, { state: state.EditorState.create({ schema, plugins }) });
  return { view: v, updates, el };
}

function makeDoc(bytes, clientID) {
  const d = new Y.Doc();
  if (clientID) d.clientID = clientID;
  if (bytes) Y.applyUpdate(d, bytes);
  return d;
}

const raf = () => new Promise((r) => requestAnimationFrame(() => r()));
const host = document.getElementById('host');

window.probe = {
  importMs, Y, yPm, schema, b64, makeDoc, mount, raf, host, V,
  /** K3/K4: montuje dokument z porcji i zbiera porcje emitowane przy otwarciu. */
  async openAndCount(b64bytes) {
    const d = makeDoc(b64(b64bytes));
    const before = Y.encodeStateVector(d);
    const m = mount(host, d, null);
    await raf(); await raf();
    await new Promise((r) => setTimeout(r, 50));
    const json = m.view.state.doc.toJSON();
    const res = {
      updates: m.updates.slice(), pmBlocks: json.content.map((n) => n.type),
      yBlocks: d.getXmlFragment('body').toArray().map((n) => n.nodeName),
      svChanged: Y.encodeStateVector(d).toString() !== before.toString(),
    };
    window.__last = { d, m };
    return res;
  },
  /** Wpisuje tekst w bloku o indeksie (ścieżka PM) i zwraca porcję + atrybuty Y tego bloku. */
  typeAt(pos, text) {
    const { d, m } = window.__last;
    const sv = Y.encodeStateVector(d);
    m.view.dispatch(m.view.state.tr.insertText(text, pos));
    const upd = Y.encodeStateAsUpdate(d, sv);
    return { updLen: upd.length, decoded: JSON.parse(JSON.stringify(Y.decodeUpdate(upd), (k, v) => (v instanceof Uint8Array ? `bytes:${v.length}` : typeof v === 'bigint' ? Number(v) : v))) };
  },
  yAttrsOfPath(path) {
    let n = window.__last.d.getXmlFragment('body');
    for (const i of path) n = n.get(i);
    return n.getAttributes ? n.getAttributes() : null;
  },
};
window.dispatchEvent(new Event('probe-ready'));
window.__probeReady = true;
