// =============================================================================
// Plik: tests/probes/collab-n4/js/k1.mjs
// Opis: K1 (zgodność yrs <-> Yjs v1), K7 (układ znaków), K10 (GC) - Node bez DOM.
// Przykład: node js/k1.mjs
// =============================================================================
import * as Y from 'yjs';
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { yXmlFragmentToProseMirrorRootNode, updateYFragment } from 'y-prosemirror';
import { schema, dump, canon } from './schema.mjs';

const BIN = new URL('../target/release/collab-n4-probe', import.meta.url).pathname;
const OUT = new URL('../out/', import.meta.url).pathname;
const rs = (...a) => execFileSync(BIN, a, { encoding: 'utf8' }).trim();
const rdump = (...files) => JSON.parse(rs('dump', ...files));
const results = [];
const check = (name, ok, extra = '') => { results.push({ name, ok }); console.log(`${ok ? 'OK  ' : 'FAIL'} ${name}${extra ? ' - ' + extra : ''}`); };

// --- K1 a: yrs -> Yjs -> ProseMirror -------------------------------------
rs('build', 'k1', OUT + 'k1.bin');
const k1 = readFileSync(OUT + 'k1.bin');
const doc = new Y.Doc();
Y.applyUpdate(doc, k1);
check('K1 Yjs dekoduje porcję yrs i zrzut równy zrzutowi yrs', canon(dump(doc)) === canon(rdump(OUT + 'k1.bin')));
const pm = yXmlFragmentToProseMirrorRootNode(doc.getXmlFragment('body'), schema);
let valid = true; try { pm.check(); } catch (e) { valid = false; console.log(e.message); }
check('K1 dokument ProseMirror zgodny ze schematem (check)', valid);
const expected = {
  type: 'doc', content: [
    { type: 'heading', attrs: { level: 1 }, content: [{ type: 'text', text: 'Nagłówek zażółć' }] },
    { type: 'paragraph', content: [
      { type: 'text', text: 'Zwykły ' },
      { type: 'text', marks: [{ type: 'strong' }], text: 'pogrubiony' },
      { type: 'text', text: ' ' },
      { type: 'text', marks: [{ type: 'strong' }, { type: 'em' }], text: 'oba' },
      { type: 'text', text: ' ' },
      { type: 'text', marks: [{ type: 'link', attrs: { href: 'https://example.com', title: null } }], text: 'link' },
      { type: 'text', text: ' ' },
      { type: 'text', marks: [{ type: 'highlight' }, { type: 'size', attrs: { value: 'l' } }], text: 'wyróż' },
      { type: 'hard_break' },
      { type: 'text', text: 'po złamaniu' },
    ] },
    { type: 'table', content: [
      { type: 'table_row', content: [
        { type: 'table_header', attrs: { colspan: 1, rowspan: 1, colwidth: null, align: 'left' }, content: [{ type: 'paragraph', content: [{ type: 'text', text: 'A' }] }] },
        { type: 'table_header', attrs: { colspan: 1, rowspan: 1, colwidth: null, align: null }, content: [{ type: 'paragraph', content: [{ type: 'text', text: 'B | c' }] }] },
      ] },
      { type: 'table_row', content: [
        { type: 'table_cell', attrs: { colspan: 1, rowspan: 1, colwidth: null, align: 'left' }, content: [{ type: 'paragraph', content: [{ type: 'text', text: '1' }] }] },
        { type: 'table_cell', attrs: { colspan: 1, rowspan: 1, colwidth: null, align: null }, content: [{ type: 'paragraph', content: [{ type: 'text', marks: [{ type: 'code' }], text: '2' }] }] },
      ] },
    ] },
    { type: 'bullet_list', content: [{ type: 'list_item', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'punkt' }] }] }] },
    { type: 'ordered_list', attrs: { order: 1 }, content: [{ type: 'list_item', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'jeden' }] }] }] },
    { type: 'task_list', content: [
      { type: 'task_item', attrs: { checked: true }, content: [{ type: 'paragraph', content: [{ type: 'text', text: 'zrobione' }] }] },
      { type: 'task_item', attrs: { checked: false }, content: [{ type: 'paragraph', content: [{ type: 'text', text: 'do zrobienia' }] }] },
    ] },
    { type: 'code_block', attrs: { language: 'rust' }, content: [{ type: 'text', text: 'fn main() {}\n`x`' }] },
    { type: 'blockquote', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'cytat' }] }] },
    { type: 'horizontal_rule' },
    { type: 'image', attrs: { src: 'att:abc123', alt: 'diagram', title: null, width: null } },
  ],
};
// ProseMirror zachowuje kolejność znaków wg rangi w schemacie, więc porównanie kanoniczne.
const pmJson = pm.toJSON();
const ok = canon(pmJson) === canon(expected);
if (!ok) writeFileSync(OUT + 'k1-pm.json', JSON.stringify(pmJson, null, 1));
check('K1 JSON ProseMirror równy oczekiwanemu', ok);
check('K1 meta.schema i title', doc.getMap('meta').get('schema') === 1 && doc.getText('title').toString() === 'Tytuł zażółć');

