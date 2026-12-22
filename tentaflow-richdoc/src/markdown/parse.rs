// =============================================================================
// File: markdown/parse.rs - markdown dialect -> document model. pulldown-cmark
//       gives the CommonMark + GFM structure; a top-level block that holds
//       anything the model cannot express (raw HTML, heading 4-6, mixed task
//       list, inline image, ...) becomes a raw block with its exact source,
//       and source the parser skipped (link definitions) is kept the same way.
// Example: let doc = parse("# Plan\n\nSee [[Budget]] #work\n");
// =============================================================================

use std::ops::{Range, RangeInclusive};

use pulldown_cmark::{
    BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};

use super::inline::{finish, Cell, Item};
use super::syntax::width_attr;
use super::Unrepresentable;
use crate::model::{
    Align, Block, CalloutKind, Doc, Image, Inline, Link, ListItem, Marks, Table, TaskItem,
};

type Ev<'a> = (Event<'a>, Range<usize>);
type Res<T> = Result<T, Unrepresentable>;

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
}

/// Parses markdown of the note dialect. Never fails: what the model cannot
/// hold is kept as raw blocks.
pub fn parse(md: &str) -> Doc {
    parse_with_lines(md).0
}

/// [`parse`], with the 1-based source line each top-level block starts at
/// (the source mode's preview highlights and scrolls by it).
pub fn parse_with_lines(md: &str) -> (Doc, Vec<u32>) {
    let events: Vec<Ev> = Parser::new_ext(md, options()).into_offset_iter().collect();
    let mut blocks = Vec::new();
    let mut starts = Vec::new();
    let mut covered = 0usize;
    let mut i = 0;
    while i < events.len() {
        let end = matching_end(&events, i);
        let range = events[i].1.clone();
        if range.start > covered {
            push_gap(&mut blocks, &mut starts, md, covered..range.start);
        }
        let mut p = BlockParser {
            src: md,
            ev: &events[i..=end],
            pos: 0,
        };
        match p.block() {
            Ok(Some(b)) if p.pos == p.ev.len() => {
                blocks.push(b);
                starts.push(range.start);
            }
            Ok(None) => {}
            _ => push_gap(&mut blocks, &mut starts, md, range.clone()),
        }
        covered = covered.max(range.end);
        i = end + 1;
    }
    if covered < md.len() {
        push_gap(&mut blocks, &mut starts, md, covered..md.len());
    }
    (Doc { blocks }, lines_of(md, &starts))
}

/// Source the parser left out or the model cannot hold, kept as a raw block
/// starting at its first non-blank line.
fn push_gap(blocks: &mut Vec<Block>, starts: &mut Vec<usize>, md: &str, range: Range<usize>) {
    let gap = &md[range.clone()];
    let raw = trim_blank_lines(gap);
    if !raw.is_empty() {
        blocks.push(Block::Raw(raw.to_string()));
        starts.push(range.start + (gap.len() - gap.trim_start_matches(char::is_whitespace).len()));
    }
}

/// 1-based line numbers of ascending byte offsets.
fn lines_of(md: &str, starts: &[usize]) -> Vec<u32> {
    let mut lines = Vec::with_capacity(starts.len());
    let mut line = 1u32;
    let mut at = 0usize;
    for &start in starts {
        line += md.as_bytes()[at..start.max(at)]
            .iter()
            .filter(|&&b| b == b'\n')
            .count() as u32;
        at = start.max(at);
        lines.push(line);
    }
    lines
}

/// Drops whitespace-only lines at both ends and trailing whitespace.
fn trim_blank_lines(s: &str) -> &str {
    let mut start = 0;
    for line in s.split_inclusive('\n') {
        if line.trim().is_empty() {
            start += line.len();
        } else {
            break;
        }
    }
    s[start..].trim_end()
}

