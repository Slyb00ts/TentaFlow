// =============================================================================
// File: addons/notes/src/markup.rs
// Purpose: pure reader of the note markdown for N3: `#tag` references,
//          `[[Title]]` / `[[Title#Heading]]` / `[[Title|label]]` wiki-links and
//          ATX headings (table of contents), all outside fenced code blocks
//          and inline code spans. Also the tag rewrite used by the tag rename,
//          merge and delete jobs, and the title normalization wiki-links are
//          matched by, and the plain text of a note for list previews. No host calls - everything here is unit-tested natively.
// Example: let p = markup::parse("# Plan\nSee [[Budget#Q1|q1]] #work");
//          assert_eq!(p.tags, vec!["work"]);
// =============================================================================

use std::collections::HashMap;

use tentaflow_sdk_spec::fold::fold;

/// Longest tag kept, in characters; a longer `#run` is not a tag.
pub const MAX_TAG_CHARS: usize = 64;
/// Distinct tags kept per note.
pub const MAX_TAGS: usize = 256;
/// Wiki-links kept per note.
pub const MAX_LINKS: usize = 512;
/// Longest wiki-link target, in characters; a longer one is not a link.
pub const MAX_TARGET_CHARS: usize = 256;
/// Headings kept per note.
pub const MAX_HEADINGS: usize = 512;

/// One `#tag` occurrence: normalized tag and the byte span of `#tag`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRef {
    pub tag: String,
    pub start: usize,
    pub end: usize,
}

/// One `[[...]]` occurrence. `start..end` spans the brackets, leaving
/// an embed's leading exclamation mark intact when the target changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiLink {
    pub target: String,
    pub anchor: Option<String>,
    pub label: Option<String>,
    pub start: usize,
    pub end: usize,
}

/// One ATX heading; `start` is the byte offset of its line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    pub start: usize,
}

/// What one note's markdown holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// Distinct normalized tags, sorted.
    pub tags: Vec<String>,
    /// Every tag occurrence in text order (rewrites need all of them).
    pub tag_refs: Vec<TagRef>,
    pub links: Vec<WikiLink>,
    pub headings: Vec<Heading>,
}

/// Normal form of a tag: lowercase, without the leading `#` and trailing `/`.
/// Letters, digits, `-`, `_` and `/` only, at least one letter, at most
/// [`MAX_TAG_CHARS`]. `None` for anything else.
pub fn normalize_tag(raw: &str) -> Option<String> {
    // Tags typed before N3 were free text; inner spaces become '-' so
    // "dom rodzina" survives as `dom-rodzina` instead of being dropped.
    let joined = raw.split_whitespace().collect::<Vec<_>>().join("-");
    let body = joined.trim_start_matches('#').trim_end_matches('/');
    if body.is_empty() || body.chars().count() > MAX_TAG_CHARS {
        return None;
    }
    if !body.chars().all(is_tag_char) || !body.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(body.chars().flat_map(char::to_lowercase).collect())
}

/// Title form wiki-links are matched by: the SDK fold (lowercase, diacritics
/// of covered letters removed), whitespace collapsed, trimmed.
pub fn norm_title(title: &str) -> String {
    fold(title).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '/')
}

/// A fence opening or closing line: indent of at most 3 spaces, then at
/// least three backticks or tildes. Returns (fence char, run length, rest).
fn fence(line: &str) -> Option<(char, usize, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let c = rest.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let run = rest.chars().take_while(|&x| x == c).count();
    if run < 3 {
        return None;
    }
    Some((c, run, &rest[run..]))
}

/// ATX heading of a line: (level, offset of the heading text in the line).
fn atx_heading(line: &str) -> Option<(u8, usize)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    match rest[level..].chars().next() {
        None => Some((level as u8, line.len())),
        Some(' ') | Some('\t') => Some((level as u8, indent + level + 1)),
        _ => None,
    }
}

