// =============================================================================
// File: ydoc.rs - document model <-> Yjs document in the y-prosemirror layout:
//       one XmlElement per node (name = node type, attributes = node attrs),
//       XmlText runs for text with marks as formatting attributes (key = mark
//       name, value = attrs map, `{}` without attrs). Roots: `meta` (map with
//       `schema`), `title` (Y.Text), `body` (XmlFragment).
//       Deterministic writing (plan A.3.2, P0 K2): attributes one at a time in
//       key order, text first and then `format` with one key per call in
//       (key, start) order, null values never written, and the first
//       update encoded with maps in key order (`SortedEncoder`), so its
//       bytes are reproducible.
// Example: let note = initial_update("n1", "Plan", "# Plan\n");
// =============================================================================

use std::collections::HashMap;
use std::sync::Arc;

use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};
use yrs::encoding::write::Write;
use yrs::types::text::YChange;
use yrs::types::Attrs as YAttrs;
use yrs::updates::encoder::{Encoder, EncoderV1};
use yrs::{
    Any, ClientID, Doc as YDoc, GetString, Map, OffsetKind, Options, Out, ReadTxn, StateVector,
    Text, Transact, TransactionMut, WriteTxn, Xml, XmlElementPrelim, XmlElementRef, XmlFragment,
    XmlOut, XmlTextPrelim, XmlTextRef,
};

use crate::markdown::parse;
use crate::model::{
    Align, Block, CalloutKind, Color, Doc, Image, Inline, Link, ListItem, Marks, Size, Table,
    TaskItem, WikiTarget,
};
use crate::schema::{
    content_fits, content_of, mark_name, names::*, node_spec, NodeKind, SCHEMA_VERSION,
};
use crate::RichdocError;

/// Root names of a note document.
pub const META: &str = "meta";
pub const TITLE: &str = "title";
pub const BODY: &str = "body";