fn matching_end(events: &[Ev], i: usize) -> usize {
    if !matches!(events[i].0, Event::Start(_)) {
        return i;
    }
    let mut depth = 0usize;
    for (j, (e, _)) in events.iter().enumerate().skip(i) {
        match e {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    events.len() - 1
}

struct BlockParser<'s, 'e> {
    src: &'s str,
    ev: &'e [Ev<'s>],
    pos: usize,
}

/// What one inline container produced.
enum Tok {
    Item(Item),
    Image(Image),
}

fn is_block_start(e: &Event) -> bool {
    match e {
        Event::Start(t) => matches!(
            t,
            Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::BlockQuote(_)
                | Tag::CodeBlock(_)
                | Tag::HtmlBlock
                | Tag::List(_)
                | Tag::Table(_)
                | Tag::FootnoteDefinition(_)
                | Tag::MetadataBlock(_)
                | Tag::DefinitionList
        ),
        Event::Rule | Event::Html(_) | Event::DisplayMath(_) => true,
        _ => false,
    }
}

impl<'s> BlockParser<'s, '_> {
    fn next(&mut self) -> Res<&Ev<'s>> {
        let e = self.ev.get(self.pos).ok_or(Unrepresentable)?;
        self.pos += 1;
        Ok(e)
    }

    fn peek(&self) -> Option<&Event<'s>> {
        self.ev.get(self.pos).map(|(e, _)| e)
    }

    /// One block; `None` for an empty paragraph-free construct.
    fn block(&mut self) -> Res<Option<Block>> {
        let (event, _) = self.next()?.clone();
        let block = match event {
            Event::Rule => Block::HorizontalRule,
            Event::Start(Tag::Paragraph) => {
                let (marker, toks) = self.inline_toks()?;
                if marker.is_some() {
                    return Err(Unrepresentable);
                }
                paragraph(toks, self.src)?
            }
            Event::Start(Tag::Heading { level, .. }) => {
                let level = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    _ => return Err(Unrepresentable),
                };
                let (marker, toks) = self.inline_toks()?;
                if marker.is_some() {
                    return Err(Unrepresentable);
                }
                Block::Heading {
                    level,
                    content: inline_only(toks, self.src)?,
                }
            }
            Event::Start(Tag::BlockQuote(kind)) => {
                let blocks = self.blocks_until_end()?;
                match kind {
                    None => Block::Blockquote(blocks),
                    Some(kind) => Block::Callout {
                        kind: callout_kind(kind),
                        blocks,
                    },
                }
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => info.trim().to_string(),
                    CodeBlockKind::Indented => String::new(),
                };
                let mut text = String::new();
                loop {
                    match self.next()? {
                        (Event::Text(t), _) => text.push_str(t),
                        (Event::End(TagEnd::CodeBlock), _) => break,
                        _ => return Err(Unrepresentable),
                    }
                }
                if text.ends_with('\n') {
                    text.pop();
                }
                Block::CodeBlock { language, text }
            }
            Event::Start(Tag::List(start)) => self.list(start)?,
            Event::Start(Tag::Table(aligns)) => self.table(aligns)?,
            Event::Start(Tag::FootnoteDefinition(label)) => Block::FootnoteDefinition {
                label: label.to_string(),
                blocks: self.blocks_until_end()?,
            },
            _ => return Err(Unrepresentable),
        };
        Ok(Some(block))
    }

    fn blocks_until_end(&mut self) -> Res<Vec<Block>> {
        let mut blocks = Vec::new();
        loop {
            match self.peek().ok_or(Unrepresentable)? {
                Event::End(_) => {
                    self.pos += 1;
                    return Ok(blocks);
                }
                _ => {
                    if let Some(b) = self.block()? {
                        blocks.push(b);
                    }
                }
            }
        }
    }

    fn list(&mut self, start: Option<u64>) -> Res<Block> {
        let mut items: Vec<(Option<bool>, Vec<Block>)> = Vec::new();
        loop {
            match self.next()?.0 {
                Event::End(TagEnd::List(_)) => break,
                Event::Start(Tag::Item) => items.push(self.item()?),
                _ => return Err(Unrepresentable),
            }
        }
        let tasks = items.iter().filter(|(m, _)| m.is_some()).count();
        if tasks == 0 {
            let items = items
                .into_iter()
                .map(|(_, blocks)| ListItem { blocks })
                .collect();
            return Ok(match start {
                None => Block::BulletList(items),
                Some(order) => Block::OrderedList { order, items },
            });
        }
        if tasks != items.len() || start.is_some() {
            return Err(Unrepresentable);
        }
        Ok(Block::TaskList(
            items
                .into_iter()
                .map(|(m, blocks)| TaskItem {
                    checked: m.unwrap_or(false),
                    blocks,
                })
                .collect(),
        ))
    }

    /// Item body; tight items carry inline content without a paragraph.
    fn item(&mut self) -> Res<(Option<bool>, Vec<Block>)> {
        let mut marker = None;
        let mut blocks = Vec::new();
        let mut first = true;
        loop {
            let e = self.peek().ok_or(Unrepresentable)?;
            if matches!(e, Event::End(TagEnd::Item)) {
                self.pos += 1;
                break;
            }
            if matches!(e, Event::Start(Tag::Paragraph)) && first {
                self.pos += 1;
                let (m, toks) = self.inline_toks()?;
                marker = m;
                blocks.push(paragraph(toks, self.src)?);
            } else if is_block_start(e) {
                if first {
                    return Err(Unrepresentable);
                }
                if let Some(b) = self.block()? {
                    blocks.push(b);
                }
            } else {
                if !first {
                    return Err(Unrepresentable);
                }
                let (m, toks) = self.tight_toks()?;
                marker = m;
                blocks.push(paragraph(toks, self.src)?);
            }
            first = false;
        }
        if blocks.is_empty() {
            blocks.push(Block::Paragraph(Vec::new()));
        }
        if !matches!(blocks[0], Block::Paragraph(_)) {
            return Err(Unrepresentable);
        }
        Ok((marker, blocks))
    }

    fn table(&mut self, aligns: Vec<pulldown_cmark::Alignment>) -> Res<Block> {
        let align: Vec<Align> = aligns
            .iter()
            .map(|a| match a {
                pulldown_cmark::Alignment::None => Align::None,
                pulldown_cmark::Alignment::Left => Align::Left,
                pulldown_cmark::Alignment::Center => Align::Center,
                pulldown_cmark::Alignment::Right => Align::Right,
            })
            .collect();
        let mut rows = Vec::new();
        loop {
            match self.next()?.0 {
                Event::End(TagEnd::Table) => break,
                Event::Start(Tag::TableHead) | Event::Start(Tag::TableRow) => {
                    let mut row = Vec::new();
                    loop {
                        match self.next()?.0 {
                            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => break,
                            Event::Start(Tag::TableCell) => {
                                let (marker, toks) = self.inline_toks()?;
                                if marker.is_some() {
                                    return Err(Unrepresentable);
                                }
                                row.push(inline_only(toks, self.src)?);
                            }
                            _ => return Err(Unrepresentable),
                        }
                    }
                    if row.len() > align.len() {
                        return Err(Unrepresentable);
                    }
                    row.resize(align.len(), Vec::new());
                    rows.push(row);
                }
                _ => return Err(Unrepresentable),
            }
        }
        if rows.is_empty() {
            return Err(Unrepresentable);
        }
        Ok(Block::Table(Table { align, rows }))
    }

    /// Inline events up to the End of the current container.
    fn inline_toks(&mut self) -> Res<(Option<bool>, Vec<Tok>)> {
        self.collect_inline(true)
    }

    /// Inline events of a tight list item: up to a block start or the item end.
    fn tight_toks(&mut self) -> Res<(Option<bool>, Vec<Tok>)> {
        self.collect_inline(false)
    }

    fn collect_inline(&mut self, consume_end: bool) -> Res<(Option<bool>, Vec<Tok>)> {
        let mut marker = None;
        let mut toks: Vec<Tok> = Vec::new();
        let mut marks = MarkState::default();
        let mut slashes = 0..=0;
        let mut first = true;
        loop {
            let evs = self.ev;
            let Some((event, range)) = evs.get(self.pos) else {
                return Err(Unrepresentable);
            };
            if !consume_end && (is_block_start(event) || matches!(event, Event::End(TagEnd::Item)))
            {
                break;
            }
            self.pos += 1;
            match event {
                Event::End(TagEnd::Paragraph)
                | Event::End(TagEnd::Heading(_))
                | Event::End(TagEnd::TableCell)
                    if consume_end =>
                {
                    break
                }
                Event::TaskListMarker(checked) if first => marker = Some(*checked),
                Event::Text(text) => push_text(
                    &mut toks,
                    text,
                    self.src,
                    range.clone(),
                    &marks.marks(),
                    &mut slashes,
                ),
                Event::Code(text) => {
                    let mut m = marks.marks();
                    m.code = true;
                    push_run(&mut toks, text, &m);
                }
                Event::SoftBreak => toks.push(Tok::Item(Item::Ch(Cell {
                    c: '\n',
                    lit: true,
                    src: range.start,
                    marks: marks.marks(),
                }))),
                Event::HardBreak => toks.push(Tok::Item(Item::Atom(Inline::HardBreak))),
                Event::FootnoteReference(label) => toks.push(Tok::Item(Item::Atom(
                    Inline::FootnoteRef(label.to_string()),
                ))),
                Event::Start(Tag::Strong) => marks.strong += 1,
                Event::End(TagEnd::Strong) => marks.strong -= 1,
                Event::Start(Tag::Emphasis) => marks.em += 1,
                Event::End(TagEnd::Emphasis) => marks.em -= 1,
                Event::Start(Tag::Strikethrough) => marks.strike += 1,
                Event::End(TagEnd::Strikethrough) => marks.strike -= 1,
                Event::Start(Tag::Link {
                    dest_url, title, ..
                }) => {
                    if marks.link.is_some() {
                        return Err(Unrepresentable);
                    }
                    marks.link = Some(Link {
                        href: dest_url.to_string(),
                        title: (!title.is_empty()).then(|| title.to_string()),
                    });
                }
                Event::End(TagEnd::Link) => marks.link = None,
                Event::Start(Tag::Image {
                    dest_url, title, ..
                }) => {
                    if !marks.marks().is_empty() {
                        return Err(Unrepresentable);
                    }
                    let alt = self.image_alt()?;
                    toks.push(Tok::Image(Image {
                        src: dest_url.to_string(),
                        alt,
                        title: (!title.is_empty()).then(|| title.to_string()),
                        width: None,
                    }));
                }
                Event::InlineHtml(html) => match html_kind(html) {
                    Some(HtmlKind::Break) => toks.push(Tok::Item(Item::Atom(Inline::HardBreak))),
                    Some(HtmlKind::UnderlineOpen) => marks.underline += 1,
                    Some(HtmlKind::UnderlineClose) if marks.underline > 0 => marks.underline -= 1,
                    _ => return Err(Unrepresentable),
                },
                _ => return Err(Unrepresentable),
            }
            first = false;
        }
        if marks.underline != 0 {
            return Err(Unrepresentable);
        }
        Ok((marker, toks))
    }

    fn image_alt(&mut self) -> Res<String> {
        let mut alt = String::new();
        let mut depth = 0usize;
        loop {
            match &self.next()?.0 {
                Event::End(TagEnd::Image) if depth == 0 => return Ok(alt),
                Event::Text(t) | Event::Code(t) => alt.push_str(t),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                Event::Start(Tag::Image { .. }) => return Err(Unrepresentable),
                Event::Start(_) => depth += 1,
                Event::End(_) => depth = depth.checked_sub(1).ok_or(Unrepresentable)?,
                _ => return Err(Unrepresentable),
            }
        }
    }
}

