// =============================================================================
// File: markdown/serialize.rs - document model -> canonical markdown of the
//       dialect. Canonical form: blocks separated by one blank line, `-` bullets
//       (`*` for a bullet list right after another), `1.` numbering, fenced
//       code, ATX headings, `**`/`*`/`~~`/`==`/`<u>` marks, minimal escaping.
//       A canonical file parses and serializes back byte for byte.
// Example: let md = serialize(&parse("* a\n* b"));   // "- a\n- b\n"
// =============================================================================

use super::syntax::{
    is_boundary, mention_body, span_text, tag_body, wiki_inner, wiki_target_writable,
};
use crate::model::{
    Align, Block, CalloutKind, Color, Doc, Image, Inline, Link, ListItem, Marks, Size, Table,
};

/// Canonical markdown of a document; empty for an empty document, otherwise
/// ends with one newline.
///
/// The result is a fixpoint: `serialize(&parse(&out)) == out`. Rendering
/// cannot see every context the parser reads (an escape needed only before
/// what the next run happens to start with, whitespace moved out of a
/// delimiter), so the first rendering is read back and rendered again until
/// it stops changing. Core materializes a note on every save; without the
/// fixpoint a note would change bytes on each round.
pub fn serialize(doc: &Doc) -> String {
    let mut out = render_doc(doc);
    for _ in 0..MAX_NORMALIZE_ROUNDS {
        let again = render_doc(&super::parse(&out));
        if again == out {
            return out;
        }
        out = again;
    }
    out
}

/// Measured on random documents: the first rendering is already the
/// fixpoint for every realistic note; adversarial punctuation-only runs need
/// a round or two more.
const MAX_NORMALIZE_ROUNDS: usize = 8;

