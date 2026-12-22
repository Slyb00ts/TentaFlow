// =============================================================================
// File: diff.rs - writing markdown into a live Yjs document as ordinary edits
//       (client-less writes: flow blocks, agent tools, imports, source mode).
//       `Append` adds blocks at the end, `Insert` before a top-level block
//       the browser named by a relative position; `Replace` diffs the current body
//       against the new markdown: blocks by a Myers diff on whole nodes, a
//       changed node of the same type in place (attributes, children, and for
//       text blocks a Myers diff on characters and atoms). Nothing outside the
//       changed ranges is touched, so concurrent edits of others survive.
// Example: apply_markdown(&mut txn, MarkdownEdit::Replace("# New\n"))?;
// =============================================================================

use std::cell::Cell;
use yrs::updates::decoder::Decode;

use yrs::{
    BranchID, GetString, IdSet, ReadTxn, Snapshot, StateVector, StickyIndex, Text, TransactionMut,
    WriteTxn, Xml, XmlElementPrelim, XmlElementRef, XmlFragment, XmlOut, XmlTextPrelim, XmlTextRef,
};

use yrs::types::text::ChangeKind;

use crate::markdown::parse;
use crate::ydoc::{
    body_nodes, doc_nodes, read_children, read_text, write_node, write_nodes, write_runs, yattrs,
    ystr_len, AttrList, Kids, Order, Piece, YNode, BODY, TITLE,
};
use crate::RichdocError;

/// Above this many differences a range is replaced whole instead of diffed
/// (Myers keeps O(D^2) state).
const MAX_EDIT_DISTANCE: usize = 1024;
/// Nodes and text runs one selection deletion may visit; a larger one is
/// refused instead of holding the write.
const MAX_DELETE_WORK: usize = 4_000_000;