#[derive(Default)]
struct MarkState {
    strong: u32,
    em: u32,
    strike: u32,
    underline: u32,
    link: Option<Link>,
}

impl MarkState {
    fn marks(&self) -> Marks {
        Marks {
            strong: self.strong > 0,
            em: self.em > 0,
            underline: self.underline > 0,
            strike: self.strike > 0,
            link: self.link.clone(),
            ..Marks::default()
        }
    }
}

enum HtmlKind {
    Break,
    UnderlineOpen,
    UnderlineClose,
}

fn html_kind(html: &str) -> Option<HtmlKind> {
    let lower = html.trim().to_ascii_lowercase();
    match lower.as_str() {
        "<br>" | "<br/>" | "<br />" => Some(HtmlKind::Break),
        "<u>" => Some(HtmlKind::UnderlineOpen),
        "</u>" => Some(HtmlKind::UnderlineClose),
        _ => None,
    }
}

fn callout_kind(kind: BlockQuoteKind) -> CalloutKind {
    match kind {
        BlockQuoteKind::Note => CalloutKind::Note,
        BlockQuoteKind::Tip => CalloutKind::Tip,
        BlockQuoteKind::Important => CalloutKind::Important,
        BlockQuoteKind::Warning => CalloutKind::Warning,
        BlockQuoteKind::Caution => CalloutKind::Caution,
    }
}