/// Heading text without the optional closing `#` sequence.
fn heading_text(raw: &str) -> String {
    let trimmed = raw.trim();
    let without = trimmed.trim_end_matches('#');
    if without.len() != trimmed.len() && (without.is_empty() || without.ends_with([' ', '\t'])) {
        without.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Readable text of markdown for a list preview: block markers (headings,
/// quotes, bullets, task boxes, fences, rules, table separators) and inline
/// markup (emphasis, code ticks, links, images, wiki-links, escapes) dropped,
/// the visible text kept. The input may be a prefix cut anywhere, so an
/// unclosed link still yields its text.
pub fn plain_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        plain_line(line, &mut out);
    }
    out
}

/// Appends the readable text of one line and a line break; nothing for a line
/// that carries no text.
pub fn plain_line(line: &str, out: &mut String) {
    if fence(line).is_some() {
        return;
    }
    let body = block_text(line);
    if !body.is_empty() {
        inline_text(body, out);
        out.push('\n');
    }
}

/// The text of one line without its block markers; empty for a line that
/// carries no text of its own (a rule or a table separator).
fn block_text(line: &str) -> &str {
    if let Some((_, offset)) = atx_heading(line) {
        let raw = line[offset..].trim();
        let without = raw.trim_end_matches('#');
        return if without.is_empty() || without.ends_with([' ', '\t']) {
            without.trim_end()
        } else {
            raw
        };
    }
    let mut rest = line.trim();
    while let Some(after) = rest.strip_prefix('>') {
        rest = after.trim_start();
    }
    if rest.len() >= 3
        && rest.chars().all(|c| matches!(c, '-' | '*' | '_' | ' '))
        && rest.chars().filter(|c| *c != ' ').count() >= 3
    {
        return "";
    }
    if rest.contains('|')
        && rest.contains('-')
        && rest.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
    {
        return "";
    }
    if let Some(after) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        rest = after.trim_start();
    } else {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && digits <= 9 {
            let tail = &rest[digits..];
            if let Some(after) = tail.strip_prefix(". ").or_else(|| tail.strip_prefix(") ")) {
                rest = after.trim_start();
            }
        }
    }
    for box_marker in ["[ ] ", "[x] ", "[X] "] {
        if let Some(after) = rest.strip_prefix(box_marker) {
            return after.trim_start();
        }
    }
    rest
}

/// Appends the visible text of one line's inline markup to `out`.
fn inline_text(line: &str, out: &mut String) {
    let mut i = 0;
    while i < line.len() {
        let rest = &line[i..];
        if rest.starts_with("[[") {
            let inner_end = rest.find("]]").unwrap_or(rest.len());
            let inner = &rest[2..inner_end];
            let shown = match inner.split_once('|') {
                Some((_, label)) => label,
                None => inner.split('#').next().unwrap_or(inner),
            };
            out.push_str(shown.trim());
            i += (inner_end + 2).min(rest.len());
            continue;
        }
        let image = rest.starts_with("![");
        if image || rest.starts_with('[') {
            let open = if image { 2 } else { 1 };
            let Some(close) = rest[open..].find(']').map(|c| c + open) else {
                inline_text(&rest[open..], out);
                return;
            };
            let label = &rest[open..close];
            let after = &rest[close + 1..];
            if after.starts_with('(') {
                inline_text(label, out);
                let Some(target_end) = after.find(')') else {
                    return;
                };
                i += close + 1 + target_end + 1;
                if line[i..].starts_with('{') {
                    if let Some(attr_end) = line[i..].find('}') {
                        i += attr_end + 1;
                    }
                }
                continue;
            }
            out.push('[');
            i += 1;
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        match c {
            '\\' => {
                let next = rest[1..].chars().next();
                match next {
                    Some(n) if n.is_ascii_punctuation() => {
                        out.push(n);
                        i += 2;
                    }
                    // A hard break (`\` ending the line): the line break that
                    // follows it is the reader's text, not the marker.
                    None => i += 1,
                    _ => {
                        out.push('\\');
                        i += 1;
                    }
                }
            }
            '*' | '`' => i += 1,
            '~' | '=' if rest[1..].starts_with(c) => i += 2,
            '_' => {
                let prev_word = line[..i].chars().next_back().is_some_and(char::is_alphanumeric);
                let next_word = rest[1..].chars().next().is_some_and(char::is_alphanumeric);
                if prev_word && next_word {
                    out.push('_');
                }
                i += 1;
            }
            '|' => {
                out.push(' ');
                i += 1;
            }
            // The serializer writes a space ending a line as `&#32;`.
            '&' => match entity(rest) {
                Some((decoded, len)) => {
                    out.push(decoded);
                    i += len;
                }
                None => {
                    out.push('&');
                    i += 1;
                }
            },
            // Up to the next character that may start markup in one piece:
            // the notes list previews every note on panel open.
            _ => {
                let start = c.len_utf8();
                let run = rest.as_bytes()[start..]
                    .iter()
                    .position(|b| {
                        matches!(
                            b,
                            b'[' | b'!' | b'\\' | b'*' | b'`' | b'~' | b'=' | b'_' | b'|' | b'&'
                        )
                    })
                    .map_or(rest.len(), |n| start + n);
                out.push_str(&rest[..run]);
                i += run;
            }
        }
    }
}

/// A character reference at the start of `s`: the character and the
/// reference's length. Numeric ones and the few named ones markdown needs.
fn entity(s: &str) -> Option<(char, usize)> {
    let end = s.get(..12).unwrap_or(s).find(';')?;
    let body = &s[1..end];
    let decoded = if let Some(num) = body.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        char::from_u32(code)?
    } else {
        match body {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => ' ',
            _ => return None,
        }
    };
    Some((decoded, end + 1))
}