/// Markdown written into a note without a client.
#[derive(Debug, Clone, Copy)]
pub enum MarkdownEdit<'a> {
    /// Blocks of this markdown are added after the last block.
    Append(&'a str),
    /// Blocks of this markdown are inserted before the top-level block at
    /// this index (after the last one when it is past the end).
    Insert(&'a str, u32),
    /// The body becomes this markdown; only the differences are written.
    /// The caller checks that the base the markdown was derived from is the
    /// current materialization (`base_sha256`), this function diffs against
    /// the live document.
    Replace(&'a str),
}

/// Applies markdown to the `body` of a note document.
pub fn apply_markdown(txn: &mut TransactionMut, edit: MarkdownEdit) -> Result<(), RichdocError> {
    let body = txn.get_or_insert_xml_fragment(BODY);
    match edit {
        MarkdownEdit::Append(md) => {
            let start = body.len(txn);
            write_nodes(txn, &body, start, &doc_nodes(&parse(md)), Order::LastFirst);
        }
        MarkdownEdit::Insert(md, index) => {
            let start = index.min(body.len(txn));
            write_nodes(txn, &body, start, &doc_nodes(&parse(md)), Order::LastFirst);
        }
        MarkdownEdit::Replace(md) => {
            let current = read_children(txn, &body)?;
            let new = body_nodes(&parse(md));
            diff_blocks(txn, &body, &current, &new)?;
        }
    }
    Ok(())
}

/// Makes the title and the body of a live document the same structure as
/// `source`'s, node for node, as ordinary edits of the live document (a new
/// update, history untouched). Nothing goes through markdown, so content the
/// dialect cannot spell - empty paragraphs, consecutive hard breaks - comes
/// back exactly as `source` holds it.
pub fn restore_from<T: ReadTxn>(txn: &mut TransactionMut, source: &T) -> Result<(), RichdocError> {
    let new = match source.get_xml_fragment(BODY) {
        Some(body) => read_children(source, &body)?,
        None => Vec::new(),
    };
    let title = source
        .get_text(TITLE)
        .map(|t| t.get_string(source))
        .unwrap_or_default();
    let body = txn.get_or_insert_xml_fragment(BODY);
    let current = read_children(txn, &body)?;
    diff_blocks(txn, &body, &current, &new)?;
    set_title(txn, &title);
    Ok(())
}

/// The top-level block index a Yjs relative position (`encodeRelativePosition`
/// of a position in the `body` fragment) points at now, or `None` when the
/// bytes are not such a position.
pub fn body_index<T: ReadTxn>(txn: &T, position: &[u8]) -> Option<u32> {
    let sticky = StickyIndex::decode_v1(position).ok()?;
    let offset = sticky.get_offset(txn)?;
    match offset.branch.id() {
        BranchID::Root(name) if &*name == BODY => Some(offset.index),
        _ => None,
    }
}

/// Sets the title text by a character diff.
pub fn set_title(txn: &mut TransactionMut, title: &str) {
    let text = txn.get_or_insert_text(TITLE);
    let current: Vec<char> = text.get_string(txn).chars().collect();
    let new: Vec<char> = title.chars().collect();
    for h in hunks(&current, &new, |a, b| a == b).into_iter().rev() {
        let at = utf16_len(&current[..h.a]);
        let del = utf16_len(&current[h.a..h.a + h.a_len]);
        if del > 0 {
            text.remove_range(txn, at, del);
        }
        let ins: String = new[h.b..h.b + h.b_len].iter().collect();
        if !ins.is_empty() {
            text.insert(txn, at, &ins);
        }
    }
}

fn utf16_len(chars: &[char]) -> u32 {
    chars.iter().map(|c| c.len_utf16() as u32).sum()
}

// -----------------------------------------------------------------------------
// Myers diff
// -----------------------------------------------------------------------------

/// `a[a..a+a_len]` is replaced by `b[b..b+b_len]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hunk {
    pub a: usize,
    pub a_len: usize,
    pub b: usize,
    pub b_len: usize,
}

/// Minimal edit script as hunks, in order. Falls back to one hunk over the
/// differing middle when the edit distance exceeds [`MAX_EDIT_DISTANCE`].
pub(crate) fn hunks<T>(a: &[T], b: &[T], eq: impl Fn(&T, &T) -> bool) -> Vec<Hunk> {
    let prefix = a.iter().zip(b).take_while(|(x, y)| eq(x, y)).count();
    let suffix = a[prefix..]
        .iter()
        .rev()
        .zip(b[prefix..].iter().rev())
        .take_while(|(x, y)| eq(x, y))
        .count();
    let (ma, mb) = (&a[prefix..a.len() - suffix], &b[prefix..b.len() - suffix]);
    if ma.is_empty() && mb.is_empty() {
        return Vec::new();
    }
    let whole = || {
        vec![Hunk {
            a: prefix,
            a_len: ma.len(),
            b: prefix,
            b_len: mb.len(),
        }]
    };
    if ma.is_empty() || mb.is_empty() {
        return whole();
    }
    let Some(matches) = myers_matches(ma, mb, &eq) else {
        return whole();
    };
    let mut out = Vec::new();
    let (mut pa, mut pb) = (0usize, 0usize);
    for (i, j) in matches
        .into_iter()
        .chain(std::iter::once((ma.len(), mb.len())))
    {
        if i > pa || j > pb {
            out.push(Hunk {
                a: prefix + pa,
                a_len: i - pa,
                b: prefix + pb,
                b_len: j - pb,
            });
        }
        pa = i + 1;
        pb = j + 1;
    }
    out
}

/// Matched index pairs of a shortest edit script, ascending.
fn myers_matches<T>(a: &[T], b: &[T], eq: &impl Fn(&T, &T) -> bool) -> Option<Vec<(usize, usize)>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    // trace[d][k + d] = furthest x on diagonal k after d edits.
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    for d in 0..=max.min(MAX_EDIT_DISTANCE) {
        let di = d as isize;
        let mut v = vec![0isize; 2 * d + 1];
        let prev = trace.last();
        let get = |p: &Vec<isize>, k: isize| p[(k + di - 1) as usize];
        let mut k = -di;
        while k <= di {
            let mut x = match prev {
                None => 0,
                Some(p) => {
                    if k == -di || (k != di && get(p, k - 1) < get(p, k + 1)) {
                        get(p, k + 1)
                    } else {
                        get(p, k - 1) + 1
                    }
                }
            };
            let mut y = x - k;
            while x < n && y < m && eq(&a[x as usize], &b[y as usize]) {
                x += 1;
                y += 1;
            }
            v[(k + di) as usize] = x;
            if x >= n && y >= m {
                found = Some(d);
            }
            k += 2;
        }
        trace.push(v);
        if found.is_some() {
            break;
        }
    }
    let d_end = found?;
    let mut matches = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=d_end).rev() {
        let di = d as isize;
        let p = &trace[d - 1];
        let get = |k: isize| p[(k + di - 1) as usize];
        let k = x - y;
        let prev_k = if k == -di || (k != di && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get(prev_k);
        let prev_y = prev_x - prev_k;
        // Diagonal back to the single edit that reached this snake.
        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            matches.push((x as usize, y as usize));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        matches.push((x as usize, y as usize));
    }
    matches.reverse();
    Some(matches)
}

