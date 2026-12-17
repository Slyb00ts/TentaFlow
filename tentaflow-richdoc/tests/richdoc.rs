// =============================================================================
// File: tests/richdoc.rs - durable contracts of the note converter: lossless
//       markdown on the corpus (canonical files byte for byte, others
//       normalized once), Yjs round trip, golden bytes of the first update
//       (plan A.3.2) and markdown writes that keep concurrent edits.
// Example: cargo test -p tentaflow-richdoc
//          RICHDOC_WRITE_GOLDEN=1 cargo test -p tentaflow-richdoc golden
// =============================================================================

use std::fs;
use std::path::{Path, PathBuf};

use tentaflow_richdoc::model::{Block, Doc, Inline, Marks, Size, WikiTarget};
use tentaflow_richdoc::{
    apply_markdown, from_ydoc, initial_update, new_ydoc, parse, plain_text, serialize, to_ydoc,
    MarkdownEdit, Order,
};
use yrs::updates::decoder::Decode;
use yrs::{GetString, ReadTxn, StateVector, Text, Transact, Update, XmlFragment, XmlOut};

fn corpus(dir: &str) -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(dir);
    let mut files: Vec<PathBuf> = fs::read_dir(&root)
        .expect("corpus dir")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    files
        .into_iter()
        .map(|p| {
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            (name, fs::read_to_string(&p).expect("read corpus file"))
        })
        .collect()
}

fn ydoc_round_trip(name: &str, md: &str) {
    let doc = parse(md);
    let ydoc = new_ydoc(None);
    to_ydoc(&mut ydoc.transact_mut(), "Tytuł", &doc, Order::Forward);
    // Through bytes, as another node would see it.
    let bytes = ydoc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    let other = new_ydoc(None);
    other
        .transact_mut()
        .apply_update(Update::decode_v1(&bytes).expect("decode"))
        .expect("apply");
    let (title, back) = from_ydoc(&other.transact()).expect("from_ydoc");
    assert_eq!(title, "Tytuł");
    assert_eq!(back, doc, "{name}: Yjs round trip changed the document");
}

#[test]
fn corpus_round_trip() {
    let canonical = corpus("canonical");
    assert!(canonical.len() >= 5);
    // The caption of an image is its `title`: the corpus must keep one with
    // a width beside it, so both survive markdown and Yjs.
    assert!(
        canonical
            .iter()
            .any(|(_, md)| parse(md).blocks.iter().any(|b| matches!(
                b,
                Block::Image(img) if img.title.is_some() && img.width.is_some()
            ))),
        "the canonical corpus holds an image with a caption and a width"
    );
    for (name, md) in &canonical {
        let out = serialize(&parse(md));
        assert_eq!(
            out, *md,
            "{name}: canonical file must serialize back byte for byte"
        );
        ydoc_round_trip(name, md);
    }
    for (name, md) in &corpus("normalize") {
        let doc = parse(md);
        let once = serialize(&doc);
        assert_ne!(once, *md, "{name}: belongs to the canonical corpus");
        assert_eq!(
            parse(&once),
            doc,
            "{name}: normalization changed the document"
        );
        assert_eq!(
            serialize(&parse(&once)),
            once,
            "{name}: second serialization differs"
        );
        ydoc_round_trip(name, md);
    }
}

/// Text run with marks spelled by letters: S strong, E em, U underline,
/// K strike, H highlight, C code.
fn run(text: &str, flags: &str) -> Inline {
    let has = |c| flags.contains(c);
    Inline::Text {
        text: text.into(),
        marks: Marks {
            strong: has('S'),
            em: has('E'),
            underline: has('U'),
            strike: has('K'),
            highlight: has('H'),
            code: has('C'),
            ..Marks::default()
        },
    }
}

