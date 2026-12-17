// =============================================================================
// Plik: tests/probes/collab-n4/rust/src/main.rs
// Opis: Jednorazowa sonda P0 (N4) na yrs 0.28.2: budowa dokumentu w układzie
//       y-prosemirror, zrzut struktury, wymiana wektorów stanu, pomiary K2/K5/K6/K9/K10.
// Przykład: collab-n4-probe build k1 out/k1.bin
// =============================================================================

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Instant;
use yrs::types::Attrs;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{
    Any, ClientID, Doc, GetString, Map, Options, Out, ReadTxn, StateVector, Text, Transact,
    TransactionMut, Update, WriteTxn, Xml, XmlElementPrelim, XmlElementRef, XmlFragment,
    XmlFragmentRef, XmlOut, XmlTextPrelim, XmlTextRef,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

// ---------------------------------------------------------------------------
// Identyfikator klienta pierwszej porcji (A.3.2, wariant D2 a)
// ---------------------------------------------------------------------------

fn init_client_id(note_id: &str, title: &str, md: &str) -> u64 {
    let mut inner = Sha256::new();
    inner.update(title.as_bytes());
    inner.update([0x1f]);
    inner.update(md.as_bytes());
    let inner = inner.finalize();
    let mut h = Sha256::new();
    h.update(b"tentaflow.notes.init.v1");
    h.update([0x1f]);
    h.update(note_id.as_bytes());
    h.update([0x1f]);
    h.update(inner);
    let d = h.finalize();
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[..8]);
    1 + (u64::from_be_bytes(b) & ((1u64 << 53) - 2))
}

// Yjs liczy pozycje w jednostkach UTF-16; domyślne w yrs są bajty UTF-8 (K1).
fn doc_with_client(client: u64) -> Doc {
    let mut o = Options::with_client_id(ClientID::new(client));
    o.offset_kind = yrs::OffsetKind::Utf16;
    Doc::with_options(o)
}

fn new_doc() -> Doc {
    let mut o = Options::default();
    o.offset_kind = yrs::OffsetKind::Utf16;
    Doc::with_options(o)
}