// -----------------------------------------------------------------------------
// Blocks
// -----------------------------------------------------------------------------

fn same_shape(a: &YNode, b: &YNode) -> bool {
    a.tag == b.tag
        && matches!(
            (&a.kids, &b.kids),
            (Kids::Leaf, Kids::Leaf)
                | (Kids::Blocks(_), Kids::Blocks(_))
                | (Kids::Inline(_), Kids::Inline(_))
        )
}

fn diff_blocks<P: XmlFragment>(
    txn: &mut TransactionMut,
    parent: &P,
    cur: &[YNode],
    new: &[YNode],
) -> Result<(), RichdocError> {
    for h in hunks(cur, new, |x, y| x == y).into_iter().rev() {
        let pairs = h.a_len.min(h.b_len);
        if h.a_len > pairs {
            parent.remove_range(txn, (h.a + pairs) as u32, (h.a_len - pairs) as u32);
        }
        write_nodes(
            txn,
            parent,
            (h.a + pairs) as u32,
            &new[h.b + pairs..h.b + h.b_len],
            Order::LastFirst,
        );
        for t in 0..pairs {
            let index = (h.a + t) as u32;
            let (c, n) = (&cur[h.a + t], &new[h.b + t]);
            match parent.get(txn, index) {
                Some(XmlOut::Element(element)) if same_shape(c, n) => {
                    update_node(txn, &element, c, n)?
                }
                _ => {
                    parent.remove_range(txn, index, 1);
                    write_node(txn, parent, index, n, Order::LastFirst);
                }
            }
        }
    }
    Ok(())
}

fn update_node(
    txn: &mut TransactionMut,
    element: &XmlElementRef,
    cur: &YNode,
    new: &YNode,
) -> Result<(), RichdocError> {
    for (k, v) in &new.attrs {
        if cur.attrs.iter().find(|(ck, _)| ck == k).map(|(_, cv)| cv) != Some(v) {
            element.insert_attribute(txn, *k, v.clone());
        }
    }
    for (k, _) in &cur.attrs {
        if !new.attrs.iter().any(|(nk, _)| nk == k) {
            element.remove_attribute(txn, k);
        }
    }
    match (&cur.kids, &new.kids) {
        (Kids::Blocks(c), Kids::Blocks(n)) => diff_blocks(txn, element, c, n),
        (Kids::Inline(c), Kids::Inline(n)) => diff_inline(txn, element, c, n),
        _ => Ok(()),
    }
}

// -----------------------------------------------------------------------------
// Inline content
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Slot<'a> {
    Char(char, &'a AttrList),
    Atom(&'a YNode),
}

fn slots(pieces: &[Piece]) -> Vec<Slot<'_>> {
    let mut out = Vec::new();
    for p in pieces {
        match p {
            Piece::Text(t, marks) => out.extend(t.chars().map(|c| Slot::Char(c, marks))),
            Piece::Atom(n) => out.push(Slot::Atom(n)),
        }
    }
    out
}

/// Where each slot of an element lives: (child index, UTF-16 offset in the
/// child for text), plus the children themselves.
struct Layout {
    slots: Vec<(u32, Option<u32>)>,
    /// Per child: `Some(text, utf16 len)` for text, `None` for an element.
    children: Vec<Option<(XmlTextRef, u32)>>,
}