/// Minimal documents a random generator found where the second save
/// changed the bytes of the first (Core rewrites the note on every save) or
/// the text itself changed: delimiters the parser does not read as marks,
/// escapes that depend on what follows, blank lines inside a paragraph.
#[test]
fn serialization_is_a_fixpoint() {
    let wiki = || {
        Inline::WikiLink(WikiTarget {
            target: "Cel".into(),
            anchor: None,
            label: None,
        })
    };
    let cases: Vec<Vec<Inline>> = vec![
        vec![run("=", "E"), run("ż", "")],
        vec![run("}", "E"), run("+", "S"), run("*", "SE")],
        vec![run("n", "SE"), run("b", "SUK"), run("*", "SE")],
        vec![run("ż", "UH"), run(";", "H")],
        vec![run(" (", "HC")],
        vec![run("===n", "H")],
        vec![run("\\", ""), run(" ", "E"), run("&", "E")],
        vec![run("<", ""), run(" .", "S")],
        vec![run("<.@n>", "")],
        vec![run("!", "S"), wiki()],
        vec![wiki(), run("()", "")],
        vec![run(" ", ""), Inline::Mention("jan".into())],
        vec![Inline::HardBreak, run("* ", "")],
        vec![run("a\n\n+", "S")],
        // Read back with the span outside the strong run: only the second
        // rendering is the fixpoint.
        vec![
            run(" ", "S"),
            Inline::Text {
                text: "ż".into(),
                marks: Marks {
                    strong: true,
                    size: Some(Size::L),
                    ..Marks::default()
                },
            },
        ],
    ];
    for content in cases {
        let doc = Doc {
            blocks: vec![Block::Paragraph(content)],
        };
        let out = serialize(&doc);
        assert_eq!(serialize(&parse(&out)), out, "{doc:?}");
        let words = |d: &Doc| {
            plain_text(d)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(words(&parse(&out)), words(&doc), "{out:?}");
        // Atoms stay atoms of the same kind (a mention is not demoted to
        // text, a wiki link is not promoted to an embed).
        let atoms = |d: &Doc| match &d.blocks[..] {
            [Block::Paragraph(c)] => c
                .iter()
                .filter(|i| !matches!(i, Inline::Text { .. } | Inline::HardBreak))
                .cloned()
                .collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(atoms(&parse(&out)), atoms(&doc), "{out:?}");
    }
}

/// Notes of the golden vector; `link-title` holds a mark whose attributes
/// are a map with two keys, which yrs alone encodes in random order.
const GOLDEN: &[(&str, &str, &str, &str)] = &[
    (
        "polish",
        "note-0001",
        "Zażółć gęślą jaźń",
        "# Gęś\n\nŻółw **idzie** do [[Łodzi]] #podróż i ==pędzi==.\n",
    ),
    (
        "blocks",
        "note-0002",
        "Bloki",
        "- [x] zrobione\n- [ ] do zrobienia\n\n```rust\nfn main() {}\n```\n\n> [!NOTE]\n> uwaga\n",
    ),
    (
        "table",
        "note-0003",
        "Tabela",
        "| A | B |\n| :--- | ---: |\n| 1 | `x` |\n\n![obraz](att:abc){width=320}\n",
    ),
    (
        "link-title",
        "note-0004",
        "Link",
        "[strona](https://example.com \"Tytuł\") i [bez](https://example.com/b)\n",
    ),
];

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

#[test]
fn golden_initial_update() {
    let write = std::env::var_os("RICHDOC_WRITE_GOLDEN").is_some();
    let mut ids = String::new();
    for (name, note_id, title, md) in GOLDEN {
        let init = initial_update(note_id, title, md);
        // Every build gives the same bytes: a peer's row and this node's
        // are one row, a two-key map included.
        for _ in 0..100 {
            let again = initial_update(note_id, title, md);
            assert_eq!(
                (&again.row_id, again.client_id, &again.data),
                (&init.row_id, init.client_id, &init.data)
            );
        }
        ids.push_str(&format!("{name} {} {}\n", init.client_id, init.row_id));
        let path = golden_dir().join(format!("{name}.bin"));
        if write {
            fs::write(&path, &init.data).expect("write golden");
            continue;
        }
        let golden = fs::read(&path).expect("golden file; regenerate with RICHDOC_WRITE_GOLDEN=1");
        assert!(
            init.data == golden,
            "{name}: first-update bytes changed (yrs or converter change)"
        );
        // The update holds the note as written.
        let doc = new_ydoc(None);
        doc.transact_mut()
            .apply_update(Update::decode_v1(&init.data).expect("decode"))
            .expect("apply");
        let (t, body) = from_ydoc(&doc.transact()).expect("from_ydoc");
        assert_eq!((t.as_str(), body), (*title, parse(md)));
    }
    let ids_path = golden_dir().join("ids.txt");
    if write {
        fs::write(&ids_path, &ids).expect("write ids");
    } else {
        assert_eq!(
            fs::read_to_string(&ids_path).expect("ids.txt"),
            ids,
            "client id / row id formula changed"
        );
    }
}

// -----------------------------------------------------------------------------
// apply_markdown
// -----------------------------------------------------------------------------

fn doc_from(md: &str, client: u64) -> yrs::Doc {
    let d = new_ydoc(Some(client));
    to_ydoc(&mut d.transact_mut(), "T", &parse(md), Order::Forward);
    d
}

fn fork(src: &yrs::Doc, client: u64) -> yrs::Doc {
    let d = new_ydoc(Some(client));
    let state = src
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    d.transact_mut()
        .apply_update(Update::decode_v1(&state).expect("decode"))
        .expect("apply");
    d
}

fn sync(a: &yrs::Doc, b: &yrs::Doc) {
    let to_b = a.transact().encode_diff_v1(&b.transact().state_vector());
    let to_a = b.transact().encode_diff_v1(&a.transact().state_vector());
    b.transact_mut()
        .apply_update(Update::decode_v1(&to_b).expect("decode"))
        .expect("apply");
    a.transact_mut()
        .apply_update(Update::decode_v1(&to_a).expect("decode"))
        .expect("apply");
}

fn md_of(d: &yrs::Doc) -> String {
    serialize(&from_ydoc(&d.transact()).expect("from_ydoc").1)
}

/// The user types into the text of top-level block `block` (first text
/// child) at UTF-16 offset `at`, as the editor would.
fn user_types(d: &yrs::Doc, block: u32, at: u32, text: &str) {
    let body = d.get_or_insert_xml_fragment("body");
    let mut txn = d.transact_mut();
    let Some(XmlOut::Element(el)) = body.get(&txn, block) else {
        panic!("block {block}")
    };
    let Some(XmlOut::Text(t)) = el.get(&txn, 0) else {
        panic!("text of block {block}")
    };
    t.insert(&mut txn, at, text);
}

/// Regression (P9b): a note created or replaced with empty text held a body
/// without blocks, which the schema (`doc` = `block+`) refuses, so creating a
/// note from a link to a missing one failed as unreadable.
#[test]
fn an_empty_body_is_one_empty_paragraph() {
    let created = doc_from("", 7);
    let replaced = doc_from("Tekst.\n", 7);
    apply_markdown(&mut replaced.transact_mut(), MarkdownEdit::Replace("")).expect("apply");
    for d in [created, replaced] {
        tentaflow_richdoc::check_schema(&d.transact()).expect("schema");
        assert_eq!(
            from_ydoc(&d.transact()).expect("read").1.blocks,
            vec![Block::Paragraph(Vec::new())]
        );
    }
}

#[test]
fn replace_without_concurrency_yields_the_new_document() {
    let cases = [
        ("Ala ma kota.\n", "Ala ma **dużego** kota #zwierzęta.\n"),
        (
            "Zażółć #tag gęślą jaźń.\n\n- a\n- b\n",
            "Zażółć gęślą [[Jaźń]] i #tag.\n\n- a\n- c\n- b\n\n## Nowy\n",
        ),
        (
            "# Tytuł\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n",
            "## Tytuł\n\n| A | B |\n| --- | --- |\n| 1 | 3 |\n| 4 | 5 |\n",
        ),
        (
            "Tekst z [linkiem](https://a.pl) w środku.\n",
            "Tekst z linkiem w środku.\n\n---\n",
        ),
    ];
    for (base, new) in cases {
        let d = doc_from(base, 7);
        apply_markdown(&mut d.transact_mut(), MarkdownEdit::Replace(new)).expect("apply");
        assert_eq!(
            from_ydoc(&d.transact()).expect("read").1,
            parse(new),
            "{base:?} -> {new:?}"
        );
    }
}

#[test]
fn diff_preserves_concurrent_edit() {
    let base =
        "Pierwszy akapit z literówką.\n\nDrugi akapit, który ktoś pisze.\n\nTrzeci akapit.\n";
    let core = doc_from(base, 11);
    let browser = fork(&core, 12);
    // Browser: the user appends to the second paragraph and inserts in the
    // middle of the first one, before the agent's write arrives.
    user_types(
        &browser,
        1,
        "Drugi akapit, który ktoś pisze".encode_utf16().count() as u32,
        " dalej",
    );
    user_types(
        &browser,
        0,
        "Pierwszy".encode_utf16().count() as u32,
        " długi",
    );
    // Core: an agent fixes the typo at the end of paragraph one, removes
    // paragraph three and adds a list.
    let new = "Pierwszy akapit z literówką poprawioną.\n\nDrugi akapit, który ktoś pisze.\n\n- nowy punkt\n";
    apply_markdown(&mut core.transact_mut(), MarkdownEdit::Replace(new)).expect("apply");
    sync(&core, &browser);
    let expected = "Pierwszy długi akapit z literówką poprawioną.\n\nDrugi akapit, który ktoś pisze dalej.\n\n- nowy punkt\n";
    assert_eq!(md_of(&core), expected);
    assert_eq!(md_of(&browser), expected);
}

#[test]
fn append_keeps_concurrent_edit_and_title_diff() {
    let core = doc_from("Notatka.\n", 21);
    let browser = fork(&core, 22);
    user_types(&browser, 0, 0, "Moja ");
    {
        let mut txn = core.transact_mut();
        apply_markdown(
            &mut txn,
            MarkdownEdit::Append("## Dopisane\n\n- [ ] zadanie\n"),
        )
        .expect("append");
        tentaflow_richdoc::set_title(&mut txn, "Tytuł zmieniony");
    }
    {
        let title = browser.get_or_insert_text("title");
        let mut txn = browser.transact_mut();
        title.insert(&mut txn, 0, "Nowy ");
    }
    sync(&core, &browser);
    assert_eq!(
        md_of(&browser),
        "Moja Notatka.\n\n## Dopisane\n\n- [ ] zadanie\n"
    );
    let title = core.get_or_insert_text("title");
    assert_eq!(title.get_string(&core.transact()), "Nowy Tytuł zmieniony");
    assert_eq!(md_of(&core), md_of(&browser));
}
