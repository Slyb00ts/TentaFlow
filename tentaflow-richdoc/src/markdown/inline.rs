// =============================================================================
// File: markdown/inline.rs - second inline pass over what pulldown-cmark left
//       as text: wiki-links and embeds, `#tag`, `@mention`, `[text]{size=..}`
//       spans and `==highlight==`. Works on single characters that remember
//       whether they came from an escape or entity (literal, never syntax) and
//       their source offset (tag boundaries follow the source, like markup.rs).
// Example: let inl = finish(items, src)?;
// =============================================================================

use super::syntax::{is_boundary, mention_body, span_attrs, tag_body, wiki_target};
use crate::model::{Inline, Marks};

/// One character of inline text with the marks pulldown-cmark gave it.
#[derive(Debug, Clone)]
pub(crate) struct Cell {
    pub c: char,
    /// From an escape, an entity or a code span: never syntax.
    pub lit: bool,
    /// Byte offset in the source; tag/mention boundaries look before it.
    pub src: usize,
    pub marks: Marks,
    pub dead: bool,
}

#[derive(Debug, Clone)]
pub(crate) enum Item {
    Ch(Cell),
    Atom(Inline),
}

impl Item {
    fn syntax(&self, c: char) -> bool {
        matches!(self, Item::Ch(cell) if !cell.dead && !cell.lit && cell.c == c)
    }

    fn cell(&self) -> Option<&Cell> {
        match self {
            Item::Ch(cell) if !cell.dead => Some(cell),
            _ => None,
        }
    }
}

/// Syntax characters outside links and code: the only place atoms may start.
fn plain_syntax(item: &Item, c: char) -> bool {
    matches!(item, Item::Ch(cell) if !cell.dead && !cell.lit && cell.c == c
        && cell.marks.link.is_none() && !cell.marks.code)
}

fn same_base(a: &Marks, b: &Marks) -> bool {
    a.strong == b.strong
        && a.em == b.em
        && a.underline == b.underline
        && a.strike == b.strike
        && a.code == b.code
        && a.link == b.link
}

/// Turns the character stream into inline nodes.
pub(crate) fn finish(mut items: Vec<Item>, src: &str) -> Vec<Inline> {
    wiki_links(&mut items);
    tags_and_mentions(&mut items, src);
    spans(&mut items);
    highlights(&mut items);
    assemble(items)
}

fn wiki_links(items: &mut Vec<Item>) {
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        let opens =
            plain_syntax(&items[i], '[') && items.get(i + 1).is_some_and(|n| plain_syntax(n, '['));
        if !opens {
            out.push(items[i].clone());
            i += 1;
            continue;
        }
        let close = (i + 2..items.len().saturating_sub(1))
            .find(|&j| plain_syntax(&items[j], ']') && plain_syntax(&items[j + 1], ']'));
        let Some(close) = close else {
            out.extend(items[i..i + 2].iter().cloned());
            i += 2;
            continue;
        };
        let nested = (i + 2..close)
            .any(|j| plain_syntax(&items[j], '[') && plain_syntax(&items[j + 1], '['));
        let inner: Option<String> = items[i + 2..close]
            .iter()
            .map(|it| match it {
                // A table cell spells the label separator as `\|`.
                Item::Ch(cell)
                    if (!cell.lit || cell.c == '|')
                        && cell.marks.link.is_none()
                        && !cell.marks.code =>
                {
                    Some(cell.c)
                }
                _ => None,
            })
            .collect();
        let target = if nested {
            None
        } else {
            inner.as_deref().and_then(wiki_target)
        };
        match target {
            Some(target) => {
                // `![[`: the `!` must touch the brackets in the source, not
                // end a mark that closes right before them.
                let bracket = items[i].cell().map(|c| c.src);
                let embed = out.last().is_some_and(|p| {
                    plain_syntax(p, '!') && p.cell().map(|c| c.src + 1) == bracket
                });
                if embed {
                    out.pop();
                    out.push(Item::Atom(Inline::Embed(target)));
                } else {
                    out.push(Item::Atom(Inline::WikiLink(target)));
                }
                i = close + 2;
            }
            None => {
                out.extend(items[i..i + 2].iter().cloned());
                i += 2;
            }
        }
    }
    *items = out;
}

/// Syntax characters from `from` on carrying exactly `marks`, as a string.
fn plain_run(items: &[Item], from: usize, marks: &Marks) -> String {
    let mut s = String::new();
    for it in &items[from..] {
        match it {
            Item::Ch(cell) if !cell.dead && !cell.lit && cell.marks == *marks => s.push(cell.c),
            _ => break,
        }
    }
    s
}