/// Attributes or marks sorted by name, without null values.
pub(crate) type AttrList = Vec<(&'static str, Any)>;

/// Generic tree in the Yjs layout; the diff and the writer work on it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct YNode {
    pub tag: &'static str,
    pub attrs: AttrList,
    pub kids: Kids,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Kids {
    Leaf,
    Blocks(Vec<YNode>),
    Inline(Vec<Piece>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Piece {
    Text(String, AttrList),
    Atom(YNode),
}

/// A Yjs document configured like every document of the platform: offsets
/// in UTF-16 units as in Yjs (byte offsets broke Polish text, P0 K1).
pub fn new_ydoc(client_id: Option<u64>) -> YDoc {
    let mut options = match client_id {
        Some(id) => Options::with_client_id(ClientID::new(id)),
        None => Options::default(),
    };
    options.offset_kind = OffsetKind::Utf16;
    YDoc::with_options(options)
}

/// Writes `meta`, `title` and `body` of a note into empty roots, in that
/// order, deterministically for a given `order`.
pub fn to_ydoc(txn: &mut TransactionMut, title: &str, doc: &Doc, order: Order) {
    let meta = txn.get_or_insert_map(META);
    meta.insert(txn, "schema", Any::from(i64::from(SCHEMA_VERSION)));
    let title_text = txn.get_or_insert_text(TITLE);
    title_text.insert(txn, 0, title);
    let body = txn.get_or_insert_xml_fragment(BODY);
    write_nodes(txn, &body, 0, &body_nodes(doc), order);
}

/// Title and body of a note document. Unknown node types or marks are an
/// error: converting them would silently drop content.
pub fn from_ydoc<T: ReadTxn>(txn: &T) -> Result<(String, Doc), RichdocError> {
    let title = txn
        .get_text(TITLE)
        .map(|t| t.get_string(txn))
        .unwrap_or_default();
    let nodes = match txn.get_xml_fragment(BODY) {
        Some(body) => read_children(txn, &body)?,
        None => Vec::new(),
    };
    let blocks = nodes
        .iter()
        .map(node_block)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((title, Doc { blocks }))
}

/// Schema version stored in a document (`meta.schema`).
pub fn schema_version<T: ReadTxn>(txn: &T) -> Option<u32> {
    let meta = txn.get_map(META)?;
    match meta.get(txn, "schema")? {
        Out::Any(Any::Number(n)) => n.as_i64().and_then(|v| u32::try_from(v).ok()),
        _ => None,
    }
}

/// First update of a note that existed before collaborative editing
/// (plan A.3.2, variant D2 a).
#[derive(Debug, Clone)]
pub struct InitialUpdate {
    /// Client id derived from the note id and its content.
    pub client_id: u64,
    /// Row id of the update: hex [`fields_digest`] of
    /// ("tentaflow.notes.init.v1", note_id, title, md).
    pub row_id: String,
    /// Yjs v1 update of the whole document, maps in key order
    /// ([`SortedEncoder`]): the same bytes on every node.
    pub data: Vec<u8>,
}

const INIT_LABEL: &[u8] = b"tentaflow.notes.init.v1";

/// SHA-256 over fields, each written as its length (u64 big endian) and its
/// bytes, so no two different field lists hash the same input (a separator
/// byte could also stand inside a field). Every row id derived from content
/// (first update, update row, file) uses it.
pub fn fields_digest(fields: &[&[u8]]) -> [u8; 32] {
    let mut digest = Sha256::new();
    for field in fields {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field);
    }
    digest.finalize().into()
}

fn init_digest(note_id: &str, title: &str, md: &str) -> [u8; 32] {
    fields_digest(&[
        INIT_LABEL,
        note_id.as_bytes(),
        title.as_bytes(),
        md.as_bytes(),
    ])
}

/// Client id of the first update: `1 + (u64_be(digest[0..8]) & (2^53 - 2))`.
pub fn init_client_id(note_id: &str, title: &str, md: &str) -> u64 {
    let d = init_digest(note_id, title, md);
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[..8]);
    1 + (u64::from_be_bytes(b) & ((1u64 << 53) - 2))
}

/// Row id of the first update ([`InitialUpdate::row_id`]), without
/// building the update.
pub fn initial_row_id(note_id: &str, title: &str, md: &str) -> String {
    init_digest(note_id, title, md)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Builds the first update of a note from its stored title and markdown,
/// in one transaction.
pub fn initial_update(note_id: &str, title: &str, md: &str) -> InitialUpdate {
    let client_id = init_client_id(note_id, title, md);
    let ydoc = new_ydoc(Some(client_id));
    {
        let mut txn = ydoc.transact_mut();
        to_ydoc(&mut txn, title, &parse(md), Order::Forward);
    }
    let mut encoder = SortedEncoder(EncoderV1::new());
    ydoc.transact()
        .encode_diff(&StateVector::default(), &mut encoder);
    InitialUpdate {
        client_id,
        row_id: initial_row_id(note_id, title, md),
        data: encoder.to_vec(),
    }
}

/// lib0 v1 encoding with every map in key order. yrs writes an `Any::Map`
/// (an element attribute, a mark's attributes as JSON) in the order of a
/// randomly seeded `HashMap`, so the same document would encode differently
/// on two nodes. Everything else is `EncoderV1` itself.
struct SortedEncoder(EncoderV1);

impl Write for SortedEncoder {
    fn write_all(&mut self, buf: &[u8]) {
        self.0.write_all(buf)
    }
}

impl Encoder for SortedEncoder {
    fn to_vec(self) -> Vec<u8> {
        self.0.to_vec()
    }
    fn reset_ds_cur_val(&mut self) {
        self.0.reset_ds_cur_val()
    }
    fn write_ds_clock(&mut self, clock: u32) {
        self.0.write_ds_clock(clock)
    }
    fn write_ds_len(&mut self, len: u32) {
        self.0.write_ds_len(len)
    }
    fn write_left_id(&mut self, id: &yrs::ID) {
        self.0.write_left_id(id)
    }
    fn write_right_id(&mut self, id: &yrs::ID) {
        self.0.write_right_id(id)
    }
    fn write_client(&mut self, client: ClientID) {
        self.0.write_client(client)
    }
    fn write_info(&mut self, info: u8) {
        self.0.write_info(info)
    }
    fn write_parent_info(&mut self, is_y_key: bool) {
        self.0.write_parent_info(is_y_key)
    }
    fn write_type_ref(&mut self, info: u8) {
        self.0.write_type_ref(info)
    }
    fn write_len(&mut self, len: u32) {
        self.0.write_len(len)
    }
    fn write_any(&mut self, any: &Any) {
        write_sorted_any(&mut self.0, any)
    }
    fn write_json(&mut self, any: &Any) {
        // Writing JSON into memory fails only for a map key that is not a
        // string, which `Any` cannot hold.
        let json = serde_json::to_string(&SortedJson(any)).expect("Any serializes to JSON");
        self.0.write_string(&json)
    }
    fn write_key(&mut self, key: &str) {
        self.0.write_key(key)
    }
}

/// lib0 `Any` encoding (as `Any::encode`), maps in key order.
fn write_sorted_any<W: Write>(w: &mut W, any: &Any) {
    match any {
        Any::Map(entries) => {
            w.write_u8(118);
            w.write_var(entries.len() as u64);
            let mut keys: Vec<&String> = entries.keys().collect();
            keys.sort();
            for key in keys {
                w.write_string(key);
                write_sorted_any(w, &entries[key]);
            }
        }
        Any::Array(values) => {
            w.write_u8(117);
            w.write_var(values.len() as u64);
            for value in values.iter() {
                write_sorted_any(w, value);
            }
        }
        leaf => leaf.encode(w),
    }
}

/// `Any` as JSON (as `Any::to_json`), maps in key order.
struct SortedJson<'a>(&'a Any);

impl Serialize for SortedJson<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Any::Map(entries) => {
                let mut keys: Vec<&String> = entries.keys().collect();
                keys.sort();
                let mut map = serializer.serialize_map(Some(keys.len()))?;
                for key in keys {
                    map.serialize_entry(key, &SortedJson(&entries[key]))?;
                }
                map.end()
            }
            Any::Array(values) => {
                let mut seq = serializer.serialize_seq(Some(values.len()))?;
                for value in values.iter() {
                    seq.serialize_element(&SortedJson(value))?;
                }
                seq.end()
            }
            leaf => leaf.serialize(serializer),
        }
    }
}