// --- K1 b: Yjs (przez y-prosemirror) -> yrs --------------------------------
const meta = { mapping: new Map(), isOMark: new Map() };
const svBefore = Y.encodeStateVector(doc);
// Zmiany w ProseMirror zapisane do Yjs tą samą funkcją, której używa ySyncPlugin.
const pm0 = yXmlFragmentToProseMirrorRootNode(doc.getXmlFragment('body'), schema);
updateYFragment(doc, doc.getXmlFragment('body'), pm0, meta); // związanie mapowania (bez zmian)
const svAfterBind = Y.encodeStateVector(doc);
check('K4(n) związanie updateYFragment bez zmian nie pisze', Buffer.compare(Buffer.from(svBefore), Buffer.from(svAfterBind)) === 0);
const editedJson = structuredClone(pm0.toJSON());
editedJson.content[0] = { type: 'heading', attrs: { level: 2 }, content: [{ type: 'text', text: 'Nagłówek zmieniony w JS' }] };
editedJson.content.splice(1, 0, { type: 'paragraph', content: [
  { type: 'text', text: 'k7 ' },
  { type: 'text', marks: [{ type: 'link', attrs: { href: 'https://a.example', title: 'T' } }], text: 'link z tytułem' },
  { type: 'text', text: ' ' },
  { type: 'text', marks: [{ type: 'comment', attrs: { id: 'c1' } }], text: 'jeden ' },
  { type: 'text', marks: [{ type: 'comment', attrs: { id: 'c1' } }, { type: 'comment', attrs: { id: 'c2' } }], text: 'oba' },
  { type: 'text', marks: [{ type: 'comment', attrs: { id: 'c2' } }], text: ' dwa' },
] });
// Nowy wiersz tabeli.
editedJson.content[3].content.push({ type: 'table_row', content: [
  { type: 'table_cell', attrs: { colspan: 1, rowspan: 1, colwidth: [120], align: 'right' }, content: [{ type: 'paragraph', content: [{ type: 'text', text: 'nowa' }] }] },
  { type: 'table_cell', attrs: { colspan: 1, rowspan: 1, colwidth: null, align: null }, content: [{ type: 'paragraph' }] },
] });
const pm1 = schema.nodeFromJSON(editedJson);
pm1.check();
updateYFragment(doc, doc.getXmlFragment('body'), pm1, meta);
doc.getText('title').insert(0, '[js] ');
const jsDiff = Y.encodeStateAsUpdate(doc, svBefore);
writeFileSync(OUT + 'js-edit.bin', jsDiff);
check('K1 yrs stosuje porcję z Yjs i zrzut równy', canon(rdump(OUT + 'k1.bin', OUT + 'js-edit.bin')) === canon(dump(doc)));
// K7: układ znaków w Yjs.
const k7para = dump(doc).body[1];
console.log('K7 akapit z linkiem i nakładającymi się komentarzami:', JSON.stringify(k7para.c[0].x));
const back = yXmlFragmentToProseMirrorRootNode(doc.getXmlFragment('body'), schema);
check('K7 nakładające się znaki wracają do ProseMirror', canon(back.toJSON().content[1]) === canon(pm1.toJSON().content[1]));