fn render_doc(doc: &Doc) -> String {
    let body = render_blocks(&doc.blocks, false);
    if body.is_empty() {
        body
    } else {
        body + "\n"
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Bullet,
    Ordered,
    Other,
}

fn family(b: &Block) -> Family {
    match b {
        Block::BulletList(_) | Block::TaskList(_) => Family::Bullet,
        Block::OrderedList { .. } => Family::Ordered,
        _ => Family::Other,
    }
}

fn render_blocks(blocks: &[Block], in_item: bool) -> String {
    let mut out = String::new();
    let mut emitted = false;
    // Marker of the previous sibling list: two adjacent lists of one family
    // need different markers or they would read back as one list.
    let mut last: Option<(Family, bool)> = None;
    for (index, b) in blocks.iter().enumerate() {
        let fam = family(b);
        let alt = match last {
            Some((f, alt)) if f == fam && fam != Family::Other => !alt,
            _ => false,
        };
        let text = render_block(b, alt);
        let keep_empty = in_item && index == 0;
        if text.is_empty() && !keep_empty {
            continue;
        }
        if emitted {
            out.push_str(if in_item && fam != Family::Other {
                "\n"
            } else {
                "\n\n"
            });
        }
        out.push_str(&text);
        emitted = true;
        last = Some((fam, alt));
    }
    out
}

fn render_block(b: &Block, alt_marker: bool) -> String {
    match b {
        Block::Paragraph(content) => paragraph(content),
        Block::Heading { level, content } => {
            let hashes = "#".repeat(usize::from(*level));
            let text = heading_text(&render_inline(&trim_ends(content), Ctx::Heading));
            if text.is_empty() {
                hashes
            } else {
                format!("{hashes} {text}")
            }
        }
        Block::Blockquote(blocks) => {
            let inner = render_blocks(blocks, false);
            if inner.is_empty() {
                ">".to_string()
            } else {
                quote(&inner)
            }
        }
        Block::Callout { kind, blocks } => {
            let head = format!("> [!{}]", callout_tag(*kind));
            let inner = render_blocks(blocks, false);
            if inner.is_empty() {
                head
            } else {
                format!("{head}\n{}", quote(&inner))
            }
        }
        Block::CodeBlock { language, text } => code_block(language, text),
        Block::BulletList(items) => {
            let marker = if alt_marker { "*" } else { "-" };
            items
                .iter()
                .map(|ListItem { blocks }| item(marker, 2, blocks))
                .collect::<Vec<_>>()
                .join("\n")
        }
        Block::OrderedList { order, items } => {
            let delim = if alt_marker { ')' } else { '.' };
            items
                .iter()
                .enumerate()
                .map(|(i, ListItem { blocks })| {
                    let marker = format!("{}{delim}", order.saturating_add(i as u64));
                    item(&marker, marker.len() + 1, blocks)
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        Block::TaskList(items) => {
            let bullet = if alt_marker { "*" } else { "-" };
            items
                .iter()
                .map(|t| {
                    let marker = format!("{bullet} [{}]", if t.checked { 'x' } else { ' ' });
                    item(&marker, 2, &t.blocks)
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        Block::Table(t) => table(t),
        Block::HorizontalRule => "---".to_string(),
        Block::Image(img) => image(img),
        Block::FootnoteDefinition { label, blocks } => {
            let inner = render_blocks(blocks, false);
            let head = format!("[^{label}]:");
            if inner.is_empty() {
                return head;
            }
            let mut lines = inner.split('\n');
            let mut out = format!("{head} {}", lines.next().unwrap_or_default());
            for line in lines {
                out.push('\n');
                if !line.is_empty() {
                    out.push_str("    ");
                    out.push_str(line);
                }
            }
            out
        }
        Block::Raw(text) => text.clone(),
    }
}

fn callout_tag(kind: CalloutKind) -> &'static str {
    match kind {
        CalloutKind::Note => "NOTE",
        CalloutKind::Tip => "TIP",
        CalloutKind::Important => "IMPORTANT",
        CalloutKind::Warning => "WARNING",
        CalloutKind::Caution => "CAUTION",
    }
}

fn quote(inner: &str) -> String {
    inner
        .split('\n')
        .map(|l| {
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn item(marker: &str, indent: usize, blocks: &[crate::model::Block]) -> String {
    let inner = render_blocks(blocks, true);
    let pad = " ".repeat(indent);
    let mut lines = inner.split('\n');
    let first = lines.next().unwrap_or_default();
    let mut out = if first.is_empty() {
        marker.to_string()
    } else {
        format!("{marker} {first}")
    };
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(&pad);
            out.push_str(line);
        }
    }
    out
}

fn longest_run(text: &str, c: char) -> usize {
    let mut best = 0;
    let mut cur = 0;
    for ch in text.chars() {
        if ch == c {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best
}

fn code_block(language: &str, text: &str) -> String {
    let fence_char = if language.contains('`') { '~' } else { '`' };
    let fence = fence_char
        .to_string()
        .repeat((longest_run(text, fence_char) + 1).max(3));
    let info = language.replace('\n', " ");
    if text.is_empty() {
        format!("{fence}{info}\n{fence}")
    } else {
        format!("{fence}{info}\n{text}\n{fence}")
    }
}

fn table(t: &Table) -> String {
    let mut lines = Vec::with_capacity(t.rows.len() + 1);
    for (i, row) in t.rows.iter().enumerate() {
        let cells: Vec<String> = (0..t.align.len())
            .map(|c| {
                row.get(c)
                    .map(|cell| render_inline(&trim_ends(cell), Ctx::Cell))
                    .unwrap_or_default()
            })
            .collect();
        lines.push(format!("| {} |", cells.join(" | ")));
        if i == 0 {
            let delims: Vec<&str> = t
                .align
                .iter()
                .map(|a| match a {
                    Align::None => "---",
                    Align::Left => ":---",
                    Align::Center => ":---:",
                    Align::Right => "---:",
                })
                .collect();
            lines.push(format!("| {} |", delims.join(" | ")));
        }
    }
    lines.join("\n")
}

fn image(img: &Image) -> String {
    let mut alt = String::new();
    for c in img.alt.chars() {
        if matches!(
            c,
            '\\' | '[' | ']' | '*' | '_' | '`' | '~' | '<' | '&' | '='
        ) {
            alt.push('\\');
        }
        alt.push(if c == '\n' { ' ' } else { c });
    }
    let mut out = format!("![{alt}]({}", link_dest(&img.src));
    if let Some(title) = &img.title {
        out.push(' ');
        out.push_str(&link_title(title));
    }
    out.push(')');
    if let Some(w) = img.width {
        out.push_str(&format!("{{width={w}}}"));
    }
    out
}

fn link_dest(href: &str) -> String {
    let needs_angle = href.is_empty()
        || href.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '(' | ')' | '\\')
        });
    let mut out = String::with_capacity(href.len() + 2);
    if needs_angle {
        out.push('<');
    }
    for (i, c) in href.char_indices() {
        let escape = match c {
            '<' | '>' | '\\' => needs_angle,
            '&' => entity_like(&href[i..]),
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        out.push(if c == '\n' { ' ' } else { c });
    }
    if needs_angle {
        out.push('>');
    }
    out
}

fn link_title(title: &str) -> String {
    let mut out = String::from("\"");
    for c in title.chars() {
        if matches!(c, '"' | '\\' | '&') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// `&name;`, `&#123;` or `&#x1F;` at the start of `s`.
fn entity_like(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('&') else {
        return false;
    };
    let Some(semi) = rest.bytes().take(33).position(|b| b == b';') else {
        return false;
    };
    let body = &rest[..semi];
    if body.is_empty() {
        return false;
    }
    if let Some(num) = body.strip_prefix('#') {
        if let Some(hex) = num.strip_prefix(['x', 'X']) {
            return !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit());
        }
        return !num.is_empty() && num.chars().all(|c| c.is_ascii_digit());
    }
    body.chars().all(|c| c.is_ascii_alphanumeric())
}

// -----------------------------------------------------------------------------
// Inline content
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Ctx {
    Paragraph,
    Heading,
    Cell,
}

fn paragraph(content: &[Inline]) -> String {
    // A single unmarked line has no delimiter checks or breaks to move.
    // Keep only the output bytes, even when the line spans the entire note.
    if let [Inline::Text { text, marks }] = content {
        if marks.is_empty() && !text.contains('\n') {
            let mut raw = String::with_capacity(text.len());
            push_text(&mut raw, None, text, Ctx::Paragraph);
            return protect_line(raw);
        }
    }
    let breaks = content.iter().any(|item| match item {
        Inline::HardBreak => true,
        Inline::Text { text, .. } => text.is_empty() || text.contains('\n'),
        _ => false,
    });
    let raw = if breaks {
        render_inline(&tidy_breaks(content), Ctx::Paragraph)
    } else {
        render_inline(content, Ctx::Paragraph)
    };
    if !raw.contains('\n') {
        return protect_line(raw);
    }
    raw.split('\n')
        .map(|line| protect_line(line.to_owned()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A blank line ends a paragraph and a break at either end of one has no
/// markdown form (`\` alone on its line is a literal backslash), so a line
/// break that would leave an empty line (at the start or end, after another
/// break, after a line of spaces) is dropped.
fn tidy_breaks(content: &[Inline]) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(content.len());
    let mut line_blank = true;
    for item in content {
        match item {
            Inline::HardBreak => {
                if !line_blank {
                    out.push(Inline::HardBreak);
                    line_blank = true;
                }
            }
            Inline::Text { text, marks } => {
                let mut kept = String::with_capacity(text.len());
                for c in text.chars() {
                    if c == '\n' {
                        if line_blank {
                            continue;
                        }
                        line_blank = true;
                    } else if !c.is_whitespace() {
                        line_blank = false;
                    }
                    kept.push(c);
                }
                if !kept.is_empty() {
                    out.push(Inline::Text {
                        text: kept,
                        marks: marks.clone(),
                    });
                }
            }
            atom => {
                out.push(atom.clone());
                line_blank = false;
            }
        }
    }
    // Trailing breaks.
    while let Some(last) = out.last_mut() {
        match last {
            Inline::HardBreak => {
                out.pop();
            }
            Inline::Text { text, .. } if text.ends_with('\n') => {
                text.pop();
                if text.is_empty() {
                    out.pop();
                }
            }
            _ => break,
        }
    }
    out
}

/// Headings and table cells lose whitespace at both ends when read back.
fn trim_ends(content: &[Inline]) -> Vec<Inline> {
    let mut out = content.to_vec();
    while let Some(Inline::Text { text, .. }) = out.first_mut() {
        let trimmed = text.trim_start().len();
        text.replace_range(..text.len() - trimmed, "");
        if !text.is_empty() {
            break;
        }
        out.remove(0);
    }
    while let Some(Inline::Text { text, .. }) = out.last_mut() {
        text.truncate(text.trim_end().len());
        if !text.is_empty() {
            break;
        }
        out.pop();
    }
    out
}

/// Escapes what would start a block construct at the beginning of a
/// paragraph line and keeps leading / trailing spaces the parser would drop.
fn protect_line(mut s: String) -> String {
    if s.starts_with(' ') || s.starts_with('\t') {
        let entity = if s.starts_with(' ') { "&#32;" } else { "&#9;" };
        s.replace_range(..1, entity);
    } else if needs_line_escape(&s) {
        s.insert(0, '\\');
    } else if let Some(at) = ordered_marker_delim(&s) {
        s.insert(at, '\\');
    } else if footnote_def_like(&s) {
        if let Some(at) = s.find("]:") {
            s.insert(at + 1, '\\');
        }
    }
    if s.ends_with(' ') || s.ends_with('\t') {
        let entity = if s.ends_with(' ') { "&#32;" } else { "&#9;" };
        let at = s.len() - 1;
        s.replace_range(at.., entity);
    }
    s
}

fn needs_line_escape(s: &str) -> bool {
    let first = match s.chars().next() {
        Some(c) => c,
        None => return false,
    };
    let second = s[first.len_utf8()..].chars().next();
    let spaced = |c: Option<char>| matches!(c, None | Some(' ') | Some('\t'));
    let trimmed = s.trim_end();
    match first {
        '>' => true,
        '-' | '+' | '*' if spaced(second) => true,
        '-' | '=' if trimmed.chars().all(|c| c == first || c == ' ' || c == '\t') => true,
        // A thematic break.
        '*' | '_'
            if trimmed.chars().filter(|&c| c == first).count() >= 3
                && trimmed.chars().all(|c| c == first || c == ' ' || c == '\t') =>
        {
            true
        }
        '#' => {
            let run = s.chars().take_while(|&c| c == '#').count();
            run <= 6 && spaced(s[run..].chars().next())
        }
        '|' | ':' | '-' => {
            trimmed.contains('-')
                && trimmed
                    .chars()
                    .all(|c| matches!(c, '|' | ':' | '-' | ' ' | '\t'))
        }
        _ => false,
    }
}

/// Byte offset of `.`/`)` when the line starts like an ordered list item.
fn ordered_marker_delim(s: &str) -> Option<usize> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let delim = s.as_bytes().get(digits)?;
    if *delim != b'.' && *delim != b')' {
        return None;
    }
    matches!(
        s.as_bytes().get(digits + 1),
        None | Some(b' ') | Some(b'\t')
    )
    .then_some(digits)
}

fn footnote_def_like(s: &str) -> bool {
    s.starts_with("[^") && s.find("]:").is_some_and(|at| !s[2..at].contains(']'))
}

/// A heading's closing `#` sequence would be eaten by the parser.
fn heading_text(text: &str) -> String {
    let trimmed = text.trim_end_matches('#');
    if trimmed.len() != text.len() && (trimmed.is_empty() || trimmed.ends_with([' ', '\t'])) {
        let mut s = trimmed.to_string();
        s.push('\\');
        s.push_str(&text[trimmed.len()..]);
        s
    } else {
        text.to_string()
    }
}

#[derive(Clone, PartialEq)]
enum Open {
    Link(Link),
    Underline,
    Span(Option<Size>, Option<Color>),
    Strong,
    Em,
    Strike,
    Highlight,
}

impl Open {
    fn satisfied(&self, m: &Marks) -> bool {
        match self {
            Open::Link(l) => m.link.as_ref() == Some(l),
            Open::Underline => m.underline,
            Open::Span(s, c) => (s.is_none() || m.size == *s) && (c.is_none() || m.color == *c),
            Open::Strong => m.strong,
            Open::Em => m.em,
            Open::Strike => m.strike,
            Open::Highlight => m.highlight,
        }
    }

    /// Opening delimiters must not be followed by whitespace, closing ones
    /// not preceded by it.
    fn flanking(&self) -> bool {
        matches!(
            self,
            Open::Strong | Open::Em | Open::Strike | Open::Highlight
        )
    }

    /// Removes a delimiter mark from a run the parser could not read it on.
    fn clear(&self, m: &mut Marks) {
        match self {
            Open::Strong => m.strong = false,
            Open::Em => m.em = false,
            Open::Strike => m.strike = false,
            Open::Highlight => m.highlight = false,
            Open::Link(_) | Open::Underline | Open::Span(..) => {}
        }
    }

    fn opener(&self) -> &'static str {
        match self {
            Open::Link(_) | Open::Span(..) => "[",
            Open::Underline => "<u>",
            Open::Strong => "**",
            Open::Em => "*",
            Open::Strike => "~~",
            Open::Highlight => "==",
        }
    }

    fn closer(&self) -> String {
        match self {
            Open::Link(l) => {
                let mut s = format!("]({}", link_dest(&l.href));
                if let Some(t) = &l.title {
                    s.push(' ');
                    s.push_str(&link_title(t));
                }
                s.push(')');
                s
            }
            Open::Span(s, c) => format!("]{{{}}}", span_text(*s, *c)),
            Open::Underline => "</u>".to_string(),
            other => other.opener().to_string(),
        }
    }
}

fn marks_of(item: &Inline) -> Marks {
    match item {
        Inline::Text { marks, .. } => marks.clone(),
        _ => Marks::default(),
    }
}

/// Index of the last item in the run of equal values starting at `i`.
fn extents<T: PartialEq>(values: &[Option<T>]) -> Vec<usize> {
    let mut ends = vec![0; values.len()];
    let mut i = values.len();
    while i > 0 {
        i -= 1;
        ends[i] = if i + 1 < values.len() && values[i].is_some() && values[i] == values[i + 1] {
            ends[i + 1]
        } else {
            i
        };
    }
    ends
}

/// A whitespace-only run cannot carry a delimiter mark that starts and
/// ends on it (`** **` is not emphasis); such marks are dropped.
fn normalize_runs(items: &[Inline]) -> Vec<Inline> {
    let mut out: Vec<Inline> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let mut item = item.clone();
        if let Inline::Text { text, marks } = &mut item {
            if text.chars().all(char::is_whitespace) {
                let prev = i
                    .checked_sub(1)
                    .map(|p| marks_of(&items[p]))
                    .unwrap_or_default();
                let next = items.get(i + 1).map(marks_of).unwrap_or_default();
                marks.strong &= prev.strong || next.strong;
                marks.em &= prev.em || next.em;
                marks.strike &= prev.strike || next.strike;
                marks.highlight &= prev.highlight || next.highlight;
            }
        }
        match (out.last_mut(), item) {
            (Some(Inline::Text { text: a, marks: ma }), Inline::Text { text: b, marks: mb })
                if *ma == mb =>
            {
                a.push_str(&b)
            }
            (_, item) => out.push(item),
        }
    }
    out
}

/// Inline markdown of one textblock. A delimiter that the parser would not
/// read as one (CommonMark flanking, or the `==` rule of the dialect) drops
/// its mark from the run it covers and the run is rendered again; otherwise
/// the delimiter would come back as literal text and every save would
/// rewrite it once more. Each round removes a mark, so the loop ends.
fn render_inline(items: &[Inline], ctx: Ctx) -> String {
    let mut items = normalize_runs(items);
    loop {
        let (out, seen, delims) = render_pass(&items, ctx);
        let Some(bad) = delims.iter().find(|d| !d.valid(&out, &seen)) else {
            return out;
        };
        for item in &mut items[bad.first..bad.end] {
            if let Inline::Text { marks, .. } = item {
                bad.open.clear(marks);
            }
        }
        items = normalize_runs(&items);
    }
}

/// An open mark: what it is, the item that opened it and where its opening
/// delimiter starts in the output.
struct Frame {
    open: Open,
    first: usize,
    at: usize,
    seen_at: usize,
    overlap: Overlap,
}

/// What the highlight pass of the parser sees: one entry per character or
/// atom, a syntax `=` as `=`, anything else that is not whitespace as itself
/// or `LITERAL`. Delimiters of other marks and code fences leave no entry.
const LITERAL: char = 'x';

/// A closed delimiter mark covering items `first..end`.
struct Delim {
    open: Open,
    first: usize,
    end: usize,
    opener_at: usize,
    closer_at: usize,
    opener_seen: usize,
    closer_seen: usize,
    overlap: Overlap,
}

impl Delim {
    fn valid(&self, out: &str, seen: &[char]) -> bool {
        let token = self.open.opener();
        if !out[self.opener_at..].starts_with(token) || !out[self.closer_at..].starts_with(token) {
            return false;
        }
        if self.open == Open::Highlight {
            return highlight_delim(seen, self.opener_seen, true)
                && highlight_delim(seen, self.closer_seen, false);
        }
        let c = token.chars().next().unwrap_or('*');
        let (prev, next) = run_neighbours(out, self.opener_at, c);
        let opens = left_flanking(prev, next)
            && match self.overlap {
                Overlap::Independent => true,
                Overlap::Adjacent => false,
                Overlap::Nested => !right_flanking(prev, next),
            };
        let (prev, next) = run_neighbours(out, self.closer_at, c);
        opens && right_flanking(prev, next)
    }
}

/// A closer and an opener of the same character in one run (`*a***b**`)
/// are paired by the parser in its own way; the opener gives way.
///
/// An opener that could also close (`*` between two punctuation marks or
/// inside a word) closes an enclosing mark of the same character instead of
/// opening its own.
enum Overlap {
    Independent,
    Adjacent,
    Nested,
}

/// Characters around the run of unescaped `c` containing byte `at`
/// (`None` = start or end of the text, which counts as whitespace).
fn run_neighbours(out: &str, at: usize, c: char) -> (Option<char>, Option<char>) {
    let mut start = at;
    while ends_with_syntax(&out[..start], c) {
        start -= c.len_utf8();
    }
    let mut end = at;
    while out[end..].starts_with(c) {
        end += c.len_utf8();
    }
    (out[..start].chars().next_back(), out[end..].chars().next())
}

fn md_ws(c: Option<char>) -> bool {
    c.is_none_or(char::is_whitespace)
}

/// CommonMark punctuation: ASCII punctuation plus Unicode symbols and
/// punctuation, approximated as non-ASCII characters that are neither
/// alphanumeric nor whitespace.
fn md_punct(c: Option<char>) -> bool {
    c.is_some_and(|c| {
        c.is_ascii_punctuation() || (!c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace())
    })
}

fn left_flanking(prev: Option<char>, next: Option<char>) -> bool {
    !md_ws(next) && (!md_punct(next) || md_ws(prev) || md_punct(prev))
}

fn right_flanking(prev: Option<char>, next: Option<char>) -> bool {
    !md_ws(prev) && (!md_punct(prev) || md_ws(next) || md_punct(next))
}

/// `==` must be a run of exactly two syntax `=` with non-space content on
/// its inner side, as the highlight pass of the parser sees it.
fn highlight_delim(seen: &[char], at: usize, opener: bool) -> bool {
    let before = at.checked_sub(1).and_then(|k| seen.get(k)).copied();
    let after = seen.get(at + 2).copied();
    if before == Some('=') || after == Some('=') {
        return false;
    }
    !md_ws(if opener { after } else { before })
}

fn render_pass(items: &[Inline], ctx: Ctx) -> (String, Vec<char>, Vec<Delim>) {
    let marks: Vec<Marks> = items.iter().map(marks_of).collect();
    let highlights = marks.iter().any(|m| m.highlight);
    let size_end = extents(&marks.iter().map(|m| m.size).collect::<Vec<_>>());
    let color_end = extents(&marks.iter().map(|m| m.color).collect::<Vec<_>>());
    let mut out = String::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut delims: Vec<Delim> = Vec::new();
    let mut seen: Vec<char> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let m = &marks[i];
        if let Some(link) = autolink(items, i) {
            close_from(&mut out, &mut seen, &mut stack, 0, i, &mut delims);
            out.push('<');
            out.push_str(&link);
            out.push('>');
            seen.push(LITERAL);
            continue;
        }
        let keep = stack
            .iter()
            .position(|f| !f.open.satisfied(m))
            .unwrap_or(stack.len());
        close_from(&mut out, &mut seen, &mut stack, keep, i, &mut delims);
        let open_now = |o: &Open| stack.iter().any(|f| f.open == *o);
        let mut opens: Vec<Open> = Vec::new();
        if let Some(l) = &m.link {
            if !stack.iter().any(|f| matches!(f.open, Open::Link(_))) {
                opens.push(Open::Link(l.clone()));
            }
        }
        if m.underline && !open_now(&Open::Underline) {
            opens.push(Open::Underline);
        }
        let need_size = m.size.filter(|_| {
            !stack
                .iter()
                .any(|f| matches!(f.open, Open::Span(Some(_), _)))
        });
        let need_color = m.color.filter(|_| {
            !stack
                .iter()
                .any(|f| matches!(f.open, Open::Span(_, Some(_))))
        });
        match (need_size, need_color) {
            (Some(s), Some(c)) if size_end[i] == color_end[i] => {
                opens.push(Open::Span(Some(s), Some(c)))
            }
            (Some(s), Some(c)) if size_end[i] > color_end[i] => {
                opens.push(Open::Span(Some(s), None));
                opens.push(Open::Span(None, Some(c)));
            }
            (Some(s), Some(c)) => {
                opens.push(Open::Span(None, Some(c)));
                opens.push(Open::Span(Some(s), None));
            }
            (Some(s), None) => opens.push(Open::Span(Some(s), None)),
            (None, Some(c)) => opens.push(Open::Span(None, Some(c))),
            (None, None) => {}
        }
        for (flag, open) in [
            (m.strong, Open::Strong),
            (m.em, Open::Em),
            (m.strike, Open::Strike),
            (m.highlight, Open::Highlight),
        ] {
            if flag && !open_now(&open) {
                opens.push(open);
            }
        }
        let text = match item {
            Inline::Text { text, .. } => Some(text.as_str()),
            _ => None,
        };
        let mut text_from = 0usize;
        for open in opens {
            if open.flanking() {
                // Whitespace right after an opening delimiter stays outside.
                if let Some(t) = text {
                    let ws: usize = t[text_from..]
                        .chars()
                        .take_while(|c| c.is_whitespace())
                        .map(char::len_utf8)
                        .sum();
                    if ws > 0 && !m.code {
                        push_text(
                            &mut out,
                            highlights.then_some(&mut seen),
                            &t[text_from..text_from + ws],
                            ctx,
                        );
                        text_from += ws;
                    }
                }
            }
            if open.opener() == "[" {
                escape_trailing_bang(&mut out);
            }
            if open == Open::Highlight {
                escape_trailing_equals(&mut out, &mut seen);
            }
            let at = out.len();
            let seen_at = seen.len();
            out.push_str(open.opener());
            if open == Open::Highlight {
                seen.extend(['=', '=']);
            }
            // The previous closer and currently open marks are exactly
            // the two neighbours needed to resolve ambiguous delimiters.
            // Retain this information instead of rescanning every pair.
            let symbol = open.opener().as_bytes()[0];
            let overlap = if delims.last().is_some_and(|d| {
                d.open.opener().as_bytes()[0] == symbol && d.closer_at + d.open.opener().len() == at
            }) {
                Overlap::Adjacent
            } else if stack
                .iter()
                .any(|f| f.open.opener().as_bytes()[0] == symbol && f.at < at)
            {
                Overlap::Nested
            } else {
                Overlap::Independent
            };
            stack.push(Frame {
                open,
                first: i,
                at,
                seen_at,
                overlap,
            });
        }
        match item {
            Inline::Text { text, marks } => {
                let rest = &text[text_from..];
                if marks.code {
                    out.push_str(&code_span(rest, ctx));
                    if highlights {
                        seen.extend(rest.chars().map(|c| match c {
                            '\n' => ' ',
                            '=' => LITERAL,
                            c => c,
                        }));
                    }
                } else {
                    push_text(&mut out, highlights.then_some(&mut seen), rest, ctx);
                }
            }
            Inline::HardBreak => {
                out.push_str(if ctx == Ctx::Paragraph {
                    "\\\n"
                } else {
                    "<br>"
                });
                seen.push('\n');
            }
            Inline::WikiLink(w) | Inline::Embed(w) => {
                let embed = matches!(item, Inline::Embed(_));
                if wiki_target_writable(w) {
                    if !embed {
                        escape_trailing_bang(&mut out);
                    }
                    out.push_str(if embed { "![[" } else { "[[" });
                    let inner = wiki_inner(w);
                    out.push_str(&if ctx == Ctx::Cell {
                        inner.replace('|', "\\|")
                    } else {
                        inner
                    });
                    out.push_str("]]");
                    seen.push(LITERAL);
                } else {
                    let text = format!("{}[[{}]]", if embed { "!" } else { "" }, wiki_inner(w));
                    push_text(&mut out, highlights.then_some(&mut seen), &text, ctx);
                }
            }
            Inline::Tag(name) => {
                seen.push(LITERAL);
                out.push('#');
                out.push_str(name);
            }
            Inline::Mention(name) => {
                seen.push(LITERAL);
                out.push('@');
                out.push_str(name);
            }
            Inline::FootnoteRef(label) => {
                escape_trailing_bang(&mut out);
                seen.push(LITERAL);
                out.push_str("[^");
                out.push_str(label);
                out.push(']');
            }
        }
    }
    close_from(&mut out, &mut seen, &mut stack, 0, items.len(), &mut delims);
    (out, seen, delims)
}

/// `s` ends with `c` that no backslash escapes (`\\!` ends with a syntax
/// `!`, `\!` does not).
fn ends_with_syntax(s: &str, c: char) -> bool {
    let Some(rest) = s.strip_suffix(c) else {
        return false;
    };
    rest.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 0
}

/// A `==` delimiter next to text ending in `=` would lengthen its run, and
/// escaping only the last `=` of `===` would leave a `==` delimiter behind,
/// so the whole trailing run is escaped.
fn escape_trailing_equals(out: &mut String, seen: &mut [char]) {
    let mut n = 0;
    while ends_with_syntax(&out[..out.len() - n], '=') {
        n += 1;
    }
    if n == 0 {
        return;
    }
    out.truncate(out.len() - n);
    for _ in 0..n {
        out.push_str("\\=");
    }
    let from = seen.len().saturating_sub(n);
    for c in &mut seen[from..] {
        *c = LITERAL;
    }
}

fn escape_trailing_bang(out: &mut String) {
    if ends_with_syntax(out, '!') {
        out.pop();
        out.push_str("\\!");
    }
}

fn close_from(
    out: &mut String,
    seen: &mut Vec<char>,
    stack: &mut Vec<Frame>,
    from: usize,
    end: usize,
    delims: &mut Vec<Delim>,
) {
    while stack.len() > from {
        let Some(frame) = stack.pop() else { break };
        if frame.open.flanking() {
            // Whitespace right before a closing delimiter moves after it.
            let trimmed = out.trim_end_matches(|c: char| c.is_whitespace()).len();
            let ws = out.split_off(trimmed);
            let seen_ws = seen.split_off(seen.len().saturating_sub(ws.chars().count()));
            if frame.open == Open::Highlight {
                escape_trailing_equals(out, seen);
            }
            let closer_at = out.len();
            let closer_seen = seen.len();
            out.push_str(&frame.open.closer());
            if frame.open == Open::Highlight {
                seen.extend(['=', '=']);
            }
            out.push_str(&ws);
            seen.extend(seen_ws);
            delims.push(Delim {
                open: frame.open,
                first: frame.first,
                end,
                opener_at: frame.at,
                closer_at,
                opener_seen: frame.seen_at,
                closer_seen,
                overlap: frame.overlap,
            });
        } else {
            out.push_str(&frame.open.closer());
        }
    }
}

/// `<href>` when item `i` is the whole text of a link that equals its target.
fn autolink(items: &[Inline], i: usize) -> Option<String> {
    let Inline::Text { text, marks } = &items[i] else {
        return None;
    };
    let link = marks.link.as_ref()?;
    let only_link = Marks {
        link: Some(link.clone()),
        ..Marks::default()
    };
    if *marks != only_link || link.title.is_some() || *text != link.href {
        return None;
    }
    let same_link = |j: usize| matches!(&items[j], Inline::Text { marks, .. } if marks.link.as_ref() == Some(link));
    if (i > 0 && same_link(i - 1)) || (i + 1 < items.len() && same_link(i + 1)) {
        return None;
    }
    let href = &link.href;
    if href
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '\\'))
    {
        return None;
    }
    // Email autolinks keep their target without `mailto:`.
    if !href.contains(':') {
        let email = href.split_once('@').is_some_and(|(user, host)| {
            !user.is_empty()
                && user
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c))
                && host.contains('.')
                && host.split('.').all(|p| {
                    !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                })
        });
        return email.then(|| href.clone());
    }
    let scheme_len = href.find(':')?;
    let scheme = &href[..scheme_len];
    let uri = scheme.len() >= 2
        && scheme.len() <= 32
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    uri.then(|| href.clone())
}

fn code_span(text: &str, ctx: Ctx) -> String {
    let text = text.replace('\n', " ");
    let text = if ctx == Ctx::Cell {
        text.replace('|', "\\|")
    } else {
        text
    };
    let fence = "`".repeat(longest_run(&text, '`') + 1);
    let pad = text.starts_with('`')
        || text.ends_with('`')
        || (text.starts_with(' ') && text.ends_with(' ') && !text.chars().all(|c| c == ' '));
    if pad {
        format!("{fence} {text} {fence}")
    } else {
        format!("{fence}{text}{fence}")
    }
}

fn push_text(out: &mut String, mut seen: Option<&mut Vec<char>>, text: &str, ctx: Ctx) {
    let significant = text.trim_end().len();
    let mut start = 0;
    for (at, byte) in text.bytes().enumerate() {
        // All escape candidates are ASCII, so these offsets always land on
        // UTF-8 boundaries. Copy the intervening text as a single string.
        if !byte.is_ascii_punctuation() && byte != b'\n' {
            continue;
        }
        let literal = &text[start..at];
        out.push_str(literal);
        if let Some(seen) = seen.as_deref_mut() {
            seen.extend(literal.chars());
        }
        let c = char::from(byte);
        start = at + 1;
        let prev = out.chars().next_back();
        let rest = &text[start..];
        // Whitespace ending the run may move behind a closing delimiter, so
        // what really follows is unknown.
        let next = if start < significant {
            rest.chars().next()
        } else {
            None
        };
        let ws = |x: Option<char>| x.is_some_and(char::is_whitespace);
        let escape = match c {
            // Whitespace after it may be moved behind a delimiter or become
            // `&#32;` at the end of a line, both of which it would escape.
            '\\' => next.is_none_or(|n| n.is_ascii_punctuation() || n.is_whitespace()),
            // `]` unescaped in the output closes a wiki link or footnote
            // reference; `(` or `{` right after it would read as a link or
            // span destination.
            '(' | '{' => prev == Some(']'),
            '`' | '[' | ']' => true,
            '*' | '~' => !(ws(prev) && ws(next)),
            '_' => {
                let alnum = |x: Option<char>| x.is_some_and(char::is_alphanumeric);
                !((alnum(prev) && alnum(next)) || (ws(prev) && ws(next)))
            }
            // Anything but whitespace after `<` may start HTML or an
            // autolink (`<.@n>` is an email address).
            '<' => !ws(next),
            '&' => entity_like(&text[at..]),
            '#' => is_boundary(prev) && tag_body(rest).1.is_some(),
            '@' => is_boundary(prev) && mention_body(rest).is_some(),
            '|' => ctx == Ctx::Cell,
            '=' => {
                // Right after a closing `==` any `=` would lengthen the run;
                // an escaped `\=` before is not part of a run.
                let prev_syntax = ends_with_syntax(out, '=');
                (at == 0 && prev_syntax)
                    || (!prev_syntax
                        && rest.starts_with('=')
                        && !rest.starts_with("==")
                        && !(ws(prev) && ws(rest.chars().nth(1))))
            }
            _ => false,
        };
        if escape {
            out.push('\\');
        }
        let c = if c == '\n' && ctx != Ctx::Paragraph {
            ' '
        } else {
            c
        };
        out.push(c);
        if let Some(seen) = seen.as_deref_mut() {
            seen.push(if escape && c == '=' { LITERAL } else { c });
        }
    }
    out.push_str(&text[start..]);
    if let Some(seen) = seen {
        seen.extend(text[start..].chars());
    }
}