fn tags_and_mentions(items: &mut Vec<Item>, src: &str) {
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        let (is_tag, is_mention) = (plain_syntax(&items[i], '#'), plain_syntax(&items[i], '@'));
        if !is_tag && !is_mention {
            out.push(items[i].clone());
            i += 1;
            continue;
        }
        let Item::Ch(cell) = &items[i] else {
            out.push(items[i].clone());
            i += 1;
            continue;
        };
        // The source character before decides, as in markup.rs; a space
        // spelled `&#32;` (kept at the start of a line) counts as a space.
        let prev = match out.last() {
            Some(Item::Ch(p))
                if p.lit && p.c.is_whitespace() && is_entity(&src[p.src..cell.src]) =>
            {
                Some(p.c)
            }
            _ => src[..cell.src].chars().next_back(),
        };
        let rest = plain_run(items, i + 1, &cell.marks);
        if is_tag {
            let (run, body) = tag_body(&rest);
            let run_chars = rest[..run].chars().count();
            match body.filter(|_| is_boundary(prev)) {
                Some(body) => {
                    let body_chars = body.chars().count();
                    out.push(Item::Atom(Inline::Tag(body.to_string())));
                    i += 1 + body_chars;
                }
                None => {
                    // Same as markup.rs: an invalid run is skipped whole.
                    out.extend(items[i..i + 1 + run_chars].iter().cloned());
                    i += 1 + run_chars;
                }
            }
        } else {
            match mention_body(&rest).filter(|_| is_boundary(prev)) {
                Some(body) => {
                    let n = body.chars().count();
                    out.push(Item::Atom(Inline::Mention(body.to_string())));
                    i += 1 + n;
                }
                None => {
                    out.push(items[i].clone());
                    i += 1;
                }
            }
        }
    }
    *items = out;
}

fn is_entity(s: &str) -> bool {
    s.len() <= 10 && s.starts_with('&') && s.ends_with(';') && s.matches(';').count() == 1
}

/// `[text]{size=.. color=..}`. Brackets pair like a stack; the innermost
/// span wins for the attribute it sets.
fn spans(items: &mut [Item]) {
    let mut stack: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < items.len() {
        if items[i].syntax('[') && items[i].cell().is_some_and(|c| !c.marks.code) {
            stack.push(i);
        } else if items[i].syntax(']') && items[i].cell().is_some_and(|c| !c.marks.code) {
            if let Some(open) = stack.pop() {
                if let Some(end) = span_close(items, open, i) {
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
}

/// Applies the span `open..close` when `{attrs}` follows; returns the index
/// after the closing brace.
fn span_close(items: &mut [Item], open: usize, close: usize) -> Option<usize> {
    if close == open + 1 || !items.get(close + 1)?.syntax('{') {
        return None;
    }
    let mut text = String::new();
    let mut j = close + 2;
    loop {
        let it = items.get(j)?;
        if it.syntax('}') {
            break;
        }
        match it {
            Item::Ch(cell) if !cell.lit && !cell.dead => text.push(cell.c),
            _ => return None,
        }
        j += 1;
    }
    let (size, color) = span_attrs(&text)?;
    for it in &mut items[open + 1..close] {
        if let Item::Ch(cell) = it {
            if !cell.dead {
                if cell.marks.size.is_none() {
                    cell.marks.size = size;
                }
                if cell.marks.color.is_none() {
                    cell.marks.color = color;
                }
            }
        }
    }
    for k in [open, close].into_iter().chain(close + 1..=j) {
        if let Item::Ch(cell) = &mut items[k] {
            cell.dead = true;
        }
    }
    Some(j + 1)
}

/// Next / previous live item.
fn live(items: &[Item], from: usize, forward: bool) -> Option<&Item> {
    if forward {
        items[from..]
            .iter()
            .find(|it| !matches!(it, Item::Ch(c) if c.dead))
    } else {
        items[..from]
            .iter()
            .rev()
            .find(|it| !matches!(it, Item::Ch(c) if c.dead))
    }
}

fn is_ws_item(item: Option<&Item>) -> bool {
    match item {
        None => true,
        Some(Item::Ch(c)) => c.c.is_whitespace(),
        Some(Item::Atom(Inline::HardBreak)) => true,
        Some(Item::Atom(_)) => false,
    }
}

/// `==text==`: a run of exactly two syntax `=` opens when followed by
/// non-space and closes when preceded by non-space, both under the same
/// pulldown marks.
fn highlights(items: &mut [Item]) {
    // (run start, marks of the delimiter)
    let mut open: Option<(usize, Marks)> = None;
    let mut i = 0;
    while i < items.len() {
        if !items[i].syntax('=') || items[i].cell().is_some_and(|c| c.marks.code) {
            i += 1;
            continue;
        }
        let mut end = i;
        while end < items.len() && items[end].syntax('=') {
            end += 1;
        }
        if end - i != 2 {
            i = end;
            continue;
        }
        let marks = items[i].cell().map(|c| c.marks.clone()).unwrap_or_default();
        let can_open = !is_ws_item(live(items, end, true));
        let can_close = !is_ws_item(live(items, i, false));
        match open.take() {
            Some((start, open_marks)) if can_close && same_base(&open_marks, &marks) => {
                for it in &mut items[start + 2..i] {
                    if let Item::Ch(cell) = it {
                        cell.marks.highlight = true;
                    }
                }
                for k in [start, start + 1, i, i + 1] {
                    if let Item::Ch(cell) = &mut items[k] {
                        cell.dead = true;
                    }
                }
            }
            previous => {
                open = if can_open { Some((i, marks)) } else { previous };
            }
        }
        i = end;
    }
}

fn assemble(items: Vec<Item>) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::new();
    for it in items {
        match it {
            Item::Ch(cell) if cell.dead => {}
            Item::Ch(cell) => match out.last_mut() {
                Some(Inline::Text { text, marks }) if *marks == cell.marks => text.push(cell.c),
                _ => out.push(Inline::Text {
                    text: cell.c.to_string(),
                    marks: cell.marks,
                }),
            },
            Item::Atom(a) => out.push(a),
        }
    }
    out
}