/// Reads the whole note.
pub fn parse(text: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut open_fence: Option<(char, usize)> = None;
    let mut offset = 0usize;
    for raw_line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\n', '\r']);
        if let Some((c, run)) = open_fence {
            if let Some((fc, frun, rest)) = fence(line) {
                if fc == c && frun >= run && rest.trim().is_empty() {
                    open_fence = None;
                }
            }
            continue;
        }
        if let Some((c, run, info)) = fence(line) {
            // A backtick fence's info string holds no backtick; otherwise
            // the line is inline code, not a fence.
            if c == '~' || !info.contains('`') {
                open_fence = Some((c, run));
                continue;
            }
        }
        let mut inline_from = 0usize;
        if let Some((level, text_at)) = atx_heading(line) {
            if out.headings.len() < MAX_HEADINGS {
                out.headings.push(Heading {
                    level,
                    text: heading_text(&line[text_at.min(line.len())..]),
                    start: line_start,
                });
            }
            inline_from = text_at.min(line.len());
        }
        scan_inline(line, line_start, inline_from, &mut out);
    }
    let mut tags: Vec<String> = out.tag_refs.iter().map(|r| r.tag.clone()).collect();
    tags.sort();
    tags.dedup();
    tags.truncate(MAX_TAGS);
    out.tags = tags;
    out
}

/// Next occurrence of a two-byte marker at or after a position. The scan
/// only moves forward, so the cached hit is reused until the scan passes it
/// and every byte of the line is searched at most once (a line of `[[`
/// without `]]` stays linear).
struct NextMarker<'a> {
    line: &'a str,
    marker: &'static str,
    /// (searched from, hit).
    cached: Option<(usize, Option<usize>)>,
}

impl<'a> NextMarker<'a> {
    fn new(line: &'a str, marker: &'static str) -> Self {
        Self {
            line,
            marker,
            cached: None,
        }
    }

    fn at_or_after(&mut self, pos: usize) -> Option<usize> {
        if let Some((from, hit)) = self.cached {
            match hit {
                Some(h) if from <= pos && h >= pos => return Some(h),
                None if from <= pos => return None,
                _ => {}
            }
        }
        let hit = self
            .line
            .get(pos..)
            .and_then(|rest| rest.find(self.marker))
            .map(|r| pos + r);
        self.cached = Some((pos, hit));
        hit
    }
}

/// Backtick runs of one line by length, built on the first backtick, so
/// finding a span's closing run is a lookup, not a rescan per opener.
#[derive(Default)]
struct BacktickRuns {
    by_len: Option<HashMap<usize, Vec<usize>>>,
}