// --- K1 c: zmiany po stronie yrs -> Yjs -----------------------------------
writeFileSync(OUT + 'js-state.bin', Y.encodeStateAsUpdate(doc));
rs('edit', OUT + 'rs-edit.bin', OUT + 'js-state.bin');
const rsEdit = readFileSync(OUT + 'rs-edit.bin');
Y.applyUpdate(doc, rsEdit);
check('K1 Yjs stosuje porcję yrs (wstawienie, znak, usunięcie bloku)', canon(dump(doc)) === canon(rdump(OUT + 'js-state.bin', OUT + 'rs-edit.bin')));
let ok2 = true; try { yXmlFragmentToProseMirrorRootNode(doc.getXmlFragment('body'), schema).check(); } catch { ok2 = false; }
check('K1 po zmianie yrs dokument nadal poprawny w ProseMirror', ok2);

// --- K1 d: wymiana wektorów stanu i różnic w obie strony ------------------
// Stan rozjechany: Yjs ma porcję własną, yrs ma inną.
const a = new Y.Doc(); a.clientID = 1001;
Y.applyUpdate(a, k1);
a.getText('title').insert(0, 'A:');
writeFileSync(OUT + 'b-state.bin', k1);
rs('edit', OUT + 'b-extra.bin', OUT + 'k1.bin');
// yrs: wektor stanu (k1 + b-extra), Yjs liczy różnicę
rs('sv', OUT + 'b.sv', OUT + 'k1.bin', OUT + 'b-extra.bin');
const bsv = readFileSync(OUT + 'b.sv');
const toB = Y.encodeStateAsUpdate(a, bsv);
writeFileSync(OUT + 'toB.bin', toB);
// Yjs: wektor stanu, yrs liczy różnicę
writeFileSync(OUT + 'a.sv', Y.encodeStateVector(a));
rs('diff', OUT + 'a.sv', OUT + 'toA.bin', OUT + 'k1.bin', OUT + 'b-extra.bin');
Y.applyUpdate(a, readFileSync(OUT + 'toA.bin'));
const bFinal = rdump(OUT + 'k1.bin', OUT + 'b-extra.bin', OUT + 'toB.bin');
check('K1 krok 1/2 w obie strony: oba końce zbieżne', canon(bFinal) === canon(dump(a)), `toB=${toB.length} B, toA=${readFileSync(OUT + 'toA.bin').length} B`);
check('K1 wektor stanu z porcji yrs = Y.encodeStateVectorFromUpdate',
  Buffer.compare(Buffer.from(Y.encodeStateVectorFromUpdate(k1)), (() => { rs('sv', OUT + 'k1.sv', OUT + 'k1.bin'); return readFileSync(OUT + 'k1.sv'); })()) === 0);
// merge: yrs merge_updates_v1 vs Y.mergeUpdates
const parts = [OUT + 'k1.bin', OUT + 'b-extra.bin', OUT + 'toB.bin'];
rs('merge', OUT + 'rs-merged.bin', ...parts);
const jsMerged = Y.mergeUpdates(parts.map((p) => readFileSync(p)));
const d1 = new Y.Doc(); Y.applyUpdate(d1, readFileSync(OUT + 'rs-merged.bin'));
const d2 = new Y.Doc(); Y.applyUpdate(d2, jsMerged);
check('K1 merge_updates_v1 (yrs) i Y.mergeUpdates dają ten sam dokument', canon(dump(d1)) === canon(dump(d2)),
  `yrs ${readFileSync(OUT + 'rs-merged.bin').length} B, yjs ${jsMerged.length} B, bajty równe=${Buffer.compare(readFileSync(OUT + 'rs-merged.bin'), Buffer.from(jsMerged)) === 0}`);