// ---------------------------------------------------------------------------
// Model wejściowy sondy (zastępuje konwerter z P2)
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Inline {
    Text(String, Vec<(&'static str, Any)>),
    HardBreak,
}

#[derive(Clone)]
struct Block {
    tag: &'static str,
    attrs: Vec<(&'static str, Any)>,
    inline: Vec<Inline>,
    children: Vec<Block>,
}

fn el(tag: &'static str, attrs: Vec<(&'static str, Any)>, children: Vec<Block>) -> Block {
    Block { tag, attrs, inline: vec![], children }
}
fn tb(tag: &'static str, attrs: Vec<(&'static str, Any)>, inline: Vec<Inline>) -> Block {
    Block { tag, attrs, inline, children: vec![] }
}
fn t(s: &str) -> Inline {
    Inline::Text(s.to_string(), vec![])
}
fn tm(s: &str, marks: Vec<(&'static str, Any)>) -> Inline {
    Inline::Text(s.to_string(), marks)
}
fn empty_map() -> Any {
    Any::Map(Arc::new(HashMap::new()))
}
fn map(entries: &[(&str, Any)]) -> Any {
    Any::Map(Arc::new(entries.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()))
}
fn num(n: i64) -> Any {
    Any::from(n)
}
fn s(v: &str) -> Any {
    Any::from(v)
}

/// Dokument K1: wszystkie konstrukcje istotne dla układu y-prosemirror.
fn sample_blocks(full_defaults: bool) -> Vec<Block> {
    sample_blocks_ex(full_defaults, true)
}

fn sample_blocks_ex(full_defaults: bool, link_title: bool) -> Vec<Block> {
    let cell_attrs = |align: Option<&str>| -> Vec<(&'static str, Any)> {
        let mut a = vec![];
        if full_defaults || align.is_some() {
            a.push(("align", align.map(s).unwrap_or(Any::Null)));
        }
        if full_defaults {
            a.push(("colspan", num(1)));
            a.push(("rowspan", num(1)));
            a.push(("colwidth", Any::Null));
        }
        a
    };
    let p = |inl: Vec<Inline>| tb("paragraph", vec![], inl);
    let mut code_attrs = vec![("language", s("rust"))];
    let mut img_attrs = vec![("src", s("att:abc123")), ("alt", s("diagram"))];
    if full_defaults {
        img_attrs.push(("title", Any::Null));
        img_attrs.push(("width", Any::Null));
    }
    let mut ol_attrs = vec![];
    if full_defaults {
        ol_attrs.push(("order", num(1)));
    }
    let mut task_attrs = vec![("checked", Any::Bool(true))];
    let mut task_attrs2 = vec![];
    if full_defaults {
        task_attrs2.push(("checked", Any::Bool(false)));
    }
    code_attrs.sort_by(|a, b| a.0.cmp(b.0));
    task_attrs.sort_by(|a, b| a.0.cmp(b.0));
    vec![
        tb("heading", vec![("level", num(1))], vec![t("Nagłówek zażółć")]),
        p(vec![
            t("Zwykły "),
            tm("pogrubiony", vec![("strong", empty_map())]),
            t(" "),
            tm("oba", vec![("em", empty_map()), ("strong", empty_map())]),
            t(" "),
            tm(
                "link",
                vec![(
                    "link",
                    if link_title {
                        map(&[("href", s("https://example.com")), ("title", Any::Null)])
                    } else {
                        map(&[("href", s("https://example.com"))])
                    },
                )],
            ),
            t(" "),
            tm("wyróż", vec![("highlight", empty_map()), ("size", map(&[("value", s("l"))]))]),
            Inline::HardBreak,
            t("po złamaniu"),
        ]),
        el(
            "table",
            vec![],
            vec![
                el(
                    "table_row",
                    vec![],
                    vec![
                        el("table_header", cell_attrs(Some("left")), vec![p(vec![t("A")])]),
                        el("table_header", cell_attrs(None), vec![p(vec![t("B | c")])]),
                    ],
                ),
                el(
                    "table_row",
                    vec![],
                    vec![
                        el("table_cell", cell_attrs(Some("left")), vec![p(vec![t("1")])]),
                        el("table_cell", cell_attrs(None), vec![p(vec![tm("2", vec![("code", empty_map())])])]),
                    ],
                ),
            ],
        ),
        el("bullet_list", vec![], vec![el("list_item", vec![], vec![p(vec![t("punkt")])])]),
        el("ordered_list", ol_attrs, vec![el("list_item", vec![], vec![p(vec![t("jeden")])])]),
        el(
            "task_list",
            vec![],
            vec![
                el("task_item", task_attrs, vec![p(vec![t("zrobione")])]),
                el("task_item", task_attrs2, vec![p(vec![t("do zrobienia")])]),
            ],
        ),
        tb("code_block", code_attrs, vec![t("fn main() {}\n`x`")]),
        el("blockquote", vec![], vec![p(vec![t("cytat")])]),
        el("horizontal_rule", vec![], vec![]),
        el("image", img_attrs, vec![]),
    ]
}

fn words_blocks(words: usize) -> Vec<Block> {
    // Akapity po 50 słów; co 10 akapit z pogrubieniem, żeby były znaczniki.
    let mut out = vec![];
    let mut left = words;
    let mut i = 0usize;
    while left > 0 {
        let n = left.min(50);
        let txt: Vec<String> = (0..n).map(|w| format!("słowo{}", (i * 50 + w) % 997)).collect();
        let txt = txt.join(" ");
        let inl = if i % 10 == 0 {
            let (a, b) = txt.split_at(txt.find(' ').unwrap_or(txt.len()));
            vec![tm(a, vec![("strong", empty_map())]), t(b)]
        } else {
            vec![t(&txt)]
        };
        if i % 20 == 0 {
            out.push(tb("heading", vec![("level", num(2))], vec![t(&format!("Sekcja {i}"))]));
        }
        out.push(tb("paragraph", vec![], inl));
        left -= n;
        i += 1;
    }
    out
}

/// Strategia budowy tekstu ze znakami.
#[derive(Clone, Copy, PartialEq)]
enum Strategy {
    /// Tekst bez formatowania, potem `format` z jednym kluczem na wywołanie, klucze posortowane.
    Sorted,
    /// `insert_with_attributes` z wieloma kluczami (iteracja HashMap) i atrybuty przez Prelim.
    HashMap,
}

fn write_inline(txn: &mut TransactionMut, xt: &XmlTextRef, runs: &[(String, Vec<(&'static str, Any)>)], st: Strategy) {
    match st {
        Strategy::Sorted => {
            let mut all = String::new();
            let mut ranges: Vec<(&'static str, u32, u32, Any)> = vec![];
            for (text, marks) in runs {
                let start = all.encode_utf16().count() as u32;
                all.push_str(text);
                let len = text.encode_utf16().count() as u32;
                for (k, v) in marks {
                    ranges.push((k, start, len, v.clone()));
                }
            }
            xt.insert(txn, 0, &all);
            ranges.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
            for (k, start, len, v) in ranges {
                let mut a = Attrs::new();
                a.insert(Arc::from(k), v);
                xt.format(txn, start, len, a);
            }
        }
        Strategy::HashMap => {
            let mut pos = 0u32;
            for (text, marks) in runs {
                let a: Attrs = marks.iter().map(|(k, v)| (Arc::from(*k), v.clone())).collect();
                xt.insert_with_attributes(txn, pos, text, a);
                pos += text.encode_utf16().count() as u32;
            }
        }
    }
}

fn write_block<P: XmlFragment>(txn: &mut TransactionMut, parent: &P, b: &Block, st: Strategy) {
    let idx = parent.len(txn);
    let elr: XmlElementRef = if st == Strategy::HashMap {
        // Atrybuty przez Prelim (HashMap<_, String>) - tylko dla porównania K2.
        let mut pre = XmlElementPrelim::empty(b.tag);
        for (k, v) in &b.attrs {
            pre.attributes.insert(Arc::from(*k), any_to_string(v));
        }
        parent.insert(txn, idx, pre)
    } else {
        let e = parent.insert(txn, idx, XmlElementPrelim::empty(b.tag));
        let mut attrs = b.attrs.clone();
        attrs.sort_by(|a, b| a.0.cmp(b.0));
        for (k, v) in attrs {
            if !matches!(v, Any::Null) {
                e.insert_attribute(txn, k, v);
            }
        }
        e
    };
    // Bloki z tekstem: ciągi tekstu jako XmlText, twarde złamanie jako element.
    let mut runs: Vec<(String, Vec<(&'static str, Any)>)> = vec![];
    let flush = |txn: &mut TransactionMut, runs: &mut Vec<(String, Vec<(&'static str, Any)>)>| {
        if runs.is_empty() {
            return;
        }
        let i = elr.len(txn);
        let xt = elr.insert(txn, i, XmlTextPrelim::new(""));
        write_inline(txn, &xt, runs, st);
        runs.clear();
    };
    for inl in &b.inline {
        match inl {
            Inline::Text(s, m) => runs.push((s.clone(), m.clone())),
            Inline::HardBreak => {
                flush(txn, &mut runs);
                let i = elr.len(txn);
                elr.insert(txn, i, XmlElementPrelim::empty("hard_break"));
            }
        }
    }
    flush(txn, &mut runs);
    for c in &b.children {
        write_block(txn, &elr, c, st);
    }
}

fn any_to_string(v: &Any) -> String {
    match v {
        Any::String(s) => s.to_string(),
        other => format!("{other}"),
    }
}

fn build(variant: &str) -> Res<(Vec<u8>, u64)> {
    let (blocks, title, st) = match variant {
        "k1" => (sample_blocks(true), "Tytuł zażółć", Strategy::Sorted),
        "min" => (sample_blocks(false), "Tytuł zażółć", Strategy::Sorted),
        "k1single" => (sample_blocks_ex(true, false), "Tytuł zażółć", Strategy::Sorted),
        "hashmap" => (sample_blocks(true), "Tytuł zażółć", Strategy::HashMap),
        "unknown" => {
            let mut b = sample_blocks(true);
            b.insert(1, tb("mystery_block", vec![("kind", s("x"))], vec![t("nieznany węzeł")]));
            b.insert(2, tb("paragraph", vec![("foo", s("bar"))], vec![t("nieznany atrybut")]));
            (b, "Tytuł", Strategy::Sorted)
        }
        v if v.starts_with("words:") => (words_blocks(v[6..].parse()?), "Długa", Strategy::Sorted),
        other => return Err(format!("unknown variant {other}").into()),
    };
    let md_stand_in = format!("{variant}");
    let client = init_client_id("note-0001", title, &md_stand_in);
    let doc = doc_with_client(client);
    {
        let mut txn = doc.transact_mut();
        let meta = txn.get_or_insert_map("meta");
        meta.insert(&mut txn, "schema", 1i64);
        let tt = txn.get_or_insert_text("title");
        tt.insert(&mut txn, 0, title);
        let body = txn.get_or_insert_xml_fragment("body");
        for b in &blocks {
            write_block(&mut txn, &body, b, st);
        }
    }
    let bytes = doc.transact().encode_state_as_update_v1(&StateVector::default());
    Ok((bytes, client))
}

// ---------------------------------------------------------------------------
// Zrzut kanoniczny (ten sam format co dump() w Node)
// ---------------------------------------------------------------------------

fn any_json(a: &Any) -> serde_json::Value {
    use serde_json::Value as V;
    match a {
        Any::Null | Any::Undefined => V::Null,
        Any::Bool(b) => V::Bool(*b),
        Any::Number(n) => match n {
            yrs::any::Number::Int(i) => V::from(*i),
            yrs::any::Number::Float(f) => {
                if f.fract() == 0.0 && f.abs() < 9e15 {
                    V::from(*f as i64)
                } else {
                    V::from(*f)
                }
            }
        },
        Any::String(s) => V::String(s.to_string()),
        Any::Buffer(b) => V::String(format!("bytes:{}", b.len())),
        Any::Array(a) => V::Array(a.iter().map(any_json).collect()),
        Any::Map(m) => {
            let bt: BTreeMap<String, V> = m.iter().map(|(k, v)| (k.clone(), any_json(v))).collect();
            V::Object(bt.into_iter().collect())
        }
    }
}

fn out_json<T: ReadTxn>(txn: &T, o: &Out) -> serde_json::Value {
    match o {
        Out::Any(a) => any_json(a),
        other => serde_json::Value::String(other.clone().to_string(txn)),
    }
}

fn dump_text<T: ReadTxn>(txn: &T, xt: &XmlTextRef) -> serde_json::Value {
    let diff = xt.diff(txn, yrs::types::text::YChange::identity);
    let items: Vec<serde_json::Value> = diff
        .into_iter()
        .map(|d| {
            let mut o = serde_json::Map::new();
            o.insert("i".into(), out_json(txn, &d.insert));
            if let Some(a) = d.attributes {
                let bt: BTreeMap<String, serde_json::Value> =
                    a.iter().map(|(k, v)| (k.to_string(), any_json(v))).collect();
                o.insert("f".into(), serde_json::Value::Object(bt.into_iter().collect()));
            }
            serde_json::Value::Object(o)
        })
        .collect();
    serde_json::json!({ "x": items })
}

fn dump_xml<T: ReadTxn>(txn: &T, n: &XmlOut) -> serde_json::Value {
    match n {
        XmlOut::Text(xt) => dump_text(txn, xt),
        XmlOut::Element(e) => {
            let attrs: BTreeMap<String, serde_json::Value> =
                e.attributes(txn).map(|(k, v)| (k.to_string(), out_json(txn, &v))).collect();
            let children: Vec<_> = e.children(txn).map(|c| dump_xml(txn, &c)).collect();
            serde_json::json!({ "t": e.tag().to_string(), "a": attrs, "c": children })
        }
        XmlOut::Fragment(f) => {
            let children: Vec<_> = f.children(txn).map(|c| dump_xml(txn, &c)).collect();
            serde_json::json!({ "frag": children })
        }
    }
}

fn dump_doc(doc: &Doc) -> serde_json::Value {
    let meta = doc.get_or_insert_map("meta");
    let title = doc.get_or_insert_text("title");
    let body: XmlFragmentRef = doc.get_or_insert_xml_fragment("body");
    let txn = doc.transact();
    let m: BTreeMap<String, serde_json::Value> =
        meta.iter(&txn).map(|(k, v)| (k.to_string(), out_json(&txn, &v))).collect();
    let b: Vec<_> = body.children(&txn).map(|c| dump_xml(&txn, &c)).collect();
    serde_json::json!({ "meta": m, "title": title.get_string(&txn), "body": b })
}

fn load(paths: &[String]) -> Res<Doc> {
    let doc = new_doc();
    for p in paths {
        let bytes = std::fs::read(p)?;
        let mut txn = doc.transact_mut();
        txn.apply_update(Update::decode_v1(&bytes)?)?;
    }
    Ok(doc)
}

fn sv_of(doc: &Doc) -> Vec<u8> {
    doc.transact().state_vector().encode_v1()
}

// ---------------------------------------------------------------------------
// K5: kontrola identyfikatora klienta
// ---------------------------------------------------------------------------

/// Zwraca (wszystkie wstawienia spod `client`, liczba zakresów usunięć).
fn check_client(bytes: &[u8], client: u64) -> Res<(bool, usize, usize)> {
    let u = Update::decode_v1(bytes)?;
    let ins = u.insertions(true);
    let mut ok = true;
    let mut n_ins = 0usize;
    for (c, r) in ins.iter() {
        n_ins += r.iter().count();
        if c.get() != client {
            ok = false;
        }
    }
    let n_del = u.delete_set().iter().map(|(_, r)| r.iter().count()).sum();
    Ok((ok, n_ins, n_del))
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i]
}

fn k5() -> Res<()> {
    let (base, _) = build("words:5000")?;
    let handle_client = 777_000_123u64;
    // Wariant a: 64 KiB pisane w kilku dużych kawałkach + usuwanie cudzego tekstu.
    // Wariant b (najgorszy): pojedyncze znaki w losowych miejscach, każdy osobny blok.
    for (name, single_chars) in [("kawalki", false), ("pojedyncze_znaki", true)] {
        let doc = doc_with_client(handle_client);
        doc.transact_mut().apply_update(Update::decode_v1(&base)?)?;
        let sv0 = doc.transact().state_vector();
        let body = doc.get_or_insert_xml_fragment("body");
        let mut rng = Rng(0x9e3779b97f4a7c15);
        let mut produced;
        loop {
            {
                let mut txn = doc.transact_mut();
                let n = body.len(&txn);
                let i = rng.below(n as u64) as u32;
                if let Some(XmlOut::Element(e)) = body.get(&txn, i) {
                    if let Some(XmlOut::Text(xt)) = e.get(&txn, 0) {
                        let len = xt.len(&txn);
                        if single_chars {
                            let pos = rng.below(len as u64 + 1) as u32;
                            xt.insert(&mut txn, pos, "ż");
                        } else {
                            let pos = rng.below(len as u64 + 1) as u32;
                            xt.insert(&mut txn, pos, "nowy tekst wpisany przez uczestnika ");
                            if len > 20 && rng.below(4) == 0 {
                                let d = rng.below(len as u64 - 10) as u32;
                                xt.remove_range(&mut txn, d, 5);
                            }
                        }
                    }
                }
            }
            let upd = doc.transact().encode_diff_v1(&sv0);
            produced = upd;
            if produced.len() >= 64 * 1024 {
                break;
            }
        }
        let mut times = vec![];
        let mut res = (false, 0, 0);
        for _ in 0..200 {
            let t0 = Instant::now();
            res = check_client(&produced, handle_client)?;
            times.push(t0.elapsed().as_secs_f64() * 1e3);
        }
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        println!(
            "K5 {name}: porcja {} B, wstawienia tylko spod klienta uchwytu={}, zakresy wstawień={}, zakresy usunięć={}, decode+sprawdzenie mean={:.3} ms p99={:.3} ms",
            produced.len(), res.0, res.1, res.2, mean, pct(&mut times, 0.99)
        );
        // Porcja z cudzym identyfikatorem musi zostać wykryta.
        let (wrong, _, _) = check_client(&produced, handle_client + 1)?;
        println!("K5 {name}: ta sama porcja sprawdzana jako inny klient -> zgodna={wrong} (oczekiwane false)");
    }
    // Porcja mieszana: wstawienie spod obcego klienta doklejone do porcji uchwytu.
    let (base, _) = build("k1")?;
    let a = doc_with_client(5);
    a.transact_mut().apply_update(Update::decode_v1(&base)?)?;
    let sv0 = a.transact().state_vector();
    a.get_or_insert_text("title").insert(&mut a.transact_mut(), 0, "A");
    let ua = a.transact().encode_diff_v1(&sv0);
    let b = doc_with_client(6);
    b.transact_mut().apply_update(Update::decode_v1(&base)?)?;
    b.get_or_insert_text("title").insert(&mut b.transact_mut(), 0, "B");
    let ub = b.transact().encode_diff_v1(&sv0);
    let mixed = yrs::merge_updates_v1([ua.as_slice(), ub.as_slice()])?;
    let (ok, _, _) = check_client(&mixed, 5)?;
    println!("K5 mieszana: porcja z wstawieniem klienta 6 sprawdzana dla 5 -> zgodna={ok} (oczekiwane false)");
    Ok(())
}

// ---------------------------------------------------------------------------
// K6: porcje oczekujące na brakujących poprzedników
// ---------------------------------------------------------------------------

fn pending_bytes(doc: &Doc) -> (usize, usize, String) {
    let txn = doc.transact();
    let st = txn.store();
    let pu = st.pending_update().map(|p| p.update.encode_v1().len()).unwrap_or(0);
    let missing = st
        .pending_update()
        .map(|p| format!("{:?}", p.missing))
        .unwrap_or_else(|| "-".into());
    let pds = st.pending_ds().map(|d| d.encode_v1().len()).unwrap_or(0);
    (pu, pds, missing)
}

fn k6() -> Res<()> {
    let (base, _) = build("k1")?;
    let writer = doc_with_client(4242);
    writer.transact_mut().apply_update(Update::decode_v1(&base)?)?;
    let title = writer.get_or_insert_text("title");
    let body = writer.get_or_insert_xml_fragment("body");
    let mut chain = vec![];
    let mut sv = writer.transact().state_vector();
    for i in 0..50 {
        {
            let mut txn = writer.transact_mut();
            title.insert(&mut txn, 0, &format!("x{i}"));
            let n = body.len(&txn);
            let p = body.insert(&mut txn, n, XmlElementPrelim::empty("paragraph"));
            p.insert(&mut txn, 0, XmlTextPrelim::new("a".repeat(20_000)));
        }
        let u = writer.transact().encode_diff_v1(&sv);
        sv = writer.transact().state_vector();
        chain.push(u);
    }
    // Usunięcie w ostatniej porcji wskazuje strukturę z porcji 0 (brakującej).
    {
        let mut txn = writer.transact_mut();
        title.remove_range(&mut txn, 0, 2);
    }
    chain.push(writer.transact().encode_diff_v1(&sv));

    let reader = new_doc();
    reader.transact_mut().apply_update(Update::decode_v1(&base)?)?;
    // Dostarczamy wszystko oprócz porcji 0.
    let mut sum_in = 0usize;
    for (i, u) in chain.iter().enumerate().skip(1) {
        sum_in += u.len();
        let t0 = Instant::now();
        reader.transact_mut().apply_update(Update::decode_v1(u)?)?;
        let ap = t0.elapsed().as_secs_f64() * 1e3;
        if i == 1 || i == 25 || i == chain.len() - 1 {
            let t1 = Instant::now();
            let (pu, pds, missing) = pending_bytes(&reader);
            let meas = t1.elapsed().as_secs_f64() * 1e3;
            println!(
                "K6 po porcji {i}: wejście razem {sum_in} B, pending.update {pu} B, pending_ds {pds} B, missing {missing}, apply {ap:.2} ms, pomiar rozmiaru {meas:.2} ms"
            );
        }
    }
    let title_r = reader.get_or_insert_text("title");
    println!("K6 tytuł przed dostarczeniem brakującej: {:?}", title_r.get_string(&reader.transact()));
    let t0 = Instant::now();
    reader.transact_mut().apply_update(Update::decode_v1(&chain[0])?)?;
    let ap = t0.elapsed().as_secs_f64() * 1e3;
    let (pu, pds, _) = pending_bytes(&reader);
    let same = dump_doc(&reader) == dump_doc(&writer);
    println!(
        "K6 po dostarczeniu brakującej: pending.update {pu} B, pending_ds {pds} B, apply {ap:.2} ms, dokument równy piszącemu={same}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// K9: wydajność po stronie Core
// ---------------------------------------------------------------------------

fn materialize(doc: &Doc) -> String {
    // Przybliżenie materializacji: przejście drzewa i złożenie tekstu ze znacznikami.
    let body = doc.get_or_insert_xml_fragment("body");
    let txn = doc.transact();
    let mut out = String::new();
    fn walk<T: ReadTxn>(txn: &T, n: &XmlOut, out: &mut String) {
        match n {
            XmlOut::Text(xt) => {
                for d in xt.diff(txn, yrs::types::text::YChange::identity) {
                    let strong = d.attributes.as_ref().map(|a| a.contains_key("strong")).unwrap_or(false);
                    if strong {
                        out.push_str("**");
                    }
                    if let Out::Any(Any::String(s)) = &d.insert {
                        out.push_str(s);
                    }
                    if strong {
                        out.push_str("**");
                    }
                }
            }
            XmlOut::Element(e) => {
                if e.tag().as_ref() == "heading" {
                    out.push_str("## ");
                }
                for c in e.children(txn) {
                    walk(txn, &c, out);
                }
                out.push_str("\n\n");
            }
            XmlOut::Fragment(_) => {}
        }
    }
    for c in body.children(&txn) {
        walk(&txn, &c, &mut out);
    }
    out
}

fn k9() -> Res<()> {
    for words in [1000usize, 5000, 20000, 170000] {
        let (state, _) = build(&format!("words:{words}"))?;
        let mut times = vec![];
        let mut mat = vec![];
        let mut md_len = 0;
        for _ in 0..30 {
            let t0 = Instant::now();
            let d = new_doc();
            d.transact_mut().apply_update(Update::decode_v1(&state)?)?;
            times.push(t0.elapsed().as_secs_f64() * 1e3);
            let t1 = Instant::now();
            let md = materialize(&d);
            mat.push(t1.elapsed().as_secs_f64() * 1e3);
            md_len = md.len();
        }
        println!(
            "K9 Core wczytanie stanu {words} słów ({} B porcji): p50={:.2} ms p95={:.2} ms; materializacja ({} B md) p50={:.2} ms p95={:.2} ms",
            state.len(), pct(&mut times.clone(), 0.5), pct(&mut times, 0.95), md_len, pct(&mut mat.clone(), 0.5), pct(&mut mat, 0.95)
        );
    }
    // Dokument "z życia": pisany słowo po słowie przez dwóch klientów na przemian,
    // z poprawkami (usunięcia), więc stan ma wiele małych struktur.
    for words in [1000usize, 5000, 20000] {
        let a = doc_with_client(11);
        let b = doc_with_client(12);
        let mut rng = Rng(777);
        let ba = a.get_or_insert_xml_fragment("body");
        {
            let mut txn = a.transact_mut();
            for _ in 0..(words / 50).max(1) {
                let n = ba.len(&txn);
                let p = ba.insert(&mut txn, n, XmlElementPrelim::empty("paragraph"));
                p.insert(&mut txn, 0, XmlTextPrelim::new(""));
            }
        }
        let st = a.transact().encode_state_as_update_v1(&StateVector::default());
        b.transact_mut().apply_update(Update::decode_v1(&st)?)?;
        for w in 0..words {
            let (d, o) = if w % 2 == 0 { (&a, &b) } else { (&b, &a) };
            let sv = d.transact().state_vector();
            {
                let body = d.get_or_insert_xml_fragment("body");
                let mut txn = d.transact_mut();
                let n = body.len(&txn);
                if let Some(XmlOut::Element(e)) = body.get(&txn, rng.below(n as u64) as u32) {
                    if let Some(XmlOut::Text(xt)) = e.get(&txn, 0) {
                        let l = xt.len(&txn);
                        let pos = rng.below(l as u64 + 1) as u32;
                        xt.insert(&mut txn, pos, "słówko ");
                        if rng.below(10) == 0 && l > 3 {
                            xt.remove_range(&mut txn, rng.below(l as u64 - 2) as u32, 2);
                        }
                    }
                }
            }
            let u = d.transact().encode_diff_v1(&sv);
            o.transact_mut().apply_update(Update::decode_v1(&u)?)?;
        }
        let state = a.transact().encode_state_as_update_v1(&StateVector::default());
        let mut times = vec![];
        let mut mat = vec![];
        for _ in 0..30 {
            let t0 = Instant::now();
            let d = new_doc();
            d.transact_mut().apply_update(Update::decode_v1(&state)?)?;
            times.push(t0.elapsed().as_secs_f64() * 1e3);
            let t1 = Instant::now();
            let _ = materialize(&d);
            mat.push(t1.elapsed().as_secs_f64() * 1e3);
        }
        std::fs::write(format!("out/typed-{words}.bin"), &state)?;
        println!(
            "K9 Core dokument pisany słowo po słowie (2 klientów) {words} słów ({} B stanu): wczytanie p50={:.2} ms p95={:.2} ms; materializacja p95={:.2} ms",
            state.len(), pct(&mut times.clone(), 0.5), pct(&mut times, 0.95), pct(&mut mat, 0.95)
        );
    }
    // Scalenie 1000 porcji (sesja pisania: 1000 transakcji po kilka znaków).
    let (base, _) = build("words:5000")?;
    let w = doc_with_client(99);
    w.transact_mut().apply_update(Update::decode_v1(&base)?)?;
    let body = w.get_or_insert_xml_fragment("body");
    let mut ups = vec![];
    let mut rng = Rng(12345);
    for _ in 0..1000 {
        let sv = w.transact().state_vector();
        {
            let mut txn = w.transact_mut();
            let n = body.len(&txn);
            if let Some(XmlOut::Element(e)) = body.get(&txn, rng.below(n as u64) as u32) {
                if let Some(XmlOut::Text(xt)) = e.get(&txn, 0) {
                    let l = xt.len(&txn);
                    xt.insert(&mut txn, rng.below(l as u64 + 1) as u32, "abc ");
                }
            }
        }
        ups.push(w.transact().encode_diff_v1(&sv));
    }
    let total: usize = ups.iter().map(|u| u.len()).sum();
    let t0 = Instant::now();
    let merged = yrs::merge_updates_v1(ups.iter().map(|u| u.as_slice()))?;
    let merge_ms = t0.elapsed().as_secs_f64() * 1e3;
    let t1 = Instant::now();
    let d = new_doc();
    d.transact_mut().apply_update(Update::decode_v1(&base)?)?;
    let load_base = t1.elapsed().as_secs_f64() * 1e3;
    let t2 = Instant::now();
    for u in &ups {
        d.transact_mut().apply_update(Update::decode_v1(u)?)?;
    }
    let apply_each = t2.elapsed().as_secs_f64() * 1e3;
    let t3 = Instant::now();
    let st = d.transact().encode_state_as_update_v1(&StateVector::default());
    let enc = t3.elapsed().as_secs_f64() * 1e3;
    println!(
        "K9 Core 1000 porcji ({total} B): merge_updates_v1={merge_ms:.2} ms -> {} B; wczytanie bazy {load_base:.2} ms + zastosowanie 1000 porcji po kolei={apply_each:.2} ms; zakodowanie scalonego stanu {enc:.2} ms ({} B)",
        merged.len(), st.len()
    );
    // Materializacja 1 MiB markdownu.
    let (big, _) = build("words:150000")?;
    let d = new_doc();
    d.transact_mut().apply_update(Update::decode_v1(&big)?)?;
    let mut ms = vec![];
    let mut len = 0;
    for _ in 0..10 {
        let t0 = Instant::now();
        len = materialize(&d).len();
        ms.push(t0.elapsed().as_secs_f64() * 1e3);
    }
    println!("K9 Core materializacja {len} B: p50={:.2} ms p95={:.2} ms", pct(&mut ms.clone(), 0.5), pct(&mut ms, 0.95));
    Ok(())
}

// ---------------------------------------------------------------------------
// Polecenia
// ---------------------------------------------------------------------------

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    match cmd {
        // build <wariant> <plik>: pierwsza porcja; drukuje client_id i sha256
        "build" => {
            let (bytes, client) = build(&args[2])?;
            std::fs::write(&args[3], &bytes)?;
            let h = Sha256::digest(&bytes);
            println!("{} {} {}", client, bytes.len(), hex(&h));
        }
        // dump <plik...>: zastosowanie porcji po kolei i zrzut kanoniczny
        "dump" => {
            let doc = load(&args[2..])?;
            println!("{}", serde_json::to_string(&dump_doc(&doc))?);
        }
        // sv <wyjście> <plik...>: wektor stanu dokumentu z porcji
        "sv" => {
            let doc = load(&args[3..])?;
            std::fs::write(&args[2], sv_of(&doc))?;
        }
        // diff <sv> <wyjście> <plik...>: różnica względem cudzego wektora stanu
        "diff" => {
            let doc = load(&args[4..])?;
            let sv = StateVector::decode_v1(&std::fs::read(&args[2])?)?;
            std::fs::write(&args[3], doc.transact().encode_diff_v1(&sv))?;
        }
        // edit <wyjście> <plik...>: zmiany po stronie yrs (klient 31337) jako porcja względem wejścia
        "edit" => {
            let src = load(&args[3..])?;
            let doc = doc_with_client(31337);
            let st = src.transact().encode_state_as_update_v1(&StateVector::default());
            doc.transact_mut().apply_update(Update::decode_v1(&st)?)?;
            let sv0 = doc.transact().state_vector();
            {
                let body = doc.get_or_insert_xml_fragment("body");
                let title = doc.get_or_insert_text("title");
                let mut txn = doc.transact_mut();
                title.insert(&mut txn, 0, "[yrs] ");
                let p = body.insert(&mut txn, 0, XmlElementPrelim::empty("paragraph"));
                let xt = p.insert(&mut txn, 0, XmlTextPrelim::new(""));
                xt.insert(&mut txn, 0, "dopisane w yrs ");
                let mut a = Attrs::new();
                a.insert(Arc::from("em"), empty_map());
                xt.insert_with_attributes(&mut txn, 15, "kursywa", a);
                // Usunięcie drugiego bloku (cudza struktura).
                body.remove_range(&mut txn, 2, 1);
            }
            std::fs::write(&args[2], doc.transact().encode_diff_v1(&sv0))?;
        }
        // merge <wyjście> <plik...>: merge_updates_v1
        "merge" => {
            let parts: Vec<Vec<u8>> = args[3..].iter().map(std::fs::read).collect::<Result<_, _>>()?;
            std::fs::write(&args[2], yrs::merge_updates_v1(parts.iter().map(|p| p.as_slice()))?)?;
        }
        // state <wyjście> <plik...>: pełny stan po GC yrs (domyślne opcje)
        "state" => {
            let doc = load(&args[3..])?;
            std::fs::write(&args[2], doc.transact().encode_state_as_update_v1(&StateVector::default()))?;
        }
        // gcedit <wyjście> <plik...>: yrs (klient 4040) wstawia i usuwa tekst (do GC), zwraca pełny stan
        "gcedit" => {
            let src = load(&args[3..])?;
            let doc = doc_with_client(4040);
            let st = src.transact().encode_state_as_update_v1(&StateVector::default());
            doc.transact_mut().apply_update(Update::decode_v1(&st)?)?;
            let body = doc.get_or_insert_xml_fragment("body");
            for i in 0..20 {
                let mut txn = doc.transact_mut();
                let p = body.insert(&mut txn, 0, XmlElementPrelim::empty("paragraph"));
                p.insert(&mut txn, 0, XmlTextPrelim::new(format!("tymczasowy yrs {i}")));
                drop(txn);
                if i % 2 == 0 {
                    let mut txn = doc.transact_mut();
                    body.remove_range(&mut txn, 0, 1);
                }
            }
            {
                let mut txn = doc.transact_mut();
                let p = body.insert(&mut txn, 0, XmlElementPrelim::empty("paragraph"));
                p.insert(&mut txn, 0, XmlTextPrelim::new("trwały yrs"));
            }
            std::fs::write(&args[2], doc.transact().encode_state_as_update_v1(&StateVector::default()))?;
        }
        // k2: determinizm w obrębie procesu (dwie budowy); między procesami porównuje skrypt
        "k2" => {
            for v in ["k1", "hashmap"] {
                let (a, _) = build(v)?;
                let (b, _) = build(v)?;
                println!("K2 {v}: w procesie identyczne={} ({} B) sha={}", a == b, a.len(), hex(&Sha256::digest(&a)));
            }
        }
        "k5" => k5()?,
        "k6" => k6()?,
        "k9" => k9()?,
        _ => {
            eprintln!("polecenia: build dump sv diff edit merge state gcedit k2 k5 k6 k9");
            std::process::exit(2);
        }
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