fn layout(txn: &TransactionMut, element: &XmlElementRef) -> Result<Layout, RichdocError> {
    let mut slots = Vec::new();
    let mut children = Vec::new();
    for (ci, child) in element.children(txn).enumerate() {
        let ci = ci as u32;
        match child {
            XmlOut::Text(t) => {
                let mut off = 0u32;
                for (chunk, _) in read_text(txn, &t)? {
                    for c in chunk.chars() {
                        slots.push((ci, Some(off)));
                        off += c.len_utf16() as u32;
                    }
                }
                children.push(Some((t, off)));
            }
            _ => {
                slots.push((ci, None));
                children.push(None);
            }
        }
    }
    Ok(Layout { slots, children })
}

fn diff_inline(
    txn: &mut TransactionMut,
    element: &XmlElementRef,
    cur: &[Piece],
    new: &[Piece],
) -> Result<(), RichdocError> {
    let (a, b) = (slots(cur), slots(new));
    for h in hunks(&a, &b, |x, y| x == y).into_iter().rev() {
        if h.a_len > 0 {
            delete_slots(txn, element, h.a, h.a_len)?;
        }
        if h.b_len > 0 {
            insert_slots(txn, element, h.a, &b[h.b..h.b + h.b_len])?;
        }
    }
    Ok(())
}

fn delete_slots(
    txn: &mut TransactionMut,
    element: &XmlElementRef,
    from: usize,
    len: usize,
) -> Result<(), RichdocError> {
    let lay = layout(txn, element)?;
    let range = &lay.slots[from..from + len];
    // Group by child, highest child first so lower indices stay valid.
    let mut i = range.len();
    while i > 0 {
        let (ci, off) = range[i - 1];
        let mut j = i - 1;
        while j > 0 && range[j - 1].0 == ci {
            j -= 1;
        }
        match (off, &lay.children[ci as usize]) {
            (Some(_), Some((text, total))) => {
                let start = range[j].1.unwrap_or(0);
                let end = range[i - 1].1.unwrap_or(0) + slot_width(&lay, from + i - 1, *total);
                if start == 0 && end == *total {
                    element.remove_range(txn, ci, 1);
                } else {
                    text.remove_range(txn, start, end - start);
                }
            }
            _ => element.remove_range(txn, ci, 1),
        }
        i = j;
    }
    Ok(())
}

/// UTF-16 width of slot `index` (a text slot).
fn slot_width(lay: &Layout, index: usize, child_total: u32) -> u32 {
    let (ci, off) = lay.slots[index];
    let off = off.unwrap_or(0);
    match lay.slots.get(index + 1) {
        Some((nci, Some(noff))) if *nci == ci => noff - off,
        _ => child_total - off,
    }
}

/// Inserted slots grouped into text runs and atoms.
fn group(new: &[Slot]) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for s in new {
        match s {
            Slot::Char(c, marks) => match out.last_mut() {
                Some(Piece::Text(t, m)) if m == *marks => t.push(*c),
                _ => out.push(Piece::Text(c.to_string(), (*marks).clone())),
            },
            Slot::Atom(n) => out.push(Piece::Atom((*n).clone())),
        }
    }
    out
}