// -----------------------------------------------------------------------------
// Model -> generic tree
// -----------------------------------------------------------------------------

fn sorted(mut attrs: Vec<(&'static str, Any)>) -> AttrList {
    attrs.retain(|(_, v)| !matches!(v, Any::Null | Any::Undefined));
    attrs.sort_by(|a, b| a.0.cmp(b.0));
    attrs
}

fn int(v: i64) -> Any {
    Any::from(v.min(9_007_199_254_740_991))
}

fn s(v: &str) -> Any {
    Any::from(v)
}

fn empty_map() -> Any {
    Any::Map(Arc::new(HashMap::new()))
}

fn map(entries: Vec<(&str, Any)>) -> Any {
    Any::Map(Arc::new(
        entries
            .into_iter()
            .filter(|(_, v)| !matches!(v, Any::Null | Any::Undefined))
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    ))
}

pub(crate) fn doc_nodes(doc: &Doc) -> Vec<YNode> {
    doc.blocks.iter().map(block_node).collect()
}

/// The blocks of a whole body: an empty document is one empty paragraph,
/// since the schema's `doc` holds `block+` and an empty body is refused as
/// unreadable (an editor would repair it by an edit of its own).
pub(crate) fn body_nodes(doc: &Doc) -> Vec<YNode> {
    if doc.blocks.is_empty() {
        return vec![block_node(&Block::Paragraph(Vec::new()))];
    }
    doc_nodes(doc)
}

fn el(tag: &'static str, attrs: Vec<(&'static str, Any)>, kids: Kids) -> YNode {
    YNode {
        tag,
        attrs: sorted(attrs),
        kids,
    }
}

fn blocks(bs: &[Block]) -> Kids {
    Kids::Blocks(bs.iter().map(block_node).collect())
}

fn text_kids(text: &str) -> Kids {
    if text.is_empty() {
        Kids::Inline(Vec::new())
    } else {
        Kids::Inline(vec![Piece::Text(text.to_string(), Vec::new())])
    }
}

fn block_node(b: &Block) -> YNode {
    match b {
        Block::Paragraph(c) => el(PARAGRAPH, vec![], inline_kids(c)),
        Block::Heading { level, content } => el(
            HEADING,
            vec![("level", int(i64::from(*level)))],
            inline_kids(content),
        ),
        Block::Blockquote(bs) => el(BLOCKQUOTE, vec![], blocks(bs)),
        Block::Callout { kind, blocks: bs } => {
            el(CALLOUT, vec![("kind", s(kind.as_str()))], blocks(bs))
        }
        Block::CodeBlock { language, text } => {
            el(CODE_BLOCK, vec![("language", s(language))], text_kids(text))
        }
        Block::BulletList(items) => el(BULLET_LIST, vec![], list_items(items)),
        Block::OrderedList { order, items } => el(
            ORDERED_LIST,
            vec![("order", int(i64::try_from(*order).unwrap_or(i64::MAX)))],
            list_items(items),
        ),
        Block::TaskList(items) => el(
            TASK_LIST,
            vec![],
            Kids::Blocks(
                items
                    .iter()
                    .map(|t| {
                        el(
                            TASK_ITEM,
                            vec![("checked", Any::Bool(t.checked))],
                            blocks(&t.blocks),
                        )
                    })
                    .collect(),
            ),
        ),
        Block::Table(t) => table_node(t),
        Block::HorizontalRule => el(HORIZONTAL_RULE, vec![], Kids::Leaf),
        Block::Image(img) => el(
            IMAGE,
            vec![
                ("alt", s(&img.alt)),
                ("src", s(&img.src)),
                ("title", img.title.as_deref().map(s).unwrap_or(Any::Null)),
                (
                    "width",
                    img.width.map(|w| int(i64::from(w))).unwrap_or(Any::Null),
                ),
            ],
            Kids::Leaf,
        ),
        Block::FootnoteDefinition { label, blocks: bs } => {
            el(FOOTNOTE_DEFINITION, vec![("label", s(label))], blocks(bs))
        }
        Block::Raw(text) => el(RAW_BLOCK, vec![], text_kids(text)),
    }
}