/// Consecutive text events with the same marks form one run, so a tag or
/// mention can consume a prefix without depending on CommonMark chunking.
fn push_run(toks: &mut Vec<Tok>, text: &str, marks: &Marks) {
    if text.is_empty() {
        return;
    }
    if let Some(Tok::Item(Item::Run {
        text: run,
        marks: prior,
    })) = toks.last_mut()
    {
        if prior == marks {
            run.push_str(text);
            return;
        }
    }
    toks.push(Tok::Item(Item::Run {
        text: text.to_owned(),
        marks: marks.clone(),
    }));
}

fn delimiter(byte: u8) -> bool {
    matches!(byte, b'[' | b']' | b'!' | b'{' | b'}' | b'@' | b'#' | b'=')
}

/// Characters of one text event. A character is literal when the source
/// spells it as an escape or an entity: it can never be dialect syntax.
/// pulldown-cmark starts a new text event at every backslash escape and
/// leaves the backslash out of the range, so only the first character of an
/// event can be escaped; an odd run of backslashes right before the range
/// says it is.
fn push_text(
    toks: &mut Vec<Tok>,
    text: &str,
    src: &str,
    range: Range<usize>,
    marks: &Marks,
    slashes: &mut RangeInclusive<usize>,
) {
    let source = &src[range.clone()];
    let base = range.start;
    // One run of backslashes can yield thousands of text events. Find
    // both boundaries once instead of rescanning every previous escape.
    let escaped = if src[..base].ends_with('\\') {
        if !slashes.contains(&base) {
            let start = src[..base].trim_end_matches('\\').len();
            let end = src.len() - src[base..].trim_start_matches('\\').len();
            *slashes = start..=end;
        }
        (base - slashes.start()) % 2 == 1
    } else {
        false
    };
    let mut start = 0;
    let mut separate = |i: usize, c: char, lit: bool, at: usize| {
        push_run(toks, &text[start..i], marks);
        toks.push(Tok::Item(Item::Ch(Cell {
            c,
            lit,
            src: at,
            marks: marks.clone(),
        })));
        start = i + c.len_utf8();
    };
    // These events map byte for byte to the source. All delimiters are
    // ASCII, so only their offsets need a separate source location.
    if !escaped && text == source && !text.contains('&') {
        for (i, byte) in text.bytes().enumerate() {
            if delimiter(byte) {
                separate(i, char::from(byte), false, base + i);
            }
        }
        push_run(toks, &text[start..], marks);
        return;
    }
    let mut p = 0usize;
    let mut aligned = true;
    for (i, c) in text.char_indices() {
        let rest = &source[p.min(source.len())..];
        let (lit, at) = if !aligned {
            (true, base + p.min(source.len()))
        } else if i == 0 && escaped && c.is_ascii_punctuation() && rest.starts_with(c) {
            p += c.len_utf8();
            (true, base)
        } else if let Some(len) = entity_len(rest) {
            let at = base + p;
            p += len;
            (true, at)
        } else if rest.starts_with(c) {
            let at = base + p;
            p += c.len_utf8();
            (false, at)
        } else {
            aligned = false;
            (true, base + p.min(source.len()))
        };
        if lit || (c.is_ascii() && delimiter(c as u8)) {
            separate(i, c, lit, at);
        }
    }
    push_run(toks, &text[start..], marks);
}