impl BacktickRuns {
    /// End (exclusive) of the first run of exactly `run` backticks starting
    /// at or after `from`.
    fn closing(&mut self, bytes: &[u8], from: usize, run: usize) -> Option<usize> {
        let by_len = self.by_len.get_or_insert_with(|| {
            let mut map: HashMap<usize, Vec<usize>> = HashMap::new();
            let mut j = 0;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let len = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                    map.entry(len).or_default().push(j);
                    j += len;
                } else {
                    j += 1;
                }
            }
            map
        });
        let starts = by_len.get(&run)?;
        let k = starts.partition_point(|&s| s < from);
        starts.get(k).map(|&s| s + run)
    }
}

/// Tags, links and code spans of one line from byte `from` on. Linear in
/// the line length.
fn scan_inline(line: &str, line_start: usize, from: usize, out: &mut Parsed) {
    let bytes = line.as_bytes();
    let mut closes = NextMarker::new(line, "]]");
    let mut opens = NextMarker::new(line, "[[");
    let mut runs = BacktickRuns::default();
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => {
                let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                match runs.closing(bytes, i + run, run) {
                    Some(end) => i = end,
                    // An unclosed run is literal text.
                    None => i += run,
                }
            }
            b'[' if bytes.get(i + 1) == Some(&b'[') => {
                let Some(close) = closes.at_or_after(i + 2) else {
                    // No `]]` left on the line; the cached miss answers every
                    // later opener at once, and tags after it still count.
                    i += 2;
                    continue;
                };
                let end = close + 2;
                // The inner text holds another `[[` iff one starts before
                // the closing `]]` ends.
                let nested = opens.at_or_after(i + 2).is_some_and(|o| o + 2 <= close);
                if !nested {
                    // A document embed points at the same note as a normal
                    // link. File embeds have already become att: destinations.
                    if out.links.len() < MAX_LINKS {
                        let inner = &line[i + 2..close];
                        if let Some(link) = wiki_link(inner, line_start + i, line_start + end) {
                            out.links.push(link);
                        }
                    }
                    i = end;
                } else {
                    i += 2;
                }
            }
            b'#' => {
                let boundary = i == 0 || {
                    let prev = line[..i].chars().next_back().unwrap_or(' ');
                    prev.is_whitespace() || prev == '('
                };
                let body_len: usize = line[i + 1..]
                    .chars()
                    .take_while(|&c| is_tag_char(c))
                    .map(char::len_utf8)
                    .sum();
                if boundary && body_len > 0 {
                    let raw = &line[i + 1..i + 1 + body_len];
                    let kept = raw.trim_end_matches('/');
                    if let Some(tag) = normalize_tag(kept) {
                        out.tag_refs.push(TagRef {
                            tag,
                            start: line_start + i,
                            end: line_start + i + 1 + kept.len(),
                        });
                    }
                }
                i += 1 + body_len;
            }
            _ => {
                // Jump to the next byte that can open something. All three
                // are ASCII, so no UTF-8 continuation byte matches and the
                // jump lands on a char boundary; decoding char by char made
                // a 20 MB note cost more than a call's fuel.
                i += 1 + bytes[i + 1..]
                    .iter()
                    .position(|&b| matches!(b, b'`' | b'[' | b'#'))
                    .unwrap_or(bytes.len() - i - 1);
            }
        }
    }
}

/// `Title`, `Title#Heading`, `Title|label`, `Title#Heading|label`.
fn wiki_link(inner: &str, start: usize, end: usize) -> Option<WikiLink> {
    let (target_part, label) = match inner.split_once('|') {
        Some((t, l)) => (t, Some(l.trim()).filter(|l| !l.is_empty())),
        None => (inner, None),
    };
    let (target, anchor) = match target_part.split_once('#') {
        Some((t, a)) => (t.trim(), Some(a.trim()).filter(|a| !a.is_empty())),
        None => (target_part.trim(), None),
    };
    if target.is_empty() || target.chars().count() > MAX_TARGET_CHARS {
        return None;
    }
    Some(WikiLink {
        target: target.to_string(),
        anchor: anchor.map(str::to_string),
        label: label.map(str::to_string),
        start,
        end,
    })
}