fn insert_slots(
    txn: &mut TransactionMut,
    element: &XmlElementRef,
    at: usize,
    new: &[Slot],
) -> Result<(), RichdocError> {
    let lay = layout(txn, element)?;
    let pieces = group(new);
    let child_count = lay.children.len() as u32;
    let is_text = |ci: u32| lay.children.get(ci as usize).is_some_and(Option::is_some);
    // Text position (child, offset) or a gap before child `ci`.
    enum Loc {
        InText(u32, u32),
        Between(u32),
    }
    let loc = match lay.slots.get(at) {
        Some((ci, Some(off))) => Loc::InText(*ci, *off),
        Some((ci, None)) if *ci > 0 && is_text(ci - 1) => {
            Loc::InText(ci - 1, text_len(&lay, ci - 1))
        }
        Some((ci, None)) => Loc::Between(*ci),
        None if child_count > 0 && is_text(child_count - 1) => {
            Loc::InText(child_count - 1, text_len(&lay, child_count - 1))
        }
        None => Loc::Between(child_count),
    };
    let only_text = pieces.iter().all(|p| matches!(p, Piece::Text(..)));
    if only_text {
        match loc {
            Loc::InText(ci, off) => {
                if let Some(Some((text, _))) = lay.children.get(ci as usize) {
                    insert_runs(txn, text, off, &pieces);
                }
            }
            Loc::Between(ci) => {
                let text: XmlTextRef = element.insert(txn, ci, XmlTextPrelim::new(""));
                write_runs(txn, &text, 0, &pieces);
            }
        }
        return Ok(());
    }
    // Atoms need a gap between children; a text child is split there.
    let (mut index, tail) = match loc {
        Loc::Between(ci) => (ci, Vec::new()),
        Loc::InText(ci, off) => {
            let (text, total) = match lay.children.get(ci as usize) {
                Some(Some((t, total))) => (t.clone(), *total),
                _ => return Err(RichdocError::Embedded),
            };
            if off == 0 {
                (ci, Vec::new())
            } else if off >= total {
                (ci + 1, Vec::new())
            } else {
                let tail = text_tail(txn, &text, off)?;
                text.remove_range(txn, off, total - off);
                (ci + 1, tail)
            }
        }
    };
    let mut i = 0;
    while i < pieces.len() {
        match &pieces[i] {
            Piece::Atom(node) => {
                write_node(txn, element, index, node, Order::LastFirst);
                index += 1;
                i += 1;
            }
            Piece::Text(..) => {
                let end = pieces[i..]
                    .iter()
                    .position(|p| matches!(p, Piece::Atom(_)))
                    .map_or(pieces.len(), |p| i + p);
                let prev_text = match index.checked_sub(1).and_then(|p| element.get(txn, p)) {
                    Some(XmlOut::Text(t)) => Some(t),
                    _ => None,
                };
                match prev_text {
                    Some(t) => {
                        let len = t.len(txn);
                        insert_runs(txn, &t, len, &pieces[i..end]);
                    }
                    None => {
                        let text: XmlTextRef = element.insert(txn, index, XmlTextPrelim::new(""));
                        write_runs(txn, &text, 0, &pieces[i..end]);
                        index += 1;
                    }
                }
                i = end;
            }
        }
    }
    if !tail.is_empty() {
        let text: XmlTextRef = element.insert(txn, index, XmlTextPrelim::new(""));
        write_runs(txn, &text, 0, &tail);
    }
    Ok(())
}

fn text_len(lay: &Layout, ci: u32) -> u32 {
    match lay.children.get(ci as usize) {
        Some(Some((_, total))) => *total,
        _ => 0,
    }
}

/// Runs of `text` from UTF-16 offset `off` to the end.
fn text_tail(
    txn: &TransactionMut,
    text: &XmlTextRef,
    off: u32,
) -> Result<Vec<Piece>, RichdocError> {
    let mut out = Vec::new();
    let mut pos = 0u32;
    for (chunk, marks) in read_text(txn, text)? {
        let len = ystr_len(&chunk);
        if pos + len > off {
            let skip = off.saturating_sub(pos);
            let mut taken = 0u32;
            let rest: String = chunk
                .chars()
                .skip_while(|c| {
                    let keep = taken < skip;
                    if keep {
                        taken += c.len_utf16() as u32;
                    }
                    keep
                })
                .collect();
            if !rest.is_empty() {
                out.push(Piece::Text(rest, marks));
            }
        }
        pos += len;
    }
    Ok(out)
}

/// Inserts runs into existing text with explicit marks: marks of the
/// surrounding text that a run does not have are negated, not inherited.
fn insert_runs(txn: &mut TransactionMut, text: &XmlTextRef, mut at: u32, runs: &[Piece]) {
    for run in runs {
        if let Piece::Text(t, marks) = run {
            text.insert_with_attributes(txn, at, t, yattrs(marks));
            at += ystr_len(t);
        }
    }
}