/// Byte length of a character reference at the start of `s`.
fn entity_len(s: &str) -> Option<usize> {
    let rest = s.strip_prefix('&')?;
    let semi = rest
        .bytes()
        .take(41)
        .position(|b| b == b';')
        .filter(|&i| i > 0)?;
    let body = &rest[..semi];
    let ok = match body.strip_prefix('#') {
        Some(num) => match num.strip_prefix(['x', 'X']) {
            Some(hex) => !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()),
            None => !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()),
        },
        None => body.chars().all(|c| c.is_ascii_alphanumeric()),
    };
    ok.then_some(semi + 2)
}

/// A paragraph, or an image block when the paragraph is exactly one image
/// optionally followed by `{width=N}`.
fn paragraph(toks: Vec<Tok>, src: &str) -> Res<Block> {
    if let Some(Tok::Image(_)) = toks.first() {
        let mut it = toks.into_iter();
        let Some(Tok::Image(mut image)) = it.next() else {
            return Err(Unrepresentable);
        };
        let rest: Vec<Tok> = it.collect();
        if !rest.is_empty() {
            let mut text = String::new();
            for t in &rest {
                match t {
                    Tok::Item(Item::Run { text: run, marks }) if marks.is_empty() => {
                        text.push_str(run)
                    }
                    Tok::Item(Item::Ch(cell)) if !cell.lit && cell.marks.is_empty() => {
                        text.push(cell.c)
                    }
                    _ => return Err(Unrepresentable),
                }
            }
            let inner = text
                .strip_prefix('{')
                .and_then(|t| t.strip_suffix('}'))
                .ok_or(Unrepresentable)?;
            image.width = Some(width_attr(inner).ok_or(Unrepresentable)?);
        }
        return Ok(Block::Image(image));
    }
    Ok(Block::Paragraph(inline_only(toks, src)?))
}

fn inline_only(toks: Vec<Tok>, src: &str) -> Res<Vec<Inline>> {
    let items = toks
        .into_iter()
        .map(|t| match t {
            Tok::Item(i) => Ok(i),
            Tok::Image(_) => Err(Unrepresentable),
        })
        .collect::<Res<Vec<Item>>>()?;
    Ok(finish(items, src))
}