/// The text with every `#tag` occurrence of `from` - and of its nested tags
/// `from/...` - renamed to `to`, or turned into plain text (`#tag` -> `tag`)
/// when `to` is `None`. Code, links and embeds stay untouched. `None` when
/// nothing matched.
pub fn rewrite_tag(text: &str, from: &str, to: Option<&str>) -> Option<String> {
    let nested = format!("{from}/");
    let parsed = parse(text);
    let hits: Vec<&TagRef> = parsed
        .tag_refs
        .iter()
        .filter(|r| r.tag == from || r.tag.starts_with(&nested))
        .collect();
    if hits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len() + 16);
    let mut copied = 0usize;
    for hit in hits {
        out.push_str(&text[copied..hit.start]);
        let original = &text[hit.start + 1..hit.end];
        match to {
            Some(new) => {
                // Keep the nested part as written; the parent part becomes
                // the new name.
                let parent_chars = from.chars().count();
                let rest: String = original.chars().skip(parent_chars).collect();
                out.push('#');
                out.push_str(new);
                out.push_str(&rest);
            }
            None => out.push_str(original),
        }
        copied = hit.end;
    }
    out.push_str(&text[copied..]);
    Some(out)
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_keeps_only_what_a_reader_sees() {
        let md = "# Plan *Q1* #\n> - [x] **done** [site](https://x.io) and [[Budget#Q1|q1]]\n\
                  ```rust\nlet a_b = 1;\n```\n| a | b |\n|---|:-:|\n---\n\
                  ![chart](c.png){width=50%} snake_case __bold__ ~~old~~ \\* a&#32; &amp; [cut](http\n\
                  Po pustym akapicie\\\npo dwóch \\ złamaniach\\";
        assert_eq!(
            plain_text(md),
            "Plan Q1\ndone site and q1\nlet a_b = 1;\n  a   b  \n\
             chart snake_case bold old * a  & cut\nPo pustym akapicie\npo dwóch \\ złamaniach\n"
        );
    }

    fn tags(text: &str) -> Vec<String> {
        parse(text).tags
    }

    #[test]
    fn tags_need_a_boundary_and_a_letter() {
        assert_eq!(tags("#work and #Home"), vec!["home", "work"]);
        assert_eq!(tags("(#paren) x#no a#b"), vec!["paren"]);
        assert_eq!(tags("#123 #1a #2027-q1"), vec!["1a", "2027-q1"]);
        assert_eq!(tags("#projekt/łódź/ #Żółw"), vec!["projekt/łódź", "żółw"]);
        assert_eq!(
            tags("\\#escaped &#123; http://x.pl/#frag"),
            Vec::<String>::new()
        );
        assert_eq!(tags("[t](http://x.pl#frag) #ok"), vec!["ok"]);
        assert_eq!(tags("[[Note#anchor]] ![[img #x]] #real"), vec!["real"]);
        let long = format!("#{}", "a".repeat(MAX_TAG_CHARS + 1));
        assert!(tags(&long).is_empty());
    }

    #[test]
    fn headings_are_not_tags_but_tags_inside_headings_count() {
        let p = parse(
            "# Plan #work\n## Druga sekcja ##\n#nie-naglowek\n####### siedem\n    # wcięty kod",
        );
        assert_eq!(
            p.headings
                .iter()
                .map(|h| (h.level, h.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(1, "Plan #work"), (2, "Druga sekcja")]
        );
        assert_eq!(p.tags, vec!["nie-naglowek", "work"]);
        assert_eq!(p.headings[1].start, "# Plan #work\n".len());
    }

    #[test]
    fn code_blocks_and_spans_hide_tags_and_links() {
        let text = "```rust\n#nie [[Nie]]\n```\n`#nie [[Nie]]` #tak [[Tak]]\n\
                    ~~~~\n# nie heading\n~~~\n#nadal-kod\n~~~~\n``a ` #nie `` #po";
        let p = parse(text);
        assert_eq!(p.tags, vec!["po", "tak"]);
        assert_eq!(p.links.len(), 1);
        assert_eq!(p.links[0].target, "Tak");
        assert!(p.headings.is_empty());
    }

    #[test]
    fn unclosed_fence_hides_the_rest_and_unclosed_span_is_literal() {
        assert_eq!(tags("#a\n```\n#b\n#c"), vec!["a"]);
        assert_eq!(tags("`not closed #yes"), vec!["yes"]);
        // A backtick fence whose info string holds a backtick is inline code.
        assert_eq!(tags("``` a`b\n#yes"), vec!["yes"]);
    }

    #[test]
    fn wiki_links_with_anchor_label_and_embeds() {
        let text =
            "[[Budżet 2027]] [[Plan#Q1|kwartał]] [[ |x]] [[A|]] ![[Obraz]] [[nie\n]] [[x [[y]]";
        let p = parse(text);
        let got: Vec<(&str, Option<&str>, Option<&str>)> = p
            .links
            .iter()
            .map(|l| (l.target.as_str(), l.anchor.as_deref(), l.label.as_deref()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Budżet 2027", None, None),
                ("Plan", Some("Q1"), Some("kwartał")),
                ("A", None, None),
                ("Obraz", None, None),
                ("y", None, None),
            ]
        );
        assert_eq!(&text[p.links[0].start..p.links[0].end], "[[Budżet 2027]]");
    }

    #[test]
    fn spans_are_absolute_byte_offsets() {
        let text = "żółw\nłódź #tag [[Cel]]";
        let p = parse(text);
        assert_eq!(&text[p.tag_refs[0].start..p.tag_refs[0].end], "#tag");
        assert_eq!(&text[p.links[0].start..p.links[0].end], "[[Cel]]");
    }

    #[test]
    fn rewrite_tag_renames_nested_and_skips_code() {
        let text = "#Projekt i #projekt/łódź, `#projekt` #projektowy";
        assert_eq!(
            rewrite_tag(text, "projekt", Some("praca")).as_deref(),
            Some("#praca i #praca/łódź, `#projekt` #projektowy")
        );
        assert_eq!(
            rewrite_tag(text, "projekt", None).as_deref(),
            Some("Projekt i projekt/łódź, `#projekt` #projektowy")
        );
        assert_eq!(rewrite_tag("#inny", "projekt", Some("x")), None);
    }

    #[test]
    fn normalize_tag_rules() {
        assert_eq!(normalize_tag("#Praca/"), Some("praca".to_string()));
        assert_eq!(
            normalize_tag(" Dom  rodzina "),
            Some("dom-rodzina".to_string())
        );
        assert_eq!(normalize_tag("2027"), None);
        assert_eq!(normalize_tag("a,b"), None);
        assert_eq!(normalize_tag(""), None);
    }

    /// Inputs that made the scan quadratic: openers without a closer,
    /// nested openers before one closer, and many unclosed backtick runs of
    /// distinct lengths. A full-size note of each parses well within a
    /// time a tool call can afford, and the results stay right.
    #[test]
    fn pathological_lines_parse_in_linear_time() {
        let cap = 256 * 1024;
        let mut ticks = String::new();
        let mut len = 1;
        while ticks.len() + len + 1 < cap {
            ticks.push_str(&"`".repeat(len));
            ticks.push(' ');
            len += 1;
        }
        let cases = [
            "[[".repeat(cap / 2),
            format!("{}]]", "[[".repeat(cap / 2 - 1)),
            format!("{} #tag", "[[x ".repeat(cap / 4 - 2)),
            ticks,
            "`a".repeat(cap / 2),
        ];
        for text in &cases {
            let started = std::time::Instant::now();
            let p = parse(text);
            let took = started.elapsed();
            assert!(
                took < std::time::Duration::from_millis(500),
                "{} bytes took {took:?}",
                text.len()
            );
            assert!(p.links.len() <= MAX_LINKS);
        }
        assert_eq!(parse(&cases[2]).tags, vec!["tag"]);
        assert!(
            parse(&cases[1]).links.is_empty(),
            "the only closer ends nested openers"
        );
    }
}