/// Deletes the selection between two Yjs relative positions (`anchor` and
/// `head`, either order) as the browser that sent them saw the document:
/// only items `seen` (its state vector) holds are deleted, so text another
/// user wrote meanwhile stays wherever it landed. Removed are the selected
/// characters, inline atoms and leaf blocks, every block or container whose
/// whole structure lies inside the selection, and a partly selected
/// paragraph the deletion emptied - each only when it is empty now, after
/// the deletion. Required structure is never removed on its own: rows and
/// cells (a table goes only as a whole), the paragraph of a cell and the
/// first paragraph of a list or task item. A partly selected container
/// (a list, a table, a quote) is never removed, and one that must hold a
/// block keeps an empty paragraph. Blocks are never joined. The work is
/// linear in what the selection spans. `None` when a position does not
/// resolve in this document or the selection is larger than one deletion
/// may visit.
pub fn delete_range(
    txn: &mut TransactionMut,
    anchor: &[u8],
    head: &[u8],
    seen: &StateVector,
) -> Option<()> {
    let body = txn.get_or_insert_xml_fragment(BODY);
    let a = position_path(txn, &body, anchor)?;
    let b = position_path(txn, &body, head)?;
    let (from, to) = if a <= b { (a, b) } else { (b, a) };
    if from == to {
        return Some(());
    }
    // Without delete sets: deleted text is gone from the document's items
    // already (garbage collected), so only the state vectors tell what the
    // browser had, and splitting by them costs one lookup per client
    // instead of a walk over every deletion of the document.
    let range = Range {
        from,
        to,
        seen: Snapshot::new(seen.clone(), IdSet::new()),
        now: Snapshot::new(txn.state_vector(), IdSet::new()),
        work: Cell::new(0),
    };
    clear_children(txn, &body, &[], None, &range)?;
    Some(())
}

/// A selection as two positions in document order. A position is the path
/// of child indices from `body` to its container followed by the index in
/// it, so lexicographic order is document order: `[.., i]` (before child
/// `i`) precedes everything inside child `i` (`[.., i, ..]`), which
/// precedes `[.., i + 1]`.
struct Range {
    from: Vec<u32>,
    to: Vec<u32>,
    seen: Snapshot,
    now: Snapshot,
    /// Nodes and runs visited, against [`MAX_DELETE_WORK`].
    work: Cell<usize>,
}

impl Range {
    /// Counts `n` units of work; `None` past the budget.
    fn spend(&self, n: usize) -> Option<()> {
        let work = self.work.get() + n;
        self.work.set(work);
        (work <= MAX_DELETE_WORK).then_some(())
    }

    /// Where `pos` falls among the `len` slots of the container at `path`:
    /// 0 before it, `len` after it, the index inside it.
    fn bound(pos: &[u32], path: &[u32], len: u32) -> u32 {
        if pos <= path {
            0
        } else if pos.len() > path.len() && pos.starts_with(path) {
            pos[path.len()].min(len)
        } else {
            len
        }
    }
}

fn position_path(
    txn: &TransactionMut,
    body: &yrs::XmlFragmentRef,
    position: &[u8],
) -> Option<Vec<u32>> {
    let offset = StickyIndex::decode_v1(position).ok()?.get_offset(txn)?;
    let target = offset.branch.id();
    let mut path = if matches!(&target, BranchID::Root(name) if &**name == BODY) {
        Vec::new()
    } else {
        find_branch(txn, body, &target, &mut Vec::new())?
    };
    path.push(offset.index);
    Some(path)
}

