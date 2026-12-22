// =============================================================================
// File: markdown/inline.rs - second inline pass over what pulldown-cmark left
//       as text: wiki-links and embeds, `#tag`, `@mention`, `[text]{size=..}`
//       spans and `==highlight==`. Text between delimiters stays in runs.
//       Escapes, entities and delimiters retain their source offsets for
//       literal handling and tag boundaries.
// Example: let inl = finish(items, src)?;
// =============================================================================

use super::syntax::{is_boundary, mention_body, span_attrs, tag_body, wiki_target};
use crate::model::{Inline, Marks};

/// A delimiter or literal whose source position matters to the dialect.
#[derive(Debug, Clone)]
pub(crate) struct Cell {
    pub c: char,
    /// From an escape, an entity or a soft break: never syntax.
    pub lit: bool,
    /// Byte offset in the source; tag/mention boundaries look before it.
    pub src: usize,
    pub marks: Marks,
}

#[derive(Debug, Clone)]
pub(crate) enum Item {
    Ch(Cell),
    Run { text: String, marks: Marks },
    Atom(Inline),
    Dead,
}

impl Item {
    fn syntax(&self, c: char) -> bool {
        matches!(self, Item::Ch(cell) if !cell.lit && cell.c == c)
    }

    fn marks_mut(&mut self) -> Option<&mut Marks> {
        match self {
            Item::Ch(cell) => Some(&mut cell.marks),
            Item::Run { marks, .. } => Some(marks),
            _ => None,
        }
    }

    fn cell(&self) -> Option<&Cell> {
        match self {
            Item::Ch(cell) => Some(cell),
            _ => None,
        }
    }
}

/// Syntax characters outside links and code: the only place atoms may start.
fn plain_syntax(item: &Item, c: char) -> bool {
    matches!(item, Item::Ch(cell) if !cell.lit && cell.c == c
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

/// Turns text runs, delimiters and literals into inline nodes.
pub(crate) fn finish(mut items: Vec<Item>, src: &str) -> Vec<Inline> {
    let mut brackets = false;
    let mut names = false;
    let mut highlights_present = false;
    for item in &items {
        if let Item::Ch(cell) = item {
            match cell.c {
                '[' => brackets = true,
                '#' | '@' => names = true,
                '=' => highlights_present = true,
                _ => {}
            }
        }
    }
    if brackets {
        wiki_links(&mut items);
    }
    if names {
        tags_and_mentions(&mut items, src);
    }
    if brackets {
        spans(&mut items);
    }
    if highlights_present {
        highlights(&mut items);
    }
    assemble(items)
}

fn wiki_links(items: &mut Vec<Item>) {
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        let opens =
            plain_syntax(&items[i], '[') && items.get(i + 1).is_some_and(|n| plain_syntax(n, '['));
        if !opens {
            out.push(std::mem::replace(&mut items[i], Item::Dead));
            i += 1;
            continue;
        }
        // A nested opener invalidates the outer pair. Stop at it so repeated
        // unclosed openers never rescan the entire rest of the paragraph.
        let close = (i + 2..items.len().saturating_sub(1)).find(|&j| {
            (plain_syntax(&items[j], ']') && plain_syntax(&items[j + 1], ']'))
                || (plain_syntax(&items[j], '[') && plain_syntax(&items[j + 1], '['))
        });
        let Some(close) = close else {
            out.extend(items.drain(i..));
            break;
        };
        if plain_syntax(&items[close], '[') {
            out.extend(items[i..i + 2].iter().cloned());
            i += 2;
            continue;
        }
        let inner = items[i + 2..close]
            .iter()
            .try_fold(String::new(), |mut text, item| {
                match item {
                    // A table cell spells the label separator as `\|`.
                    Item::Ch(cell)
                        if (!cell.lit || cell.c == '|')
                            && cell.marks.link.is_none()
                            && !cell.marks.code =>
                    {
                        text.push(cell.c)
                    }
                    Item::Run { text: run, marks } if marks.link.is_none() && !marks.code => {
                        text.push_str(run)
                    }
                    _ => return None,
                }
                Some(text)
            });
        match inner.as_deref().and_then(wiki_target) {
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

fn tags_and_mentions(items: &mut Vec<Item>, src: &str) {
    let mut out: Vec<Item> = Vec::with_capacity(items.len());
    let mut iter = std::mem::take(items).into_iter().peekable();
    while let Some(item) = iter.next() {
        let is_tag = plain_syntax(&item, '#');
        if is_tag || plain_syntax(&item, '@') {
            if let (Item::Ch(cell), Some(Item::Run { text, marks })) = (&item, iter.peek_mut()) {
                // A space spelled `&#32;` at the start of a line counts as a space.
                let prev = match out.last() {
                    Some(Item::Ch(p))
                        if p.lit && p.c.is_whitespace() && is_entity(&src[p.src..cell.src]) =>
                    {
                        Some(p.c)
                    }
                    _ => src[..cell.src].chars().next_back(),
                };
                if cell.marks == *marks && is_boundary(prev) {
                    let body = if is_tag {
                        tag_body(text).1
                    } else {
                        mention_body(text)
                    };
                    if let Some(body) = body {
                        let len = body.len();
                        out.push(Item::Atom(if is_tag {
                            Inline::Tag(body.to_owned())
                        } else {
                            Inline::Mention(body.to_owned())
                        }));
                        if len == text.len() {
                            iter.next();
                        } else {
                            text.drain(..len);
                        }
                        continue;
                    }
                }
            }
        }
        out.push(item);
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
            Item::Ch(cell) if !cell.lit => text.push(cell.c),
            Item::Run { text: run, marks } if !marks.code => text.push_str(run),
            _ => return None,
        }
        j += 1;
    }
    let (size, color) = span_attrs(&text)?;
    for it in &mut items[open + 1..close] {
        if let Some(marks) = it.marks_mut() {
            if marks.size.is_none() {
                marks.size = size;
            }
            if marks.color.is_none() {
                marks.color = color;
            }
        }
    }
    items[open] = Item::Dead;
    for it in &mut items[close..=j] {
        *it = Item::Dead;
    }
    Some(j + 1)
}

/// Next / previous live item.
fn live(items: &[Item], from: usize, forward: bool) -> Option<&Item> {
    if forward {
        items[from..].iter().find(|it| !matches!(it, Item::Dead))
    } else {
        items[..from]
            .iter()
            .rev()
            .find(|it| !matches!(it, Item::Dead))
    }
}

fn is_ws_item(items: &[Item], from: usize, forward: bool) -> bool {
    match live(items, from, forward) {
        None | Some(Item::Dead | Item::Atom(Inline::HardBreak)) => true,
        Some(Item::Ch(c)) => c.c.is_whitespace(),
        Some(Item::Run { text, .. }) if forward => text.starts_with(char::is_whitespace),
        Some(Item::Run { text, .. }) => text.ends_with(char::is_whitespace),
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
        let can_open = !is_ws_item(items, end, true);
        let can_close = !is_ws_item(items, i, false);
        match open.take() {
            Some((start, open_marks)) if can_close && same_base(&open_marks, &marks) => {
                for it in &mut items[start + 2..i] {
                    if let Some(marks) = it.marks_mut() {
                        marks.highlight = true;
                    }
                }
                for k in [start, start + 1, i, i + 1] {
                    items[k] = Item::Dead;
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
            Item::Dead => {}
            Item::Run { text, marks } => match out.last_mut() {
                Some(Inline::Text {
                    text: prev,
                    marks: old,
                }) if *old == marks => prev.push_str(&text),
                _ => out.push(Inline::Text { text, marks }),
            },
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