fn list_items(items: &[ListItem]) -> Kids {
    Kids::Blocks(
        items
            .iter()
            .map(|i| el(LIST_ITEM, vec![], blocks(&i.blocks)))
            .collect(),
    )
}

fn table_node(t: &Table) -> YNode {
    let rows = t
        .rows
        .iter()
        .enumerate()
        .map(|(r, row)| {
            let cell_tag = if r == 0 { TABLE_HEADER } else { TABLE_CELL };
            let cells = row
                .iter()
                .enumerate()
                .map(|(c, content)| {
                    let align = t.align.get(c).copied().unwrap_or(Align::None).as_str();
                    el(
                        cell_tag,
                        vec![
                            ("align", align.map(s).unwrap_or(Any::Null)),
                            ("colspan", int(1)),
                            ("rowspan", int(1)),
                        ],
                        Kids::Blocks(vec![el(PARAGRAPH, vec![], inline_kids(content))]),
                    )
                })
                .collect();
            el(TABLE_ROW, vec![], Kids::Blocks(cells))
        })
        .collect();
    el(TABLE, vec![], Kids::Blocks(rows))
}

pub(crate) fn mark_list(m: &Marks) -> AttrList {
    let mut out: Vec<(&'static str, Any)> = Vec::new();
    for (on, name) in [
        (m.strong, STRONG),
        (m.em, EM),
        (m.underline, UNDERLINE),
        (m.strike, STRIKE),
        (m.highlight, HIGHLIGHT),
        (m.code, CODE),
    ] {
        if on {
            out.push((name, empty_map()));
        }
    }
    if let Some(l) = &m.link {
        out.push((
            LINK,
            map(vec![
                ("href", s(&l.href)),
                ("title", l.title.as_deref().map(s).unwrap_or(Any::Null)),
            ]),
        ));
    }
    if let Some(v) = m.size {
        out.push((SIZE, map(vec![("value", s(v.as_str()))])));
    }
    if let Some(v) = m.color {
        out.push((COLOR, map(vec![("value", s(v.as_str()))])));
    }
    sorted(out)
}

fn wiki_node(tag: &'static str, w: &WikiTarget) -> YNode {
    el(
        tag,
        vec![
            ("anchor", w.anchor.as_deref().map(s).unwrap_or(Any::Null)),
            ("label", w.label.as_deref().map(s).unwrap_or(Any::Null)),
            ("target", s(&w.target)),
        ],
        Kids::Leaf,
    )
}

fn inline_kids(content: &[Inline]) -> Kids {
    Kids::Inline(inline_pieces(content))
}

pub(crate) fn inline_pieces(content: &[Inline]) -> Vec<Piece> {
    content
        .iter()
        .map(|i| match i {
            Inline::Text { text, marks } => Piece::Text(text.clone(), mark_list(marks)),
            Inline::HardBreak => Piece::Atom(el(HARD_BREAK, vec![], Kids::Leaf)),
            Inline::WikiLink(w) => Piece::Atom(wiki_node(WIKI_LINK, w)),
            Inline::Embed(w) => Piece::Atom(wiki_node(EMBED, w)),
            Inline::Tag(n) => Piece::Atom(el(TAG, vec![("name", s(n))], Kids::Leaf)),
            Inline::Mention(n) => Piece::Atom(el(MENTION, vec![("name", s(n))], Kids::Leaf)),
            Inline::FootnoteRef(l) => {
                Piece::Atom(el(FOOTNOTE_REF, vec![("label", s(l))], Kids::Leaf))
            }
        })
        .collect()
}

// -----------------------------------------------------------------------------
// Generic tree -> Yjs
// -----------------------------------------------------------------------------

pub(crate) fn ystr_len(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

pub(crate) fn yattrs(list: &[(&'static str, Any)]) -> YAttrs {
    list.iter()
        .map(|(k, v)| (Arc::from(*k), v.clone()))
        .collect()
}

/// How a run of new nodes is inserted. Both give the same document; the
/// Yjs structure (origins, clocks) differs.
#[derive(Debug, Clone, Copy)]
pub enum Order {
    /// First to last, each after the previous: the layout of
    /// [`initial_update`], whose bytes every node must produce alike.
    Forward,
    /// Last to first, each at the run's index. Yjs finds an index by walking
    /// the parent's items from its start, so a forward run of n nodes costs
    /// n^2 / 2 steps (a 20 MB note is 300k blocks); this way each insert
    /// walks only up to the run's index, nothing at index 0.
    LastFirst,
}

/// Inserts `nodes` as children `index..` of `parent`.
pub(crate) fn write_nodes<P: XmlFragment>(
    txn: &mut TransactionMut,
    parent: &P,
    index: u32,
    nodes: &[YNode],
    order: Order,
) {
    match order {
        Order::Forward => {
            for (i, node) in nodes.iter().enumerate() {
                write_node(txn, parent, index + i as u32, node, order);
            }
        }
        Order::LastFirst => {
            for node in nodes.iter().rev() {
                write_node(txn, parent, index, node, order);
            }
        }
    }
}

/// Inserts `node` as child `index` of `parent`, its children in `order`.
pub(crate) fn write_node<P: XmlFragment>(
    txn: &mut TransactionMut,
    parent: &P,
    index: u32,
    node: &YNode,
    order: Order,
) {
    let element: XmlElementRef = parent.insert(txn, index, XmlElementPrelim::empty(node.tag));
    for (k, v) in &node.attrs {
        element.insert_attribute(txn, *k, v.clone());
    }
    match &node.kids {
        Kids::Leaf => {}
        Kids::Blocks(children) => write_nodes(txn, &element, 0, children, order),
        Kids::Inline(pieces) => {
            write_pieces(txn, &element, 0, pieces);
        }
    }
}

/// Writes inline pieces as children starting at `index`; consecutive text
/// pieces share one `XmlText`. Returns the index after the last child.
pub(crate) fn write_pieces(
    txn: &mut TransactionMut,
    element: &XmlElementRef,
    mut index: u32,
    pieces: &[Piece],
) -> u32 {
    let mut i = 0;
    while i < pieces.len() {
        match &pieces[i] {
            Piece::Atom(node) => {
                write_node(txn, element, index, node, Order::Forward);
                index += 1;
                i += 1;
            }
            Piece::Text(..) => {
                let end = pieces[i..]
                    .iter()
                    .position(|p| matches!(p, Piece::Atom(_)))
                    .map_or(pieces.len(), |p| i + p);
                let text: XmlTextRef = element.insert(txn, index, XmlTextPrelim::new(""));
                write_runs(txn, &text, 0, &pieces[i..end]);
                index += 1;
                i = end;
            }
        }
    }
    index
}

/// Writes text runs into an empty part of `text` at `at`: the plain text
/// first, then every mark over its maximal ranges, one key per `format` call
/// in (key, start) order.
pub(crate) fn write_runs(txn: &mut TransactionMut, text: &XmlTextRef, at: u32, runs: &[Piece]) {
    let mut all = String::new();
    // (key, start, len, value)
    let mut ranges: Vec<(&'static str, u32, u32, Any)> = Vec::new();
    let mut pos = at;
    for run in runs {
        let Piece::Text(t, marks) = run else { continue };
        let len = ystr_len(t);
        for (k, v) in marks {
            match ranges.iter_mut().rev().find(|r| r.0 == *k) {
                Some(r) if r.1 + r.2 == pos && r.3 == *v => r.2 += len,
                _ => ranges.push((k, pos, len, v.clone())),
            }
        }
        all.push_str(t);
        pos += len;
    }
    text.insert(txn, at, &all);
    ranges.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
    for (k, start, len, v) in ranges {
        let mut attrs = YAttrs::new();
        attrs.insert(Arc::from(k), v);
        text.format(txn, start, len, attrs);
    }
}

// -----------------------------------------------------------------------------
// Yjs -> generic tree
// -----------------------------------------------------------------------------

fn clean_any(v: Any) -> Option<Any> {
    match v {
        Any::Null | Any::Undefined => None,
        Any::Map(m) => Some(Any::Map(Arc::new(
            m.iter()
                .filter(|(_, v)| !matches!(v, Any::Null | Any::Undefined))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ))),
        other => Some(other),
    }
}

pub(crate) fn read_children<T: ReadTxn, P: XmlFragment>(
    txn: &T,
    parent: &P,
) -> Result<Vec<YNode>, RichdocError> {
    parent
        .children(txn)
        .map(|child| match child {
            XmlOut::Element(e) => read_element(txn, &e),
            XmlOut::Text(_) => Err(RichdocError::Misplaced(TEXT.to_string())),
            XmlOut::Fragment(_) => Err(RichdocError::UnknownNode("fragment".to_string())),
        })
        .collect()
}

/// Checks that every element of the body holds what its schema content
/// expression allows (a quote at least one block, a list item a paragraph
/// first, a cell one paragraph, a code block text only), as ProseMirror
/// would. A write that breaks it would make the editor repair the document
/// by an edit of its own.
pub fn check_schema<T: ReadTxn>(txn: &T) -> Result<(), RichdocError> {
    match txn.get_xml_fragment(BODY) {
        Some(body) => check_children(txn, &body, DOC),
        None => Ok(()),
    }
}

fn check_children<T: ReadTxn, P: XmlFragment>(
    txn: &T,
    parent: &P,
    tag: &str,
) -> Result<(), RichdocError> {
    let content = content_of(tag).ok_or_else(|| RichdocError::UnknownNode(tag.to_string()))?;
    let misplaced = || Err(RichdocError::Misplaced(tag.to_string()));
    let mut tags = Vec::new();
    for child in parent.children(txn) {
        match child {
            XmlOut::Element(e) => {
                let spec = node_spec(e.tag())
                    .ok_or_else(|| RichdocError::UnknownNode(e.tag().to_string()))?;
                if matches!(spec.kind, NodeKind::Container | NodeKind::Textblock) {
                    check_children(txn, &e, spec.name)?;
                }
                tags.push(spec.name);
            }
            // Text stands only in a textblock.
            XmlOut::Text(_) if content == "inline*" || content == "text*" => {}
            _ => return misplaced(),
        }
    }
    let fits = match content {
        "inline*" => tags
            .iter()
            .all(|t| node_spec(t).is_some_and(|s| s.group == "inline")),
        "text*" => tags.is_empty(),
        _ => content_fits(content, &tags),
    };
    if fits {
        Ok(())
    } else {
        misplaced()
    }
}

pub(crate) fn read_element<T: ReadTxn>(
    txn: &T,
    element: &XmlElementRef,
) -> Result<YNode, RichdocError> {
    let tag = element.tag();
    let spec = node_spec(tag).ok_or_else(|| RichdocError::UnknownNode(tag.to_string()))?;
    let mut attrs: AttrList = Vec::new();
    for (k, v) in element.attributes(txn) {
        // Attributes the schema does not know (or no longer knows) are not
        // content; y-prosemirror drops them on the next edit anyway.
        let Some(known) = spec.attrs.iter().find(|a| a.name == k) else {
            continue;
        };
        if let Out::Any(any) = v {
            if let Some(any) = clean_any(any) {
                attrs.push((known.name, any));
            }
        }
    }
    attrs.sort_by(|a, b| a.0.cmp(b.0));
    let kids = match spec.kind {
        NodeKind::Leaf | NodeKind::Atom => Kids::Leaf,
        NodeKind::Container => Kids::Blocks(read_children(txn, element)?),
        NodeKind::Textblock => Kids::Inline(read_pieces(txn, element)?),
    };
    Ok(YNode {
        tag: spec.name,
        attrs,
        kids,
    })
}

/// Text chunks of one `XmlText` with cleaned mark lists.
pub(crate) fn read_text<T: ReadTxn>(
    txn: &T,
    text: &XmlTextRef,
) -> Result<Vec<(String, AttrList)>, RichdocError> {
    let mut out = Vec::new();
    for d in text.diff(txn, YChange::identity) {
        let chunk = match d.insert {
            Out::Any(Any::String(s)) => s.to_string(),
            _ => return Err(RichdocError::Embedded),
        };
        let mut marks: AttrList = Vec::new();
        if let Some(attrs) = d.attributes {
            for (k, v) in attrs.iter() {
                let name = mark_name(k).ok_or_else(|| RichdocError::UnknownMark(k.to_string()))?;
                if let Some(v) = clean_any(v.clone()) {
                    marks.push((name, v));
                }
            }
        }
        marks.sort_by(|a, b| a.0.cmp(b.0));
        out.push((chunk, marks));
    }
    Ok(out)
}

fn read_pieces<T: ReadTxn>(txn: &T, element: &XmlElementRef) -> Result<Vec<Piece>, RichdocError> {
    let mut out: Vec<Piece> = Vec::new();
    for child in element.children(txn) {
        match child {
            XmlOut::Text(t) => {
                for (chunk, marks) in read_text(txn, &t)? {
                    match out.last_mut() {
                        Some(Piece::Text(prev, pm)) if *pm == marks => prev.push_str(&chunk),
                        _ if chunk.is_empty() => {}
                        _ => out.push(Piece::Text(chunk, marks)),
                    }
                }
            }
            XmlOut::Element(e) => {
                let node = read_element(txn, &e)?;
                if node_spec(node.tag).map(|s| s.kind) != Some(NodeKind::Atom) {
                    return Err(RichdocError::Misplaced(node.tag.to_string()));
                }
                out.push(Piece::Atom(node));
            }
            XmlOut::Fragment(_) => return Err(RichdocError::UnknownNode("fragment".to_string())),
        }
    }
    Ok(out)
}

// -----------------------------------------------------------------------------
// Generic tree -> model
// -----------------------------------------------------------------------------

fn attr<'a>(node: &'a YNode, name: &str) -> Option<&'a Any> {
    node.attrs.iter().find(|(k, _)| *k == name).map(|(_, v)| v)
}

fn attr_str(node: &YNode, name: &str) -> Option<String> {
    match attr(node, name) {
        Some(Any::String(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn any_i64(v: Option<&Any>) -> Option<i64> {
    match v {
        Some(Any::Number(n)) => n.as_i64(),
        _ => None,
    }
}

fn kid_blocks(node: &YNode) -> Result<Vec<Block>, RichdocError> {
    match &node.kids {
        Kids::Blocks(children) => children.iter().map(node_block).collect(),
        _ => Ok(Vec::new()),
    }
}

fn kid_inline(node: &YNode) -> Result<Vec<Inline>, RichdocError> {
    match &node.kids {
        Kids::Inline(pieces) => pieces.iter().map(piece_inline).collect(),
        _ => Ok(Vec::new()),
    }
}

fn kid_text(node: &YNode) -> String {
    match &node.kids {
        Kids::Inline(pieces) => pieces
            .iter()
            .filter_map(|p| match p {
                Piece::Text(t, _) => Some(t.as_str()),
                Piece::Atom(_) => None,
            })
            .collect(),
        _ => String::new(),
    }
}

fn child_nodes(node: &YNode) -> &[YNode] {
    match &node.kids {
        Kids::Blocks(children) => children,
        _ => &[],
    }
}

fn expect(node: &YNode, tag: &'static str) -> Result<(), RichdocError> {
    if node.tag == tag {
        Ok(())
    } else {
        Err(RichdocError::Misplaced(node.tag.to_string()))
    }
}

fn item_blocks(node: &YNode) -> Result<Vec<Block>, RichdocError> {
    let mut bs = kid_blocks(node)?;
    if !matches!(bs.first(), Some(Block::Paragraph(_))) {
        bs.insert(0, Block::Paragraph(Vec::new()));
    }
    Ok(bs)
}

pub(crate) fn node_block(node: &YNode) -> Result<Block, RichdocError> {
    Ok(match node.tag {
        PARAGRAPH => Block::Paragraph(kid_inline(node)?),
        HEADING => Block::Heading {
            level: any_i64(attr(node, "level")).unwrap_or(1).clamp(1, 3) as u8,
            content: kid_inline(node)?,
        },
        BLOCKQUOTE => Block::Blockquote(kid_blocks(node)?),
        CALLOUT => Block::Callout {
            kind: attr_str(node, "kind")
                .and_then(|k| CalloutKind::from_name(&k))
                .unwrap_or(CalloutKind::Note),
            blocks: kid_blocks(node)?,
        },
        CODE_BLOCK => Block::CodeBlock {
            language: attr_str(node, "language").unwrap_or_default(),
            text: kid_text(node),
        },
        HORIZONTAL_RULE => Block::HorizontalRule,
        BULLET_LIST => Block::BulletList(
            child_nodes(node)
                .iter()
                .map(|i| {
                    expect(i, LIST_ITEM)?;
                    Ok(ListItem {
                        blocks: item_blocks(i)?,
                    })
                })
                .collect::<Result<_, RichdocError>>()?,
        ),
        ORDERED_LIST => Block::OrderedList {
            order: any_i64(attr(node, "order")).unwrap_or(1).max(0) as u64,
            items: child_nodes(node)
                .iter()
                .map(|i| {
                    expect(i, LIST_ITEM)?;
                    Ok(ListItem {
                        blocks: item_blocks(i)?,
                    })
                })
                .collect::<Result<_, RichdocError>>()?,
        },
        TASK_LIST => Block::TaskList(
            child_nodes(node)
                .iter()
                .map(|i| {
                    expect(i, TASK_ITEM)?;
                    Ok(TaskItem {
                        checked: matches!(attr(i, "checked"), Some(Any::Bool(true))),
                        blocks: item_blocks(i)?,
                    })
                })
                .collect::<Result<_, RichdocError>>()?,
        ),
        TABLE => table_block(node)?,
        IMAGE => Block::Image(Image {
            src: attr_str(node, "src").unwrap_or_default(),
            alt: attr_str(node, "alt").unwrap_or_default(),
            title: attr_str(node, "title"),
            width: any_i64(attr(node, "width")).and_then(|w| u32::try_from(w).ok()),
        }),
        FOOTNOTE_DEFINITION => Block::FootnoteDefinition {
            label: attr_str(node, "label").unwrap_or_default(),
            blocks: kid_blocks(node)?,
        },
        RAW_BLOCK => Block::Raw(kid_text(node)),
        other => return Err(RichdocError::Misplaced(other.to_string())),
    })
}

fn table_block(node: &YNode) -> Result<Block, RichdocError> {
    let mut align: Vec<Align> = Vec::new();
    let mut rows = Vec::new();
    for (r, row) in child_nodes(node).iter().enumerate() {
        expect(row, TABLE_ROW)?;
        let mut cells = Vec::new();
        for cell in child_nodes(row) {
            if cell.tag != TABLE_CELL && cell.tag != TABLE_HEADER {
                return Err(RichdocError::Misplaced(cell.tag.to_string()));
            }
            if r == 0 {
                align.push(
                    attr_str(cell, "align")
                        .and_then(|a| Align::from_name(&a))
                        .unwrap_or(Align::None),
                );
            }
            // A cell holds one paragraph; more (pasted) are joined by breaks.
            let mut content: Vec<Inline> = Vec::new();
            for (i, para) in child_nodes(cell).iter().enumerate() {
                if i > 0 {
                    content.push(Inline::HardBreak);
                }
                content.extend(kid_inline(para)?);
            }
            cells.push(content);
        }
        rows.push(cells);
    }
    let width = align.len();
    for row in &mut rows {
        row.resize(width, Vec::new());
    }
    Ok(Block::Table(Table { align, rows }))
}

fn mark_value<'a>(marks: &'a AttrList, name: &str) -> Option<&'a Any> {
    marks.iter().find(|(k, _)| *k == name).map(|(_, v)| v)
}

fn map_str(v: Option<&Any>, key: &str) -> Option<String> {
    match v {
        Some(Any::Map(m)) => match m.get(key) {
            Some(Any::String(s)) => Some(s.to_string()),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn marks_from(list: &AttrList) -> Marks {
    let has = |n: &str| mark_value(list, n).is_some();
    Marks {
        strong: has(STRONG),
        em: has(EM),
        underline: has(UNDERLINE),
        strike: has(STRIKE),
        highlight: has(HIGHLIGHT),
        code: has(CODE),
        link: map_str(mark_value(list, LINK), "href").map(|href| Link {
            href,
            title: map_str(mark_value(list, LINK), "title"),
        }),
        size: map_str(mark_value(list, SIZE), "value").and_then(|v| Size::from_name(&v)),
        color: map_str(mark_value(list, COLOR), "value").and_then(|v| Color::from_name(&v)),
    }
}

fn wiki_of(node: &YNode) -> WikiTarget {
    WikiTarget {
        target: attr_str(node, "target").unwrap_or_default(),
        anchor: attr_str(node, "anchor"),
        label: attr_str(node, "label"),
    }
}

fn piece_inline(p: &Piece) -> Result<Inline, RichdocError> {
    Ok(match p {
        Piece::Text(text, marks) => Inline::Text {
            text: text.clone(),
            marks: marks_from(marks),
        },
        Piece::Atom(node) => match node.tag {
            HARD_BREAK => Inline::HardBreak,
            WIKI_LINK => Inline::WikiLink(wiki_of(node)),
            EMBED => Inline::Embed(wiki_of(node)),
            TAG => Inline::Tag(attr_str(node, "name").unwrap_or_default()),
            MENTION => Inline::Mention(attr_str(node, "name").unwrap_or_default()),
            FOOTNOTE_REF => Inline::FootnoteRef(attr_str(node, "label").unwrap_or_default()),
            other => return Err(RichdocError::Misplaced(other.to_string())),
        },
    })
}