fn find_branch<P: XmlFragment>(
    txn: &TransactionMut,
    parent: &P,
    target: &BranchID,
    path: &mut Vec<u32>,
) -> Option<Vec<u32>> {
    for (index, child) in parent.children(txn).enumerate() {
        path.push(index as u32);
        let found = match &child {
            XmlOut::Text(t) => {
                let branch: &yrs::branch::Branch = t.as_ref();
                (branch.id() == *target).then(|| path.clone())
            }
            XmlOut::Element(e) => {
                let branch: &yrs::branch::Branch = e.as_ref();
                if branch.id() == *target {
                    Some(path.clone())
                } else {
                    find_branch(txn, e, target, path)
                }
            }
            XmlOut::Fragment(_) => None,
        };
        path.pop();
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Whether the browser had the element when it selected.
fn seen_element(element: &XmlElementRef, range: &Range) -> bool {
    let branch: &yrs::branch::Branch = element.as_ref();
    match branch.id() {
        BranchID::Nested(id) => range.seen.state_map.get(&id.client) > id.clock,
        BranchID::Root(_) => false,
    }
}

fn required(tag: &str, index: usize, parent_tag: Option<&str>) -> bool {
    use crate::schema::names::{LIST_ITEM, TABLE_CELL, TABLE_HEADER, TABLE_ROW, TASK_ITEM};
    matches!(tag, TABLE_ROW | TABLE_CELL | TABLE_HEADER)
        || matches!(parent_tag, Some(TABLE_CELL | TABLE_HEADER))
        || (index == 0 && matches!(parent_tag, Some(LIST_ITEM | TASK_ITEM)))
}

/// Containers whose content expression needs at least one block.
fn needs_block(tag: &str) -> bool {
    crate::schema::node_spec(tag).is_some_and(|s| s.content == "block+")
}

/// Clears the selected part of `parent`'s children (path `path`); returns
/// whether anything was deleted, `None` past the work budget.
fn clear_children<P: XmlFragment>(
    txn: &mut TransactionMut,
    parent: &P,
    path: &[u32],
    parent_tag: Option<&str>,
    range: &Range,
) -> Option<bool> {
    let children: Vec<XmlOut> = parent.children(txn).collect();
    range.spend(children.len())?;
    let mut deleted = false;
    // Children that go, in ascending order. They are removed after the
    // walk, a run of neighbours in one call: every removal walks the
    // parent's items from its start. Until then no index shifts, so the
    // walk goes forward and deletes in the order the items were written,
    // which yrs records at the end of its delete set instead of shifting
    // it for every deletion.
    let mut gone: Vec<u32> = Vec::new();
    for index in 0..children.len() {
        let start = index as u32;
        let child_path = [path, &[start]].concat();
        let after = [path, &[start + 1]].concat();
        // Positions inside child `index` lie strictly between these two.
        if range.from >= after || range.to <= child_path {
            continue;
        }
        let inside = range.from <= child_path && after <= range.to;
        match &children[index] {
            XmlOut::Text(text) => deleted |= clear_text(txn, text, &child_path, range)?,
            XmlOut::Element(element) => {
                let tag = element.tag().to_string();
                let kind = crate::schema::node_spec(&tag).map(|s| s.kind);
                let container = matches!(
                    kind,
                    Some(crate::NodeKind::Textblock | crate::NodeKind::Container)
                );
                if !container {
                    // Leaves and atoms are content: they go when selected whole.
                    if inside && seen_element(element, range) {
                        gone.push(start);
                        deleted = true;
                    }
                    continue;
                }
                // A block selected whole with nothing in it the browser did
                // not see goes at once, its content with it: clearing it
                // first would cost a walk of every text and a deletion out
                // of write order.
                if inside
                    && seen_element(element, range)
                    && !required(&tag, index, parent_tag)
                    && !unseen_content(txn, element, range)?
                {
                    gone.push(start);
                    deleted = true;
                    continue;
                }
                let inner = clear_children(txn, element, &child_path, Some(&tag), range)?;
                deleted |= inner;
                let textblock = kind == Some(crate::NodeKind::Textblock);
                // A whole selected block or container goes, a partly selected
                // paragraph only when the deletion emptied it; never while
                // anything (another user's text) is left in it.
                let goes = (inside && seen_element(element, range) || textblock && inner)
                    && !has_content(txn, element)
                    && !required(&tag, index, parent_tag);
                if goes {
                    gone.push(start);
                    deleted = true;
                } else if inner && element.len(txn) == 0 && needs_block(&tag) {
                    // A quote, callout or footnote that stays holds a block.
                    element.insert(
                        txn,
                        0,
                        XmlElementPrelim::empty(crate::schema::names::PARAGRAPH),
                    );
                }
            }
            XmlOut::Fragment(_) => {}
        }
    }
    let mut runs = gone.into_iter().rev().peekable();
    while let Some(last) = runs.next() {
        let mut first = last;
        while runs.next_if(|&i| i + 1 == first).is_some() {
            first -= 1;
        }
        // From the end back, so a removal never shifts a run still to come;
        // the walk to `first` is the real cost of the call.
        range.spend(last as usize + 1)?;
        parent.remove_range(txn, first, last - first + 1);
    }
    Some(deleted)
}

/// Deletes the selected characters of a text run the browser had seen.
fn clear_text(
    txn: &mut TransactionMut,
    text: &XmlTextRef,
    path: &[u32],
    range: &Range,
) -> Option<bool> {
    let (from, to) = (
        Range::bound(&range.from, path, text.len(txn)),
        Range::bound(&range.to, path, text.len(txn)),
    );
    if from >= to {
        return Some(false);
    }
    // Runs as of now, each marked when the browser had not seen it. yrs
    // splits the items at both snapshots first: one lookup per client, a
    // real split only the first time a boundary is met.
    range.spend(range.seen.state_map.len() + range.now.state_map.len())?;
    let runs = text.diff_range(txn, Some(&range.now), Some(&range.seen), |change| {
        change.kind
    });
    range.spend(runs.len())?;
    // Ranges the browser had seen, neighbours merged, each with the number
    // of runs a removal walks to reach it.
    let mut known: Vec<(u32, u32, usize)> = Vec::new();
    let mut at = 0u32;
    for (ordinal, run) in runs.iter().enumerate() {
        let len = match &run.insert {
            yrs::Out::Any(yrs::Any::String(s)) => ystr_len(s),
            _ => 1,
        };
        match run.ychange {
            // Deleted already: not part of the text as it is now.
            Some(ChangeKind::Removed) => continue,
            Some(ChangeKind::Added) => {}
            None => {
                let (a, b) = (at.max(from), (at + len).min(to));
                if a < b {
                    match known.last_mut() {
                        Some(last) if last.0 + last.1 == a => last.1 += b - a,
                        _ => known.push((a, b - a, ordinal + 1)),
                    }
                }
            }
        }
        at += len;
    }
    for (index, len, walk) in known.iter().rev() {
        range.spend(*walk)?;
        text.remove_range(txn, *index, *len);
    }
    Some(!known.is_empty())
}

/// Whether anything below `element` is content the browser had not seen.
/// Stops at the first one; `None` past the work budget.
fn unseen_content(
    txn: &mut TransactionMut,
    element: &XmlElementRef,
    range: &Range,
) -> Option<bool> {
    let children: Vec<XmlOut> = element.children(txn).collect();
    range.spend(children.len())?;
    for child in children {
        let unseen = match &child {
            XmlOut::Text(text) => {
                range.spend(range.seen.state_map.len() + range.now.state_map.len())?;
                let runs = text.diff_range(txn, Some(&range.now), Some(&range.seen), |change| {
                    change.kind
                });
                range.spend(runs.len())?;
                runs.iter()
                    .any(|run| matches!(run.ychange, Some(ChangeKind::Added)))
            }
            XmlOut::Element(e) => match crate::schema::node_spec(e.tag()).map(|s| s.kind) {
                Some(crate::NodeKind::Textblock | crate::NodeKind::Container) => {
                    unseen_content(txn, e, range)?
                }
                _ => !seen_element(e, range),
            },
            XmlOut::Fragment(_) => true,
        };
        if unseen {
            return Some(true);
        }
    }
    Some(false)
}

/// Whether anything below `element` is content: a character, an inline atom
/// or a leaf block. Stops at the first one.
fn has_content<T: ReadTxn>(txn: &T, element: &XmlElementRef) -> bool {
    match crate::schema::node_spec(element.tag()).map(|s| s.kind) {
        Some(crate::NodeKind::Textblock) | Some(crate::NodeKind::Container) => {
            element.children(txn).any(|child| match child {
                XmlOut::Text(t) => t.len(txn) > 0,
                XmlOut::Element(e) => has_content(txn, &e),
                XmlOut::Fragment(_) => true,
            })
        }
        // Leaves, atoms and anything this schema does not know are content.
        _ => true,
    }
}