// Identyfikator klienta 53-bitowy z yrs w Yjs.
const ids = [...Y.decodeUpdate(k1).structs.map((s) => s.id.client)];
const big = ids.every((c) => c > 2 ** 32);
check('K1 53-bitowy client_id z yrs czytany przez Yjs bez obcięcia', big && ids.every((c) => Number.isSafeInteger(c)), `client=${ids[0]}`);

// --- K10: GC ------------------------------------------------------------------
const g = new Y.Doc({ gc: true }); g.clientID = 2002;
Y.applyUpdate(g, k1);
const gb = g.getXmlFragment('body');
for (let i = 0; i < 20; i++) {
  const p = new Y.XmlElement('paragraph'); p.insert(0, [new Y.XmlText(`tymczasowy js ${i}`)]);
  gb.insert(0, [p]);
  if (i % 2 === 0) gb.delete(0, 1);
}
g.getText('title').insert(0, 'usuń-mnie ');
g.getText('title').delete(0, 10);
writeFileSync(OUT + 'g-js.bin', Y.encodeStateAsUpdate(g));
// yrs równolegle: od k1, własne wstawienia i usunięcia (GC po stronie yrs)
rs('gcedit', OUT + 'g-rs.bin', OUT + 'k1.bin');
const gcStructsJs = Y.decodeUpdate(readFileSync(OUT + 'g-js.bin')).structs.filter((s) => s.constructor.name === 'GC').length;
const gcStructsRs = Y.decodeUpdate(readFileSync(OUT + 'g-rs.bin')).structs.filter((s) => s.constructor.name === 'GC').length;
// Scalenie w obie strony + dokument bez GC.
Y.applyUpdate(g, readFileSync(OUT + 'g-rs.bin'));
const rsSide = rdump(OUT + 'g-rs.bin', OUT + 'g-js.bin');
const nogc = new Y.Doc({ gc: false });
Y.applyUpdate(nogc, readFileSync(OUT + 'g-js.bin'));
Y.applyUpdate(nogc, readFileSync(OUT + 'g-rs.bin'));
rs('state', OUT + 'g-rs-final.bin', OUT + 'g-rs.bin', OUT + 'g-js.bin');
const fromRsFinal = new Y.Doc(); Y.applyUpdate(fromRsFinal, readFileSync(OUT + 'g-rs-final.bin'));
check('K10 GC: Yjs gc:true + yrs domyślnie zbieżne po wymianie pełnych stanów', canon(dump(g)) === canon(rsSide),
  `struktury GC w stanie js=${gcStructsJs}, yrs=${gcStructsRs}`);
check('K10 GC: dokument gc:false zbieżny z obu', canon(dump(nogc)) === canon(dump(g)));
check('K10 GC: stan zakodowany przez yrs po scaleniu wczytany w Yjs zbieżny', canon(dump(fromRsFinal)) === canon(dump(g)));
// Porcja spóźniona (sprzed GC) dostarczona po GC: usunięta treść nie wraca.
const late = new Y.Doc(); late.clientID = 3003; Y.applyUpdate(late, k1);
const lb = late.getXmlFragment('body');
const lsv = Y.encodeStateVector(late);
const lp = new Y.XmlElement('paragraph'); lp.insert(0, [new Y.XmlText('spóźniony')]); lb.insert(0, [lp]);
const lateUpd = Y.encodeStateAsUpdate(late, lsv);
writeFileSync(OUT + 'late.bin', lateUpd);
Y.applyUpdate(g, lateUpd);
check('K10 porcja spóźniona po GC stosuje się identycznie w yrs i Yjs', canon(rdump(OUT + 'g-rs-final.bin', OUT + 'late.bin')) === canon(dump(g)));

const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} OK`);
process.exit(failed ? 1 : 0);
